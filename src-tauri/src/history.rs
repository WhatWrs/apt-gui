//! history.log 解析（对应系分 MOD-History / FR-08 / IF-06）
//!
//! `/var/log/apt/history.log` 是**用户可见历史主源**（0644，普通用户可读，零提权）。
//! 本模块把其解析为发行版中立的 [`HistoryEntry`]，与自建 AuditRecord 合并后供前端展示。
//!
//! # 实际格式（Debian 13 / apt 3.0.3 实测）
//! 记录以空行分隔，字段名固定英文（不受 locale 影响）：
//! ```text
//! Start-Date: 2026-10-28  14:58:38        ← YYYY-MM-DD + 两个空格 + HH:MM:SS
//! Commandline: apt install -y foo.deb
//! Requested-By: what (1000)
//! Install: pkg1:amd64 (4.1.13.26), pkg2:amd64 (1.0.3-1, automatic)
//! Upgrade: pkg:amd64 (1.0, 2.0)           ← (旧, 新)
//! Remove: pkg:amd64 (3.0-1)
//! End-Date: 2026-10-28  14:58:57
//! ```
//! 动作行 `Install:/Remove:/Upgrade:/Downgrade:` 为逗号分隔列表，
//! 每项 `pkg:arch (newver[, oldver][, automatic])`。一条记录可有多个动作行。

use crate::model::HistoryEntry;

/// 把 history.log 文件内容解析为历史条目（每包每动作一条）。
///
/// 纯函数，便于单测。解析失败的记录跳过，不阻断整文件。
pub fn parse_history_log(content: &str) -> Vec<HistoryEntry> {
    let mut entries = Vec::new();
    // 按空行分段记录
    let records: Vec<&str> = content.split("\n\n").collect();
    for rec in records {
        parse_record(rec, &mut entries);
    }
    entries
}

/// 解析单条记录，产出历史条目。
fn parse_record(rec: &str, out: &mut Vec<HistoryEntry>) {
    let mut start = String::new();
    let mut actor = String::new();
    // 动作行：先收集 (动作, 行内容)，避免穿插顺序问题
    let mut actions: Vec<(&str, &str)> = Vec::new();

    for line in rec.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "Start-Date" => start = value.to_string(),
            "Requested-By" => {
                // `what (1000)` → 取用户名
                actor = value.split_whitespace().next().unwrap_or(value).to_string();
            }
            "Install" | "Remove" | "Upgrade" | "Downgrade" => {
                actions.push((key, value));
            }
            _ => {}
        }
    }

    for (op, value) in actions {
        parse_action_line(op, value, &start, &actor, out);
    }
}

/// 解析单条动作行（`pkg:arch (ver...), pkg:arch (ver...)`）。
fn parse_action_line(
    op: &str,
    value: &str,
    start: &str,
    actor: &str,
    out: &mut Vec<HistoryEntry>,
) {
    // 按逗号分割每项。注意版本括号内也可能含逗号（`(1.0, 2.0)`），
    // 但项与项之间是 `), ` 分隔。稳妥做法：按 `), ` 切分。
    for item in split_items(value) {
        let Some((pkg_arch, paren)) = split_pkg_paren(item) else {
            continue;
        };
        let pkg = pkg_arch
            .split(':')
            .next()
            .unwrap_or(pkg_arch)
            .trim()
            .to_string();
        let version = version_summary(op, paren);
        out.push(HistoryEntry {
            ts: start.to_string(),
            actor: actor.to_string(),
            op: op.to_ascii_lowercase(),
            pkg,
            version,
            source: "history.log".into(),
        });
    }
}

