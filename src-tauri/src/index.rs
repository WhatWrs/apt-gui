//! MOD-Index：读路径（对应系分 DEC-02）
//!
//! 数据来源：
//! - `/var/lib/dpkg/status`：已安装包（**即时读取**，体量小）
//! - `/var/lib/apt/lists/*binary-<arch>_Packages`：可用包索引（**懒加载**，体量大）
//!
//! 归并规则（生成 PackageStatus）：
//! - 只在 lists 出现  → Available
//! - 只在 status 出现 → Installed（本机 deb 等 lists 外的包）
//! - 两者都有，版本不同 → Upgradable
//! - 两者都有，版本相同 → Installed
//!
//! 版本比较：M1 用**字符串不等即视为可升级**的简化判定。
//! 完整的 Debian 版本排序（epoch/upstream/revision）属后续增强，
//! 已记入采样记录"待补充项"。

use std::collections::HashMap;
use std::path::Path;

use crate::backend::ViewFilter;
use crate::model::{DetailExtensions, PackageDetail, PackageEntry, PackageStatus, Page};
use crate::parser::{parse_index, RawPackage};

/// 一条合并后的包记录（内部表示）
#[derive(Debug, Clone)]
struct IndexEntry {
    entry: PackageEntry,
    raw: RawPackage,
}

/// 读路径索引：一次构建，运行期只读查询
pub struct PackageIndex {
    /// name → 合并记录
    by_name: HashMap<String, IndexEntry>,
    /// 所有条目（保持插入序，供列表遍历）
    all: Vec<IndexEntry>,
}

impl PackageIndex {
    /// 从真实文件系统构建索引。
    pub fn from_fs(
        status_path: &str,
        lists_dir: &str,
        arch: &str,
    ) -> Result<Self, String> {
        let installed = read_status(status_path);
        let available = read_lists(lists_dir, arch);
        Ok(Self::merge(installed, available))
    }

    /// 从已解析的原始记录构建（供测试注入合成数据）
    pub fn from_raw(status: Vec<RawPackage>, lists: Vec<RawPackage>) -> Self {
        Self::merge(status, lists)
    }

    fn merge(installed: Vec<RawPackage>, lists: Vec<RawPackage>) -> Self {
        let mut by_name: HashMap<String, IndexEntry> =
            HashMap::with_capacity(installed.len().max(lists.len()));

        // 先灌入 lists 可用包（提供 version/size/section/summary 等）
        for raw in lists {
            let status = match by_name.get(&raw.name) {
                Some(existing) => existing.entry.status,
                None => PackageStatus::Available,
            };
            let entry = PackageEntry {
                name: raw.name.clone(),
                version: raw.version.clone(),
                installed_version: None,
                status,
                size: raw.size,
                section: raw.section.clone(),
                summary: raw.summary.clone(),
            };
            by_name.insert(raw.name.clone(), IndexEntry { entry, raw });
        }

        // 再灌入已安装包，归并 status 与 installed_version
        for raw in installed {
            // 已安装版本：status 文件经 read_status 已把 Version 移入 installed_version
            let installed_ver = raw.installed_version.clone().unwrap_or_default();
            if let Some(idx) = by_name.get_mut(&raw.name) {
                // lists 里也有 → 比对版本判定 upgradable
                let status = if idx.entry.version == installed_ver {
                    PackageStatus::Installed
                } else {
                    PackageStatus::Upgradable
                };
                idx.entry.status = status;
                idx.entry.installed_version = Some(installed_ver);
                // 已装版本的依赖更贴近实际安装态，覆盖 lists 的候选版本依赖
                //（用于详情页 depends 与反向依赖计算）
                if raw.depends.is_some() {
                    idx.raw.depends = raw.depends.clone();
                }
                if raw.maintainer.is_some() {
                    idx.raw.maintainer = raw.maintainer.clone();
                }
            } else {
                // 只在 status（lists 外的本机包）
                let entry = PackageEntry {
                    name: raw.name.clone(),
                    version: installed_ver.clone(),
                    installed_version: Some(installed_ver),
                    status: PackageStatus::Installed,
                    size: raw.size,
                    section: raw.section.clone(),
                    summary: raw.summary.clone(),
                };
                by_name.insert(raw.name.clone(), IndexEntry { entry, raw });
            }
        }

        let all: Vec<IndexEntry> = by_name.values().cloned().collect();
        Self { by_name, all }
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    /// 搜索 + 筛选 + 分页（对应 IF-01 search_packages）
    ///
    /// `query` 空串 = 全量列表；否则子串匹配名称或摘要（不区分大小写）。
    pub fn search(
        &self,
        query: &str,
        filter: ViewFilter,
        offset: usize,
        limit: usize,
    ) -> Page<PackageEntry> {
        let q = query.trim().to_lowercase();
        let matched: Vec<&PackageEntry> = self
            .all
            .iter()
            .filter(|e| filter_match(e.entry.status, filter))
            .filter(|e| {
                if q.is_empty() {
                    return true;
                }
                e.entry.name.to_lowercase().contains(&q)
                    || e
                        .entry
                        .summary
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&q)
            })
            .map(|e| &e.entry)
            .collect();

        let total = matched.len();
        let items: Vec<PackageEntry> = matched
            .into_iter()
            .skip(offset)
            .take(limit)
            .cloned()
            .collect();

        Page {
            items,
            total,
            offset,
            limit,
        }
    }

