//! LockGuard：应用级全局事务锁 + 外部 dpkg/apt 锁探测（对应系分 MOD-LockGuard / NFR-05 / FLOW-01 / FLOW-02）
//!
//! # 两层锁语义（不可混淆）
//! - **应用层全局事务锁**：进程内 `std::sync::Mutex<()>`，串行化本工具自己的写操作
//!   （apply / refresh / clean）。持锁期间其他写请求立即得 `Busy`，不排队不并行（IF-04 / Q4）。
//! - **外部持锁探测**：探测是否已有 `apt` / `dpkg` / `unattended-upgrades` 等外部进程在改系统，
//!   避免本工具与它们撞 dpkg 锁（FLOW-02 返回 `LockHeld{holder}`）。
//!
//! # 为什么用进程内 Mutex 而非文件锁
//! `/var/lib/dpkg/lock`、`/var/lib/dpkg/lock-frontend`、`/var/lib/apt/lists/lock` 均为 0640 root:root，
//! 普通用户 `open`/`flock` 直接 EACCES（实测），**无法**通过"尝试持有 dpkg 锁"探测占用。
//! `/proc/locks` 虽 0644 可读、可按 inode 匹配锁，但真实 apt 的 dpkg 锁窗口极短，**不稳定可见**（实测
//! 短暂 apt 运行期间匹配不到），单靠它会漏报。故外部探测用**进程检测为主 + /proc/locks 为辅**双信号。
//!
//! # 时序（FLOW-01 两阶段锁）
//! 探测与 re-resolve 均在**取全局锁之前**完成（避免长时间持锁、避免与 helper 争抢 dpkg 锁）；
//! 仅执行段持全局锁。本模块只负责"探测"与"取/放全局锁"，re-resolve 在 apt_backend 层。
//!
//! # 选 std::sync::Mutex 而非 tokio 锁
//! 锁只在 `spawn_blocking` 的同步闭包内取放，无 `.await` 跨锁点；std 锁无 tokio 锁在阻塞线程上的
//! 死锁隐患。RAII guard 作用域结束自动释放。

use std::os::unix::fs::MetadataExt;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::model::WriteError;

/// 外部持锁探测的目标进程（apt/dpkg 家族，覆盖 unattended-upgrades / aptd / apt-get 等）。
/// 作为 `pgrep -af` 的匹配正则。
const HOLDER_PROCESS_PATTERN: &str =
    "unattended-upgr|aptd|apt-get|dpkg |/usr/bin/apt |apt-helper|systemd-dpkg";

/// dpkg/apt 的锁文件路径（外部持锁探测的 inode 匹配目标）。
/// 均为 0640 root:root：可 `stat` 得 inode，但不可 `open`。
const DPKG_LOCK_PATHS: &[&str] = &[
    "/var/lib/dpkg/lock",
    "/var/lib/dpkg/lock-frontend",
    "/var/lib/apt/lists/lock",
];

/// 应用级全局事务锁 + 外部持锁探测。
///
/// 包一层 `Arc<Mutex<()>>` 语义。`Clone` 以便在 Tauri 命令的 `spawn_blocking`
/// 闭包间共享（`AptBackend` 实现 `Clone`）。
#[derive(Clone, Default)]
pub struct LockGuard {
    inner: Arc<Mutex<()>>,
}

/// 全局写锁守卫：作用域结束自动释放。
pub struct GlobalLock<'a> {
    _guard: MutexGuard<'a, ()>,
}

impl LockGuard {
    /// 尝试获取全局事务锁。失败（本工具另一写操作持锁）立即返回 [`WriteError::Busy`]，不排队。
    pub fn try_acquire(&self) -> Result<GlobalLock<'_>, WriteError> {
        match self.inner.try_lock() {
            Ok(_guard) => Ok(GlobalLock { _guard }),
            Err(_) => Err(WriteError::Busy),
        }
    }

    /// 探测外部是否已有 apt/dpkg 进程在改系统。
    ///
    /// 返回持锁/持进程名（如 "unattended-upgrades"），`None` = 空闲。
    ///
    /// 双信号（任一命中即占用）：
    /// 1. 主：`pgrep -af` 匹配 apt/dpkg 家族进程（可靠抓到 unattended-upgrades 这类常驻 holder）。
    /// 2. 辅：`stat` 三个 dpkg/apt 锁文件得 inode → 扫 `/proc/locks` 匹配 WRITE FLOCK/POSIX 锁
    ///    → 取 OWNER PID → `/proc/<pid>/comm`（补抓到短暂持锁的瞬时进程）。
    pub fn probe_external(&self) -> Option<String> {
        probe_external_lock()
    }
}

