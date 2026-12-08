//! F4：polkit 临时授权对账
//!
//! policy 对活跃会话使用 `auth_admin_keep` 后，polkit 会把一次授权保持
//! **固定 5 分钟**（126 版源码写死，不可配置）。本模块负责按用户在设置里
//! 选择的 0–5 分钟**提前撤销**本应用自己那条授权：
//!
//! - 只枚举调用方所在会话（`unix-session` 主体；polkit 不接受进程主体）；
//! - 只处理 action 为 [`ACTION_ID`]、subject pid 等于本进程的授权项；
//! - 只按 id 逐条撤销，绝不调用批量撤销接口；
//! - 撤销失败只记录并降级为「系统最长 5 分钟」，不影响主操作结果。
//!
//! 语义：窗口从系统记录的授权时刻 `time_granted` 起算，不随后续操作延长。
//! N=0 时每次提权执行结束后立即撤销；N=5 时不额外计时，交给系统过期。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

/// 与 `deploy/org.aptgui.policy` 中的 action id 保持一致。
const ACTION_ID: &str = "org.aptgui.manage-packages";
/// polkit 126 的临时授权上限（`expiration_seconds = 5 * 60`，上游源码）。
const MAX_MINUTES: u8 = 5;
/// 调度线程最长睡眠间隔：设置变更后最多延迟这么久生效。
const MAX_SLEEP_SECS: u64 = 5;

const POLKIT_DEST: &str = "org.freedesktop.PolicyKit1";
const POLKIT_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const POLKIT_IFACE: &str = "org.freedesktop.PolicyKit1.Authority";

/// polkit 主体：`(sa{sv})`
#[derive(Debug, serde::Serialize, serde::Deserialize, zbus::zvariant::Type)]
struct PolkitSubject {
    kind: String,
    details: HashMap<String, OwnedValue>,
}

/// 一条临时授权：`(ss(sa{sv})tt)`
#[derive(Debug, serde::Deserialize, zbus::zvariant::Type)]
struct TempAuthorization {
    id: String,
    action_id: String,
    subject: PolkitSubject,
    time_granted: u64,
    /// 仅用于与 D-Bus 返回结构对齐（polkit 固定 5 分钟，业务按设置提前撤销）。
    #[allow(dead_code)]
    time_expires: u64,
}

/// 共享的保持策略。`Clone` 只是 Arc 复制，可由 backend 与 Tauri 状态共同持有。
#[derive(Clone)]
pub struct Retention {
    inner: Arc<RetentionInner>,
}

struct RetentionInner {
    minutes: AtomicU8,
    /// 每次重新调度 +1；旧线程看到不一致就退出，避免重复撤销。
    epoch: AtomicU64,
}

impl Retention {
    pub fn new(minutes: u8) -> Self {
        Self {
            inner: Arc::new(RetentionInner {
                minutes: AtomicU8::new(minutes.min(MAX_MINUTES)),
                epoch: AtomicU64::new(0),
            }),
        }
    }

    /// 测试 / 合成后端用：不接触 D-Bus。
    pub fn disabled() -> Self {
        Self::new(0)
    }

    pub fn minutes(&self) -> u8 {
        self.inner.minutes.load(Ordering::SeqCst)
    }

    /// 保存设置后调用。改成 0 立即撤销；改成 1–4 重新计时；5 交给系统。
    pub fn set_minutes(&self, minutes: u8) {
        let minutes = minutes.min(MAX_MINUTES);
        self.inner.minutes.store(minutes, Ordering::SeqCst);
        // 先作废旧调度线程，再按新值决定是否启动新的。
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        if minutes == 0 {
            self.revoke_expired(0);
        } else if minutes < MAX_MINUTES {
            self.spawn_scheduler(minutes);
        }
    }

    /// 每次提权执行结束后调用（成功、失败、取消都算）。
    pub fn after_run(&self) {
        let minutes = self.minutes();
        if minutes == 0 {
            // N=0 必须同步撤销：下一次操作不能复用这次授权。
            self.revoke_expired(0);
        } else if minutes < MAX_MINUTES {
            self.spawn_scheduler(minutes);
        }
    }

