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
//! 版本比较：用 [`deb_ver_cmp`] 实现 Debian 版本序（epoch/upstream/revision），
//! 判"候选版本 > 已安装版本"才 Upgradable。不可用字符串不等——
//! 多源同名包、epoch、`~` pre-release 等都会造成误判（见 vlc-bin 事故）。

use std::cmp::Ordering;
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
                // lists 里也有 → 用 Debian 版本序判定是否可升级：
                // 候选版本 > 已安装版本 才 Upgradable；否则（含相等、候选更旧）Installed。
                // 不能用字符串相等——多源同名包、epoch/符号差异都会误判（见 vlc-bin 事故）。
                let upgradable =
                    !installed_ver.is_empty() && deb_ver_cmp(&idx.entry.version, &installed_ver) == Ordering::Greater;
                let status = if upgradable {
                    PackageStatus::Upgradable
                } else {
                    PackageStatus::Installed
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
/// 比较两个 Debian 版本号的大小（对齐 `dpkg --compare-versions` 核心语义）。
///
/// 版本号格式：`[epoch:]upstream[-revision]`。
/// 比较规则：
/// 1. epoch（缺省 0）：数值大者胜。
/// 2. upstream：逐段比，**数字段大于字母段**，`~` 排序最前（低于任何字符，pre-release 标记）。
/// 3. revision（缺省 0）：与 upstream 同规则。
///
/// 用于判定"候选版本是否比已安装版本新"（是否 Upgradable），以及多源候选去重。
/// 不可用字符串比较——epoch、`~`、`+`、版本段错位都会造成误判。
pub fn deb_ver_cmp(a: &str, b: &str) -> Ordering {
    let (a_epoch, a_rest) = split_epoch(a);
    let (b_epoch, b_rest) = split_epoch(b);
    let e = a_epoch.cmp(&b_epoch);
    if e != Ordering::Equal {
        return e;
    }
    // upstream[-revision]：最后一个 `-` 前为 upstream，后为 revision
    let (a_up, a_rev) = split_revision(a_rest);
    let (b_up, b_rev) = split_revision(b_rest);
    let u = cmp_segment(&a_up, &b_up);
    if u != Ordering::Equal {
        return u;
    }
    cmp_segment(&a_rev, &b_rev)
}

/// 解析 epoch：`[数字]:` 前缀；无冒号则 epoch=0，剩余为完整版本。
fn split_epoch(v: &str) -> (u64, &str) {
    match v.split_once(':') {
        Some((prefix, rest)) => {
            let epoch = prefix.parse::<u64>().unwrap_or(0);
            (epoch, rest)
        }
        None => (0, v),
    }
}

/// 拆出 upstream 与 revision：最后一个 `-` 前为 upstream，后为 revision。
/// 无 `-` 时 revision 为空串（视为 0，但在段比较时用空串兜底）。
fn split_revision(v: &str) -> (&str, &str) {
    match v.rfind('-') {
        Some(i) => (&v[..i], &v[i + 1..]),
        None => (v, ""),
    }
}

/// 逐"字符段"比较两个版本串（dpkg 核心比较逻辑）。
///
/// - `~` 特殊：小于任何字符（pre-release）。
/// - 数字段整体比较数值；字母/符号段按字典序。
/// - 数字段 > 字母段（1.0 的 `1` 数字段大于 `a` 字母段）。
fn cmp_segment(a: &str, b: &str) -> Ordering {
    let mut ai = 0;
    let mut bi = 0;
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();

    loop {
        let ac = a_chars.get(ai).copied();
        let bc = b_chars.get(bi).copied();

        // `~` 排序最低：一方是 ~、另一方是串尾时，~ 方更小
        //（1.0~rc1 < 1.0）
        if ac == Some('~') && bc != Some('~') {
            return Ordering::Less;
        }
        if bc == Some('~') && ac != Some('~') {
            return Ordering::Greater;
        }

        match (ac, bc) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less, // a 更短，a < b
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                // 都是 ~ 已在上方处理；此处两者都不是 ~
                // 数字 vs 数字：整体比数值
                if x.is_ascii_digit() && y.is_ascii_digit() {
                    let (an, na) = read_number(&a_chars, ai);
                    let (bn, nb) = read_number(&b_chars, bi);
                    let ord = an.cmp(&bn);
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    ai = na;
                    bi = nb;
                    continue;
                }
                // 数字 vs 字母：数字段更大
                if x.is_ascii_digit() && !y.is_ascii_digit() {
                    return Ordering::Greater;
                }
                if !x.is_ascii_digit() && y.is_ascii_digit() {
                    return Ordering::Less;
                }
                // 字母/符号 vs 字母/符号：按 char 字典序
                if x != y {
                    return x.cmp(&y);
                }
                ai += 1;
                bi += 1;
            }
        }
    }
}

