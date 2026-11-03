// 实时输出面板（UI-R1 从 App.tsx 抽离，纯展示）
//
// 状态由父组件持有，本组件只负责渲染 + 转发交互 + 内部自动滚动。
// 行数据经父组件监听的 txn://output 事件流持续追加。

import { useEffect, useRef } from "react";
import { Terminal, Loader2, CheckCircle2, XCircle, Square } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

export interface LiveRunState {
  title: string;
  lines: string[];
  running: boolean;
  status: "running" | "done" | "failed";
}

interface LiveRunDialogProps {
  liveRun: LiveRunState | null;
  /** 面板是否可见；关闭只隐藏，不丢弃 liveRun（后台任务可重新打开） */
  open: boolean;
  onClose: () => void;
}

export function LiveRunDialog({ liveRun, open, onClose }: LiveRunDialogProps) {
  const liveRef = useRef<HTMLDivElement>(null);

  // 面板新增行时自动滚动到底部
  useEffect(() => {
    if (liveRef.current) {
      liveRef.current.scrollTop = liveRef.current.scrollHeight;
    }
  }, [liveRun?.lines]);

  return (
    <Dialog open={open && liveRun !== null} onOpenChange={(o) => !o && onClose()}>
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
                : "操作失败。请查看输出定位原因。"}
          </DialogDescription>
        </DialogHeader>

        <div
          ref={liveRef}
          className="h-64 overflow-y-auto rounded bg-neutral-900 p-3 font-mono text-xs leading-relaxed text-neutral-100"
        >
          {liveRun && liveRun.lines.length === 0 && liveRun.running ? (
            <span className="text-neutral-400">等待授权并执行…</span>
          ) : (
            (liveRun?.lines ?? []).map((line, i) => (
              <div key={i} className="whitespace-pre-wrap break-all">
                {line}
              </div>
            ))
          )}
        </div>

        <DialogFooter>
          {liveRun?.status === "done" && (
            <span className="mr-auto flex items-center gap-1 text-sm text-green-700">
              <CheckCircle2 className="h-4 w-4" /> 完成
            </span>
          )}
          {liveRun?.status === "failed" && (
            <span className="mr-auto flex items-center gap-1 text-sm text-red-700">
              <XCircle className="h-4 w-4" /> 失败
            </span>
          )}
          {liveRun?.running ? (
            // UI-R4 / US-UIR-05a：本期只做「关闭面板」语义，真实中断留 05b。
            // 文案遵守约束 C6：必须如实说明操作仍在后台进行，不得暗示已取消。
            <Button
              variant="outline"
              onClick={onClose}
              title="关闭面板；操作仍在后台进行"
            >
              <Square className="mr-1.5 h-3.5 w-3.5" />
              关闭面板（后台继续）
            </Button>
          ) : (
            <Button variant="outline" onClick={onClose}>
              关闭
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}