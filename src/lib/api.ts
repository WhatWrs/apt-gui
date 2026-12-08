// 前端 ↔ Tauri 命令调用封装（对应 MOD-Core IF-01 / IF-02）
import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  BrokenReport,
  FileOwners,
  HistoryEntry,
  PackageDetail,
  PackageEntry,
  PackageFiles,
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

/// FR-UXF-05：读取包的程序图标（data URL）；无图标返回 null
export function getPackageIcon(name: string): Promise<string | null> {
  return invoke<string | null>("get_package_icon", { name });
}

/// FR-UXF-01：用系统默认浏览器打开 http/https 外链
export function openExternal(url: string): Promise<void> {
  return invoke<void>("open_external", { url });
}

/// IF-08：查看已安装包登记的文件/目录清单（FR-14）
export function listPackageFiles(name: string): Promise<PackageFiles> {
  return invoke<PackageFiles>("list_package_files", { name });
}

/// IF-09：反查某绝对路径由哪些已安装包登记（FR-14）
export function findFileOwners(path: string): Promise<FileOwners> {
  return invoke<FileOwners>("find_file_owners", { path });
}

/// IF-03：预演写操作，返回待确认事务（不改系统）
export function resolveChanges(
  op: TxnOp,
  packages: string[]
): Promise<Transaction> {
  return invoke<Transaction>("resolve_changes", { op, packages });
}

/// IF-04：执行已确认事务（M5 提权执行）
///
/// `runId` 由前端生成（UUID），后端用它把「取消执行」绑定到本次运行，
/// 避免晚到的取消误伤下一次执行（US-UIR-05b）。
export function applyTransaction(
  txn: Transaction,
  runId: string
): Promise<Transaction> {
  return invoke<Transaction>("apply_transaction", { txn, runId });
}

/// F3：锁定/解除锁定单个包（apt-mark hold/unhold，走同一套提权与实时输出）
export function setPackageHold(
  name: string,
  hold: boolean,
  runId: string
): Promise<boolean | null> {
  // null = 命令执行成功，但执行后复核不可用；界面应显示「暂无法确认」
  return invoke<boolean | null>("set_package_hold", { name, hold, runId });
}

/// IF-05：刷新包索引（FR-10，逐源返回结果）
export function refreshLists(runId: string): Promise<SourceRefresh[]> {
  return invoke<SourceRefresh[]>("refresh_lists", { runId });
}

/// US-UIR-05b：请求中断当前执行。
///
/// `Ok(false)` 表示执行已结束、控制通道已关闭（取消自然失效，不算错误）。
export function cancelRun(runId: string): Promise<boolean> {
  return invoke<boolean>("cancel_run", { runId });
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
    if (
      ["busy", "lockheld", "previewdrifted", "cancelled", "failed"].includes(
        kind
      )
    ) {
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
