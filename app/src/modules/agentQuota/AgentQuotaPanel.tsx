import { useCallback, useEffect, useMemo, useState } from "react";
import { Switch } from "@heroui/react";
import {
  Activity,
  AlertTriangle,
  Archive,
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
  Search,
  Settings2,
  Shield,
  Sparkles,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import {
  api,
  formatSize,
  platformLabel,
  type AgentQuotaSnapshot,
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
import { QuotaCard, type QuotaCardDensity } from "./QuotaCard";
import {
  buildOrderedQuotaView,
  buildSmartQuotaOverview,
  classifySnapshotTier,
  groupQuotaSnapshots,
  matchesQuotaSearch,
  snapshotIsActionableInactive,
  snapshotKey,
  summarizePeerProbeDetails,
  type QuotaDisplayMode,
  type QuotaViewMode,
  type QuotaVisibilityMode,
} from "./quotaHelpers";

const AUTO_REFRESH_CHECK_MS = 60_000;
const AUTO_INTERVAL_OPTIONS_MINS = [15, 30, 60];
const STORAGE_VIEW_MODE_KEY = "p2pcli.agentQuota.viewMode";
const STORAGE_DISPLAY_MODE_KEY = "p2pcli.agentQuota.displayMode";
const STORAGE_VISIBILITY_KEY = "p2pcli.agentQuota.visibilityMode";
const STORAGE_PINNED_KEYS = "p2pcli.agentQuota.pinnedKeys";

function loadStoredViewMode(): QuotaViewMode {
  try {
    const v = window.localStorage.getItem(STORAGE_VIEW_MODE_KEY);
    if (v === "overview" || v === "device" || v === "agent") return v;
  } catch {}
  return "overview";
}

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
    if (v === "active_only" || v === "with_history" || v === "all") return v;
    if (v === "dim_inactive") return "with_history";
  } catch {}
  return "active_only";
}

