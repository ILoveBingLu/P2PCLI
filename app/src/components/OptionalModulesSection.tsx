import { useState } from "react";
import { AlertTriangle, ExternalLink, LoaderCircle, Puzzle, RefreshCw, ShieldAlert, Trash2 } from "lucide-react";
import { Switch } from "@heroui/react";
import { formatSize, type ModuleId, type ModuleView } from "../api";
import { needsRiskConfirmation } from "@/lib/optionalModules";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty";
import { toast } from "@/components/ui/toast";
import { SettingsGroup } from "./SettingsGroup";
import type { OptionalModulesState } from "./useOptionalModules";
import { t, tr } from "@/i18n";

function statusLabel(mod: ModuleView, isBusy: boolean): {
  text: string;
  variant: "success" | "secondary" | "warning" | "destructive" | "outline";
} {
  if (isBusy) {
    return { text: mod.enabled ? t("正在停用…") : t("正在启用…"), variant: "secondary" };
  }
  if (!mod.enabled) {
    return { text: t("未启用（零背景开销）"), variant: "outline" };
  }
  if (!mod.host_running) {
    return { text: t("已启用（待宿主激活）"), variant: "secondary" };
  }
  switch (mod.state) {
    case "running":
      return { text: t("运行中"), variant: "success" };
    case "failed":
      return { text: t("启动失败"), variant: "destructive" };
    default:
      return { text: t("已停止"), variant: "warning" };
  }
}

