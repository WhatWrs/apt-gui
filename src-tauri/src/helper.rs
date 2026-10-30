//! PrivHelper：特权执行体（对应系分 PrivHelper）
//!
//! 以 root 身份执行写操作的核心逻辑。由主进程经 `pkexec` 拉起（见 [`crate::priv_proxy`]）。
//!
//! # 安全模型（TR-04，不可协商）
//! - **只接受结构化参数**：`--op <op>` + 重复 `--pkg <name>`。
//!   拒绝任何原始命令字符串——前端无法注入 shell 片段。
//! - **op 白名单**：仅 install/remove/purge/upgrade/dist-upgrade/autoremove/clean。
//! - **包名白名单**：复用 [`crate::backend::is_valid_pkg_name`]（`[a-zA-Z0-9+.-]`）。
//! - **数组传参**：内部用 `Command::arg()` 拼装，禁止 shell 拼接。
//! - **最小权限**：helper 仅做"拼装并执行一条 apt 命令 + 透传输出"，
//!   不缓存任何凭据；每次经 pkexec 独立拉起，会话结束即退出（无常驻 root）。
//!
//! # 输出约定
//! stdout/stderr 原样逐行透传；退出码 = apt 的退出码（成功 0，失败非 0）。

use std::process::{Command, Stdio};

use crate::backend::is_valid_pkg_name;

/// 允许经 helper 执行的操作白名单。
/// 与 [`TxnOp::to_string`] 的合法值一致（外加 `update` 供刷新源，见 FR-10），
/// 但此处**显式枚举**作为安全边界——即使将来 TxnOp 增加新成员，
/// 未经此处授权也不会被 root 执行。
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

/// 解析 `--op` 值。非法/未知操作直接拒绝（写操作不可含糊）。
fn parse_op(op: &str) -> Result<CommandOp, String> {
    if !ALLOWED_OPS.contains(&op) {
        return Err(format!("PrivHelper 拒绝未知操作: {op}"));
    }
    Ok(match op {
        "install" => CommandOp::Install,
        "remove" => CommandOp::Remove,
        "purge" => CommandOp::Purge,
        "upgrade" => CommandOp::Upgrade,
        "dist-upgrade" => CommandOp::DistUpgrade,
        "autoremove" => CommandOp::AutoRemove,
        "clean" => CommandOp::Clean,
        "update" => CommandOp::Update,
        // ALLOWED_OPS 已保证此处不可达；防御性覆盖
        other => return Err(format!("PrivHelper 拒绝未知操作: {other}")),
    })
}

/// helper 支持的特权操作。
///
/// 独立于 [`crate::model::TxnOp`]：helper 是安全边界，须显式枚举，
/// 不随 TxnOp 扩展自动放行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOp {
    Install,
    Remove,
    Purge,
    Upgrade,
    DistUpgrade,
    AutoRemove,
    Clean,
    /// 刷新源（FR-10，`apt update`，非事务操作）
    Update,
}

impl CommandOp {
    fn apt_subcommand(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Remove => "remove",
            Self::Purge => "purge",
            Self::Upgrade => "upgrade",
            Self::DistUpgrade => "dist-upgrade",
            Self::AutoRemove => "autoremove",
            Self::Clean => "clean",
            Self::Update => "update",
        }
    }

    /// 是否允许带包名（install/remove/purge 需要；其余忽略包名参数）
    fn accepts_packages(self) -> bool {
        matches!(
            self,
            Self::Install | Self::Remove | Self::Purge | Self::Upgrade
        )
    }
}

/// 解析命令行参数为 (op, packages)。
///
/// 格式：`--op <op>` 必须出现；`--pkg <name>` 可重复（可为空=全系统操作）。
/// 未知参数（含任何疑似命令串的 `--exec`/`--cmd`/裸参数）一律拒绝。
fn parse_args<I: Iterator<Item = String>>(
    mut args: I,
) -> Result<(CommandOp, Vec<String>), String> {
    let mut op: Option<String> = None;
    let mut packages: Vec<String> = Vec::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--op" => {
                let value = args
                    .next()
                    .ok_or_else(|| "PrivHelper: --op 缺少值".to_string())?;
                if op.is_some() {
                    return Err("PrivHelper: 重复的 --op".into());
                }
                op = Some(value);
            }
            "--pkg" => {
                let value = args
                    .next()
                    .ok_or_else(|| "PrivHelper: --pkg 缺少值".to_string())?;
                if !is_valid_pkg_name(&value) {
                    return Err(format!("PrivHelper: 非法的包名: {value}"));
                }
                packages.push(value);
            }
            other => {
                return Err(format!("PrivHelper: 拒绝未知参数: {other}"));
            }
        }
    }

    let op_str = op.ok_or_else(|| "PrivHelper: 缺少 --op".to_string())?;
    let op = parse_op(&op_str)?;
    Ok((op, packages))
}

/// 构造 apt-get 命令（数组传参，禁 shell；强制 LC_ALL=C 稳定解析）。
///
/// `update` 不需要 `-y` 也不需要包名；其余写操作带 `-y`。
fn apt_cmd(op: CommandOp, packages: &[String]) -> Command {
    let mut cmd = Command::new("apt-get");
    cmd.env("LC_ALL", "C");
    cmd.arg(op.apt_subcommand());
    if op == CommandOp::Update {
        // 只刷 /etc/apt/sources.list.d（与主程序 refresh_lists 语义一致）
        cmd.arg("-o")
            .arg("Dir::Etc::sourcelist=/dev/null")
            .arg("-o")
            .arg("Dir::Etc::sourceparts=/etc/apt/sources.list.d");
        return cmd;
    }
    cmd.arg("-y");
    if op.accepts_packages() {
        cmd.args(packages);
    }
    cmd.stdin(Stdio::null());
    cmd
}

