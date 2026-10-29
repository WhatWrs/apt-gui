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
