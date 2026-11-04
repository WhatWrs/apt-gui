// 包的程序图标（FR-UXF-05）
//
// 已安装的 GUI 包显示真实 `.desktop` 图标；其余显示通用 Package 图标。
// 加载期间也显示通用图标，避免空白/布局跳动。

import { useEffect, useState } from "react";
import { Package } from "lucide-react";
import { cn } from "@/lib/utils";
import {
  loadPackageIcon,
  subscribeIconInvalidation,
} from "@/lib/packageIcons";

interface PackageIconProps {
  name: string;
  /** 像素尺寸；列表 16，详情 32 */
  size?: number;
  className?: string;
  /** 是否已安装；未安装包没有 `.desktop`，直接回退，省一次 IPC */
  installed?: boolean;
}

export function PackageIcon({
  name,
  size = 16,
  className,
  installed = true,
}: PackageIconProps) {
  const [src, setSrc] = useState<string | null>(null);
  // 安装/卸载后后端图标缓存已刷新，这里靠 revision 触发重取
  const [revision, setRevision] = useState(0);

  useEffect(
    () =>
      subscribeIconInvalidation((changed) => {
        if (changed === name) setRevision((v) => v + 1);
      }),
    [name]
  );

  useEffect(() => {
    let cancelled = false;
    setSrc(null);
    if (!installed) return;
    void loadPackageIcon(name).then((url) => {
      if (!cancelled) setSrc(url);
    });
    return () => {
      cancelled = true;
    };
  }, [name, revision, installed]);

  if (!src) {
    return (
      <Package
        aria-hidden="true"
        style={{ width: size, height: size }}
        className={cn("shrink-0 text-muted-foreground", className)}
      />
    );
  }

  return (
    <img
      src={src}
      alt=""
      aria-hidden="true"
      width={size}
      height={size}
      style={{ width: size, height: size }}
      className={cn("shrink-0 rounded-[4px] object-contain", className)}
      onError={() => setSrc(null)}
    />
  );
}