/// 按**括号深度为 0** 的逗号切分动作项（避免误切版本括号内的逗号，如 `(1.0, 2.0)`）。
fn split_items(value: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, c) in value.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                items.push(value[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    items.push(value[start..].trim());
    items.retain(|s| !s.is_empty());
    items
}

/// 拆出 `pkg:arch` 与括号内容 `(ver, ...)`。
/// 返回 (包名部分, 括号内容)，括号内容去掉首尾括号。
fn split_pkg_paren(item: &str) -> Option<(&str, &str)> {
    let item = item.trim();
    let open = item.find('(')?;
    let close = item.rfind(')')?;
    if close <= open {
        return None;
    }
    let pkg_arch = item[..open].trim();
    let paren = item[open + 1..close].trim();
    Some((pkg_arch, paren))
}

/// 生成版本摘要。
/// - Install / Remove：新版本（Remove 是移除时版本）。
/// - Upgrade / Downgrade：`旧 → 新`。
fn version_summary(op: &str, paren: &str) -> String {
    let mut parts = paren.split(',').map(|s| s.trim()).filter(|s| !s.is_empty());
    let first = parts.next().unwrap_or("");
    match op {
        "Upgrade" | "Downgrade" => {
            let old = first;
            let new = parts.next().unwrap_or("");
            if old.is_empty() && new.is_empty() {
                "—".to_string()
            } else if new.is_empty() {
                old.to_string()
            } else {
                format!("{old} → {new}")
            }
        }
        _ => {
            if first.is_empty() {
                "—".to_string()
            } else {
                first.to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_returns_nothing() {
        assert!(parse_history_log("").is_empty());
    }

    #[test]
    fn parse_single_install_record() {
        let content = "\
Start-Date: 2026-10-28  14:58:38
Commandline: apt install -y wechat.deb
Requested-By: what (1000)
Install: wechat:amd64 (4.1.13.26)
End-Date: 2026-10-28  14:58:57

";
        let e = parse_history_log(content);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].op, "install");
        assert_eq!(e[0].pkg, "wechat");
        assert_eq!(e[0].version, "4.1.13.26");
        assert_eq!(e[0].actor, "what");
        assert_eq!(e[0].source, "history.log");
        assert!(e[0].ts.contains("2026-10-28"));
    }

    #[test]
    fn parse_multiple_items_and_actions() {
        let content = "\
Start-Date: 2026-10-30  10:23:06
Commandline: apt-get install -y python3-aiopurpleair
Requested-By: what (1000)
Install: python3-h2:amd64 (4.2.0-1, automatic), python3-click:amd64 (8.2.0-1, automatic)
End-Date: 2026-10-30  10:23:30

";
        let e = parse_history_log(content);
        assert_eq!(e.len(), 2, "两个包应产出两条");
        assert_eq!(e[0].pkg, "python3-h2");
        assert_eq!(e[1].pkg, "python3-click");
        // 自动安装标记不影响版本提取
        assert_eq!(e[0].version, "4.2.0-1");
    }

    #[test]
    fn parse_upgrade_old_to_new() {
        let content = "\
Start-Date: 2026-10-29  08:58:49
Commandline: /usr/bin/apt install -y ctyun.deb
Requested-By: what (1000)
Upgrade: ctyunclouddeskpublic:amd64 (4.1.0.1346, 4.1.0.1417)
End-Date: 2026-10-29  08:59:27

";
        let e = parse_history_log(content);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].op, "upgrade");
        assert_eq!(e[0].version, "4.1.0.1346 → 4.1.0.1417");
    }

    #[test]
    fn parse_remove() {
        let content = "\
Start-Date: 2026-10-30  10:57:23
Commandline: apt-get remove -y zip
Requested-By: what (1000)
Remove: zip:amd64 (3.0-15+deb13u1)
End-Date: 2026-10-30  10:57:30

";
        let e = parse_history_log(content);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].op, "remove");
        assert_eq!(e[0].pkg, "zip");
    }

    #[test]
    fn parse_record_without_requested_by() {
        let content = "\
Start-Date: 2026-10-01  00:00:00
Install: foo:amd64 (1.0)
End-Date: 2026-10-01  00:00:05

";
        let e = parse_history_log(content);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].actor, "", "无 Requested-By 时 actor 为空");
        assert_eq!(e[0].op, "install");
    }

    #[test]
    fn version_summary_helpers() {
        assert_eq!(version_summary("Upgrade", "1.0, 2.0"), "1.0 → 2.0");
        assert_eq!(version_summary("Install", "1.0-1"), "1.0-1");
        assert_eq!(version_summary("Remove", "3.0-1"), "3.0-1");
        assert_eq!(version_summary("Upgrade", "1.0"), "1.0"); // 缺旧版本时仅新
        assert_eq!(version_summary("Install", ""), "—");
    }
}