    /// 同步撤销本应用已经到期的临时授权。
    fn revoke_expired(&self, minutes: u8) {
        let Some(sid) = session_id() else {
            eprintln!("[apt-gui] 无法确定当前会话，跳过撤销 polkit 临时授权");
            return;
        };
        let auths = match enumerate_session(&sid) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("[apt-gui] {e}");
                return;
            }
        };
        let now = now_unix();
        for auth in auths.into_iter().filter(is_ours) {
            let deadline = auth
                .time_granted
                .saturating_add(u64::from(minutes) * 60);
            if minutes == 0 || deadline <= now {
                if let Err(e) = revoke_by_id(&auth.id) {
                    eprintln!("[apt-gui] 撤销临时授权失败: {e}");
                }
            }
        }
    }

    /// 启动调度线程：在每条授权到期时重新枚举并撤销，直到没有本应用的授权。
    fn spawn_scheduler(&self, minutes: u8) {
        let epoch = self.inner.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let inner = self.inner.clone();
        std::thread::spawn(move || loop {
            if inner.epoch.load(Ordering::SeqCst) != epoch {
                return; // 设置已变或已有更新的调度
            }
            let Some(sid) = session_id() else {
                eprintln!("[apt-gui] 无法确定当前会话，停止撤销调度");
                return;
            };
            let auths = match enumerate_session(&sid) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("[apt-gui] {e}");
                    return;
                }
            };
            let now = now_unix();
            let mine: Vec<TempAuthorization> = auths.into_iter().filter(is_ours).collect();
            if mine.is_empty() {
                return;
            }
            let mut next_deadline: Option<u64> = None;
            for auth in mine {
                let deadline = auth
                    .time_granted
                    .saturating_add(u64::from(minutes) * 60);
                if deadline <= now {
                    if let Err(e) = revoke_by_id(&auth.id) {
                        // 失败就停手，交给系统在 5 分钟内自然过期，避免忙等重试。
                        eprintln!("[apt-gui] 撤销临时授权失败: {e}");
                        return;
                    }
                } else {
                    next_deadline =
                        Some(next_deadline.map_or(deadline, |d| d.min(deadline)));
                }
            }
            match next_deadline {
                None => return,
                Some(deadline) => {
                    let remaining = deadline.saturating_sub(now_unix());
                    std::thread::sleep(Duration::from_secs(
                        remaining.clamp(1, MAX_SLEEP_SECS),
                    ));
                }
            }
        });
    }
}

/// 本应用自己的临时授权：action 匹配且主体 pid 等于当前进程。
fn is_ours(auth: &TempAuthorization) -> bool {
    auth.action_id == ACTION_ID
        && auth
            .subject
            .details
            .get("pid")
            .and_then(|v| u32::try_from(v).ok())
            == Some(std::process::id())
}

/// 当前进程所在会话 id。优先 `XDG_SESSION_ID`，缺失时问 logind。
fn session_id() -> Option<String> {
    if let Ok(id) = std::env::var("XDG_SESSION_ID") {
        let id = id.trim();
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }
    logind_session_id()
}

/// `org.freedesktop.login1.Manager.GetSessionByPID` → `Session.Id`。
fn logind_session_id() -> Option<String> {
    logind_session_id_for_pid(std::process::id())
}

/// 按 pid 查会话 id（抽出来便于用真实总线验证签名）。
fn logind_session_id_for_pid(pid: u32) -> Option<String> {
    let conn = Connection::system().ok()?;
    let reply = conn
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetSessionByPID",
            // logind 由 GDBus 提供服务：消息体统一按参数元组发送，(u) 而不是 u
            &(pid,),
        )
        .ok()?;
    let path: OwnedObjectPath = reply.body().deserialize().ok()?;
    let reply = conn
        .call_method(
            Some("org.freedesktop.login1"),
            path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.Session", "Id"),
        )
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    String::try_from(value).ok()
}

/// 枚举调用方所在会话的临时授权。
///
/// polkit 126 只接受 `unix-session` 主体，并且会话必须与调用方一致；
/// 传进程主体会直接报错。这是需求 §7 之外实测确认的实现细节。
fn enumerate_session(session_id: &str) -> Result<Vec<TempAuthorization>, String> {
    let conn = Connection::system().map_err(|e| format!("连接系统总线失败: {e}"))?;
    let subject = PolkitSubject {
        kind: "unix-session".to_string(),
        details: HashMap::from([(
            "session-id".to_string(),
            string_value(session_id),
        )]),
    };
    let reply = conn
        .call_method(
            Some(POLKIT_DEST),
            POLKIT_PATH,
            Some(POLKIT_IFACE),
            "EnumerateTemporaryAuthorizations",
            // 实测：polkit 的 GDBus 服务端要求整条消息再包一层 struct，
            // 即消息签名必须是 ((sa{sv}))；直接传 &subject 会被 InvalidArgs 拒绝。
            &(subject,),
        )
        .map_err(|e| format!("枚举临时授权失败: {e}"))?;
    let auths: Vec<TempAuthorization> = reply
        .body()
        .deserialize()
        .map_err(|e| format!("解析临时授权失败: {e}"))?;
    Ok(auths)
}

