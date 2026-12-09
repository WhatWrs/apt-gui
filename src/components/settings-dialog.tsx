// 设置面板（UI-R3 / US-UIR-02）
//
// 完整设置面板 + 后端持久化（settings.rs）：默认视图 + F4 授权保持时长。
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
  // 草稿：null 表示「本次打开还没改过」，显示值直接读父组件的持久化值。
  // 组件在应用启动时就已挂载，useState 的初始值只会取一次；用派生值可保证
  // 每次打开的首帧就是正确选项，不需要在打开时写状态。
  const [draft, setDraft] = useState<AppSettings | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  // 草稿整体基于当前持久化值派生，任何一项改动都只覆盖对应字段。
  const draftSettings = draft ?? settings;
  const value = draftSettings.default_view;
  const keepMinutes = draftSettings.auth_keep_minutes;

  // 所有关闭路径（取消 / Esc / 遮罩 / 保存成功）统一清理草稿
  const closeDialog = () => {
    setDraft(null);
    setSaveError(null);
    onOpenChange(false);
  };

  const handleOpenChange = (next: boolean) => {
    // 保存进行中不允许 Esc / 遮罩 / × 关闭：否则请求失败的错误会落在
    // 已经关闭的弹窗里，下次打开时变成一条无归属的报错。
    if (!next && saving) return;
    if (!next) {
      setDraft(null);
      setSaveError(null);
    }
    onOpenChange(next);
  };

  const handleSave = async () => {
    setSaving(true);
    setSaveError(null);
    try {
      await onSave({
        default_view: value,
        auth_keep_minutes: keepMinutes,
        default_theme: draftSettings.default_theme,
      });
      closeDialog();
    } catch (e) {
      setSaveError(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent
        className="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-md"
        // WebKitGTK 下本弹窗曾出现整框闪动：保留关闭遮罩模糊的处理。
        blurredOverlay={false}
      >
        <DialogHeader>
          <DialogTitle>设置</DialogTitle>
          <DialogDescription>
            自定义本工具的界面偏好。设置会持久化到本地，下次启动按你的偏好生效。
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-6">
          <section className="space-y-2.5">
            <div>
              <h3 className="text-sm font-medium">默认视图</h3>
              <p className="mt-0.5 text-xs text-muted-foreground">
                启动时列表默认展示哪一类包。
              </p>
            </div>
            {/* 原生 radio + label：键盘方向键、读屏语义都由浏览器负责 */}
            <div
              role="radiogroup"
              aria-label="默认视图"
              className="flex flex-col gap-2"
            >
              {VIEW_OPTIONS.map((opt) => {
                const checked = value === opt.value;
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
                      onChange={() =>
                        setDraft({ ...draftSettings, default_view: opt.value })
                      }
                      className="mt-0.5 h-4 w-4 shrink-0 accent-primary"
                    />
                    <span className="min-w-0">
                      <span className="block text-sm font-medium">
                        {opt.label}
                      </span>
                      <span
                        className={cn(
                          "block text-xs",
                          checked
                            ? "text-accent-foreground"
                            : "text-muted-foreground"
                        )}
                      >
                        {opt.desc}
                      </span>
                    </span>
                  </label>
                );
              })}
            </div>
          </section>

          <section className="space-y-2.5">
            <div className="flex flex-wrap items-baseline justify-between gap-x-3 gap-y-1">
              <h3 className="text-sm font-medium">管理员授权保持时长</h3>
              {/* 需求 AC-F4-06：这句必须可见，不能只写在文档里 */}
              <span className="text-xs text-muted-foreground">
                受系统限制，最长 5 分钟
              </span>
            </div>
            <div
              role="radiogroup"
              aria-label="管理员授权保持时长"
              className="grid grid-cols-3 gap-1 rounded-lg bg-muted p-1 sm:grid-cols-6"
            >
              {[0, 1, 2, 3, 4, 5].map((m) => {
                const checked = keepMinutes === m;
                return (
                  <label
                    key={m}
                    title={m === 0 ? "每次都询问" : `保持 ${m} 分钟`}
                    className={cn(
                      "flex h-8 cursor-pointer items-center justify-center rounded-md px-1 text-xs font-medium whitespace-nowrap transition-colors",
                      "focus-within:ring-2 focus-within:ring-ring/60",
                      checked
                        ? "bg-card text-foreground shadow-sm"
                        : "text-muted-foreground hover:text-foreground"
                    )}
                  >
                    <input
                      type="radio"
                      name="auth-keep-minutes"
                      value={m}
                      checked={checked}
                      onChange={() =>
                        setDraft({
                          ...draftSettings,
                          auth_keep_minutes: m,
                        })
                      }
                      className="sr-only"
                    />
                    {m === 0 ? "每次询问" : `${m} 分钟`}
                  </label>
                );
              })}
            </div>
            <p className="text-xs leading-relaxed text-muted-foreground">
              授权一次后，所选时间内执行提权操作不再询问。选择「每次」时，操作结束立即失效；本工具不保存密码。
            </p>
          </section>

          <p className="rounded-lg bg-muted/60 px-3 py-2.5 text-xs leading-relaxed text-muted-foreground">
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
          <Button variant="outline" onClick={closeDialog} disabled={saving}>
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