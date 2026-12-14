import { useCallback, useEffect, useMemo, useState } from "react";
import { Switch } from "@heroui/react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Gauge,
  Laptop,
  LoaderCircle,
  PowerOff,
  RefreshCw,
  Settings2,
  Shield,
  ShieldCheck,
  Terminal,
  Trash2,
} from "lucide-react";
import {
  api,
  formatSize,
  type ClaudeStatusLineGuide,
  type QuotaOverview,
  type RefreshTrigger,
} from "../../api";
import type { ModulePanelProps } from "../registry";
import { moduleStateBadge } from "../ModuleSlotOverview";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { toast } from "@/components/ui/toast";
import { t, tr } from "@/i18n";
import { QuotaCard } from "./QuotaCard";
import {
  groupQuotaSnapshots,
  summarizePeerProbeCounts,
  type QuotaGroupBy,
} from "./quotaHelpers";

const AUTO_REFRESH_CHECK_MS = 60_000;
const AUTO_INTERVAL_OPTIONS_MINS = [15, 30, 60];

export default function AgentQuotaPanel({
  module: mod,
  busy,
  onDisable,
  onPurge,
  onOpenSettings,
}: ModulePanelProps) {
  const [overview, setOverview] = useState<QuotaOverview | null>(null);
  const [guide, setGuide] = useState<ClaudeStatusLineGuide | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [mutating, setMutating] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [groupBy, setGroupBy] = useState<QuotaGroupBy>("device");
  const [showSettingsAndGuide, setShowSettingsAndGuide] = useState(false);
  const [confirmTier1, setConfirmTier1] = useState(false);
  const [confirmPurge, setConfirmPurge] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [nowSecs, setNowSecs] = useState(() => Math.floor(Date.now() / 1000));

  const fetchOverview = useCallback(
    async (refresh: boolean, trigger: RefreshTrigger) => {
      if (refresh) {
        setRefreshing(true);
      }
      setError(null);
      try {
        const res = await api.agentQuotaOverview(true, refresh, trigger);
        setOverview(res);
        setNowSecs(Math.floor(Date.now() / 1000));
        if (refresh && res.refresh_outcome.skipped_reasons.length > 0) {
          toast.notice(
            t("部分主动探针受防封号护栏跳过（冷却期 / 熔断 / 未授权），已保留最近快照"),
          );
        }
      } catch (e) {
        setError(String(e));
      } finally {
        setLoading(false);
        setRefreshing(false);
      }
    },
    [],
  );

  // 打开看板时默认沿用缓存与被动读取，不发起主动外部 CLI 轮询
  useEffect(() => {
    void fetchOverview(false, "cached_only");
    void api
      .agentQuotaClaudeGuide()
      .then(setGuide)
      .catch(() => {});
  }, [fetchOverview]);

  // 每 30 秒本地更新倒计时展示（纯内存运算，零后端/网络请求）
  useEffect(() => {
    const timer = window.setInterval(() => {
      setNowSecs(Math.floor(Date.now() / 1000));
    }, 30_000);
    return () => window.clearInterval(timer);
  }, []);

  // 低频前景自动刷新：默认关闭；仅在显式开启且主窗口前景可见时触发，后端强制 >=15 分钟 + 抖动
  const autoRefreshEnabled = overview?.config.auto_refresh_enabled ?? false;
  useEffect(() => {
    if (!autoRefreshEnabled) return;
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        void fetchOverview(true, "auto_foreground");
      }
    }, AUTO_REFRESH_CHECK_MS);
    return () => window.clearInterval(timer);
  }, [autoRefreshEnabled, fetchOverview]);

  const handleSetTier1 = async (next: boolean) => {
    setMutating(true);
    try {
      await api.agentQuotaSetProviderEnabled("antigravity", next);
      toast.success(
        next
          ? t("已显式授权 Antigravity 官方 CLI 探针（仍受 15 分钟冷却与熔断保护）")
          : t("已关闭 Antigravity 官方 CLI 探针授权"),
      );
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setMutating(false);
    }
  };

  const handleSetAutoRefresh = async (next: boolean, intervalMins?: number) => {
    setMutating(true);
    try {
      const intervalSecs =
        intervalMins !== undefined ? Math.max(15, intervalMins) * 60 : null;
      await api.agentQuotaSetAutoRefresh(next, intervalSecs);
      toast.success(
        next
          ? t("已开启低频前景自动刷新（最小门槛 15 分钟 + 随机抖动）")
          : t("已关闭自动刷新（恢复仅手动刷新）"),
      );
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setMutating(false);
    }
  };

  const handleResetBreaker = async (provider: string) => {
    setMutating(true);
    try {
      await api.agentQuotaResetBreaker(provider);
      toast.success(t("已手动解除「{{provider}}」熔断状态", { provider }));
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setMutating(false);
    }
  };

  const copySnippet = async (id: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedId(id);
      toast.success(t("已复制到剪贴板"));
      window.setTimeout(() => {
        setCopiedId((cur) => (cur === id ? null : cur));
      }, 2000);
    } catch {
      toast.error(t("复制失败，请手动选中文本复制"));
    }
  };

  const groupedBuckets = useMemo(
    () => groupQuotaSnapshots(overview?.snapshots ?? [], groupBy),
    [overview?.snapshots, groupBy],
  );
  const peerSummary = useMemo(
    () => summarizePeerProbeCounts(overview?.peers ?? []),
    [overview?.peers],
  );

  const badge = moduleStateBadge(mod);
  const agyAuthorized =
    overview?.config.tier1_providers?.antigravity?.enabled ?? false;
  const currentIntervalMins = Math.max(
    15,
    Math.round((overview?.config.auto_refresh_interval_secs ?? 900) / 60),
  );

  return (
    <div className="mx-auto flex w-full max-w-5xl flex-col gap-4 p-4 sm:p-6">
      {/* 顶部总览栏与分组/刷新控制 */}
      <Card>
        <CardHeader className="pb-3">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex min-w-0 items-start gap-3">
              <div className="flex size-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface">
                <Gauge className="size-5" />
              </div>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <CardTitle className="text-base">{tr(mod.name)}</CardTitle>
                  <Badge variant={badge.variant}>{badge.label}</Badge>
                </div>
                <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                  {t(
                    "集中查看本机与可连通受信设备上的 AI Agent 5 小时限额与周限。默认仅被动读取本机静态文件，绝不读取或传输 OAuth 令牌。",
                  )}
                </p>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <div className="inline-flex rounded-lg border border-border bg-muted-surface/50 p-0.5">
                <Button
                  type="button"
                  size="sm"
                  variant={groupBy === "device" ? "secondary" : "ghost"}
                  onPress={() => setGroupBy("device")}
                >
                  {t("按机器")}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant={groupBy === "agent" ? "secondary" : "ghost"}
                  onPress={() => setGroupBy("agent")}
                >
                  {t("按 Agent 品牌")}
                </Button>
              </div>

              <Button
                type="button"
                size="sm"
                variant="outline"
                disabled={refreshing || mutating}
                onPress={() => void fetchOverview(true, "manual")}
              >
                <RefreshCw
                  data-icon="inline-start"
                  className={refreshing ? "animate-spin" : ""}
                />
                {refreshing ? t("正在刷新…") : t("手动刷新")}
              </Button>

              <Button
                type="button"
                size="sm"
                variant={showSettingsAndGuide ? "secondary" : "outline"}
                onPress={() => setShowSettingsAndGuide((v) => !v)}
              >
                <Shield data-icon="inline-start" />
                {t("安全护栏与指引")}
                {showSettingsAndGuide ? (
                  <ChevronUp className="ml-1 size-3.5" />
                ) : (
                  <ChevronDown className="ml-1 size-3.5" />
                )}
              </Button>
            </div>
          </div>
        </CardHeader>

        <CardContent className="border-t border-border/60 pt-3 text-xs text-muted-foreground">
          <div className="flex w-full flex-row flex-wrap items-center gap-2">
            <Badge variant="secondary" className="gap-1">
              <ShieldCheck className="size-3 text-emerald-500" aria-hidden="true" />
              {t("Tier-2 红线生效：零凭据抓取")}
            </Badge>
            {overview && (
              <>
                <Badge variant="outline">
                  {t("已连通远端：{{count}} 台", { count: peerSummary.okCount })}
                </Badge>
                {peerSummary.skippedCount > 0 && (
                  <Badge variant="outline">
                    {t("静默跳过（未启用/旧版）：{{count}} 台", {
                      count: peerSummary.skippedCount,
                    })}
                  </Badge>
                )}
                {peerSummary.offlineCount > 0 && (
                  <Badge variant="outline">
                    {t("离线设备：{{count}} 台", {
                      count: peerSummary.offlineCount,
                    })}
                  </Badge>
                )}
              </>
            )}
            <span className="ml-auto text-[11px]">
              {autoRefreshEnabled
                ? t("前景低频刷新：每 {{mins}} 分钟（+0～180s 抖动）", {
                    mins: currentIntervalMins,
                  })
                : t("默认策略：仅手动刷新 + 打开时沿用缓存")}
            </span>
          </div>
        </CardContent>
      </Card>

      {error && (
        <Alert variant="destructive">
          <AlertTriangle className="size-4" />
          <AlertTitle>{t("加载配额总览失败")}</AlertTitle>
          <AlertDescription className="text-xs">{error}</AlertDescription>
        </Alert>
      )}

      {/* 可展开的安全护栏设置与 Claude Code statusLine 一键指引 */}
      {showSettingsAndGuide && (
        <div className="flex flex-col gap-4">
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="flex items-center gap-2 text-sm">
                <Shield className="size-4" />
                {t("Tier-1 官方 CLI 探针授权与防封号频控")}
              </CardTitle>
            </CardHeader>
            <CardContent className="flex flex-col gap-4">
              <div className="flex items-start justify-between gap-4 rounded-lg border border-border bg-muted-surface/40 p-3.5">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-sm font-medium">
                      {t("Antigravity 官方 CLI 探针（agy usage --json）")}
                    </span>
                    <Badge variant={agyAuthorized ? "success" : "outline"}>
                      {agyAuthorized ? t("已授权") : t("默认关闭")}
                    </Badge>
                  </div>
                  <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                    {t(
                      "仅通过受限子进程调用官方 CLI（关闭 stdin、禁用自动更新与自动弹窗、10 秒硬超时），强制 >=15 分钟冷却与 403/429 瞬时熔断，零自动重试。",
                    )}
                  </p>
                </div>
                <Switch
                  aria-label={t("授权 Antigravity 官方 CLI 探针")}
                  isSelected={agyAuthorized}
                  onChange={(next) => {
                    if (mutating) return;
                    if (next && !agyAuthorized) {
                      setConfirmTier1(true);
                    } else {
                      void handleSetTier1(false);
                    }
                  }}
                >
                  <Switch.Content>
                    <Switch.Control>
                      <Switch.Thumb />
                    </Switch.Control>
                  </Switch.Content>
                </Switch>
              </div>

              <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
                <div className="flex items-start justify-between gap-4">
                  <div className="min-w-0 flex-1">
                    <div className="text-sm font-medium">
                      {t("低频前景自动刷新（可选，默认关闭）")}
                    </div>
                    <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                      {t(
                        "仅在主窗口处于前台活跃时按固定下限（>=15 分钟）+ 随机抖动（+0～180 秒）触发，唤醒或断线重连绝不突发请求。",
                      )}
                    </p>
                  </div>
                  <Switch
                    aria-label={t("低频前景自动刷新")}
                    isSelected={autoRefreshEnabled}
                    onChange={(next) => {
                      if (!mutating) void handleSetAutoRefresh(next);
                    }}
                  >
                    <Switch.Content>
                      <Switch.Control>
                        <Switch.Thumb />
                      </Switch.Control>
                    </Switch.Content>
                  </Switch>
                </div>

                {autoRefreshEnabled && (
                  <div className="flex flex-wrap items-center gap-2 border-t border-border/60 pt-2.5 text-xs">
                    <span className="text-muted-foreground">{t("最小刷新间隔：")}</span>
                    {AUTO_INTERVAL_OPTIONS_MINS.map((mins) => (
                      <Button
                        key={mins}
                        type="button"
                        size="sm"
                        variant={currentIntervalMins === mins ? "secondary" : "outline"}
                        disabled={mutating}
                        onPress={() => void handleSetAutoRefresh(true, mins)}
                      >
                        {t("{{value}} 分钟", { value: mins })}
                      </Button>
                    ))}
                  </div>
                )}
              </div>
            </CardContent>
          </Card>

          {guide && (
            <Card>
              <CardHeader className="pb-3">
                <CardTitle className="text-sm">
                  {t("Claude Code statusLine 只读快照一键指引")}
                </CardTitle>
              </CardHeader>
              <CardContent className="flex flex-col gap-3 text-xs">
                <p className="leading-relaxed text-muted-foreground">{guide.summary}</p>
                <div className="rounded-lg border border-border bg-muted-surface/40 p-3">
                  <div className="mb-1.5 flex items-center justify-between gap-2">
                    <span className="font-mono text-[11px] text-muted-foreground">
                      {guide.settings_path} → {guide.output_path}
                    </span>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onPress={() => void copySnippet("settings", guide.settings_snippet)}
                    >
                      {copiedId === "settings" ? (
                        <Check data-icon="inline-start" />
                      ) : (
                        <Copy data-icon="inline-start" />
                      )}
                      {t("复制片段")}
                    </Button>
                  </div>
                  <pre className="overflow-x-auto font-mono text-[11px] leading-relaxed">
                    {guide.settings_snippet}
                  </pre>
                </div>

                <div className="flex flex-wrap gap-2">
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onPress={() => void copySnippet("unix", guide.unix_command)}
                  >
                    {copiedId === "unix" ? (
                      <Check data-icon="inline-start" />
                    ) : (
                      <Copy data-icon="inline-start" />
                    )}
                    {t("复制 macOS / Linux 一键命令")}
                  </Button>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onPress={() => void copySnippet("win", guide.windows_command)}
                  >
                    {copiedId === "win" ? (
                      <Check data-icon="inline-start" />
                    ) : (
                      <Copy data-icon="inline-start" />
                    )}
                    {t("复制 Windows PowerShell 一键命令")}
                  </Button>
                </div>
              </CardContent>
            </Card>
          )}
        </div>
      )}

      {/* 主体看板区域 */}
      {loading && !overview ? (
        <div className="loading-state py-10" role="status">
          <LoaderCircle className="animate-spin" />
          {t("正在采集本机与可连通受信设备配额快照…")}
        </div>
      ) : (
        <div className="flex flex-col gap-5">
          {groupedBuckets.map((bucket) => (
            <section key={bucket.key} className="flex flex-col gap-2.5">
              <div className="flex items-center gap-2 px-0.5">
                {groupBy === "device" ? (
                  <Laptop className="size-4 text-muted-foreground" aria-hidden="true" />
                ) : null}
                <h3 className="text-sm font-semibold text-foreground">{bucket.title}</h3>
                {bucket.isLocal && (
                  <Badge variant="secondary" className="text-[11px]">
                    {t("当前设备")}
                  </Badge>
                )}
                {bucket.subtitle && (
                  <span className="font-mono text-[11px] text-muted-foreground">
                    {bucket.subtitle}
                  </span>
                )}
              </div>

              <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
                {bucket.items.map((snap) => (
                  <QuotaCard
                    key={`${snap.endpoint_id}:${snap.agent_kind}`}
                    snapshot={snap}
                    nowSecs={nowSecs}
                    showDeviceHeader={groupBy === "agent"}
                    busy={mutating || refreshing}
                    onResetBreaker={(p) => void handleResetBreaker(p)}
                    onOpenClaudeGuide={() => setShowSettingsAndGuide(true)}
                    onOpenGuardSettings={() => setShowSettingsAndGuide(true)}
                  />
                ))}
              </div>
            </section>
          ))}
        </div>
      )}

      {/* 命令行等效操作与模块宿主控制 */}
      <Card>
        <CardContent className="flex flex-col gap-3 pt-4">
          <div className="rounded-lg border border-border bg-muted-surface/40 p-3">
            <div className="mb-1.5 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
              <Terminal className="size-3.5" />
              {t("纯命令行等效操作")}
            </div>
            <pre className="overflow-x-auto font-mono text-xs leading-relaxed text-foreground">
              {[
                "p2pcli quota list --all --json",
                "p2pcli quota list --all --refresh",
                "p2pcli quota allow antigravity",
                "p2pcli quota guide claude",
              ].join("\n")}
            </pre>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
            <span>
              {t("本机模块数据：{{size}}", {
                size: mod.data_exists ? formatSize(mod.data_bytes) : t("未创建"),
              })}
            </span>
            <div className="flex flex-wrap items-center gap-2">
              <Button type="button" variant="outline" size="sm" onPress={onOpenSettings}>
                <Settings2 data-icon="inline-start" />
                {t("前往模块设置")}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={busy}
                onPress={onDisable}
              >
                <PowerOff data-icon="inline-start" />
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
          </div>
        </CardContent>
      </Card>

      {confirmTier1 && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("确认授权 Antigravity 官方 CLI 探针？")}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t(
                  "授权后将仅在您手动点击刷新（或额外开启低频前景刷新）时调用官方 `agy usage --json`（关闭 stdin、禁用自动更新、10s 硬超时）。系统强制 15 分钟冷却与 403/429 瞬时熔断且绝不自动重试，绝不读取 OAuth 令牌或 Cookie。",
                )}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button
                type="button"
                variant="outline"
                onPress={() => setConfirmTier1(false)}
              >
                {t("取消")}
              </Button>
              <Button
                type="button"
                onPress={() => {
                  setConfirmTier1(false);
                  void handleSetTier1(true);
                }}
              >
                {t("确认授权")}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}

      {confirmPurge && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("清除「{{name}}」的本机数据？", { name: tr(mod.name) })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t(
                  "将立即停用该子模块、停止全部关联任务并删除本机模块缓存目录与已确认状态。此操作不可恢复。",
                )}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button
                type="button"
                variant="outline"
                onPress={() => setConfirmPurge(false)}
              >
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
