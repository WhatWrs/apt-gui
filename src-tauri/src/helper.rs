//! PrivHelper：特权执行体（对应系分 PrivHelper）
//!
//! 以 root 身份执行写操作的核心逻辑。由主进程经 `pkexec` 拉起（见 [`crate::priv_proxy`]）。
//!
//! # 安全模型（TR-04，不可协商）
//! - **只接受结构化参数**：`--op <op>` + 重复 `--pkg <name>`。
//!   拒绝任何原始命令字符串——前端无法注入 shell 片段。
//! - **op 白名单**：仅 install/remove/purge/upgrade/dist-upgrade/autoremove/clean/update，
//!   以及 F3 的 hold/unhold（后者走 `apt-mark`，同样只接受结构化包名）。
//! - **包名白名单**：复用 [`crate::backend::is_valid_pkg_name`]（`[a-zA-Z0-9+.-]`）。
//! - **数组传参**：内部用 `Command::arg()` 拼装，禁止 shell 拼接。
//! - **最小权限**：helper 仅做"拼装并执行一条 apt 命令 + 透传输出"，
//!   不缓存任何凭据；每次经 pkexec 独立拉起，会话结束即退出（无常驻 root）。
//!
//! # 输出约定
//! stdout/stderr 原样逐行透传；退出码 = apt 的退出码（成功 0，失败非 0）。
//! **被用户请求中断时退出码为 130**（128 + SIGINT），父进程据此区分「中断」与「失败」。
//!
//! # 取消通道（US-UIR-05b / OI-UIR-01）
//! 父进程（普通用户）无法向 root helper 发信号（EPERM）。因此取消走 helper 的
//! **stdin 管道**：父进程写入整行 `CANCEL`，helper 的监听线程置位，主循环向
//! apt 子进程组发送 `SIGTERM`。
//!
//! 三条不可协商的规则：
//! - 只发 `SIGTERM`，绝不 `SIGKILL`；
//! - **EOF 不等于取消**——GUI 崩溃/退出时管道关闭，正在写 dpkg 的安装必须继续；
//! - apt 的 stdin 必须保持 `null`，否则 apt 可能把 `CANCEL` 当交互输入吃掉。

use std::io::BufRead;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::backend::is_valid_pkg_name;

/// 取消后等待 apt/dpkg 自行退出的宽限期。超过后只提示，不强杀。
const CANCEL_GRACE: Duration = Duration::from_secs(10);
/// 轮询子进程状态的间隔。
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// 被用户取消时的约定退出码（128 + SIGINT），供父进程识别。
const EXIT_CANCELLED: i32 = 130;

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
    // F3：版本锁定。走 apt-mark，不是 apt-get。
    "hold",
    "unhold",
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
        "hold" => CommandOp::Hold,
        "unhold" => CommandOp::Unhold,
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
    /// F3：锁定版本（`apt-mark hold`）
    Hold,
    /// F3：解除锁定（`apt-mark unhold`）
    Unhold,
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
            Self::Hold => "hold",
            Self::Unhold => "unhold",
        }
    }

    /// 可执行文件：hold/unhold 走 apt-mark，其余走 apt-get。
    fn apt_program(self) -> &'static str {
        match self {
            Self::Hold | Self::Unhold => "apt-mark",
            _ => "apt-get",
        }
    }

    /// 是否允许带包名（install/remove/purge 需要；其余忽略包名参数）
    fn accepts_packages(self) -> bool {
        matches!(
            self,
            Self::Install | Self::Remove | Self::Purge | Self::Upgrade
        )
    }

    /// 是否要求**恰好一个**包名（F3：apt-mark 的单包操作）。
    fn requires_exact_package(self) -> bool {
        matches!(self, Self::Hold | Self::Unhold)
    }
}

