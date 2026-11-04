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
//! 体积行缺失时值为 0，但 `download_known` / `disk_known` 标记为 false，
//! 调用方据此改用估算值或显示"未知"，**不得把 0 当事实**。未知行跳过不告警。

use crate::model::{Change, SourceRefresh, TxnOp};

/// 解析 dry-run 输出的结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRunResult {
    /// 变更集（按输出顺序）
    pub changes: Vec<Change>,
    /// 下载体积（字节；未出现则为 0）
    pub download_bytes: u64,
    /// 磁盘净变化（字节；正=占用更多，负=释放）
    pub net_disk_delta: i64,
    /// apt 输出里是否真的出现了 `Need to get` 行。
    /// 为 false 时 0 不代表"无需下载"，调用方应改用估算值。
    pub download_known: bool,
    /// apt 输出里是否真的出现了 `After this operation` 行。
    pub disk_known: bool,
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
        // essential 由 parse_dry_run 依据 "essential packages will be removed"
        // 警告段统一标记，此处默认 false。
        essential: false,
    })
}

/// 把整段 dry-run 输出解析为 [`DryRunResult`]。
pub fn parse_dry_run(output: &str) -> DryRunResult {
    let mut changes = Vec::new();
    let mut download_bytes = 0u64;
    let mut net_disk_delta = 0i64;
    let mut download_known = false;
    let mut disk_known = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(c) = parse_change_line(line) {
            changes.push(c);
        } else if let Some(b) = parse_need_to_get(line) {
            download_bytes = b;
            download_known = true;
        } else if let Some(d) = parse_after_operation(line) {
            net_disk_delta = d;
            disk_known = true;
        } else if trimmed.starts_with("Purg ") {
            // parse_change_line 已覆盖 Purg，此处防御
        }
    }

    // 依据 "essential packages will be removed" 警告段标记 Essential 包
    let essential = parse_essential_packages(output);
    if !essential.is_empty() {
        for c in changes.iter_mut() {
            if essential.contains(&c.pkg) {
                c.essential = true;
            }
        }
    }

    DryRunResult {
        changes,
        download_bytes,
        net_disk_delta,
        download_known,
        disk_known,
    }
}

/// 从 dry-run 输出提取"将被卸载的 Essential 包名"集合（LC_ALL=C 下的英文输出）。
///
/// apt 在变更集含 Essential 包时会输出（卸载/清除/autoremove 场景）：
/// ```text
/// WARNING: The following essential packages will be removed.
/// This should NOT be done unless you know exactly what you are doing!
///   bash
/// ```
/// 信号行固定，其后缩进的行是包名（一个/多个）。我们据此识别 Essential 包，
/// 供前端预览阶段拦阻（GUI 不提供 `--allow-remove-essential` 绕过）。
fn parse_essential_packages(output: &str) -> std::collections::HashSet<String> {
    const SIG: &str = "WARNING: The following essential packages will be removed.";
    let mut set = std::collections::HashSet::new();
    let lines: Vec<&str> = output.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.trim() != SIG {
            continue;
        }
        // 信号行之后是先导说明行（非缩进），再跟缩进的包名列表（2 空格开头）。
        // 跳过说明行，收集后续所有缩进行的包名；遇空行或非缩进行终止。
        for next in lines[i + 1..].iter() {
            if next.is_empty() {
                break;
            }
            if next.starts_with("  ") {
                for name in next.split_whitespace() {
                    set.insert(name.to_string());
                }
            } else if set.is_empty() {
                // 尚未收集到任何包名 → 说明行，跳过
                continue;
            } else {
                break;
            }
        }
    }
    set
}

/// 由操作类型 + 包名列表构造"等效命令"（FR-12，M3 展示用）
pub fn equivalent_command(op: TxnOp, packages: &[String]) -> String {
    let op_str = op.to_string();
    if packages.is_empty() {
        format!("apt-get {op_str} -s")
    } else {
        format!("apt-get {op_str} -s {}", packages.join(" "))
    }
}

