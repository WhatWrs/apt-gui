// 前端类型：与 src-tauri/src/model.rs 的序列化结构一一对应

/// 包安装状态（对齐 model::PackageStatus，serde lowercase）
export type PackageStatus = "available" | "installed" | "upgradable";

/// 列表视图包摘要（对齐 model::PackageEntry）
export interface PackageEntry {
  name: string;
  /** 可用版本 */
  version: string;
  /** 已安装版本，未安装为 null */
  installed_version: string | null;
  status: PackageStatus;
  /** Installed-Size，KB */
  size: number;
  section: string;
  summary: string | null;
  /** apt 专有语义（对齐 model::EntryExtensions） */
  extensions: EntryExtensions;
}

/// 列表条目的 apt 扩展字段（对齐 model::EntryExtensions）
export interface EntryExtensions {
  /** 候选版本来源 suite 列表；无候选或口径未校验时为空 */
  candidate_suites: string[];
  /** 候选仅来自「默认不作为升级候选」的源（如 Debian backports） */
  from_backports: boolean;
  /** 是否被 apt-mark hold 锁定 */
  hold: boolean;
}

/// 分页结果（对齐 model::Page）
export interface Page<T> {
  items: T[];
  total: number;
  offset: number;
  limit: number;
  /** 列表级扩展：可升级口径的校验状态（对齐 model::ListExtensions） */
  extensions: ListExtensions;
}

/// 列表级扩展（对齐 model::ListExtensions）
export interface ListExtensions {
  /** true = 「可升级」已用 apt 自身口径校准；false = 降级为版本比较 */
  upgradable_calibrated: boolean;
  /** 未校准原因，已校准时为 null */
  calibration_error: string | null;
}

/// apt 专有扩展字段（对齐 model::DetailExtensions）
export interface DetailExtensions {
  hold: boolean | null;
  auto_marked: boolean | null;
}

/// 包详情（对齐 model::PackageDetail）
export interface PackageDetail {
  entry: PackageEntry;
  depends: string[];
  reverse_depends: string[];
  maintainer: string | null;
  homepage: string | null;
  description: string | null;
  extensions: DetailExtensions;
}

/// 已安装包登记的文件/目录清单（对齐 model::PackageFiles）
export interface PackageFiles {
  /** 实际查询的包规格；多架构回退时可能带 :arch */
  package: string;
  /** dpkg 登记的路径（含目录），不保证当前存在 */
  files: string[];
  truncated: boolean;
}

/// 文件归属查询的 apt/dpkg 扩展字段（对齐 model::FileQueryExtensions）
export interface FileQueryExtensions {
  diversions: string[];
}

/// 某路径的所属包（对齐 model::FileOwners）
export interface FileOwners {
  path: string;
  /** 完整包规格（可能带 :arch） */
  packages: string[];
  extensions: FileQueryExtensions;
}

/// 视图筛选参数（对应后端 ViewFilter）
export type ViewFilter = "all" | "installed" | "upgradable";

// ---------------------------------------------------------------------------
// M3：事务模型（对齐 model.rs，serde lowercase）
// ---------------------------------------------------------------------------

/// 事务操作类型
export type TxnOp =
  | "install"
  | "remove"
  | "purge"
  | "upgrade"
  | "dist-upgrade"
  | "autoremove"
  | "clean";

/// 事务状态
export type TxnState = "pending" | "confirmed" | "applied" | "done" | "failed";

/// 单个包的变更（对齐 model::Change）
export interface Change {
  pkg: string;
  /** install / remove / purge / upgrade */
  action: string;
  from_ver: string | null;
  to_ver: string | null;
  /** 是否为 Essential 包（系统必需包），卸载它 apt 会拒绝 */
  essential: boolean;
}

/// 事务对象（对齐 model::Transaction，M4 新增 op / packages）
export interface Transaction {
  txn_id: string;
  /** 原始操作类型（apply 直接据此执行） */
  op: TxnOp;
  /** 用户请求的原始包名列表（可为空=全系统操作） */
  packages: string[];
  changes: Change[];
  download_bytes: number;
  net_disk_delta: number;
  /** download_bytes 是否可信；false 时 UI 必须显示"未知" */
  download_known: boolean;
  /** net_disk_delta 是否可信 */
  disk_known: boolean;
  equivalent_cmd: string | null;
  /** 变更集是否包含卸载 Essential 包（GUI 拒绝执行） */
  has_essential_removal: boolean;
  state: TxnState;
}

