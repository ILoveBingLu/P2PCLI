import { Component, type ErrorInfo, type ReactNode } from "react";
import { AlertTriangle, PowerOff, RotateCcw } from "lucide-react";
import type { ModuleId } from "../api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { t } from "@/i18n";

interface Props {
  moduleId: ModuleId;
  moduleName: string;
  onReset?: () => void;
  onDisable?: () => void;
  children: ReactNode;
}

interface State {
  error: Error | null;
}

/**
 * 单个可选子模块的异常隔离边界：模块界面出错时只降级该模块卡片，绝不影响主终端或远控窗口。
 */
export class ModuleErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`[optional-module:${this.props.moduleId}]`, error, info.componentStack);
  }

  componentDidUpdate(prevProps: Props) {
    if (prevProps.moduleId !== this.props.moduleId && this.state.error) {
      this.setState({ error: null });
    }
  }

  private retry = () => {
    this.setState({ error: null });
    this.props.onReset?.();
  };

  render() {
    if (!this.state.error) {
      return this.props.children;
    }
    return (
      <div className="mx-auto max-w-xl p-6" role="alert">
        <Alert variant="destructive">
          <AlertTriangle className="size-4" />
          <AlertTitle>
            {t("可选子模块「{{name}}」运行出错", { name: this.props.moduleName })}
          </AlertTitle>
          <AlertDescription>
            <p className="text-xs leading-relaxed">
              {t("已将该异常隔离在此子模块内，主程序与终端会话不受影响。")}
            </p>
            <pre className="w-full overflow-x-auto rounded bg-background/60 p-2 font-mono text-[11px]">
              {this.state.error.message || String(this.state.error)}
            </pre>
            <div className="flex flex-wrap gap-2 pt-1">
              <Button type="button" size="sm" variant="outline" onPress={this.retry}>
                <RotateCcw data-icon="inline-start" />
                {t("重新加载")}
              </Button>
              {this.props.onDisable && (
                <Button type="button" size="sm" variant="destructive" onPress={this.props.onDisable}>
                  <PowerOff data-icon="inline-start" />
                  {t("停用此模块")}
                </Button>
              )}
            </div>
          </AlertDescription>
        </Alert>
      </div>
    );
  }
}
