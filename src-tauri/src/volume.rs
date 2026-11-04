//! 事务体积估算（FR-06 / AC-FR06-01）。
//!
//! apt 3.0.3 的 `apt-get -s` 在当前环境**不输出** `Need to get` 与
//! `After this operation` 两行（已实测），因此 dry-run 解析出来的体积恒为 0。
//! 本模块在 dry-run 缺失这些行时，用 `apt-cache show pkg=version` 取目标版本的
//! `Size`（字节）与 `Installed-Size`（KiB），用 `dpkg-query -W` 取已安装版本的
//! `Installed-Size`，据此估算：
//!
//! - `download_bytes` = Σ 目标版本 `Size`
//! - `net_disk_delta` = Σ 目标版本 `Installed-Size` − Σ 被替换/删除版本的
//!   `Installed-Size`
//!
//! # 诚实原则
//! 任一必需数据缺失 → 对应字段返回 `None`（UI 显示"未知"），绝不按 0 处理。
//!
//! # 安全边界
//! 包名已由调用方过白名单；命令一律 `Command::arg` 数组，禁止 shell 拼接。
//! 本模块只读、零提权。

use std::collections::HashMap;
use std::process::{Command, Stdio};

use crate::model::Change;

/// 体积估算结果。`None` = 数据不足，UI 必须显示"未知"。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VolumeEstimate {
    pub download_bytes: Option<u64>,
    pub net_disk_delta: Option<i64>,
}

/// 估算一次事务的体积。
///
/// 只发起**两次**批量子进程（apt-cache / dpkg-query），包数按 200 分块。
pub fn estimate(changes: &[Change]) -> VolumeEstimate {
    if changes.is_empty() {
        return VolumeEstimate {
            download_bytes: Some(0),
            net_disk_delta: Some(0),
        };
    }

    // 目标版本：install/upgrade 需要新版本的 Size + Installed-Size
    let mut new_specs: Vec<(String, String)> = Vec::new();
    for c in changes {
        if matches!(c.action.as_str(), "install" | "upgrade") {
            if let Some(to) = c.to_ver.as_deref() {
                new_specs.push((c.pkg.clone(), to.to_string()));
            }
        }
    }

    // 已安装版本：remove/purge 全部；upgrade 的旧版本
    let mut installed_names: Vec<String> = Vec::new();
    for c in changes {
        if matches!(c.action.as_str(), "remove" | "purge" | "upgrade") {
            installed_names.push(c.pkg.clone());
        }
    }
    installed_names.sort();
    installed_names.dedup();

    let new_sizes = fetch_new_sizes(&new_specs);
    let installed_sizes = fetch_installed_sizes(&installed_names);
    compute_estimate(changes, &new_sizes, &installed_sizes)
}

/// 纯计算部分（便于单测）。
///
/// `new_sizes[(pkg, version)] = (Size 字节, Installed-Size KiB)`
/// `installed_sizes[pkg] = [(完整包名, 版本, Installed-Size KiB)]`
fn compute_estimate(
    changes: &[Change],
    new_sizes: &HashMap<(String, String), (Option<u64>, Option<u64>)>,
    installed_sizes: &HashMap<String, Vec<(String, String, u64)>>,
) -> VolumeEstimate {
    let mut download_total: u64 = 0;
    let mut disk_total: i64 = 0;
    let mut download_known = true;
    let mut disk_known = true;

    for c in changes {
        match c.action.as_str() {
            "install" | "upgrade" => {
                let Some(to) = c.to_ver.as_deref() else {
                    download_known = false;
                    disk_known = false;
                    continue;
                };
                match new_sizes.get(&(c.pkg.clone(), to.to_string())) {
                    Some((Some(size), Some(installed_kb))) => {
                        download_total += size;
                        disk_total += (*installed_kb as i64) * 1024;
                    }
                    Some((_, Some(installed_kb))) => {
                        // 下载大小未知，但磁盘增量可用
                        download_known = false;
                        disk_total += (*installed_kb as i64) * 1024;
                    }
                    Some((_, None)) => {
                        disk_known = false;
                        download_known = false;
                    }
                    None => {
                        download_known = false;
                        disk_known = false;
                    }
                }

                if c.action == "upgrade" {
                    match lookup_installed(&c.pkg, c.from_ver.as_deref(), installed_sizes) {
                        Some(kb) => disk_total -= (kb as i64) * 1024,
                        None => disk_known = false,
                    }
                }
            }
            "remove" | "purge" => {
                match lookup_installed(&c.pkg, c.from_ver.as_deref(), installed_sizes) {
                    Some(kb) => disk_total -= (kb as i64) * 1024,
                    None => disk_known = false,
                }
            }
            // Conf 等不产生体积变化
            _ => {}
        }
    }

    VolumeEstimate {
        download_bytes: download_known.then_some(download_total),
        net_disk_delta: disk_known.then_some(disk_total),
    }
}

