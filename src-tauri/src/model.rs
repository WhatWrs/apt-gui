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
    /// apt 专有语义（候选来源 / 锁定）归入扩展字段，遵循 NFR-10
    pub extensions: EntryExtensions,
}

/// 列表条目的发行版扩展字段（NFR-10 / FR-UPG-02 / FR-UPG-03）。
///
/// 刻意不进主契约：`hold` 与「候选来自哪个源」都是 apt 概念，
/// 换成其他包管理器这套字段没有对应物。
#[derive(Debug, Clone, Default, Serialize)]
pub struct EntryExtensions {
    /// 候选版本来源 suite 列表（apt 输出 `<name>/<suite>` 的 suite 部分）；
    /// 无候选或口径未校验时为空
    pub candidate_suites: Vec<String>,
    /// 候选仅来自「默认不作为升级候选」的源（如 Debian backports）
    pub from_backports: bool,
    /// 是否被 `apt-mark hold` 锁定
    pub hold: bool,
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
    /// 二进制包架构（apt-cache show 的 Architecture）
    pub architecture: Option<String>,
    /// 包优先级（apt-cache show 的 Priority）
    pub priority: Option<String>,
    /// 源码包名（apt-cache show 的 Source，去掉版本约束）
    pub source_package: Option<String>,
    /// 包标签（apt-cache show 的 Tag，逗号/多行拆开）
    pub tags: Vec<String>,
    /// 下载大小（apt-cache show 的 Size，字节）
    pub download_size: Option<u64>,
    /// 仓库来源（apt-cache policy 的候选来源行，如 `trixie/main amd64`）
    pub repository_sources: Vec<String>,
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

/// 已安装包登记的文件/目录清单（DATA-06，FR-14 / IF-08）。
///
/// 注意：这是 dpkg 登记的路径，**不保证当前存在**；目录项也会出现。
#[derive(Debug, Clone, Serialize)]
pub struct PackageFiles {
    /// 实际查询的包规格；多架构回退时可能带 `:arch`
    pub package: String,
    /// dpkg 登记的路径（含目录），按 dpkg 输出顺序
    pub files: Vec<String>,
    /// 是否因实现上限截断
    pub truncated: bool,
}

/// 某路径的所属包（DATA-07，FR-14 / IF-09）。
#[derive(Debug, Clone, Serialize)]
pub struct FileOwners {
    /// 查询的绝对路径
    pub path: String,
    /// 完整包规格（可能带 `:arch`），去重后排序
    pub packages: Vec<String>,
    /// apt/dpkg 专有语义放扩展字段，遵循 NFR-10
    pub extensions: FileQueryExtensions,
}

/// 文件归属查询的发行版扩展字段。
///
/// diversion 是 dpkg 专有概念，刻意不放进 [`FileOwners`] 主契约。
#[derive(Debug, Clone, Default, Serialize)]
pub struct FileQueryExtensions {
    /// 原始 diversion 行（如 `diversion by glx-diversions from: ...`）
    pub diversions: Vec<String>,
}

/// 分页结果（对应 IF-01 search_packages 的输出承载）
#[derive(Debug, Clone, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    /// 列表级发行版扩展（NFR-10）：可升级口径的校验状态
    pub extensions: ListExtensions,
}

