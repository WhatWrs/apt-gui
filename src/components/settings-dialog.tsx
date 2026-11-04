// 设置面板（UI-R3 / US-UIR-02）
//
// 完整设置面板 + 后端持久化（settings.rs）。本期仅含「默认视图」偏好。
// 范围约束 C3：偏好只影响初始视图，不改变视图集合（三视图 Segmented 固定）。

import { useState } from "react";
import { Loader2 } from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import type { AppSettings, ViewFilter } from "@/types";

/// 三视图选项（对齐 header 的 Segmented）
const VIEW_OPTIONS: { value: ViewFilter; label: string; desc: string }[] = [
  { value: "all", label: "全部", desc: "列出所有可用与已安装的包" },
  { value: "installed", label: "已安装", desc: "仅列出已安装的包" },
  { value: "upgradable", label: "可升级", desc: "仅列出有待升级的包" },
];

interface SettingsDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  settings: AppSettings;
  onSave: (settings: AppSettings) => Promise<void>;
}

export function SettingsDialog({
  open,
  onOpenChange,
  settings,
  onSave,
}: SettingsDialogProps) {
  // 本地草稿：打开时由父传入初始值，保存成功后同步；保存失败保留草稿供重试
  const [draft, setDraft] = useState<ViewFilter>(settings.default_view);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  const handleOpenChange = (next: boolean) => {
    if (next) {
      // 重新打开时以当前持久化值为准
      setDraft(settings.default_view);
      setSaveError(null);
    }
    onOpenChange(next);
  };

  const handleSave = async () => {
    setSaving(true);
    setSaveError(null);
    try {
      await onSave({ default_view: draft });
      onOpenChange(false);
    } catch (e) {
      setSaveError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>设置</DialogTitle>
          <DialogDescription>
            自定义本工具的界面偏好。设置会持久化到本地，下次启动按你的偏好生效。
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-3">
          <div className="text-sm font-medium text-muted-foreground">默认视图</div>
          {/* 原生 radio + label：键盘方向键、读屏语义都由浏览器负责 */}
          <div
            role="radiogroup"
            aria-label="默认视图"
            className="flex flex-col gap-2"
          >
            {VIEW_OPTIONS.map((opt) => {
              const checked = draft === opt.value;
              return (
                <label
                  key={opt.value}
                  className={cn(
                    "flex cursor-pointer items-start gap-3 rounded-lg border px-3 py-2.5 transition-colors",
                    checked
                      ? "border-primary bg-accent"
                      : "border-border hover:bg-muted/60"
                  )}
                >
                  <input
                    type="radio"
                    name="default-view"
                    value={opt.value}
                    checked={checked}
                    onChange={() => setDraft(opt.value)}
                    className="mt-0.5 h-4 w-4 shrink-0 accent-primary"
                  />
                  <span className="min-w-0">
                    <span className="block text-sm font-medium">{opt.label}</span>
                    <span className="block text-xs text-muted-foreground">
                      {opt.desc}
                    </span>
                  </span>
                </label>
              );
            })}
          </div>

          <p className="text-xs leading-relaxed text-muted-foreground">
            偏好仅决定启动时的默认视图，不影响顶部三视图切换。隐私：本地偏好文件仅存
            UI 设置，不含任何凭据或遥测数据。
          </p>
          {saveError && (
            <p className="rounded-lg bg-danger-subtle p-2.5 text-sm text-danger-subtle-foreground">
              保存失败：{saveError}
            </p>
          )}
        </div>

        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)} disabled={saving}>
            取消
          </Button>
          <Button onClick={() => void handleSave()} disabled={saving}>
            {saving && <Loader2 className="mr-1 h-4 w-4 animate-spin" />}
            保存
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}