//! AuditStore：自建运行审计记录（对应系分 DATA-04 / MOD-History 辅助）
//!
//! history.log（系统 apt 日志）是用户可见历史**主源**；AuditRecord 是**本工具自身的**
//! 运行审计，仅诊断用。M6 按用户决策持久化到应用数据目录，与 history.log 合并展示。
//!
//! # 落盘
//! - 目录：`app_data_dir`（Linux 下 `~/.local/share/<identifier>/`），**不需要 root**。
//! - 文件：`audit.jsonl`，**append-only JSON Lines**（每行一个 JSON 对象），追加写无需整文件锁。
//! - 每次 apply 进入执行段后落一条（成功 + 失败均落，失败带 error_code）。
//!   Busy / LockHeld / PreviewDrifted 不落——那些不是"执行过"。
//!
//! # 脱敏（NFR-04 / 系分 §9）
//! 写入前经 [`redact`] 处理，测试断言口令不出现在任何日志。

use std::path::PathBuf;

use crate::model::AuditRecord;

/// 审计存储：目录 + append-only JSONL 文件。
#[derive(Debug, Clone)]
pub struct AuditStore {
    dir: PathBuf,
}

impl AuditStore {
    /// 从数据目录构造。目录不存在则创建（在 lib.rs 注入 app_data_dir）。
    pub fn new(data_dir: PathBuf) -> Self {
        Self { dir: data_dir }
    }

    /// 审计文件路径（`<data_dir>/audit.jsonl`）。
    fn audit_path(&self) -> PathBuf {
        self.dir.join("audit.jsonl")
    }

    /// 落一条审计记录（脱敏后追加写）。失败仅返回错误，不 panic、不阻断主流程。
    pub fn record(&self, rec: &AuditRecord) -> Result<(), String> {
        if let Err(e) = std::fs::create_dir_all(&self.dir) {
            return Err(format!("创建审计目录失败: {e}"));
        }
        let mut sanitized = rec.clone();
        sanitized.actor = redact(&sanitized.actor);
        if let Some(code) = &sanitized.error_code {
            sanitized.error_code = Some(redact(code));
        }
        let line = serde_json::to_string(&sanitized)
            .map_err(|e| format!("序列化审计记录失败: {e}"))?;
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.audit_path())
            .map_err(|e| format!("打开审计文件失败: {e}"))?;
        f.write_all(line.as_bytes())
            .and_then(|_| f.write_all(b"\n"))
            .map_err(|e| format!("写审计记录失败: {e}"))
    }

    /// 读取全部审计记录（供 get_history 合并）。文件不存在/损坏返回空列表，不阻断。
    pub fn read_all(&self) -> Vec<AuditRecord> {
        let path = self.audit_path();
        let contents = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        contents
            .lines()
            .filter_map(|l| serde_json::from_str::<AuditRecord>(l.trim()).ok())
            .collect()
    }
}

/// 从可写审计的数据目录构造（默认取项目临时目录，供命令层/测试注入）。
pub fn default_audit_store(data_dir: PathBuf) -> AuditStore {
    AuditStore::new(data_dir)
}

// ---------------------------------------------------------------------------
// 脱敏（NFR-04）
// ---------------------------------------------------------------------------

