//! apt dry-run（`-s` / `--simulate`）输出解析器（对应系分 MOD-Txn / DEC-04）
//!
//! 把 `apt-get install -s` / `apt-get remove -s` 的标准输出解析为事务变更集。
//!
//! # 解析依据（真实采样，apt 3.0.3 / LC_ALL=C）
//!
//! - 全新安装：`Inst htop (3.4.1-5 Debian:13.7/stable [amd64])`
//! - 升级（带旧版本方括号）：`Inst openjdk-21-jdk [21.0.12+1-1] (21.0.13+9-1 ... [amd64])`
//! - 移除：`Remv apm [1.3.4.0]`
//! - 清除：`Purg <pkg>`
//! - 配置（重复项，跳过）：`Conf htop (3.4.1-5 ...)`
//! - 体积（可选，本环境 simulate 可能省略）：`Need to get 12.3 MB of archives.`
//! - 磁盘变化：`After this operation, 3,456 kB of additional disk space will be used.`
//!   或释放：`After this operation, 1,234 kB of disk space will be freed.`
//!
//! # 健壮性（对应 TR-05）
//! 体积行缺失时降级为 0，不影响变更集解析；未知行跳过不告警。

use crate::model::{Change, TxnOp};

/// 解析 dry-run 输出的结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRunResult {
    /// 变更集（按输出顺序）
    pub changes: Vec<Change>,
    /// 下载体积（字节；未出现则为 0）
    pub download_bytes: u64,
    /// 磁盘净变化（字节；正=占用更多，负=释放）
    pub net_disk_delta: i64,
}

/// 解析一行 `Need to get ...` → 字节数
fn parse_need_to_get(line: &str) -> Option<u64> {
    // 形如: Need to get 12.3 MB of archives.
    let line = line.trim();
    if !line.starts_with("Need to get") {
        return None;
    }
    parse_size_tokens(&line["Need to get".len()..])
}

/// 解析 `After this operation, ...` → 磁盘变化（返回带符号字节）
fn parse_after_operation(line: &str) -> Option<i64> {
    let line = line.trim();
    if !line.starts_with("After this operation,") {
        return None;
    }
    // 两种形态：
    //   占更多: "... X additional disk space will be used."
    //   释放:   "... X disk space will be freed."
    let positive = line.contains("will be used");
    let negative = line.contains("will be freed");
    let bytes = parse_size_tokens(line)? as i64;
    if negative {
        Some(-bytes)
    } else if positive {
        Some(bytes)
    } else {
        None
    }
}

/// 从 `After this operation,` 后/`Need to get` 后的 token 中提取 "数字 单位" 并换算字节
fn parse_size_tokens(after_prefix: &str) -> Option<u64> {
    // 预期 token 序列：`12.3 MB of archives.` 或 `3,456 kB of additional disk space ...`
    // 取第一个数字与第一个单位
    let mut num: Option<f64> = None;
    let mut unit: Option<String> = None;
    for tok in after_prefix.split_whitespace() {
        // 数字可能带千分位逗号（3,456）或小数（12.3）
        let cleaned = tok.replace(',', "");
        if num.is_none() {
            if let Ok(v) = cleaned.parse::<f64>() {
                num = Some(v);
                continue;
            }
        } else if unit.is_none() {
            // 常见单位：kB / MB / GB / B
            let u = cleaned.trim_end_matches('.').to_string();
            if ["B", "kB", "MB", "GB"].contains(&u.as_str()) {
                unit = Some(u);
                break;
            }
        }
    }
    let num = num?;
    let unit = unit?;
    let factor = match unit.as_str() {
        "B" => 1.0,
        "kB" => 1000.0,
        "MB" => 1000.0 * 1000.0,
        "GB" => 1000.0 * 1000.0 * 1000.0,
        _ => return None,
    };
    Some((num * factor).round() as u64)
}