// ---------------------------------------------------------------------------
// M4：apt update 输出解析（FR-10 / AC-FR10-01）
// ---------------------------------------------------------------------------

/// 逐源解析 `apt update` 的输出（真实采样，apt 3.0.3 / LC_ALL=C）。
///
/// 输入为 apt update 的 stdout+stderr 合并文本。逐源状态以两类行呈现：
///
/// - 命中：`Hit:1 http://deb.debian.org/debian trixie InRelease`
/// - 获取：`Get:2 http://deb.debian.org/debian trixie/main amd64 Packages [3,456 kB]`
/// - 忽略（非本架构）：`Ign:3 ... Translation-en`
/// - 错误：`Err:4 http://deb.debian.org/debian trixie/main amd64 Packages`（下一行给原因）
///
/// 输出：按"源描述符"归并，成功（Hit/Get）为 ok，Err 为失败并附原因。
/// `total_ms` 为命令整体耗时（前端展示用）；`overall_ok` 为整体是否成功。
pub fn parse_update_output(output: &str, total_ms: u64, overall_ok: bool) -> Vec<SourceRefresh> {
    // 源描述符：去掉行首状态词与序号（`Hit:1` / `Get:2` / `Err:4`）后的剩余部分
    // 同一源多行（InRelease / Packages / Translation）用同一描述符归并。
    let mut sources: Vec<SourceRefresh> = Vec::new();
    let mut err_next_detail: Option<String> = None;

    for line in output.lines() {
        let line = line.trim();
        if let Some(rest) = line
            .strip_prefix("Hit:")
            .or_else(|| line.strip_prefix("Get:"))
            .or_else(|| line.strip_prefix("Ign:"))
        {
            // 去掉序号 `1 ...`，并归一化到"仓库"粒度（去文件类型词），
            // 使 InRelease/Packages/Translation-en 归并到同一源。
            let desc = normalize_descriptor(strip_index(rest));
            push_or_update(&mut sources, &desc, true, "ok");
            err_next_detail = None;
        } else if let Some(rest) = line.strip_prefix("Err:") {
            let desc = normalize_descriptor(strip_index(rest));
            push_or_update(&mut sources, &desc, false, "error");
            err_next_detail = Some(desc.to_string());
        } else if let Some(detail) = err_next_detail.take() {
            // Err 行的下一行通常给出具体原因
            let reason = line.trim();
            set_detail(&mut sources, &detail, format!("错误：{reason}"));
        }
    }

    // 命令整体失败但未捕获任何 Err 行（如无权限/无网络连接）：补一条总览
    if !overall_ok && sources.is_empty() {
        sources.push(SourceRefresh {
            name: "（整体）".into(),
            ok: false,
            detail: format!("apt update 失败（耗时 {total_ms} ms），未获取到任何源。"),
        });
    }
    sources
}

/// 去掉行首序号（`Hit:1 ` → 余下内容；无空格则原样返回）
fn strip_index(s: &str) -> &str {
    s.trim_start()
        .split_once(' ')
        .map(|(_, rest)| rest.trim())
        .unwrap_or(s.trim())
}

/// 把 apt update 行归一化到"仓库"粒度（FR-10 逐源展示用）。
///
/// 输入如 `http://deb.debian.org/debian trixie/main amd64 Packages [3,456 kB]`，
/// 归并为 `http://deb.debian.org/debian trixie`（URL + suite）。
/// 规则：保留前两个 token（URL + suite），丢弃组件（/main）、架构段与文件类型词，
/// 使同一仓库的 InRelease/Packages 多行合并为一源。
fn normalize_descriptor(s: &str) -> String {
    // 去掉 `[size]` 方括号
    let no_bracket = s.split('[').next().unwrap_or(s).trim();
    let mut tokens = no_bracket.split_whitespace();
    let url = tokens.next().unwrap_or("");
    let suite_full = tokens.next().unwrap_or("");
    // 去掉组件（trixie/main → trixie）并防御性过滤已知文件类型词
    let suite = suite_full.split('/').next().unwrap_or("");
    let suite = if is_filetype_like(suite) { "" } else { suite };
    if suite.is_empty() {
        url.to_string()
    } else {
        format!("{url} {suite}")
    }
}

