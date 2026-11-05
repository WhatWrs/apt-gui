// 顶层渲染兜底（FR-ROB-10）
//
// React 在渲染期抛错时会卸载整棵树，结果是纯白窗口、没有任何线索。
// 这里把错误接住：用户看到可读说明和「重新加载」，开发者仍能在控制台
// 拿到原始错误与 componentStack。

import { Component, type ErrorInfo, type ReactNode } from "react";
import { AlertTriangle } from "lucide-react";
import { Button } from "@/components/ui/button";

interface Props {
  children: ReactNode;
}

interface State {
  error: Error | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    // 不吞错误：生产环境没有它，排查只能靠猜
    console.error("界面渲染异常：", error, info.componentStack);
  }

  render() {
    if (this.state.error) {
      return (
        <div
          role="alert"
          className="flex h-screen flex-col items-center justify-center gap-3 bg-background px-6 text-center"
        >
          <span className="flex h-10 w-10 items-center justify-center rounded-full bg-danger-subtle text-danger-subtle-foreground">
            <AlertTriangle className="h-5 w-5" aria-hidden="true" />
          </span>
          <h1 className="text-base font-semibold">界面遇到未处理的错误</h1>
          <p className="max-w-md text-sm text-muted-foreground">
            当前页面无法继续渲染。重新加载通常可以恢复；若反复出现，请查看控制台的错误详情。
          </p>
          <Button onClick={() => window.location.reload()}>重新加载</Button>
        </div>
      );
    }
    return this.props.children;
  }
}
