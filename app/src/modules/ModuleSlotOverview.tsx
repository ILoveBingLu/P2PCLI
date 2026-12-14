import { useState, type ReactNode } from "react";
import { AlertTriangle, HardDrive, LoaderCircle, PowerOff, Settings2, Terminal, Trash2 } from "lucide-react";
import { formatSize, type ModuleView } from "../api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { t, tr } from "@/i18n";

export function moduleStateBadge(mod: ModuleView): {
  label: string;
  variant: "success" | "secondary" | "warning" | "destructive" | "outline";
} {
  if (!mod.enabled) {
    return { label: t("已关闭"), variant: "outline" };
  }
  if (!mod.host_running) {
    return { label: t("已启用（待启动）"), variant: "secondary" };
  }
  switch (mod.state) {
    case "running":
      return { label: t("运行中"), variant: "success" };
    case "failed":
      return { label: t("启动失败"), variant: "destructive" };
    default:
      return { label: t("已停止"), variant: "warning" };
  }
}

export function ModuleSlotOverview({
  module: mod,
  icon,
  stageLabel,
  stageDetail,
  busy,
  onDisable,
  onPurge,
  onOpenSettings,
}: {
  module: ModuleView;
  icon: ReactNode;
  stageLabel: string;
  stageDetail: string;
  busy: boolean;
  onDisable: () => void;
  onPurge: () => void;
  onOpenSettings: () => void;
}) {
  const [confirmPurge, setConfirmPurge] = useState(false);
  const badge = moduleStateBadge(mod);

  return (
    <div className="mx-auto flex w-full max-w-3xl flex-col gap-4 p-4 sm:p-6">
      <Card>
        <CardHeader>
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex min-w-0 items-start gap-3">
              <div className="flex size-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface text-foreground">
                {icon}
              </div>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <CardTitle className="text-base">{tr(mod.name)}</CardTitle>
                  <Badge variant={badge.variant}>{badge.label}</Badge>
                </div>
                <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                  {tr(mod.summary)}
                </p>
              </div>
            </div>
          </div>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {mod.last_error && (
            <Alert variant="destructive">
              <AlertTriangle className="size-4" />
              <AlertTitle>{t("最近错误")}</AlertTitle>
              <AlertDescription>{mod.last_error}</AlertDescription>
            </Alert>
          )}

          <div className="grid gap-3 sm:grid-cols-3">
            <div className="rounded-lg border border-border bg-muted-surface/50 p-3">
              <div className="text-xs text-muted-foreground">{t("活跃任务")}</div>
              <div className="mt-1 text-lg font-semibold tabular-nums">{mod.active_tasks}</div>
            </div>
            <div className="rounded-lg border border-border bg-muted-surface/50 p-3">
              <div className="text-xs text-muted-foreground">{t("本机模块数据")}</div>
              <div className="mt-1 flex items-center gap-1.5 text-sm font-medium">
                <HardDrive className="size-3.5 text-muted-foreground" />
                {mod.data_exists ? formatSize(mod.data_bytes) : t("未创建")}
              </div>
            </div>
            <div className="rounded-lg border border-border bg-muted-surface/50 p-3">
              <div className="text-xs text-muted-foreground">{t("模块标识")}</div>
              <div className="mt-1 font-mono text-xs">{mod.id}</div>
            </div>
          </div>

          <div className="flex flex-wrap gap-1.5">
            {mod.capabilities.background_tasks && (
              <Badge variant="secondary">{t("后台任务")}</Badge>
            )}
            {mod.capabilities.network_access && (
              <Badge variant="secondary">{t("网络访问")}</Badge>
            )}
            {mod.capabilities.local_file_read && (
              <Badge variant="secondary">{t("本机文件读取")}</Badge>
            )}
            {mod.platforms.desktop && <Badge variant="outline">{t("桌面端")}</Badge>}
            {mod.platforms.mobile && <Badge variant="outline">{t("手机端")}</Badge>}
          </div>

          <Alert>
            <AlertTitle>{stageLabel}</AlertTitle>
            <AlertDescription>
              <p className="text-xs leading-relaxed">{stageDetail}</p>
            </AlertDescription>
          </Alert>

          <div className="rounded-lg border border-border bg-muted-surface/40 p-3">
            <div className="mb-1.5 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <Terminal className="size-3.5" />
              {t("命令行等效操作")}
            </div>
            <pre className="overflow-x-auto font-mono text-xs leading-relaxed text-foreground">
              {[
                `p2pcli module status ${mod.id} --json`,
                `p2pcli module disable ${mod.id}`,
              ].join("\n")}
            </pre>
          </div>

          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button type="button" variant="outline" size="sm" onPress={onOpenSettings}>
              <Settings2 data-icon="inline-start" />
              {t("前往模块设置")}
            </Button>
            <Button type="button" variant="outline" size="sm" disabled={busy} onPress={onDisable}>
              {busy ? (
                <LoaderCircle data-icon="inline-start" className="animate-spin" />
              ) : (
                <PowerOff data-icon="inline-start" />
              )}
              {t("停用模块")}
            </Button>
            <Button
              type="button"
              variant="destructive"
              size="sm"
              disabled={busy}
              onPress={() => setConfirmPurge(true)}
            >
              <Trash2 data-icon="inline-start" />
              {t("清除本机数据")}
            </Button>
          </div>
        </CardContent>
      </Card>

      {confirmPurge && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("清除「{{name}}」的本机数据？", { name: tr(mod.name) })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t("将立即停用该子模块、停止全部关联任务并删除本机模块缓存目录与已确认状态。此操作不可恢复。")}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button type="button" variant="outline" onPress={() => setConfirmPurge(false)}>
                {t("取消")}
              </Button>
              <Button
                type="button"
                variant="destructive"
                onPress={() => {
                  setConfirmPurge(false);
                  onPurge();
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
