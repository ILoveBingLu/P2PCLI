import { useCallback, useEffect, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Switch } from "@heroui/react";
import {
  BellRing,
  CheckCircle2,
  ClipboardCopy,
  ExternalLink,
  LoaderCircle,
  RefreshCw,
  Send,
} from "lucide-react";
import {
  api,
  platformLabel,
  type FleetPeerVersionView,
  type NotifyDeliveryOutcome,
  type PeerNotifyDeliveryResult,
  type PeerVersionInfo,
  type VersionCompareStatus,
  type VersionSyncStatusView,
} from "../api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";
import { writeClipboardText } from "@/lib/clipboard";
import type { useUpdater } from "./useUpdater";

function statusBadge(status: VersionCompareStatus) {
  switch (status) {
    case "up_to_date":
      return <Badge variant="success">{t("版本一致")}</Badge>;
    case "behind":
      return <Badge variant="warning">{t("版本落后")}</Badge>;
    case "ahead":
      return <Badge variant="secondary">{t("版本更高")}</Badge>;
    case "channel_mismatch":
      return <Badge variant="warning">{t("通道不同")}</Badge>;
    case "unsupported_legacy":
      return <Badge variant="warning">{t("旧版未支持")}</Badge>;
    case "offline":
      return <Badge variant="outline">{t("离线")}</Badge>;
    default:
      return <Badge variant="outline">{t("未知")}</Badge>;
  }
}

function outcomeText(outcome: NotifyDeliveryOutcome): string {
  switch (outcome) {
    case "notified":
      return t("已推送提醒");
    case "already_up_to_date":
      return t("已一致");
    case "ahead":
      return t("对方版本更高");
    case "dismissed":
      return t("对方已忽略该版本");
    case "policy_ignored":
      return t("对方已关闭更新提醒");
    case "channel_mismatch":
      return t("通道不一致");
    case "rejected_not_trusted":
      return t("对方未信任或已撤销");
    case "rate_limited":
      return t("30 秒内已提醒");
    case "unsupported_legacy":
      return t("旧版不支持自动通知");
    case "offline_queued":
      return t("离线已排队（上线补发）");
    case "offline_skipped":
      return t("离线已跳过");
    case "failed":
      return t("推送失败");
  }
}

function modeLabel(mode?: string | null, portable?: boolean | null): string | null {
  if (portable) return t("便携版");
  if (!mode) return null;
  if (mode === "gui") return "GUI";
  if (mode === "daemon") return "Daemon";
  if (mode === "cli") return "CLI";
  if (mode === "mobile") return t("手机端");
  if (mode === "service") return t("系统服务");
  return mode;
}

