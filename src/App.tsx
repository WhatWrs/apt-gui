import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
} from "react";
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
  Package as PackageGlyph,
  ChevronDown,
  Settings as SettingsIcon,
  ArrowUpCircle,
  ArrowLeft,
  AlertTriangle,
  CheckCircle2,
  Circle,
  ExternalLink,
  FileSearch,
  Lock,
  LockOpen,
  Loader2,
  X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/ui/badge";
import { Segmented } from "@/components/segmented";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { cn } from "@/lib/utils";
import { copyToClipboard } from "@/lib/clipboard";
import { formatBytes } from "@/lib/format";
import { appendLines } from "@/lib/liveRun";
import { invalidatePackageIcon } from "@/lib/packageIcons";
import { PreviewDialog, type PreviewState } from "@/components/PreviewDialog";
import { LiveRunDialog, type LiveRunState } from "@/components/LiveRunDialog";
import { LockWaitDialog, type LockWaitState } from "@/components/LockWaitDialog";
import { SettingsDialog } from "@/components/settings-dialog";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { PackageIcon } from "@/components/PackageIcon";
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
  openExternal,
  parseWriteError,
  refreshLists,
  resolveChanges,
  searchPackages,
  setPackageHold,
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
  ListExtensions,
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
 * 候选来源与锁定标记（FR-UPG-02 / FR-UPG-03）。
 *
 * backports 只在可升级行出现，用来解释「为什么它出现在这里」；
 * hold 是包自身的状态，已安装/可升级行都要显示，不能等到打开详情才看得到。
 * 图标 + 文字，不靠颜色单独传达（US-UIR-07）。
 */
