import { useCallback, useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { Search, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import { cn } from "@/lib/utils";
import { getPackageDetail, searchPackages } from "@/lib/api";
import type { PackageDetail as PackageDetailT, PackageEntry, ViewFilter } from "@/types";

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
        </div>
      </header>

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
    </div>
  );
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
