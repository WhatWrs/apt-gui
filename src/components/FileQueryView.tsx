// FR-14 文件归属查询：包 → 登记路径 / 路径 → 所属包
//
// 全程只读、零提权。前端只做输入预检（与后端校验保持一致），
// 真正的命令执行与输出解析都在 Rust 侧完成。

import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import {
  useVirtualizer,
  type ReactVirtualizer,
} from "@tanstack/react-virtual";
import { toast } from "sonner";
import {
  AlertTriangle,
  Copy,
  FileSearch,
  FolderSearch,
  Loader2,
  Search,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import { Segmented } from "@/components/segmented";
import { copyToClipboard } from "@/lib/clipboard";
import { findFileOwners, listPackageFiles } from "@/lib/api";
import type { FileOwners, PackageFiles } from "@/types";

/** 包规格：name 或 name:arch（与 backend::is_valid_pkg_spec 对齐） */
const PKG_SPEC_RE = /^[A-Za-z0-9][A-Za-z0-9+.-]*(?::[A-Za-z0-9-]+)?$/;

/** 路径预检（与 backend::validate_file_query_path 对齐） */
function validatePathInput(raw: string): string | null {
  const path = raw.trim();
  if (!path) return "请输入要查询的绝对路径";
  if (path.length > 4096) return "路径过长（最多 4096 字节）";
  if (!path.startsWith("/")) return "请输入以 / 开头的绝对路径";
  if (/[\u0000-\u001f\u007f]/.test(path)) return "路径不能包含控制字符";
  if (/[*?[\]\\]/.test(path)) {
    return "路径不支持通配符或转义字符（* ? [ ] \\）";
  }
  return null;
}

/** 拆分完整包规格，供归属结果展示架构徽章 */
function splitPkgSpec(spec: string): { name: string; arch: string | null } {
  const i = spec.indexOf(":");
  if (i < 0) return { name: spec, arch: null };
  return { name: spec.slice(0, i), arch: spec.slice(i + 1) };
}

type Mode = "package" | "owner";

interface PackageQueryState {
  loading: boolean;
  data: PackageFiles | null;
  error: string | null;
}

interface OwnerQueryState {
  loading: boolean;
  data: FileOwners | null;
  error: string | null;
}

const IDLE_PACKAGE: PackageQueryState = { loading: false, data: null, error: null };
const IDLE_OWNER: OwnerQueryState = { loading: false, data: null, error: null };

export interface FileQueryRequest {
  packageName: string;
  nonce: number;
}

export function FileQueryView({
  initialRequest,
}: {
  initialRequest: FileQueryRequest | null;
}) {
  const [mode, setMode] = useState<Mode>("package");
  const [packageInput, setPackageInput] = useState("");
  const [pathInput, setPathInput] = useState("");
  const [filter, setFilter] = useState("");

  const [packageState, setPackageState] = useState<PackageQueryState>(IDLE_PACKAGE);
  const [ownerState, setOwnerState] = useState<OwnerQueryState>(IDLE_OWNER);

  // 每种模式独立序号：同一模式下快速连续提交时，旧请求的迟到响应必须丢弃。
  // 分模式而非全局，避免「包查询未完成就切到路径模式」时把包查询误判为过期。
  const packageSeq = useRef(0);
  const ownerSeq = useRef(0);
  const handledNonce = useRef<number | null>(null);

  const scrollRef = useRef<HTMLDivElement>(null);

  const runPackageQuery = useCallback(async (raw: string) => {
    const spec = raw.trim();
    if (!PKG_SPEC_RE.test(spec)) {
      packageSeq.current += 1;
      setPackageState({
        loading: false,
        data: null,
        error: "包名格式不正确。只允许字母、数字、+ . -，可带 :架构 后缀。",
      });
      return;
    }
    const mine = ++packageSeq.current;
    setFilter("");
    setPackageState({ loading: true, data: null, error: null });
    try {
      const data = await listPackageFiles(spec);
      if (mine !== packageSeq.current) return;
      setPackageState({ loading: false, data, error: null });
    } catch (e) {
      if (mine !== packageSeq.current) return;
      setPackageState({ loading: false, data: null, error: String(e) });
    }
  }, []);

  const runOwnerQuery = useCallback(async (raw: string) => {
    const path = raw.trim();
    const problem = validatePathInput(path);
    if (problem) {
      ownerSeq.current += 1;
      setOwnerState({ loading: false, data: null, error: problem });
      return;
    }
    const mine = ++ownerSeq.current;
    setFilter("");
    setOwnerState({ loading: true, data: null, error: null });
    try {
      const data = await findFileOwners(path);
      if (mine !== ownerSeq.current) return;
      setOwnerState({ loading: false, data, error: null });
    } catch (e) {
      if (mine !== ownerSeq.current) return;
      setOwnerState({ loading: false, data: null, error: String(e) });
    }
  }, []);

  // 详情页「文件清单」入口：nonce 变化才执行；用 ref 防 StrictMode 双执行。
  useEffect(() => {
    if (!initialRequest) return;
    if (handledNonce.current === initialRequest.nonce) return;
    handledNonce.current = initialRequest.nonce;
    setMode("package");
    setPackageInput(initialRequest.packageName);
    setFilter("");
    void runPackageQuery(initialRequest.packageName);
  }, [initialRequest, runPackageQuery]);

  const switchMode = useCallback((next: Mode) => {
    setMode(next);
    setFilter("");
  }, []);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (mode === "package") {
      void runPackageQuery(packageInput);
    } else {
      void runOwnerQuery(pathInput);
    }
  };

  const openPackage = useCallback(
    (spec: string) => {
      setMode("package");
      setPackageInput(spec);
      setFilter("");
      void runPackageQuery(spec);
    },
    [runPackageQuery]
  );

  const copyPath = useCallback(async (path: string) => {
    const ok = await copyToClipboard(path);
    if (ok) toast.success("已复制路径");
    else toast.error("复制失败，请手动选择路径复制");
  }, []);

  const filteredPaths = useMemo(() => {
    const files = packageState.data?.files ?? [];
    const keyword = filter.trim().toLowerCase();
    if (!keyword) return files;
    return files.filter((p) => p.toLowerCase().includes(keyword));
  }, [packageState.data, filter]);

  const filteredPackages = useMemo(() => {
    const packages = ownerState.data?.packages ?? [];
    const keyword = filter.trim().toLowerCase();
    if (!keyword) return packages;
    return packages.filter((p) => p.toLowerCase().includes(keyword));
  }, [ownerState.data, filter]);

  const isLoading = mode === "package" ? packageState.loading : ownerState.loading;
  const activeError = mode === "package" ? packageState.error : ownerState.error;
  const activeData = mode === "package" ? packageState.data : ownerState.data;

  const rowCount = mode === "package" ? filteredPaths.length : filteredPackages.length;
  const resultKey =
    mode === "package"
      ? (packageState.data?.package ?? "")
      : (ownerState.data?.path ?? "");

  const virtualizer = useVirtualizer({
    count: rowCount,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => (mode === "package" ? 32 : 44),
    overscan: 12,
  });

  // 模式、过滤词或结果变化时回到顶部并重新测量（两种模式行高不同）。
  useEffect(() => {
    const el = scrollRef.current;
    if (el) el.scrollTop = 0;
    virtualizer.measure();
  }, [mode, filter, resultKey, virtualizer]);

  const inputValue = mode === "package" ? packageInput : pathInput;
  const setInputValue = mode === "package" ? setPackageInput : setPathInput;

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      {/* 顶栏：模式（单选）+ 表单合并为一行；说明文字只在空态出现，不占常驻高度 */}
      <div className="flex shrink-0 flex-col gap-2 border-b bg-card px-4 py-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <Segmented<Mode>
            ariaLabel="查询模式"
            value={mode}
            onChange={switchMode}
            options={[
              {
                value: "package",
                label: "按包查看",
                icon: <FileSearch className="h-3.5 w-3.5" />,
              },
              {
                value: "owner",
                label: "按路径反查",
                icon: <FolderSearch className="h-3.5 w-3.5" />,
              },
            ]}
          />

          <form onSubmit={submit} className="flex min-w-[16rem] flex-1 gap-2">
            <div className="relative min-w-0 flex-1">
              {mode === "package" ? (
                <FileSearch className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
              ) : (
                <FolderSearch className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
              )}
              <Input
                value={inputValue}
                onChange={(e) => setInputValue(e.target.value)}
                placeholder={
                  mode === "package" ? "bash 或 libgl1:amd64" : "/usr/bin/bash"
                }
                aria-label={mode === "package" ? "包名" : "绝对路径"}
                spellCheck={false}
                autoComplete="off"
                className="h-9 pl-9 font-mono text-xs"
              />
            </div>
            <Button type="submit" size="sm" className="h-9" disabled={isLoading}>
              {isLoading ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <Search className="h-4 w-4" />
              )}
              {isLoading ? "查询中" : "查询"}
            </Button>
          </form>
        </div>

        {!isLoading && !activeError && !activeData && (
          <p className="text-xs leading-relaxed text-muted-foreground">
            {mode === "package"
              ? "查询已安装包在 dpkg 中登记的路径（含目录）。登记路径不保证当前仍然存在。查询只读，不会触发提权。"
              : "查询哪些已安装包登记了该绝对路径。不支持通配符，符号链接不会被解析。查询只读，不会触发提权。"}
          </p>
        )}

        {!isLoading && !activeError && activeData && (
          <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
            {mode === "package" && packageState.data && (
              <span>
                包{" "}
                <span className="font-mono text-foreground">
                  {packageState.data.package}
                </span>{" "}
                登记了{" "}
                <span className="tabular-nums text-foreground">
                  {packageState.data.files.length}
                  {packageState.data.truncated ? "+" : ""}
                </span>{" "}
                条路径
                {filter.trim() && `，匹配 ${filteredPaths.length} 条`}
              </span>
            )}
            {mode === "owner" && ownerState.data && (
              <span>
                路径{" "}
                <span className="font-mono text-foreground">
                  {ownerState.data.path}
                </span>{" "}
                由{" "}
                <span className="tabular-nums text-foreground">
                  {ownerState.data.packages.length}
                </span>{" "}
                个包登记
                {filter.trim() && `，匹配 ${filteredPackages.length} 个`}
              </span>
            )}
            <div className="relative ml-auto w-full sm:w-56">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
              <Input
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
                placeholder={mode === "package" ? "过滤路径" : "过滤包名"}
                aria-label={mode === "package" ? "过滤路径" : "过滤包名"}
                spellCheck={false}
                className="h-8 pl-8 text-xs"
              />
            </div>
          </div>
        )}
      </div>

      <div ref={scrollRef} className="min-h-0 flex-1 overflow-auto">
        {isLoading && (
          <div
            role="status"
            className="flex items-center justify-center gap-2 py-16 text-sm text-muted-foreground"
          >
            <Loader2 className="h-4 w-4 animate-spin" />
            正在查询 dpkg 登记信息…
          </div>
        )}

        {!isLoading && activeError && (
          <div
            role="alert"
            className="mx-4 my-3 flex items-start gap-2 rounded-lg bg-danger-subtle p-3 text-sm text-danger-subtle-foreground"
          >
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
            <span className="whitespace-pre-wrap">{activeError}</span>
          </div>
        )}

        {!isLoading && !activeError && !activeData && (
          <div className="flex flex-col items-center justify-center gap-2 px-6 py-16 text-center">
            <span className="flex h-10 w-10 items-center justify-center rounded-full bg-muted text-muted-foreground">
              <FileSearch className="h-5 w-5" aria-hidden="true" />
            </span>
            <p className="text-sm font-medium">还没有查询结果</p>
            <p className="max-w-sm text-xs leading-relaxed text-muted-foreground">
              输入包名或绝对路径后开始查询。结果来自 dpkg 的登记信息，只读且不会触发提权。
            </p>
          </div>
        )}

        {!isLoading &&
          !activeError &&
          mode === "package" &&
          packageState.data && (
            <PackageResults
              data={packageState.data}
              paths={filteredPaths}
              virtualizer={virtualizer}
              onCopy={copyPath}
            />
          )}

        {!isLoading && !activeError && mode === "owner" && ownerState.data && (
          <OwnerResults
            data={ownerState.data}
            packages={filteredPackages}
            filterActive={filter.trim().length > 0}
            virtualizer={virtualizer}
            onOpenPackage={openPackage}
          />
        )}
      </div>
    </div>
  );
}

