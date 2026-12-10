//! MOD-Index：读路径（对应系分 DEC-02）
//!
//! 数据来源：
//! - `/var/lib/dpkg/status`：已安装包（**即时读取**，体量小）
//! - `/var/lib/apt/lists/*binary-<arch>_Packages`：可用包索引（**懒加载**，体量大）
//!
//! 归并规则（生成 PackageStatus）：
//! - 只在 lists 出现  → Available
//! - 只在 status 出现 → Installed（本机 deb 等 lists 外的包）
//! - 两者都有，版本不同 → Upgradable（**初判**，随后由 apt 口径覆盖）
//! - 两者都有，版本相同 → Installed
//!
//! 两级判定（FR-UPG-01）：
//! 1. 构建期用 [`deb_ver_cmp`] 做初判，保证即使拿不到 apt 也有可用结果；
//! 2. 构建完成后由 [`PackageIndex::apply_apt_query`] 用 `apt list --upgradable`
//!    的结果**覆盖**初判。apt 是唯一权威——它懂 `NotAutomatic`、pin、hold，
//!    这些策略不是版本号能算出来的。
//!
//! 校准失败时调用 [`PackageIndex::mark_uncalibrated`]，列表会带上
//! `upgradable_calibrated = false`，UI 必须显式提示口径未校验。

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::apt_query::{AptQuery, UpgradableItem};
use crate::backend::{SearchMode, ViewFilter};
use crate::model::{
    DetailExtensions, EntryExtensions, ListExtensions, PackageDetail, PackageEntry, PackageStatus,
    Page,
};
use crate::parser::{parse_index, RawPackage};

/// 一条合并后的包记录（内部表示）
#[derive(Debug, Clone)]
struct IndexEntry {
    entry: PackageEntry,
    raw: RawPackage,
    /// 已安装版本，按架构（`arch → version`）。
    ///
    /// dpkg 允许同名包多架构共存（amd64 + i386）。判定可升级时必须用
    /// **同架构**的已安装版本去比，不能拿 amd64 的候选去比 i386 的已装版本。
    installed_by_arch: HashMap<String, String>,
}

