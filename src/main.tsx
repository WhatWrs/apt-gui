import React, { lazy, Suspense } from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { ErrorBoundary } from "@/components/ErrorBoundary";
import { Toaster } from "@/components/ui/sonner";
import "./styles.css";

// ?preview 时显示组件预览页（开发期临时页，供浏览器验证官方 shadcn + 浅色主题）。
// 按需加载：生产构建中单独成 chunk，不把预览页及其专属组件打进主包。
const usePreview = new URLSearchParams(window.location.search).has("preview");
const Preview = usePreview ? lazy(() => import("./Preview")) : null;

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ErrorBoundary>
      {Preview ? (
        <Suspense fallback={null}>
          <Preview />
        </Suspense>
      ) : (
        <App />
      )}
    </ErrorBoundary>
    {/* UI-R4 / US-UIR-03：sonner 全局 toast 出口 */}
    <Toaster />
  </React.StrictMode>
);
