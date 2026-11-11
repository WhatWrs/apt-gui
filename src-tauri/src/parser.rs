//! Debian control 文件解析器（对应系分 DEC-02 / MOD-Index）
//!
//! 解析 `/var/lib/apt/lists/*_Packages` 与 `/var/lib/dpkg/status` 的
//! RFC822 风格 `Field: value` 块。
//!
//! 采用逐行扫描 + 手动字段提取（避免正则开销，M0 实测 96万包/s）。
//! 每个 `Package:` 起始一个新记录；空行分隔记录。
//!
//! 兼容要点（对应系分 TR-01a 索引格式兼容）：
//! - 未知字段跳过，不强依赖字段顺序
//! - `Description:` 首行为 short 描述，续行（前导空格）为 long 描述
//! - `Status:` 字段仅存在于 dpkg status 文件（lists 索引没有）

use std::time::Instant;

/// 解析出的原始包字段（lists 索引与 dpkg status 的并集）
#[derive(Debug, Clone)]
pub struct RawPackage {
    pub name: String,
    /// 包架构（`Architecture:` 字段，如 `amd64`、`i386`、`all`）
    ///
    /// lists 索引与 dpkg status 都有该字段；缺失时为 None（旧格式/裁剪样本）。
    pub architecture: Option<String>,
    /// lists 索引的可用版本
    pub version: String,
    /// dpkg status 的已安装版本
    pub installed_version: Option<String>,
    /// dpkg status 的 `Status:` 原始值（如 "install ok installed"），仅 status 文件有
    pub raw_status: Option<String>,
    /// Installed-Size，单位 KB
    pub size: u64,
    pub section: String,
    pub summary: Option<String>,
    pub maintainer: Option<String>,
    pub homepage: Option<String>,
    /// 原始 Depends 字段（未拆解，交由上层按需处理）
    pub depends: Option<String>,
}

impl RawPackage {
    /// 是否已安装（dpkg status 语义：Status 含 "installed"）
    pub fn is_installed(&self) -> bool {
        self.raw_status
            .as_deref()
            .map(|s| s.split_whitespace().any(|w| w == "installed"))
            .unwrap_or(false)
    }
}

/// 从 Debian control 文本中解析出所有包记录
///
/// 逐行扫描，`Package:` 起始新记录，空行结束当前记录。
/// `Description:` 首行为 summary，续行（前导空格）忽略（列表只展示首行）。
pub fn parse_index(text: &str) -> Vec<RawPackage> {
    let mut entries = Vec::new();
    let mut cur: Option<RawPackage> = None;

    for line in text.lines() {
        if line.is_empty() {
            // 空行 = 记录结束
            if let Some(p) = cur.take() {
                entries.push(p);
            }
            continue;
        }
        // 续行：Description 的多行体（以单个空格开头），忽略——summary 取首行即可
        if line.starts_with(' ') {
            continue;
        }
        // `Field: value` 形式
        let Some((field, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match field {
            "Package" => {
                // 记录起点
                if let Some(p) = cur.take() {
                    entries.push(p);
                }
                cur = Some(RawPackage {
                    name: value.to_string(),
                    architecture: None,
                    version: String::new(),
                    installed_version: None,
                    raw_status: None,
                    size: 0,
                    section: String::new(),
                    summary: None,
                    maintainer: None,
                    homepage: None,
                    depends: None,
                });
            }
            "Architecture" => {
                if let Some(p) = cur.as_mut() {
                    p.architecture = Some(value.to_string());
                }
            }
            "Version" => {
                if let Some(p) = cur.as_mut() {
                    p.version = value.to_string();
                }
            }
            "Status" => {
                if let Some(p) = cur.as_mut() {
                    p.raw_status = Some(value.to_string());
                }
            }
            "Installed-Size" => {
                if let Some(p) = cur.as_mut() {
                    p.size = value.parse().unwrap_or(0);
                }
            }
            "Section" => {
                if let Some(p) = cur.as_mut() {
                    p.section = value.to_string();
                }
            }
            "Description" => {
                if let Some(p) = cur.as_mut() {
                    p.summary = Some(value.to_string());
                }
            }
            "Maintainer" => {
                if let Some(p) = cur.as_mut() {
                    p.maintainer = Some(value.to_string());
                }
            }
            "Homepage" => {
                if let Some(p) = cur.as_mut() {
                    p.homepage = Some(value.to_string());
                }
            }
            "Depends" => {
                if let Some(p) = cur.as_mut() {
                    p.depends = Some(value.to_string());
                }
            }
            _ => {} // 其余字段跳过（不依赖字段顺序）
        }
    }
    // 末尾记录
    if let Some(p) = cur.take() {
        entries.push(p);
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
Architecture: amd64
Installed-Size: 54427
Section: games
Description: RTS game
Homepage: https://play0ad.com/
";
        let entries = parse_index(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "0ad");
        assert_eq!(entries[0].architecture.as_deref(), Some("amd64"));
        assert_eq!(entries[0].version, "0.27.0-2+b1");
        assert_eq!(entries[0].size, 54427);
        assert_eq!(entries[0].section, "games");
        assert_eq!(entries[0].summary.as_deref(), Some("RTS game"));
        assert_eq!(entries[0].homepage.as_deref(), Some("https://play0ad.com/"));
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
    fn parses_status_file() {
        let text = "\
Package: bash
Status: install ok installed
Version: 5.2.21-2
Installed-Size: 1480
Section: shells

Package: foo
Version: 1.0
Description: not installed
";
        let entries = parse_index(text);
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_installed());
        assert!(!entries[1].is_installed());
    }

    #[test]
    fn ignores_long_description_continuation() {
        let text = "\
Package: 0ad
Description: RTS game
  second line of long description
  third line
";
        let entries = parse_index(text);
        assert_eq!(entries[0].summary.as_deref(), Some("RTS game"));
    }

    #[test]
    fn handles_missing_optional_fields() {
        let text = "Package: minimal\n";
        let entries = parse_index(text);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].size, 0);
        assert!(entries[0].section.is_empty());
    }
}