export function FleetVersionSection({
  updater,
}: {
  updater: ReturnType<typeof useUpdater>;
}) {
  const [status, setStatus] = useState<VersionSyncStatusView | null>(updater.versionSync);
  const [localInfo, setLocalInfo] = useState<PeerVersionInfo | null>(null);
  const [peers, setPeers] = useState<FleetPeerVersionView[]>([]);
  const [scanning, setScanning] = useState(false);
  const [notifying, setNotifying] = useState(false);
  const [togglingPolicy, setTogglingPolicy] = useState(false);
  const [togglingAutoNotify, setTogglingAutoNotify] = useState(false);
  const [notifyingId, setNotifyingId] = useState<string | null>(null);
  const [noteMessage, setNoteMessage] = useState("");
  const [lastResults, setLastResults] = useState<Record<string, PeerNotifyDeliveryResult>>({});

  useEffect(() => {
    if (updater.versionSync) {
      setStatus(updater.versionSync);
    }
  }, [updater.versionSync]);

  const loadStatus = useCallback(async () => {
    try {
      const st = await api.versionSyncStatus();
      setStatus(st);
    } catch {
      // 忽略预览模式或未就绪时的短暂错误
    }
  }, []);

  const scanFleet = useCallback(async () => {
    setScanning(true);
    try {
      const payload = await api.versionSyncFleet("trusted");
      setLocalInfo(payload.local);
      setPeers(payload.peers);
      await loadStatus();
    } catch (e) {
      toast.error(String(e));
    } finally {
      setScanning(false);
    }
  }, [loadStatus]);

  useEffect(() => {
    void loadStatus();
    if (!isTauri()) return;
    let cancelled = false;
    const unsubPromise = listen("version-sync-changed", () => {
      if (!cancelled) void loadStatus();
    });
    return () => {
      cancelled = true;
      void unsubPromise.then((fn) => fn());
    };
  }, [loadStatus]);

  const handleTogglePolicy = async (accept: boolean) => {
    setTogglingPolicy(true);
    try {
      const next = await api.versionSyncSetPolicy(accept ? "notify" : "ignore");
      setStatus(next);
      void updater.refreshVersionSync();
      toast.success(
        accept ? t("已开启接收受信主控机／锚点机的更新提醒") : t("已暂停接收版本更新提醒"),
      );
    } catch (e) {
      toast.error(String(e));
    } finally {
      setTogglingPolicy(false);
    }
  };

  const handleToggleAutoNotify = async (enabled: boolean) => {
    setTogglingAutoNotify(true);
    try {
      const next = await api.versionSyncSetAutoNotify(enabled);
      setStatus(next);
      void updater.refreshVersionSync();
      toast.success(
        enabled
          ? t("已开启升版后自动提醒落后受信子设备")
          : t("已关闭升版后自动提醒落后受信子设备"),
      );
    } catch (e) {
      toast.error(String(e));
    } finally {
      setTogglingAutoNotify(false);
    }
  };

  const handleNotify = async (targetEndpointId?: string | null) => {
    if (targetEndpointId) {
      setNotifyingId(targetEndpointId);
    } else {
      setNotifying(true);
    }
    try {
      const res = await api.versionSyncNotify({
        target: targetEndpointId ?? null,
        scope: "trusted",
        message: noteMessage.trim() || null,
        force: Boolean(targetEndpointId),
        queueOffline: true,
      });
      setStatus(res.status);
      const map: Record<string, PeerNotifyDeliveryResult> = { ...lastResults };
      for (const r of res.results) {
        map[r.endpoint_id] = r;
      }
      setLastResults(map);
      const sent = res.results.filter((r) => r.outcome === "notified").length;
      const queued = res.results.filter((r) => r.outcome === "offline_queued").length;
      if (targetEndpointId && res.results[0]) {
        const first = res.results[0];
        if (first.outcome === "notified" || first.outcome === "offline_queued") {
          toast.success(`${first.name}：${outcomeText(first.outcome)}`);
        } else {
          toast.notice(`${first.name}：${outcomeText(first.outcome)}`);
        }
      } else if (res.results.length === 0) {
        toast.notice(t("当前暂无可推送的受信设备"));
      } else {
        toast.success(
          t("版本提醒已处理：已送达 {{sent}} 台，离线排队 {{queued}} 台", {
            sent,
            queued,
          }),
        );
      }
      await scanFleet();
    } catch (e) {
      toast.error(String(e));
    } finally {
      setNotifying(false);
      setNotifyingId(null);
    }
  };

  const handleCopyHint = async (hint: string) => {
    try {
      await writeClipboardText(hint);
      toast.success(t("已复制更新指引指令"));
    } catch (e) {
      toast.error(String(e));
    }
  };

  const pending = status?.pending_notice;
  const behindCount = peers.filter((p) => p.status === "behind").length;
  const offlineCount = peers.filter((p) => p.status === "offline").length;

  return (
    <section className="flex flex-col gap-3 rounded-xl border border-border bg-card p-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <div className="flex flex-wrap items-center gap-2">
            <BellRing className="size-4 text-primary" />
            <span className="text-sm font-medium">{t("机群版本一致与推送通知")}</span>
            {status && (
              <Badge variant="outline" className="font-mono">
                v{status.local_version} · {status.local_channel}
              </Badge>
            )}
          </div>
          <span className="text-xs leading-relaxed text-muted-foreground">
            {t(
              "主控机或锚点机可巡检受信子设备的版本并推送更新提醒（仅传版本号，子设备仍通过各自官方签名通道更新）。",
            )}
          </span>
        </div>
        <div className="flex flex-wrap gap-2">
          <Button
            type="button"
            variant="outline"
            size="sm"
            disabled={scanning}
            onPress={() => void scanFleet()}
          >
            {scanning ? (
              <LoaderCircle data-icon="inline-start" className="animate-spin" />
            ) : (
              <RefreshCw data-icon="inline-start" />
            )}
            {t("检测机群版本")}
          </Button>
          <Button
            type="button"
            size="sm"
            disabled={notifying || scanning}
            onPress={() => void handleNotify(null)}
          >
            {notifying ? (
              <LoaderCircle data-icon="inline-start" className="animate-spin" />
            ) : (
              <Send data-icon="inline-start" />
            )}
            {behindCount > 0
              ? t("提醒 {{count}} 台落后设备", { count: behindCount })
              : t("向落后设备推送通知")}
          </Button>
        </div>
      </div>

      {pending && (
        <Alert variant={pending.channel_mismatch ? "warning" : "default"}>
          <AlertTitle className="flex flex-wrap items-center gap-2">
            <span>
              {t("收到来自 {{name}} 的版本更新提醒", { name: pending.notice.sender_name })}
            </span>
            <Badge variant="secondary">
              {pending.notice.sender_role === "anchor" ? t("锚点机") : t("主控机")}
            </Badge>
            <Badge variant="outline" className="font-mono">
              v{pending.notice.target_version} ({pending.notice.target_channel})
            </Badge>
          </AlertTitle>
          <AlertDescription className="flex w-full flex-col gap-2">
            <span className="text-xs">
              {pending.channel_mismatch
                ? t("对方处于 {{channel}} 通道，与本机当前通道不同，请按需前往发布页确认切换。", {
                    channel: pending.notice.target_channel,
                  })
                : t("建议将本机从 v{{current}} 更新至 v{{target}}，以保持机群功能与协议一致。", {
                    current: pending.current_version_when_received,
                    target: pending.notice.target_version,
                  })}
            </span>
            {pending.notice.message && (
              <span className="rounded border border-border/60 bg-background/60 px-2 py-1 text-xs">
                {pending.notice.message}
              </span>
            )}
            <div className="flex flex-wrap gap-2">
              {!pending.channel_mismatch && (
                <Button
                  type="button"
                  size="xs"
                  disabled={updater.checking || updater.installing}
                  onPress={() => {
                    if (updater.update) {
                      void updater.install();
                    } else {
                      void updater.check();
                    }
                  }}
                >
                  {updater.update
                    ? updater.update.portable
                      ? t("去下载新版")
                      : t("立即更新并重启")
                    : t("立即检查更新")}
                </Button>
              )}
              <Button
                type="button"
                size="xs"
                variant="outline"
                onPress={() => void api.openUrl(pending.release_page_url).catch(() => {})}
              >
                <ExternalLink data-icon="inline-start" />
                {t("打开发布页")}
              </Button>
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onPress={() => void updater.dismissPeerNotice(pending.notice.target_version)}
              >
                {t("忽略此版本")}
              </Button>
            </div>
          </AlertDescription>
        </Alert>
      )}

      <div className="grid gap-2 sm:grid-cols-2">
        <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-muted-surface/40 p-2.5">
          <div className="min-w-0 flex-1">
            <div className="text-xs font-medium">{t("接收受信设备版本更新提醒")}</div>
            <div className="text-[11px] text-muted-foreground">
              {t("仅允许受信设备提醒，绝不绕过官方签名自动重启。")}
            </div>
          </div>
          <Switch
            isSelected={(status?.receive_policy ?? "notify") === "notify"}
            onChange={(val) => {
              if (!togglingPolicy) void handleTogglePolicy(val);
            }}
            aria-label={t("接收受信设备版本更新提醒")}
          >
            <Switch.Content>
              <Switch.Control><Switch.Thumb /></Switch.Control>
            </Switch.Content>
          </Switch>
        </div>

        <div className="flex items-center justify-between gap-3 rounded-lg border border-border bg-muted-surface/40 p-2.5">
          <div className="min-w-0 flex-1">
            <div className="text-xs font-medium">{t("升版后自动提醒落后子设备")}</div>
            <div className="text-[11px] text-muted-foreground">
              {t("本机升级到新版本启动时，自动巡检并通知落后且受信的设备。")}
            </div>
          </div>
          <Switch
            isSelected={status?.auto_notify_peers ?? false}
            onChange={(val) => {
              if (!togglingAutoNotify) void handleToggleAutoNotify(val);
            }}
            aria-label={t("升版后自动提醒落后子设备")}
          >
            <Switch.Content>
              <Switch.Control><Switch.Thumb /></Switch.Control>
            </Switch.Content>
          </Switch>
        </div>
      </div>

      <div className="flex flex-wrap items-center gap-2">
        <Input
          value={noteMessage}
          onChange={(e) => setNoteMessage(e.target.value)}
          placeholder={t("【可选】推送附言（例如：已修好远程桌面延迟，建议同步升级）")}
          className="min-w-[220px] flex-1 text-xs"
          maxLength={240}
        />
        {status?.queued_fleet_notice && status.queued_fleet_notice.pending_endpoints.length > 0 && (
          <Badge variant="secondary">
            {t("离线排队待补发：{{count}} 台", {
              count: status.queued_fleet_notice.pending_endpoints.length,
            })}
          </Badge>
        )}
      </div>

      {peers.length > 0 ? (
        <div className="flex flex-col gap-2">
          <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted-foreground">
            <span>
              {t("已检测 {{total}} 台受信设备（基准 v{{ver}}）", {
                total: peers.length,
                ver: localInfo?.version ?? status?.local_version ?? "",
              })}
            </span>
            {behindCount === 0 && offlineCount === 0 && (
              <span className="inline-flex items-center gap-1 text-emerald-500">
                <CheckCircle2 className="size-3" />
                {t("在线设备版本已全部一致")}
              </span>
            )}
          </div>
          {peers.map((p) => {
            const delivery = lastResults[p.endpoint_id];
            const mode = modeLabel(p.mode, p.portable);
            return (
              <div
                key={p.endpoint_id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted-surface/30 p-2.5"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-row flex-wrap items-center gap-1.5">
                    <span className="text-xs font-medium">{p.name}</span>
                    <Badge variant="outline">{platformLabel(p.platform)}</Badge>
                    {mode && <Badge variant="outline">{mode}</Badge>}
                    {p.version && (
                      <Badge variant="secondary" className="font-mono">
                        v{p.version}
                      </Badge>
                    )}
                    {statusBadge(p.status)}
                    {p.queued_for_delivery && (
                      <Badge variant="secondary">{t("已排队待上线补发")}</Badge>
                    )}
                    {delivery && (
                      <Badge variant="outline">{outcomeText(delivery.outcome)}</Badge>
                    )}
                  </div>
                  {p.manual_update_hint && (
                    <div className="mt-1 truncate text-[11px] text-muted-foreground" title={p.manual_update_hint}>
                      {p.manual_update_hint}
                    </div>
                  )}
                </div>
                <div className="flex items-center gap-1.5">
                  {p.status === "behind" && (
                    <Button
                      type="button"
                      size="xs"
                      disabled={notifyingId === p.endpoint_id || notifying}
                      onPress={() => void handleNotify(p.endpoint_id)}
                    >
                      {notifyingId === p.endpoint_id ? (
                        <LoaderCircle data-icon="inline-start" className="animate-spin" />
                      ) : (
                        <Send data-icon="inline-start" />
                      )}
                      {t("提醒更新")}
                    </Button>
                  )}
                  {p.manual_update_hint && (
                    <Button
                      type="button"
                      size="xs"
                      variant="outline"
                      onPress={() => void handleCopyHint(p.manual_update_hint!)}
                    >
                      <ClipboardCopy data-icon="inline-start" />
                      {t("复制更新指令")}
                    </Button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      ) : (
        <div className="text-xs text-muted-foreground">
          {t("点击「检测机群版本」即可并发探查在线受信子设备的当前版本与发布通道。")}
        </div>
      )}

      <div className="rounded-md border border-border/60 bg-muted-surface/30 px-2.5 py-1.5 font-mono text-[11px] text-muted-foreground">
        CLI: p2pcli update fleet · p2pcli update notify --all · p2pcli update apply
      </div>
    </section>
  );
}
