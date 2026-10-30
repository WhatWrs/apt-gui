// 前端 ↔ Tauri 命令调用封装（对应 MOD-Core IF-01 / IF-02）
import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  BrokenReport,
  HistoryEntry,
  PackageDetail,
  PackageEntry,
  Page,
  SourceRefresh,
  Transaction,
  TxnOp,
  ViewFilter,
  WriteError,
} from "@/types";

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

/// IF-03：预演写操作，返回待确认事务（不改系统）
export function resolveChanges(
  op: TxnOp,
  packages: string[]
): Promise<Transaction> {
  return invoke<Transaction>("resolve_changes", { op, packages });
}

/// IF-04：执行已确认事务（M3 降权跑通）
export function applyTransaction(txn: Transaction): Promise<Transaction> {
  return invoke<Transaction>("apply_transaction", { txn });
}

/// IF-05：刷新包索引（FR-10，逐源返回结果）
export function refreshLists(): Promise<SourceRefresh[]> {
  return invoke<SourceRefresh[]>("refresh_lists");
}

/// IF-07：检测 broken 包（NFR-06 / FLOW-03）
export function detectBroken(): Promise<BrokenReport> {
  return invoke<BrokenReport>("detect_broken");
}

/// IF-06：读取包管理历史（FR-08，只读零提权）
export function getHistory(limit = 50): Promise<HistoryEntry[]> {
  return invoke<HistoryEntry[]>("get_history", { limit });
}

/// UI-R3 / US-UIR-02：读取 UI 偏好设置
export function getSettings(): Promise<AppSettings> {
  return invoke<AppSettings>("get_settings");
}

/// UI-R3 / US-UIR-02：保存 UI 偏好设置
export function setSettings(settings: AppSettings): Promise<void> {
  return invoke<void>("set_settings", { settings });
}

/// 把 Tauri 写操作被拒绝时抛出的值解析为结构化 WriteError。
///
/// 后端 `apply_transaction`/`refresh_lists` 返回 `Result<_, WriteError>`，
/// 被拒绝时 Tauri 抛出的 `err` 序列化为 `{kind:"busy"}` 等。解析失败（如
/// 历史遗留的纯字符串错误）则归一为 `{kind:"failed", message}`，UI 统一处理。
export function parseWriteError(err: unknown): WriteError {
  if (err && typeof err === "object" && "kind" in err) {
    const obj = err as Record<string, unknown>;
    const kind = obj.kind as WriteError["kind"];
    if (["busy", "lockheld", "previewdrifted", "failed"].includes(kind)) {
      return {
        kind,
        holder: typeof obj.holder === "string" ? obj.holder : undefined,
        message: typeof obj.message === "string" ? obj.message : undefined,
      };
    }
  }
  // 归一：字符串错误（旧契约）或未知形状
  return { kind: "failed", message: String(err) };
}
