// 剪贴板复制工具（UI-R4 / US-UIR-04，AC-FR12-01「可复制完整 apt 命令行」）
//
// webkit2gtk 下 navigator.clipboard 可能因权限/焦点限制不可用（见方案 OI-UIR-02），
// 故优先用 Clipboard API，失败退化 document.execCommand('copy') 兜底。
// 返回是否复制成功，供调用方决定提示文案（成功 toast / 失败提示手动复制）。

export async function copyToClipboard(text: string): Promise<boolean> {
  // 1. 首选 Clipboard API（需要 document 有焦点；webkit2gtk 需实测）
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // 落到兜底
    }
  }

  // 2. 兜底：execCommand('copy')（已废弃但在旧 webkit 仍可用）
  const textarea = document.createElement("textarea");
  try {
    textarea.value = text;
    textarea.setAttribute("readonly", "");
    // 移出屏幕，避免闪现
    textarea.style.position = "fixed";
    textarea.style.top = "-9999px";
    textarea.style.opacity = "0";
    document.body.appendChild(textarea);
    textarea.select();
    textarea.setSelectionRange(0, text.length);
    return document.execCommand("copy");
  } catch {
    return false;
  } finally {
    // 异常路径也要清理，避免 textarea 残留在 body 里
    textarea.remove();
  }
}