/// 判断一个 token 是否像 Debian 版本号（而非架构名等）。
///
/// Debian 版本号总是以数字开头；架构名（amd64/arm64/all）以字母开头。
/// 用此判据区分 `Inst pkg [1.2-3] (2.0 ...) [amd64]` 中的源版本与架构方括号。
fn looks_like_version(s: &str) -> bool {
    s.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
}

/// 解析 `Inst` / `Remv` / `Purg` / `Upg` 变更行。
///
/// 返回 `(包名, action, from_ver, to_ver)`。无法识别时返回 None。
fn parse_change_line(line: &str) -> Option<Change> {
    let line = line.trim();
    // 统一按 "前缀 包名 (..." 或 "前缀 包名 [..." 解析
    let (action, rest) = if let Some(r) = line.strip_prefix("Inst ") {
        ("install", r)
    } else if let Some(r) = line.strip_prefix("Remv ") {
        ("remove", r)
    } else if let Some(r) = line.strip_prefix("Purg ") {
        ("purge", r)
    } else if let Some(r) = line.strip_prefix("Upg ") {
        ("upgrade", r)
    } else {
        return None; // Conf 等跳过
    };

    // rest 形如: `pkg [from] (to ...)` 或 `pkg [ver]` 或 `pkg (to ...)`
    // 先取出包名：包名不含空格，取第一个词
    let rest = rest.trim_start();
    let pkg_end = rest
        .find(|c: char| c.is_whitespace())
        .unwrap_or(rest.len());
    let pkg = &rest[..pkg_end];
    if pkg.is_empty() {
        return None;
    }
    let remainder = &rest[pkg_end..];

    // 提取 [from_ver]（可选）
    // 注意：方括号也可能是架构名 `[amd64]`（不含源版本时）。
    // 判据：版本号以数字开头，架构名（amd64/arm64/all）以字母开头。
    let mut from_ver: Option<String> = None;
    let mut to_ver: Option<String> = None;
    if let Some(open) = remainder.find('[') {
        let close = remainder[open..].find(']').map(|i| open + i).unwrap_or(remainder.len());
        let inner = remainder[open + 1..close].trim().to_string();
        if looks_like_version(&inner) {
            from_ver = Some(inner);
        }
    }
    // 提取 (to_ver)（可选）：括号内 `版本号 分发说明...`，只取第一个 token（版本号）
    if let Some(open) = remainder.find('(') {
        let close = remainder[open..].find(')').map(|i| open + i).unwrap_or(remainder.len());
        let inner = remainder[open + 1..close].trim();
        if let Some(ver) = inner.split_whitespace().next() {
            if looks_like_version(ver) {
                to_ver = Some(ver.to_string());
            }
        }
    }

    // 动作规范化：
    // - "install" 若带 from_ver（有方括号）实为升级
    // - "upgrade" 保留
    let final_action = if action == "install" && from_ver.is_some() {
        "upgrade"
    } else {
        action
    };

    Some(Change {
        pkg: pkg.to_string(),
        action: final_action.to_string(),
        from_ver,
        to_ver,
    })
}

/// 把整段 dry-run 输出解析为 [`DryRunResult`]。
pub fn parse_dry_run(output: &str) -> DryRunResult {
    let mut changes = Vec::new();
    let mut download_bytes = 0u64;
    let mut net_disk_delta = 0i64;

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(c) = parse_change_line(line) {
            changes.push(c);
        } else if let Some(b) = parse_need_to_get(line) {
            download_bytes = b;
        } else if let Some(d) = parse_after_operation(line) {
            net_disk_delta = d;
        } else if trimmed.starts_with("Purg ") {
            // parse_change_line 已覆盖 Purg，此处防御
        }
    }

    DryRunResult {
        changes,
        download_bytes,
        net_disk_delta,
    }
}

