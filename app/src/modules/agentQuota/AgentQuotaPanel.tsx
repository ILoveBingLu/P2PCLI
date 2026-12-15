import { useCallback, useEffect, useMemo, useState } from "react";
import { Switch } from "@heroui/react";
import {
  AlertTriangle,
  ArrowUpCircle,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  Eye,
  EyeOff,
  Gauge,
  Laptop,
  LoaderCircle,
  Power,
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
  platformLabel,
  type ClaudeStatusLineGuide,
  type QuotaOverview,
  type RefreshTrigger,
  type RemotePeerQuotaStatus,
} from "../../api";
import type { ModulePanelProps } from "../registry";
import { moduleStateBadge } from "../ModuleSlotOverview";
import { AgentIcon } from "@/components/Agent";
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
import { writeClipboardText } from "@/lib/clipboard";
import { QuotaCard, shortAvailabilityTag } from "./QuotaCard";
import {
  buildOrderedQuotaView,
  groupQuotaSnapshots,
  summarizePeerProbeDetails,
  type QuotaDisplayMode,
  type QuotaGroupBy,
  type QuotaVisibilityMode,
} from "./quotaHelpers";

const AUTO_REFRESH_CHECK_MS = 60_000;
const AUTO_INTERVAL_OPTIONS_MINS = [15, 30, 60];
const STORAGE_DISPLAY_MODE_KEY = "p2pcli.agentQuota.displayMode";
const STORAGE_VISIBILITY_KEY = "p2pcli.agentQuota.visibilityMode";

function loadStoredDisplayMode(): QuotaDisplayMode {
  try {
    const v = window.localStorage.getItem(STORAGE_DISPLAY_MODE_KEY);
    if (v === "used_first" || v === "remaining_first") return v;
  } catch {}
  return "remaining_first";
}

