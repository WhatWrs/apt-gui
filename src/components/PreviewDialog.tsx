// 变更预览弹窗（UI-R1 从 App.tsx 抽离，纯展示）
//
// 状态由父组件持有，本组件只负责渲染 + 转发交互。不含业务逻辑。

import { useState } from "react";
import { Loader2, XCircle, Copy, Check, AlertTriangle } from "lucide-react";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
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
import { formatBytes, formatDelta } from "@/lib/format";
import { copyToClipboard } from "@/lib/clipboard";
import {
  changeActionLabel,
  changeActionTone,
  txnOpDanger,
} from "@/types";
import type { Transaction, TxnOp } from "@/types";

/** 本次预览的对象：标题只读它，不读可变的「当前选中包」 */
export type PreviewSubject =
  | { kind: "package"; name: string }
  | { kind: "system" };

export interface PreviewState {
  op: TxnOp;
  /** 操作中文标签（安装/升级/卸载） */
  label: string;
  /** 高风险操作（dist-upgrade）需二次确认 */
  highRisk: boolean;
  txn: Transaction | null;
  /** 发起这次预览时锁定的对象（FR-ROB-01） */
  subject: PreviewSubject;
}

interface PreviewDialogProps {
  preview: PreviewState | null;
  loading: boolean;
  error: string | null;
  applying: boolean;
  /** 高风险操作（dist-upgrade）二次确认是否已点过 */
  riskConfirmed: boolean;
  onClose: () => void;
  /** 点击主要按钮（含高风险二次确认判定，逻辑由父组件或本组件判定） */
  onPrimaryClick: () => void;
}