/// 把包名转成锚定并转义的正则模式，供 `apt-mark` 使用。
///
/// `apt-mark` 把参数当正则：若包名在详情加载后被移除，裸包名会退化为模式匹配，
/// 可能误命中别的包（如 `python3.12` 的正则语义）。锚定 + 转义后，不存在的包
/// 只会「匹配不到」，不会伤及无辜。包名白名单只允许 `[a-zA-Z0-9+.-]`，
/// 这里仍按通用正则元字符转义，避免将来白名单放宽时留下漏洞。
fn mark_pattern(pkg: &str) -> String {
    let mut out = String::with_capacity(pkg.len() + 2);
    out.push('^');
    for ch in pkg.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('$');
    out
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
    // F3：hold/unhold 是单包操作，多一个或少一个都拒绝，不做「批量锁定」的暗门。
    if op.requires_exact_package() && packages.len() != 1 {
        return Err(format!(
            "PrivHelper: {} 需要且只能指定一个包",
            op.apt_subcommand()
        ));
    }
    Ok((op, packages))
}

/// 构造 apt-get 的参数数组（纯函数，便于单测）。
///
/// `update` 不需要 `-y` 也不需要包名；其余写操作带 `-y`。
fn apt_args(op: CommandOp, packages: &[String]) -> Vec<String> {
    let mut args = vec![op.apt_subcommand().to_string()];
    if op.requires_exact_package() {
        // apt-mark 不吃 -y，且包名按正则解释：传锚定转义后的模式。
        if let Some(pkg) = packages.first() {
            args.push(mark_pattern(pkg));
        }
        return args;
    }
    if op == CommandOp::Update {
        // 只刷 /etc/apt/sources.list.d（与主程序 refresh_lists 语义一致）
        args.extend(
            [
                "-o",
                "Dir::Etc::sourcelist=/dev/null",
                "-o",
                "Dir::Etc::sourceparts=/etc/apt/sources.list.d",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        return args;
    }
    args.push("-y".to_string());
    if op.accepts_packages() {
        args.extend(packages.iter().cloned());
    }
    args
}

/// 构造 apt-get 命令（数组传参，禁 shell；强制 LC_ALL=C 稳定解析）。
///
/// stdin 必须置 null：helper 的 stdin 是取消控制管道，apt 绝不能继承，
/// 否则 apt/debconf 可能把 `CANCEL` 当成交互输入消费掉。
/// 因此分支只放在纯参数函数 [`apt_args`] 里，这里是**单一路径**，
/// 任何 op（含 update）都不可能在设 stdin 前提前返回。
fn apt_cmd(op: CommandOp, packages: &[String]) -> Command {
    let mut cmd = Command::new(op.apt_program());
    cmd.env("LC_ALL", "C");
    cmd.args(apt_args(op, packages));
    cmd.stdin(Stdio::null());
    cmd
}

/// 读取控制流，只认整行 `CANCEL`；EOF / 读取错误都不视为取消。
///
/// 独立成泛型函数是为了能用 `Cursor` 做单测，不必真的占用进程 stdin。
fn watch_cancel<R: BufRead>(reader: &mut R, flag: &AtomicBool) {
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return, // GUI 退出/管道关闭：继续执行
            Ok(_) => {
                if line.trim() == "CANCEL" {
                    flag.store(true, Ordering::SeqCst);
                    return;
                }
                // 未知指令一律忽略，helper 不提供任何其他控制能力
            }
        }
    }
}

/// 启动 stdin 监听线程，返回取消标志。
fn spawn_cancel_watcher() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let f = flag.clone();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut lock = stdin.lock();
        watch_cancel(&mut lock, &f);
    });
    flag
}

