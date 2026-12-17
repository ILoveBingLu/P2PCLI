import { Suspense, useState } from "react";
import { ChevronLeft, LoaderCircle, Puzzle, RotateCw } from "lucide-react";
import type { ModuleView } from "../api";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { t, tr } from "@/i18n";
import { ModuleErrorBoundary } from "./ModuleErrorBoundary";
import { getLazyModulePanel } from "./registry";
import { ModuleSlotOverview } from "./ModuleSlotOverview";
import { PluginFrame, type PluginDevice } from "../plugins/PluginFrame";
import type { MountPoint, PluginInfo } from "../plugins/api";
import { PluginIcon } from "../plugins/PluginIcon";

/**
 * 在主工作区或手机页面中挂载单个已启用的插件，受独立 ErrorBoundary 与 Suspense 懒加载边界隔离。
 * 插件自带界面（plugin.entryUrl）时显示在沙箱 iframe 里。
 */
export function ModuleHostPanel({
  module: mod,
  plugin,
  mount = "sidebar",
  device = null,
  busy,
  onBack,
  onDisable,
  onPurge,
  onOpenSettings,
}: {
  module: ModuleView;
  /** 用户装的插件：有界面就用 iframe 显示 */
  plugin?: PluginInfo | null;
  mount?: MountPoint;
  /** 挂在设备页时是那台设备 */
  device?: PluginDevice | null;
  busy: boolean;
  onBack?: () => void;
  onDisable: () => void;
  onPurge: () => void;
  onOpenSettings: () => void;
}) {
  const [retryKey, setRetryKey] = useState(0);
  const Panel = getLazyModulePanel(mod.id);
  const name = tr(mod.name);
  const frame = plugin?.entryUrl ? plugin : null;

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
        <PluginIcon url={plugin?.iconUrl} className="size-4 rounded-sm text-muted-foreground" />
        <h2 className="min-w-0 truncate text-sm font-medium">{name}</h2>
        <Badge variant="secondary">{t("插件")}</Badge>
        {frame && (
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            className="ml-auto"
            aria-label={t("重新加载插件")}
            title={t("重新加载插件")}
            onPress={() => setRetryKey((n) => n + 1)}
          >
            <RotateCw className="size-4" />
          </Button>
        )}
      </header>
      <div className={frame ? "flex min-h-0 flex-1 flex-col overflow-hidden" : "min-h-0 flex-1 overflow-y-auto"}>
        <ModuleErrorBoundary
          key={mod.id}
          moduleId={mod.id}
          moduleName={name}
          onReset={() => setRetryKey((n) => n + 1)}
          onDisable={onDisable}
        >
          {frame ? (
            <PluginFrame key={`${mod.id}:${retryKey}`} plugin={frame} mount={mount} device={device} />
          ) : Panel ? (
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
          ) : (
            <ModuleSlotOverview
              module={mod}
              icon={<Puzzle className="size-5" aria-hidden="true" />}
              stageLabel={t("插件界面")}
              stageDetail={t("插件自带的界面以后会显示在这里，现在可以看状态、停用或清除本机数据。")}
              busy={busy}
              onDisable={onDisable}
              onPurge={onPurge}
              onOpenSettings={onOpenSettings}
            />
          )}
        </ModuleErrorBoundary>
      </div>
    </section>
  );
}