function loadStoredVisibilityMode(): QuotaVisibilityMode {
  try {
    const v = window.localStorage.getItem(STORAGE_VISIBILITY_KEY);
    if (v === "active_only" || v === "dim_inactive" || v === "all") return v;
  } catch {}
  return "active_only";
}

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
  const [displayMode, setDisplayMode] = useState<QuotaDisplayMode>(loadStoredDisplayMode);
  const [visibilityMode, setVisibilityMode] = useState<QuotaVisibilityMode>(
    loadStoredVisibilityMode,
  );
  const [expandedBucketKeys, setExpandedBucketKeys] = useState<Record<string, boolean>>({});
  const [showEmptyBuckets, setShowEmptyBuckets] = useState(false);
  const [showCliHelp, setShowCliHelp] = useState(false);
  const [showSettingsAndGuide, setShowSettingsAndGuide] = useState(false);
  const [confirmTier1, setConfirmTier1] = useState<"antigravity" | "codex" | null>(null);
  const [confirmRemoteTier1, setConfirmRemoteTier1] = useState<{
    endpointId: string;
    deviceName: string;
    provider: "antigravity" | "codex";
  } | null>(null);
  const [confirmPurge, setConfirmPurge] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [busyPeerId, setBusyPeerId] = useState<string | null>(null);
  const [batchEnabling, setBatchEnabling] = useState(false);
  const [showPeersCard, setShowPeersCard] = useState<boolean | null>(null);
  const [nowSecs, setNowSecs] = useState(() => Math.floor(Date.now() / 1000));

  const updateDisplayMode = (mode: QuotaDisplayMode) => {
    setDisplayMode(mode);
    try {
      window.localStorage.setItem(STORAGE_DISPLAY_MODE_KEY, mode);
    } catch {}
  };

  const updateVisibilityMode = (mode: QuotaVisibilityMode) => {
    setVisibilityMode(mode);
    if (mode !== "active_only") {
      setShowEmptyBuckets(false);
    }
    try {
      window.localStorage.setItem(STORAGE_VISIBILITY_KEY, mode);
    } catch {}
  };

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

  const handleSetTier1 = async (provider: "antigravity" | "codex", next: boolean) => {
    setMutating(true);
    try {
      await api.agentQuotaSetProviderEnabled(provider, next);
      const label = provider === "codex" ? "Codex" : "Antigravity";
      toast.success(
        next
          ? t("已显式授权 {{provider}} 官方 CLI 探针（仍受 15 分钟冷却与熔断保护）", {
              provider: label,
            })
          : t("已关闭 {{provider}} 官方 CLI 探针授权", { provider: label }),
      );
      await fetchOverview(next, next ? "manual" : "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setMutating(false);
    }
  };

  const handleInstallClaudeStatusline = async (
    endpointId: string | null,
    deviceName: string,
  ) => {
    if (endpointId) {
      setBusyPeerId(endpointId);
    } else {
      setMutating(true);
    }
    try {
      if (endpointId) {
        const res = await api.agentQuotaRemoteControl(endpointId, {
          op: "install_claude_statusline",
        });
        const chained = res.claude_install?.chained_existing ?? false;
        toast.success(
          chained
            ? t("已在「{{name}}」无损配置 Claude 采集钩子（已保留串联原命令）", {
                name: deviceName,
              })
            : t("已在「{{name}}」配置 Claude Code 配额采集钩子", { name: deviceName }),
        );
      } else {
        const rep = await api.agentQuotaInstallClaudeStatusline();
        toast.success(
          rep.chained_existing
            ? t("已无损安装本机 Claude 配额采集钩子（已保留串联原有 statusLine 命令）")
            : t("已在本机安装 Claude Code 配额采集钩子，下次交互自动生效"),
        );
      }
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      if (endpointId) {
        setBusyPeerId(null);
      } else {
        setMutating(false);
      }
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

  const handleRemoteEnable = async (peer: RemotePeerQuotaStatus) => {
    setBusyPeerId(peer.endpoint_id);
    try {
      const res = await api.agentQuotaRemoteControl(peer.endpoint_id, {
        op: "enable_module",
      });
      toast.success(
        t("已在「{{name}}」远程开启跨机配额总览（获取 {{count}} 项）", {
          name: peer.device_name,
          count: res.snapshots.length,
        }),
      );
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyPeerId(null);
    }
  };

  const handleRemoteEnableAll = async () => {
    const targets = (overview?.peers ?? []).filter(
      (p) => p.state === "module_disabled" && p.can_remote_manage,
    );
    if (targets.length === 0) return;
    setBatchEnabling(true);
    let succeeded = 0;
    let failed = 0;
    let lastError = "";
    try {
      for (const peer of targets) {
        try {
          await api.agentQuotaRemoteControl(peer.endpoint_id, {
            op: "enable_module",
          });
          succeeded += 1;
        } catch (e) {
          failed += 1;
          lastError = String(e);
        }
      }
      if (succeeded > 0 && failed === 0) {
        toast.success(t("已为 {{count}} 台受信远端开启配额模块", { count: succeeded }));
      } else if (succeeded > 0) {
        toast.notice(
          t("已开启 {{ok}} 台远端，{{fail}} 台失败：{{err}}", {
            ok: succeeded,
            fail: failed,
            err: lastError,
          }),
        );
      } else if (failed > 0) {
        toast.error(lastError);
      }
      await fetchOverview(false, "cached_only");
    } finally {
      setBatchEnabling(false);
    }
  };

  const handleRemoteRefresh = async (peer: RemotePeerQuotaStatus) => {
    setBusyPeerId(peer.endpoint_id);
    try {
      const res = await api.agentQuotaRemoteControl(peer.endpoint_id, {
        op: "refresh_manual",
        provider: null,
      });
      if (res.refresh_outcome.skipped_reasons.length > 0) {
        toast.notice(
          t("「{{name}}」部分探针受防封号护栏跳过（冷却期 / 熔断 / 未授权）", {
            name: peer.device_name,
          }),
        );
      } else {
        toast.success(t("已刷新「{{name}}」配额快照", { name: peer.device_name }));
      }
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyPeerId(null);
    }
  };

  const handleRemoteAuthorizeTier1 = async (
    endpointId: string,
    deviceName: string,
    provider: "antigravity" | "codex",
  ) => {
    setBusyPeerId(endpointId);
    const label = provider === "codex" ? "Codex" : "Antigravity";
    try {
      const res = await api.agentQuotaRemoteControl(endpointId, {
        op: "set_tier1_provider",
        provider,
        enabled: true,
      });
      if (res.refresh_outcome.skipped_reasons.length > 0) {
        toast.notice(
          t("已在「{{name}}」授权 {{provider}} 探针，但本次刷新受护栏跳过", {
            name: deviceName,
            provider: label,
          }),
        );
      } else {
        toast.success(
          t("已在「{{name}}」授权并探测 {{provider}} 官方 CLI", {
            name: deviceName,
            provider: label,
          }),
        );
      }
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyPeerId(null);
    }
  };

  const handleRemoteResetBreaker = async (endpointId: string, provider: string) => {
    setBusyPeerId(endpointId);
    try {
      await api.agentQuotaRemoteControl(endpointId, {
        op: "reset_breaker",
        provider,
      });
      toast.success(t("已手动解除「{{provider}}」熔断状态", { provider }));
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyPeerId(null);
    }
  };

  const handleRemoteUpdate = async (peer: RemotePeerQuotaStatus) => {
    setBusyPeerId(peer.endpoint_id);
    try {
      const res = await api.versionSyncRemoteUpdate({
        target: peer.endpoint_id,
        force: true,
        allowChannelMismatch: false,
        queueOffline: true,
        allowExecFallback: true,
        notifyOnly: false,
      });
      const first = res.results[0];
      if (!first) {
        toast.notice(t("未返回执行结果，请确认设备处于可连通状态"));
      } else if (first.outcome === "update_started" || first.outcome === "notified") {
        toast.success(
          first.detail ||
            t("已在「{{name}}」启动官方远程更新", { name: peer.device_name }),
        );
      } else if (first.outcome === "offline_queued") {
        toast.notice(
          t("已排队等待「{{name}}」上线后自动执行官方更新", { name: peer.device_name }),
        );
      } else if (first.outcome === "failed" || first.outcome === "rejected_not_trusted") {
        toast.error(first.detail || t("远程更新失败：{{outcome}}", { outcome: first.outcome }));
      } else {
        toast.notice(
          first.detail || t("版本更新结果：{{outcome}}", { outcome: first.outcome }),
        );
      }
      await fetchOverview(false, "cached_only");
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyPeerId(null);
    }
  };

  const copyLegacyUpgradeGuide = async (peer: RemotePeerQuotaStatus) => {
    const snippet =
      "# 请在对方设备升级 P2PCLI Canary 至最新版：https://github.com/ILoveBingLu/P2PCLI/releases/tag/canary";
    await copySnippet(`upgrade-${peer.endpoint_id}`, snippet);
  };

  const copySnippet = async (id: string, text: string) => {
    try {
      await writeClipboardText(text);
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
  const orderedView = useMemo(
    () => buildOrderedQuotaView(groupedBuckets, visibilityMode),
    [groupedBuckets, visibilityMode],
  );
  const peerDetails = useMemo(
    () => summarizePeerProbeDetails(overview?.peers ?? []),
    [overview?.peers],
  );
  const peerByEndpoint = useMemo(() => {
    const map = new Map<string, RemotePeerQuotaStatus>();
    for (const p of overview?.peers ?? []) {
      map.set(p.endpoint_id, p);
    }
    return map;
  }, [overview?.peers]);
  const peersExpanded =
    showPeersCard ??
    (peerDetails.okCount === 0 ||
      peerDetails.disabledCount > 0 ||
      peerDetails.legacyCount > 0 ||
      peerDetails.notPairedCount > 0);

  const badge = moduleStateBadge(mod);
  const agyAuthorized =
    overview?.config.tier1_providers?.antigravity?.enabled ?? false;
  const codexAuthorized =
    overview?.config.tier1_providers?.codex?.enabled ?? false;
  const currentIntervalMins = Math.max(
    15,
    Math.round((overview?.config.auto_refresh_interval_secs ?? 900) / 60),
  );

  const renderCard = (snap: QuotaOverview["snapshots"][number], compactInactive: boolean) => {
    const peerMeta = peerByEndpoint.get(snap.endpoint_id);
    const canRemoteManage = Boolean(peerMeta?.can_remote_manage);
    return (
      <QuotaCard
        key={`${snap.endpoint_id}:${snap.agent_kind}`}
        snapshot={snap}
        nowSecs={nowSecs}
        showDeviceHeader={groupBy === "agent"}
        displayMode={displayMode}
        compactInactive={compactInactive}
        busy={
          mutating ||
          refreshing ||
          batchEnabling ||
          busyPeerId === snap.endpoint_id
        }
        canRemoteManage={canRemoteManage}
        onResetBreaker={(p) =>
          snap.is_local
            ? void handleResetBreaker(p)
            : void handleRemoteResetBreaker(snap.endpoint_id, p)
        }
        onAuthorizeTier1={(provider) => {
          if (snap.is_local) {
            setConfirmTier1(provider);
          } else {
            setConfirmRemoteTier1({
              endpointId: snap.endpoint_id,
              deviceName: snap.device_name,
              provider,
            });
          }
        }}
        onInstallClaudeStatusline={() =>
          void handleInstallClaudeStatusline(
            snap.is_local ? null : snap.endpoint_id,
            snap.device_name,
          )
        }
        onOpenClaudeGuide={() => setShowSettingsAndGuide(true)}
      />
    );
  };

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-3.5 p-4 sm:p-5">
      {/* 顶部总览栏与分组 / 剩余优先 / 空项过滤开关 */}
      <Card>
        <CardHeader className="px-4 py-3 pb-2.5">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex min-w-0 items-start gap-2.5">
              <div className="flex size-9 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface">
                <Gauge className="size-4.5" />
              </div>
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <CardTitle className="text-base">{tr(mod.name)}</CardTitle>
                  <Badge variant={badge.variant}>{badge.label}</Badge>
                </div>
                <p className="mt-0.5 text-xs leading-relaxed text-muted-foreground">
                  {t(
                    "统一汇总本机与跨机 P2PCLI 设备的订阅窗口、预算、积分与 Token 用量（默认剩余优先、零凭据抓取）。",
                  )}
                </p>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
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

        <CardContent className="flex flex-col gap-2.5 border-t border-border/60 px-4 py-2.5 text-xs text-muted-foreground">
          {/* 紧凑视图控制条：分组方式 + 剩余/已用视角 + 空项过滤三态开关 */}
          <div className="flex w-full flex-row flex-wrap items-center gap-2">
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

            <div
              className="inline-flex rounded-lg border border-border bg-muted-surface/50 p-0.5"
              aria-label={t("配额数值优先显示方式")}
            >
              <Button
                type="button"
                size="sm"
                variant={displayMode === "remaining_first" ? "secondary" : "ghost"}
                onPress={() => updateDisplayMode("remaining_first")}
              >
                {t("剩余优先")}
              </Button>
              <Button
                type="button"
                size="sm"
                variant={displayMode === "used_first" ? "secondary" : "ghost"}
                onPress={() => updateDisplayMode("used_first")}
              >
                {t("已用优先")}
              </Button>
            </div>

            <div
              className="inline-flex rounded-lg border border-border bg-muted-surface/50 p-0.5"
              aria-label={t("无数据项显示策略")}
            >
              <Button
                type="button"
                size="sm"
                variant={visibilityMode === "active_only" ? "secondary" : "ghost"}
                onPress={() => updateVisibilityMode("active_only")}
              >
                <EyeOff data-icon="inline-start" />
                {t("仅有效")}
              </Button>
              <Button
                type="button"
                size="sm"
                variant={visibilityMode === "dim_inactive" ? "secondary" : "ghost"}
                onPress={() => updateVisibilityMode("dim_inactive")}
              >
                {t("淡化置后")}
              </Button>
              <Button
                type="button"
                size="sm"
                variant={visibilityMode === "all" ? "secondary" : "ghost"}
                onPress={() => updateVisibilityMode("all")}
              >
                <Eye data-icon="inline-start" />
                {t("全部")}
              </Button>
            </div>

            <div className="ml-auto flex flex-row flex-wrap items-center gap-1.5">
              <Badge variant="secondary" className="gap-1">
                <ShieldCheck className="size-3 text-emerald-500" aria-hidden="true" />
                {t("有效 {{active}} 项", { active: orderedView.totalActiveCards })}
              </Badge>
              {orderedView.totalInactiveCards > 0 && (
                <Badge variant="outline">
                  {t("无数据 {{inactive}} 项", {
                    inactive: orderedView.totalInactiveCards,
                  })}
                </Badge>
              )}
              {overview && (
                <Badge variant="outline">
                  {t("远端已连通 {{count}} 台", { count: peerDetails.okCount })}
                </Badge>
              )}
            </div>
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
        <div className="flex flex-col gap-3.5">
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="flex items-center gap-2 text-sm">
                <Shield className="size-4" />
                {t("Tier-1 官方 CLI 探针授权与防封号频控")}
              </CardTitle>
            </CardHeader>
            <CardContent className="flex flex-col gap-3.5">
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
                      "仅通过受限子进程调用官方 CLI（关闭 stdin、禁用自动更新与自动弹窗、30 秒硬超时并继承系统代理），强制 >=15 分钟成功冷却与 403/429 瞬时熔断，零自动重试。",
                    )}
                  </p>
                </div>
                <Switch
                  aria-label={t("授权 Antigravity 官方 CLI 探针")}
                  isSelected={agyAuthorized}
                  onChange={(next) => {
                    if (mutating) return;
                    if (next && !agyAuthorized) {
                      setConfirmTier1("antigravity");
                    } else {
                      void handleSetTier1("antigravity", false);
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

              <div className="flex items-start justify-between gap-4 rounded-lg border border-border bg-muted-surface/40 p-3.5">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-sm font-medium">
                      {t("Codex 官方 CLI 订阅探针（codex app-server）")}
                    </span>
                    <Badge variant={codexAuthorized ? "success" : "outline"}>
                      {codexAuthorized ? t("已授权") : t("默认关闭")}
                    </Badge>
                  </div>
                  <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                    {t(
                      "当本机尚未运行新会话写日志时，通过官方 `codex app-server --stdio` 只读读取订阅 5h/7d 限额（ChatGPT 订阅账号适用，30 秒硬超时，遵循 >=15 分钟冷却与熔断保护）。",
                    )}
                  </p>
                </div>
                <Switch
                  aria-label={t("授权 Codex 官方 CLI 探针")}
                  isSelected={codexAuthorized}
                  onChange={(next) => {
                    if (mutating) return;
                    if (next && !codexAuthorized) {
                      setConfirmTier1("codex");
                    } else {
                      void handleSetTier1("codex", false);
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
                    variant="default"
                    disabled={mutating}
                    onPress={() => void handleInstallClaudeStatusline(null, "")}
                  >
                    {t("在本机一键无损配置 Claude 采集")}
                  </Button>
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

      {/* 远端设备配额接入状态：全员接入时自动收起为一行，避免挤占首屏 */}
      {overview && overview.peers.length > 0 && (
        <Card>
          <CardHeader className="px-4 py-2.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <CardTitle className="text-sm">
                  {t("远端设备配额接入状态")}
                </CardTitle>
                <Badge variant="secondary" className="text-[11px]">
                  {t("共 {{count}} 台", { count: overview.peers.length })}
                </Badge>
                {peerDetails.disabledCount > 0 && (
                  <Badge variant="warning" className="text-[11px]">
                    {t("未启用模块：{{count}} 台", { count: peerDetails.disabledCount })}
                  </Badge>
                )}
                {peerDetails.legacyCount > 0 && (
                  <Badge variant="outline" className="text-[11px]">
                    {t("旧版未支持：{{count}} 台", { count: peerDetails.legacyCount })}
                  </Badge>
                )}
                {peerDetails.offlineCount > 0 && (
                  <Badge variant="outline" className="text-[11px]">
                    {t("离线设备：{{count}} 台", { count: peerDetails.offlineCount })}
                  </Badge>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {peerDetails.remoteManageableDisabledCount > 0 && (
                  <Button
                    type="button"
                    size="sm"
                    variant="secondary"
                    disabled={batchEnabling || busyPeerId !== null || refreshing}
                    onPress={() => void handleRemoteEnableAll()}
                  >
                    <Power data-icon="inline-start" />
                    {batchEnabling
                      ? t("正在批量开启…")
                      : t("一键开启全部受信远端（{{count}}）", {
                          count: peerDetails.remoteManageableDisabledCount,
                        })}
                  </Button>
                )}
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  onPress={() => setShowPeersCard(!peersExpanded)}
                >
                  {peersExpanded ? t("收起") : t("展开明细")}
                  {peersExpanded ? (
                    <ChevronUp className="ml-1 size-3.5" />
                  ) : (
                    <ChevronDown className="ml-1 size-3.5" />
                  )}
                </Button>
              </div>
            </div>
          </CardHeader>

          {peersExpanded && (
            <CardContent className="flex flex-col gap-2 px-4 pb-3 pt-0">
              {overview.peers.map((peer) => {
                const peerBusy = busyPeerId === peer.endpoint_id || batchEnabling;
                return (
                  <div
                    key={peer.endpoint_id}
                    className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-muted-surface/40 px-3 py-2"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="truncate text-xs font-medium text-foreground">
                          {peer.device_name}
                        </span>
                        <span className="text-[11px] text-muted-foreground">
                          {platformLabel(peer.platform)}
                        </span>
                        <span className="font-mono text-[10px] text-muted-foreground">
                          {peer.endpoint_id.slice(0, 8)}
                        </span>
                        {peer.trusted ? (
                          <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                            {t("受信")}
                          </Badge>
                        ) : peer.can_remote_manage ? (
                          <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                            {t("已配对")}
                          </Badge>
                        ) : (
                          <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                            {t("未加信任")}
                          </Badge>
                        )}
                        {peer.remote_version ? (
                          <Badge
                            variant="secondary"
                            className="px-1.5 py-0 font-mono text-[10px]"
                          >
                            {`v${peer.remote_version}`}
                          </Badge>
                        ) : (
                          <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                            {t("旧版（未上报版本）")}
                          </Badge>
                        )}
                        {peer.state === "ok" && (
                          <Badge variant="success" className="px-1.5 py-0 text-[10px]">
                            {t("已接入（{{count}} 项）", { count: peer.snapshot_count })}
                          </Badge>
                        )}
                        {peer.state === "module_disabled" && (
                          <Badge variant="warning" className="px-1.5 py-0 text-[10px]">
                            {t("未启用模块")}
                          </Badge>
                        )}
                        {peer.state === "old_version_or_unsupported" && (
                          <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                            {t("旧版未支持")}
                          </Badge>
                        )}
                        {peer.state === "not_paired" && (
                          <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                            {t("未配对")}
                          </Badge>
                        )}
                        {(peer.state === "offline" || peer.state === "error") && (
                          <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                            {peer.state === "offline" ? t("离线") : t("探针异常")}
                          </Badge>
                        )}
                      </div>
                      <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
                        {peer.state === "ok"
                          ? peer.tier1_antigravity_authorized
                            ? t("已同步实时/缓存配额快照（含 Antigravity 探针授权）")
                            : t("已同步被动只读配额；若需查看 Antigravity，可授权官方 CLI 探针")
                          : peer.state === "module_disabled"
                            ? peer.can_remote_manage
                              ? t("对方已升级且与本机已配对／互信，支持直接一键远程开启「跨机 Agent 配额总览」。")
                              : t("对方暂未启用此模块；请在对方设备的「设置 → 可选子模块」开启，或完成配对后远程开启。")
                            : peer.state === "old_version_or_unsupported"
                              ? peer.remote_version
                                ? t("对方当前运行 v{{ver}}，尚未包含跨机配额能力，可直接点击一键远程更新至最新 Canary。", {
                                    ver: peer.remote_version,
                                  })
                                : t("对方运行的旧版 P2PCLI 尚未包含版本探查与跨机配额，可直接点击一键远程更新或复制升级指引。")
                              : peer.state === "not_paired"
                                ? t("本机尚未与对方完成配对或已被撤销，无法读取其配额。")
                                : peer.state === "offline"
                                  ? t("设备当前离线或尚未建立连接，上线后点击「手动刷新」即可拉取。")
                                  : t("远端探针执行异常，可稍后点击「手动刷新」重试。")}
                      </p>
                    </div>

                    <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                      {peer.state === "module_disabled" && peer.can_remote_manage && (
                        <Button
                          type="button"
                          size="sm"
                          variant="default"
                          disabled={peerBusy || mutating}
                          onPress={() => void handleRemoteEnable(peer)}
                        >
                          <Power data-icon="inline-start" />
                          {t("一键远程开启")}
                        </Button>
                      )}
                      {peer.state === "ok" && peer.can_remote_manage && (
                        <>
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            disabled={peerBusy || mutating || refreshing}
                            onPress={() => void handleRemoteRefresh(peer)}
                          >
                            <RefreshCw
                              data-icon="inline-start"
                              className={peerBusy ? "animate-spin" : ""}
                            />
                            {t("刷新")}
                          </Button>
                          {!peer.tier1_antigravity_authorized && (
                            <Button
                              type="button"
                              size="sm"
                              variant="outline"
                              disabled={peerBusy || mutating}
                              onPress={() =>
                                setConfirmRemoteTier1({
                                  endpointId: peer.endpoint_id,
                                  deviceName: peer.device_name,
                                  provider: "antigravity",
                                })
                              }
                            >
                              <Shield data-icon="inline-start" />
                              {t("授权 Antigravity")}
                            </Button>
                          )}
                        </>
                      )}
                      {peer.state === "old_version_or_unsupported" && (
                        <>
                          <Button
                            type="button"
                            size="sm"
                            variant="default"
                            disabled={peerBusy || mutating}
                            onPress={() => void handleRemoteUpdate(peer)}
                          >
                            <ArrowUpCircle data-icon="inline-start" />
                            {t("一键远程更新")}
                          </Button>
                          {!peer.remote_version && (
                            <Button
                              type="button"
                              size="sm"
                              variant="outline"
                              onPress={() => void copyLegacyUpgradeGuide(peer)}
                            >
                              <Copy data-icon="inline-start" />
                              {copiedId === `upgrade-${peer.endpoint_id}`
                                ? t("已复制指引")
                                : t("复制更新指引")}
                            </Button>
                          )}
                        </>
                      )}
                    </div>
                  </div>
                );
              })}
            </CardContent>
          )}
        </Card>
      )}

      {/* 主体看板区域 */}
      {loading && !overview ? (
        <div className="loading-state py-10" role="status">
          <LoaderCircle className="animate-spin" />
          {t("正在采集本机与可连通受信设备配额快照…")}
        </div>
      ) : (
        <div className="flex flex-col gap-4">
          {orderedView.totalActiveCards === 0 && (overview?.peers.length ?? 0) > 0 && (
            <Alert>
              <AlertTriangle className="size-4" />
              <AlertTitle>{t("当前设备与在线远端均未产生可展示的 AI 配额")}</AlertTitle>
              <AlertDescription className="text-xs">
                {t(
                  "本机暂未检测到活跃 AI 配额（未安装对应工具或仅有过期记录）。请在上方「远端设备配额接入状态」一键开启受信设备，或先更新旧版远端至最新 Canary。",
                )}
              </AlertDescription>
            </Alert>
          )}

          {orderedView.visibleBuckets.map((bucket) => {
            const bucketExpanded = Boolean(expandedBucketKeys[bucket.key]);
            const isDimEmptyBucket =
              visibilityMode === "dim_inactive" && bucket.activeItems.length === 0;
            const showInactiveInline =
              visibilityMode === "all" ||
              visibilityMode === "dim_inactive" ||
              bucket.activeItems.length === 0 ||
              bucketExpanded;
            const inactiveDimmed = visibilityMode === "dim_inactive";

            return (
              <section
                key={bucket.key}
                className={`flex flex-col gap-2 ${isDimEmptyBucket ? "opacity-75" : ""}`}
              >
                <div className="flex flex-wrap items-center justify-between gap-2 px-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    {groupBy === "device" ? (
                      <Laptop className="size-4 text-muted-foreground" aria-hidden="true" />
                    ) : bucket.agentKind ? (
                      <AgentIcon kind={bucket.agentKind} className="size-4" />
                    ) : null}
                    <h3 className="text-sm font-semibold text-foreground">{bucket.title}</h3>
                    {bucket.isLocal && (
                      <Badge variant="secondary" className="text-[10px]">
                        {t("当前设备")}
                      </Badge>
                    )}
                    {bucket.subtitle && (
                      <span className="font-mono text-[11px] text-muted-foreground">
                        {bucket.subtitle}
                      </span>
                    )}
                    <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                      {t("{{active}} 项有效", { active: bucket.activeItems.length })}
                    </Badge>
                  </div>

                  {visibilityMode === "active_only" &&
                    bucket.activeItems.length > 0 &&
                    bucket.inactiveItems.length > 0 && (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        onPress={() =>
                          setExpandedBucketKeys((prev) => ({
                            ...prev,
                            [bucket.key]: !prev[bucket.key],
                          }))
                        }
                      >
                        {bucketExpanded
                          ? t("收起 {{count}} 项无数据", {
                              count: bucket.inactiveItems.length,
                            })
                          : t("展开 {{count}} 项无数据", {
                              count: bucket.inactiveItems.length,
                            })}
                        {bucketExpanded ? (
                          <ChevronUp className="ml-1 size-3.5" />
                        ) : (
                          <ChevronDown className="ml-1 size-3.5" />
                        )}
                      </Button>
                    )}
                </div>

                {bucket.activeItems.length > 0 && (
                  <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
                    {bucket.activeItems.map((snap) => renderCard(snap, false))}
                  </div>
                )}

                {bucket.inactiveItems.length > 0 &&
                  (showInactiveInline ? (
                    <div
                      className={
                        inactiveDimmed
                          ? "grid grid-cols-1 gap-2 lg:grid-cols-2"
                          : "grid grid-cols-1 gap-2.5 lg:grid-cols-2"
                      }
                    >
                      {bucket.inactiveItems.map((snap) =>
                        renderCard(snap, inactiveDimmed || bucketExpanded),
                      )}
                    </div>
                  ) : (
                    <div className="flex flex-wrap items-center gap-1.5 rounded-md border border-dashed border-border/70 bg-muted-surface/20 px-2.5 py-1.5 text-[11px] text-muted-foreground">
                      <span>{t("已隐藏无数据项：")}</span>
                      {bucket.inactiveItems.map((snap) => (
                        <span
                          key={`${snap.endpoint_id}:${snap.agent_kind}`}
                          className="rounded bg-muted-surface/80 px-1.5 py-0.5 text-[10px]"
                        >
                          {groupBy === "agent" ? snap.device_name : snap.agent_name}（
                          {shortAvailabilityTag(snap)}）
                        </span>
                      ))}
                    </div>
                  ))}
              </section>
            );
          })}

          {/* 仅有效模式下：完全无数据的空机器 / 空 Agent 分组收拢在底部一行，一键展开 */}
          {orderedView.hiddenEmptyBuckets.length > 0 && (
            <div className="flex flex-col gap-2.5 rounded-lg border border-dashed border-border bg-muted-surface/25 px-3.5 py-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="flex flex-wrap items-center gap-1.5 text-muted-foreground">
                  <EyeOff className="size-3.5 shrink-0" aria-hidden="true" />
                  <span>
                    {t("已折叠 {{count}} 个暂无有效数据的分组：", {
                      count: orderedView.hiddenEmptyBuckets.length,
                    })}
                  </span>
                  {orderedView.hiddenEmptyBuckets.map((b) => (
                    <Badge key={b.key} variant="outline" className="px-1.5 py-0 text-[10px]">
                      {b.title}
                    </Badge>
                  ))}
                </div>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  onPress={() => setShowEmptyBuckets((v) => !v)}
                >
                  {showEmptyBuckets ? t("收起空分组") : t("展开空分组")}
                  {showEmptyBuckets ? (
                    <ChevronUp className="ml-1 size-3.5" />
                  ) : (
                    <ChevronDown className="ml-1 size-3.5" />
                  )}
                </Button>
              </div>

              {showEmptyBuckets && (
                <div className="flex flex-col gap-3 border-t border-border/60 pt-2.5">
                  {orderedView.hiddenEmptyBuckets.map((bucket) => (
                    <div key={bucket.key} className="flex flex-col gap-1.5">
                      <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                        {groupBy === "device" ? (
                          <Laptop className="size-3.5" aria-hidden="true" />
                        ) : bucket.agentKind ? (
                          <AgentIcon kind={bucket.agentKind} className="size-3.5" />
                        ) : null}
                        <span>{bucket.title}</span>
                      </div>
                      <div className="grid grid-cols-1 gap-2 lg:grid-cols-2">
                        {bucket.inactiveItems.map((snap) => renderCard(snap, true))}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {/* 底部模块宿主控制（命令行示例默认折叠，保持首屏精炼） */}
      <Card>
        <CardContent className="flex flex-col gap-2.5 px-4 py-3">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
            <div className="flex flex-wrap items-center gap-2">
              <span>
                {t("本机模块数据：{{size}}", {
                  size: mod.data_exists ? formatSize(mod.data_bytes) : t("未创建"),
                })}
              </span>
              <span className="text-[11px]">
                {autoRefreshEnabled
                  ? t("前景低频刷新：每 {{mins}} 分钟（+0～180s 抖动）", {
                      mins: currentIntervalMins,
                    })
                  : t("默认策略：仅手动刷新 + 打开时沿用缓存")}
              </span>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              <Button
                type="button"
                variant="ghost"
                size="sm"
                onPress={() => setShowCliHelp((v) => !v)}
              >
                <Terminal data-icon="inline-start" />
                {showCliHelp ? t("收起 CLI 命令") : t("CLI 等效命令")}
              </Button>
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

          {showCliHelp && (
            <div className="rounded-lg border border-border bg-muted-surface/40 p-3">
              <div className="mb-1.5 flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                <Terminal className="size-3.5" />
                {t("纯命令行等效操作")}
              </div>
              <pre className="overflow-x-auto font-mono text-xs leading-relaxed text-foreground">
                {[
                  "p2pcli-canary quota list --all --active-only",
                  "p2pcli-canary quota list --all --refresh --json",
                  "p2pcli-canary quota allow antigravity",
                  "p2pcli-canary quota allow codex",
                  "p2pcli-canary quota setup claude",
                  "p2pcli-canary quota remote enable <device>",
                  "p2pcli-canary quota remote allow <device> antigravity",
                  "p2pcli-canary quota remote setup-claude <device>",
                  "p2pcli-canary quota guide claude",
                ].join("\n")}
              </pre>
            </div>
          )}
        </CardContent>
      </Card>

      {confirmTier1 && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {confirmTier1 === "codex"
                  ? t("确认授权 Codex 官方 CLI 订阅探针？")
                  : t("确认授权 Antigravity 官方 CLI 探针？")}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {confirmTier1 === "codex"
                  ? t(
                      "授权后将仅在您手动点击刷新时调用官方 `codex app-server` 读取订阅限额（30s 硬超时，强制 15 分钟冷却与 403/429 瞬时熔断），绝不读取 auth.json 令牌，API Key 模式不会消耗订阅配额。",
                    )
                  : t(
                      "授权后将仅在您手动点击刷新（或额外开启低频前景刷新）时调用官方 `agy usage --json`（关闭 stdin、禁用自动更新、30s 硬超时并继承系统代理）。系统强制 15 分钟冷却与 403/429 瞬时熔断且绝不自动重试，绝不读取 OAuth 令牌或 Cookie。",
                    )}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button
                type="button"
                variant="outline"
                onPress={() => setConfirmTier1(null)}
              >
                {t("取消")}
              </Button>
              <Button
                type="button"
                onPress={() => {
                  const prov = confirmTier1;
                  setConfirmTier1(null);
                  void handleSetTier1(prov, true);
                }}
              >
                {t("确认授权")}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}

      {confirmRemoteTier1 && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {confirmRemoteTier1.provider === "codex"
                  ? t("确认在远端「{{name}}」授权 Codex 官方 CLI 探针？", {
                      name: confirmRemoteTier1.deviceName,
                    })
                  : t("确认在远端「{{name}}」授权 Antigravity 官方 CLI 探针？", {
                      name: confirmRemoteTier1.deviceName,
                    })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {confirmRemoteTier1.provider === "codex"
                  ? t(
                      "授权后将通知对方设备在手动刷新时调用官方 `codex app-server` 读取订阅限额（30s 硬超时、15 分钟冷却与 403/429 熔断保护），绝不读取本地凭证文件。",
                    )
                  : t(
                      "授权后将通知对方设备仅在您手动点击刷新时调用官方 `agy usage --json`（关闭 stdin、禁用自动更新、30s 硬超时），同样强制 15 分钟冷却与 403/429 瞬时熔断，绝不读取 OAuth 令牌或 Cookie。",
                    )}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button
                type="button"
                variant="outline"
                onPress={() => setConfirmRemoteTier1(null)}
              >
                {t("取消")}
              </Button>
              <Button
                type="button"
                onPress={() => {
                  const target = confirmRemoteTier1;
                  setConfirmRemoteTier1(null);
                  void handleRemoteAuthorizeTier1(
                    target.endpointId,
                    target.deviceName,
                    target.provider,
                  );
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