/// 由操作类型 + 包名列表构造"等效命令"（FR-12，M3 展示用）
pub fn equivalent_command(op: TxnOp, packages: &[String]) -> String {
    let op_str = op.to_string();
    format!("apt-get {op_str} -s {}", packages.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_new_install() {
        let out = "Reading package lists...
Building dependency tree...
The following NEW packages will be installed:
  htop
Inst htop (3.4.1-5 Debian:13.7/stable [amd64])
Conf htop (3.4.1-5 Debian:13.7/stable [amd64])
0 upgraded, 1 newly installed, 0 to remove and 7 not upgraded.";
        let r = parse_dry_run(out);
        assert_eq!(r.changes.len(), 1);
        assert_eq!(r.changes[0].pkg, "htop");
        assert_eq!(r.changes[0].action, "install");
        assert_eq!(r.changes[0].to_ver.as_deref(), Some("3.4.1-5"));
        assert_eq!(r.changes[0].from_ver, None);
    }

    #[test]
    fn parses_upgrade_with_from_ver() {
        let out = "Inst openjdk-21-jdk [21.0.12.1+1-1~deb13u1] (21.0.13+9-1~deb13u2 Debian-Security:13/stable-security [amd64]) []";
        let r = parse_dry_run(out);
        assert_eq!(r.changes.len(), 1);
        assert_eq!(r.changes[0].pkg, "openjdk-21-jdk");
        assert_eq!(r.changes[0].action, "upgrade");
        assert_eq!(r.changes[0].from_ver.as_deref(), Some("21.0.12.1+1-1~deb13u1"));
        assert_eq!(r.changes[0].to_ver.as_deref(), Some("21.0.13+9-1~deb13u2"));
    }

    #[test]
    fn parses_remove_with_chain() {
        // 真实采样：remove bash 连带移除 apm/apm-store
        let out = "The following packages will be REMOVED:
Remv apm-store [1.1.1]
Remv apm [1.3.4.0]
Remv bash [5.2.37-2+b10]";
        let r = parse_dry_run(out);
        assert_eq!(r.changes.len(), 3);
        assert_eq!(r.changes[0].action, "remove");
        assert_eq!(r.changes[0].pkg, "apm-store");
        assert_eq!(r.changes[0].from_ver.as_deref(), Some("1.1.1"));
        // 用户请求的包 bash 在最后
        assert_eq!(r.changes[2].pkg, "bash");
    }

    #[test]
    fn skips_conf_lines() {
        let out = "Inst a (1.0 [amd64])
Conf a (1.0 [amd64])
Inst b (2.0 [amd64])";
        let r = parse_dry_run(out);
        assert_eq!(r.changes.len(), 2); // Conf 被跳过
    }

    #[test]
    fn parses_download_and_disk() {
        let out = "Need to get 12.3 MB of archives.
After this operation, 3,456 kB of additional disk space will be used.
Inst a (1.0 [amd64])";
        let r = parse_dry_run(out);
        assert_eq!(r.download_bytes, 12_300_000);
        assert_eq!(r.net_disk_delta, 3_456_000);
    }

    #[test]
    fn parses_disk_freed_negative() {
        let out = "After this operation, 1,234 kB of disk space will be freed.
Remv a [1.0]";
        let r = parse_dry_run(out);
        assert_eq!(r.net_disk_delta, -1_234_000);
    }

    #[test]
    fn missing_volume_defaults_zero() {
        let out = "Inst a (1.0 [amd64])";
        let r = parse_dry_run(out);
        assert_eq!(r.download_bytes, 0);
        assert_eq!(r.net_disk_delta, 0);
    }

    #[test]
    fn empty_output_yields_empty() {
        let r = parse_dry_run("");
        assert!(r.changes.is_empty());
        assert_eq!(r.download_bytes, 0);
    }

    #[test]
    fn txn_op_removal_classification() {
        assert!(TxnOp::Remove.is_removal());
        assert!(TxnOp::Purge.is_removal());
        assert!(!TxnOp::Install.is_removal());
    }

    #[test]
    fn equivalent_cmd_format() {
        let pkgs = vec!["a".to_string(), "b".to_string()];
        let cmd = equivalent_command(TxnOp::Install, &pkgs);
        assert_eq!(cmd, "apt-get install -s a b");
    }
}