function loadStoredPinnedKeys(): string[] {
  try {
    const raw = window.localStorage.getItem(STORAGE_PINNED_KEYS);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (Array.isArray(parsed)) {
      return parsed.filter((x): x is string => typeof x === "string" && x.length > 0);
    }
  } catch {}
  return [];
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
  const [viewMode, setViewMode] = useState<QuotaViewMode>(loadStoredViewMode);
  const [displayMode, setDisplayMode] = useState<QuotaDisplayMode>(loadStoredDisplayMode);
  const [visibilityMode, setVisibilityMode] = useState<QuotaVisibilityMode>(
    loadStoredVisibilityMode,
  );
  const [pinnedList, setPinnedList] = useState<string[]>(loadStoredPinnedKeys);
  const [searchQuery, setSearchQuery] = useState("");
  const [expandedBucketKeys, setExpandedBucketKeys] = useState<Record<string, boolean>>({});
  const [showArchiveDrawer, setShowArchiveDrawer] = useState(false);
  const [showInactiveDrawer, setShowInactiveDrawer] = useState(false);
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

  const pinnedSet = useMemo(() => new Set(pinnedList), [pinnedList]);

  const updateViewMode = (mode: QuotaViewMode) => {
    setViewMode(mode);
    try {
      window.localStorage.setItem(STORAGE_VIEW_MODE_KEY, mode);
    } catch {}
  };

  const updateDisplayMode = (mode: QuotaDisplayMode) => {
    setDisplayMode(mode);
    try {
      window.localStorage.setItem(STORAGE_DISPLAY_MODE_KEY, mode);
    } catch {}
  };

  const updateVisibilityMode = (mode: QuotaVisibilityMode) => {
    setVisibilityMode(mode);
    if (mode !== "active_only") {
      setShowArchiveDrawer(false);
    }
    if (mode === "all") {
      setShowInactiveDrawer(false);
    }
    try {
      window.localStorage.setItem(STORAGE_VISIBILITY_KEY, mode);
    } catch {}
  };

  const togglePinSnapshot = useCallback((snap: AgentQuotaSnapshot) => {
    const key = snapshotKey(snap);
    setPinnedList((prev) => {
      const exists = prev.includes(key);
      const next = exists ? prev.filter((k) => k !== key) : [key, ...prev];
      try {
        window.localStorage.setItem(STORAGE_PINNED_KEYS, JSON.stringify(next));
      } catch {}
      return next;
    });
  }, []);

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
        toast.error(
          first.detail || t("远程更新失败：{{outcome}}", { outcome: first.outcome }),
        );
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

  const isSearching = searchQuery.trim().length > 0;
  const allSnapshots = overview?.snapshots ?? [];
  const filteredSnapshots = useMemo(
    () =>
      isSearching
        ? allSnapshots.filter((s) => matchesQuotaSearch(s, searchQuery))
        : allSnapshots,
    [allSnapshots, isSearching, searchQuery],
  );

  const smartOverview = useMemo(
    () =>
      buildSmartQuotaOverview(allSnapshots, nowSecs, {
        pinnedKeys: pinnedSet,
        searchQuery,
      }),
    [allSnapshots, nowSecs, pinnedSet, searchQuery],
  );

  const groupedBuckets = useMemo(() => {
    if (viewMode === "overview") return [];
    return groupQuotaSnapshots(filteredSnapshots, viewMode, nowSecs, pinnedSet);
  }, [filteredSnapshots, viewMode, nowSecs, pinnedSet]);

  const effectiveGroupedVisibility: QuotaVisibilityMode = isSearching
    ? "with_history"
    : visibilityMode;

  const orderedGroupedView = useMemo(() => {
    if (viewMode === "overview") return null;
    return buildOrderedQuotaView(
      groupedBuckets,
      effectiveGroupedVisibility,
      nowSecs,
      pinnedSet,
    );
  }, [groupedBuckets, effectiveGroupedVisibility, nowSecs, pinnedSet, viewMode]);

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

  const peersNeedAttention =
    peerDetails.disabledCount > 0 ||
    peerDetails.legacyCount > 0 ||
    peerDetails.notPairedCount > 0;

  // 仅当有可处理的未启用/旧版设备或远端全离线(0 台在线)时默认展开；全员在线或仅有常规休眠离线时收进顶部胶嚢，不霸占首屏
  const peersExpanded =
    showPeersCard ??
    ((overview?.peers.length ?? 0) > 0 &&
      (peerDetails.okCount === 0 ||
        peerDetails.remoteManageableDisabledCount > 0 ||
        peerDetails.legacyCount > 0));

  const badge = moduleStateBadge(mod);
  const agyAuthorized =
    overview?.config.tier1_providers?.antigravity?.enabled ?? false;
  const codexAuthorized =
    overview?.config.tier1_providers?.codex?.enabled ?? false;
  const currentIntervalMins = Math.max(
    15,
    Math.round((overview?.config.auto_refresh_interval_secs ?? 900) / 60),
  );

  const actionableInactiveCount = useMemo(
    () => smartOverview.inactiveItems.filter(snapshotIsActionableInactive).length,
    [smartOverview.inactiveItems],
  );

  const renderCard = (
    snap: AgentQuotaSnapshot,
    density: QuotaCardDensity,
    context: QuotaViewMode,
  ) => {
    const peerMeta = peerByEndpoint.get(snap.endpoint_id);
    const canRemoteManage = Boolean(peerMeta?.can_remote_manage);
    const key = snapshotKey(snap);
    return (
      <QuotaCard
        key={`${context}:${key}`}
        snapshot={snap}
        nowSecs={nowSecs}
        contextMode={context}
        displayMode={displayMode}
        density={density}
        isPinned={pinnedSet.has(key)}
        onTogglePin={() => togglePinSnapshot(snap)}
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

  const showArchiveInlineInOverview =
    visibilityMode !== "active_only" ||
    smartOverview.autoExpandedArchive ||
    isSearching ||
    showArchiveDrawer;

  const showInactiveInlineInOverview =
    visibilityMode === "all" ||
    showInactiveDrawer ||
    (isSearching &&
      smartOverview.heroItems.length === 0 &&
      smartOverview.recentItems.length === 0 &&
      smartOverview.archiveItems.length === 0 &&
      smartOverview.inactiveItems.length > 0);

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-3 p-3.5 sm:p-4">
      {/* 紧凑一体化顶栏：标题 + 远端在线胶囊 + 视角/数值/范围/搜索，首屏留给真实配额 */}
      <Card>
        <CardHeader className="px-3.5 pb-2 pt-2.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <div className="flex size-7 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface">
                <Gauge className="size-4" />
              </div>
              <CardTitle className="text-sm font-semibold sm:text-base">
                {tr(mod.name)}
              </CardTitle>
              <Badge variant={badge.variant} className="px-1.5 py-0 text-[10px]">
                {badge.label}
              </Badge>

              {overview && overview.peers.length > 0 && (
                <button
                  type="button"
                  onClick={() => setShowPeersCard(!peersExpanded)}
                  className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium transition-colors ${
                    peersNeedAttention
                      ? "border-amber-400/70 bg-amber-500/10 text-amber-700 hover:bg-amber-500/20 dark:text-amber-300"
                      : "border-border bg-muted-surface/60 text-muted-foreground hover:bg-muted-surface hover:text-foreground"
                  }`}
                >
                  <span
                    className={`size-1.5 rounded-full ${
                      peerDetails.okCount > 0 ? "bg-emerald-500" : "bg-amber-500"
                    }`}
                    aria-hidden="true"
                  />
                  {peersNeedAttention
                    ? t("远端 {{ok}}/{{total}} 台 · 有待处理", {
                        ok: peerDetails.okCount,
                        total: overview.peers.length,
                      })
                    : peerDetails.offlineCount > 0
                      ? t("远端 {{ok}} 在线 · {{off}} 离线", {
                          ok: peerDetails.okCount,
                          off: peerDetails.offlineCount,
                        })
                      : t("远端 {{ok}} 台在线", { ok: peerDetails.okCount })}
                  {peersExpanded ? (
                    <ChevronUp className="size-3" />
                  ) : (
                    <ChevronDown className="size-3" />
                  )}
                </button>
              )}
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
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
                    : t("一键开启远端（{{count}}）", {
                        count: peerDetails.remoteManageableDisabledCount,
                      })}
                </Button>
              )}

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

        <CardContent className="border-t border-border/60 px-3.5 py-2 text-xs">
          <div className="flex w-full flex-row flex-wrap items-center gap-2">
          {/* 视角：智能总览 / 按机器 / 按 Agent */}
          <div
            className="inline-flex rounded-lg border border-border bg-muted-surface/50 p-0.5"
            aria-label={t("配额展示视角")}
          >
            <Button
              type="button"
              size="xs"
              variant={viewMode === "overview" ? "secondary" : "ghost"}
              onPress={() => updateViewMode("overview")}
            >
              <Sparkles data-icon="inline-start" className="size-3" />
              {t("智能总览")}
            </Button>
            <Button
              type="button"
              size="xs"
              variant={viewMode === "device" ? "secondary" : "ghost"}
              onPress={() => updateViewMode("device")}
            >
              {t("按机器")}
            </Button>
            <Button
              type="button"
              size="xs"
              variant={viewMode === "agent" ? "secondary" : "ghost"}
              onPress={() => updateViewMode("agent")}
            >
              {t("按 Agent")}
            </Button>
          </div>

          {/* 数值优先：剩余优先 / 已用优先 */}
          <div
            className="inline-flex rounded-lg border border-border bg-muted-surface/50 p-0.5"
            aria-label={t("配额数值优先显示方式")}
          >
            <Button
              type="button"
              size="xs"
              variant={displayMode === "remaining_first" ? "secondary" : "ghost"}
              onPress={() => updateDisplayMode("remaining_first")}
            >
              {t("剩余优先")}
            </Button>
            <Button
              type="button"
              size="xs"
              variant={displayMode === "used_first" ? "secondary" : "ghost"}
              onPress={() => updateDisplayMode("used_first")}
            >
              {t("已用优先")}
            </Button>
          </div>

          {/* 范围：活跃优先 / 含历史 / 全部 */}
          <div
            className="inline-flex rounded-lg border border-border bg-muted-surface/50 p-0.5"
            aria-label={t("展示范围策略")}
          >
            <Button
              type="button"
              size="xs"
              variant={visibilityMode === "active_only" ? "secondary" : "ghost"}
              onPress={() => updateVisibilityMode("active_only")}
            >
              {t("活跃优先")}
            </Button>
            <Button
              type="button"
              size="xs"
              variant={visibilityMode === "with_history" ? "secondary" : "ghost"}
              onPress={() => updateVisibilityMode("with_history")}
            >
              {t("含历史")}
            </Button>
            <Button
              type="button"
              size="xs"
              variant={visibilityMode === "all" ? "secondary" : "ghost"}
              onPress={() => updateVisibilityMode("all")}
            >
              <Eye data-icon="inline-start" className="size-3" />
              {t("全部")}
            </Button>
          </div>

          {/* 轻量快速筛选框：支持同时输入机器名 / 工具名 / 模型名 */}
          <div className="relative flex min-w-[165px] flex-1 items-center sm:max-w-[230px]">
            <Search
              className="pointer-events-none absolute left-2 size-3.5 text-muted-foreground"
              aria-hidden="true"
            />
            <input
              type="text"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              placeholder={t("筛选设备 / 工具 / 模型…")}
              aria-label={t("筛选设备、工具或模型")}
              className="h-7 w-full rounded-lg border border-border bg-background pl-7 pr-6 text-xs text-foreground placeholder:text-muted-foreground/80 focus:border-ring focus:outline-none"
            />
            {isSearching && (
              <button
                type="button"
                onClick={() => setSearchQuery("")}
                aria-label={t("清除筛选")}
                className="absolute right-1.5 inline-flex size-4 items-center justify-center rounded text-muted-foreground hover:text-foreground"
              >
                <X className="size-3" />
              </button>
            )}
          </div>

          {/* 右侧信号摘要胶囊 */}
          <div className="ml-auto hidden flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground xl:flex">
            <span className="inline-flex items-center gap-1 rounded-md bg-emerald-500/10 px-1.5 py-0.5 font-medium text-emerald-700 dark:text-emerald-300">
              {t("实时 {{count}}", { count: smartOverview.counts.live })}
            </span>
            {smartOverview.counts.recent > 0 && (
              <span className="rounded-md bg-muted-surface px-1.5 py-0.5">
                {t("近期 {{count}}", { count: smartOverview.counts.recent })}
              </span>
            )}
            {smartOverview.counts.archive > 0 && (
              <span className="rounded-md border border-border/70 px-1.5 py-0.5">
                {t("历史 {{count}}", { count: smartOverview.counts.archive })}
              </span>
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

      {/* 可展开的远端设备配额接入明细（仅按需展开，不挤占首屏） */}
      {overview && overview.peers.length > 0 && peersExpanded && (
        <Card>
          <CardHeader className="px-3.5 py-2.5">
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
                    {t("未启用模块：{{count}} 台", {
                      count: peerDetails.disabledCount,
                    })}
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
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onPress={() => setShowPeersCard(false)}
              >
                {t("收起")}
                <ChevronUp className="ml-0.5 size-3.5" />
              </Button>
            </div>
          </CardHeader>

          <CardContent className="flex flex-col gap-2 px-3.5 pb-3 pt-0">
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
                          {t("已接入（{{count}} 项）", {
                            count: peer.snapshot_count,
                          })}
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
        </Card>
      )}

      {/* 可展开的安全护栏设置与 Claude Code statusLine 一键指引 */}
      {showSettingsAndGuide && (
        <div className="flex flex-col gap-3">
          <Card>
            <CardHeader className="pb-3">
              <CardTitle className="flex items-center gap-2 text-sm">
                <Shield className="size-4" />
                {t("Tier-1 官方 CLI 探针授权与防封号频控")}
              </CardTitle>
            </CardHeader>
            <CardContent className="flex flex-col gap-3">
              <div className="flex items-start justify-between gap-4 rounded-lg border border-border bg-muted-surface/40 p-3">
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

              <div className="flex items-start justify-between gap-4 rounded-lg border border-border bg-muted-surface/40 p-3">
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

              <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3">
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
                  <div className="flex flex-wrap items-center gap-2 border-t border-border/60 pt-2 text-xs">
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

      {/* 主体看板区域 */}
      {loading && !overview ? (
        <div className="loading-state py-10" role="status">
          <LoaderCircle className="animate-spin" />
          {t("正在采集本机与可连通受信设备配额快照…")}
        </div>
      ) : isSearching && smartOverview.totalMatched === 0 ? (
        <div className="flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-border bg-muted-surface/20 py-10 text-center text-xs text-muted-foreground">
          <span>
            {t("未找到匹配「{{query}}」的设备、工具或模型", { query: searchQuery.trim() })}
          </span>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onPress={() => setSearchQuery("")}
          >
            {t("清除筛选")}
          </Button>
        </div>
      ) : viewMode === "overview" ? (
        /* ==================== 视角 1：智能总览（默认，首屏直达核心配额） ==================== */
        <div className="flex flex-col gap-3.5">
          {smartOverview.heroItems.length === 0 &&
            smartOverview.recentItems.length === 0 &&
            smartOverview.archiveItems.length === 0 &&
            (overview?.peers.length ?? 0) > 0 && (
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

          {/* Zone 1: 实时配额与预算（+ 置顶 & 熔断告警），跨机同品牌并排直达首屏 */}
          {smartOverview.heroItems.length > 0 && (
            <section className="flex flex-col gap-2">
              <div className="flex flex-wrap items-center justify-between gap-2 px-0.5">
                <div className="flex items-center gap-2">
                  <Sparkles className="size-3.5 text-emerald-500" aria-hidden="true" />
                  <h3 className="text-xs font-semibold tracking-wide text-foreground">
                    {smartOverview.counts.pinned > 0
                      ? t("置顶与实时配额 / 预算")
                      : t("实时配额与预算")}
                  </h3>
                  <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                    {t("{{count}} 项", { count: smartOverview.heroItems.length })}
                  </Badge>
                </div>
                <span className="text-[11px] text-muted-foreground">
                  {t("同品牌跨机自动并排 · 点星标可固定置顶")}
                </span>
              </div>

              <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
                {smartOverview.heroItems.map((snap) =>
                  renderCard(snap, "hero", "overview"),
                )}
              </div>
            </section>
          )}

          {/* Zone 2: 近期活跃用量（近 7 天内实际使用过的按量 / Token / 积分工具） */}
          {smartOverview.recentItems.length > 0 && (
            <section className="flex flex-col gap-2">
              <div className="flex flex-wrap items-center justify-between gap-2 px-0.5">
                <div className="flex items-center gap-2">
                  <Activity className="size-3.5 text-primary" aria-hidden="true" />
                  <h3 className="text-xs font-semibold tracking-wide text-foreground">
                    {t("近期活跃用量")}
                  </h3>
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {t("近 7 天 · {{count}} 项", {
                      count: smartOverview.recentItems.length,
                    })}
                  </Badge>
                </div>
                <span className="text-[11px] text-muted-foreground">
                  {t("按最近活跃时间自动排序")}
                </span>
              </div>

              <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
                {smartOverview.recentItems.map((snap) =>
                  renderCard(snap, "compact", "overview"),
                )}
              </div>
            </section>
          )}

          {/* Zone 3: 历史归档（超过 7 天未活跃的静态日志，默认折成 1 行抽屉，绝不挤占首屏） */}
          {smartOverview.archiveItems.length > 0 && (
            <section className="flex flex-col gap-2 rounded-xl border border-border/75 bg-muted-surface/20 px-3 py-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="flex flex-wrap items-center gap-1.5 text-muted-foreground">
                  <Archive className="size-3.5 shrink-0" aria-hidden="true" />
                  <span className="font-medium text-foreground/85">
                    {t("历史归档（超过 7 天未活跃）")}
                  </span>
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {t("{{count}} 项", { count: smartOverview.archiveItems.length })}
                  </Badge>
                  {smartOverview.autoExpandedArchive && (
                    <span className="text-[11px] text-muted-foreground">
                      {t("近 7 天暂无活跃数据，已自动展开")}
                    </span>
                  )}
                  {!showArchiveInlineInOverview && (
                    <div className="hidden flex-wrap items-center gap-1 lg:flex">
                      {smartOverview.archiveItems.slice(0, 3).map((snap) => (
                        <span
                          key={snapshotKey(snap)}
                          className="max-w-[180px] truncate rounded bg-muted-surface px-1.5 py-0.5 text-[10px]"
                        >
                          {snap.agent_name} · {snap.device_name}
                        </span>
                      ))}
                      {smartOverview.archiveItems.length > 3 && (
                        <span className="text-[10px]">
                          +{smartOverview.archiveItems.length - 3}
                        </span>
                      )}
                    </div>
                  )}
                </div>

                {visibilityMode === "active_only" &&
                  !smartOverview.autoExpandedArchive &&
                  !isSearching && (
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      onPress={() => setShowArchiveDrawer((v) => !v)}
                    >
                      {showArchiveDrawer ? t("收起归档") : t("展开查看")}
                      {showArchiveDrawer ? (
                        <ChevronUp className="ml-0.5 size-3.5" />
                      ) : (
                        <ChevronDown className="ml-0.5 size-3.5" />
                      )}
                    </Button>
                  )}
              </div>

              {showArchiveInlineInOverview && (
                <div className="grid grid-cols-1 gap-2 border-t border-border/50 pt-2 lg:grid-cols-2">
                  {smartOverview.archiveItems.map((snap) =>
                    renderCard(snap, "archive", "overview"),
                  )}
                </div>
              )}
            </section>
          )}

          {/* Zone 4: 无数据 / 待配置项（底部一行紧凑抽屉，保留一键配置与探针授权） */}
          {smartOverview.inactiveItems.length > 0 && (
            <section className="flex flex-col gap-2 rounded-xl border border-dashed border-border/80 bg-muted-surface/15 px-3 py-2">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="flex flex-wrap items-center gap-1.5 text-muted-foreground">
                  <EyeOff className="size-3.5 shrink-0" aria-hidden="true" />
                  <span>
                    {t("无数据 / 待配置")}
                  </span>
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {t("{{count}} 项", { count: smartOverview.inactiveItems.length })}
                  </Badge>
                  {actionableInactiveCount > 0 && (
                    <span className="text-[11px]">
                      {t("其中 {{count}} 项可一键配置或授权探针", {
                        count: actionableInactiveCount,
                      })}
                    </span>
                  )}
                </div>

                {visibilityMode !== "all" && (
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    onPress={() => setShowInactiveDrawer((v) => !v)}
                  >
                    {showInactiveInlineInOverview ? t("收起") : t("展开配置")}
                    {showInactiveInlineInOverview ? (
                      <ChevronUp className="ml-0.5 size-3.5" />
                    ) : (
                      <ChevronDown className="ml-0.5 size-3.5" />
                    )}
                  </Button>
                )}
              </div>

              {showInactiveInlineInOverview && (
                <div className="grid grid-cols-1 gap-1.5 border-t border-border/50 pt-2 lg:grid-cols-2">
                  {smartOverview.inactiveItems.map((snap) =>
                    renderCard(snap, "inactive", "overview"),
                  )}
                </div>
              )}
            </section>
          )}
        </div>
      ) : orderedGroupedView ? (
        /* ==================== 视角 2 & 3：按机器 / 按 Agent（按真实信号强度排序） ==================== */
        <div className="flex flex-col gap-3.5">
          {orderedGroupedView.autoExpandedArchive && (
            <div className="rounded-lg border border-border/70 bg-muted-surface/30 px-3 py-1.5 text-xs text-muted-foreground">
              {t("近 7 天暂无活跃数据，已自动展开历史归档")}
            </div>
          )}

          {orderedGroupedView.visibleBuckets.map((bucket) => {
            const bucketExpanded = Boolean(expandedBucketKeys[bucket.key]);
            const showBucketArchive =
              effectiveGroupedVisibility !== "active_only" ||
              bucket.focusItems.length === 0 ||
              bucketExpanded;
            const showBucketInactive =
              effectiveGroupedVisibility === "all" ||
              (bucket.focusItems.length === 0 && bucket.archiveItems.length === 0) ||
              bucketExpanded;
            const hiddenInBucketCount =
              (!showBucketArchive ? bucket.archiveItems.length : 0) +
              (!showBucketInactive ? bucket.inactiveItems.length : 0);

            return (
              <section key={bucket.key} className="flex flex-col gap-2">
                <div className="flex flex-wrap items-center justify-between gap-2 px-0.5">
                  <div className="flex flex-wrap items-center gap-2">
                    {viewMode === "device" ? (
                      <Laptop className="size-4 text-muted-foreground" aria-hidden="true" />
                    ) : bucket.agentKind ? (
                      <AgentIcon kind={bucket.agentKind} className="size-4" />
                    ) : null}
                    <h3 className="text-sm font-semibold text-foreground">
                      {bucket.title}
                    </h3>
                    {bucket.isLocal && (
                      <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                        {t("当前设备")}
                      </Badge>
                    )}
                    {bucket.subtitle && (
                      <span className="font-mono text-[11px] text-muted-foreground">
                        {bucket.subtitle}
                      </span>
                    )}
                    {bucket.liveCount > 0 && (
                      <Badge variant="success" className="px-1.5 py-0 text-[10px]">
                        {t("实时 {{count}}", { count: bucket.liveCount })}
                      </Badge>
                    )}
                    {bucket.recentCount > 0 && (
                      <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                        {t("近期 {{count}}", { count: bucket.recentCount })}
                      </Badge>
                    )}
                  </div>

                  {(hiddenInBucketCount > 0 || bucketExpanded) &&
                    effectiveGroupedVisibility !== "all" && (
                      <Button
                        type="button"
                        size="xs"
                        variant="ghost"
                        onPress={() =>
                          setExpandedBucketKeys((prev) => ({
                            ...prev,
                            [bucket.key]: !prev[bucket.key],
                          }))
                        }
                      >
                        {bucketExpanded
                          ? t("收起其余项")
                          : t("展开 {{count}} 项历史/无数据", {
                              count: hiddenInBucketCount,
                            })}
                        {bucketExpanded ? (
                          <ChevronUp className="ml-0.5 size-3.5" />
                        ) : (
                          <ChevronDown className="ml-0.5 size-3.5" />
                        )}
                      </Button>
                    )}
                </div>

                {bucket.focusItems.length > 0 && (
                  <div className="grid grid-cols-1 gap-2.5 lg:grid-cols-2">
                    {bucket.focusItems.map((snap) => {
                      const tier = classifySnapshotTier(snap, nowSecs);
                      return renderCard(
                        snap,
                        tier === "live_quota" ? "hero" : "compact",
                        viewMode,
                      );
                    })}
                  </div>
                )}

                {showBucketArchive && bucket.archiveItems.length > 0 && (
                  <div className="grid grid-cols-1 gap-2 lg:grid-cols-2">
                    {bucket.archiveItems.map((snap) =>
                      renderCard(snap, "archive", viewMode),
                    )}
                  </div>
                )}

                {showBucketInactive && bucket.inactiveItems.length > 0 && (
                  <div className="grid grid-cols-1 gap-1.5 lg:grid-cols-2">
                    {bucket.inactiveItems.map((snap) =>
                      renderCard(snap, "inactive", viewMode),
                    )}
                  </div>
                )}
              </section>
            );
          })}

          {/* 仅有超过 7 天历史归档的分组（如仅含数月前旧日志的机器或品牌） */}
          {orderedGroupedView.hiddenArchiveBuckets.length > 0 && (
            <section className="flex flex-col gap-2 rounded-xl border border-border/75 bg-muted-surface/20 px-3 py-2.5">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="flex flex-wrap items-center gap-1.5 text-muted-foreground">
                  <Archive className="size-3.5 shrink-0" aria-hidden="true" />
                  <span className="font-medium text-foreground/85">
                    {t("已折叠 {{count}} 个仅含历史归档（>7 天）的分组：", {
                      count: orderedGroupedView.hiddenArchiveBuckets.length,
                    })}
                  </span>
                  {orderedGroupedView.hiddenArchiveBuckets.map((b) => (
                    <Badge key={b.key} variant="outline" className="px-1.5 py-0 text-[10px]">
                      {b.title} ({b.archiveItems.length})
                    </Badge>
                  ))}
                </div>
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  onPress={() => setShowArchiveDrawer((v) => !v)}
                >
                  {showArchiveDrawer ? t("收起归档") : t("展开查看")}
                  {showArchiveDrawer ? (
                    <ChevronUp className="ml-0.5 size-3.5" />
                  ) : (
                    <ChevronDown className="ml-0.5 size-3.5" />
                  )}
                </Button>
              </div>

              {showArchiveDrawer && (
                <div className="flex flex-col gap-2.5 border-t border-border/50 pt-2">
                  {orderedGroupedView.hiddenArchiveBuckets.map((bucket) => (
                    <div key={bucket.key} className="flex flex-col gap-1.5">
                      <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                        {viewMode === "device" ? (
                          <Laptop className="size-3.5" aria-hidden="true" />
                        ) : bucket.agentKind ? (
                          <AgentIcon kind={bucket.agentKind} className="size-3.5" />
                        ) : null}
                        <span>{bucket.title}</span>
                      </div>
                      <div className="grid grid-cols-1 gap-2 lg:grid-cols-2">
                        {bucket.archiveItems.map((snap) =>
                          renderCard(snap, "archive", viewMode),
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>
          )}

          {/* 完全无数据的空分组 */}
          {orderedGroupedView.hiddenEmptyBuckets.length > 0 && (
            <section className="flex flex-col gap-2 rounded-xl border border-dashed border-border/80 bg-muted-surface/15 px-3 py-2">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                <div className="flex flex-wrap items-center gap-1.5 text-muted-foreground">
                  <EyeOff className="size-3.5 shrink-0" aria-hidden="true" />
                  <span>
                    {t("已折叠 {{count}} 个无数据分组：", {
                      count: orderedGroupedView.hiddenEmptyBuckets.length,
                    })}
                  </span>
                  {orderedGroupedView.hiddenEmptyBuckets.map((b) => (
                    <Badge key={b.key} variant="outline" className="px-1.5 py-0 text-[10px]">
                      {b.title}
                    </Badge>
                  ))}
                </div>
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  onPress={() => setShowInactiveDrawer((v) => !v)}
                >
                  {showInactiveDrawer ? t("收起空分组") : t("展开空分组")}
                  {showInactiveDrawer ? (
                    <ChevronUp className="ml-0.5 size-3.5" />
                  ) : (
                    <ChevronDown className="ml-0.5 size-3.5" />
                  )}
                </Button>
              </div>

              {showInactiveDrawer && (
                <div className="flex flex-col gap-2.5 border-t border-border/50 pt-2">
                  {orderedGroupedView.hiddenEmptyBuckets.map((bucket) => (
                    <div key={bucket.key} className="flex flex-col gap-1.5">
                      <div className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
                        {viewMode === "device" ? (
                          <Laptop className="size-3.5" aria-hidden="true" />
                        ) : bucket.agentKind ? (
                          <AgentIcon kind={bucket.agentKind} className="size-3.5" />
                        ) : null}
                        <span>{bucket.title}</span>
                      </div>
                      <div className="grid grid-cols-1 gap-1.5 lg:grid-cols-2">
                        {bucket.inactiveItems.map((snap) =>
                          renderCard(snap, "inactive", viewMode),
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </section>
          )}
        </div>
      ) : null}

      {/* 底部模块宿主控制（紧凑单行，命令行示例默认折叠） */}
      <Card>
        <CardContent className="flex flex-col gap-2 px-3.5 py-2.5">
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
                size="xs"
                onPress={() => setShowCliHelp((v) => !v)}
              >
                <Terminal data-icon="inline-start" />
                {showCliHelp ? t("收起 CLI 命令") : t("CLI 等效命令")}
              </Button>
              <Button type="button" variant="outline" size="xs" onPress={onOpenSettings}>
                <Settings2 data-icon="inline-start" />
                {t("前往模块设置")}
              </Button>
              <Button
                type="button"
                variant="outline"
                size="xs"
                disabled={busy}
                onPress={onDisable}
              >
                <PowerOff data-icon="inline-start" />
                {t("停用模块")}
              </Button>
              <Button
                type="button"
                variant="destructive"
                size="xs"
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
                  "p2pcli-canary quota list --all --include-stale",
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