/// 等待子进程退出；收到取消标志后向整个进程组发送 SIGTERM。
///
/// `pgid` 必须来自本进程刚 spawn 的子进程（调用方保证 > 1），
/// 避免 `kill(-0)` 打到 helper 自身所在的进程组。
fn wait_with_cancel(
    child: &mut std::process::Child,
    pgid: i32,
    cancel: &AtomicBool,
) -> (i32, bool) {
    let mut term_sent = false;
    let mut grace_reported = false;
    let mut term_at: Option<Instant> = None;

    loop {
        if !term_sent && cancel.load(Ordering::SeqCst) {
            if pgid > 1 {
                // SAFETY: pgid 是本进程刚 spawn 的子进程组 id，已校验 > 1。
                let rc = unsafe { libc::kill(-pgid, libc::SIGTERM) };
                if rc != 0 {
                    let err = std::io::Error::last_os_error();
                    // ESRCH = 进程组已自行退出（多半是取消来得稍晚）；
                    // 这不是故障，不要把吓人的错误行推给用户。
                    if err.raw_os_error() != Some(libc::ESRCH) {
                        eprintln!("PrivHelper: 发送 SIGTERM 失败: {err}");
                    }
                }
            }
            term_sent = true;
            term_at = Some(Instant::now());
            // 走 stdout：父进程会把它当作实时输出展示给用户
            println!("[apt-gui] 已请求中断，正在通知 apt 退出…");
        }

        if term_sent && !grace_reported && term_at.map_or(false, |t| t.elapsed() > CANCEL_GRACE) {
            println!("[apt-gui] apt/dpkg 仍在收尾。为避免损坏系统，不会强制杀死进程。");
            grace_reported = true;
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                return if term_sent {
                    (EXIT_CANCELLED, true)
                } else {
                    (status.code().unwrap_or(1), false)
                };
            }
            Ok(None) => std::thread::sleep(POLL_INTERVAL),
            Err(e) => {
                eprintln!("PrivHelper: 等待 apt 退出失败: {e}");
                return (1, term_sent);
            }
        }
    }
}

/// 执行 apt；返回 (退出码, 是否由取消请求中断)。
fn run_apt_interruptible(op: CommandOp, packages: &[String]) -> (i32, bool) {
    let cancel = spawn_cancel_watcher();

    let mut cmd = apt_cmd(op, packages);
    // 让 apt 自成一个进程组，SIGTERM 才能同时覆盖 dpkg 等子孙进程。
    // 只杀 apt 会让 dpkg 变成孤儿继续写，比不取消更危险。
    cmd.process_group(0);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("PrivHelper 执行 {} 失败: {e}", op.apt_program());
            return (3, false);
        }
    };

    let pgid = child.id() as i32;
    if pgid <= 1 {
        eprintln!("PrivHelper: 异常的子进程 pgid={pgid}，拒绝发送信号");
        let _ = child.wait();
        return (1, false);
    }

    wait_with_cancel(&mut child, pgid, &cancel)
}