/// 单源索引刷新结果（对齐 model::SourceRefresh）
export interface SourceRefresh {
  name: string;
  ok: boolean;
  detail: string;
}

/// broken 包检测报告（对齐 model::BrokenReport，NFR-06）
export interface BrokenReport {
  has_broken: boolean;
  broken: string[];
  detail: string;
}

/// 变更动作中文标签
export const changeActionLabel: Record<string, string> = {
  install: "安装",
  upgrade: "升级",
  remove: "卸载",
  purge: "清除",
};

/// 变更动作色相（安装/升级=成功色，卸载/清除=危险色），走语义 token
export const changeActionTone: Record<string, string> = {
  install: "text-success",
  upgrade: "text-success",
  remove: "text-destructive",
  purge: "text-destructive",
};

/// 事务操作中文标签（按钮 / 弹窗标题用）
export const txnOpLabel: Record<TxnOp, string> = {
  install: "安装",
  remove: "卸载",
  purge: "清除",
  upgrade: "升级",
  "dist-upgrade": "全系统升级",
  autoremove: "清理孤立依赖",
  clean: "清理缓存",
};

/// 事务操作是否需要红色警示（删除/清理类）
export const txnOpDanger: ReadonlySet<TxnOp> = new Set([
  "remove",
  "purge",
  "autoremove",
]);

// ---------------------------------------------------------------------------
// M6：结构化写错误（对齐 model::WriteError，serde tag="kind"）+ 历史
// ---------------------------------------------------------------------------

/// 写操作错误 kind（对齐 model::WriteError 的 serde tag）
export type WriteErrorKind =
  | "busy" // 本工具另一写操作持锁
  | "lockheld" // 外部进程（unattended-upgrades 等）持 dpkg 锁
  | "previewdrifted" // 预览后系统状态变化
  | "cancelled" // 用户请求中断（US-UIR-05b）
  | "failed"; // 真实执行失败

/// 写操作结构化错误（后端返回 `Err` 时 Tauri 序列化为该形状）
export interface WriteError {
  kind: WriteErrorKind;
  holder?: string;
  message?: string;
}

/// 历史条目（对齐 model::HistoryEntry，IF-06）
export interface HistoryEntry {
  /** 时间戳（ISO 或 history.log 的 `YYYY-MM-DD  HH:MM:SS`） */
  ts: string;
  /** 发起者 */
  actor: string;
  /** install / remove / purge / upgrade / downgrade / update / clean … */
  op: string;
  /** 目标包名（审计记录为 txn_id） */
  pkg: string;
  /** 版本变化摘要（如 `4.1.0.1346 → 4.1.0.1417`；失败审计展示错误码） */
  version: string;
  /** 来源：history.log | audit */
  source: string;
}

/// 历史动作中文标签
export const historyOpLabel: Record<string, string> = {
  install: "安装",
  upgrade: "升级",
  downgrade: "降级",
  remove: "卸载",
  purge: "清除",
  autoremove: "清理孤立依赖",
  update: "刷新索引",
  clean: "清理缓存",
  unknown: "未知",
};

/// 历史来源中文标签
export const historySourceLabel: Record<string, string> = {
  "history.log": "系统日志",
  audit: "本工具",
};

// ---------------------------------------------------------------------------
// UI-R3：偏好设置（对齐 settings.rs，US-UIR-02）
// ---------------------------------------------------------------------------

/// UI 偏好设置
export interface AppSettings {
  /** 初始视图：all | installed | upgradable（偏好只影响初始视图，不改视图集合） */
  default_view: ViewFilter;
  /**
   * F4：管理员授权保持时长（整分钟）。
   * 0 = 每次操作都询问；上限 5 由 polkit 自身决定，应用只能提前撤销。
   */
  auth_keep_minutes: number;
  /** 默认主题；Tauri 界面当前只保留该字段，GPUI 原生界面启动时读取 */
  default_theme: "dark" | "light";
}
