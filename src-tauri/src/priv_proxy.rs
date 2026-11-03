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

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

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

/// 一次提权执行的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOutcome {
    pub exit_code: i32,
    /// 是否由用户取消请求导致退出（helper 以 130 退出）。
    pub cancelled: bool,
}

/// 校验前端生成的 run_id：非空、≤64、仅 `[A-Za-z0-9-]`。
///
/// run_id 只用于把「取消请求」绑定到「本次执行」，不参与任何命令拼接。
fn validate_run_id(run_id: &str) -> Result<(), String> {
    if run_id.is_empty() || run_id.len() > 64 {
        return Err("非法的 run_id".into());
    }
    if !run_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err("非法的 run_id".into());
    }
    Ok(())
}

struct ActiveRun {
    run_id: String,
    /// helper 的 stdin 写端：只有本进程持有，是唯一的取消通道。
    control: Box<dyn Write + Send>,
}

/// 当前执行的注册表。全局写锁保证同一时刻最多一个任务，这里再做一层
/// run_id 匹配，避免「晚到的取消」误伤下一次执行。
#[derive(Clone, Default)]
pub struct RunRegistry {
    current: Arc<Mutex<Option<ActiveRun>>>,
}

impl RunRegistry {
    fn begin(&self, run_id: &str, control: Box<dyn Write + Send>) -> Result<RunGuard, String> {
        let mut cur = self
            .current
            .lock()
            .map_err(|_| "运行状态锁异常".to_string())?;
        if let Some(active) = cur.as_ref() {
            return Err(format!("已有任务在执行：{}", active.run_id));
        }
        *cur = Some(ActiveRun {
            run_id: run_id.to_string(),
            control,
        });
        Ok(RunGuard {
            current: self.current.clone(),
            run_id: run_id.to_string(),
        })
    }

    /// 向匹配的 run 写入 `CANCEL`。
    ///
    /// 返回 `Ok(true)` = 已写入；`Ok(false)` = 写入失败（helper 已退出，
    /// 取消自然失效）；`Err` = 没有匹配的活动任务。
    pub fn cancel(&self, run_id: &str) -> Result<bool, String> {
        let mut cur = self
            .current
            .lock()
            .map_err(|_| "运行状态锁异常".to_string())?;
        let Some(active) = cur.as_mut() else {
            return Err("当前没有正在执行的任务".into());
        };
        if active.run_id != run_id {
            return Err("任务已结束或已被替换".into());
        }
        let delivered = active
            .control
            .write_all(b"CANCEL\n")
            .and_then(|_| active.control.flush())
            .is_ok();
        Ok(delivered)
    }
}

/// RAII：执行结束时注销当前 run，避免取消请求跨任务残留。
pub struct RunGuard {
    current: Arc<Mutex<Option<ActiveRun>>>,
    run_id: String,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if let Ok(mut cur) = self.current.lock() {
            if cur
                .as_ref()
                .map(|a| a.run_id == self.run_id)
                .unwrap_or(false)
            {
                *cur = None;
            }
        }
    }
}

/// 经提权执行一条白名单内的 apt 操作（pkexec + helper）。
///
/// `op` 必须是 [`ALLOWED_OPS`] 中的字符串；`packages` 逐项过包名白名单。
/// `on_line` 逐行接收 stdout（stderr 归并进错误信息，保证用户看到完整输出）。
/// 成功返回退出码与取消标记；失败返回错误信息（含非 0 退出码）。
pub fn execute_privileged(
    runs: &RunRegistry,
    run_id: &str,
    op: &str,
    packages: &[String],
    mut on_line: impl FnMut(&str),
) -> Result<RunOutcome, String> {
    validate_run_id(run_id)?;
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
    // 控制通道：父进程持有写端，helper 从 stdin 读 `CANCEL`。
    // pkexec 会把 fd 0 透传给 helper；授权阶段的取消请求会先留在管道里。
    cmd.stdin(Stdio::piped());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法拉起提权进程 (pkexec): {e}"))?;

    let control = child.stdin.take().expect("piped stdin");
    // 全局写锁已保证同一时刻只有一次执行，这里失败属于不可达（防御分支）。
    // 真发生时至少回收本地子进程，不把 pkexec 留成孤儿。
    let _run_guard = match runs.begin(run_id, Box::new(control)) {
        Ok(g) => g,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };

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

    let code = status.code().unwrap_or(-1);

    // helper 约定：被用户取消时以 130 退出（128 + SIGINT）。
    // 这是唯一能把「中断」与「失败」区分开的信号；前端据此走中断后的检查流程。
    if code == 130 {
        on_line("[已中断] 已按请求中断，apt/dpkg 已退出。");
        return Ok(RunOutcome {
            exit_code: code,
            cancelled: true,
        });
    }

    if status.success() {
        Ok(RunOutcome {
            exit_code: 0,
            cancelled: false,
        })
    } else {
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

    /// 记录写入内容的假控制通道，避免测试依赖真实子进程。
    #[derive(Clone, Default)]
    struct SharedSink(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn rejects_injection_in_package_names() {
        // 注入包名在 pkexec 拉起前就被拒（validate_pkg_names），不会 spawn 子进程。
        let runs = RunRegistry::default();
        assert!(execute_privileged(
            &runs,
            "run-test",
            "install",
            &pkgs(vec!["bash; rm -rf /"]),
            |_| {}
        )
        .is_err());
        assert!(
            execute_privileged(&runs, "run-test", "install", &pkgs(vec!["a/b"]), |_| {})
                .is_err()
        );
        assert!(
            execute_privileged(&runs, "run-test", "install", &pkgs(vec![""]), |_| {})
                .is_err()
        );
    }

    #[test]
    fn rejects_unsupported_op() {
        // 未知/未授权 op 直接被拒，不会拉起 pkexec
        let runs = RunRegistry::default();
        assert!(execute_privileged(&runs, "run-test", "hack", &[], |_| {}).is_err());
        assert!(execute_privileged(&runs, "run-test", "--exec", &[], |_| {}).is_err());
        assert!(execute_privileged(&runs, "run-test", "", &[], |_| {}).is_err());
        assert!(execute_privileged(&runs, "run-test", "apt-get install x", &[], |_| {}).is_err());
    }

    #[test]
    fn rejects_invalid_run_id() {
        assert!(validate_run_id("").is_err());
        assert!(validate_run_id("has space").is_err());
        assert!(validate_run_id("x;rm -rf /").is_err());
        assert!(validate_run_id(&"a".repeat(65)).is_err());
        assert!(validate_run_id("550e8400-e29b-41d4-a716-446655440000").is_ok());
        assert!(validate_run_id("run-123-abc").is_ok());
    }

    #[test]
    fn registry_rejects_cancel_without_active_run() {
        let runs = RunRegistry::default();
        assert!(runs.cancel("run-1").is_err());
    }

    #[test]
    fn registry_only_cancels_matching_run() {
        let runs = RunRegistry::default();
        let sink = SharedSink::default();
        {
            let _guard = runs.begin("run-1", Box::new(sink.clone())).unwrap();
            // 晚到的取消不能误伤新任务
            assert!(runs.cancel("run-2").is_err());
            assert!(runs.cancel("run-1").unwrap());
            assert_eq!(&sink.0.lock().unwrap()[..], b"CANCEL\n");
        }
        // guard 释放后，旧 run_id 失效
        assert!(runs.cancel("run-1").is_err());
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