    /// 取包详情（对应 IF-02 get_package_detail）
    pub fn detail(&self, name: &str) -> Option<PackageDetail> {
        let idx = self.by_name.get(name)?;
        let entry = idx.entry.clone();

        let depends = split_depends(idx.raw.depends.as_deref());
        let reverse_depends = self.compute_reverse_depends(name);

        // M1 阶段 hold/auto_marked 尚未解析（需读 /var/lib/apt/extended_states），
        // 留空。完整实现属后续增强。
        let extensions = DetailExtensions {
            hold: None,
            auto_marked: None,
        };

        Some(PackageDetail {
            entry,
            depends,
            reverse_depends,
            maintainer: idx.raw.maintainer.clone(),
            homepage: idx.raw.homepage.clone(),
            description: idx.raw.summary.clone(),
            extensions,
        })
    }

    /// 计算反向依赖（谁 depends 指向我）
    fn compute_reverse_depends(&self, name: &str) -> Vec<String> {
        self.all
            .iter()
            .filter_map(|e| {
                let deps = split_depends(e.raw.depends.as_deref());
                if deps.iter().any(|d| d == name) {
                    Some(e.entry.name.clone())
                } else {
                    None
                }
            })
            .collect()
    }
}

fn filter_match(status: PackageStatus, filter: ViewFilter) -> bool {
    match filter {
        ViewFilter::All => true,
        ViewFilter::Installed => {
            matches!(status, PackageStatus::Installed | PackageStatus::Upgradable)
        }
        ViewFilter::Upgradable => status == PackageStatus::Upgradable,
    }
}

