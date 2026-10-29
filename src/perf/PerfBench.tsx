// M0-3 性能原型：虚拟滚动渲染测量（对应 NFR-03）
// 用 TanStack Virtual 渲染 6 万条包数据，测量：
//   1. IPC 传输耗时（invoke 拿回数据）
//   2. 滚动帧耗时（rAF 间隔 P95）
import { useEffect, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { invoke } from "@tauri-apps/api/core";
import type { PackageSummary } from "../types";

interface PerfResult {
  ipcMs: number;
  count: number;
  frameMs: number[];
  p95FrameMs: number;
}

export default function PerfBench() {
  const [result, setResult] = useState<PerfResult | null>(null);
  const [packages, setPackages] = useState<PackageSummary[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const parentRef = useRef<HTMLDivElement>(null);
  const frameTimes = useRef<number[]>([]);
  const measuring = useRef(false);

  // 加载数据 + 测 IPC 耗时
  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const t0 = performance.now();
        const data = (await invoke<PackageSummary[]>("list_packages")) as PackageSummary[];
        const ipcMs = performance.now() - t0;
        if (cancelled) return;
        setPackages(data);
        setResult({
          ipcMs,
          count: data.length,
          frameMs: [],
          p95FrameMs: 0,
        });
      } catch (e) {
        if (!cancelled) setError(String(e));
      } finally {
        if (!cancelled) setLoading(false);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const virtualizer = useVirtualizer({
    count: packages.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => 36,
    overscan: 8,
  });

  // 记录帧间隔（rAF），返回 P95
  const sampleFrames = (n = 200): Promise<number> => {
    if (measuring.current) return Promise.resolve(0);
    measuring.current = true;
    return new Promise((resolve) => {
      let last = performance.now();
      const frames: number[] = [];
      const loop = (now: number) => {
        frames.push(now - last);
        last = now;
        if (frames.length < n) {
          requestAnimationFrame(loop);
        } else {
          measuring.current = false;
          const sorted = [...frames].sort((a, b) => a - b);
          const p95 = sorted[Math.floor(sorted.length * 0.95)];
          frameTimes.current = frames;
          resolve(p95);
        }
      };
      requestAnimationFrame(loop);
    });
  };

  // 手动滚动触发采样
  const onScroll = () => {
    void sampleFrames();
  };

  // 自动滚动采样：模拟快速滚动以测量渲染帧耗时
  const autoScroll = async () => {
    const el = parentRef.current;
    if (!el) return;
    // 快速滚到底部再回来，模拟用户操作
    el.scrollTop = 0;
    const step = 2000; // 每次滚动 2000px
    const samples: number[] = [];
    for (let i = 0; i < 6; i++) {
      el.scrollTop += step;
      // 等一帧再采
      await new Promise((r) => setTimeout(r, 50));
      const p = await sampleFrames(30);
      if (p) samples.push(p);
    }
    el.scrollTop = 0;
    const sorted = [...samples].sort((a, b) => a - b);
    const overallP95 = sorted[Math.floor(sorted.length * 0.95)] ?? 0;
    setResult((prev) => (prev ? { ...prev, p95FrameMs: overallP95 } : prev));
  };

  // 自动滚动结果上报给主进程（落盘供无 GUI 交互采集）
  useEffect(() => {
    if (!result || !result.p95FrameMs || !result.count) return;
    document.title = `perf:${result.count}:${result.p95FrameMs.toFixed(1)}ms`;
    void invoke("save_perf", {
      count: result.count,
      ipcMs: result.ipcMs,
      p95FrameMs: result.p95FrameMs,
    }).catch((e) => console.error("save_perf 失败:", e));
  }, [result]);

  // 数据加载完成后自动跑一次测量（供无交互环境拿到数据）
  const autoRan = useRef(false);
  useEffect(() => {
    if (loading || autoRan.current) return;
    autoRan.current = true;
    const t = setTimeout(() => void autoScroll(), 300);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loading, packages.length]);

  // 诊断：把 load 失败也落盘
  useEffect(() => {
    if (!error) return;
    void invoke("save_perf", { count: 0, ipcMs: -1, p95FrameMs: -1 }).catch(() => {});
  }, [error]);

  const virtualRows = virtualizer.getVirtualItems();

  return (
    <div className="perf">
      <h1>M0-3 性能原型：虚拟滚动</h1>
      {loading && <p className="muted">加载中…</p>}
      {error && <p className="error">错误: {error}</p>}

      {result && !loading && (
        <div className="results">
          <h2>测量结果</h2>
          <table>
            <tbody>
              <tr>
                <td>包总数</td>
                <td>{result.count.toLocaleString()}</td>
              </tr>
              <tr>
                <td>IPC 传输耗时</td>
                <td>{result.ipcMs.toFixed(1)} ms</td>
              </tr>
              <tr>
                <td>滚动帧 P95</td>
                <td className={result.p95FrameMs <= 16 ? "pass" : "fail"}>
                  {result.p95FrameMs.toFixed(1)} ms{" "}
                  {result.p95FrameMs <= 16 ? "✅ ≤16ms" : "❌ &gt;16ms"}
                </td>
              </tr>
            </tbody>
          </table>
          <p className="hint">在下方列表中快速滚动，或点击按钮自动采样。</p>
        </div>
      )}

      {!loading && (
        <button onClick={autoScroll} className="btn">
          自动滚动采样（P95 帧耗时）
        </button>
      )}

      <div
        ref={parentRef}
        onScroll={onScroll}
        className="list"
        style={{ height: "60vh", overflow: "auto" }}
      >
        <div style={{ height: virtualizer.getTotalSize(), position: "relative" }}>
          {virtualRows.map((row) => {
            const pkg = packages[row.index];
            return (
              <div
                key={row.key}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  height: row.size,
                  transform: `translateY(${row.start}px)`,
                  display: "flex",
                  alignItems: "center",
                  gap: 12,
                  padding: "0 12px",
                  borderBottom: "1px solid var(--border)",
                  fontSize: 13,
                }}
              >
                <span style={{ fontWeight: 600, minWidth: 220 }}>{pkg.name}</span>
                <span style={{ color: "var(--muted)", minWidth: 160 }}>{pkg.version}</span>
                <span
                  style={{
                    background: pkg.status === "installed" ? "#e8f5e9" : "#f3e5f5",
                    padding: "1px 8px",
                    borderRadius: 8,
                    fontSize: 11,
                  }}
                >
                  {pkg.status}
                </span>
                <span style={{ color: "var(--muted)" }}>{pkg.section}</span>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
