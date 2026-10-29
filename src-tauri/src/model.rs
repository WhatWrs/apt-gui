//! 数据模型（对应系分 §5 DATA）
//!
//! 核心原则（NFR-10 / OI-06）：主契约保持**发行版中立**，
//! 不内嵌 apt 专有概念。apt 特有语义（hold / auto_marked）归入
//! `extensions` 可选字段，不进主契约。
//!
//! 本模块定义：
//! - [`PackageStatus`]：安装状态中立枚举
//! - [`PackageEntry`]（DATA-01）：列表视图摘要
//! - [`PackageDetail`]（DATA-02）：详情页数据
//! - [`DetailExtensions`]：apt 专有扩展字段容器
//! - [`Page`]：分页承载（供 IF-01 search_packages 用）

use serde::Serialize;

/// 包安装状态（发行版中立，对应 DATA-01.status）
///
/// - `Available`   已收录但未安装
/// - `Installed`   已安装且无新版本
/// - `Upgradable`  已安装且有可用新版本
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageStatus {
    Available,
    Installed,
    Upgradable,
}

/// 列表视图的包摘要（DATA-01）
///
/// 索引加载期构建，运行期只读。字段名对齐系分 DATA-01：
/// name / version / installed_version / status / size / section。
#[derive(Debug, Clone, Serialize)]
pub struct PackageEntry {
    pub name: String,
    /// 可用版本（候选版本）
    pub version: String,
    /// 已安装版本；未安装为 None
    pub installed_version: Option<String>,
    pub status: PackageStatus,
    /// Installed-Size，单位 KB
    pub size: u64,
    pub section: String,
    /// 一行短描述（列表可展示，PRD FR-01 搜索含描述）
    pub summary: Option<String>,
}

/// 包详情（DATA-02），详情页按需拉取
#[derive(Debug, Clone, Serialize)]
pub struct PackageDetail {
    pub entry: PackageEntry,
    /// 运行时依赖包名列表
    pub depends: Vec<String>,
    /// 反向依赖（谁依赖我）
    pub reverse_depends: Vec<String>,
    pub maintainer: Option<String>,
    pub homepage: Option<String>,
    /// 完整描述（首行 summary + 多行体）
    pub description: Option<String>,
    /// apt 专有语义（hold / auto_marked）归入扩展字段，遵循 NFR-10
    pub extensions: DetailExtensions,
}

/// 发行版中立的详情扩展字段。
///
/// 刻意**不把 hold/auto_marked 做成顶级必填字段**，而是放进扩展容器——
/// 对齐 NFR-10："apt 特有语义置于可选扩展字段，主契约保持发行版中立"。
#[derive(Debug, Clone, Default, Serialize)]
pub struct DetailExtensions {
    /// apt: 是否 hold（锁定版本）
    pub hold: Option<bool>,
    /// apt: 是否自动安装标记
    pub auto_marked: Option<bool>,
}

/// 分页结果（对应 IF-01 search_packages 的输出承载）
#[derive(Debug, Clone, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
}
