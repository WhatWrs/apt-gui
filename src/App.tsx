import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { toast } from "sonner";
import {
  Search,
  RefreshCw,
  Wrench,
  Trash2,
  Database,
  Layers,
  History,
  Package as PackageIcon,
  ChevronDown,
  Settings as SettingsIcon,
  ArrowUpCircle,
  CheckCircle2,
  Circle,
  FileSearch,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { cn } from "@/lib/utils";
import { copyToClipboard } from "@/lib/clipboard";
import { PreviewDialog, type PreviewState } from "@/components/PreviewDialog";
import { LiveRunDialog, type LiveRunState } from "@/components/LiveRunDialog";
import { LockWaitDialog, type LockWaitState } from "@/components/LockWaitDialog";
import { SettingsDialog } from "@/components/settings-dialog";
import {
  FileQueryView,
  type FileQueryRequest,
} from "@/components/FileQueryView";
import {
  applyTransaction,
  cancelRun,
  detectBroken,
  getHistory,
  getPackageDetail,
  getSettings,
  parseWriteError,
  refreshLists,
  resolveChanges,
  searchPackages,
  setSettings,
} from "@/lib/api";
import {
  historyOpLabel,
  historySourceLabel,
  txnOpLabel,
} from "@/types";
import type {
  AppSettings,
  HistoryEntry,
  PackageDetail as PackageDetailT,
  PackageEntry,
  PackageStatus,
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

/** 状态图标（US-UIR-07 / C4：不只靠色相区分状态） */
const statusIcon = {
  available: Circle,
  installed: CheckCircle2,
  upgradable: ArrowUpCircle,
} as const;

function StatusBadge({ status }: { status: PackageStatus }) {
  const Icon = statusIcon[status];
  return (
    <Badge variant={statusVariant[status]}>
      <Icon aria-hidden="true" />
      {statusLabel[status]}
    </Badge>
  );
}

/**
 * 生成一次执行的唯一 id（US-UIR-05b）。
 *
 * 后端只接受 `[A-Za-z0-9-]`、≤64 字符。取消请求必须带同一个 id，
 * 用于把「取消」绑定到本次执行，避免晚到的取消误伤下一次执行。
 */
function newRunId(): string {
  const uuid = globalThis.crypto?.randomUUID?.();
  if (uuid) return uuid;
  return `run-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

/** broken 包修复命令（D5：本期只提供可复制命令，不做一键修复） */
const REPAIR_CMD = "sudo dpkg --configure -a";

export default function App() {
  const [packages, setPackages] = useState<PackageEntry[]>([]);
  const [total, setTotal] = useState(0);
  // UI-R5 / US-UIR-06：底部状态栏的「已安装数」，独立于当前视图筛选
  const [installedCount, setInstalledCount] = useState<number | null>(null);
  const [query, setQuery] = useState("");
  // UI-R3 / US-UIR-02：默认视图由「全部」改「可升级」；首次启动用默认，随后按持久化偏好覆盖
  const [view, setView] = useState<ViewFilter>("upgradable");
  const [settings, setSettingsState] = useState<AppSettings>({
    default_view: "upgradable",
  });
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<PackageEntry | null>(null);
  const [detail, setDetail] = useState<PackageDetailT | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);

  // M3：事务预览与执行
  const [preview, setPreview] = useState<PreviewState | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [applying, setApplying] = useState(false);
  /** 高风险操作（dist-upgrade）二次确认是否已点过 */
  const [riskConfirmed, setRiskConfirmed] = useState(false);

  // M4：源刷新状态 + 清理缓存（豁免预览，直接执行）
  const [refreshing, setRefreshing] = useState(false);
  const [refreshResult, setRefreshResult] = useState<SourceRefresh[] | null>(null);
  const [refreshError, setRefreshError] = useState<string | null>(null);
  const [cleaning, setCleaning] = useState(false);

  // M5：实时输出面板（FR-07，执行期间逐行流式显示 apt 输出，非单一转圈）
  const [liveRun, setLiveRun] = useState<LiveRunState | null>(null);
  // UI-R5 修复：面板「可见性」与「运行状态」分离。
  // 关闭面板只隐藏，不丢弃输出；后台完成后可从状态栏或 toast 重新打开。
  const [liveRunOpen, setLiveRunOpen] = useState(false);
  // M5：NFR-06 启动检测 broken 包，检出时顶部提示修复入口
  const [brokenNotice, setBrokenNotice] = useState<string | null>(null);

  // 顶部标签页（包管理 | 历史 | 文件）
  const [activeTab, setActiveTab] = useState<"packages" | "history" | "files">(
    "packages"
  );

  // FR-14：详情页「文件清单」跳到文件页时携带的查询请求（nonce 触发一次性执行）
  const [fileRequest, setFileRequest] = useState<FileQueryRequest | null>(null);

  // M6：历史页状态
  const [historyEntries, setHistoryEntries] = useState<HistoryEntry[] | null>(null);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [historyError, setHistoryError] = useState<string | null>(null);

  // M6：Busy/LockHeld 等待-取消对话框（FLOW-02）
  const [lockWait, setLockWait] = useState<LockWaitState | null>(null);

  // UI-R5 / US-UIR-05b：已发出「中断」请求、等待 apt/dpkg 退出
  const [cancelling, setCancelling] = useState(false);

  // M6：切换历史标签页时懒加载
  const loadHistory = useCallback(async () => {
    setHistoryLoading(true);
    setHistoryError(null);
    try {
      setHistoryEntries(await getHistory(50));
    } catch (e) {
      setHistoryError(String(e));
    } finally {
      setHistoryLoading(false);
    }
  }, []);

  // M6：进入历史页时加载（首次进入或手动刷新按钮触发）
  useEffect(() => {
    if (activeTab === "history") {
      void loadHistory();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeTab]);

  // FR-14：详情页快捷入口——切到文件页并立即查询该包。
  // nonce 自增，保证连续点同一个包也能重新触发查询。
  const openFiles = useCallback((name: string) => {
    setFileRequest((prev) => ({
      packageName: name,
      nonce: (prev?.nonce ?? 0) + 1,
    }));
    setActiveTab("files");
  }, []);

  // M6：写操作收到 Busy/LockHeld 时统一处理——弹等待-取消对话框
  //
  // 返回 true 表示已按锁错误处理（调用方不应再走普通失败提示）；false 表示非锁错误。
  const handleWriteError = useCallback(
    (e: unknown, retry: () => void): boolean => {
      const werr = parseWriteError(e);
      if (werr.kind === "lockheld") {
        setLockWait({
          kind: "lockheld",
          holder: werr.holder,
          message:
            "系统包管理锁正被外部进程占用，为避免与系统任务冲突，本次操作被暂停。",
          retry,
        });
        return true;
      }
      if (werr.kind === "busy") {
        setLockWait({
          kind: "busy",
          message: "本工具正在执行另一项操作。为安全起见，本次操作已暂停。",
          retry,
        });
        return true;
      }
      return false;
    },
    []
  );

  // M5：挂载时注册一次 txn://output 监听，把后端 emit 的每行实时追加到面板。
  // 同一时刻只允许一个写操作，故单个 liveRun 状态即可安全承接所有事件流。
  useEffect(() => {
    let unlisten: UnlistenFn | undefined;
    let cancelled = false;
    (async () => {
      const u = await listen<string>("txn://output", (e) => {
        setLiveRun((prev) =>
          prev && prev.running
            ? { ...prev, lines: [...prev.lines, e.payload] }
            : prev
        );
      });
      if (cancelled) u();
      else unlisten = u;
    })();
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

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

  // UI-R5 / US-UIR-06：单独取「已安装数」——limit=1 只借 total，不拉全量列表
  const refreshInstalledCount = useCallback(async () => {
    try {
      const page = await searchPackages("", "installed", 0, 1);
      setInstalledCount(page.total);
    } catch {
      // 取不到时状态栏显示「—」，不阻塞主流程
      setInstalledCount(null);
    }
  }, []);

  // UI-R5 / US-UIR-05b：中断后的一致性检查与修复提示。
  //
  // 中断不代表系统状态干净：dpkg 可能停在「已解包未配置」。
  // 因此必须立刻 detect_broken（NFR-06），并在有损坏时给出可复制的修复命令。
  // D5：本期只提供复制命令，不做一键修复 UI。
  const copyRepairCommand = async () => {
    const ok = await copyToClipboard(REPAIR_CMD);
    if (ok) {
      toast.success("修复命令已复制，请在终端执行。");
    } else {
      toast.error(`复制失败，请手动执行：${REPAIR_CMD}`);
    }
  };

  const afterCancelled = async (label: string) => {
    try {
      const report = await detectBroken();
      if (report.has_broken) {
        setBrokenNotice(report.detail);
        toast.error(`${label}已中断，但检测到系统存在未完成的配置状态。`, {
          description: "请执行修复命令后再继续安装/卸载操作。",
          duration: 15000,
          action: {
            label: "复制修复命令",
            onClick: () => void copyRepairCommand(),
          },
        });
      } else {
        toast.info(
          `已中断${label}；当前未检测到受损包。若之后出现异常，可执行 ${REPAIR_CMD}。`
        );
      }
    } catch (e) {
      // 检测本身失败不影响主流程，但必须如实告知用户没查到
      toast.warning(
        `${label}已中断，但损坏检测失败：${String(e)}。建议手动执行 ${REPAIR_CMD}。`
      );
    } finally {
      void load(query, view, false);
      void refreshInstalledCount();
    }
  };

  // UI-R5 / US-UIR-05b：向当前执行发送中断请求。
  //
  // 返回 true = 请求已投递（或任务已结束，无需重试）；false = 尚未进入可中断阶段，
  // 调用方应恢复按钮让用户稍后再试——绝不静默丢弃用户的取消意图。
  const handleCancelRun = async (): Promise<boolean> => {
    const runId = liveRun?.runId;
    if (!runId) return false;
    setCancelling(true);
    try {
      const delivered = await cancelRun(runId);
      if (delivered) {
        toast.info("已发送中断请求，等待 apt/dpkg 退出…");
      } else {
        toast.info("任务已结束，无需中断。");
      }
      return true;
    } catch (e) {
      // 典型情形：后端仍在预演/取锁，helper 尚未拉起，暂无控制通道
      toast.info(`执行尚未进入可中断阶段，请稍后再试一次。（${String(e)}）`);
      return false;
    } finally {
      setCancelling(false);
    }
  };

  // 首次加载：先读持久化偏好（US-UIR-02），用它决定首屏默认视图；再加载包列表
  useEffect(() => {
    void (async () => {
      let initialView: ViewFilter = "upgradable";
      try {
        const loaded = await getSettings();
        setSettingsState(loaded);
        initialView = loaded.default_view;
        setView(loaded.default_view);
      } catch {
        /* 读偏好失败沿用默认「可升级」，不阻塞启动 */
      }
      await load(query, initialView);
    })();
    // UI-R5：底部状态栏的已安装数，与首屏列表并行获取
    void refreshInstalledCount();
    // M5：NFR-06 启动检测 broken 包，检出时提示修复入口
    void detectBroken()
      .then((report) => {
        if (report.has_broken) {
          setBrokenNotice(report.detail);
        }
      })
      .catch(() => {
        /* 检测失败不阻塞启动 */
      });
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

  // M4：刷新包索引（IF-05，逐源反馈；M5 起经提权 + 实时输出）
  const doRefresh = async () => {
    setRefreshing(true);
    setRefreshError(null);
    setRefreshResult(null);
    // M5：打开实时输出面板，采集 apt update 逐行输出
    const runId = newRunId();
    setLiveRun({
      title: "刷新软件源",
      lines: [],
      running: true,
      status: "running",
      runId,
      // update 不改变已安装包状态，中断风险低：直接取消，不问
      cancelNeedsConfirm: false,
    });
    setLiveRunOpen(true);
    try {
      const sources = await refreshLists(runId);
      setRefreshResult(sources);
      setLiveRun((p) =>
        p ? { ...p, running: false, status: "done" } : p
      );
      // 源刷新后候选版本可能变化，重载列表
      void load(query, view, false);
      void refreshInstalledCount();
    } catch (e) {
      // US-UIR-05b：用户中断不是失败——走中断后的状态检查流程
      const werr = parseWriteError(e);
      if (werr.kind === "cancelled") {
        setLiveRun((p) =>
          p
            ? {
                ...p,
                running: false,
                status: "cancelled",
                lines: [...p.lines, "", `[已中断] ${werr.message ?? "已按请求中断。"}`],
              }
            : p
        );
        void afterCancelled("刷新软件源");
        return;
      }
      // M6：Busy/LockHeld → 弹等待-取消对话框（轮询重试 doRefresh）
      if (handleWriteError(e, () => void doRefresh())) return;
      setRefreshError(String(e));
      setLiveRun((p) =>
        p
          ? {
              ...p,
              running: false,
              status: "failed",
              lines: [...p.lines, "", `[失败] ${String(e)}`],
            }
          : p
      );
    } finally {
      setRefreshing(false);
    }
  };

  // M4：清理缓存（clean，豁免预览，直接执行）
  const doClean = async () => {
    setCleaning(true);
    let runId = newRunId();
    setLiveRun({
      title: "清理缓存",
      lines: [],
      running: true,
      status: "running",
      runId,
      // clean 只删缓存文件，不触及包状态：直接取消，不问
      cancelNeedsConfirm: false,
    });
    setLiveRunOpen(true);
    const cleanTxn = (): Transaction => ({
      txn_id: "clean-direct",
      op: "clean",
      packages: [],
      changes: [],
      download_bytes: 0,
      net_disk_delta: 0,
      equivalent_cmd: "apt-get clean",
      has_essential_removal: false,
      state: "pending",
    });
    const run = async () => {
      // 重试（Busy/LockHeld 后）换新 run_id：上一次并未真正执行，旧 id 已失效
      runId = newRunId();
      setLiveRun((p) => (p ? { ...p, runId } : p));
      try {
        // clean 无变更预览，直接构造一个空事务走 apply（后端 run_clean）
        const done = await applyTransaction(cleanTxn(), runId);
        // UI-R4 / US-UIR-03：单句结果走 sonner，结构化输出仍留在实时面板
        const viewOutput = {
          action: { label: "查看输出", onClick: () => setLiveRunOpen(true) },
        };
        if (done.state === "done") {
          toast.success("缓存已清理。", viewOutput);
          void refreshInstalledCount();
        } else {
          toast.error(`清理返回状态：${done.state}。`, viewOutput);
        }
        setLiveRun((p) =>
          p
            ? {
                ...p,
                running: false,
                status: done.state === "done" ? "done" : "failed",
                lines: [...p.lines, done.state === "done" ? "[完成] 缓存已清理。" : `[失败] 状态 ${done.state}`],
              }
            : p
        );
      } catch (e) {
        // US-UIR-05b：用户中断 → 中断态 + 一致性检查
        const werr = parseWriteError(e);
        if (werr.kind === "cancelled") {
          setLiveRun((p) =>
            p
              ? {
                  ...p,
                  running: false,
                  status: "cancelled",
                  lines: [...p.lines, "", `[已中断] ${werr.message ?? "已按请求中断。"}`],
                }
              : p
          );
          void afterCancelled("清理缓存");
          return;
        }
        // M6：Busy/LockHeld → 弹等待-取消对话框（轮询重试 clean）
        if (handleWriteError(e, () => void run())) return;
        toast.error(`清理失败：${String(e)}`, {
          action: { label: "查看输出", onClick: () => setLiveRunOpen(true) },
        });
        setLiveRun((p) =>
          p
            ? { ...p, running: false, status: "failed", lines: [...p.lines, "", `[失败] ${String(e)}`] }
            : p
        );
      } finally {
        setCleaning(false);
      }
    };
    await run();
  };

  // 确认并执行事务（M3 降权跑通；M5 经提权 + 实时输出）
  const confirmApply = async () => {
    if (!preview?.txn) return;
    // 保存本次事务与标签，供锁错误「等待重试」时复用
    const txn = preview.txn;
    const label = preview.label;
    setApplying(true);
    setPreviewError(null);
    // 确认后立即关闭预览弹窗，转入实时执行面板（避免两弹窗叠加）
    setPreview(null);
    // M5：打开实时输出面板，采集 apt 逐行输出（FR-07）
    let runId = newRunId();
    setLiveRun({
      title: `${label}操作`,
      lines: [],
      running: true,
      status: "running",
      runId,
      // 包操作中断可能留下「已解包未配置」中间态：必须二次确认
      cancelNeedsConfirm: true,
    });
    setLiveRunOpen(true);
    const run = async () => {
      // 重试（Busy/LockHeld 后）换新 run_id：上一次并未真正执行，旧 id 已失效
      runId = newRunId();
      setLiveRun((p) => (p ? { ...p, runId } : p));
      try {
        const done = await applyTransaction(txn, runId);
        // UI-R4 / US-UIR-03：单句结果走 sonner，逐行细节仍留在实时面板
        const viewOutput = {
          action: { label: "查看输出", onClick: () => setLiveRunOpen(true) },
        };
        if (done.state === "done") {
          toast.success(`${label}操作已完成。`, viewOutput);
          void refreshInstalledCount();
        } else {
          toast.error(`操作返回状态：${done.state}。`, viewOutput);
        }
        setLiveRun((p) =>
          p
            ? {
                ...p,
                running: false,
                status: done.state === "done" ? "done" : "failed",
                lines: [
                  ...p.lines,
                  done.state === "done" ? `[完成] ${label}操作已完成。` : `[失败] 状态 ${done.state}`,
                ],
              }
            : p
        );
        setPreview(null);
        // 刷新列表状态（安装/卸载/升级后 status 变化）
        void load(query, view, false);
      } catch (e) {
        // US-UIR-05b：用户中断 → 中断态 + 一致性检查（包操作尤其重要）
        const werr = parseWriteError(e);
        if (werr.kind === "cancelled") {
          setLiveRun((p) =>
            p
              ? {
                  ...p,
                  running: false,
                  status: "cancelled",
                  lines: [...p.lines, "", `[已中断] ${werr.message ?? "已按请求中断。"}`],
                }
              : p
          );
          void afterCancelled(`${label}操作`);
          return;
        }
        // M6：Busy/LockHeld → 弹等待-取消对话框（轮询重试 apply）
        if (handleWriteError(e, () => void run())) return;
        setPreviewError(String(e));
        toast.error(`操作失败：${String(e)}`, {
          action: { label: "查看输出", onClick: () => setLiveRunOpen(true) },
        });
        setLiveRun((p) =>
          p
            ? { ...p, running: false, status: "failed", lines: [...p.lines, "", `[失败] ${String(e)}`] }
            : p
        );
      } finally {
        setApplying(false);
      }
    };
    await run();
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
      {/* M6：顶部标签页（包管理 | 历史） */}
      <div className="flex items-center gap-1 border-b bg-card px-4 pt-2">
        <TabButton
          active={activeTab === "packages"}
          onClick={() => setActiveTab("packages")}
          icon={<PackageIcon className="h-4 w-4" />}
          label="包管理"
        />
        <TabButton
          active={activeTab === "history"}
          onClick={() => setActiveTab("history")}
          icon={<History className="h-4 w-4" />}
          label="历史"
        />
        <TabButton
          active={activeTab === "files"}
          onClick={() => setActiveTab("files")}
          icon={<FileSearch className="h-4 w-4" />}
          label="文件"
        />
      </div>

      {activeTab === "packages" && (
        <>
      {/* 顶部工具栏 */}
      {/* 顶栏：flex-wrap 防止窄窗口横向溢出（否则「操作/设置」被推出视口外无法点击） */}
      <header className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b bg-card px-4 py-3">
        <h1 className="text-lg font-semibold">APT 图形化包管理器</h1>
        <div className="ml-auto flex flex-wrap items-center justify-end gap-2">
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
          {/* UI-R3：设置入口（读操作，常驻） */}
          <Button
            variant="outline"
            size="sm"
            onClick={() => setSettingsOpen(true)}
            title="设置"
          >
            <SettingsIcon className="h-3.5 w-3.5" />
            设置
          </Button>
          {/* 写操作折叠进「操作」菜单（US-UIR-01：读操作常驻、写操作折叠） */}
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="outline" size="sm">
                操作
                <ChevronDown className="h-3.5 w-3.5" />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-64">
              {/* 普通项：保守升级 */}
              <DropdownMenuItem
                onClick={() => void startSystemOp("upgrade")}
              >
                <Layers className="h-4 w-4 text-green-700" />
                <span>
                  <span className="block font-medium">全系统升级</span>
                  <span className="block text-xs text-muted-foreground">
                    保守升级所有可升级的包，不增删包
                  </span>
                </span>
              </DropdownMenuItem>
              {/* 高危项：深度升级（标红+图标+说明，与 upgrade 视觉隔离，仍为独立动作） */}
              <DropdownMenuItem
                onClick={() => void startSystemOp("dist-upgrade")}
                className="text-red-700 focus:text-red-700 focus:bg-red-50"
              >
                <Wrench className="h-4 w-4" />
                <span>
                  <span className="block font-medium">深度升级</span>
                  <span className="block text-xs text-muted-foreground">
                    含解决依赖，可能增删包，需二次确认（高风险）
                  </span>
                </span>
              </DropdownMenuItem>
              <DropdownMenuSeparator />
              {/* 高危项：清理孤立依赖（标红） */}
              <DropdownMenuItem
                onClick={() => void startSystemOp("autoremove")}
                className="text-red-700 focus:text-red-700 focus:bg-red-50"
              >
                <Trash2 className="h-4 w-4" />
                <span>
                  <span className="block font-medium">清理孤立依赖</span>
                  <span className="block text-xs text-muted-foreground">
                    移除不再被需要的依赖包（autoremove）
                  </span>
                </span>
              </DropdownMenuItem>
              {/* 普通项：清理缓存（直接执行，无预览） */}
              <DropdownMenuItem onClick={() => void doClean()} disabled={cleaning}>
                <Database className="h-4 w-4 text-muted-foreground" />
                <span>
                  <span className="block font-medium">清理缓存</span>
                  <span className="block text-xs text-muted-foreground">
                    清空下载缓存（apt clean，直接执行）
                  </span>
                </span>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </header>

      {/* M5：NFR-06 启动检测 broken 包提示 */}
      {brokenNotice && (
        <div className="border-b border-red-200 bg-red-50 px-4 py-2 text-sm text-red-800">
          <span className="font-medium">系统存在未完成的安装状态：</span>
          {brokenNotice}
        </div>
      )}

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

      {/* 主体：左列表 + 右详情（US-UIR-06：桌面 40/60，窄屏详情折叠为全屏页） */}
      <div className="flex min-h-0 flex-1">
        {/* 左侧列表 */}
        <div
          className={cn(
            "flex min-w-0 flex-col sm:w-2/5 sm:border-r",
            selected ? "hidden sm:flex" : "flex w-full"
          )}
        >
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
                      <StatusBadge status={pkg.status} />
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>

        {/* 右侧详情：桌面 60%；窄屏选中包时变为全屏详情页 */}
        <div
          className={cn(
            "min-w-0 bg-card",
            selected
              ? "fixed inset-0 z-30 overflow-y-auto sm:static sm:z-auto sm:block sm:w-3/5"
              : "hidden sm:block sm:w-3/5 sm:overflow-y-auto"
          )}
        >
          {!selected && (
            <div className="flex h-full items-center justify-center text-muted-foreground">
              从左侧选择一个包查看详情
            </div>
          )}
          {selected && (
            <div className="p-6">
              {/* 窄屏全屏详情页的返回入口（桌面无意义） */}
              <div className="sticky top-0 z-10 -mx-6 -mt-6 mb-4 flex items-center border-b bg-card px-2 py-1 sm:hidden">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setSelected(null)}
                >
                  ← 返回列表
                </Button>
              </div>
              <div className="mb-4 flex items-center gap-2">
                <h2 className="text-xl font-semibold">{selected.name}</h2>
                <StatusBadge status={selected.status} />
                <div className="ml-auto flex items-center gap-2">
                  {(selected.status === "installed" ||
                    selected.status === "upgradable") && (
                    <Button
                      size="sm"
                      variant="outline"
                      onClick={() => openFiles(selected.name)}
                    >
                      <FileSearch className="mr-1 h-4 w-4" />
                      文件清单
                    </Button>
                  )}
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

      {/* UI-R5 / US-UIR-06：底部状态栏
          范围调整（2026-11-03）：连接/提权状态无后端数据源，本期不展示，
          只保留可验证的已安装数、当前视图数与索引状态，避免"装饰性绿灯"。 */}
      <footer className="flex items-center gap-4 border-t bg-card px-4 py-1.5 text-xs text-muted-foreground">
        <span>
          已安装{" "}
          {installedCount === null ? "—" : installedCount.toLocaleString()} 个
        </span>
        <span className="hidden sm:inline">
          当前视图 {total.toLocaleString()} 个
        </span>
        <span className="ml-auto flex items-center gap-1.5">
          <span
            aria-hidden="true"
            className={cn(
              "h-1.5 w-1.5 rounded-full",
              loading
                ? "bg-amber-500"
                : error
                  ? "bg-red-500"
                  : "bg-emerald-600"
            )}
          />
          {loading ? "索引加载中" : error ? "索引异常" : "索引就绪"}
        </span>
        {/* 后台任务入口：面板关闭后仍可从这里重新打开（不自动弹窗打扰） */}
        {liveRun && !liveRunOpen && (
          <button
            onClick={() => setLiveRunOpen(true)}
            title="查看后台任务输出"
            className="flex min-w-0 items-center gap-1 hover:text-foreground"
          >
            <span
              aria-hidden="true"
              className={cn(
                "h-1.5 w-1.5 shrink-0 rounded-full",
                liveRun.running
                  ? "bg-amber-500"
                  : liveRun.status === "failed"
                    ? "bg-red-500"
                    : liveRun.status === "cancelled"
                      ? "bg-amber-600"
                      : "bg-emerald-600"
              )}
            />
            <span className="max-w-[10rem] truncate">
              {liveRun.running
                ? `${liveRun.title}执行中…`
                : `查看${liveRun.title}输出`}
            </span>
          </button>
        )}
        <button
          onClick={() => setActiveTab("history")}
          className="hidden items-center gap-1 hover:text-foreground sm:inline-flex"
        >
          <History className="h-3 w-3" /> 最近操作
        </button>
      </footer>

      </>
      )}

      {/* M6：历史标签页（FR-08，纯只读） */}
      {activeTab === "history" && (
        <div className="flex min-h-0 flex-1 flex-col">
          <div className="flex items-center justify-between border-b px-4 py-2">
            <div className="flex items-center gap-2 text-sm text-muted-foreground">
              <History className="h-4 w-4" />
              <span>包管理操作历史（系统 apt 日志 + 本工具审计，只读）</span>
            </div>
            <Button
              variant="outline"
              size="sm"
              onClick={() => void loadHistory()}
              disabled={historyLoading}
            >
              <RefreshCw
                className={cn("mr-1 h-3.5 w-3.5", historyLoading && "animate-spin")}
              />
              刷新
            </Button>
          </div>

          <div className="min-h-0 flex-1 overflow-auto">
            {historyLoading && historyEntries === null && (
              <div className="space-y-2 p-4">
                {Array.from({ length: 8 }).map((_, i) => (
                  <div key={i} className="h-10 animate-pulse rounded bg-muted" />
                ))}
              </div>
            )}
            {!historyLoading && historyError && (
              <div className="p-6 text-sm text-red-600">加载历史失败：{historyError}</div>
            )}
            {!historyLoading && !historyError && (historyEntries?.length ?? 0) === 0 && (
              <div className="p-6 text-sm text-muted-foreground">
                暂无历史记录。
              </div>
            )}
            {historyEntries && historyEntries.length > 0 && (
              <table className="w-full text-sm">
                <thead className="sticky top-0 bg-muted/50 text-left text-xs text-muted-foreground">
                  <tr>
                    <th className="px-4 py-2 font-medium">时间</th>
                    <th className="px-4 py-2 font-medium">操作</th>
                    <th className="px-4 py-2 font-medium">包 / 事务</th>
                    <th className="px-4 py-2 font-medium">版本</th>
                    <th className="px-4 py-2 font-medium">发起者</th>
                    <th className="px-4 py-2 font-medium">来源</th>
                  </tr>
                </thead>
                <tbody>
                  {historyEntries.map((h, i) => (
                    <tr key={i} className="border-t">
                      <td className="whitespace-nowrap px-4 py-2 font-mono text-xs">
                        {h.ts}
                      </td>
                      <td className="px-4 py-2">
                        <span
                          className={cn(
                            "rounded px-2 py-0.5 text-xs font-medium",
                            opDanger(h.op)
                              ? "bg-red-100 text-red-800"
                              : "bg-green-100 text-green-800"
                          )}
                        >
                          {historyOpLabel[h.op] ?? h.op}
                        </span>
                      </td>
                      <td className="px-4 py-2 font-mono text-xs">{h.pkg}</td>
                      <td className="px-4 py-2 text-xs text-muted-foreground">
                        {h.version || "—"}
                      </td>
                      <td className="px-4 py-2 text-xs">{h.actor || "—"}</td>
                      <td className="px-4 py-2">
                        <span
                          className={cn(
                            "rounded px-2 py-0.5 text-[10px]",
                            h.source === "audit"
                              ? "bg-blue-100 text-blue-800"
                              : "bg-muted text-muted-foreground"
                          )}
                        >
                          {historySourceLabel[h.source] ?? h.source}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </div>
        </div>
      )}

      {/* FR-14：文件归属查询页（只读、零提权） */}
      {activeTab === "files" && (
        <FileQueryView initialRequest={fileRequest} />
      )}

      {/* M3：变更预览弹窗（UI-R1 抽为 PreviewDialog） */}
      <PreviewDialog
        preview={preview}
        loading={previewLoading}
        error={previewError}
        applying={applying}
        riskConfirmed={riskConfirmed}
        selected={selected}
        onClose={() => setPreview(null)}
        onPrimaryClick={() => {
          // 高风险操作（dist-upgrade）：第一次点击进入二次确认，再点才执行
          if (preview?.highRisk && !riskConfirmed) {
            setRiskConfirmed(true);
            return;
          }
          void confirmApply();
        }}
      />

      {/* M5：实时输出面板（FR-07，UI-R1 抽为 LiveRunDialog） */}
      <LiveRunDialog
        liveRun={liveRun}
        open={liveRunOpen}
        onCancel={handleCancelRun}
        cancelling={cancelling}
        onClose={() => {
          // UI-R4 / US-UIR-05a：执行中关闭面板仅是「收起」，后台任务继续；
          // liveRun 保留不丢，可从底部状态栏重新打开（UI-R5 修复）。
          if (liveRun?.running) {
            toast.info("面板已关闭，操作仍在后台进行。可从底部状态栏重新打开。");
            setLiveRunOpen(false);
          } else {
            setLiveRun(null);
            setLiveRunOpen(false);
          }
        }}
      />

      {/* M6：Busy/LockHeld 等待-取消对话框（FLOW-02，UI-R1 抽为 LockWaitDialog） */}
      <LockWaitDialog
        lockWait={lockWait}
        onClose={() => setLockWait(null)}
        onRetry={() => {
          const retry = lockWait?.retry;
          setLockWait(null);
          retry?.();
        }}
      />

      {/* UI-R3：设置面板（US-UIR-02，保存即持久化，下次启动生效） */}
      <SettingsDialog
        open={settingsOpen}
        onOpenChange={setSettingsOpen}
        settings={settings}
        onSave={async (next) => {
          await setSettings(next); // 后端持久化，失败抛错给面板展示
          setSettingsState(next);
        }}
      />
    </div>
  );
}

/** 历史动作是否删除/清理类（红色警示） */
function opDanger(op: string): boolean {
  return op === "remove" || op === "purge" || op === "autoremove";
}

/** 顶部标签按钮（M6） */
function TabButton({
  active,
  onClick,
  icon,
  label,
}: {
  active: boolean;
  onClick: () => void;
  icon: ReactNode;
  label: string;
}) {
  return (
    <button
      onClick={onClick}
      className={cn(
        "flex items-center gap-1.5 rounded-t-lg border-b-2 px-3 py-2 text-sm font-medium transition-colors",
        active
          ? "border-blue-600 text-blue-700"
          : "border-transparent text-muted-foreground hover:text-foreground"
      )}
    >
      {icon}
      {label}
    </button>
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
