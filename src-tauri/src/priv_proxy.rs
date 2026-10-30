//! PrivProxy：提权代理（对应系分 MOD-PrivProxy）
//!
//! 主进程**不常驻 root**。需要执行写操作时，经 `pkexec` 拉起 [`crate::helper`]（PrivHelper），
//! 以 root 运行一条 apt 命令，并把 stdout 逐行流式回传。
//!
//! # 安全边界（TR-04 / FR-09 / BR-05）
//! - 主进程（GUI）全程以普通用户身份运行；仅执行段经 polkit 提权。
//! - 传给 helper 的**只有结构化参数**（`--op` + `--pkg`），绝不传命令字符串。
//!   参数从 [`crate::model::Transaction`]（用户已确认的 op/packages）构造，
//!   经 [`crate::backend::validate_pkg_names`] 白名单。
//! - 每次执行独立拉起 helper，会话结束即退出（无常驻 root、不缓存授权）。
//! - 无凭据可泄露：口令由 polkit agent 处理，不进本进程也不落日志（NFR-04）。
//!
//! # 事件流（FR-07 / MOD-AptRunner）
//! stdout 逐行回调给调用方（命令层负责 emit `txn://output`）。
//! 失败时 stderr 作为错误信息返回。

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use crate::backend::validate_pkg_names;

/// 允许经提权执行的操作白名单（与 helper 侧 `ALLOWED_OPS` 保持一致）。
///
/// 以 **字符串** 而非 `TxnOp` 枚举判白名单：`update`（刷新源，非事务）也在此列，
/// 而 `TxnOp` 没有对应变体。helper 是安全边界，此处显式枚举。
const ALLOWED_OPS: &[&str] = &[
    "install",
    "remove",
    "purge",
    "upgrade",
    "dist-upgrade",
    "autoremove",
    "clean",
    "update",
];

fn is_allowed_op(op: &str) -> bool {
    ALLOWED_OPS.contains(&op)
}

/// 找 helper 可执行文件路径。
///
/// 优先取 `APT_GUI_HELPER` 环境变量（开发/测试注入用）；
/// 否则在编译期嵌入的安装路径里找（打包安装到 `/usr/libexec` 或 `/usr/lib/apt-gui`）。
fn helper_path() -> String {
    if let Ok(p) = std::env::var("APT_GUI_HELPER") {
        if !p.is_empty() {
            return p;
        }
    }
    // 开发期默认相对路径：target 里同目录的 helper（cargo build 产物相邻）。
    // 打包时由安装脚本写入正确绝对路径。
    let exe = std::env::current_exe().ok();
    if let Some(dir) = exe.and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        let candidate = dir.join("apt-gui-helper");
        if candidate.exists() {
            return candidate.to_string_lossy().to_string();
        }
    }
    // 打包安装路径
    for p in [
        "/usr/libexec/apt-gui-helper",
        "/usr/lib/apt-gui/apt-gui-helper",
    ] {
        if std::path::Path::new(p).exists() {
            return p.to_string();
        }
    }
    // 兜底：让 pkexec 去 PATH 里找（安装脚本会把它放进 /usr/bin）
    "apt-gui-helper".to_string()
}

/// 经提权执行一条白名单内的 apt 操作（pkexec + helper）。
///
/// `op` 必须是 [`ALLOWED_OPS`] 中的字符串；`packages` 逐项过包名白名单。
/// `on_line` 逐行接收 stdout（stderr 归并进错误信息，保证用户看到完整输出）。
/// 成功返回 0；失败返回错误信息（含非 0 退出码）。
pub fn execute_privileged(
    op: &str,
    packages: &[String],
    mut on_line: impl FnMut(&str),
) -> Result<i32, String> {
    if !is_allowed_op(op) {
        return Err(format!("不支持的提权操作: {op}"));
    }
    validate_pkg_names(packages)?;

    let helper = helper_path();
    let mut cmd = Command::new("pkexec");
    cmd.env("LC_ALL", "C");
    cmd.arg(&helper);
    cmd.arg("--op").arg(op);
    for p in packages {
        cmd.arg("--pkg").arg(p);
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法拉起提权进程 (pkexec): {e}"))?;

    // 逐行读取 stdout（apt 输出）+ stderr（错误）。
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");

    // 用两条线程分别读 stdout / stderr，各自把行推入单一 channel（带来源标记），
    // 主线程统一 recv，避免管道缓冲死锁，也保证按到达顺序回调。
    #[derive(Clone)]
    enum Src {
        Out,
        Err,
    }
    let (tx, rx) = std::sync::mpsc::channel::<(Src, String)>();
    let out_tx = tx.clone();
    let out_handle = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let _ = out_tx.send((Src::Out, line.trim_end().to_string()));
                }
            }
        }
    });
    let err_tx = tx.clone();
    let err_handle = std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let _ = err_tx.send((Src::Err, line.trim_end().to_string()));
                }
            }
        }
    });
    drop(tx); // 主线程不再持有发送端，确保读完 stdout/stderr 后 rx 能 recv 到 Err 结束

    let mut merged_error = String::new();
    for (src, line) in rx {
        match src {
            Src::Out => on_line(&line),
            Src::Err => {
                if !line.is_empty() {
                    merged_error.push_str(&line);
                    merged_error.push('\n');
                }
            }
        }
    }
    let _ = out_handle.join();
    let _ = err_handle.join();

    let status = child
        .wait()
        .map_err(|e| format!("等待提权进程失败: {e}"))?;
    if status.success() {
        Ok(0)
    } else {
        let code = status.code().unwrap_or(-1);
        let detail = merged_error.trim();
        if detail.is_empty() {
            Err(format!("提权执行失败（退出码 {code}）"))
        } else {
            Err(format!("提权执行失败（退出码 {code}）：{detail}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkgs(items: Vec<&str>) -> Vec<String> {
        items.into_iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn rejects_injection_in_package_names() {
        // 注入包名在 pkexec 拉起前就被拒（validate_pkg_names），不会 spawn 子进程。
        assert!(execute_privileged("install", &pkgs(vec!["bash; rm -rf /"]), |_| {}).is_err());
        assert!(execute_privileged("install", &pkgs(vec!["a/b"]), |_| {}).is_err());
        assert!(execute_privileged("install", &pkgs(vec![""]), |_| {}).is_err());
    }

    #[test]
    fn rejects_unsupported_op() {
        // 未知/未授权 op 直接被拒，不会拉起 pkexec
        assert!(execute_privileged("hack", &[], |_| {}).is_err());
        assert!(execute_privileged("--exec", &[], |_| {}).is_err());
        assert!(execute_privileged("", &[], |_| {}).is_err());
        assert!(execute_privileged("apt-get install x", &[], |_| {}).is_err());
    }

    #[test]
    fn allows_all_whitelisted_ops() {
        // 白名单内 op 通过前置校验（实际 pkexec 拉起取决于系统环境，此处只验证放行判断）
        for op in ALLOWED_OPS {
            assert!(is_allowed_op(op), "应放行: {op}");
        }
    }

    #[test]
    fn allows_update_op() {
        // refresh_lists 走 update，需与 helper 白名单一致
        assert!(is_allowed_op("update"));
    }
}
