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
}

/// 分页结果（对齐 model::Page）
export interface Page<T> {
  items: T[];
  total: number;
  offset: number;
  limit: number;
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

/// 视图筛选参数（对应后端 ViewFilter）
export type ViewFilter = "all" | "installed" | "upgradable";

// ---------------------------------------------------------------------------
// M3：事务模型（对齐 model.rs，serde lowercase）
// ---------------------------------------------------------------------------

/// 事务操作类型
export type TxnOp = "install" | "remove" | "purge";

/// 事务状态
export type TxnState = "pending" | "confirmed" | "applied" | "done" | "failed";

/// 单个包的变更（对齐 model::Change）
export interface Change {
  pkg: string;
  /** install / remove / purge / upgrade */
  action: string;
  from_ver: string | null;
  to_ver: string | null;
}

/// 事务对象（对齐 model::Transaction）
export interface Transaction {
  txn_id: string;
  changes: Change[];
  download_bytes: number;
  net_disk_delta: number;
  equivalent_cmd: string | null;
  state: TxnState;
}

/// 变更动作中文标签
export const changeActionLabel: Record<string, string> = {
  install: "安装",
  upgrade: "升级",
  remove: "卸载",
  purge: "清除",
};

/// 变更动作色相（安装/升级=绿，卸载/清除=红）
export const changeActionTone: Record<string, string> = {
  install: "text-green-700",
  upgrade: "text-green-700",
  remove: "text-red-700",
  purge: "text-red-700",
};