/// helper 主入口：由 bin/apt-gui-helper.rs 以 root 调用。
///
/// 忽略第 0 个参数（程序名），解析余下结构化参数，拼装并执行 apt-get，
/// stdout/stderr 原样透传，返回 apt 退出码。
pub fn run_as_root(argv: &[String]) -> i32 {
    // argv[0] 是程序名，跳过。
    let parsed = match parse_args(argv.iter().skip(1).cloned()) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 2; // 参数非法 → 约定退出码 2
        }
    };
    let (op, packages) = parsed;

    let mut cmd = apt_cmd(op, &packages);
    // 直接继承 stdout/stderr：pkexec 主进程会通过管道逐行读取。
    let status = match cmd.status() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("PrivHelper 执行 apt-get 失败: {e}");
            return 3; // 子进程拉起失败 → 约定退出码 3
        }
    };
    status.code().unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_simple_install() {
        let (op, pkgs) = parse_args(argv(&["--op", "install", "--pkg", "bash"]).into_iter())
            .unwrap();
        assert_eq!(op, CommandOp::Install);
        assert_eq!(pkgs, vec!["bash"]);
    }

    #[test]
    fn parses_multiple_packages() {
        let (_, pkgs) = parse_args(
            argv(&["--op", "remove", "--pkg", "a", "--pkg", "b", "--pkg", "c"]).into_iter(),
        )
        .unwrap();
        assert_eq!(pkgs, vec!["a", "b", "c"]);
    }

    #[test]
    fn empty_packages_allowed_for_system_ops() {
        let (op, pkgs) = parse_args(argv(&["--op", "autoremove"]).into_iter()).unwrap();
        assert_eq!(op, CommandOp::AutoRemove);
        assert!(pkgs.is_empty());
    }

    #[test]
    fn parses_update_op() {
        let (op, pkgs) = parse_args(argv(&["--op", "update"]).into_iter()).unwrap();
        assert_eq!(op, CommandOp::Update);
        assert!(pkgs.is_empty());
    }

    #[test]
    fn rejects_injection_in_op() {
        // 注入试图让 op 变成多条命令
        let err = parse_args(argv(&["--op", "install; rm -rf /"]).into_iter()).unwrap_err();
        assert!(err.contains("未知操作"));
    }

    #[test]
    fn rejects_unknown_flag() {
        // 前端若想传命令串（--cmd / 裸参数）必须被拒
        for bad in ["--cmd", "--exec", "apt-get", "shell", "-y"] {
            let err =
                parse_args(argv(&["--op", "install", bad, "x"]).into_iter()).unwrap_err();
            assert!(err.contains("未知参数"), "应拒绝: {bad}");
        }
    }

    #[test]
    fn rejects_invalid_pkg_name() {
        for bad in ["rm -rf /", "a;b", "", "-x", "pkg name", "../etc"] {
            let err = parse_args(
                argv(&["--op", "install", "--pkg", bad]).into_iter(),
            )
            .unwrap_err();
            assert!(err.contains("非法的包名"), "应拒绝包名: {bad:?}");
        }
    }

    #[test]
    fn rejects_missing_op() {
        assert!(parse_args(argv(&["--pkg", "bash"]).into_iter()).is_err());
    }

    #[test]
    fn rejects_duplicate_op() {
        assert!(parse_args(argv(&["--op", "a", "--op", "b"]).into_iter()).is_err());
    }

    #[test]
    fn rejects_all_non_whitelisted_ops() {
        for bad in ["upgrade-all", "autoclean", "full-upgrade", "foo", ""] {
            assert!(
                parse_args(argv(&["--op", bad]).into_iter()).is_err(),
                "应拒绝 op: {bad:?}"
            );
        }
    }

    #[test]
    fn apt_cmd_uses_arg_array_no_shell() {
        // 验证构造出的命令不经过 shell，且参数数组正确。
        let cmd = apt_cmd(CommandOp::Install, &["bash".to_string()]);
        let cmd_str = format!("{:?}", cmd.get_args().collect::<Vec<_>>());
        // 不出现 shell 相关；参数为 op + -y + pkg
        assert!(cmd_str.contains("\"install\""));
        assert!(cmd_str.contains("\"-y\""));
        assert!(cmd_str.contains("\"bash\""));
    }

    #[test]
    fn apt_cmd_update_no_dash_y() {
        // update 不带 -y，也不带包名
        let cmd = apt_cmd(CommandOp::Update, &[]);
        let args: Vec<_> = cmd.get_args().map(|s| s.to_string_lossy().to_string()).collect();
        assert!(args.contains(&"update".to_string()));
        assert!(!args.contains(&"-y".to_string()));
    }

    #[test]
    fn apt_cmd_autoremove_ignores_packages_arg() {
        // autoremove 是系统级操作，即使传入包名也不拼进命令
        let cmd = apt_cmd(CommandOp::AutoRemove, &["bash".to_string()]);
        let args: Vec<_> = cmd.get_args().map(|s| s.to_string_lossy().to_string()).collect();
        assert!(args.contains(&"autoremove".to_string()));
        assert!(!args.contains(&"bash".to_string()));
    }
}
