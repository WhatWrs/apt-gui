// 实时输出的行缓冲（纯函数）
//
// 长任务（apt full-upgrade 等）的输出会无限增长。界面上只保留最近若干行：
// 更早的行对定位当前进度没有价值，却会持续占用内存与 DOM 节点。
//
// 抽成纯函数而不是写在组件里，是为了下一轮补测试时可以直接测边界
// （0 行、刚好到上限、超出 1 行），不必先拆组件。

/** 面板最多保留的输出行数（方案 OI-ROB-02：实测掉帧再下调） */
export const MAX_LIVE_LINES = 5000;

export interface AppendLinesResult {
  /** 截断后的行数组 */
  lines: string[];
  /** 本次被丢弃的行数（> 0 表示发生过截断） */
  dropped: number;
}

/** 追加若干行，超出上限时丢弃最早的若干行 */
export function appendLines(
  prev: string[],
  next: string[],
  max = MAX_LIVE_LINES
): AppendLinesResult {
  const merged = [...prev, ...next];
  const dropped = Math.max(0, merged.length - max);
  return {
    lines: dropped > 0 ? merged.slice(dropped) : merged,
    dropped,
  };
}