export function PreviewDialog({
  preview,
  loading,
  error,
  applying,
  riskConfirmed,
  onClose,
  onPrimaryClick,
}: PreviewDialogProps) {
  const txn = preview?.txn ?? null;
  const subject = preview?.subject ?? null;
  // UI-R4 / US-UIR-04：等效命令复制后的短暂「已复制」态
  const [copied, setCopied] = useState(false);

  // UI-R4 / US-UIR-04：一键复制等效命令（AC-FR12-01）
  const handleCopyCmd = async () => {
    if (!txn?.equivalent_cmd) return;
    const ok = await copyToClipboard(txn.equivalent_cmd);
    if (ok) {
      setCopied(true);
      toast.success("等效命令已复制到剪贴板");
      setTimeout(() => setCopied(false), 1500);
    } else {
      toast.error("复制失败，请手动选择复制");
    }
  };

  return (
    <Dialog open={preview !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>变更预览</DialogTitle>
          <DialogDescription>
            {subject?.kind === "package" ? (
              <>
                即将对 <span className="font-medium">{subject.name}</span> 执行
              </>
            ) : (
              <>即将执行</>
            )}
            <span
              className={cn(
                "font-medium",
                preview && (txnOpDanger.has(preview.op) || preview.highRisk)
                  ? "text-destructive"
                  : "text-success"
              )}
            >
              {preview?.label ?? "操作"}
            </span>
          </DialogDescription>
        </DialogHeader>

        {/* 高风险操作在整个弹窗期间持续可见，不只靠按钮文案 */}
        {preview?.highRisk && (
          <div className="flex items-start gap-2 rounded-lg bg-warning-subtle p-3 text-sm text-warning-subtle-foreground">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
            <span>
              高风险操作：深度升级会为解决依赖而新增或移除软件包。
              请先确认变更清单，再连续点击两次确认按钮执行。
            </span>
          </div>
        )}

        {loading && (
          <div className="flex items-center gap-2 py-6 text-sm text-muted-foreground">
            <Loader2 className="h-4 w-4 animate-spin" />
            <span>
              正在计算
              {preview?.label ?? "操作"}
              {subject?.kind === "package" ? `「${subject.name}」` : ""}
              的依赖关系…
            </span>
            <span className="text-xs opacity-70">（apt 计算依赖树，通常需数秒）</span>
          </div>
        )}

        {error && !loading && (
          <div className="flex items-start gap-2 rounded-lg bg-danger-subtle p-3 text-sm text-danger-subtle-foreground">
            <XCircle className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
            <span>{error}</span>
          </div>
        )}

        {txn && !loading && !error && txn.changes.length === 0 && (
          <div className="rounded-lg bg-muted px-4 py-3 text-sm text-muted-foreground">
            没有需要执行的变更——这个包可能已是最新版本，或卸载会牵连系统关键组件。
            无需确认操作。
          </div>
        )}

        {txn && !loading && txn.changes.length > 0 && (
          <div className="space-y-4">
            {/* 变更清单 */}
            <div className="max-h-64 overflow-auto rounded-lg border">
              {/* 固定布局 + 定宽列：包名再长也只在自己列内折行，动作列不会被压成竖排 */}
              <table className="w-full table-fixed text-sm">
                <colgroup>
                  <col />
                  <col className="w-20" />
                  <col className="w-40" />
                </colgroup>
                <thead className="sticky top-0 bg-muted text-left text-xs text-muted-foreground">
                  <tr>
                    <th className="px-3 py-2 font-medium">包</th>
                    <th className="px-3 py-2 font-medium whitespace-nowrap">动作</th>
                    <th className="px-3 py-2 font-medium">版本</th>
                  </tr>
                </thead>
                <tbody>
                  {txn.changes.map((c, i) => (
                    <tr
                      key={i}
                      className={cn("border-t", c.essential && "bg-danger-subtle")}
                    >
                      <td className="px-3 py-2 font-mono text-xs">
                        <span className="inline-flex flex-wrap items-center gap-1.5">
                          <span className="break-all">{c.pkg}</span>
                          {c.essential && (
                            <Badge variant="destructive">系统必需</Badge>
                          )}
                        </span>
                      </td>
                      <td className="px-3 py-2 whitespace-nowrap">
                        <span
                          className={cn("text-xs font-medium", changeActionTone[c.action])}
                        >
                          {changeActionLabel[c.action] ?? c.action}
                        </span>
                      </td>
                      <td className="px-3 py-2 text-xs break-all text-muted-foreground">
                        {c.from_ver ? `${c.from_ver} → ${c.to_ver ?? "?"}` : (c.to_ver ?? "—")}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            {/* 体积信息：未知值必须显式标注，不得把 0 当成事实 */}
            <div className="flex flex-wrap gap-x-4 gap-y-1 text-xs text-muted-foreground">
              <span>
                预计下载：
                {txn.download_known
                  ? txn.download_bytes > 0
                    ? formatBytes(txn.download_bytes)
                    : "无需下载"
                  : "未知"}
              </span>
              <span>
                预计磁盘变化：
                {txn.disk_known ? formatDelta(txn.net_disk_delta) : "未知"}
              </span>
              <span>共 {txn.changes.length} 项变更</span>
            </div>
            {txn.changes.length > 0 && (
              <p className="text-xs text-muted-foreground">
                大小为估算值，未扣除本地缓存；实际以下载与安装过程为准。
              </p>
            )}

            {txn.has_essential_removal && (
              <div className="rounded-lg bg-danger-subtle px-3 py-3 text-sm text-danger-subtle-foreground">
                <div className="flex items-center gap-2 font-semibold">
                  <XCircle className="h-4 w-4 shrink-0" aria-hidden="true" />
                  此操作将卸载系统必需包（Essential），可能导致系统无法启动。
                </div>
                <p className="mt-1">
                  出于安全考虑，本图形界面不允许卸载系统必需包。
                  请取消此操作。如确有特殊需要，请改用命令行
                  <code className="mx-1 rounded bg-card px-1 py-0.5 font-mono text-xs">
                    sudo apt remove --allow-remove-essential
                  </code>
                  并自行承担后果。
                </p>
              </div>
            )}

            {txn.equivalent_cmd && (
              <div>
                <div className="mb-1 text-xs font-medium text-muted-foreground">
                  等效命令（可复制）
                </div>
                <div className="flex items-start gap-2">
                  <code className="min-w-0 flex-1 overflow-x-auto rounded-lg bg-muted px-3 py-2 font-mono text-xs">
                    {txn.equivalent_cmd}
                  </code>
                  {/* UI-R4 / US-UIR-04：一键复制完整 apt 命令行 */}
                  <Button
                    variant="outline"
                    size="icon-sm"
                    onClick={() => void handleCopyCmd()}
                    title="复制等效命令"
                    aria-label="复制等效命令"
                  >
                    {copied ? (
                      <Check className="h-3.5 w-3.5 text-success" />
                    ) : (
                      <Copy className="h-3.5 w-3.5" />
                    )}
                  </Button>
                </div>
              </div>
            )}
          </div>
        )}

        {/* 二次确认时整条 action bar 进入警示态，不只是按钮文案变化 */}
        <DialogFooter
          className={cn(
            preview?.highRisk && !riskConfirmed && "bg-warning-subtle"
          )}
        >
          <Button variant="outline" onClick={onClose} disabled={applying}>
            取消
          </Button>
          <Button
            variant={
              preview && (txnOpDanger.has(preview.op) || preview.highRisk)
                ? "destructive-solid"
                : "default"
            }
            onClick={onPrimaryClick}
            disabled={
              !txn ||
              applying ||
              loading ||
              txn.changes.length === 0 ||
              txn.has_essential_removal
            }
          >
            {applying ? (
              <>
                <Loader2 className="h-4 w-4 animate-spin" /> 执行中…
              </>
            ) : txn?.has_essential_removal ? (
              "已阻止（系统必需包）"
            ) : preview?.highRisk && !riskConfirmed ? (
              <>
                <AlertTriangle className="h-4 w-4" />
                再次点击确认{preview?.label ?? "操作"}
              </>
            ) : (
              `确认${preview?.label ?? "操作"}`
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}