function PackageResults({
  data,
  paths,
  virtualizer,
  onCopy,
}: {
  data: PackageFiles;
  paths: string[];
  virtualizer: ReactVirtualizer<HTMLDivElement, Element>;
  onCopy: (path: string) => void;
}) {
  return (
    <>
      {data.truncated && <TruncatedNotice />}
      {renderPathList(paths, virtualizer, onCopy, data.files.length === 0)}
    </>
  );
}

function renderPathList(
  paths: string[],
  virtualizer: ReactVirtualizer<HTMLDivElement, Element>,
  onCopy: (path: string) => void,
  noFilesAtAll: boolean
) {
  if (paths.length === 0) {
    return (
      <div className="flex flex-col items-center gap-1 px-6 py-16 text-center">
        <p className="text-sm font-medium">
          {noFilesAtAll ? "该包没有登记任何路径" : "没有匹配的路径"}
        </p>
        <p className="max-w-sm text-xs text-muted-foreground">
          {noFilesAtAll
            ? "可能是仅剩配置文件的已卸载包。"
            : "清空过滤词或换个关键词再试。"}
        </p>
      </div>
    );
  }
  return (
    <div
      className="relative w-full"
      style={{ height: `${virtualizer.getTotalSize()}px` }}
    >
      {virtualizer.getVirtualItems().map((item) => {
        const path = paths[item.index];
        return (
          <div
            key={item.key}
            className="flex items-center gap-3 border-b px-4 transition-colors hover:bg-muted/40"
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              width: "100%",
              height: `${item.size}px`,
              transform: `translateY(${item.start}px)`,
            }}
          >
            <span
              className="min-w-0 flex-1 truncate font-mono text-xs"
              title={path}
            >
              {path}
            </span>
            <Button
              type="button"
              variant="ghost"
              size="icon-xs"
              className="shrink-0"
              title="复制路径"
              aria-label={`复制路径 ${path}`}
              onClick={() => onCopy(path)}
            >
              <Copy className="h-3.5 w-3.5" />
            </Button>
          </div>
        );
      })}
    </div>
  );
}