function ExtensionBadges({ pkg }: { pkg: PackageEntry }) {
  const { from_backports, hold } = pkg.extensions;
  if (!from_backports && !hold) return null;
  return (
    <>
      {from_backports && (
        <Badge variant="info" title="来自 backports：apt 默认不把它当作自动升级候选">
          backports
        </Badge>
      )}
      {hold && (
        <Badge
          variant="warning"
          title="apt-mark hold：已锁定版本，apt 不会升级它"
        >
          <Lock aria-hidden="true" />
          已锁定
        </Badge>
      )}
    </>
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

/** 列表行高：虚拟列表估算与骨架屏共用同一份真相 */
const ROW_HEIGHT = 52;

/** 向实时面板追加输出，并维持行数上限（FR-ROB-05） */
function pushOutput(
  prev: LiveRunState | null,
  ...lines: string[]
): LiveRunState | null {
  if (!prev) return prev;
  const result = appendLines(prev.lines, lines);
  return {
    ...prev,
    lines: result.lines,
    linesTruncated: Boolean(prev.linesTruncated) || result.dropped > 0,
  };
}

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
    auth_keep_minutes: 0,
    default_theme: "dark",
  });
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [loading, setLoading] = useState(true);
  // 错误按域拆开：详情失败不得把整个列表替换成错误页（FR-ROB-03）
  const [listError, setListError] = useState<string | null>(null);
  // 「可升级」口径是否已与 apt 对齐（FR-UPG-01）。null = 还没拿到响应
  const [calibration, setCalibration] = useState<ListExtensions | null>(null);
  const [detailError, setDetailError] = useState<string | null>(null);
  /** 列表请求序号：只有最后一次请求的响应可以落地（FR-ROB-02） */
  const listSeqRef = useRef(0);
  /** 预览计算序号：关闭弹窗或发起新预览都会让在途结果作废（FR-ROB-01） */
  const previewSeqRef = useRef(0);
  /** 防抖回调读取「触发那一刻」的视图，避免闭包快照过期（FR-ROB-02） */
  const viewRef = useRef<ViewFilter>("upgradable");
  /** 后台刷新（写操作结束后）读取当前搜索词，避免把旧查询结果盖回列表 */
  const queryRef = useRef("");
  /** 连续遇到锁错误的次数，让用户知道不是无限静默重试（FR-ROB-12） */
  const lockAttemptRef = useRef(0);
  const [selected, setSelected] = useState<PackageEntry | null>(null);
  const [detail, setDetail] = useState<PackageDetailT | null>(null);
  const [detailLoading, setDetailLoading] = useState(false);
  /** 当前选中包名，供异步详情回写判重（防止旧请求覆盖新选中） */
  const selectedNameRef = useRef<string | null>(null);
  useEffect(() => {
    selectedNameRef.current = selected?.name ?? null;
  }, [selected]);
  useEffect(() => {
    viewRef.current = view;
  }, [view]);
  useEffect(() => {
    queryRef.current = query;
  }, [query]);
  /** 键盘活动项（与 selected 分离）：移动只改这里，Enter 才请求详情 */
  const [activeIndex, setActiveIndex] = useState(0);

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
  // F3：版本锁定确认框与执行态（只做单包，不做批量）
  const [holdConfirm, setHoldConfirm] = useState<{
    name: string;
    hold: boolean;
  } | null>(null);
  const [holding, setHolding] = useState(false);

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
      if (werr.kind !== "lockheld" && werr.kind !== "busy") return false;
      const attempt = ++lockAttemptRef.current;
      if (werr.kind === "lockheld") {
        setLockWait({
          kind: "lockheld",
          holder: werr.holder,
          message:
            "系统包管理锁正被外部进程占用，为避免与系统任务冲突，本次操作被暂停。",
          attempt,
          retry,
        });
      } else {
        setLockWait({
          kind: "busy",
          message: "本工具正在执行另一项操作。为安全起见，本次操作已暂停。",
          attempt,
          retry,
        });
      }
      return true;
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
          prev && prev.running ? pushOutput(prev, e.payload) : prev
        );
      });
      if (cancelled) u();
      else unlisten = u;
    })().catch((e) => {
      if (cancelled) return;
      // 监听注册失败（例如 Tauri capability 未放行 core:event:listen）时，
      // 实时面板会一直空白；必须显式报错，不能让用户以为 apt 没输出。
      toast.error("实时日志监听注册失败", { description: String(e) });
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const parentRef = useRef<HTMLDivElement>(null);
  const debounceRef = useRef<number | undefined>(undefined);

  // 加载列表（防抖 300ms 自动搜索，对应 NFR-02）
  //
  // 每次请求带序号：晚到的旧响应整包丢弃，否则「切视图 / 连续输入」时
  // 旧结果会覆盖新结果，出现「标签选中已安装、列表却是全部」。
  const load = useCallback(
    async (q: string, v: ViewFilter, showLoading = true) => {
      const seq = ++listSeqRef.current;
      if (showLoading) setLoading(true);
      try {
        const page = await searchPackages(q, v, 0, 500);
        if (seq !== listSeqRef.current) return;
        setPackages(page.items);
        setTotal(page.total);
        setCalibration(page.extensions);
        setListError(null);
      } catch (e) {
        if (seq !== listSeqRef.current) return;
        setListError(String(e));
      } finally {
        // 最新一次请求收尾时才熄灯：否则「先切视图、再输入」时骨架屏会卡住
        if (seq === listSeqRef.current) setLoading(false);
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

  // Bug 3：写操作后索引已重载，但 selected/detail 是旧快照。
  // 这里按包名重取详情并回写；若用户已切走则丢弃结果，避免串包。
  //
  // `fallbackHold`：hold/unhold 成功后后端已复核过真实状态。若随后的详情
  // 重取恰好赶上 apt 口径未校准（hold 返回 null），不能让界面从「已锁定」
  // 退回「未知」，用本次复核值兜底。
  const syncSelectedDetail = useCallback(
    async (name: string, fallbackHold?: boolean) => {
      try {
        let fresh = await getPackageDetail(name);
        if (selectedNameRef.current !== name) return;
        if (fresh.extensions.hold === null && fallbackHold !== undefined) {
          fresh = {
            ...fresh,
            entry: {
              ...fresh.entry,
              extensions: { ...fresh.entry.extensions, hold: fallbackHold },
            },
            extensions: { ...fresh.extensions, hold: fallbackHold },
          };
        }
        setDetail(fresh);
        setSelected(fresh.entry);
      } catch {
        // 列表刷新已经反映结果；详情同步失败不覆盖主流程
      }
    },
    []
  );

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

  /** 重新检测 broken 状态并同步横幅；修复后横幅必须能消失（FR-ROB-11） */
  const recheckBroken = useCallback(async (notify = true) => {
    try {
      const report = await detectBroken();
      setBrokenNotice(report.has_broken ? report.detail : null);
      if (notify) {
        if (report.has_broken) {
          toast.warning("仍有包处于未完成的配置状态。", {
            description: report.detail,
          });
        } else {
          toast.success("未检测到受损包。");
        }
      }
    } catch (e) {
      if (notify) toast.error(`损坏检测失败：${String(e)}`);
    }
  }, []);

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
        // 中断后系统是干净的：清除上一次遗留的横幅，避免提示永久挂着
        setBrokenNotice(null);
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
      void load(queryRef.current, viewRef.current, false);
      void refreshInstalledCount();
    }
  };

  // UI-R5 / US-UIR-05b：向当前执行发送中断请求。
  //
  // 返回 true = 请求已投递；false = 未投递（任务已结束或尚未进入可中断阶段），
  // 调用方必须恢复按钮。返回 true 却实际没投递，会让界面撒谎（FR-ROB-13）。
  const handleCancelRun = async (): Promise<boolean> => {
    const runId = liveRun?.runId;
    if (!runId) return false;
    setCancelling(true);
    try {
      const delivered = await cancelRun(runId);
      if (delivered) {
        toast.info("已发送中断请求，等待 apt/dpkg 退出…");
        return true;
      }
      toast.info("任务已结束，无需中断。");
      return false;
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
      debounceRef.current = undefined;
      // 读 ref 而不是闭包里的 view：定时器创建后用户可能已切换视图
      void load(q, viewRef.current, false);
    }, 300);
  };

  // 切换视图筛选立即重查
  //
  // 必须先取消未触发的搜索防抖，否则旧视图的定时器会在新视图之后
  // 再发一次请求，把刚加载的结果覆盖掉（FR-ROB-02）。
  const onViewChange = (v: ViewFilter) => {
    if (debounceRef.current) {
      window.clearTimeout(debounceRef.current);
      debounceRef.current = undefined;
    }
    viewRef.current = v;
    setView(v);
    void load(query, v);
  };

  // 选中某包 → 拉详情
  const select = async (entry: PackageEntry) => {
    selectedNameRef.current = entry.name;
    setSelected(entry);
    setDetailLoading(true);
    setDetail(null);
    setDetailError(null);
    try {
      const fresh = await getPackageDetail(entry.name);
      // 快速切换选中时，丢弃过期响应，避免详情串包
      if (selectedNameRef.current === entry.name) setDetail(fresh);
    } catch (e) {
      if (selectedNameRef.current === entry.name) {
        setDetail(null);
        setDetailError(String(e));
      }
    } finally {
      if (selectedNameRef.current === entry.name) setDetailLoading(false);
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
    const subject = { kind: "package" as const, name: pkgName };
    const seq = ++previewSeqRef.current;
    setPreview({ op, label, highRisk: false, txn: null, subject });
    setRiskConfirmed(false);
    setPreviewLoading(true);
    setPreviewError(null);

    void (async () => {
      try {
        const txn = await resolveChanges(op, [pkgName]);
        // 关闭弹窗或已发起新的预览：旧结果整包丢弃，不覆盖界面
        if (seq !== previewSeqRef.current) return;
        setPreview({ op, label, highRisk: false, txn, subject });
      } catch (e) {
        if (seq !== previewSeqRef.current) return;
        setPreviewError(String(e));
      } finally {
        if (seq === previewSeqRef.current) setPreviewLoading(false);
      }
    })();
  };

  // M4：发起系统级操作预览（无选中包，空包名=全系统语义）
  const startSystemOp = (op: TxnOp) => {
    const label = txnOpLabel[op];
    const highRisk = op === "dist-upgrade";
    const subject = { kind: "system" as const };
    const seq = ++previewSeqRef.current;
    setPreview({ op, label, highRisk, txn: null, subject });
    setRiskConfirmed(false);
    setPreviewLoading(true);
    setPreviewError(null);

    void (async () => {
      try {
        const txn = await resolveChanges(op, []);
        if (seq !== previewSeqRef.current) return;
        setPreview({ op, label, highRisk, txn, subject });
      } catch (e) {
        if (seq !== previewSeqRef.current) return;
        setPreviewError(String(e));
      } finally {
        if (seq === previewSeqRef.current) setPreviewLoading(false);
      }
    })();
  };

  /** 关闭预览：同时作废在途计算，防止晚到的结果把弹窗重新打开（FR-ROB-01） */
  const closePreview = () => {
    previewSeqRef.current++;
    setPreview(null);
    setPreviewError(null);
    setPreviewLoading(false);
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
      void load(queryRef.current, viewRef.current, false);
      void refreshInstalledCount();
      if (selected) void syncSelectedDetail(selected.name);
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
      download_known: true,
      disk_known: true,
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

  // F3：锁定/解除锁定单个包（apt-mark hold/unhold，豁免预览，直接执行）
  //
  // 与 clean 同款「直接执行」流程：打开实时面板 → 提权执行 → 刷新详情与列表。
  // 解锁后必须重载列表：被 hold 影响的包可能重新进入「可升级」口径（AC-F3-05）。
  const doSetHold = async (name: string, hold: boolean) => {
    const label = hold ? "锁定版本" : "解除锁定";
    setHolding(true);
    let runId = newRunId();
    setLiveRun({
      title: label,
      lines: [],
      running: true,
      status: "running",
      runId,
      // 单包 apt-mark 是瞬时操作：直接取消，不问
      cancelNeedsConfirm: false,
    });
    setLiveRunOpen(true);
    const run = async () => {
      // 重试（Busy/LockHeld 后）换新 run_id：上一次并未真正执行，旧 id 已失效
      runId = newRunId();
      setLiveRun((p) => (p ? { ...p, runId } : p));
      try {
        // 后端返回的是执行后用 `apt-mark showhold` 复核过的状态。
        // 先就地回写，详情页立即变化；随后再拉一次完整详情补齐其他字段。
        const applied = await setPackageHold(name, hold, runId);
        // applied 为 null 表示执行成功但复核不可用；此时不猜状态，
        // 保持现有显示，由随后的详情重取给出「暂无法确认」。
        if (applied !== null) {
          setSelected((prev) =>
            prev && prev.name === name
              ? {
                  ...prev,
                  extensions: { ...prev.extensions, hold: applied },
                }
              : prev
          );
          setDetail((prev) =>
            prev && prev.entry.name === name
              ? {
                  ...prev,
                  entry: {
                    ...prev.entry,
                    extensions: {
                      ...prev.entry.extensions,
                      hold: applied,
                    },
                  },
                  extensions: { ...prev.extensions, hold: applied },
                }
              : prev
          );
        }
        toast.success(
          hold ? `已锁定「${name}」的版本。` : `已解除「${name}」的版本锁定。`,
          {
            // 锁定会让包从「可升级」视图消失；不解释一句，用户会以为它丢了。
            // 复核不可用时优先说明「状态未知」，不把未验证的结果说成已生效。
            description:
              applied === null
                ? "未能复核锁定状态，请稍后刷新详情确认。"
                : hold
                  ? viewRef.current === "upgradable"
                    ? "它已从「可升级」列表移除，可在「已安装」中查看锁定状态。"
                    : undefined
                  : "它已重新参与 apt 的升级。",
            action: { label: "查看输出", onClick: () => setLiveRunOpen(true) },
          }
        );
        setLiveRun((p) =>
          p
            ? {
                ...p,
                running: false,
                status: "done",
                lines: [...p.lines, `[完成] ${label}成功。`],
              }
            : p
        );
        void syncSelectedDetail(name, applied ?? undefined);
        // 刷新当前视图 + 已安装数；可升级列表会按 apt 的新口径重建
        void load(queryRef.current, viewRef.current, false);
        void refreshInstalledCount();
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
                  lines: [
                    ...p.lines,
                    "",
                    `[已中断] ${werr.message ?? "已按请求中断。"}`,
                  ],
                }
              : p
          );
          void afterCancelled(label);
          void syncSelectedDetail(name);
          return;
        }
        // M6：Busy/LockHeld → 弹等待-取消对话框（轮询重试本次操作）
        if (handleWriteError(e, () => void run())) return;
        const reason = werr.message ?? String(e);
        toast.error(`${label}失败：${reason}`, {
          action: { label: "查看输出", onClick: () => setLiveRunOpen(true) },
        });
        setLiveRun((p) =>
          p
            ? {
                ...p,
                running: false,
                status: "failed",
                lines: [...p.lines, "", `[失败] ${reason}`],
              }
            : p
        );
        // 失败也可能是部分生效，详情必须回读真实状态
        void syncSelectedDetail(name);
      } finally {
        setHolding(false);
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
    lockAttemptRef.current = 0;
    setApplying(true);
    // 确认后立即关闭预览弹窗，转入实时执行面板（避免两弹窗叠加）。
    // 同时作废可能存在的在途计算，防止它把弹窗重新打开。
    closePreview();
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
          // 安装/卸载会改变 .desktop 可用性：作废相关包的图标缓存
          const affected = new Set([
            ...txn.packages,
            ...done.changes.map((c) => c.pkg),
          ]);
          for (const name of affected) invalidatePackageIcon(name);
          // 写操作可能顺带修好 broken 包：静默重检，已恢复则撤掉横幅
          void recheckBroken(false);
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
        // 刷新列表状态（安装/卸载/升级后 status 变化）
        void load(queryRef.current, viewRef.current, false);
        // 索引已重载：同步当前选中包的详情与状态，避免详情页停留在旧快照
        if (selected) void syncSelectedDetail(selected.name);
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
    estimateSize: () => ROW_HEIGHT,
    overscan: 8,
  });

  const rows = virtualizer.getVirtualItems();

  const listReady = !loading && !listError && packages.length > 0;

  // 「可升级」口径是否处于降级状态（apt 问不到）。只在可升级视图下提示——
  // 全部/已安装 的计数不受这个口径影响，没必要拿它吓人。
  const upgradableUncalibrated =
    view === "upgradable" && calibration !== null && !calibration.upgradable_calibrated;

  // 结果集变化后重置活动项，避免索引越界或指向旧结果
  useEffect(() => {
    setActiveIndex(0);
  }, [packages]);

  /** 列表键盘导航：方向键只移动活动项，Enter / Space 才打开详情（避免每次按键都 invoke）。 */
  const onListKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!listReady) return;
    const last = packages.length - 1;
    let next: number;
    switch (e.key) {
      case "ArrowDown":
        next = Math.min(activeIndex + 1, last);
        break;
      case "ArrowUp":
        next = Math.max(activeIndex - 1, 0);
        break;
      case "Home":
        next = 0;
        break;
      case "End":
        next = last;
        break;
      case "PageDown":
        next = Math.min(activeIndex + 10, last);
        break;
      case "PageUp":
        next = Math.max(activeIndex - 10, 0);
        break;
      case "Enter":
      case " ": {
        e.preventDefault();
        const pkg = packages[activeIndex];
        if (pkg) void select(pkg);
        return;
      }
      default:
        return;
    }
    e.preventDefault();
    setActiveIndex(next);
    virtualizer.scrollToIndex(next, { align: "auto" });
  };

  return (
    <div className="flex h-screen min-w-0 flex-col bg-background">
      {/* 导航层：品牌 + 三个一级页面 + 全局设置。
          页面标题不再重复出现在工具栏里（窗口标题已表达）。 */}
      <header className="flex h-12 shrink-0 items-center gap-2 border-b bg-card px-4 sm:gap-5">
        <div className="flex shrink-0 items-center gap-2">
          <span className="flex h-7 w-7 items-center justify-center rounded-md bg-primary text-primary-foreground">
            <PackageGlyph className="h-4 w-4" aria-hidden="true" />
          </span>
          {/* 品牌即文档标题：视觉上保持小号，但不丢 h1 语义 */}
          <h1 className="text-sm font-semibold tracking-tight">APT 包管理器</h1>
        </div>

        <nav className="flex h-full items-stretch gap-1" aria-label="主导航">
          <TabButton
            active={activeTab === "packages"}
            onClick={() => setActiveTab("packages")}
            icon={<PackageGlyph className="h-4 w-4" />}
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
        </nav>

        <Button
          variant="ghost"
          size="sm"
          className="ml-auto"
          onClick={() => setSettingsOpen(true)}
          title="设置"
        >
          <SettingsIcon className="h-4 w-4" />
          <span className="hidden sm:inline">设置</span>
        </Button>
      </header>

      {activeTab === "packages" && (
        <>
      {/* 上下文层：搜索是主角，视图切换是单选，写操作收进「操作」菜单。
          flex-wrap 防止窄窗口把「操作」推出视口（1024 基线不许出现横向滚动）。 */}
      <div className="flex flex-wrap items-center gap-2 border-b bg-card px-4 py-2.5">
        <div className="relative min-w-48 max-w-xl flex-1">
          <Search className="absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            value={query}
            onChange={(e) => onQueryChange(e.target.value)}
            placeholder="搜索包名或描述…"
            aria-label="搜索包名或描述"
            className="h-9 pl-9"
          />
        </div>

        <Segmented<ViewFilter>
          ariaLabel="包视图"
          value={view}
          onChange={onViewChange}
          options={[
            { value: "all", label: "全部" },
            { value: "installed", label: "已安装" },
            { value: "upgradable", label: "可升级" },
          ]}
        />

        <span className="mx-1 hidden h-5 w-px bg-border sm:block" />

        <Button
          variant="outline"
          size="sm"
          onClick={() => {
            lockAttemptRef.current = 0;
            void doRefresh();
          }}
          disabled={refreshing}
          title="刷新软件源索引（apt update）"
        >
          <RefreshCw
            className={cn("h-3.5 w-3.5", refreshing && "animate-spin")}
          />
          <span className="hidden sm:inline">刷新源</span>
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
            <DropdownMenuItem onClick={() => void startSystemOp("upgrade")}>
              <Layers className="h-4 w-4 text-success" />
              <span>
                <span className="block font-medium">全系统升级</span>
                <span className="block text-xs text-muted-foreground">
                  保守升级所有可升级的包，不增删包
                </span>
              </span>
            </DropdownMenuItem>
            {/* 高危项：深度升级（危险色+图标+说明，与 upgrade 视觉隔离，仍为独立动作） */}
            <DropdownMenuItem
              onClick={() => void startSystemOp("dist-upgrade")}
              className="text-danger-subtle-foreground focus:bg-danger-subtle focus:text-danger-subtle-foreground"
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
            {/* 高危项：清理孤立依赖 */}
            <DropdownMenuItem
              onClick={() => void startSystemOp("autoremove")}
              className="text-danger-subtle-foreground focus:bg-danger-subtle focus:text-danger-subtle-foreground"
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
            <DropdownMenuItem
              onClick={() => {
                lockAttemptRef.current = 0;
                void doClean();
              }}
              disabled={cleaning}
            >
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

      {/* M5：NFR-06 启动检测 broken 包提示 */}
      {brokenNotice && (
        <div className="flex flex-wrap items-start gap-2 border-b border-warning-subtle bg-warning-subtle px-4 py-2 text-sm text-warning-subtle-foreground">
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
          <span className="min-w-0 flex-1">
            <span className="font-medium">系统存在未完成的安装状态：</span>
            {brokenNotice}
          </span>
          {/* FR-ROB-11：提示必须可操作，且修复后能消失；仍不提供一键修复（D5） */}
          <span className="flex shrink-0 items-center gap-1.5">
            <Button
              variant="outline"
              size="sm"
              onClick={() => void copyRepairCommand()}
            >
              复制修复命令
            </Button>
            <Button
              variant="outline"
              size="sm"
              onClick={() => void recheckBroken()}
            >
              <RefreshCw className="h-3.5 w-3.5" />
              重新检测
            </Button>
          </span>
        </div>
      )}

      {/* M4：源刷新结果反馈 */}
      {refreshResult && refreshResult.length > 0 && (
        <div
          role="status"
          className="flex items-start gap-2 border-b bg-card px-4 py-2"
        >
          <div className="min-w-0 flex-1">
            <div className="mb-1.5 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <RefreshCw className="h-3 w-3" aria-hidden="true" /> 软件源刷新结果
            </div>
            <div className="flex flex-wrap gap-1.5">
              {refreshResult.map((s, i) => (
                <Badge
                  key={i}
                  variant={s.ok ? "success" : "destructive"}
                  title={s.detail}
                >
                  {s.ok ? (
                    <CheckCircle2 aria-hidden="true" />
                  ) : (
                    <AlertTriangle aria-hidden="true" />
                  )}
                  {s.name}
                </Badge>
              ))}
            </div>
          </div>
          <Button
            variant="ghost"
            size="icon-sm"
            className="shrink-0"
            onClick={() => setRefreshResult(null)}
            aria-label="关闭刷新结果"
            title="关闭刷新结果"
          >
            <X aria-hidden="true" />
          </Button>
        </div>
      )}
      {refreshError && (
        <div
          role="alert"
          className="flex items-start gap-2 border-b bg-danger-subtle px-4 py-2 text-sm text-danger-subtle-foreground"
        >
          <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
          <span className="min-w-0 flex-1">刷新源失败：{refreshError}</span>
          <Button
            variant="ghost"
            size="icon-sm"
            className="shrink-0"
            onClick={() => setRefreshError(null)}
            aria-label="关闭刷新错误"
            title="关闭刷新错误"
          >
            <X aria-hidden="true" />
          </Button>
        </div>
      )}

      {/* 主体：左列表 + 右详情（US-UIR-06：桌面 40/60，窄屏详情折叠为全屏页）
          桌面端两块各自升为独立卡片：页面灰底 → 面板白底 + 1px 边框 + 极轻阴影。 */}
      <div className="flex min-h-0 flex-1 gap-3 bg-background sm:p-3">
        {/* 左侧列表 */}
        <div
          className={cn(
            "flex min-w-0 flex-col bg-card sm:w-2/5 sm:rounded-xl sm:border sm:shadow-sm",
            selected ? "hidden sm:flex" : "flex w-full"
          )}
        >
          <div className="flex min-h-9 shrink-0 flex-wrap items-center justify-between gap-x-2 border-b px-4 py-1 text-xs text-muted-foreground">
            <span>
              共 {total.toLocaleString()} 个包
              {/* FR-ROB-04：只取前 500 条，必须让用户知道这不是全部 */}
              {!loading &&
                !listError &&
                total > packages.length &&
                `（显示前 ${packages.length.toLocaleString()} 条，请细化搜索）`}
            </span>
            <button
              onClick={() => void load(query, view)}
              className="inline-flex items-center gap-1 rounded px-1 py-0.5 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:outline-none"
            >
              <RefreshCw className="h-3 w-3" /> 刷新
            </button>
          </div>

          {/* 口径未校验且有结果时，列表本身仍要带警示——
              否则用户会把版本比较的推断当成 apt 的事实。 */}
          {!loading && !listError && upgradableUncalibrated && packages.length > 0 && (
            <div
              role="alert"
              className="flex items-start gap-2 border-b bg-warning-subtle px-4 py-2 text-xs text-warning-subtle-foreground"
            >
              <AlertTriangle
                className="mt-0.5 h-3.5 w-3.5 shrink-0"
                aria-hidden="true"
              />
              <span className="min-w-0 flex-1">
                未能从 apt 校准可升级清单
                {calibration?.calibration_error
                  ? `（${calibration.calibration_error}）`
                  : ""}
                ，以下结果按版本号推断，可能偏多。
              </span>
            </div>
          )}

          <div
            ref={parentRef}
            role={listReady ? "listbox" : undefined}
            aria-label={listReady ? "软件包列表" : undefined}
            aria-activedescendant={
              listReady ? `pkg-option-${activeIndex}` : undefined
            }
            tabIndex={listReady ? 0 : -1}
            onKeyDown={onListKeyDown}
            className="group min-h-0 flex-1 overflow-auto outline-none focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:ring-inset"
          >
            {loading && (
              <div className="divide-y">
                {Array.from({ length: 10 }).map((_, i) => (
                  <div
                    key={i}
                    style={{ height: ROW_HEIGHT }}
                    className="flex flex-col justify-center gap-1.5 px-4"
                  >
                    <div className="h-3.5 w-1/3 rounded bg-muted" />
                    <div className="h-3 w-2/3 rounded bg-muted" />
                  </div>
                ))}
              </div>
            )}

            {!loading && listError && (
              <StatePanel
                tone="danger"
                icon={<AlertTriangle className="h-5 w-5" />}
                title="加载失败"
                description={listError}
                action={
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => void load(query, view)}
                  >
                    重试
                  </Button>
                }
              />
            )}

            {!loading && !listError && packages.length === 0 && (
              <StatePanel
                tone={upgradableUncalibrated ? "warning" : "neutral"}
                icon={
                  upgradableUncalibrated ? (
                    <AlertTriangle className="h-5 w-5" />
                  ) : (
                    <Search className="h-5 w-5" />
                  )
                }
                title={
                  upgradableUncalibrated
                    ? "可升级清单未能与 apt 对齐"
                    : "没有匹配的包"
                }
                description={
                  upgradableUncalibrated
                    ? `无法从 apt 获取可升级清单（${calibration?.calibration_error ?? "原因未知"}）。当前为空不代表系统没有更新，请先刷新软件源后重试。`
                    : query.trim()
                      ? `没有找到与“${query.trim()}”匹配的结果，换个关键词或切换视图试试。`
                      : "当前视图下没有包，切换到「全部」或刷新软件源索引。"
                }
              />
            )}

            {!loading && !listError && packages.length > 0 && (
              <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
                {rows.map((row) => {
                  const pkg = packages[row.index];
                  const isSelected = selected?.name === pkg.name;
                  return (
                    <div
                      key={row.key}
                      id={`pkg-option-${row.index}`}
                      role="option"
                      aria-selected={isSelected}
                      aria-posinset={row.index + 1}
                      aria-setsize={packages.length}
                      onClick={() => {
                        setActiveIndex(row.index);
                        // 鼠标点选后把焦点交还容器，后续可直接用方向键继续
                        parentRef.current?.focus({ preventScroll: true });
                        void select(pkg);
                      }}
                      className={cn(
                        "absolute left-0 top-0 flex w-full cursor-pointer items-center gap-3 border-b px-4",
                        isSelected ? "bg-accent" : "hover:bg-muted/60",
                        activeIndex === row.index &&
                          "group-focus-visible:ring-2 group-focus-visible:ring-ring/60 group-focus-visible:ring-inset"
                      )}
                      style={{
                        height: row.size,
                        transform: `translateY(${row.start}px)`,
                      }}
                    >
                      {/* 选中态不只靠底色：左侧主色条 + 名称加粗 */}
                      <span
                        aria-hidden="true"
                        className={cn(
                          "absolute inset-y-2 left-0 w-1 rounded-r-full",
                          isSelected ? "bg-primary" : "bg-transparent"
                        )}
                      />
                      <PackageIcon
                        name={pkg.name}
                        size={20}
                        installed={pkg.status !== "available"}
                      />
                      <div className="min-w-0 flex-1">
                        <div
                          className={cn(
                            "flex min-w-0 items-center gap-1.5 text-sm",
                            isSelected ? "font-semibold" : "font-medium"
                          )}
                        >
                          <span className="truncate">{pkg.name}</span>
                          {/* 锁定状态在列表行就能扫到，不必打开详情 */}
                          {pkg.extensions.hold && (
                            <Lock
                              aria-label="已锁定版本"
                              className="h-3.5 w-3.5 shrink-0 text-warning"
                            />
                          )}
                        </div>
                        <div className="truncate text-xs text-muted-foreground">
                          {pkg.version}
                          {pkg.summary ? ` · ${pkg.summary}` : ""}
                        </div>
                      </div>
                      <ExtensionBadges pkg={pkg} />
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
              ? "fixed inset-0 z-30 overflow-y-auto sm:static sm:z-auto sm:block sm:w-3/5 sm:rounded-xl sm:border sm:shadow-sm"
              : "hidden sm:block sm:w-3/5 sm:overflow-y-auto sm:rounded-xl sm:border sm:shadow-sm"
          )}
        >
          {!selected && (
            <StatePanel
              className="h-full"
              icon={<PackageGlyph className="h-5 w-5" />}
              title="选择一个包查看详情"
              description="左侧列表支持搜索与视图筛选，选中后会在这里显示版本、依赖与操作入口。"
            />
          )}

          {selected && (
            <div className="p-5 sm:p-6">
              {/* 窄屏全屏详情页的返回入口（桌面无意义） */}
              <div className="sticky top-0 z-10 -mx-5 -mt-5 mb-4 flex items-center border-b bg-card px-1 py-1 sm:hidden">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setSelected(null)}
                >
                  <ArrowLeft className="h-4 w-4" /> 返回列表
                </Button>
              </div>

              {/* 标题区：包名是页面上唯一的一级视觉主角 */}
              <div className="flex flex-wrap items-start gap-x-4 gap-y-3">
                <div className="flex min-w-0 flex-1 items-start gap-3">
                  <PackageIcon
                    name={selected.name}
                    size={32}
                    installed={selected.status !== "available"}
                    className="mt-0.5"
                  />
                  <div className="min-w-0">
                    <h2 className="text-2xl leading-tight font-semibold tracking-tight break-words">
                      {selected.name}
                    </h2>
                    <p className="mt-1.5 text-sm text-muted-foreground">
                      {detail?.entry.summary || selected.summary || "暂无简介"}
                    </p>
                  </div>
                </div>
                <div className="flex shrink-0 items-center gap-2">
                  {(selected.status === "installed" ||
                    selected.status === "upgradable") && (
                    <Button
                      variant="outline"
                      onClick={() => openFiles(selected.name)}
                    >
                      <FileSearch className="h-4 w-4" />
                      文件清单
                    </Button>
                  )}
                  {selected.status === "available" && (
                    <Button onClick={() => void startPreview("install")}>
                      安装
                    </Button>
                  )}
                  {selected.status === "upgradable" && (
                    <Button onClick={() => void startPreview("install")}>
                      升级
                    </Button>
                  )}
                  {selected.status === "installed" && (
                    <Button
                      variant="destructive"
                      onClick={() => void startPreview("remove")}
                    >
                      卸载
                    </Button>
                  )}
                </div>
              </div>

              <div className="mt-4 flex flex-wrap items-center gap-2">
                <StatusBadge status={selected.status} />
                <ExtensionBadges pkg={selected} />
                <Badge variant="outline">{selected.section || "未分类"}</Badge>
              </div>

              {detailLoading && (
                <div className="mt-6 space-y-3">
                  <div className="h-4 w-2/3 rounded bg-muted" />
                  <div className="h-4 w-1/2 rounded bg-muted" />
                  <div className="h-24 w-full rounded bg-muted" />
                </div>
              )}

              {detail && !detailLoading && (
                <div className="mt-6 space-y-6">
                  <section aria-labelledby="pkg-meta">
                    <h3
                      id="pkg-meta"
                      className="mb-2 text-xs font-medium text-muted-foreground"
                    >
                      包信息
                    </h3>
                    <dl className="grid grid-cols-1 items-start gap-x-8 gap-y-3 rounded-lg border p-4 text-sm sm:grid-cols-2">
                      <MetaItem label="可用版本" value={detail.entry.version} mono />
                      <MetaItem
                        label="已安装版本"
                        value={detail.entry.installed_version ?? "未安装"}
                        mono
                      />
                      <MetaItem
                        label="安装后大小（估）"
                        value={
                          detail.entry.size > 0
                            ? `约 ${formatBytes(detail.entry.size * 1024)}`
                            : "—"
                        }
                      />
                      <MetaItem label="分类" value={detail.entry.section || "—"} />
                      <MetaItem label="维护者" value={detail.maintainer ?? "—"} />
                      {detail.entry.extensions.candidate_suites.length > 0 && (
                        <MetaItem
                          label="候选来源"
                          value={detail.entry.extensions.candidate_suites.join(", ")}
                          mono
                        />
                      )}
                      {/* F3：锁定状态与操作入口放在同一个字段里，不再挤占标题行 */}
                      <div className="min-w-0">
                        <dt className="text-xs text-muted-foreground">版本锁定</dt>
                        <dd className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1.5">
                          <span className="inline-flex items-center gap-1.5">
                            {detail.extensions.hold === null ? (
                              <Circle
                                aria-hidden="true"
                                className="h-3.5 w-3.5 text-muted-foreground"
                              />
                            ) : detail.extensions.hold ? (
                              <Lock
                                aria-hidden="true"
                                className="h-3.5 w-3.5 text-warning"
                              />
                            ) : (
                              <LockOpen
                                aria-hidden="true"
                                className="h-3.5 w-3.5 text-muted-foreground"
                              />
                            )}
                            {detail.extensions.hold === null
                              ? "暂无法确认"
                              : detail.extensions.hold
                                ? "已锁定"
                                : "未锁定"}
                          </span>
                          {detail.extensions.hold !== null &&
                            (selected.status === "installed" ||
                              selected.status === "upgradable") && (
                              <Button
                                variant="outline"
                                size="sm"
                                className="h-7 px-2 text-xs"
                                disabled={holding}
                                onClick={() =>
                                  setHoldConfirm({
                                    name: selected.name,
                                    hold: !detail.extensions.hold,
                                  })
                                }
                              >
                                {holding ? (
                                  <Loader2
                                    aria-hidden="true"
                                    className="h-3.5 w-3.5 animate-spin"
                                  />
                                ) : detail.extensions.hold ? (
                                  <LockOpen
                                    aria-hidden="true"
                                    className="h-3.5 w-3.5"
                                  />
                                ) : (
                                  <Lock
                                    aria-hidden="true"
                                    className="h-3.5 w-3.5"
                                  />
                                )}
                                {detail.extensions.hold ? "解除" : "锁定"}
                              </Button>
                            )}
                        </dd>
                        <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                          {detail.extensions.hold === null
                            ? "apt 口径尚未校验，稍后刷新列表再试。"
                            : detail.extensions.hold
                              ? "apt 的普通升级会跳过此包。"
                              : selected.status === "installed" ||
                                  selected.status === "upgradable"
                                ? "锁定后 apt 的普通升级不会改动此包。"
                                : "仅已安装的包可以锁定版本。"}
                        </p>
                      </div>
                      {detail.homepage && (
                        <div className="sm:col-span-2">
                          <dt className="text-xs text-muted-foreground">主页</dt>
                          <dd className="mt-0.5 min-w-0">
                            <a
                              href={detail.homepage}
                              onClick={(e) => {
                                // WebKitGTK 不处理 target=_blank，统一交给后端 xdg-open
                                e.preventDefault();
                                void openExternal(detail.homepage!).catch(
                                  (err) =>
                                    toast.error(`无法打开链接：${String(err)}`)
                                );
                              }}
                              className="inline-flex max-w-full cursor-pointer items-center gap-1 break-all text-primary hover:underline"
                            >
                              <span className="truncate">{detail.homepage}</span>
                              <ExternalLink
                                className="h-3 w-3 shrink-0"
                                aria-hidden="true"
                              />
                            </a>
                          </dd>
                        </div>
                      )}
                    </dl>
                  </section>

                  <section aria-labelledby="pkg-desc">
                    <h3
                      id="pkg-desc"
                      className="mb-2 text-xs font-medium text-muted-foreground"
                    >
                      描述
                    </h3>
                    <p className="text-sm leading-relaxed whitespace-pre-wrap">
                      {detail.description ?? "—"}
                    </p>
                  </section>

                  <section aria-labelledby="pkg-depends">
                    <h3
                      id="pkg-depends"
                      className="mb-2 flex items-center gap-2 text-xs font-medium text-muted-foreground"
                    >
                      依赖
                      <span className="text-muted-foreground">
                        {detail.depends.length}
                      </span>
                    </h3>
                    <DependencyChips items={detail.depends} />
                  </section>

                  <section aria-labelledby="pkg-rdepends">
                    <h3
                      id="pkg-rdepends"
                      className="mb-2 flex items-center gap-2 text-xs font-medium text-muted-foreground"
                    >
                      反向依赖
                      <span className="text-muted-foreground">
                        {detail.reverse_depends.length}
                      </span>
                    </h3>
                    <DependencyChips items={detail.reverse_depends.slice(0, 20)} />
                    {detail.reverse_depends.length > 20 && (
                      <p className="mt-2 text-xs text-muted-foreground">
                        仅显示前 20 个，共 {detail.reverse_depends.length} 个反向依赖。
                      </p>
                    )}
                  </section>
                </div>
              )}

              {detailError && !detailLoading && (
                <div
                  role="alert"
                  className="mt-4 flex items-start gap-2 rounded-lg bg-danger-subtle p-3 text-sm text-danger-subtle-foreground"
                >
                  <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
                  <div className="min-w-0 space-y-2">
                    <p>详情加载失败：{detailError}</p>
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => void select(selected)}
                    >
                      重试
                    </Button>
                  </div>
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {/* UI-R5 / US-UIR-06：底部状态栏
          范围调整（2026-11-03）：连接/提权状态无后端数据源，本期不展示，
          只保留可验证的已安装数、当前视图数与索引状态，避免"装饰性绿灯"。 */}
      <footer className="flex h-8 shrink-0 items-center gap-4 border-t bg-card px-4 text-xs text-muted-foreground">
        <span>
          已安装{" "}
          <span className="tabular-nums text-foreground">
            {installedCount === null ? "—" : installedCount.toLocaleString()}
          </span>{" "}
          个
        </span>
        <span className="hidden sm:inline">
          当前视图{" "}
          <span className="tabular-nums text-foreground">
            {total.toLocaleString()}
          </span>{" "}
          个
        </span>
        {/* 状态不只靠颜色：圆点只作辅助，文字必须可读。
            口径未校准也算「异常」——不能点绿灯假装一切正常。 */}
        <span className="ml-auto flex items-center gap-1.5">
          <span
            aria-hidden="true"
            className={cn(
              "h-1.5 w-1.5 rounded-full",
              loading
                ? "bg-warning"
                : listError
                  ? "bg-destructive"
                  : upgradableUncalibrated
                    ? "bg-warning"
                    : "bg-success"
            )}
          />
          {loading
            ? "索引加载中"
            : listError
              ? "索引异常"
              : upgradableUncalibrated
                ? "可升级口径未校验"
                : "索引就绪"}
        </span>
        {/* 后台任务入口：面板关闭后仍可从这里重新打开（不自动弹窗打扰） */}
        {liveRun && !liveRunOpen && (
          <button
            onClick={() => setLiveRunOpen(true)}
            title="查看后台任务输出"
            className="flex min-w-0 items-center gap-1 rounded px-1 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:outline-none"
          >
            <span
              aria-hidden="true"
              className={cn(
                "h-1.5 w-1.5 shrink-0 rounded-full",
                liveRun.running
                  ? "bg-warning"
                  : liveRun.status === "failed"
                    ? "bg-destructive"
                    : liveRun.status === "cancelled"
                      ? "bg-warning-subtle-foreground"
                      : "bg-success"
              )}
            />
            <span className="max-w-48 truncate">
              {liveRun.running
                ? `${liveRun.title}执行中…`
                : `查看${liveRun.title}输出`}
            </span>
          </button>
        )}
        <button
          onClick={() => setActiveTab("history")}
          className="hidden items-center gap-1 rounded px-1 hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/60 focus-visible:outline-none sm:inline-flex"
        >
          <History className="h-3 w-3" /> 最近操作
        </button>
      </footer>

      </>
      )}

      {/* M6：历史标签页（FR-08，纯只读） */}
      {activeTab === "history" && (
        <div className="flex min-h-0 flex-1 flex-col bg-background">
          <div className="flex shrink-0 flex-wrap items-center gap-2 border-b bg-card px-4 py-2.5">
            <div className="flex items-center gap-2 text-xs text-muted-foreground">
              <History className="h-4 w-4" />
              <span>包管理操作历史（系统 apt 日志 + 本工具审计，只读）</span>
            </div>
            <Button
              variant="outline"
              size="sm"
              className="ml-auto"
              onClick={() => void loadHistory()}
              disabled={historyLoading}
            >
              <RefreshCw
                className={cn("h-3.5 w-3.5", historyLoading && "animate-spin")}
              />
              刷新
            </Button>
          </div>

          <div className="min-h-0 flex-1 overflow-auto p-3">
            {historyLoading && historyEntries === null && (
              <div className="overflow-hidden rounded-xl border bg-card shadow-sm">
                {Array.from({ length: 8 }).map((_, i) => (
                  <div key={i} className="flex h-11 items-center gap-4 border-b px-4 last:border-b-0">
                    <div className="h-3 w-20 rounded bg-muted" />
                    <div className="h-3 w-14 rounded bg-muted" />
                    <div className="h-3 w-40 rounded bg-muted" />
                  </div>
                ))}
              </div>
            )}

            {!historyLoading && historyError && (
              <div className="rounded-xl border bg-card shadow-sm">
                <StatePanel
                  tone="danger"
                  icon={<AlertTriangle className="h-5 w-5" />}
                  title="加载历史失败"
                  description={historyError}
                  action={
                    <Button variant="outline" size="sm" onClick={() => void loadHistory()}>
                      重试
                    </Button>
                  }
                />
              </div>
            )}

            {!historyLoading &&
              !historyError &&
              (historyEntries?.length ?? 0) === 0 && (
                <div className="rounded-xl border bg-card shadow-sm">
                  <StatePanel
                    icon={<History className="h-5 w-5" />}
                    title="暂无历史记录"
                    description="系统 apt 日志与本工具审计中都没有可展示的条目。执行一次安装或卸载后再回来查看。"
                  />
                </div>
              )}

            {historyEntries && historyEntries.length > 0 && (
              <div className="overflow-hidden rounded-xl border bg-card shadow-sm">
                <table className="w-full text-sm">
                  <thead className="sticky top-0 z-10 bg-muted text-left text-xs text-muted-foreground">
                    <tr>
                      <th className="w-32 px-4 py-2 font-medium">时间</th>
                      <th className="w-20 px-4 py-2 font-medium">操作</th>
                      <th className="px-4 py-2 font-medium">包 / 事务</th>
                      <th className="w-44 px-4 py-2 font-medium">版本</th>
                      <th className="w-28 px-4 py-2 font-medium">发起者</th>
                      <th className="w-20 px-4 py-2 font-medium">来源</th>
                    </tr>
                  </thead>
                  <tbody>
                    {historyEntries.map((h, i) => {
                      const time = splitHistoryTime(h.ts);
                      return (
                        <tr
                          key={i}
                          className="border-t transition-colors hover:bg-muted/40"
                        >
                          <td className="px-4 py-2 align-top whitespace-nowrap">
                            <div className="text-xs tabular-nums">{time.date}</div>
                            {time.time && (
                              <div className="text-xs tabular-nums text-muted-foreground">
                                {time.time}
                              </div>
                            )}
                          </td>
                          <td className="px-4 py-2 align-top">
                            <Badge variant={historyOpVariant(h.op)}>
                              {historyOpLabel[h.op] ?? h.op}
                            </Badge>
                          </td>
                          <td
                            className="max-w-0 truncate px-4 py-2 align-top font-mono text-xs"
                            title={h.pkg}
                          >
                            {h.pkg}
                          </td>
                          <td
                            className="px-4 py-2 align-top text-xs text-muted-foreground"
                            title={h.version}
                          >
                            <span className="line-clamp-2 break-all">
                              {h.version || "—"}
                            </span>
                          </td>
                          <td
                            className="max-w-0 truncate px-4 py-2 align-top text-xs"
                            title={h.actor}
                          >
                            {h.actor || "—"}
                          </td>
                          <td className="px-4 py-2 align-top">
                            <Badge
                              variant={h.source === "audit" ? "info" : "available"}
                            >
                              {historySourceLabel[h.source] ?? h.source}
                            </Badge>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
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
        onClose={closePreview}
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

      {/* F3：锁定/解除锁定确认（单包，不提供批量入口） */}
      <AlertDialog
        open={holdConfirm !== null}
        onOpenChange={(open) => {
          if (!open) setHoldConfirm(null);
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {holdConfirm?.hold ? "锁定版本" : "解除锁定"}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {holdConfirm?.hold
                ? `锁定后 apt 的普通升级不会改动「${holdConfirm.name}」，之后可以随时解除。`
                : `解除后「${holdConfirm?.name}」会重新参与 apt 的升级。`}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>取消</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                const target = holdConfirm;
                setHoldConfirm(null);
                if (target) void doSetHold(target.name, target.hold);
              }}
            >
              继续
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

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

/** 历史动作的徽章色调：删除类=危险，安装/升级=成功，其余（update/clean/downgrade）中性 */
function historyOpVariant(op: string): "destructive" | "success" | "available" {
  if (opDanger(op)) return "destructive";
  if (op === "install" || op === "upgrade") return "success";
  return "available";
}

/** 顶部标签按钮（M6）：下划线指示器 + 主色文字，选中态不依赖背景色 */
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
      aria-current={active ? "page" : undefined}
      // 窄屏只留图标：文字隐藏后，可访问名称必须由 aria-label 提供
      aria-label={label}
      title={label}
      className={cn(
        "relative flex items-center gap-1.5 px-2 text-sm font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring/60 sm:px-3",
        active
          ? "text-primary"
          : "text-muted-foreground hover:text-foreground"
      )}
    >
      {icon}
      <span className="hidden sm:inline">{label}</span>
      <span
        aria-hidden="true"
        className={cn(
          "absolute inset-x-2 -bottom-px h-0.5 rounded-full",
          active ? "bg-primary" : "bg-transparent"
        )}
      />
    </button>
  );
}

/** 详情页元信息项：小号标签 + 正常字号值 */
function MetaItem({
  label,
  value,
  mono,
}: {
  label: string;
  value: string;
  mono?: boolean;
}) {
  return (
    <div className="min-w-0">
      <dt className="text-xs text-muted-foreground">{label}</dt>
      <dd
        className={cn(
          "mt-0.5 break-words",
          mono && "font-mono text-xs text-foreground"
        )}
      >
        {value}
      </dd>
    </div>
  );
}

/** 依赖/反向依赖 chip 列表 */
function DependencyChips({ items }: { items: string[] }) {
  if (items.length === 0) {
    return <p className="text-sm text-muted-foreground">无</p>;
  }
  return (
    <div className="flex flex-wrap gap-1.5">
      {items.map((item) => (
        <span
          key={item}
          title={item}
          className="max-w-full truncate rounded-md bg-muted px-2 py-0.5 font-mono text-xs text-secondary-foreground"
        >
          {item}
        </span>
      ))}
    </div>
  );
}

/** 空态 / 加载失败 / 无结果共用的提示块：图标 + 一句话 + 可选的下一步 */
function StatePanel({
  icon,
  title,
  description,
  action,
  tone = "neutral",
  className,
}: {
  icon: ReactNode;
  title: string;
  description?: string;
  action?: ReactNode;
  tone?: "neutral" | "warning" | "danger";
  className?: string;
}) {
  return (
    <div
      role={tone === "neutral" ? "status" : "alert"}
      className={cn(
        "flex flex-col items-center justify-center gap-2 px-6 py-12 text-center",
        className
      )}
    >
      <span
        aria-hidden="true"
        className={cn(
          "flex h-10 w-10 items-center justify-center rounded-full",
          tone === "danger"
            ? "bg-danger-subtle text-danger-subtle-foreground"
            : tone === "warning"
              ? "bg-warning-subtle text-warning-subtle-foreground"
              : "bg-muted text-muted-foreground"
        )}
      >
        {icon}
      </span>
      <p className="text-sm font-medium">{title}</p>
      {description && (
        <p className="max-w-sm text-xs leading-relaxed text-muted-foreground">
          {description}
        </p>
      )}
      {action && <div className="mt-1">{action}</div>}
    </div>
  );
}

/** 历史时间戳拆成日期 / 时间两行，兼容 ISO 与 history.log 的 `YYYY-MM-DD HH:MM:SS` */
function splitHistoryTime(ts: string): { date: string; time: string } {
  const matched = ts.trim().match(/^(\d{4}-\d{2}-\d{2})[T\s]+(\d{2}:\d{2}:\d{2})/);
  if (matched) return { date: matched[1], time: matched[2] };
  return { date: ts, time: "" };
}
