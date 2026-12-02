import { Component, type ErrorInfo, type ReactNode } from "react";
import { t } from "@/i18n";

/**
 * 界面渲染出错时的兜底：React 遇到没接住的渲染错误会把整棵树卸掉，窗口就只剩一片黑。
 * 这里改成显示出错信息，能复制下来反馈，点一下重新加载。
 * 兜底本身只用最普通的元素，不依赖组件库，免得它自己也渲染不出来。
 */
export class ErrorBoundary extends Component<{ children: ReactNode }, { error: Error | null; copied: boolean }> {
  state = { error: null as Error | null, copied: false };

  static getDerivedStateFromError(error: Error) {
    return { error, copied: false };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("界面渲染出错", error, info.componentStack);
  }

  private detail() {
    const e = this.state.error;
    return e ? `${e.name}: ${e.message}\n${e.stack ?? ""}`.trim() : "";
  }

  private copy = () => {
    void navigator.clipboard?.writeText(this.detail()).then(() => this.setState({ copied: true })).catch(() => {});
  };

  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className="flex h-screen w-screen items-center justify-center bg-background p-6 text-foreground">
        <div className="flex w-full max-w-lg flex-col gap-3">
          <h1 className="text-base font-semibold">{t("界面出错了")}</h1>
          <p className="text-sm text-muted-foreground">
            {t("这个页面显示不出来。可以重新加载试试；还是不行的话，把下面的错误信息复制下来反馈给我们。")}
          </p>
          <pre className="max-h-60 overflow-auto rounded-md bg-muted p-3 text-xs whitespace-pre-wrap break-all select-text">
            {this.detail()}
          </pre>
          <div className="flex gap-2">
            <button
              type="button"
              className="rounded-md bg-foreground px-3 py-1.5 text-sm text-background"
              onClick={() => location.reload()}
            >
              {t("重新加载")}
            </button>
            <button type="button" className="rounded-md border px-3 py-1.5 text-sm" onClick={this.copy}>
              {this.state.copied ? t("已复制") : t("复制错误信息")}
            </button>
          </div>
        </div>
      </div>
    );
  }
}
