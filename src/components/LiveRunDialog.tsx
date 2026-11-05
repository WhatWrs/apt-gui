// 实时输出面板（UI-R1 从 App.tsx 抽离，纯展示）
//
// 状态由父组件持有，本组件只负责渲染 + 转发交互 + 内部自动滚动。
// 行数据经父组件监听的 txn://output 事件流持续追加。
//
// UI-R5 / US-UIR-05b：运行期提供「取消执行」，与「关闭面板（后台继续）」
// 是两个明确区分的动作（约束 C6：关面板不得暗示已取消）。

import { useEffect, useRef, useState } from "react";
import {
  Terminal,
  Loader2,
  CheckCircle2,
  XCircle,
  CircleSlash,
  Square,
  OctagonX,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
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

export interface LiveRunState {
  title: string;
  lines: string[];
  /** 是否曾丢弃过早输出（FR-ROB-05：面板有行数上限） */
  linesTruncated?: boolean;
  running: boolean;
  status: "running" | "done" | "cancelled" | "failed";
  /** 本次执行的唯一 id（US-UIR-05b）：取消请求必须带它，防止误伤下一次执行 */
  runId: string;
  /**
   * 取消是否需要二次确认。
   * 包操作（install/remove/purge/upgrade/dist-upgrade/autoremove）会留下中间状态，
   * 需确认；update/clean 风险低，直接中断。
   */
  cancelNeedsConfirm: boolean;
}

interface LiveRunDialogProps {
  liveRun: LiveRunState | null;
  /** 面板是否可见；关闭只隐藏，不丢弃 liveRun（后台任务可重新打开） */
  open: boolean;
  onClose: () => void;
  /** 请求中断当前执行；返回 false 表示尚未可中断，按钮恢复可用 */
  onCancel: () => Promise<boolean>;
  /** 已发出中断请求、等待 apt/dpkg 退出 */
  cancelling: boolean;
}

export function LiveRunDialog({
  liveRun,
  open,
  onClose,
  onCancel,
  cancelling,
}: LiveRunDialogProps) {
  const liveRef = useRef<HTMLDivElement>(null);
  const [confirmOpen, setConfirmOpen] = useState(false);
  // 已经为本轮执行发过中断请求：按钮置灰，避免重复投递（第二轮请求没有意义）
  const [requested, setRequested] = useState(false);

  // 是否「贴底」：用户向上回看时不抢滚动，滚回底部后恢复自动跟随（FR-ROB-05）
  const stickToBottomRef = useRef(true);
  const handleScroll = () => {
    const el = liveRef.current;
    if (!el) return;
    stickToBottomRef.current =
      el.scrollHeight - el.scrollTop - el.clientHeight < 24;
  };

  // 面板新增行时，仅在用户本来就贴底时才跟随
  useEffect(() => {
    if (stickToBottomRef.current && liveRef.current) {
      liveRef.current.scrollTop = liveRef.current.scrollHeight;
    }
  }, [liveRun?.lines]);

  // 重新打开面板时回到最新输出
  useEffect(() => {
    if (open && liveRef.current) {
      stickToBottomRef.current = true;
      liveRef.current.scrollTop = liveRef.current.scrollHeight;
    }
  }, [open]);

  // 面板关闭时收起确认框，避免残留到下一次执行
  useEffect(() => {
    if (!open) setConfirmOpen(false);
  }, [open]);

  // 换了一轮执行（runId 变化）或执行结束，重置「已请求中断」
  useEffect(() => {
    setRequested(false);
  }, [liveRun?.runId]);
  useEffect(() => {
    if (!liveRun?.running) setRequested(false);
  }, [liveRun?.running]);

  const requestCancel = async () => {
    setRequested(true);
    const delivered = await onCancel();
    // 未投递成功（执行还没进入可中断阶段）：恢复按钮，让用户能重试
    if (!delivered) setRequested(false);
  };

  const handleCancelClick = () => {
    if (liveRun?.cancelNeedsConfirm) {
      setConfirmOpen(true);
    } else {
      void requestCancel();
    }
  };

  return (
    <>
      <Dialog
        open={open && liveRun !== null}
        onOpenChange={(o) => !o && onClose()}
      >
        <DialogContent className="sm:max-w-2xl">
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2">
              <Terminal className="h-4 w-4" />
              {liveRun?.title}
              {liveRun?.running && (
                <Loader2 className="ml-1 h-4 w-4 animate-spin text-muted-foreground" />
              )}
            </DialogTitle>
            <DialogDescription>
              {liveRun?.running
                ? "正在提权执行，输出逐行显示…关闭面板不会中断操作，任务将继续在后台运行。"
                : liveRun?.status === "done"
                  ? "操作已完成。"
                  : liveRun?.status === "cancelled"
                    ? "已按请求中断，apt/dpkg 已停止。请确认系统状态。"
                    : "操作失败。请查看输出定位原因。"}
            </DialogDescription>
          </DialogHeader>

          {/* 终端面板：全局唯一深色面，用 token 收敛，头部显示输出状态与行数 */}
          <div className="overflow-hidden rounded-lg border">
            <div className="flex items-center justify-between gap-2 bg-muted px-3 py-1.5 text-xs text-muted-foreground">
              <span className="flex items-center gap-1.5">
                <Terminal className="h-3 w-3" aria-hidden="true" /> 执行输出
              </span>
              <span className="flex items-center gap-1.5">
                {liveRun?.running && (
                  <span
                    aria-hidden="true"
                    className="h-1.5 w-1.5 animate-pulse rounded-full bg-warning"
                  />
                )}
                {liveRun?.running ? "执行中" : "已结束"} ·{" "}
                <span
                  className="tabular-nums"
                  title={
                    liveRun?.linesTruncated
                      ? "较早的输出已省略，仅保留最近的行"
                      : undefined
                  }
                >
                  {(liveRun?.lines.length ?? 0).toLocaleString()} 行
                  {liveRun?.linesTruncated ? "（较早已省略）" : ""}
                </span>
              </span>
            </div>
            <div
              ref={liveRef}
              onScroll={handleScroll}
              className="h-64 overflow-y-auto bg-terminal p-3 font-mono text-xs leading-relaxed text-terminal-foreground"
            >
              {liveRun?.linesTruncated && (
                <div className="mb-1 border-b border-terminal-foreground/20 pb-1 text-terminal-foreground/60">
                  [较早输出已省略，仅保留最近 ${
                    liveRun.lines.length.toLocaleString()
                  } 行]
                </div>
              )}
              {liveRun && liveRun.lines.length === 0 && liveRun.running ? (
                <span className="text-terminal-foreground/60">
                  等待授权并执行…
                </span>
              ) : (
                (liveRun?.lines ?? []).map((line, i) => (
                  <div
                    key={i}
                    className={
                      line.startsWith("[stderr]")
                        ? "whitespace-pre-wrap break-all text-terminal-foreground/60"
                        : "whitespace-pre-wrap break-all"
                    }
                  >
                    {line}
                  </div>
                ))
              )}
            </div>
          </div>

          <DialogFooter>
            {liveRun?.status === "done" && (
              <span className="mr-auto flex items-center gap-1 text-sm text-success">
                <CheckCircle2 className="h-4 w-4" aria-hidden="true" /> 完成
              </span>
            )}
            {liveRun?.status === "cancelled" && (
              <span className="mr-auto flex items-center gap-1 text-sm text-warning-subtle-foreground">
                <CircleSlash className="h-4 w-4" aria-hidden="true" /> 已中断
              </span>
            )}
            {liveRun?.status === "failed" && (
              <span className="mr-auto flex items-center gap-1 text-sm text-destructive">
                <XCircle className="h-4 w-4" aria-hidden="true" /> 失败
              </span>
            )}
            {liveRun?.running ? (
              <>
                {/* 次级危险动作：请求中断。与「关闭面板」严格区分（C6）。 */}
                <Button
                  variant="destructive"
                  onClick={handleCancelClick}
                  disabled={cancelling || requested}
                  title="请求 apt/dpkg 中断执行"
                >
                  {cancelling || requested ? (
                    <>
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      {cancelling ? "正在发送中断请求…" : "已请求中断，等待退出…"}
                    </>
                  ) : (
                    <>
                      <OctagonX className="h-3.5 w-3.5" />
                      取消执行
                    </>
                  )}
                </Button>
                {/* 面板关闭只是「收起」，不影响后台任务，故作为默认动作 */}
                <Button onClick={onClose} title="关闭面板；操作仍在后台进行">
                  <Square className="h-3.5 w-3.5" />
                  关闭面板（后台继续）
                </Button>
              </>
            ) : (
              <Button onClick={onClose}>关闭</Button>
            )}
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 包操作中断有中间状态风险：二次确认，文案不承诺「安全回滚」 */}
      <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>确定要中断这次操作吗？</AlertDialogTitle>
            <AlertDialogDescription>
              中断包安装/卸载可能让系统停留在“已解包但未配置”的中间状态。
              我们会向 apt/dpkg 发送 SIGTERM（不会强杀），请求被接受后仍可能需要几十秒收尾。
              中断完成后会自动检查受损包，并给出修复命令。
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>继续执行</AlertDialogCancel>
            <AlertDialogAction
              className="bg-destructive text-destructive-foreground hover:bg-destructive-hover"
              onClick={() => {
                setConfirmOpen(false);
                void requestCancel();
              }}
            >
              请求中断
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  );
}