/// 按 id 撤销一条授权。只用于枚举结果里属于本应用的条目。
fn revoke_by_id(id: &str) -> Result<(), String> {
    let conn = Connection::system().map_err(|e| format!("连接系统总线失败: {e}"))?;
    conn.call_method(
        Some(POLKIT_DEST),
        POLKIT_PATH,
        Some(POLKIT_IFACE),
        "RevokeTemporaryAuthorizationById",
        // 同样是 GDBus 服务：单个字符串参数也要放在元组里，签名为 (s)
        &(id,),
    )
    .map_err(|e| format!("撤销临时授权失败: {e}"))?;
    Ok(())
}

/// `OwnedValue` 没有直接实现 `From<String>`，先包一层 `Value` 再转。
fn string_value(s: &str) -> OwnedValue {
    OwnedValue::try_from(zbus::zvariant::Value::from(s))
        .expect("字符串一定能转成 OwnedValue")
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own_subject(pid: u32) -> PolkitSubject {
        PolkitSubject {
            kind: "unix-process".to_string(),
            details: HashMap::from([("pid".to_string(), OwnedValue::from(pid))]),
        }
    }

    fn auth(action: &str, subject: PolkitSubject) -> TempAuthorization {
        TempAuthorization {
            id: "id-1".into(),
            action_id: action.into(),
            subject,
            time_granted: 0,
            time_expires: 0,
        }
    }

    #[test]
    fn clamps_minutes_to_system_maximum() {
        assert_eq!(Retention::new(9).minutes(), MAX_MINUTES);
        assert_eq!(Retention::new(3).minutes(), 3);
    }

    #[test]
    fn only_recognises_own_action_and_process() {
        let pid = std::process::id();
        assert!(is_ours(&auth(ACTION_ID, own_subject(pid))));
        assert!(!is_ours(&auth("org.example.other", own_subject(pid))));
        assert!(!is_ours(&auth(ACTION_ID, own_subject(pid + 1))));
        assert!(!is_ours(&auth(
            ACTION_ID,
            PolkitSubject {
                kind: "unix-session".into(),
                details: HashMap::from([(
                    "session-id".to_string(),
                    string_value("2")
                )]),
            }
        )));
    }

    /// 真实总线冒烟：验证 zbus 序列化出的方法签名被 polkit 接受。
    /// 默认忽略（依赖桌面会话），手动执行：
    /// `cargo test polkit_session::tests::enumerate_on_real_bus -- --ignored`
    #[test]
    #[ignore = "需要系统总线与桌面会话"]
    fn enumerate_on_real_bus() {
        let sid = session_id().expect("应能确定当前会话");
        let auths = enumerate_session(&sid).expect("polkit 应接受本次调用");
        eprintln!("当前会话临时授权 {} 条", auths.len());
    }

    /// 真实总线冒烟：logind 查询签名。需要给一个确实属于某个会话的 pid：
    /// `APT_GUI_TEST_PID=$(loginctl show-session "$XDG_SESSION_ID" -p Leader --value) \
    ///   cargo test polkit_session::tests::logind_signature -- --ignored`
    #[test]
    #[ignore = "需要系统总线与桌面会话"]
    fn logind_signature() {
        let pid: u32 = std::env::var("APT_GUI_TEST_PID")
            .expect("需设置 APT_GUI_TEST_PID")
            .parse()
            .expect("pid 应为数字");
        let sid = logind_session_id_for_pid(pid).expect("logind 应能查到该 pid 的会话");
        eprintln!("pid {pid} 的会话 id = {sid}");
    }

    /// 真实总线冒烟：撤销接口的入参签名（用不存在的 id，应返回业务错误而非签名错误）。
    #[test]
    #[ignore = "需要系统总线与桌面会话"]
    fn revoke_signature() {
        let err = revoke_by_id("00000000000000000000000000000000").unwrap_err();
        eprintln!("撤销不存在的 id 返回: {err}");
        assert!(
            !err.contains("does not match expected type"),
            "D-Bus 入参签名不匹配: {err}"
        );
    }

    #[test]
    fn dbus_signatures_match_polkit_interface() {
        use zbus::zvariant::Type;
        // subject 结构体自身是 (sa{sv})；作为消息体时 polkit 要求再包一层，
        // 即实际发送的 &(subject,) 签名为 ((sa{sv}))（已用真实总线验证）。
        assert_eq!(
            <PolkitSubject as Type>::SIGNATURE.to_string(),
            "(sa{sv})"
        );
        assert_eq!(
            <(PolkitSubject,) as Type>::SIGNATURE.to_string(),
            "((sa{sv}))"
        );
        // 返回的授权数组
        assert_eq!(
            <TempAuthorization as Type>::SIGNATURE.to_string(),
            "(ss(sa{sv})tt)"
        );
        assert_eq!(
            <Vec<TempAuthorization> as Type>::SIGNATURE.to_string(),
            "a(ss(sa{sv})tt)"
        );
    }
}
