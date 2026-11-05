// 互斥视图切换控件（segmented control）。
//
// 语义是单选而不是标签页：它切换的是列表的数据筛选，没有对应的 tabpanel。
// 用原生 radio 承载交互，方向键、Tab、读屏朗读都交给浏览器；
// 本组件只负责把 radio 画成「当前项亮、其余项灰」的样子。

import { useId, type ReactNode } from "react";
import { cn } from "@/lib/utils";

export interface SegmentedOption<T extends string> {
  value: T;
  label: ReactNode;
  icon?: ReactNode;
  /** 可选数量徽标，例如已安装包数、可升级数 */
  count?: number;
}

export function Segmented<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  className,
}: {
  options: SegmentedOption<T>[];
  value: T;
  onChange: (value: T) => void;
  ariaLabel: string;
  className?: string;
}) {
  const groupName = useId();

  return (
    <div
      role="radiogroup"
      aria-label={ariaLabel}
      className={cn(
        "inline-flex shrink-0 items-center gap-0.5 rounded-lg bg-muted p-0.5",
        className
      )}
    >
      {options.map((option) => {
        const selected = option.value === value;
        const id = `${groupName}-${option.value}`;
        return (
          <span key={option.value} className="inline-flex">
            <input
              type="radio"
              id={id}
              name={groupName}
              value={option.value}
              checked={selected}
              onChange={() => onChange(option.value)}
              className="peer sr-only"
            />
            <label
              htmlFor={id}
              className={cn(
                "inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-md px-2.5 text-xs font-medium whitespace-nowrap transition-colors select-none",
                "peer-focus-visible:ring-2 peer-focus-visible:ring-ring/60",
                selected
                  ? "bg-card text-foreground shadow-sm"
                  : "text-muted-foreground hover:text-foreground"
              )}
            >
              {option.icon}
              {option.label}
              {typeof option.count === "number" && (
                <span className="tabular-nums text-muted-foreground">
                  {option.count}
                </span>
              )}
            </label>
          </span>
        );
      })}
    </div>
  );
}
