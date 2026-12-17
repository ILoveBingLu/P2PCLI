import { useState } from "react";
import { AlertTriangle, Check, ChevronDown, ChevronRight, ExternalLink, FolderOpen, FolderCode, LoaderCircle, PackagePlus, Puzzle, RefreshCw, ShieldAlert, Trash2 } from "lucide-react";
import { Checkbox, Switch } from "@heroui/react";
import { api, formatSize, type ModuleId, type ModuleView } from "../api";
import { permissionIsSensitive, permissionLabel, pluginApi, type PluginInfo } from "../plugins/api";
import { PluginAuditLog } from "../plugins/PluginAuditLog";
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
    return { text: t("未启用"), variant: "outline" };
  }
  if (!mod.host_running) {
    return { text: t("已启用（等 P2PCLI 启动）"), variant: "secondary" };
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
  plugins = [],
  onPluginsChanged,
  onOpenModule,
}: {
  state: OptionalModulesState;
  /** 用户装的插件的额外信息（开发挂载、挂载点、界面入口），按 id 对上 */
  plugins?: PluginInfo[];
  /** 装、卸了插件以后重读 */
  onPluginsChanged?: () => void;
  onOpenModule?: (id: ModuleId) => void;
}) {
  const { modules, loading, error, busyId, refresh, setEnabled, purgeData } = state;
  const [riskConfirm, setRiskConfirm] = useState<ModuleView | null>(null);
  const [purgeConfirm, setPurgeConfirm] = useState<ModuleView | null>(null);
  const [uninstallConfirm, setUninstallConfirm] = useState<ModuleView | null>(null);
  const [uninstallPurge, setUninstallPurge] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [auditOpen, setAuditOpen] = useState<Set<ModuleId>>(new Set());
  const pluginById = new Map(plugins.map((p) => [p.module.id, p]));

  const reloadAll = () => {
    void refresh();
    onPluginsChanged?.();
  };

  /** 装插件：from 是选文件（.p2pplugin）、选文件夹，或开发挂载文件夹 */
  const install = async (from: "file" | "folder" | "dev") => {
    if (installing) return;
    let path: string | null = null;
    try {
      if (from === "file") {
        const picked = await api.pickPaths(false);
        if (!picked.length) return;
        path = picked[0];
        if (!path.toLowerCase().endsWith(".p2pplugin")) {
          toast.error(t("请选 .p2pplugin 结尾的插件包"));
          return;
        }
      } else {
        path = await api.pickLocalDir(from === "dev" ? t("选要挂载的插件文件夹") : t("选插件所在的文件夹"));
        if (!path) return;
      }
      setInstalling(true);
      const view = await pluginApi.install(path, from === "dev");
      toast.success(t("已安装「{{name}}」，打开开关后才会运行", { name: view.name }));
      reloadAll();
    } catch (e) {
      toast.error(String(e));
    } finally {
      setInstalling(false);
    }
  };

  const handleUninstall = async (mod: ModuleView, purge: boolean) => {
    try {
      await pluginApi.uninstall(mod.id, purge);
      toast.success(t("已卸载「{{name}}」", { name: mod.name }));
    } catch (e) {
      toast.error(String(e));
    } finally {
      reloadAll();
    }
  };

  const toggleAudit = (id: ModuleId) => {
    setAuditOpen((cur) => {
      const next = new Set(cur);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };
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
        {t("正在读取插件…")}
      </div>
    );
  }

  return (
    <div className="settings-panel">
      <Alert>
        <AlertDescription>
          {t("插件默认都是关的。没启用的插件不跑后台任务、不读本机文件，也不回应别的设备的探针。")}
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
        title={t("已装的插件")}
        description={t("这里的开关和命令行 p2pcli plugin enable / disable 是同一套，在哪边改都一样。")}
      >
        <div className="flex flex-wrap items-center gap-2">
          <Button type="button" size="sm" disabled={installing} onPress={() => void install("file")}>
            {installing ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <PackagePlus data-icon="inline-start" />}
            {t("安装插件…")}
          </Button>
          <Button type="button" size="sm" variant="outline" disabled={installing} onPress={() => void install("folder")}>
            <FolderOpen data-icon="inline-start" />
            {t("从文件夹安装")}
          </Button>
          <Button type="button" size="sm" variant="ghost" disabled={installing}
            title={t("直接用这个文件夹里的文件，改了重新加载就能看到，适合开发插件时用")}
            onPress={() => void install("dev")}>
            <FolderCode data-icon="inline-start" />
            {t("开发：挂载文件夹")}
          </Button>
        </div>
        {modules.length === 0 ? (
          <Empty>
            <EmptyHeader>
              <EmptyMedia variant="icon"><Puzzle /></EmptyMedia>
              <EmptyTitle>{t("还没有插件")}</EmptyTitle>
              <EmptyDescription>{t("还没有装插件。")}</EmptyDescription>
            </EmptyHeader>
          </Empty>
        ) : (
          <div className="flex flex-col gap-3">
            {modules.map((mod) => {
              const isBusy = busyId === mod.id;
              const selected = pendingToggle?.id === mod.id ? pendingToggle.target : mod.enabled;
              const status = statusLabel(mod, isBusy);
              const plugin = pluginById.get(mod.id);
              const permissions = mod.permissions ?? [];
              const canOpen = !!plugin?.entryUrl && plugin.mounts.includes("sidebar");
              const showAudit = auditOpen.has(mod.id);
              return (
                <div
                  key={mod.id}
                  className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/50 p-4"
                >
                  <div className="flex items-start gap-4">
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <strong className="text-sm">{tr(mod.name)}</strong>
                        {mod.version && <span className="font-mono text-xs text-muted-foreground">v{mod.version}</span>}
                        <Badge variant={status.variant}>{status.text}</Badge>
                        {plugin?.dev && <Badge variant="warning">{t("开发")}</Badge>}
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
                        {permissions.map((perm) => (
                          <Badge key={perm} variant={permissionIsSensitive(perm) ? "warning" : "outline"}>
                            {permissionLabel(perm)}
                          </Badge>
                        ))}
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
                    {mod.enabled && onOpenModule && canOpen && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        onPress={() => onOpenModule(mod.id)}
                      >
                        <ExternalLink data-icon="inline-start" />
                        {t("打开插件")}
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
                    {plugin && (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={isBusy}
                        onPress={() => {
                          setUninstallPurge(false);
                          setUninstallConfirm(mod);
                        }}
                      >
                        <Trash2 data-icon="inline-start" />
                        {t("卸载")}
                      </Button>
                    )}
                    {plugin && (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        aria-expanded={showAudit}
                        onPress={() => toggleAudit(mod.id)}
                      >
                        {showAudit ? <ChevronDown data-icon="inline-start" /> : <ChevronRight data-icon="inline-start" />}
                        {t("操作记录")}
                      </Button>
                    )}
                    <span className="ml-auto font-mono text-[11px] text-muted-foreground">
                      p2pcli plugin {mod.enabled ? "disable" : "enable"} {mod.id}
                    </span>
                  </div>

                  {showAudit && (
                    <div className="rounded-md border border-border/70 bg-background/40 p-2">
                      <PluginAuditLog pluginId={mod.id} />
                    </div>
                  )}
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

      {uninstallConfirm && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("卸载「{{name}}」？", { name: uninstallConfirm.name })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t("会停用并删掉这个插件。它在本机存的数据默认留着，重新装回来还能用。")}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <Checkbox isSelected={uninstallPurge} onChange={setUninstallPurge}>
              <Checkbox.Content className="gap-3 text-sm">
                <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                {t("同时清除本机数据")}
              </Checkbox.Content>
            </Checkbox>
            <AlertDialogFooter>
              <Button type="button" variant="outline" onPress={() => setUninstallConfirm(null)}>
                {t("取消")}
              </Button>
              <Button
                type="button"
                variant="destructive"
                onPress={() => {
                  const target = uninstallConfirm;
                  setUninstallConfirm(null);
                  void handleUninstall(target, uninstallPurge);
                }}
              >
                {t("卸载")}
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
                {t("将立即停用该插件、停止全部关联任务并删除本机数据目录与已确认状态。此操作不可恢复。")}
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