/// 列表级扩展字段：说明这一份列表的数据可信度。
///
/// 仅用于「可升级」口径。`upgradable_calibrated == false` 时，
/// UI **必须**显式提示口径未校验，不得把版本比较的结果当作事实。
#[derive(Debug, Clone, Default, Serialize)]
pub struct ListExtensions {
    /// 「可升级」是否已用 apt 自身口径校准。
    /// true = status 由 `apt list --upgradable` 决定；false = 降级为索引内版本比较。
    pub upgradable_calibrated: bool,
    /// 未校准的原因（人类可读）；已校准时为 None
    pub calibration_error: Option<String>,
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
    /// `download_bytes` 是否可信。false 时 UI 必须显示"未知"，不得把 0 当事实。
    pub download_known: bool,
    /// `net_disk_delta` 是否可信。
    pub disk_known: bool,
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

// ---------------------------------------------------------------------------
// M6：写操作结构化错误（FLOW-01 / FLOW-02 / IF-04）
//
// 写接口（apply_transaction / refresh_lists）在锁协调后可返回结构化错误，
// 让前端能区分「Busy（本工具另一写操作）」「LockHeld（外部进程持锁）」
// 「PreviewDrifted（预览后系统状态变化）」与「真实执行失败」，分别给不同的
// UI（等待/取消对话框、回到预览二次确认、失败提示）。
//
// 用 `serde(tag="kind", rename_all="lowercase")` 序列化为
// `{kind:"busy"}` / `{kind:"lockheld", holder}` 等，前端按 kind 分支；
// 旧的 `setError(String(e))` 仍能字符串化（Tauri 会把 Err 转成可显示串）。
// ---------------------------------------------------------------------------

/// 写操作的结构化错误（发行版中立，M6 新增）
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WriteError {
    /// 本工具另一写操作正持有全局事务锁（不排队，立即拒绝）
    Busy,
    /// 外部进程（unattended-upgrades 等）正占用 dpkg/apt 锁
    LockHeld {
        /// 持锁进程名（如 unattended-upgrades）
        holder: String,
    },
    /// 预览后系统状态已变化，re-resolve 与 pending 变更集不一致
    PreviewDrifted,
    /// 用户请求中断，执行已停止（US-UIR-05b）。
    ///
    /// 注意：这不代表系统状态一定干净；调用方必须随后触发 broken 检测（NFR-06）。
    Cancelled {
        /// 面向用户的说明
        message: String,
    },
    /// 真实执行失败
    Failed {
        /// 面向用户的错误信息
        message: String,
    },
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(f, "另一操作正在进行，请稍后再试"),
            Self::LockHeld { holder } => {
                write!(f, "系统包管理锁被外部进程占用：{holder}")
            }
            Self::PreviewDrifted => {
                write!(f, "预览后系统状态可能已变化，请重新预览")
            }
            Self::Cancelled { message } => write!(f, "{message}"),
            Self::Failed { message } => write!(f, "{message}"),
        }
    }
}

impl From<WriteError> for String {
    fn from(e: WriteError) -> String {
        e.to_string()
    }
}

// ---------------------------------------------------------------------------
// M6：历史（FR-08 / DATA-04 / IF-06）
//
// history.log 为用户可见历史主源；AuditRecord 为自建运行审计（持久化到应用
// 数据目录，脱敏后追加写入）。二者合并后由 get_history 按时间倒序返回。
// 类型保持发行版中立（NFR-10 / OI-06），不内嵌 apt 专有字段。
// ---------------------------------------------------------------------------

/// 历史条目（IF-06 get_history 的输出承载，发行版中立）
///
/// `source` 标记来源：`history.log`（系统 apt 日志）或 `audit`（本工具自建审计）。
#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntry {
    /// 时间戳（ISO 或 history.log 的 `YYYY-MM-DD HH:MM:SS`）
    pub ts: String,
    /// 发起者（`history.log` 的 Requested-By；AuditRecord 的 actor）
    pub actor: String,
    /// 动作（install / remove / purge / upgrade / downgrade / update / clean …）
    pub op: String,
    /// 目标包名
    pub pkg: String,
    /// 版本变化摘要（如 `4.1.0.1346 → 4.1.0.1417`；新装则仅新版本）
    pub version: String,
    /// 来源：`history.log` | `audit`
    pub source: String,
}

/// 运行期审计记录（DATA-04，M6 持久化到应用数据目录）
///
/// 每次 apply 进入执行段后落一条（成功 + 失败均落，失败带 error_code）。
/// Busy / LockHeld / PreviewDrifted 不落——那些不是"执行过"。
/// 写入前经 [`crate::audit::redact`] 脱敏。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    pub txn_id: String,
    /// 时间戳（纳秒级系统时间，ISO 格式）
    pub ts: String,
    /// 发起者（当前为 GUI，占位）
    pub actor: String,
    /// 操作类型（op.to_string()）
    pub op: String,
    /// done | failed
    pub result: String,
    /// 失败时的错误码/信息（成功为 None）
    pub error_code: Option<String>,
}