/// 读路径索引：一次构建，运行期只读查询
pub struct PackageIndex {
    /// name → 合并记录
    by_name: HashMap<String, IndexEntry>,
    /// 所有条目（保持插入序，供列表遍历）
    all: Vec<IndexEntry>,
    /// 可升级口径的校验状态，随每次 search 一并返回
    calibration: ListExtensions,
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
        Ok(Self::merge(installed, available, Some(arch)))
    }

    /// 从已解析的原始记录构建（供测试注入合成数据）
    pub fn from_raw(status: Vec<RawPackage>, lists: Vec<RawPackage>) -> Self {
        Self::merge(status, lists, None)
    }

    /// 指定本机架构构建（供多架构测试验证同架构比较）
    #[cfg(test)]
    pub fn from_raw_arch(status: Vec<RawPackage>, lists: Vec<RawPackage>, arch: &str) -> Self {
        Self::merge(status, lists, Some(arch))
    }

    fn merge(
        installed: Vec<RawPackage>,
        lists: Vec<RawPackage>,
        primary_arch: Option<&str>,
    ) -> Self {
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
                extensions: EntryExtensions::default(),
            };
            by_name.insert(
                raw.name.clone(),
                IndexEntry {
                    entry,
                    raw,
                    installed_by_arch: HashMap::new(),
                },
            );
        }

        // 再灌入已安装包，归并 status 与 installed_version
        for raw in installed {
            // 已安装版本：status 文件经 read_status 已把 Version 移入 installed_version
            let installed_ver = raw.installed_version.clone().unwrap_or_default();
            let arch = raw.architecture.clone().unwrap_or_default();
            if let Some(idx) = by_name.get_mut(&raw.name) {
                if !installed_ver.is_empty() {
                    idx.installed_by_arch.insert(arch, installed_ver);
                }
                idx.entry.installed_version =
                    Some(display_installed(&idx.installed_by_arch, primary_arch));
                // 初判：只在**同架构**上比版本。跨架构候选不参与——否则
                // 一个只装了 i386 的包会被 amd64 的候选误判为可升级。
                // 注意这只是初判，构建完成后 apt 口径会覆盖它。
                idx.entry.status = match comparable_installed(&idx.installed_by_arch, primary_arch) {
                    Some(iv)
                        if !iv.is_empty()
                            && deb_ver_cmp(&idx.entry.version, &iv) == Ordering::Greater =>
                    {
                        PackageStatus::Upgradable
                    }
                    _ => PackageStatus::Installed,
                };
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
                let mut installed_by_arch = HashMap::new();
                if !installed_ver.is_empty() {
                    installed_by_arch.insert(arch, installed_ver.clone());
                }
                let entry = PackageEntry {
                    name: raw.name.clone(),
                    version: installed_ver.clone(),
                    installed_version: Some(installed_ver),
                    status: PackageStatus::Installed,
                    size: raw.size,
                    section: raw.section.clone(),
                    summary: raw.summary.clone(),
                    extensions: EntryExtensions::default(),
                };
                by_name.insert(
                    raw.name.clone(),
                    IndexEntry {
                        entry,
                        raw,
                        installed_by_arch,
                    },
                );
            }
        }

        let all: Vec<IndexEntry> = by_name.values().cloned().collect();
        Self {
            by_name,
            all,
            calibration: ListExtensions::default(),
        }
    }

    /// 用 apt 的口径覆盖「可升级」判定（FR-UPG-01）。
    ///
    /// apt 是唯一权威。顺序很关键：先把版本比较得出的 Upgradable 全部清掉，
    /// 再按 apt 的集合重新标记。这样「版本号看着新、但 apt 因 pin/hold 不认」的包
    /// 不会漏网——这正是 238 vs 3 那类偏差的另一半来源。
    pub fn apply_apt_query(&mut self, query: &AptQuery) {
        let held: HashSet<&str> = query.held.iter().map(String::as_str).collect();

        // 1) 清掉旧口径与旧标签
        for idx in self.by_name.values_mut() {
            if idx.entry.installed_version.is_some() {
                idx.entry.status = PackageStatus::Installed;
            }
            idx.entry.extensions = EntryExtensions::default();
        }

        // 2) 以 apt 的集合为准
        for item in &query.upgradable {
            let from_backports = item.from_non_automatic_source(&query.suite_traits);
            let suites: Vec<String> = item
                .suite
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            if let Some(idx) = self.by_name.get_mut(&item.name) {
                idx.entry.status = PackageStatus::Upgradable;
                if !item.candidate_version.is_empty() {
                    idx.entry.version = item.candidate_version.clone();
                }
                if !item.installed_version.is_empty() {
                    idx.installed_by_arch
                        .insert(item.arch.clone(), item.installed_version.clone());
                    idx.entry.installed_version = Some(item.installed_version.clone());
                }
                idx.entry.extensions.candidate_suites = suites;
                idx.entry.extensions.from_backports = from_backports;
            } else {
                // apt 认识、索引里却没有（该源的 Packages 没被读到，或包只存在于
                // 别的架构索引）。补一条，宁可多一行，也不让「可升级」数量和 apt 对不上。
                self.by_name.insert(
                    item.name.clone(),
                    Self::entry_from_apt_item(item, suites, from_backports),
                );
            }
        }

        // 3) hold 标记（apt-mark showhold 是唯一来源）
        for idx in self.by_name.values_mut() {
            idx.entry.extensions.hold = held.contains(idx.entry.name.as_str());
        }

        self.all = self.by_name.values().cloned().collect();
        self.calibration = ListExtensions {
            upgradable_calibrated: true,
            calibration_error: None,
        };
    }

    /// 标记本次构建未能与 apt 对齐。
    ///
    /// 状态退回索引内的版本比较结果，但列表会带上未校验标志——UI 必须
    /// 显式提示，不得把这种结果当成 apt 的事实展示。
    pub fn mark_uncalibrated(&mut self, reason: impl Into<String>) {
        self.calibration = ListExtensions {
            upgradable_calibrated: false,
            calibration_error: Some(reason.into()),
        };
    }

    /// 只应用 hold 标记，不依赖「可升级」口径校准。
    ///
    /// `apt list --upgradable` 失败时仍可用 `apt-mark showhold` 得到锁定状态。
    /// 列表行必须在这种情况下也能显示锁标记；详情是否断言 hold 仍由
    /// `calibration.upgradable_calibrated` 决定。
    pub fn apply_held(&mut self, held: &HashSet<String>) {
        for idx in self.by_name.values_mut() {
            idx.entry.extensions.hold = held.contains(idx.entry.name.as_str());
        }
        self.all = self.by_name.values().cloned().collect();
    }

    /// 可升级口径是否已与 apt 对齐
    pub fn is_calibrated(&self) -> bool {
        self.calibration.upgradable_calibrated
    }

    /// 由 apt 记录补一条索引条目
    fn entry_from_apt_item(
        item: &UpgradableItem,
        suites: Vec<String>,
        from_backports: bool,
    ) -> IndexEntry {
        let entry = PackageEntry {
            name: item.name.clone(),
            version: item.candidate_version.clone(),
            installed_version: Some(item.installed_version.clone()),
            status: PackageStatus::Upgradable,
            size: 0,
            section: String::new(),
            summary: None,
            extensions: EntryExtensions {
                candidate_suites: suites,
                from_backports,
                hold: false,
            },
        };
        let mut installed_by_arch = HashMap::new();
        installed_by_arch.insert(item.arch.clone(), item.installed_version.clone());
        IndexEntry {
            entry,
            raw: RawPackage {
                name: item.name.clone(),
                architecture: Some(item.arch.clone()),
                version: item.candidate_version.clone(),
                installed_version: Some(item.installed_version.clone()),
                raw_status: Some("install ok installed".to_string()),
                size: 0,
                section: String::new(),
                summary: None,
                maintainer: None,
                homepage: None,
                depends: None,
            },
            installed_by_arch,
        }
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }

    /// 搜索 + 筛选 + 分页（兼容旧调用；默认包名+描述，正则无效时返回空页）。
    pub fn search(
        &self,
        query: &str,
        filter: ViewFilter,
        offset: usize,
        limit: usize,
    ) -> Page<PackageEntry> {
        self.search_with_mode(query, SearchMode::Both, filter, offset, limit)
            .unwrap_or_else(|_| Page {
                items: Vec::new(),
                total: 0,
                offset,
                limit,
                extensions: self.calibration.clone(),
            })
    }

    /// 搜索 + 筛选 + 分页（对应 IF-01 search_packages）。
    ///
    /// `query` 空串 = 全量列表；否则按 `mode` 匹配包名/描述。
    /// 查询按大小写不敏感正则编译；无效正则返回错误。
    pub fn search_with_mode(
        &self,
        query: &str,
        mode: SearchMode,
        filter: ViewFilter,
        offset: usize,
        limit: usize,
    ) -> Result<Page<PackageEntry>, String> {
        let q = query.trim();
        let matcher = if q.is_empty() {
            None
        } else {
            Some(
                regex::RegexBuilder::new(q)
                    .case_insensitive(true)
                    .build()
                    .map_err(|error| format!("正则表达式无效：{error}"))?,
            )
        };
        let matched: Vec<&PackageEntry> = self
            .all
            .iter()
            .filter(|e| filter_match(e.entry.status, filter))
            .filter(|e| {
                let Some(matcher) = &matcher else {
                    return true;
                };
                let in_name = matcher.is_match(&e.entry.name);
                let in_description = e
                    .entry
                    .summary
                    .as_deref()
                    .is_some_and(|summary| matcher.is_match(summary));
                match mode {
                    SearchMode::Name => in_name,
                    SearchMode::Description => in_description,
                    SearchMode::Both => in_name || in_description,
                }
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

        Ok(Page {
            items,
            total,
            offset,
            limit,
            extensions: self.calibration.clone(),
        })
    }

    /// 取包详情（对应 IF-02 get_package_detail）
    pub fn detail(&self, name: &str) -> Option<PackageDetail> {
        let idx = self.by_name.get(name)?;
        let entry = idx.entry.clone();

        let depends = split_depends(idx.raw.depends.as_deref());
        let reverse_depends = self.compute_reverse_depends(name);

        // hold 来自 apt 口径校准；口径未校验时无法断言，返回 None 而不是 false。
        // auto_marked 仍需读 /var/lib/apt/extended_states，暂留空。
        let extensions = DetailExtensions {
            hold: if self.calibration.upgradable_calibrated {
                Some(idx.entry.extensions.hold)
            } else {
                None
            },
            auto_marked: None,
        };

        Some(PackageDetail {
            entry,
            depends,
            reverse_depends,
            maintainer: idx.raw.maintainer.clone(),
            homepage: idx.raw.homepage.clone(),
            description: idx.raw.summary.clone(),
            architecture: None,
            priority: None,
            source_package: None,
            tags: Vec::new(),
            download_size: None,
            repository_sources: Vec::new(),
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

/// 展示用的已安装版本：优先本机架构，否则按架构名排序取第一个（保证确定性）。
fn display_installed(by_arch: &HashMap<String, String>, primary: Option<&str>) -> String {
    if let Some(p) = primary {
        if let Some(v) = by_arch.get(p) {
            return v.clone();
        }
    }
    by_arch
        .iter()
        .min_by(|a, b| a.0.cmp(b.0))
        .map(|(_, v)| v.clone())
        .unwrap_or_default()
}

/// 可参与「候选版本比较」的已安装版本。
///
/// 指定了本机架构却只装了别的架构时返回 `None`——跨架构的候选不能拿来
/// 判可升级。`primary` 为 `None`（测试/未知环境）时才退化为任取一个。
fn comparable_installed(
    by_arch: &HashMap<String, String>,
    primary: Option<&str>,
) -> Option<String> {
    match primary {
        Some(p) => by_arch.get(p).cloned(),
        None => by_arch
            .iter()
            .min_by(|a, b| a.0.cmp(b.0))
            .map(|(_, v)| v.clone()),
    }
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

    /// 构造一个 lists 的原始包（默认 amd64）
    fn list_pkg(name: &str, ver: &str, summary: &str) -> RawPackage {
        list_pkg_arch(name, ver, "amd64", summary)
    }

    /// 构造一个 lists 的原始包（指定架构）
    fn list_pkg_arch(name: &str, ver: &str, arch: &str, summary: &str) -> RawPackage {
        RawPackage {
            name: name.to_string(),
            architecture: Some(arch.to_string()),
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

    /// 构造一个 status 的原始包（默认 amd64）
    fn status_pkg(name: &str, ver: &str, deps: Option<&str>) -> RawPackage {
        status_pkg_arch(name, ver, "amd64", deps)
    }

    /// 构造一个 status 的原始包（指定架构）
    fn status_pkg_arch(name: &str, ver: &str, arch: &str, deps: Option<&str>) -> RawPackage {
        RawPackage {
            name: name.to_string(),
            architecture: Some(arch.to_string()),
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

    fn apt_item(name: &str, suite: &str, cand: &str, inst: &str) -> UpgradableItem {
        UpgradableItem {
            name: name.to_string(),
            arch: "amd64".to_string(),
            suite: suite.to_string(),
            candidate_version: cand.to_string(),
            installed_version: inst.to_string(),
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

    #[test]
    fn apt_query_overrides_version_comparison() {
        // 版本号看着可升级，但 apt 不认（如 pin 压住）→ 不得显示为可升级
        let lists = vec![
            list_pkg("pinned", "2.0", "P"),
            list_pkg("real", "2.0", "R"),
        ];
        let status = vec![
            status_pkg("pinned", "1.0", None),
            status_pkg("real", "1.0", None),
        ];
        let mut idx = PackageIndex::from_raw(status, lists);
        // 初判：两个都可升级
        assert_eq!(idx.search("", ViewFilter::Upgradable, 0, 10).total, 2);

        let query = AptQuery {
            upgradable: vec![apt_item("real", "stable", "2.0", "1.0")],
            held: vec![],
            suite_traits: HashMap::new(),
        };
        idx.apply_apt_query(&query);

        let up = idx.search("", ViewFilter::Upgradable, 0, 10);
        assert_eq!(up.total, 1);
        assert_eq!(up.items[0].name, "real");
        assert_eq!(up.extensions.upgradable_calibrated, true);
        assert_eq!(
            idx.detail("pinned").unwrap().entry.status,
            PackageStatus::Installed
        );
    }

    #[test]
    fn apt_query_does_not_invent_upgrades() {
        // 旧口径的经典偏差：backports 里版本更高，但 apt 不把它当候选。
        // 只要 apt 集合里没有，就不得出现在「可升级」。
        let lists = vec![list_pkg("bpo", "2.0~bpo13+1", "B")];
        let status = vec![status_pkg("bpo", "1.0", None)];
        let mut idx = PackageIndex::from_raw(status, lists);
        assert_eq!(idx.search("", ViewFilter::Upgradable, 0, 10).total, 1);

        idx.apply_apt_query(&AptQuery::default());
        assert_eq!(idx.search("", ViewFilter::Upgradable, 0, 10).total, 0);
    }

    #[test]
    fn apt_query_marks_backports_suites_and_hold() {
        let lists = vec![
            list_pkg("plain", "2.0", "P"),
            list_pkg("bpo", "2.0", "B"),
            list_pkg("locked", "2.0", "L"),
        ];
        let status = vec![
            status_pkg("plain", "1.0", None),
            status_pkg("bpo", "1.0", None),
            status_pkg("locked", "1.0", None),
        ];
        let mut idx = PackageIndex::from_raw(status, lists);

        let mut traits = HashMap::new();
        traits.insert("stable-backports".to_string(), true); // 非自动源
        traits.insert("stable".to_string(), false);

        let query = AptQuery {
            upgradable: vec![
                apt_item("plain", "stable", "2.0", "1.0"),
                apt_item("bpo", "stable-backports", "2.0", "1.0"),
                apt_item("locked", "stable", "2.0", "1.0"),
            ],
            held: vec!["locked".to_string()],
            suite_traits: traits,
        };
        idx.apply_apt_query(&query);

        let plain = idx.detail("plain").unwrap();
        assert_eq!(plain.entry.extensions.candidate_suites, vec!["stable"]);
        assert!(!plain.entry.extensions.from_backports);
        assert!(!plain.entry.extensions.hold);

        let bpo = idx.detail("bpo").unwrap();
        assert!(bpo.entry.extensions.from_backports);
        assert_eq!(bpo.entry.extensions.candidate_suites, vec!["stable-backports"]);

        // 锁定包仍在 apt 的可升级集合里，但必须带 hold 标记
        let locked = idx.detail("locked").unwrap();
        assert_eq!(locked.entry.status, PackageStatus::Upgradable);
        assert!(locked.entry.extensions.hold);
        assert_eq!(locked.extensions.hold, Some(true));
    }

    #[test]
    fn apt_query_adds_entry_missing_from_index() {
        // apt 认识但索引没读到 → 补一行，保证「可升级」数量与 apt 一致
        let mut idx = PackageIndex::from_raw(vec![], vec![]);
        idx.apply_apt_query(&AptQuery {
            upgradable: vec![apt_item("ghost", "stable", "2.0", "1.0")],
            held: vec![],
            suite_traits: HashMap::new(),
        });
        let up = idx.search("", ViewFilter::Upgradable, 0, 10);
        assert_eq!(up.total, 1);
        assert_eq!(up.items[0].name, "ghost");
        assert_eq!(up.items[0].installed_version.as_deref(), Some("1.0"));
    }

    #[test]
    fn uncalibrated_state_is_reported_per_page() {
        let lists = vec![list_pkg("aaa", "2.0", "A")];
        let status = vec![status_pkg("aaa", "1.0", None)];
        let mut idx = PackageIndex::from_raw(status, lists);
        idx.mark_uncalibrated("apt 不可用");

        let page = idx.search("", ViewFilter::Upgradable, 0, 10);
        assert!(!page.extensions.upgradable_calibrated);
        assert_eq!(
            page.extensions.calibration_error.as_deref(),
            Some("apt 不可用")
        );
        // 降级口径仍然给出结果（不是空列表冒充"没有更新"）
        assert_eq!(page.total, 1);
        // 口径未校验时，详情不得断言 hold=false
        assert_eq!(idx.detail("aaa").unwrap().extensions.hold, None);
    }

    #[test]
    fn uncalibrated_index_still_marks_held_packages_for_list() {
        // apt list --upgradable 失败时，hold 仍来自独立的 apt-mark 查询。
        // 列表行必须能看到锁标记；详情继续保守返回 None。
        let status = vec![status_pkg("locked", "1.0", None)];
        let mut idx = PackageIndex::from_raw(status, vec![]);
        idx.mark_uncalibrated("apt 不可用");
        idx.apply_held(&HashSet::from(["locked".to_string()]));

        let page = idx.search("", ViewFilter::All, 0, 10);
        assert_eq!(page.items.len(), 1);
        assert!(page.items[0].extensions.hold);
        assert_eq!(idx.detail("locked").unwrap().extensions.hold, None);
    }

    #[test]
    fn multi_arch_uses_same_arch_for_comparison() {
        // 已装 amd64 1.0 + i386 1.0，候选 amd64 2.0 → 同架构，可升级
        let lists = vec![list_pkg_arch("libfoo", "2.0", "amd64", "F")];
        let status = vec![
            status_pkg_arch("libfoo", "1.0", "amd64", None),
            status_pkg_arch("libfoo", "1.0", "i386", None),
        ];
        let idx = PackageIndex::from_raw_arch(status, lists, "amd64");
        assert_eq!(
            idx.detail("libfoo").unwrap().entry.status,
            PackageStatus::Upgradable
        );
    }

    #[test]
    fn multi_arch_does_not_compare_across_architectures() {
        // 只装了 i386，候选只有 amd64 → 不得跨架构判为可升级
        let lists = vec![list_pkg_arch("libfoo", "2.0", "amd64", "F")];
        let status = vec![status_pkg_arch("libfoo", "1.0", "i386", None)];
        let idx = PackageIndex::from_raw_arch(status, lists, "amd64");
        let entry = &idx.detail("libfoo").unwrap().entry;
        assert_eq!(entry.status, PackageStatus::Installed);
        // 展示的已装版本仍必须是真实的 i386 版本
        assert_eq!(entry.installed_version.as_deref(), Some("1.0"));
    }

    #[test]
    fn search_mode_and_regex_filter_fields() {
        let lists = vec![
            list_pkg("gedit", "1.0", "text editor"),
            list_pkg("vim", "2.0", "vi improved editor"),
        ];
        let idx = PackageIndex::from_raw(vec![], lists);

        let by_name = idx
            .search_with_mode("edit", SearchMode::Name, ViewFilter::All, 0, 10)
            .unwrap();
        assert_eq!(by_name.total, 1);
        assert_eq!(by_name.items[0].name, "gedit");

        let by_description = idx
            .search_with_mode("editor", SearchMode::Description, ViewFilter::All, 0, 10)
            .unwrap();
        assert_eq!(by_description.total, 2);

        let by_regex = idx
            .search_with_mode("^g.*t$", SearchMode::Name, ViewFilter::All, 0, 10)
            .unwrap();
        assert_eq!(by_regex.total, 1);
        assert_eq!(by_regex.items[0].name, "gedit");

        assert!(idx
            .search_with_mode("[", SearchMode::Both, ViewFilter::All, 0, 10)
            .is_err());
    }
}