/// 判断词是否为 apt update 行末的"内容文件"类型词（架构段紧跟其后时用）
fn is_filetype_like(tok: &str) -> bool {
    matches!(tok, "InRelease" | "Release" | "Packages" | "Sources" | "Contents")
        || tok.starts_with("Translation")
}

/// 若已存在同名源则更新其状态为最新；否则新增。
/// 同一源多行（先 Hit:1 再 Get:2）以最后一次为主（都为成功，无妨）。
fn push_or_update(sources: &mut Vec<SourceRefresh>, name: &str, ok: bool, detail: &str) {
    if let Some(s) = sources.iter_mut().find(|s| s.name == name) {
        s.ok = ok;
        s.detail = detail.to_string();
    } else {
        sources.push(SourceRefresh {
            name: name.to_string(),
            ok,
            detail: detail.to_string(),
        });
    }
}

fn set_detail(sources: &mut [SourceRefresh], name: &str, detail: String) {
    if let Some(s) = sources.iter_mut().find(|s| s.name == name) {
        s.detail = detail;
    }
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
    fn marks_essential_package_in_remove() {
        // 真实采样：LC_ALL=C 下 remove bash，警告段列出 essential 包
        let out = "\
The following packages will be REMOVED:
  apm apm-store bash
WARNING: The following essential packages will be removed.
This should NOT be done unless you know exactly what you are doing!
  bash
Remv apm-store [1.1.1]
Remv apm [1.3.4.0]
Remv bash [5.2.37-2+b10]";
        let r = parse_dry_run(out);
        let by_name = |n: &str| r.changes.iter().find(|c| c.pkg == n).unwrap();
        assert!(!by_name("apm-store").essential, "普通包不标 essential");
        assert!(by_name("bash").essential, "bash 是 essential 应标记");
    }

    #[test]
    fn essential_flag_false_without_warning() {
        let out = "Remv apm-store [1.1.1]\nRemv apm [1.3.4.0]";
        let r = parse_dry_run(out);
        assert!(r.changes.iter().all(|c| !c.essential));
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

    #[test]
    fn equivalent_cmd_empty_packages() {
        // upgrade/dist-upgrade/autoremove 为全系统语义，无包名
        let cmd = equivalent_command(TxnOp::Upgrade, &[]);
        assert_eq!(cmd, "apt-get upgrade -s");
    }

    #[test]
    fn parse_update_merges_hit_and_err_per_source() {
        let out = "\
Hit:1 http://deb.debian.org/debian trixie InRelease
Get:2 http://deb.debian.org/debian trixie/main amd64 Packages [3,456 kB]
Err:3 http://security.debian.org/debian-security trixie-security/main amd64 Packages
  Temporary failure resolving 'security.debian.org'
Fetched 3,456 kB in 2s (1,728 kB/s)
Reading package lists... Done
Building dependency tree... Done
All packages are up to date.";
        let r = parse_update_output(out, 2000, true);
        // 两个不同源（debian 的 InRelease 与 Packages 归并为同一仓库）
        assert_eq!(r.len(), 2);
        // debian 源成功
        let debian = r
            .iter()
            .find(|s| s.name.starts_with("http://deb.debian.org"))
            .expect("debian 源存在");
        assert!(debian.ok);
        assert_eq!(debian.name, "http://deb.debian.org/debian trixie");
        // security 源失败且带原因
        let security = r
            .iter()
            .find(|s| s.name.starts_with("http://security.debian.org"))
            .expect("security 源存在");
        assert!(!security.ok);
        assert_eq!(security.name, "http://security.debian.org/debian-security trixie-security");
        assert!(security.detail.contains("Temporary failure"));
    }

    #[test]
    fn parse_update_overall_failure_adds_summary() {
        let r = parse_update_output("E: Could not open lock file", 300, false);
        assert_eq!(r.len(), 1);
        assert!(!r[0].ok);
        assert!(r[0].detail.contains("apt update 失败"));
    }
}