export function OptionalModulesSection({
  state,
  onOpenModule,
}: {
  state: OptionalModulesState;
  onOpenModule?: (id: ModuleId) => void;
}) {
  const { modules, loading, error, busyId, refresh, setEnabled, purgeData } = state;
  const [riskConfirm, setRiskConfirm] = useState<ModuleView | null>(null);
  const [purgeConfirm, setPurgeConfirm] = useState<ModuleView | null>(null);
  // 点击开关后 0.1s 内立即显示目标切换态，同时不禁用 Switch 控件本身以保留键盘焦点
  const [pendingToggle, setPendingToggle] = useState<{ id: ModuleId; target: boolean } | null>(null);

  const commitToggle = async (mod: ModuleView, nextEnabled: boolean, riskAcknowledged?: boolean) => {
    setPendingToggle({ id: mod.id, target: nextEnabled });
    try {
      const updated = await setEnabled(mod.id, nextEnabled, riskAcknowledged);
      toast.success(
        updated.enabled
          ? t("已启用「{{name}}」", { name: tr(mod.name) })
          : t("已停用「{{name}}」", { name: tr(mod.name) }),
      );
    } catch (e) {
      toast.error(String(e));
    } finally {
      setPendingToggle((cur) => (cur?.id === mod.id ? null : cur));
    }
  };

  const handleToggle = (mod: ModuleView, nextEnabled: boolean) => {
    if (busyId === mod.id) return;
    if (needsRiskConfirmation(mod, nextEnabled)) {
      setRiskConfirm(mod);
      return;
    }
    void commitToggle(mod, nextEnabled, nextEnabled ? true : undefined);
  };

  const handlePurge = async (mod: ModuleView) => {
    try {
      await purgeData(mod.id);
      toast.success(t("已停用并清除「{{name}}」的本机数据", { name: tr(mod.name) }));
    } catch (e) {
      toast.error(String(e));
    }
  };

  if (loading && modules.length === 0) {
    return (
      <div className="loading-state" role="status">
        <LoaderCircle className="animate-spin" />
        {t("正在读取可选子模块…")}
      </div>
    );
  }

  return (
    <div className="settings-panel">
      <Alert>
        <AlertDescription>
          {t("可选子模块默认全部关闭。未启用时不会启动后台任务、不会扫描本机额外文件，也不会响应或发起扩展网络探针；只有按需开启的模块才会在打开时动态加载界面。")}
        </AlertDescription>
      </Alert>

      {error && (
        <Alert variant="destructive">
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>{error}</span>
            <Button type="button" size="sm" variant="outline" onPress={() => void refresh()}>
              <RefreshCw data-icon="inline-start" />
              {t("重试")}
            </Button>
          </AlertDescription>
        </Alert>
      )}

      <SettingsGroup
        title={t("已注册子模块")}
        description={t("所有开关与状态与纯命令行 p2pcli module list / enable / disable / status 完全同步。")}
      >
        {modules.length === 0 ? (
          <Empty>
            <EmptyHeader>
              <EmptyMedia variant="icon"><Puzzle /></EmptyMedia>
              <EmptyTitle>{t("暂无可选子模块")}</EmptyTitle>
              <EmptyDescription>{t("当前版本未注册外挂式可选子模块。")}</EmptyDescription>
            </EmptyHeader>
          </Empty>
        ) : (
          <div className="flex flex-col gap-3">
            {modules.map((mod) => {
              const isBusy = busyId === mod.id;
              const selected = pendingToggle?.id === mod.id ? pendingToggle.target : mod.enabled;
              const status = statusLabel(mod, isBusy);
              return (
                <div
                  key={mod.id}
                  className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/50 p-4"
                >
                  <div className="flex items-start gap-4">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <strong className="text-sm">{tr(mod.name)}</strong>
                        <Badge variant={status.variant}>{status.text}</Badge>
                        {isBusy && <LoaderCircle className="size-3.5 animate-spin text-muted-foreground" />}
                      </div>
                      <p className="mt-1.5 text-xs leading-relaxed text-muted-foreground">
                        {tr(mod.summary)}
                      </p>
                      <div className="mt-2 flex flex-wrap items-center gap-1.5">
                        {mod.capabilities.background_tasks && (
                          <Badge variant="outline">{t("后台任务")}</Badge>
                        )}
                        {mod.capabilities.network_access && (
                          <Badge variant="outline">{t("网络访问")}</Badge>
                        )}
                        {mod.capabilities.local_file_read && (
                          <Badge variant="outline">{t("本机文件读取")}</Badge>
                        )}
                        {mod.data_exists && (
                          <Badge variant="secondary">
                            {t("本机数据：{{size}}", { size: formatSize(mod.data_bytes) })}
                          </Badge>
                        )}
                      </div>
                    </div>
                    <Switch
                      aria-label={tr(mod.name)}
                      isSelected={selected}
                      onChange={(next) => handleToggle(mod, next)}
                    >
                      <Switch.Content>
                        <Switch.Control><Switch.Thumb /></Switch.Control>
                      </Switch.Content>
                    </Switch>
                  </div>

                  {mod.risk_notice && (
                    <div className="flex items-start gap-2 rounded-md border border-border/70 bg-background/50 px-3 py-2 text-xs text-muted-foreground">
                      <ShieldAlert className="mt-0.5 size-3.5 shrink-0 text-amber-500" aria-hidden="true" />
                      <span className="leading-relaxed">{tr(mod.risk_notice)}</span>
                    </div>
                  )}

                  {mod.last_error && (
                    <Alert variant="destructive">
                      <AlertTriangle className="size-4" />
                      <AlertDescription className="text-xs">{mod.last_error}</AlertDescription>
                    </Alert>
                  )}

                  <div className="flex flex-wrap items-center gap-2">
                    {mod.enabled && onOpenModule && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onPress={() => onOpenModule(mod.id)}
                      >
                        <ExternalLink data-icon="inline-start" />
                        {t("打开模块")}
                      </Button>
                    )}
                    {(mod.data_exists || mod.risk_acknowledged || mod.enabled) && (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={isBusy}
                        onPress={() => setPurgeConfirm(mod)}
                      >
                        <Trash2 data-icon="inline-start" />
                        {t("清除本机数据")}
                      </Button>
                    )}
                    <span className="ml-auto font-mono text-[11px] text-muted-foreground">
                      p2pcli module {mod.enabled ? "disable" : "enable"} {mod.id}
                    </span>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </SettingsGroup>

      {riskConfirm && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("启用「{{name}}」前请确认", { name: tr(riskConfirm.name) })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {tr(riskConfirm.risk_notice ?? "")}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <div className="flex flex-wrap gap-1.5 text-xs">
              {riskConfirm.capabilities.background_tasks && (
                <Badge variant="secondary">{t("后台任务")}</Badge>
              )}
              {riskConfirm.capabilities.network_access && (
                <Badge variant="secondary">{t("网络访问")}</Badge>
              )}
              {riskConfirm.capabilities.local_file_read && (
                <Badge variant="secondary">{t("本机文件读取")}</Badge>
              )}
            </div>
            <AlertDialogFooter>
              <Button type="button" variant="outline" onPress={() => setRiskConfirm(null)}>
                {t("取消")}
              </Button>
              <Button
                type="button"
                onPress={() => {
                  const target = riskConfirm;
                  setRiskConfirm(null);
                  void commitToggle(target, true, true);
                }}
              >
                {t("确认启用")}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}

      {purgeConfirm && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("清除「{{name}}」的本机数据？", { name: tr(purgeConfirm.name) })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t("将立即停用该子模块、停止全部关联任务并删除本机模块缓存目录与已确认状态。此操作不可恢复。")}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button type="button" variant="outline" onPress={() => setPurgeConfirm(null)}>
                {t("取消")}
              </Button>
              <Button
                type="button"
                variant="destructive"
                onPress={() => {
                  const target = purgeConfirm;
                  setPurgeConfirm(null);
                  void handlePurge(target);
                }}
              >
                {t("确认清除")}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}
    </div>
  );
}
