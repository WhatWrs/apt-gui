import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import Preview from "./Preview";
import { Toaster } from "@/components/ui/sonner";
import "./styles.css";

// ?preview 时显示组件预览页（临时，供浏览器验证官方 shadcn + 浅色主题）
const usePreview = new URLSearchParams(window.location.search).has("preview");

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    {usePreview ? <Preview /> : <App />}
    {/* UI-R4 / US-UIR-03：sonner 全局 toast 出口 */}
    <Toaster />
  </React.StrictMode>
);
