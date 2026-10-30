// 字节数与磁盘净变化的展示格式化（多个组件共用，从 App.tsx 抽离）

/** 字节数格式化（KB/MB/GB） */
export function formatBytes(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${(bytes / 1e6).toFixed(1)} MB`;
  if (bytes >= 1e3) return `${(bytes / 1e3).toFixed(1)} kB`;
  return `${bytes} B`;
}

/** 磁盘净变化带符号格式化 */
export function formatDelta(bytes: number): string {
  if (bytes === 0) return "无变化";
  const abs = formatBytes(Math.abs(bytes));
  return bytes > 0 ? `+${abs}` : `−${abs}`;
}