/// helper 主入口：由 bin/apt-gui-helper.rs 以 root 调用。
///
/// 忽略第 0 个参数（程序名），解析余下结构化参数，拼装并执行 apt-get / apt-mark，
/// stdout/stderr 原样透传，返回子命令退出码。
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

    // helper 直接继承 stdout/stderr：pkexec 主进程会通过管道逐行读取。
    // 取消监听与进程组信号在 run_apt_interruptible 内完成。
    let (code, _cancelled) = run_apt_interruptible(op, &packages);
    code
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

    // ---- F3：版本锁定 ----

    #[test]
    fn parses_hold_and_unhold() {
        let (op, pkgs) =
            parse_args(argv(&["--op", "hold", "--pkg", "bash"]).into_iter()).unwrap();
        assert_eq!(op, CommandOp::Hold);
        assert_eq!(pkgs, vec!["bash"]);

        let (op, pkgs) =
            parse_args(argv(&["--op", "unhold", "--pkg", "bash"]).into_iter()).unwrap();
        assert_eq!(op, CommandOp::Unhold);
        assert_eq!(pkgs, vec!["bash"]);
    }

    #[test]
    fn hold_requires_exactly_one_package() {
        // 少一个、多一个都拒绝——不提供批量锁定的暗门
        assert!(parse_args(argv(&["--op", "hold"]).into_iter()).is_err());
        assert!(parse_args(
            argv(&["--op", "hold", "--pkg", "a", "--pkg", "b"]).into_iter()
        )
        .is_err());
    }

    #[test]
    fn apt_cmd_hold_uses_apt_mark_and_anchored_pattern() {
        let cmd = apt_cmd(CommandOp::Hold, &["libstdc++6".to_string()]);
        assert_eq!(cmd.get_program().to_string_lossy(), "apt-mark");
        let args: Vec<_> = cmd
            .get_args()
            .map(|s| s.to_string_lossy().to_string())
            .collect();
        assert_eq!(args, vec!["hold", "^libstdc\\+\\+6$"]);
        assert!(!args.contains(&"-y".to_string()), "apt-mark 不接受 -y");
    }

    #[test]
    fn mark_pattern_escapes_regex_metacharacters() {
        assert_eq!(mark_pattern("python3.12"), "^python3\\.12$");
        assert_eq!(mark_pattern("libstdc++6"), "^libstdc\\+\\+6$");
        assert_eq!(mark_pattern("foo-bar"), "^foo-bar$");
    }

    // ---- US-UIR-05b：取消通道 ----

    #[test]
    fn cancel_watcher_ignores_eof() {
        // GUI 退出/管道关闭不是取消——否则正在写 dpkg 的安装会被误杀
        let mut reader = std::io::Cursor::new(Vec::<u8>::new());
        let flag = AtomicBool::new(false);
        watch_cancel(&mut reader, &flag);
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn cancel_watcher_accepts_exact_cancel_line() {
        let mut reader = std::io::Cursor::new(b"hello\nCANCEL\n".to_vec());
        let flag = AtomicBool::new(false);
        watch_cancel(&mut reader, &flag);
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn cancel_watcher_ignores_unknown_commands() {
        // helper 的控制通道只提供取消，不接受任何其他指令
        let mut reader = std::io::Cursor::new(b"cancel\nKILL\nCANCEL-NOW\n".to_vec());
        let flag = AtomicBool::new(false);
        watch_cancel(&mut reader, &flag);
        assert!(!flag.load(Ordering::SeqCst));
    }

    #[test]
    fn apt_args_update_branch_skips_dash_y() {
        // update 曾走提前 return 分支：现在分支只在纯参数函数里，
        // apt_cmd 单一路径必然设置 stdin(null)，不会再漏掉取消控制管道。
        let args = apt_args(CommandOp::Update, &[]);
        assert_eq!(
            args[0], "update",
            "首个参数必须是子命令"
        );
        assert!(!args.contains(&"-y".to_string()));
        assert!(args.contains(&"Dir::Etc::sourceparts=/etc/apt/sources.list.d".to_string()));
    }

    #[test]
    fn wait_with_cancel_sends_sigterm_to_process_group() {
        let mut child = Command::new("sleep")
            .arg("30")
            .process_group(0)
            .spawn()
            .expect("spawn sleep");
        let pgid = child.id() as i32;
        assert!(pgid > 1);

        let flag = Arc::new(AtomicBool::new(false));
        let f = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            f.store(true, Ordering::SeqCst);
        });

        let started = Instant::now();
        let (code, cancelled) = wait_with_cancel(&mut child, pgid, &flag);
        assert!(cancelled, "应识别为取消");
        assert_eq!(code, EXIT_CANCELLED);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "SIGTERM 后应快速退出，实际耗时 {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn wait_with_cancel_returns_normal_exit_code() {
        let mut child = Command::new("true").process_group(0).spawn().expect("spawn true");
        let pgid = child.id() as i32;
        let flag = AtomicBool::new(false);
        let (code, cancelled) = wait_with_cancel(&mut child, pgid, &flag);
        assert!(!cancelled);
        assert_eq!(code, 0);
    }
}
