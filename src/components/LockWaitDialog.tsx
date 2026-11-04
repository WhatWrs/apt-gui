// Busy/LockHeld 等待-取消对话框（UI-R1 从 App.tsx 抽离，纯展示）
//
// FLOW-02：写操作被本工具另一操作（busy）或外部进程（lockheld）拦截时弹出。
// 「等待后重试」由父组件注入 retry 回调（轮询重调原操作，无上限，手动取消）。

import { Lock, RefreshCw } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

export interface LockWaitState {
  kind: "busy" | "lockheld";
  holder?: string;
  message: string;
  /** 「等待重试」：重新调用原操作（内部轮询重试，无上限，手动取消） */
  retry: () => void;
}

interface LockWaitDialogProps {
  lockWait: LockWaitState | null;
  onClose: () => void;
  onRetry: () => void;
}

export function LockWaitDialog({ lockWait, onClose, onRetry }: LockWaitDialogProps) {
  return (
    <Dialog open={lockWait !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <span className="mb-1 flex h-10 w-10 items-center justify-center rounded-full bg-warning-subtle text-warning-subtle-foreground">
            <Lock className="h-5 w-5" aria-hidden="true" />
          </span>
          <DialogTitle>
            {lockWait?.kind === "lockheld"
              ? "系统包管理锁被占用"
              : "另一操作正在进行"}
          </DialogTitle>
          <DialogDescription>
            {lockWait?.message}
            {lockWait?.kind === "lockheld" && lockWait.holder && (
              <span
                className="mt-2 block rounded-md bg-muted px-2 py-1 break-all font-mono text-xs text-foreground"
                title="占用进程"
              >
                {lockWait.holder}
              </span>
            )}
          </DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            取消操作
          </Button>
          <Button onClick={onRetry}>
            <RefreshCw className="mr-1 h-4 w-4" />
            等待后重试
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}