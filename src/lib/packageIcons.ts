// 包图标请求去重与限流（FR-UXF-05）
//
// 虚拟列表会随着滚动不断挂载新行；每行都发一次 IPC 会打爆通道。
// 这里做四件事：
// 1. 同一个包只请求一次（成功/失败都缓存 Promise）；
// 2. 并发上限 4，多余的排队；
// 3. 请求失败归一为 null，由组件回退通用图标；
// 4. 数据按字符预算淘汰，避免 base64 长期占满内存。

import { getPackageIcon } from "@/lib/api";

const cache = new Map<string, Promise<string | null>>();
const invalidationListeners = new Set<(name: string) => void>();
const queue: Array<() => void> = [];
const MAX_CONCURRENCY = 4;
/** 缓存条数上限（失败结果也占位），超过即整体清空 */
const CACHE_LIMIT = 1000;
/** data URL 字符总量上限：图标是装饰数据，不值得占几十 MB 以上内存 */
const MAX_CACHE_CHARS = 48 * 1024 * 1024;
/** 已解析图标的字符数，用于按字节淘汰 */
const sizes = new Map<string, number>();
let cachedChars = 0;

/** 按插入顺序淘汰最旧的图标，直到总量回到预算内。 */
function trimCache(keep: string) {
  while (cachedChars > MAX_CACHE_CHARS && cache.size > 1) {
    const oldest = cache.keys().next().value as string | undefined;
    if (!oldest || oldest === keep) break;
    cache.delete(oldest);
    cachedChars -= sizes.get(oldest) ?? 0;
    sizes.delete(oldest);
  }
}

let active = 0;

function schedule<T>(task: () => Promise<T>): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const run = () => {
      active += 1;
      task()
        .then(resolve, reject)
        .finally(() => {
          active -= 1;
          queue.shift()?.();
        });
    };
    if (active < MAX_CONCURRENCY) run();
    else queue.push(run);
  });
}

/** 获取包图标 data URL；无图标或失败返回 null。 */
export function loadPackageIcon(name: string): Promise<string | null> {
  const cached = cache.get(name);
  if (cached) return cached;
  if (cache.size >= CACHE_LIMIT) {
    cache.clear();
    sizes.clear();
    cachedChars = 0;
  }

  const promise = schedule(() => getPackageIcon(name)).catch(() => null);
  cache.set(name, promise);
  void promise.then((url) => {
    // 请求期间可能已被失效/淘汰，只有仍在缓存里的结果才记账
    if (!url || cache.get(name) !== promise) return;
    sizes.set(name, url.length);
    cachedChars += url.length;
    trimCache(name);
  });
  return promise;
}

/**
 * 安装/卸载后作废该包图标：下次挂载重新向后端取。
 * 必须通知已挂载组件，否则它们会一直显示安装前的通用图标。
 */
export function invalidatePackageIcon(name: string): void {
  cache.delete(name);
  cachedChars -= sizes.get(name) ?? 0;
  sizes.delete(name);
  for (const listener of invalidationListeners) listener(name);
}

/** 订阅图标失效事件；返回取消订阅函数。 */
export function subscribeIconInvalidation(
  listener: (name: string) => void
): () => void {
  invalidationListeners.add(listener);
  return () => {
    invalidationListeners.delete(listener);
  };
}