/// 从索引位置读出一段连续数字，返回 (数值, 结束下标)。
fn read_number(chars: &[char], start: usize) -> (u64, usize) {
    let mut val: u64 = 0;
    let mut i = start;
    while i < chars.len() && chars[i].is_ascii_digit() {
        val = val.saturating_mul(10).saturating_add(chars[i] as u64 - '0' as u64);
        i += 1;
    }
    (val, i)
}

/// 匹配 `*binary-<arch>_Packages` 文件，读取后**按 Debian 版本序去重**：
/// 同名包跨多个源（main/security/updates…）时，只保留版本最高的一条作为候选。
///
/// 不能"后者覆盖前者"——文件名排序与源优先级无关，会导致候选版本选错
/// （见 vlc-bin 事故：main 的旧版覆盖 security 的新版，误判可升级）。
fn read_lists(lists_dir: &str, arch: &str) -> Vec<RawPackage> {
    let suffix = format!("binary-{arch}_Packages");
    let Ok(dir) = std::fs::read_dir(lists_dir) else {
        return Vec::new();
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

    // name → 版本最高的记录（跨源去重，用 Debian 版本序）
    let mut best: HashMap<String, RawPackage> = HashMap::new();
    for fname in matched {
        let path = Path::new(lists_dir).join(&fname);
        let Ok(content) = std::fs::read_to_string(&path) else {
            continue;
        };
        for pkg in parse_index(&content) {
            match best.get_mut(&pkg.name) {
                Some(existing) if deb_ver_cmp(&pkg.version, &existing.version) == Ordering::Greater => {
                    *existing = pkg;
                }
                None => {
                    best.insert(pkg.name.clone(), pkg);
                }
                _ => {} // 候选更旧或相等，保留现有
            }
        }
    }
    best.into_values().collect()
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
    fn deb_version_ordering() {
        use Ordering::*;
        let cases = [
            ("1.0", "1.0", Equal),
            ("1.0", "1.1", Less),
            ("1.1", "1.0", Greater),
            ("1.0~rc1", "1.0", Less),          // ~ 是 pre-release，低于正式版
            ("1.0", "1.0~rc1", Greater),
            ("2.0", "1.9", Greater),           // 数字段比较数值
            ("1.10", "1.9", Greater),          // 10 > 9，非字典序
            ("1:1.0", "1.0", Greater),         // epoch 大者胜
            ("1.0-1", "1.0-2", Less),          // revision 比较
            ("1.0-2", "1.0-1", Greater),
            ("1.0-1", "1.0", Greater),         // 有 revision(1) > 无 revision(缺省0)，dpkg 实测
            ("3.0.24-0+deb13u1", "3.0.23-0+deb13u1", Greater), // vlc-bin 事故场景
            ("0ad", "0ad-data", Less),         // 前缀
        ];
        for (a, b, want) in cases {
            assert_eq!(deb_ver_cmp(a, b), want, "{a} vs {b}");
        }
    }

    /// vlc-bin 事故回归：已装版本 = 候选版本（3.0.24）时不得判为可升级。
    /// （候选是 main 旧版还是 security 新版，由 read_lists 的版本去重决定，
    ///  此处验证 merge 判定不再依赖字符串相等。）
    #[test]
    fn equal_version_is_not_upgradable() {
        let lists = vec![list_pkg("vlc-bin", "3.0.24-0+deb13u1", "候选")];
        let status = vec![status_pkg("vlc-bin", "3.0.24-0+deb13u1", None)];
        let idx = PackageIndex::from_raw(status, lists);
        assert_eq!(idx.detail("vlc-bin").unwrap().entry.status, PackageStatus::Installed);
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
