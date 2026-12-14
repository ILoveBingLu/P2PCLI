import { Suspense, useState } from "react";
import { ChevronLeft, LoaderCircle, Puzzle } from "lucide-react";
import type { ModuleView } from "../api";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { t, tr } from "@/i18n";
import { ModuleErrorBoundary } from "./ModuleErrorBoundary";
import { getLazyModulePanel } from "./registry";

/**
 * 在主工作区或手机页面中挂载单个已启用的可选子模块，受独立 ErrorBoundary 与 Suspense 懒加载边界隔离。
 */
export function ModuleHostPanel({
  module: mod,
  busy,
  onBack,
  onDisable,
  onPurge,
  onOpenSettings,
}: {
  module: ModuleView;
  busy: boolean;
  onBack?: () => void;
  onDisable: () => void;
  onPurge: () => void;
  onOpenSettings: () => void;
}) {
  const [retryKey, setRetryKey] = useState(0);
  const Panel = getLazyModulePanel(mod.id);
  const name = tr(mod.name);

  return (
    <section className="flex h-full min-h-0 flex-1 flex-col overflow-hidden" aria-label={name}>
      <header className="flex h-11 shrink-0 items-center gap-2 border-b border-border px-4">
        {onBack && (
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={t("返回")}
            onPress={onBack}
          >
            <ChevronLeft className="size-4" />
          </Button>
        )}
        <Puzzle className="size-4 text-muted-foreground" aria-hidden="true" />
        <h2 className="min-w-0 truncate text-sm font-medium">{name}</h2>
        <Badge variant="secondary">{t("可选子模块")}</Badge>
      </header>
      <div className="min-h-0 flex-1 overflow-y-auto">
        <ModuleErrorBoundary
          key={mod.id}
          moduleId={mod.id}
          moduleName={name}
          onReset={() => setRetryKey((n) => n + 1)}
          onDisable={onDisable}
        >
          <Suspense
            fallback={
              <div className="loading-state p-8" role="status">
                <LoaderCircle className="animate-spin" />
                {t("正在按需加载「{{name}}」…", { name })}
              </div>
            }
          >
            <Panel
              key={`${mod.id}:${retryKey}`}
              module={mod}
              busy={busy}
              onDisable={onDisable}
              onPurge={onPurge}
              onOpenSettings={onOpenSettings}
            />
          </Suspense>
        </ModuleErrorBoundary>
      </div>
    </section>
  );
}