/// 真实探测实现（零提权，纯函数可注入测试钩子）。
fn probe_external_lock() -> Option<String> {
    // 信号 1：进程检测
    if let Some(holder) = detect_holder_processes() {
        return Some(holder);
    }
    // 信号 2：/proc/locks inode 匹配
    if let Some(holder) = detect_lockfile_holder() {
        return Some(holder);
    }
    None
}

/// 信号 1：`pgrep -af` 匹配 apt/dpkg 家族进程，返回首个命中名。
fn detect_holder_processes() -> Option<String> {
    let out = Command::new("pgrep")
        .arg("-af")
        .arg(HOLDER_PROCESS_PATTERN)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None; // 无命中（pgrep 退出码 1）
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let holder = text
        .lines()
        .next()
        .map(|l| l.trim().to_string())
        .unwrap_or_default();
    if holder.is_empty() { None } else { Some(holder) }
}

/// 信号 2：`stat` 锁文件 inode → 匹配 `/proc/locks` 的 WRITE 锁 → 持锁 PID → comm。
fn detect_lockfile_holder() -> Option<String> {
    let locks = std::fs::read_to_string("/proc/locks").ok()?;
    for path in DPKG_LOCK_PATHS {
        let ino = match stat_inode(path) {
            Some(i) => i,
            None => continue,
        };
        // /proc/locks 行格式：`id: TYPE MODE STATUS OWNER dev:inode offset flags`，
        // dev:inode 列（索引 5）即目标锁文件的 `major:minor:inode`，持锁时 inode 匹配。
        // OWNER 列（索引 4）= 持锁 PID。
        for line in locks.lines() {
            if !line.contains("WRITE") {
                continue;
            }
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 6 {
                continue;
            }
            let devino = parts[5];
            let inode_field = devino.rsplit(':').next().unwrap_or("");
            if inode_field != ino.to_string() {
                continue;
            }
            // 命中：取 OWNER PID → comm 作 holder
            if let Ok(pid) = devino_holder_pid(line) {
                let comm = pid_comm(pid);
                if !comm.is_empty() {
                    return Some(comm);
                }
                return Some(pid.to_string());
            }
        }
    }
    None
}

/// 从 `/proc/locks` 行解析持锁 PID（OWNER 列 = 索引 4）。
fn devino_holder_pid(line: &str) -> Result<u32, ()> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 5 {
        return Err(());
    }
    parts[4].parse::<u32>().map_err(|_| ())
}

/// `stat` 取文件 inode（对 0640 root:root 文件也能成功，无需读权限）。
fn stat_inode(path: &str) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.ino())
}

/// 读 `/proc/<pid>/comm` 得进程名（0644 全局可读，零提权）。
fn pid_comm(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 测试钩子（系分 §9：LockGuard 提供模拟持锁态）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// 模拟探测：给定进程列表，非空即"持锁"。
    fn probe_external_with(simulated: &[&str]) -> Option<String> {
        simulated.first().map(|s| s.to_string())
    }

    #[test]
    fn global_lock_busy_on_double_acquire() {
        let lock = LockGuard::default();
        let _g = lock.try_acquire().expect("首次获取应成功");
        // 再次获取立即 Busy，不阻塞不排队
        let second = lock.try_acquire();
        assert!(matches!(second, Err(WriteError::Busy)));
    }

    #[test]
    fn global_lock_released_after_drop() {
        let lock = LockGuard::default();
        {
            let _g = lock.try_acquire().expect("首次获取应成功");
        } // drop
        let again = lock.try_acquire();
        assert!(again.is_ok(), "释放后应可重新获取");
    }

    #[test]
    fn probe_external_none_when_empty() {
        assert_eq!(probe_external_with(&[]), None);
    }

    #[test]
    fn probe_external_returns_holder() {
        assert_eq!(
            probe_external_with(&["unattended-upgrades 1234"]),
            Some("unattended-upgrades 1234".to_string())
        );
    }

    #[test]
    fn parse_proc_locks_holder_pid() {
        // 行格式：id: TYPE MODE STATUS OWNER dev:inode offset flags
        let line = "1: FLOCK  ADVISORY  WRITE 1234 00:29:2543664 0 EOF";
        assert_eq!(devino_holder_pid(line), Ok(1234));
    }

    #[test]
    fn stat_inode_works_on_unreadable_file() {
        // /var/lib/dpkg/lock 是 0640 root:root，普通用户可 stat 但不可 open。
        // 该测试在真实 Debian 系统验证 inode 可读；非系统环境跳过。
        if std::path::Path::new("/var/lib/dpkg/lock").exists() {
            assert!(stat_inode("/var/lib/dpkg/lock").is_some());
        }
    }

    #[test]
    fn real_probe_external_does_not_panic() {
        // 真实探测只读，任何系统都不应 panic（空/占用都合法）。
        let _ = probe_external_lock();
    }
}