function OwnerResults({
  data,
  packages,
  filterActive,
  virtualizer,
  onOpenPackage,
}: {
  data: FileOwners;
  packages: string[];
  filterActive: boolean;
  virtualizer: ReactVirtualizer<HTMLDivElement, Element>;
  onOpenPackage: (spec: string) => void;
}) {
  const diversions = data.extensions.diversions;
  return (
    <>
      {diversions.length > 0 && (
        <div className="mx-4 my-3 rounded-lg bg-warning-subtle p-3 text-xs text-warning-subtle-foreground">
          <div className="flex items-center gap-1.5 font-medium">
            <AlertTriangle className="h-4 w-4 shrink-0" aria-hidden="true" />
            检测到文件重定向（diversion）
          </div>
          <p className="mt-1">
            该路径被 dpkg diversion 改写，实际文件可能位于其他位置：
          </p>
          <div className="mt-1 space-y-0.5 font-mono break-all">
            {diversions.map((line) => (
              <div key={line}>{line}</div>
            ))}
          </div>
        </div>
      )}

      {packages.length === 0 ? (
        <div className="p-6 text-sm text-muted-foreground">
          {filterActive
            ? "没有匹配该过滤词的包。"
            : "没有已安装包登记该路径。提示：dpkg 只统计已安装包登记的路径，符号链接不会被解析，运行时创建的文件不归属。"}
        </div>
      ) : (
        <div
          className="relative w-full"
          style={{ height: `${virtualizer.getTotalSize()}px` }}
        >
          {virtualizer.getVirtualItems().map((item) => {
            const spec = packages[item.index];
            const { name, arch } = splitPkgSpec(spec);
            return (
              <div
                key={item.key}
                className="flex items-center gap-2 border-b px-4 transition-colors hover:bg-muted/40"
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  height: `${item.size}px`,
                  transform: `translateY(${item.start}px)`,
                }}
              >
                <span
                  className="min-w-0 flex-1 truncate font-mono text-xs"
                  title={spec}
                >
                  {name}
                </span>
                {arch && (
                  <Badge
                    variant="outline"
                    className="shrink-0 font-mono"
                  >
                    {arch}
                  </Badge>
                )}
                <Button
                  type="button"
                  variant="outline"
                  size="xs"
                  className="shrink-0"
                  onClick={() => onOpenPackage(spec)}
                >
                  查看文件
                </Button>
              </div>
            );
          })}
        </div>
      )}
    </>
  );
}

function TruncatedNotice() {
  return (
    <div className="mx-4 my-3 flex items-start gap-2 rounded-lg bg-warning-subtle p-3 text-xs text-warning-subtle-foreground">
      <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
      <span>路径过多，仅显示前 100,000 条。</span>
    </div>
  );
}
