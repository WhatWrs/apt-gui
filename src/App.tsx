import { useCallback, useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Search, RefreshCw, Loader2, Wrench, Trash2, Database, Layers } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import {
  applyTransaction,
  getPackageDetail,
  refreshLists,
  resolveChanges,
  searchPackages,
} from "@/lib/api";
import {
  changeActionLabel,
  changeActionTone,
  txnOpDanger,
  txnOpLabel,
} from "@/types";
import type {
  PackageDetail as PackageDetailT,
  PackageEntry,
  SourceRefresh,
  Transaction,
  TxnOp,
  ViewFilter,
} from "@/types";

/** 状态徽章颜色映射 */
const statusVariant = {
  available: "available",
  installed: "installed",
  upgradable: "upgradable",
} as const;

/** 状态中文标签 */
const statusLabel = {
  available: "可用",
  installed: "已安装",
  upgradable: "可升级",
} as const;

export default function App() {
  const [packages, setPackages] = useState<PackageEntry[]>([]);
  const [total, setTotal] = useState(0);
  const [query, setQuery] = useState("");
  const [view, setView] = useState<ViewFilter>("all");
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<PackageEntry | null>(null);
  const [detail, setDetail] = useState<PackageDetailT | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);

  // M3：事务预览与执行
  const [preview, setPreview] = useState<{
    op: TxnOp;
    /** 操作中文标签（安装/升级/卸载） */
    label: string;
    /** 高风险操作（dist-upgrade）需二次确认 */
    highRisk: boolean;
    txn: Transaction | null;
  } | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [applying, setApplying] = useState(false);
  /** 高风险操作（dist-upgrade）二次确认是否已点过 */
  const [riskConfirmed, setRiskConfirmed] = useState(false);
  const [result, setResult] = useState<string | null>(null);

  // M4：源刷新状态 + 清理缓存（豁免预览，直接执行）
  const [refreshing, setRefreshing] = useState(false);
  const [refreshResult, setRefreshResult] = useState<SourceRefresh[] | null>(null);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const [cleaning, setCleaning] = useState(false);

  const parentRef = useRef<HTMLDivElement>(null);
  const debounceRef = useRef<number | undefined>(undefined);

  // 加载列表（防抖 300ms 自动搜索，对应 NFR-02）
  const load = useCallback(
    async (q: string, v: ViewFilter, showLoading = true) => {
      if (showLoading) setLoading(true);
      try {
        const page = await searchPackages(q, v, 0, 500);
        setPackages(page.items);
        setTotal(page.total);
        setError(null);
      } catch (e) {
        setError(String(e));
      } finally {
        if (showLoading) setLoading(false);
      }
    },
    []
  );

  // 首次加载全部
  useEffect(() => {
    void load(query, view);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 搜索输入防抖
  const onQueryChange = (q: string) => {
    setQuery(q);
    if (debounceRef.current) window.clearTimeout(debounceRef.current);
    debounceRef.current = window.setTimeout(() => {
      void load(q, view, false);
    }, 300);
  };

  // 切换视图筛选立即重查
  const onViewChange = (v: ViewFilter) => {
    setView(v);
    void load(query, v);
  };

  // 选中某包 → 拉详情
  const select = async (entry: PackageEntry) => {
    setSelected(entry);
    setDetailLoading(true);
    setDetail(null);
    try {
      setDetail(await getPackageDetail(entry.name));
    } catch (e) {
      setDetail(null);
      setError(String(e));
    } finally {
      setDetailLoading(false);
    }
  };

  // 发起变更预览（resolve_changes，不改系统）——针对选中的包
  //
  // 关键：打开弹窗（setPreview）与后台计算（resolveChanges）必须**解耦**。
  // 若放在同一个 async 函数里 await 之前，React 18 自动批处理会把 setState
  // 延迟到 await（apt 计算 2 秒）resolve 后才统一提交，导致"2 秒后才弹窗"。
  // 这里先同步 setPreview 立即开弹窗，再用 void 启动后台计算。
  const startPreview = (op: TxnOp) => {
    if (!selected) return;
    const pkgName = selected.name;
    // 操作标签：upgradable 状态点安装按钮实为"升级"
    const label =
      op === "remove"
        ? "卸载"
        : selected.status === "upgradable"
          ? "升级"
          : "安装";
    setPreview({ op, label, highRisk: false, txn: null });
    setRiskConfirmed(false);
    setPreviewLoading(true);
    setPreviewError(null);
    setResult(null);

    void (async () => {
      try {
        const txn = await resolveChanges(op, [pkgName]);
        setPreview({ op, label, highRisk: false, txn });
      } catch (e) {
        setPreviewError(String(e));
      } finally {
        setPreviewLoading(false);
      }
    })();
  };

  // M4：发起系统级操作预览（无选中包，空包名=全系统语义）
  const startSystemOp = (op: TxnOp) => {
    const label = txnOpLabel[op];
    const highRisk = op === "dist-upgrade";
    setPreview({ op, label, highRisk, txn: null });
    setRiskConfirmed(false);
    setPreviewLoading(true);
    setPreviewError(null);
    setResult(null);

    void (async () => {
      try {
        const txn = await resolveChanges(op, []);
        setPreview({ op, label, highRisk, txn });
      } catch (e) {
        setPreviewError(String(e));
      } finally {
        setPreviewLoading(false);
      }
    })();
  };

  // M4：刷新包索引（IF-05，逐源反馈）
  const doRefresh = async () => {
    setRefreshing(true);
    setRefreshError(null);
    setRefreshResult(null);
    try {
      const sources = await refreshLists();
      setRefreshResult(sources);
      // 源刷新后候选版本可能变化，重载列表
      void load(query, view, false);
    } catch (e) {
      setRefreshError(String(e));
    } finally {
      setRefreshing(false);
    }
  };

  // M4：清理缓存（clean，豁免预览，直接执行）
  const doClean = async () => {
    setCleaning(true);
    try {
      // clean 无变更预览，直接构造一个空事务走 apply（后端 run_clean）
      const txn: Transaction = {
        txn_id: "clean-direct",
        op: "clean",
        packages: [],
        changes: [],
        download_bytes: 0,
        net_disk_delta: 0,
        equivalent_cmd: "apt-get clean",
        state: "pending",
      };
      const done = await applyTransaction(txn);
      setResult(
        done.state === "done" ? "缓存已清理。" : `清理返回状态：${done.state}。`
      );
    } catch (e) {
      setResult(`清理失败：${String(e)}`);
    } finally {
      setCleaning(false);
    }
  };

  // 确认并执行事务（apply_transaction，M3 降权）
  const confirmApply = async () => {
    if (!preview?.txn) return;
    setApplying(true);
    setPreviewError(null);
    try {
      const done = await applyTransaction(preview.txn);
      setResult(
        done.state === "done"
          ? `${preview.label}操作已完成。`
          : `操作返回状态：${done.state}。`
      );
      setPreview(null);
      // 刷新列表状态（安装/卸载/升级后 status 变化）
      void load(query, view, false);
    } catch (e) {
      setPreviewError(String(e));
    } finally {
      setApplying(false);
    }
  };

  const virtualizer = useVirtualizer({
    count: packages.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 52,
    overscan: 8,
  });

  const rows = virtualizer.getVirtualItems();

  return (
    <div className="flex h-screen flex-col">
      {/* 顶部工具栏 */}
      <header className="flex items-center gap-3 border-b bg-card px-4 py-3">
        <h1 className="text-lg font-semibold">APT 图形化包管理器</h1>
        <div className="ml-auto flex items-center gap-2">
          <div className="relative">
            <Search className="absolute left-2.5 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={query}
              onChange={(e) => onQueryChange(e.target.value)}
              placeholder="搜索包名或描述…"
              className="w-64 pl-8"
            />
          </div>
          <Button
            variant={view === "all" ? "default" : "outline"}
            size="sm"
            onClick={() => onViewChange("all")}
          >
            全部
          </Button>
          <Button
            variant={view === "installed" ? "default" : "outline"}
            size="sm"
            onClick={() => onViewChange("installed")}
          >
            已安装
          </Button>
          <Button
            variant={view === "upgradable" ? "default" : "outline"}
            size="sm"
            onClick={() => onViewChange("upgradable")}
          >
            可升级
          </Button>
          <span className="mx-1 h-5 w-px bg-border" />
          <Button
            variant="outline"
            size="sm"
            onClick={() => void doRefresh()}
            disabled={refreshing}
            title="刷新软件源索引（apt update）"
          >
            <RefreshCw
              className={cn("mr-1 h-3.5 w-3.5", refreshing && "animate-spin")}
            />
            刷新源
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => void startSystemOp("upgrade")}
            title="升级所有可升级的包（保守）"
          >
            <Layers className="mr-1 h-3.5 w-3.5" />
            全系统升级
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => void startSystemOp("dist-upgrade")}
            title="全系统升级（含解决依赖，可能增删包，需二次确认）"
          >
            <Wrench className="mr-1 h-3.5 w-3.5" />
            深度升级
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => void startSystemOp("autoremove")}
            title="移除孤立依赖包（autoremove）"
          >
            <Trash2 className="mr-1 h-3.5 w-3.5" />
            清理孤立依赖
          </Button>
          <Button
            variant="outline"
            size="sm"
            onClick={() => void doClean()}
            disabled={cleaning}
            title="清理下载缓存（apt clean，直接执行）"
          >
            <Database className="mr-1 h-3.5 w-3.5" />
            清理缓存
          </Button>
        </div>
      </header>

      {/* M4：源刷新结果反馈 */}
      {refreshResult && refreshResult.length > 0 && (
        <div className="border-b bg-muted/40 px-4 py-2 text-sm">
          <div className="mb-1 flex items-center gap-2 text-xs font-medium text-muted-foreground">
            <RefreshCw className="h-3 w-3" /> 软件源刷新结果
          </div>
          <div className="flex flex-wrap gap-2">
            {refreshResult.map((s, i) => (
              <span
                key={i}
                className={cn(
                  "rounded px-2 py-0.5 text-xs",
                  s.ok ? "bg-green-100 text-green-800" : "bg-red-100 text-red-800"
                )}
                title={s.detail}
              >
                {s.name}
                {s.ok ? " ✓" : " ✗"}
              </span>
            ))}
          </div>
        </div>
      )}
      {refreshError && (
        <div className="border-b bg-red-50 px-4 py-2 text-sm text-red-700">
          刷新源失败：{refreshError}
        </div>
      )}

      {/* 主体：左列表 + 右详情 */}
      <div className="flex min-h-0 flex-1">
        {/* 左侧列表 */}
        <div className="flex w-1/2 min-w-0 flex-col border-r">
          <div className="flex items-center justify-between px-4 py-2 text-sm text-muted-foreground">
            <span>共 {total.toLocaleString()} 个包</span>
            <button
              onClick={() => void load(query, view)}
              className="inline-flex items-center gap-1 text-xs hover:text-foreground"
            >
              <RefreshCw className="h-3 w-3" /> 刷新
            </button>
          </div>
          <div ref={parentRef} className="flex-1 overflow-auto">
            {loading && (
              <div className="space-y-2 p-4">
                {Array.from({ length: 10 }).map((_, i) => (
                  <div key={i} className="h-11 animate-pulse rounded bg-muted" />
                ))}
              </div>
            )}
            {!loading && error && (
              <div className="p-6 text-sm text-red-600">加载失败：{error}</div>
            )}
            {!loading && !error && packages.length === 0 && (
              <div className="p-6 text-sm text-muted-foreground">无匹配的包</div>
            )}
            {!loading && packages.length > 0 && (
              <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
                {rows.map((row) => {
                  const pkg = packages[row.index];
                  return (
                    <div
                      key={row.key}
                      onClick={() => void select(pkg)}
                      className={cn(
                        "absolute left-0 top-0 flex w-full cursor-pointer items-center gap-3 border-b px-4",
                        selected?.name === pkg.name
                          ? "bg-accent"
                          : "hover:bg-muted/50"
                      )}
                      style={{
                        height: row.size,
                        transform: `translateY(${row.start}px)`,
                      }}
                    >
                      <div className="min-w-0 flex-1">
                        <div className="truncate font-medium">{pkg.name}</div>
                        <div className="truncate text-xs text-muted-foreground">
                          {pkg.version}
                        </div>
                      </div>
                      <Badge variant={statusVariant[pkg.status]}>
                        {statusLabel[pkg.status]}
                      </Badge>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>

        {/* 右侧详情 */}
        <div className="w-1/2 min-w-0 overflow-y-auto bg-card">
          {!selected && (
            <div className="flex h-full items-center justify-center text-muted-foreground">
              从左侧选择一个包查看详情
            </div>
          )}
          {selected && (
            <div className="p-6">
              <div className="mb-4 flex items-center gap-2">
                <h2 className="text-xl font-semibold">{selected.name}</h2>
                <Badge variant={statusVariant[selected.status]}>
                  {statusLabel[selected.status]}
                </Badge>
                <div className="ml-auto flex items-center gap-2">
                  {selected.status === "available" && (
                    <Button
                      size="sm"
                      onClick={() => void startPreview("install")}
                    >
                      安装
                    </Button>
                  )}
                  {selected.status === "upgradable" && (
                    <Button
                      size="sm"
                      onClick={() => void startPreview("install")}
                    >
                      升级
                    </Button>
                  )}
                  {selected.status === "installed" && (
                    <Button
                      size="sm"
                      variant="destructive"
                      onClick={() => void startPreview("remove")}
                    >
                      卸载
                    </Button>
                  )}
                </div>
              </div>

              {detailLoading && (
                <div className="space-y-3">
                  <div className="h-4 w-2/3 animate-pulse rounded bg-muted" />
                  <div className="h-4 w-1/2 animate-pulse rounded bg-muted" />
                  <div className="h-20 w-full animate-pulse rounded bg-muted" />
                </div>
              )}

              {detail && !detailLoading && (
                <dl className="space-y-4 text-sm">
                  <DetailRow label="可用版本" value={detail.entry.version} />
                  <DetailRow
                    label="已安装版本"
                    value={detail.entry.installed_version ?? "未安装"}
                  />
                  <DetailRow label="分类" value={detail.entry.section || "—"} />
                  <DetailRow label="维护者" value={detail.maintainer ?? "—"} />
                  {detail.homepage && (
                    <DetailRow label="主页" value={detail.homepage} isLink />
                  )}
                  <div>
                    <dt className="mb-1 font-medium text-muted-foreground">依赖</dt>
                    <dd className="flex flex-wrap gap-1">
                      {detail.depends.length === 0 ? (
                        <span className="text-muted-foreground">无</span>
                      ) : (
                        detail.depends.map((d) => (
                          <span
                            key={d}
                            className="rounded bg-muted px-2 py-0.5 text-xs"
                          >
                            {d}
                          </span>
                        ))
                      )}
                    </dd>
                  </div>
                  <div>
                    <dt className="mb-1 font-medium text-muted-foreground">反向依赖</dt>
                    <dd className="flex flex-wrap gap-1">
                      {detail.reverse_depends.length === 0 ? (
                        <span className="text-muted-foreground">无</span>
                      ) : (
                        detail.reverse_depends.slice(0, 20).map((d) => (
                          <span
                            key={d}
                            className="rounded bg-muted px-2 py-0.5 text-xs"
                          >
                            {d}
                          </span>
                        ))
                      )}
                    </dd>
                  </div>
                  <DetailRow label="描述" value={detail.description ?? "—"} multiline />
                </dl>
              )}

              {error && !detailLoading && (
                <div className="text-sm text-red-600">{error}</div>
              )}
            </div>
          )}
        </div>
      </div>

      {/* M3：变更预览弹窗 */}
      <Dialog open={preview !== null} onOpenChange={(o) => !o && setPreview(null)}>
        <DialogContent className="max-w-lg">
          <DialogHeader>
            <DialogTitle>变更预览</DialogTitle>
            <DialogDescription>
              {selected ? (
                <>
                  即将对 <span className="font-medium">{selected.name}</span> 执行
                </>
              ) : (
                <>即将执行</>
              )}
              <span
                className={
                  preview && txnOpDanger.has(preview.op)
                    ? "text-red-700"
                    : "text-green-700"
                }
              >
                {preview?.label ?? "操作"}
              </span>
              （此步只预演，不修改系统）
            </DialogDescription>
          </DialogHeader>

          {previewLoading && (
            <div className="flex items-center gap-2 py-6 text-sm text-muted-foreground">
              <Loader2 className="h-4 w-4 animate-spin" />
              <span>
                正在计算
                {preview?.label ?? "操作"}
                {selected ? `「${selected.name}」` : "全部可升级包"}
                的依赖关系…
              </span>
              <span className="text-xs opacity-70">（apt 计算依赖树，通常需数秒）</span>
            </div>
          )}

          {previewError && !previewLoading && (
            <div className="text-sm text-red-600">{previewError}</div>
          )}

          {preview?.txn &&
            !previewLoading &&
            !previewError &&
            preview.txn.changes.length === 0 && (
              <div className="rounded bg-muted/60 px-4 py-3 text-sm text-muted-foreground">
                没有需要执行的变更——这个包可能已是最新版本，或卸载会牵连系统关键组件。
                无需确认操作。
              </div>
            )}

          {preview?.txn && !previewLoading && preview.txn.changes.length > 0 && (
            <div className="space-y-4">
              {/* 变更清单 */}
              <div className="max-h-64 overflow-auto rounded border">
                <table className="w-full text-sm">
                  <thead className="sticky top-0 bg-muted/50 text-left text-xs text-muted-foreground">
                    <tr>
                      <th className="px-3 py-2 font-medium">包</th>
                      <th className="px-3 py-2 font-medium">动作</th>
                      <th className="px-3 py-2 font-medium">版本</th>
                    </tr>
                  </thead>
                  <tbody>
                    {preview.txn.changes.map((c, i) => (
                      <tr key={i} className="border-t">
                        <td className="px-3 py-2 font-mono text-xs">{c.pkg}</td>
                        <td className="px-3 py-2">
                          <span
                            className={cn("text-xs font-medium", changeActionTone[c.action])}
                          >
                            {changeActionLabel[c.action] ?? c.action}
                          </span>
                        </td>
                        <td className="px-3 py-2 text-xs text-muted-foreground">
                          {c.from_ver ? `${c.from_ver} → ${c.to_ver ?? "?"}` : (c.to_ver ?? "—")}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>

              {/* 体积信息 */}
              <div className="flex gap-4 text-xs text-muted-foreground">
                <span>
                  下载：
                  {preview.txn.download_bytes > 0
                    ? formatBytes(preview.txn.download_bytes)
                    : "—"}
                </span>
                <span>
                  磁盘：{formatDelta(preview.txn.net_disk_delta)}
                </span>
                <span>
                  共 {preview.txn.changes.length} 项变更
                </span>
              </div>

              {preview.txn.equivalent_cmd && (
                <div className="rounded bg-muted/60 px-3 py-2 font-mono text-xs">
                  {preview.txn.equivalent_cmd}
                </div>
              )}
            </div>
          )}

          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setPreview(null)}
              disabled={applying}
            >
              取消
            </Button>
            <Button
              variant={
                preview && txnOpDanger.has(preview.op) ? "destructive" : "default"
              }
              onClick={() => {
                // 高风险操作（dist-upgrade）：第一次点击进入二次确认，再点才执行
                if (preview?.highRisk && !riskConfirmed) {
                  setRiskConfirmed(true);
                  return;
                }
                void confirmApply();
              }}
              disabled={
                !preview?.txn ||
                applying ||
                previewLoading ||
                preview.txn.changes.length === 0
              }
            >
              {applying ? (
                <>
                  <Loader2 className="mr-1 h-4 w-4 animate-spin" /> 执行中…
                </>
              ) : preview?.highRisk && !riskConfirmed ? (
                `再次点击确认${preview?.label ?? "操作"}`
              ) : (
                `确认${preview?.label ?? "操作"}`
              )}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 操作结果反馈 */}
      {result && (
        <div className="fixed bottom-4 left-1/2 -translate-x-1/2 rounded bg-card px-4 py-2 text-sm shadow-lg">
          {result}
        </div>
      )}
    </div>
  );
}

/** 字节数格式化（KB/MB/GB） */
function formatBytes(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(1)} MB`;
  if (bytes >= 1e3) return `${(bytes / 1e3).toFixed(1)} kB`;
  return `${bytes} B`;
}

/** 磁盘净变化带符号格式化 */
function formatDelta(bytes: number): string {
  if (bytes === 0) return "无变化";
  const abs = formatBytes(Math.abs(bytes));
  return bytes > 0 ? `+${abs}` : `−${abs}`;
}

/** 详情行 */
function DetailRow({
  label,
  value,
  isLink,
  multiline,
}: {
  label: string;
  value: string;
  isLink?: boolean;
  multiline?: boolean;
}) {
  return (
    <div>
      <dt className="mb-1 font-medium text-muted-foreground">{label}</dt>
      <dd className={multiline ? "whitespace-pre-wrap" : undefined}>
        {isLink ? (
          <a
            href={value}
            target="_blank"
            rel="noreferrer"
            className="text-blue-600 hover:underline"
          >
            {value}
          </a>
        ) : (
          value
        )}
      </dd>
    </div>
  );
}
