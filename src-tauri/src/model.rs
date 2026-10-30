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

use serde::{Deserialize, Serialize};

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

// ---------------------------------------------------------------------------
// M3：事务模型（DATA-03 / DATA-05）
//
// 遵循 NFR-10：事务类型对发行版中立，不内嵌 apt 专有字段。
// `Change.action` 用中立动词（install / remove / purge / upgrade），
// 由后端翻译为具体包管理器语义。
// ---------------------------------------------------------------------------

/// 事务操作类型（中立枚举）
///
/// M4 扩展升级与清理族：`Upgrade`/`DistUpgrade`（FR-05）、`AutoRemove`/`Clean`（FR-11）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TxnOp {
    /// 安装
    Install,
    /// 卸载（保留配置）
    Remove,
    /// 清除（删除配置，PRD BR-02）
    Purge,
    /// 升级（保守：只升级指定包到新版本，不增删依赖，BR-03）
    Upgrade,
    /// 全系统升级（高风险：可能增删依赖，BR-03 需与 upgrade 文案区分）
    DistUpgrade,
    /// 自动移除孤儿依赖（PRD FR-11，删除类操作）
    AutoRemove,
    /// 清理缓存（PRD FR-11，豁免变更预览，无变更集）
    Clean,
}

impl TxnOp {
    /// 是否为删除类操作（卸载/清除/autoremove），前端需红色警示
    pub fn is_removal(&self) -> bool {
        matches!(self, Self::Remove | Self::Purge | Self::AutoRemove)
    }

    /// 是否豁免变更预览（clean 无变更集，直接执行）
    pub fn is_preview_exempt(&self) -> bool {
        matches!(self, Self::Clean)
    }

    /// 是否为高风险全系统操作（dist-upgrade），前端需二次确认
    pub fn is_high_risk(&self) -> bool {
        matches!(self, Self::DistUpgrade)
    }
}

impl std::fmt::Display for TxnOp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Install => "install",
            Self::Remove => "remove",
            Self::Purge => "purge",
            Self::Upgrade => "upgrade",
            Self::DistUpgrade => "dist-upgrade",
            Self::AutoRemove => "autoremove",
            Self::Clean => "clean",
        };
        write!(f, "{s}")
    }
}

/// 事务状态机（DATA-03.state）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TxnState {
    /// 已解析出变更集，等待确认
    Pending,
    /// 用户已确认，尚未执行
    Confirmed,
    /// 执行中
    Applied,
    /// 执行成功
    Done,
    /// 执行失败
    Failed,
}

/// 单个包的变更（DATA-03.changes[]）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub pkg: String,
    /// 中立动作：install / remove / purge / upgrade
    pub action: String,
    /// 源版本（若适用，否则 None）
    pub from_ver: Option<String>,
    /// 目标版本（若适用，否则 None）
    pub to_ver: Option<String>,
    /// 是否为 Essential 包（系统必需包）。卸载它 apt 会拒绝并需
    /// `--allow-remove-essential` 绕过，GUI 不提供绕过，预览即拦（见 FR-11 安全）。
    pub essential: bool,
}

/// 事务对象（DATA-03）
///
/// resolve_changes 生成 Pending 态；确认后 apply_transaction 推进状态。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transaction {
    pub txn_id: String,
    /// 原始操作类型（apply 直接据此执行，M4 起不再从变更集反推）
    pub op: TxnOp,
    /// 用户请求的原始包名列表（apply 用它跑 apt 命令；含连带变更由 apt 处理）
    pub packages: Vec<String>,
    /// 变更集：将安装 / 升级 / 删除的包
    pub changes: Vec<Change>,
    /// 下载体积（字节，apt 输出 `Need to get` 解析；无则 0）
    pub download_bytes: u64,
    /// 磁盘净变化（正=占更多，负=释放，字节）
    pub net_disk_delta: i64,
    /// 等效命令（FR-12 同源展示用，M3 可空）
    pub equivalent_cmd: Option<String>,
    /// 变更集是否包含卸载 Essential 包（系统必需包）。为 true 时前端必须
    /// 红色告警并拒绝执行（GUI 不提供 `--allow-remove-essential` 绕过）。
    pub has_essential_removal: bool,
    pub state: TxnState,
}

impl Transaction {
    /// 由变更集派生：是否存在对 Essential 包的卸载/清除。
    pub fn compute_has_essential_removal(changes: &[Change]) -> bool {
        changes.iter().any(|c| {
            c.essential && matches!(c.action.as_str(), "remove" | "purge")
        })
    }
}

impl Transaction {
    /// 将安装 / 升级的包数（非删除）
    pub fn install_count(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| c.action == "install" || c.action == "upgrade")
            .count()
    }

    /// 将删除的包数
    pub fn remove_count(&self) -> usize {
        self.changes
            .iter()
            .filter(|c| c.action == "remove" || c.action == "purge")
            .count()
    }
}

/// 单源索引刷新结果（FR-10，IF-05 refresh_lists 的输出承载）
///
/// 发行版中立（NFR-10）：`name` 为源名，`ok` 为是否刷新成功，
/// `detail` 为人类可读摘要。具体解析由后端（apt update 输出）负责。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRefresh {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// broken 包检测报告（对应系分 IF-07 detect_broken / NFR-06 / FLOW-03）
///
/// 发行版中立：`broken` 为检出有问题的包名列表，`detail` 为人类可读说明。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BrokenReport {
    /// 是否有 broken 包（待修复）
    pub has_broken: bool,
    /// 被检出的包名（可为空，仍可能 has_broken 因 dpkg 输出非包名行）
    pub broken: Vec<String>,
    /// 人类可读说明（含建议修复入口文案）
    pub detail: String,
}

impl BrokenReport {
    /// 无问题
    pub fn clean(detail: impl Into<String>) -> Self {
        Self {
            has_broken: false,
            broken: Vec::new(),
            detail: detail.into(),
        }
    }

    /// 有 broken 包
    pub fn broken(detail: impl Into<String>) -> Self {
        Self {
            has_broken: true,
            broken: Vec::new(),
            detail: detail.into(),
        }
    }
}

/// 错误载荷（DATA-05，跨 IPC 传递，对齐 DEC-06）
///
/// `code` 为中立错误码枚举；`message` 面向用户的简述；`raw_stderr` 附原始输出。
#[derive(Debug, Clone, Serialize)]
pub struct ErrorPayload {
    pub code: String,
    pub message: String,
    pub raw_stderr: Option<String>,
}

impl ErrorPayload {
    /// 便捷构造：仅有 message 的普通错误
    pub fn msg(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            raw_stderr: None,
        }
    }
}