/// 把原始 Depends 字段拆成包名列表。
///
/// Debian 依赖语法形如 `pkg (>= 1.0), pkg2 | alt`，这里只提取
/// 顶层依赖的包名（不含版本约束、不含备选 `|` 的右侧分支）。
/// M1 的简化实现——完整依赖树解析属 P2（FR-13）。
fn split_depends(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else { return Vec::new() };
    raw.split(',')
        .map(|d| {
            // 取备选 `|` 前的首个候选名
            let first = d.split('|').next().unwrap_or(d).trim();
            // 去掉版本约束 `( ... )`
            let name = first.split('(').next().unwrap_or(first).trim();
            name.to_string()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// 读取 dpkg status 文件（即时，体量小）
fn read_status(path: &str) -> Vec<RawPackage> {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    parse_index(&content)
        .into_iter()
        .map(|mut p| {
            // status 文件的 Version 是已安装版本
            if p.raw_status.is_some() {
                p.installed_version = Some(std::mem::take(&mut p.version));
            }
            p
        })
        .filter(|p| p.is_installed())
        .collect()
}

/// 读取 lists 索引（懒加载，体积大）。
///
/// 匹配 `*binary-<arch>_Packages` 文件，多个文件按名排序后合并且
/// 后者覆盖前者（M1 简化——完整多源去重合并属增强）。
fn read_lists(lists_dir: &str, arch: &str) -> Vec<RawPackage> {
    let suffix = format!("binary-{arch}_Packages");
    let mut entries: Vec<RawPackage> = Vec::new();
    let Ok(dir) = std::fs::read_dir(lists_dir) else {
        return entries;
    };

    let mut matched: Vec<String> = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(&suffix) {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    matched.sort();

    for fname in matched {
        let path = Path::new(lists_dir).join(&fname);
        if let Ok(content) = std::fs::read_to_string(&path) {
            entries.extend(parse_index(&content));
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个 lists 的原始包
    fn list_pkg(name: &str, ver: &str, summary: &str) -> RawPackage {
        RawPackage {
            name: name.to_string(),
            version: ver.to_string(),
            installed_version: None,
            raw_status: None,
            size: 100,
            section: "games".to_string(),
            summary: Some(summary.to_string()),
            maintainer: None,
            homepage: None,
            depends: None,
        }
    }

    /// 构造一个 status 的原始包
    fn status_pkg(name: &str, ver: &str, deps: Option<&str>) -> RawPackage {
        RawPackage {
            name: name.to_string(),
            version: ver.to_string(),
            installed_version: Some(ver.to_string()),
            raw_status: Some("install ok installed".to_string()),
            size: 50,
            section: "base".to_string(),
            summary: Some("installed".to_string()),
            maintainer: Some("Maintainer <m@e.com>".to_string()),
            homepage: None,
            depends: deps.map(|s| s.to_string()),
        }
    }

    #[test]
    fn status_merge_available_upgradable_installed() {
        let lists = vec![
            list_pkg("aaa", "1.0", "AAA"),
            list_pkg("bbb", "2.0", "BBB"),
            list_pkg("ccc", "3.0", "CCC"),
        ];
        let status = vec![
            status_pkg("bbb", "1.0", None), // 版本旧 → upgradable
            status_pkg("ccc", "3.0", None), // 版本同 → installed
            status_pkg("ddd", "9.9", None), // 只在 status → installed
        ];
        let idx = PackageIndex::from_raw(status, lists);
        assert_eq!(idx.len(), 4);

        assert_eq!(idx.detail("aaa").unwrap().entry.status, PackageStatus::Available);
        assert_eq!(idx.detail("bbb").unwrap().entry.status, PackageStatus::Upgradable);
        assert_eq!(idx.detail("ccc").unwrap().entry.status, PackageStatus::Installed);
        assert_eq!(idx.detail("ddd").unwrap().entry.status, PackageStatus::Installed);
    }

    #[test]
    fn search_filters_by_view_and_query() {
        let lists = vec![
            list_pkg("gedit", "1.0", "text editor"),
            list_pkg("vim", "2.0", "vi improved editor"),
        ];
        let status = vec![status_pkg("vim", "1.0", None)]; // vim upgradable
        let idx = PackageIndex::from_raw(status, lists);

        // 全部
        let all = idx.search("", ViewFilter::All, 0, 100);
        assert_eq!(all.total, 2);

        // 仅已安装（installed + upgradable）
        let installed = idx.search("", ViewFilter::Installed, 0, 100);
        assert_eq!(installed.total, 1);
        assert_eq!(installed.items[0].name, "vim");

        // 仅可升级
        let upgradable = idx.search("", ViewFilter::Upgradable, 0, 100);
        assert_eq!(upgradable.total, 1);
        assert_eq!(upgradable.items[0].name, "vim");

        // 查询 "editor" 命中描述
        let q = idx.search("editor", ViewFilter::All, 0, 100);
        assert_eq!(q.total, 2);

        // 查询大小写不敏感
        let q2 = idx.search("GEDIT", ViewFilter::All, 0, 100);
        assert_eq!(q2.total, 1);
        assert_eq!(q2.items[0].name, "gedit");
    }

    #[test]
    fn detail_has_depends_and_reverse_depends() {
        let lists = vec![
            list_pkg("libx11", "1.0", "X lib"),
            list_pkg("app", "1.0", "app"),
        ];
        // app 依赖 libx11
        let status = vec![status_pkg("app", "1.0", Some("libx11 (>= 1.0)"))];
        let idx = PackageIndex::from_raw(status, lists);

        let detail = idx.detail("libx11").unwrap();
        // 反向依赖：libx11 被 app 依赖
        assert_eq!(detail.reverse_depends, vec!["app"]);

        let app = idx.detail("app").unwrap();
        // depends：拆分出版本约束后的包名
        assert_eq!(app.depends, vec!["libx11"]);
    }

    #[test]
    fn split_depends_handles_alternatives_and_constraints() {
        assert_eq!(
            split_depends(Some("a (>= 1.0), b | c, d")),
            vec!["a", "b", "d"]
        );
        assert_eq!(split_depends(None), Vec::<String>::new());
    }
}
