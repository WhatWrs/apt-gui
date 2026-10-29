// 前端 ↔ Tauri 命令调用封装（对应 MOD-Core IF-01 / IF-02）
import { invoke } from "@tauri-apps/api/core";
import type { PackageDetail, PackageEntry, Page, ViewFilter } from "@/types";

/// IF-01：搜索包（分页）
export function searchPackages(
  query: string,
  view: ViewFilter,
  offset: number,
  limit: number
): Promise<Page<PackageEntry>> {
  return invoke<Page<PackageEntry>>("search_packages", {
    query,
    view,
    offset,
    limit,
  });
}

/// IF-02：获取包详情
export function getPackageDetail(name: string): Promise<PackageDetail> {
  return invoke<PackageDetail>("get_package_detail", { name });
}
