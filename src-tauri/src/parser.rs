//! APT 索引解析器（对应系分 DEC-02 / MOD-Index）
//!
//! 解析 `/var/lib/apt/lists/*_Packages` 与 `/var/lib/dpkg/status` 的
//! Debian control 文件格式（RFC822 风格 `Field: value` 块）。
//! 本模块为 M0 性能原型，测量全量索引构建耗时（对应 NFR-01）。

use std::time::Instant;

/// 一条包记录（对应 DATA-01 PackageEntry 的读路径子集）
#[derive(Debug, Clone)]
pub struct PackageEntry {
    pub name: String,
    pub version: String,
    /// installed / upgradable / available（简化：由 Source 决定）
    pub status: &'static str,
    pub size: u64,
    pub section: String,
}

/// 从 Debian control 文本中解析出所有包记录
///
/// 采用逐行扫描 + 手动字段提取（避免正则开销），
/// 每个 `Package:` 起始一个新记录。
pub fn parse_index(text: &str) -> Vec<PackageEntry> {
    let mut entries = Vec::new();
    // 当前正在累积的字段
    let mut name: Option<String> = None;
    let mut version = String::new();
    let mut size: u64 = 0;
    let mut section = String::new();

    for line in text.lines() {
        if line.is_empty() {
            // 空行 = 一条记录结束
            if let Some(n) = name.take() {
                entries.push(PackageEntry {
                    name: n,
                    version: std::mem::take(&mut version),
                    status: "available",
                    size,
                    section: std::mem::take(&mut section),
                });
                size = 0;
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("Package: ") {
            name = Some(rest.to_string());
        } else if let Some(rest) = line.strip_prefix("Version: ") {
            version = rest.to_string();
        } else if let Some(rest) = line.strip_prefix("Installed-Size: ") {
            size = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("Section: ") {
            section = rest.to_string();
        }
        // 其余字段（Depends/Description/Homepage 等）本原型不解析
    }
    // 末尾记录
    if let Some(n) = name.take() {
        entries.push(PackageEntry {
            name: n,
            version,
            status: "available",
            size,
            section,
        });
    }
    entries
}

/// 对文件内容跑一次解析并计时，返回 (记录数, 耗时)
pub fn benchmark_index(content: &str) -> (usize, std::time::Duration) {
    let start = Instant::now();
    let entries = parse_index(content);
    let elapsed = start.elapsed();
    (entries.len(), elapsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_block() {
        let text = "\
Package: 0ad
Version: 0.27.0-2+b1
Installed-Size: 54427
Section: games
Description: RTS game
";
        let entries = parse_index(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "0ad");
        assert_eq!(entries[0].version, "0.27.0-2+b1");
        assert_eq!(entries[0].size, 54427);
        assert_eq!(entries[0].section, "games");
    }

    #[test]
    fn parses_multiple_blocks() {
        let text = "\
Package: aaa
Version: 1.0

Package: bbb
Version: 2.0

";
        let entries = parse_index(text);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "aaa");
        assert_eq!(entries[1].name, "bbb");
    }

    #[test]
    fn handles_missing_optional_fields() {
        let text = "\
Package: minimal
";
        let entries = parse_index(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].size, 0);
        assert!(entries[0].section.is_empty());
    }
}