/// 对口令/密钥类敏感信息脱敏（零新增依赖，逐 token 扫描）。
///
/// 当前审计记录无用户口令字段（polkit 口令由 agent 处理，不进本进程），但为防
/// 未来命令回显带出，仍做兜底：命中常见的口令/密钥形态则替换为 `[REDACTED]`。
///
/// 规则（不依赖 regex crate，用按空白 token 扫描）：
/// - `-p <值>` / `--password <值>` / `--password=<值>`：`-p`/`--password` 的后一 token 替换；
/// - `PASSWORD=<值>` / `password:<值>`：前缀为口令键的 token 整体替换；
/// - 长 hex/base64 密钥串（≥32 个 hex/字母数字字符）：整体替换。
pub fn redact(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    // 按 token 扫描，保留原空白分隔。
    // 先按行处理，行内按空白 token 处理。
    for line in s.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let mut i = 0;
        let mut rendered: Vec<String> = Vec::new();
        while i < tokens.len() {
            let t = tokens[i];
            let lower = t.to_ascii_lowercase();
            // 键值令牌：`password=<值>` / `--password=<值>` / `PASSWORD:xxx`
            if lower.starts_with("password=")
                || lower.starts_with("--password=")
                || lower.starts_with("password:")
            {
                rendered.push("[REDACTED]".to_string());
                i += 1;
                continue;
            }
            // 独立口令标志：`-p <值>` / `--password <值>`
            if t == "-p" || lower == "--password" {
                // 保留标志本身，替换下一个 token（若有）
                rendered.push(t.to_string());
                i += 1;
                if i < tokens.len() {
                    rendered.push("[REDACTED]".to_string());
                    i += 1;
                }
                continue;
            }
            // 长密钥串（疑似 hex/base64）
            if looks_like_secret(t) {
                rendered.push("[REDACTED]".to_string());
                i += 1;
                continue;
            }
            rendered.push(t.to_string());
            i += 1;
        }
        out.push_str(&rendered.join(" "));
        out.push('\n');
    }
    // 去掉末尾多出的换行（若原文有 trailing newline 也保留一条）
    while out.ends_with('\n') {
        out.pop();
    }
    out.push('\n');
    out
}

/// 是否为疑似密钥串：≥32 个 [0-9a-fA-F] 的 hex，或 ≥32 个字母数字的 base64 形态。
fn looks_like_secret(t: &str) -> bool {
    if t.len() < 32 {
        return false;
    }
    let hex = t
        .chars()
        .all(|c| c.is_ascii_hexdigit());
    if hex {
        return true;
    }
    // base64 形态：字母数字 + 可选 `+/=` 尾缀
    t.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AuditRecord;

    #[test]
    fn record_append_writes_jsonl() {
        let dir = std::env::temp_dir().join(format!("aptgui-audit-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = AuditStore::new(dir.clone());
        let rec = AuditRecord {
            txn_id: "txn-1".into(),
            ts: "2026-10-30T10:00:00Z".into(),
            actor: "gui".into(),
            op: "install".into(),
            result: "done".into(),
            error_code: None,
        };
        store.record(&rec).expect("record 不应失败");
        store.record(&rec).expect("二次 append 不应失败");

        let all = store.read_all();
        assert_eq!(all.len(), 2, "应读取两条 append 记录");
        assert_eq!(all[0].txn_id, "txn-1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_all_missing_file_returns_empty() {
        let dir = std::env::temp_dir().join(format!("aptgui-audit-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = AuditStore::new(dir.clone());
        assert!(store.read_all().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn redact_noop_on_clean() {
        assert_eq!(redact("gui"), "gui\n");
        assert_eq!(redact("install foo"), "install foo\n");
    }

    #[test]
    fn redact_hides_password_token_after_dash_p() {
        let r = redact("apt install -p S3cretPass foo");
        assert!(!r.contains("S3cretPass"), "口令不得出现在输出: {r}");
        assert!(r.contains("[REDACTED]"), "应被替换为 [REDACTED]: {r}");
    }

    #[test]
    fn redact_hides_password_equals_form() {
        let r = redact("PASSWORD=TopSecret123 call");
        assert!(!r.contains("TopSecret123"), "口令不得出现: {r}");
        assert!(r.contains("[REDACTED]"));
    }

    #[test]
    fn redact_hides_long_secret() {
        let r = redact("key a3f9c8d2e7b1a4f6c9d8e7b1a4f6c9d8e7b1a4f6c9d8 foo");
        assert!(!r.contains("a3f9c8d2e7b1"), "长密钥不得出现: {r}");
        assert!(r.contains("[REDACTED]"));
    }

    #[test]
    fn redact_keeps_short_words() {
        assert!(redact("gui install").contains("install"));
    }
}