/// 在 dpkg-query 结果中找变更对应的已安装版本大小。
///
/// 多架构同名包会有多条记录：有 `from_ver` 时按版本精确匹配；
/// 否则仅在唯一记录时采用，避免把另一个架构的大小算进来。
fn lookup_installed(
    pkg: &str,
    from_ver: Option<&str>,
    installed_sizes: &HashMap<String, Vec<(String, String, u64)>>,
) -> Option<u64> {
    let rows = installed_sizes.get(pkg)?;
    let matched: Vec<&(String, String, u64)> = match from_ver {
        Some(ver) => rows.iter().filter(|(_, v, _)| v == ver).collect(),
        None => rows.iter().collect(),
    };
    // 唯一匹配才可信；多架构同名同版本时无法判断变更指向哪个实例。
    if matched.len() == 1 {
        Some(matched[0].2)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// 子进程查询
// ---------------------------------------------------------------------------

const CHUNK: usize = 200;

fn fetch_new_sizes(
    specs: &[(String, String)],
) -> HashMap<(String, String), (Option<u64>, Option<u64>)> {
    let mut out = HashMap::new();
    for chunk in specs.chunks(CHUNK) {
        let args: Vec<String> = chunk
            .iter()
            .map(|(pkg, ver)| format!("{pkg}={ver}"))
            .collect();
        let raw = run_apt_cache_show(&args);
        for entry in parse_apt_cache_show(&raw) {
            out.insert(
                (entry.package, entry.version),
                (entry.size, entry.installed_kb),
            );
        }
    }
    out
}

fn fetch_installed_sizes(names: &[String]) -> HashMap<String, Vec<(String, String, u64)>> {
    let mut out: HashMap<String, Vec<(String, String, u64)>> = HashMap::new();
    for chunk in names.chunks(CHUNK) {
        let raw = run_dpkg_sizes(chunk);
        for (full_name, version, kb) in parse_dpkg_sizes(&raw) {
            let bare = full_name
                .split_once(':')
                .map(|(n, _)| n.to_string())
                .unwrap_or_else(|| full_name.clone());
            out.entry(bare).or_default().push((full_name, version, kb));
        }
    }
    out
}

fn run_apt_cache_show(specs: &[String]) -> String {
    let mut cmd = Command::new("apt-cache");
    cmd.env("LC_ALL", "C")
        .arg("show")
        .args(specs)
        .stdin(Stdio::null());
    match cmd.output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(_) => String::new(),
    }
}

fn run_dpkg_sizes(names: &[String]) -> String {
    let mut cmd = Command::new("dpkg-query");
    cmd.env("LC_ALL", "C")
        .arg("-W")
        .arg("-f=${binary:Package}\t${Version}\t${Installed-Size}\n")
        .arg("--")
        .args(names)
        .stdin(Stdio::null());
    match cmd.output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(_) => String::new(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct CacheEntry {
    package: String,
    version: String,
    /// apt `Size`：.deb 字节数
    size: Option<u64>,
    /// apt `Installed-Size`：KiB
    installed_kb: Option<u64>,
}

/// 解析 `apt-cache show` 输出（多个 stanza，字段可重复版本）。
fn parse_apt_cache_show(output: &str) -> Vec<CacheEntry> {
    let mut entries = Vec::new();
    let mut package: Option<String> = None;
    let mut version: Option<String> = None;
    let mut size: Option<u64> = None;
    let mut installed_kb: Option<u64> = None;

    let mut flush = |package: &mut Option<String>,
                     version: &mut Option<String>,
                     size: &mut Option<u64>,
                     installed_kb: &mut Option<u64>| {
        if let (Some(p), Some(v)) = (package.take(), version.take()) {
            entries.push(CacheEntry {
                package: p,
                version: v,
                size: size.take(),
                installed_kb: installed_kb.take(),
            });
        } else {
            *size = None;
            *installed_kb = None;
        }
    };

    for line in output.lines() {
        if line.trim().is_empty() {
            flush(&mut package, &mut version, &mut size, &mut installed_kb);
            continue;
        }
        // 折行（以空格开头）跳过；只取顶层字段
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "Package" => package = Some(value.to_string()),
            "Version" => version = Some(value.to_string()),
            "Size" => size = value.parse::<u64>().ok(),
            "Installed-Size" => installed_kb = value.parse::<u64>().ok(),
            _ => {}
        }
    }
    flush(&mut package, &mut version, &mut size, &mut installed_kb);
    entries
}

/// 解析 `dpkg-query -W -f='${binary:Package}\t${Version}\t${Installed-Size}'`。
fn parse_dpkg_sizes(output: &str) -> Vec<(String, String, u64)> {
    let mut out = Vec::new();
    for line in output.lines() {
        let mut parts = line.split('\t');
        let (Some(name), Some(ver), Some(kb)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(kb) = kb.trim().parse::<u64>() else {
            continue;
        };
        if name.is_empty() || ver.is_empty() {
            continue;
        }
        out.push((name.to_string(), ver.to_string(), kb));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(pkg: &str, action: &str, from: Option<&str>, to: Option<&str>) -> Change {
        Change {
            pkg: pkg.into(),
            action: action.into(),
            from_ver: from.map(str::to_string),
            to_ver: to.map(str::to_string),
            essential: false,
        }
    }

    #[test]
    fn parses_apt_cache_show_multi_stanza() {
        let raw = "Package: sl\nVersion: 5.02-1+b1\nInstalled-Size: 60\nSize: 13172\nDescription: correct\n continued\n\nPackage: bash\nVersion: 5.2.37-2\nInstalled-Size: 7712\nSize: 1800000\n";
        let e = parse_apt_cache_show(raw);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].package, "sl");
        assert_eq!(e[0].size, Some(13172));
        assert_eq!(e[0].installed_kb, Some(60));
        assert_eq!(e[1].version, "5.2.37-2");
    }

    #[test]
    fn parses_dpkg_sizes_with_arch_suffix() {
        let raw = "libc6:amd64\t2.41-12\t13000\nvlc\t3.0.21\t12000\nbroken-line\n";
        let rows = parse_dpkg_sizes(raw);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], ("libc6:amd64".into(), "2.41-12".into(), 13000));
    }

    #[test]
    fn install_estimate_sums_download_and_disk() {
        let changes = vec![change("sl", "install", None, Some("5.02-1"))];
        let mut new = HashMap::new();
        new.insert(
            ("sl".to_string(), "5.02-1".to_string()),
            (Some(13_172), Some(60)),
        );
        let est = compute_estimate(&changes, &new, &HashMap::new());
        assert_eq!(est.download_bytes, Some(13_172));
        assert_eq!(est.net_disk_delta, Some(60 * 1024));
    }

    #[test]
    fn upgrade_subtracts_old_installed_size() {
        let changes = vec![change("vlc", "upgrade", Some("3.0.20"), Some("3.0.21"))];
        let mut new = HashMap::new();
        new.insert(
            ("vlc".to_string(), "3.0.21".to_string()),
            (Some(5_000_000), Some(12_000)),
        );
        let mut old = HashMap::new();
        old.insert(
            "vlc".to_string(),
            vec![("vlc".to_string(), "3.0.20".to_string(), 11_000)],
        );
        let est = compute_estimate(&changes, &new, &old);
        assert_eq!(est.download_bytes, Some(5_000_000));
        assert_eq!(est.net_disk_delta, Some(1_000 * 1024));
    }

    #[test]
    fn remove_yields_negative_disk_delta() {
        let changes = vec![change("vlc", "remove", Some("3.0.21"), None)];
        let mut old = HashMap::new();
        old.insert(
            "vlc".to_string(),
            vec![("vlc".to_string(), "3.0.21".to_string(), 12_000)],
        );
        let est = compute_estimate(&changes, &HashMap::new(), &old);
        assert_eq!(est.download_bytes, Some(0));
        assert_eq!(est.net_disk_delta, Some(-12_000 * 1024));
    }

    #[test]
    fn missing_size_is_unknown_not_zero() {
        let changes = vec![change("mystery", "install", None, Some("1.0"))];
        let est = compute_estimate(&changes, &HashMap::new(), &HashMap::new());
        assert_eq!(est.download_bytes, None);
        assert_eq!(est.net_disk_delta, None);
    }

    #[test]
    fn multiarch_requires_exact_version() {
        let changes = vec![change("libfoo", "remove", Some("1.0"), None)];
        let mut old = HashMap::new();
        old.insert(
            "libfoo".to_string(),
            vec![
                ("libfoo:amd64".to_string(), "1.0".to_string(), 100),
                ("libfoo:i386".to_string(), "1.0".to_string(), 90),
            ],
        );
        let est = compute_estimate(&changes, &HashMap::new(), &old);
        assert_eq!(est.net_disk_delta, None, "多架构同版本时必须未知");

        let no_ver = vec![change("libfoo", "remove", None, None)];
        let est = compute_estimate(&no_ver, &HashMap::new(), &old);
        assert_eq!(est.net_disk_delta, None, "多架构且无版本时必须未知");
    }
}
