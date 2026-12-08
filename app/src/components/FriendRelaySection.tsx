import { useCallback, useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Activity,
  Ban,
  Cable,
  CheckCircle2,
  ChevronRight,
  Copy,
  KeyRound,
  LoaderCircle,
  Monitor,
  Network,
  Power,
  QrCode,
  RefreshCw,
  RotateCcw,
  Save,
  Send,
  ShieldCheck,
  ShieldOff,
  Trash2,
  UserX,
  Users,
} from "lucide-react";
import { Label, ListBox, Select, Switch, ToggleButton, ToggleButtonGroup } from "@heroui/react";
import { renderSVG } from "uqr";
import {
  api,
  type AutoShareView,
  type CreateFriendRelayTokenResult,
  type FriendRelayConfig,
  type FriendRelayStatus,
  type Overview,
} from "../api";
import { writeClipboardText } from "@/lib/clipboard";
import {
  TTL_PRESETS,
  formatBytesShort,
  formatDurationShort,
  gbToMb,
  isQuotaNearLimit,
  mbToGb,
  quotaPercent,
  type TtlPresetKey,
} from "@/lib/friendRelay";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

function ttlLabel(key: TtlPresetKey): string {
  switch (key) {
    case "1h":
      return t("1 小时");
    case "24h":
      return t("24 小时");
    case "7d":
      return t("7 天");
    case "30d":
      return t("30 天");
  }
}

/** 一键借出的进展：请外面的好友测过没有、结果怎样、自动借给了谁 */
function AutoShareStatus({
  view,
  running,
  nowSec,
  disabled,
}: {
  view?: AutoShareView;
  running: boolean;
  nowSec: number;
  disabled?: boolean;
}) {
  const [rechecking, setRechecking] = useState(false);
  const reach = view?.reach ?? { state: "idle" as const };
  const lent = view?.lent ?? [];
  const recheck = async () => {
    setRechecking(true);
    try {
      await api.friendRelayRecheck();
    } catch (e) {
      toast.error(String(e));
    } finally {
      window.setTimeout(() => setRechecking(false), 1500);
    }
  };
  const checking = reach.state === "checking" || (running && reach.state === "idle");

  return (
    <div className="flex flex-col gap-2.5 rounded-lg border border-border bg-muted/20 p-3 text-xs">
      <div className="flex items-start gap-2">
        {checking ? (
          <LoaderCircle className="mt-0.5 size-4 shrink-0 animate-spin text-muted-foreground" />
        ) : reach.state === "reachable" ? (
          <CheckCircle2 className="mt-0.5 size-4 shrink-0 text-success" />
        ) : reach.state === "unreachable" ? (
          <Ban className="mt-0.5 size-4 shrink-0 text-destructive" />
        ) : (
          <Users className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
        )}
        <div className="min-w-0 flex-1">
          {checking && <div className="font-medium">{t("正在请在线的好友从外面连一次本机…")}</div>}
          {reach.state === "reachable" && (
            <>
              <div className="font-medium">{t("外面连得进来")}</div>
              <div className="mt-0.5 text-muted-foreground">
                {reach.rtt_ms != null
                  ? t("{{name}} 从外面连通了（{{ms}} ms）", { name: reach.witness, ms: reach.rtt_ms })
                  : t("{{name}} 从外面连通了", { name: reach.witness })}
                {" · "}
                <code className="font-mono text-[11px]">{reach.url}</code>
              </div>
            </>
          )}
          {reach.state === "unreachable" && (
            <>
              <div className="font-medium">{t("外面连不进来，好友借不了")}</div>
              <div className="mt-0.5 text-muted-foreground">{reach.hint}</div>
              {reach.tried.length > 0 && (
                <ul className="mt-1 flex flex-col gap-0.5 text-[11px] text-muted-foreground">
                  {reach.tried.map((a, i) => (
                    <li key={i} className="truncate">
                      {a.witness} → <code className="font-mono">{a.url}</code>：{a.error}
                    </li>
                  ))}
                </ul>
              )}
              <div className="mt-1.5 text-muted-foreground">
                {t("好友连不上你的时候，可以在设备列表里右键选“通过此好友跳板连接…”，经过一台两边都能直连的电脑转发。开着这个开关时，两边都是受信任设备的跳板请求会自动放行。")}
              </div>
            </>
          )}
          {reach.state === "no_witness" && (
            <>
              <div className="font-medium">{t("等一台好友的电脑在线后再测")}</div>
              <div className="mt-0.5 text-muted-foreground">
                {t("要一台配对过本机、不在同一个局域网、版本够新的电脑帮忙从外面连一次。有这样的设备上线后会自动测。")}
              </div>
            </>
          )}
        </div>
        <Button type="button" size="xs" variant="ghost" disabled={disabled || rechecking || checking || !running} onClick={() => void recheck()}>
          <RefreshCw data-icon="inline-start" className={rechecking ? "animate-spin" : undefined} />
          {t("重新检测")}
        </Button>
      </div>

      {reach.state === "reachable" && (
        <div className="flex flex-col gap-1.5 border-t border-border pt-2">
          <div className="font-medium">
            {t("自动借给受信任的电脑（{{count}}）", { count: lent.filter((l) => l.accepted).length })}
          </div>
          {lent.length === 0 ? (
            <div className="text-muted-foreground">{t("受信任的电脑在线时会自动收到，现在还没有在线的。")}</div>
          ) : (
            lent.map((l) => (
              <div key={l.endpoint_id} className="flex flex-wrap items-center gap-1.5">
                <span className="font-medium">{l.name}</span>
                {l.accepted ? (
                  <Badge variant="success">{t("已用上")}</Badge>
                ) : (
                  <Badge variant="outline">{t("没用上")}</Badge>
                )}
                <span className="min-w-0 flex-1 truncate text-muted-foreground">
                  {l.accepted
                    ? t("{{days}} 天后自动续期", { days: Math.max(0, Math.ceil((l.expires_at - nowSec - 2 * 86_400) / 86_400)) })
                    : l.message ?? ""}
                </span>
              </div>
            ))
          )}
        </div>
      )}
    </div>
  );
}

/** 发给没配对过的好友：复制一条口令（或出二维码），好友在主窗口粘贴就能导入。外面测通了（或还没人能测）才显示 */
function ShareToFriend({
  verified,
  disabled,
  onQr,
}: {
  verified: boolean;
  disabled?: boolean;
  onQr: (link: string) => void;
}) {
  const [busy, setBusy] = useState<"copy" | "qr" | null>(null);
  const share = async (what: "copy" | "qr") => {
    if (busy) return;
    setBusy(what);
    try {
      const res = await api.friendRelayShareLink();
      if (what === "copy") {
        await writeClipboardText(res.link);
        toast.success(t("口令已复制，发给好友就行"));
      } else {
        onQr(res.link);
      }
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="flex flex-col gap-1.5 rounded-lg border border-border bg-muted/20 p-3 text-xs">
      <div className="flex flex-wrap items-center gap-2">
        <Send className="size-4 shrink-0 text-muted-foreground" />
        <div className="min-w-0 flex-1 font-medium">{t("发给没配对过的好友")}</div>
        <Button type="button" size="xs" disabled={disabled || busy != null} onClick={() => void share("copy")}>
          {busy === "copy" ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Copy data-icon="inline-start" />}
          {t("复制口令")}
        </Button>
        <Button type="button" size="xs" variant="outline" disabled={disabled || busy != null} onClick={() => void share("qr")}>
          <QrCode data-icon="inline-start" />
          {t("二维码")}
        </Button>
      </div>
      <div className="text-muted-foreground">
        {t("用微信、QQ 把口令发给好友，好友打开 P2PCLI 主窗口按 Ctrl+V（Mac 上 ⌘V）粘贴、点导入就能用，导入时会自动测一次连不连得上。口令 7 天有效，在高级设置的口令列表里随时可以收回。")}
      </div>
      {!verified && (
        <div className="text-warning">
          {t("还没有外面的设备帮忙测过，不确定好友能不能连进来；好友导入时连不上会看到原因。")}
        </div>
      )}
    </div>
  );
}

export function FriendRelaySection({
  ov,
  disabled,
}: {
  ov: Overview;
  disabled?: boolean;
}) {
  const [status, setStatus] = useState<FriendRelayStatus | null>(null);
  const [draft, setDraft] = useState<FriendRelayConfig | null>(null);
  const [dirty, setDirty] = useState(false);
  const [toggling, setToggling] = useState(false);
  const [savingCfg, setSavingCfg] = useState(false);
  const [resettingQuota, setResettingQuota] = useState(false);
  const [tokenLabel, setTokenLabel] = useState("");
  const [tokenTtl, setTokenTtl] = useState<number>(86_400);
  const [tokenBoundId, setTokenBoundId] = useState("");
  const [issuingToken, setIssuingToken] = useState(false);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [qrModal, setQrModal] = useState<{ title: string; link: string; token?: string } | null>(null);

  const loadStatus = useCallback(async (syncDraft = false) => {
    try {
      const next = await api.friendRelayStatus();
      setStatus(next);
      if (syncDraft || !dirty) {
        setDraft(next.config);
      }
    } catch {
      // 设置页后台刷新失败时不打扰编辑
    }
  }, [dirty]);

  useEffect(() => {
    void loadStatus(true);
    const unsub = listen("friend-relay-changed", () => {
      void loadStatus(false);
    });
    const timer = window.setInterval(() => {
      void loadStatus(false);
    }, 4000);
    return () => {
      window.clearInterval(timer);
      void unsub.then((fn) => fn());
    };
  }, [loadStatus]);

  const knownFriends = useMemo(() => {
    const map = new Map<string, { endpoint_id: string; name: string }>();
    for (const group of [ov.trusted, ov.paired, ov.recent]) {
      for (const dev of group) {
        if (dev.endpoint_id && dev.endpoint_id !== ov.endpoint_id && !map.has(dev.endpoint_id)) {
          map.set(dev.endpoint_id, {
            endpoint_id: dev.endpoint_id,
            name: dev.name || dev.endpoint_id.slice(0, 8),
          });
        }
      }
    }
    return [...map.values()];
  }, [ov.endpoint_id, ov.paired, ov.recent, ov.trusted]);

  const qrSvg = useMemo(
    () =>
      qrModal?.link
        ? renderSVG(qrModal.link, { border: 2, whiteColor: "#ffffff", blackColor: "#000000" })
        : "",
    [qrModal],
  );

  const copyWithToast = (text: string, message: string) => {
    void writeClipboardText(text).then(
      () => toast.success(message),
      () => toast.error(t("复制失败")),
    );
  };

  const toggleEnabled = async (enabled: boolean) => {
    if (toggling) return;
    setToggling(true);
    try {
      const next = await api.friendRelaySetEnabled(enabled);
      setStatus(next);
      setDraft(next.config);
      setDirty(false);
      toast.success(
        enabled
          ? t("好友共享中继已开启，仅对白名单亲友和有效邀请 Token 开放")
          : t("已关闭好友共享中继"),
      );
    } catch (e) {
      toast.error(String(e));
    } finally {
      setToggling(false);
    }
  };

  const patchDraft = (patch: Partial<FriendRelayConfig>) => {
    setDraft((cur) => (cur ? { ...cur, ...patch } : cur));
    setDirty(true);
  };

  const saveGuardrails = async () => {
    if (!draft || savingCfg) return;
    setSavingCfg(true);
    try {
      const next = await api.friendRelayUpdateConfig(draft);
      setStatus(next);
      setDraft(next.config);
      setDirty(false);
      toast.success(t("好友中继安全护栏已保存并立即生效"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setSavingCfg(false);
    }
  };

  const handleResetQuota = async () => {
    if (resettingQuota) return;
    setResettingQuota(true);
    try {
      const next = await api.friendRelayResetQuota();
      setStatus(next);
      toast.success(t("已清零今日流量配额计数并解除熔断"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setResettingQuota(false);
    }
  };

  const issueToken = async () => {
    if (issuingToken) return;
    setIssuingToken(true);
    try {
      const res: CreateFriendRelayTokenResult = await api.friendRelayCreateToken(
        tokenLabel.trim() || t("好友临时凭证"),
        tokenBoundId.trim() || null,
        tokenTtl,
      );
      setTokenLabel("");
      await loadStatus(false);
      if (res.share_link) {
        setQrModal({
          title: res.record.label,
          link: res.share_link,
          token: res.record.token,
        });
      }
      toast.success(t("已签发受 HMAC-SHA256 保护的短期邀请 Token"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setIssuingToken(false);
    }
  };

  const revokeToken = async (tokenId: string) => {
    setBusyAction(`revoke:${tokenId}`);
    try {
      await api.friendRelayRevokeToken(tokenId);
      await loadStatus(false);
      toast.success(t("已吊销该 Token 并断开使用它的连接"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyAction(null);
    }
  };

  const kickPeer = async (endpointId: string, name: string) => {
    setBusyAction(`kick:${endpointId}`);
    try {
      await api.friendRelayKickPeer(endpointId, true, true);
      await loadStatus(false);
      toast.success(t("已踢出「{{name}}」并吊销其 Token / 禁止接入", { name }));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyAction(null);
    }
  };

  const unblockPeer = async (endpointId: string) => {
    setBusyAction(`unblock:${endpointId}`);
    try {
      await api.friendRelayUnblockPeer(endpointId);
      await loadStatus(false);
      toast.success(t("已解除该设备的屏蔽，允许按白名单或新 Token 接入"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyAction(null);
    }
  };

  const stopHopSession = async (sessionId: number) => {
    setBusyAction(`hop:${sessionId}`);
    try {
      await api.friendHopStopSession(sessionId);
      await loadStatus(false);
      toast.success(t("已终止该好友加密跳板转发会话"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusyAction(null);
    }
  };

  const cfg = draft ?? status?.config;
  const shareReach = status?.auto_share?.reach.state;
  const nowSec = Math.floor(Date.now() / 1000);
  const dailyPct = status ? quotaPercent(status.usage.day_bytes, status.usage.daily_limit_bytes) : 0;
  const monthlyPct = status ? quotaPercent(status.usage.month_bytes, status.usage.monthly_limit_bytes) : 0;
  const dailyWarn = status ? isQuotaNearLimit(status.usage.day_bytes, status.usage.daily_limit_bytes) : false;
  const monthlyWarn = status ? isQuotaNearLimit(status.usage.month_bytes, status.usage.monthly_limit_bytes) : false;

  return (
    <div className="mt-2 flex flex-col gap-4 rounded-xl border border-border bg-card/50 p-4">
      {/* 顶部一键总开关 */}
      <div className="flex flex-wrap items-start gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h3 className="text-sm font-semibold">{t("让好友借用我的网络")}</h3>
            {status?.running ? (
              status.quota_tripped_reason ? (
                <Badge variant="destructive">{t("配额已熔断")}</Badge>
              ) : status.paused_reason ? (
                <Badge variant="warning">{t("策略暂停")}</Badge>
              ) : (
                <Badge variant="success">{t("运行中")}</Badge>
              )
            ) : (
              <Badge variant="outline">{t("未开启")}</Badge>
            )}
            <Badge variant="outline">
              <ShieldCheck className="mr-1 size-3" />
              {t("默认严格白名单")}
            </Badge>
          </div>
          <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
            {t("打开后会请在线的好友从外面连一次本机，连得进来就自动借给所有受信任的电脑，对方不用做任何设置。只放行受信任、配对过的设备；本机只转发加密数据，看不到对方的终端、文件和画面。")}
          </p>
        </div>
        <div className="flex items-center gap-2">
          {toggling && <LoaderCircle className="size-4 animate-spin text-muted-foreground" />}
          <Switch
            aria-label={t("让好友借用我的网络")}
            isSelected={status?.config.enabled ?? false}
            isDisabled={disabled || toggling}
            onChange={(val) => void toggleEnabled(val)}
          >
            <Switch.Content>
              <Switch.Control><Switch.Thumb /></Switch.Control>
            </Switch.Content>
          </Switch>
        </div>
      </div>

      {/* 一键借出的进展：外面连不连得进来、借给了谁 */}
      {status?.config.enabled && (
        <AutoShareStatus
          view={status.auto_share}
          running={status.running}
          nowSec={nowSec}
          disabled={disabled}
        />
      )}

      {/* 外面连得进来（或者还没人能帮忙测）：可以复制口令发给没配对过的好友 */}
      {status?.config.enabled && status.running && (shareReach === "reachable" || shareReach === "no_witness") && (
        <ShareToFriend
          verified={shareReach === "reachable"}
          disabled={disabled}
          onQr={(link) => setQrModal({ title: t("发给好友"), link })}
        />
      )}

      {/* 暂停或配额熔断警告 */}
      {(status?.quota_tripped_reason || status?.paused_reason) && (
        <Alert variant="destructive">
          <Ban className="size-4" />
          <AlertTitle>{status.quota_tripped_reason ? t("已触发流量配额熔断") : t("当前策略暂停对外服务")}</AlertTitle>
          <AlertDescription className="flex flex-wrap items-center justify-between gap-2">
            <span>{status.quota_tripped_reason ?? status.paused_reason}</span>
            {status.quota_tripped_reason && (
              <Button size="xs" variant="outline" disabled={resettingQuota} onClick={() => void handleResetQuota()}>
                <RotateCcw data-icon="inline-start" />
                {t("清零今日配额")}
              </Button>
            )}
          </AlertDescription>
        </Alert>
      )}

      {/* 地址、打洞、配额、口令、限速：一般不用动，收起来 */}
      <details className="group rounded-lg border border-border">
        <summary className="flex cursor-pointer select-none items-center gap-1.5 px-3 py-2 text-xs font-medium text-muted-foreground [&::-webkit-details-marker]:hidden">
          <ChevronRight className="size-3.5 transition-transform group-open:rotate-90" />
          {t("高级设置：地址、流量配额、手动签发口令、限速")}
        </summary>
        <div className="flex flex-col gap-4 border-t border-border p-3">
      {/* 运行地址、端口打洞与指纹详情 */}
      {status?.running && (
        <div className="grid gap-3 rounded-lg border border-border bg-muted/25 p-3 text-xs sm:grid-cols-2">
          <div className="flex flex-col gap-1">
            <span className="font-medium text-muted-foreground">{t("对外可达地址（自动探测 IPv6 / UPnP / PCP）")}</span>
            {status.reachable_urls.map((url) => (
              <div key={url} className="flex items-center gap-1.5">
                <code className="min-w-0 flex-1 truncate rounded bg-background/80 px-2 py-1 font-mono text-[11px]">
                  {url}
                </code>
                <Button
                  type="button"
                  size="icon-xs"
                  variant="ghost"
                  aria-label={t("复制地址")}
                  onClick={() => copyWithToast(url, t("中继地址已复制"))}
                >
                  <Copy />
                </Button>
              </div>
            ))}
            {status.tls_fingerprint && (
              <div className="mt-1 flex items-center gap-1.5">
                <span className="shrink-0 text-muted-foreground">{t("TLS 指纹：")}</span>
                <code className="min-w-0 flex-1 truncate rounded bg-background/80 px-1.5 py-0.5 font-mono text-[11px]">
                  {status.tls_fingerprint}
                </code>
                <Button
                  type="button"
                  size="icon-xs"
                  variant="ghost"
                  aria-label={t("复制 TLS 指纹")}
                  onClick={() => copyWithToast(status.tls_fingerprint!, t("TLS 指纹已复制"))}
                >
                  <Copy />
                </Button>
              </div>
            )}
          </div>
          <div className="flex flex-col gap-1.5">
            <span className="font-medium text-muted-foreground">{t("路由打洞与实时限速状态")}</span>
            <div className="flex flex-wrap gap-1.5">
              <Badge variant={status.pinhole.ipv6_pcp_tcp ? "success" : "outline"}>
                {status.pinhole.ipv6_pcp_tcp ? t("IPv6 PCP TCP 已放行") : t("IPv6 直通 / 本地")}
              </Badge>
              <Badge variant={status.pinhole.ipv4_mapped_tcp ? "success" : "outline"}>
                {status.pinhole.ipv4_mapped_tcp ? t("UPnP/NAT-PMP TCP 已映射") : t("IPv4 无网关映射")}
              </Badge>
              <Badge variant="secondary">
                {t("当前单友均分上限 {{mbps}} Mbps", { mbps: status.effective_per_client_mbps })}
              </Badge>
            </div>
            <p className="text-[11px] leading-relaxed text-muted-foreground">{status.pinhole.detail}</p>
          </div>
        </div>
      )}

      {/* 今日 / 本月配额进度 */}
      {status && (
        <div className="grid gap-3 rounded-lg border border-border bg-muted/20 p-3 text-xs sm:grid-cols-2">
          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-medium">
                {t("今日已用")}：{formatBytesShort(status.usage.day_bytes)} / {formatBytesShort(status.usage.daily_limit_bytes)}
              </span>
              <Badge variant={dailyWarn ? "warning" : "outline"}>{dailyPct}%</Badge>
            </div>
            <div className="h-1.5 overflow-hidden rounded-full bg-muted">
              <div
                className={dailyWarn ? "h-full bg-warning transition-all" : "h-full bg-success transition-all"}
                style={{ width: `${dailyPct}%` }}
              />
            </div>
          </div>
          <div className="flex flex-col gap-1.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-medium">
                {t("本月已用")}：{formatBytesShort(status.usage.month_bytes)} / {formatBytesShort(status.usage.monthly_limit_bytes)}
              </span>
              <div className="flex items-center gap-1.5">
                <Badge variant={monthlyWarn ? "warning" : "outline"}>{monthlyPct}%</Badge>
                <Button type="button" size="xs" variant="ghost" disabled={resettingQuota} onClick={() => void handleResetQuota()}>
                  <RotateCcw data-icon="inline-start" />
                  {t("清零今日")}
                </Button>
              </div>
            </div>
            <div className="h-1.5 overflow-hidden rounded-full bg-muted">
              <div
                className={monthlyWarn ? "h-full bg-warning transition-all" : "h-full bg-primary transition-all"}
                style={{ width: `${monthlyPct}%` }}
              />
            </div>
          </div>
        </div>
      )}

      {/* 活跃借用好友可观测表 */}
      <div className="flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5 text-xs font-medium">
            <Users className="size-3.5 text-muted-foreground" />
            <span>{t("正在借用的好友（{{count}}）", { count: status?.active_peers.length ?? 0 })}</span>
          </div>
          <Button type="button" size="xs" variant="ghost" onClick={() => void loadStatus(false)}>
            <RefreshCw data-icon="inline-start" />
            {t("刷新")}
          </Button>
        </div>
        {!status || status.active_peers.length === 0 ? (
          <div className="rounded-lg border border-dashed border-border px-3 py-2.5 text-xs text-muted-foreground">
            {t("当前没有正在连接本机中继的好友。")}
          </div>
        ) : (
          <div className="flex flex-col gap-1.5">
            {status.active_peers.map((peer) => (
              <div
                key={peer.endpoint_id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-background/70 px-3 py-2 text-xs"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-medium truncate">{peer.name}</span>
                    <Badge variant="outline">{peer.auth_source}</Badge>
                    {peer.rtt_ms != null && (
                      <Badge variant="secondary">{peer.rtt_ms} ms</Badge>
                    )}
                  </div>
                  <div className="mt-0.5 font-mono text-[11px] text-muted-foreground">
                    {peer.endpoint_id.slice(0, 12)}… · {t("已转发")} {formatBytesShort(peer.bytes_forwarded)} · {t("时长")} {formatDurationShort(nowSec - peer.connected_at)}
                  </div>
                </div>
                <Button
                  type="button"
                  size="xs"
                  variant="destructive"
                  disabled={busyAction === `kick:${peer.endpoint_id}`}
                  onClick={() => void kickPeer(peer.endpoint_id, peer.name)}
                >
                  <UserX data-icon="inline-start" />
                  {t("一键踢出并吊销该 Token")}
                </Button>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* 活跃加密跳板会话（ALPN_HOP） */}
      {status && status.hop_sessions.length > 0 && (
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-1.5 text-xs font-medium">
            <Cable className="size-3.5 text-muted-foreground" />
            <span>{t("正在代转的好友加密跳板（{{count}}）", { count: status.hop_sessions.length })}</span>
          </div>
          <div className="flex flex-col gap-1.5">
            {status.hop_sessions.map((hop) => (
              <div
                key={hop.id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-background/70 px-3 py-2 text-xs"
              >
                <div className="min-w-0 flex-1">
                  <div className="font-medium truncate">
                    {hop.peer_a_name} ↔ {hop.peer_b_name}
                  </div>
                  <div className="font-mono text-[11px] text-muted-foreground">
                    {t("密文转发")} {formatBytesShort(hop.bytes_a_to_b + hop.bytes_b_to_a)} · {formatDurationShort(nowSec - hop.started_at)}
                  </div>
                </div>
                <Button
                  type="button"
                  size="xs"
                  variant="destructive"
                  disabled={busyAction === `hop:${hop.id}`}
                  onClick={() => void stopHopSession(hop.id)}
                >
                  <Power data-icon="inline-start" />
                  {t("终止跳板")}
                </Button>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* 短期邀请 Token 签发与管理 */}
      <div className="flex flex-col gap-2.5 rounded-lg border border-border bg-muted/15 p-3">
        <div className="flex items-center gap-1.5 text-xs font-medium">
          <KeyRound className="size-3.5 text-muted-foreground" />
          <span>{t("签发短期邀请 Token（HMAC-SHA256 防伪且可随时秒级吊销）")}</span>
        </div>
        <div className="grid gap-2 sm:grid-cols-2">
          <Input
            variant="secondary"
            value={tokenLabel}
            onChange={(e) => setTokenLabel(e.target.value)}
            placeholder={t("备注名称，如：小王周末用")}
            disabled={issuingToken || disabled}
          />
          <Select
            aria-label={t("绑定指定好友设备（可选）")}
            selectedKey={tokenBoundId || "__any__"}
            isDisabled={issuingToken || disabled}
            onSelectionChange={(key) => {
              const val = String(key ?? "__any__");
              setTokenBoundId(val === "__any__" ? "" : val);
            }}
          >
            <Select.Trigger className="w-full min-w-0 text-xs">
              <Select.Value />
              <Select.Indicator />
            </Select.Trigger>
            <Select.Popover>
              <ListBox>
                <ListBox.Item id="__any__" textValue={t("不限好友公钥（持有效 Token 即可）")}>
                  <Label>{t("不限好友公钥（持有效 Token 即可）")}</Label>
                  <ListBox.ItemIndicator />
                </ListBox.Item>
                {knownFriends.map((f) => {
                  const label = t("仅限：{{name}}", { name: f.name });
                  return (
                    <ListBox.Item key={f.endpoint_id} id={f.endpoint_id} textValue={label}>
                      <Label>{label}</Label>
                      <ListBox.ItemIndicator />
                    </ListBox.Item>
                  );
                })}
              </ListBox>
            </Select.Popover>
          </Select>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <span className="shrink-0 text-[11px] text-muted-foreground">{t("有效期")}</span>
          <ToggleButtonGroup
            aria-label={t("邀请 Token 有效期")}
            size="sm"
            fullWidth
            selectionMode="single"
            disallowEmptySelection
            className="min-w-0 flex-1"
            selectedKeys={[String(tokenTtl)]}
            onSelectionChange={(keys) => {
              const key = [...keys][0];
              if (key != null) setTokenTtl(Number(key));
            }}
          >
            {TTL_PRESETS.map((p) => (
              <ToggleButton key={p.key} id={String(p.secs)} isDisabled={issuingToken || disabled}>
                {ttlLabel(p.key)}
              </ToggleButton>
            ))}
          </ToggleButtonGroup>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <Button type="button" size="sm" variant="outline" disabled={issuingToken || disabled} onClick={() => void issueToken()}>
            {issuingToken && <LoaderCircle data-icon="inline-start" className="animate-spin" />}
            {t("签发邀请 Token")}
          </Button>
          {!status?.running && (
            <span className="text-[11px] text-muted-foreground">
              {t("提示：开启共享中继后将自动生成包含本机地址与 TLS 指纹的完整分享二维码。")}
            </span>
          )}
        </div>
        {status && status.tokens.length > 0 && (
          <div className="mt-1 flex flex-col gap-1.5">
            {status.tokens.slice(0, 8).map((tok) => (
              <div
                key={tok.id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border/80 bg-background/70 px-2.5 py-1.5 text-xs"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="font-medium">{tok.label}</span>
                    {tok.revoked ? (
                      <Badge variant="destructive">{t("已吊销")}</Badge>
                    ) : tok.expired ? (
                      <Badge variant="outline">{t("已过期")}</Badge>
                    ) : (
                      <Badge variant="success">
                        {t("剩余 {{time}}", { time: formatDurationShort(Math.max(0, tok.expires_at - nowSec)) })}
                      </Badge>
                    )}
                    {tok.bound_endpoint_id && (
                      <Badge variant="outline">{tok.bound_endpoint_id.slice(0, 8)}…</Badge>
                    )}
                  </div>
                  <div className="truncate font-mono text-[11px] text-muted-foreground">{tok.token}</div>
                </div>
                <div className="flex items-center gap-1">
                  {tok.share_link && !tok.revoked && !tok.expired && (
                    <>
                      <Button
                        type="button"
                        size="icon-xs"
                        variant="ghost"
                        title={t("复制中继分享口令")}
                        aria-label={t("复制中继分享口令")}
                        onClick={() => copyWithToast(tok.share_link!, t("中继分享口令已复制"))}
                      >
                        <Copy />
                      </Button>
                      <Button
                        type="button"
                        size="icon-xs"
                        variant="ghost"
                        title={t("显示二维码")}
                        aria-label={t("显示二维码")}
                        onClick={() => setQrModal({ title: tok.label, link: tok.share_link!, token: tok.token })}
                      >
                        <QrCode />
                      </Button>
                    </>
                  )}
                  {!tok.revoked && (
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      className="text-destructive"
                      disabled={busyAction === `revoke:${tok.id}`}
                      onClick={() => void revokeToken(tok.id)}
                    >
                      <Trash2 data-icon="inline-start" />
                      {t("吊销")}
                    </Button>
                  )}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      {/* 已屏蔽设备恢复名单 */}
      {status && status.blocked_peers.length > 0 && (
        <div className="flex flex-col gap-1.5 rounded-lg border border-border bg-muted/15 p-3 text-xs">
          <div className="flex items-center gap-1.5 font-medium">
            <ShieldOff className="size-3.5 text-destructive" />
            <span>{t("已踢出并拒绝接入的设备（{{count}}）", { count: status.blocked_peers.length })}</span>
          </div>
          {status.blocked_peers.map((b) => (
            <div key={b.endpoint_id} className="flex flex-wrap items-center justify-between gap-2 rounded bg-background/70 px-2.5 py-1.5">
              <div className="min-w-0 flex-1">
                <div className="truncate font-mono text-[11px]">{b.endpoint_id}</div>
                <div className="text-[11px] text-muted-foreground">{b.reason}</div>
              </div>
              <Button
                type="button"
                size="xs"
                variant="outline"
                disabled={busyAction === `unblock:${b.endpoint_id}`}
                onClick={() => void unblockPeer(b.endpoint_id)}
              >
                {t("解除屏蔽")}
              </Button>
            </div>
          ))}
        </div>
      )}

      {/* 防 PCDN 与安全护栏设置 */}
      {cfg && (
        <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted/15 p-3">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-1.5 text-xs font-medium">
              <Activity className="size-3.5 text-muted-foreground" />
              <span>{t("防 PCDN 限速、流量熔断与电源/闲时护栏")}</span>
            </div>
            <Button
              type="button"
              size="sm"
              disabled={!dirty || savingCfg || disabled}
              onClick={() => void saveGuardrails()}
            >
              {savingCfg ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Save data-icon="inline-start" />}
              {t("保存护栏")}
            </Button>
          </div>
          <div className="grid gap-3 sm:grid-cols-3">
            <Field>
              <FieldLabel htmlFor="fr-per-client">{t("单好友限速 (Mbps)")}</FieldLabel>
              <Input
                id="fr-per-client"
                type="number"
                variant="secondary"
                min={1}
                max={200}
                value={cfg.per_client_mbps}
                onChange={(e) => patchDraft({ per_client_mbps: Number(e.target.value) || 20 })}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="fr-total-mbps">{t("总共享上限 (Mbps)")}</FieldLabel>
              <Input
                id="fr-total-mbps"
                type="number"
                variant="secondary"
                min={1}
                max={500}
                value={cfg.total_mbps}
                onChange={(e) => patchDraft({ total_mbps: Number(e.target.value) || 40 })}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="fr-max-friends">{t("最多同时服务好友 (1–5)")}</FieldLabel>
              <Input
                id="fr-max-friends"
                type="number"
                variant="secondary"
                min={1}
                max={5}
                value={cfg.max_concurrent_friends}
                onChange={(e) => patchDraft({ max_concurrent_friends: Number(e.target.value) || 4 })}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="fr-daily-gb">{t("每日流量熔断 (GB)")}</FieldLabel>
              <Input
                id="fr-daily-gb"
                type="number"
                variant="secondary"
                min={1}
                max={1024}
                step="0.5"
                value={mbToGb(cfg.daily_quota_mb)}
                onChange={(e) => patchDraft({ daily_quota_mb: gbToMb(Number(e.target.value)) })}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="fr-monthly-gb">{t("每月流量熔断 (GB)")}</FieldLabel>
              <Input
                id="fr-monthly-gb"
                type="number"
                variant="secondary"
                min={1}
                max={10240}
                step="1"
                value={mbToGb(cfg.monthly_quota_mb)}
                onChange={(e) => patchDraft({ monthly_quota_mb: gbToMb(Number(e.target.value)) })}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="fr-screen-mbps">{t("远控画面上限 (Mbps)")}</FieldLabel>
              <Input
                id="fr-screen-mbps"
                type="number"
                variant="secondary"
                min={1}
                max={50}
                value={cfg.max_screen_mbps}
                onChange={(e) => patchDraft({ max_screen_mbps: Number(e.target.value) || 18 })}
              />
            </Field>
          </div>

          <div className="grid gap-3 sm:grid-cols-2">
            <Field>
              <FieldLabel htmlFor="fr-name">{t("中继节点显示名称（可选）")}</FieldLabel>
              <Input
                id="fr-name"
                variant="secondary"
                value={cfg.display_name ?? ""}
                placeholder={t("默认：我的好友共享中继")}
                onChange={(e) => patchDraft({ display_name: e.target.value || null })}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="fr-public-host">{t("自定义公网域名 / IP（可选）")}</FieldLabel>
              <Input
                id="fr-public-host"
                variant="secondary"
                value={cfg.public_host ?? ""}
                placeholder={t("留空则自动探测公网 IPv6 与网关映射")}
                onChange={(e) => patchDraft({ public_host: e.target.value || null })}
              />
            </Field>
          </div>

          <div className="flex flex-col gap-2 pt-1 text-xs">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Monitor className="size-3.5 text-muted-foreground" />
                <span>{t("允许采用该节点的好友传输远程画面")}</span>
              </div>
              <Switch
                aria-label={t("允许采用该节点的好友传输远程画面")}
                isSelected={cfg.allow_screen}
                onChange={(val) => patchDraft({ allow_screen: val })}
              >
                <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control></Switch.Content>
              </Switch>
            </div>
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Network className="size-3.5 text-muted-foreground" />
                <span>{t("自动尝试 UPnP / NAT-PMP / IPv6 PCP 路由器打洞")}</span>
              </div>
              <Switch
                aria-label={t("自动尝试 UPnP / NAT-PMP / IPv6 PCP 路由器打洞")}
                isSelected={cfg.auto_portmap}
                onChange={(val) => patchDraft({ auto_portmap: val })}
              >
                <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control></Switch.Content>
              </Switch>
            </div>
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Power className="size-3.5 text-muted-foreground" />
                <span>{t("仅本机插电（AC 电源）时开放共享，电池供电自动暂停")}</span>
              </div>
              <Switch
                aria-label={t("仅本机插电时开放共享")}
                isSelected={cfg.require_ac_power}
                onChange={(val) => patchDraft({ require_ac_power: val })}
              >
                <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control></Switch.Content>
              </Switch>
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span>{t("仅在闲时时段自动开放（其余时段自动暂停外部接入）")}</span>
              <div className="flex items-center gap-2">
                {cfg.idle_only && (
                  <div className="flex items-center gap-1 font-mono">
                    <Input
                      aria-label={t("闲时开始小时")}
                      type="number"
                      className="w-16"
                      variant="secondary"
                      min={0}
                      max={23}
                      value={cfg.idle_start_hour}
                      onChange={(e) => patchDraft({ idle_start_hour: Number(e.target.value) || 0 })}
                    />
                    <span>:00 –</span>
                    <Input
                      aria-label={t("闲时结束小时")}
                      type="number"
                      className="w-16"
                      variant="secondary"
                      min={0}
                      max={23}
                      value={cfg.idle_end_hour}
                      onChange={(e) => patchDraft({ idle_end_hour: Number(e.target.value) || 0 })}
                    />
                    <span>:00</span>
                  </div>
                )}
                <Switch
                  aria-label={t("仅在闲时时段自动开放")}
                  isSelected={cfg.idle_only}
                  onChange={(val) => patchDraft({ idle_only: val })}
                >
                  <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control></Switch.Content>
                </Switch>
              </div>
            </div>
          </div>
          <FieldDescription>
            {t("每天/每月配额达到上限后立即切断所有转发并拒绝新连接，次日零点或手动“清零今日配额”后恢复。")}
          </FieldDescription>
        </div>
      )}

        </div>
      </details>

      {/* 邀请二维码弹窗 */}
      <Dialog open={!!qrModal} onOpenChange={(open) => !open && setQrModal(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("好友中继分享二维码 · {{title}}", { title: qrModal?.title ?? "" })}</DialogTitle>
            <DialogDescription>
              {t("好友在设置或主窗口粘贴此口令 / 扫码即可一键导入，并凭短期 Token 安全接入。")}
            </DialogDescription>
          </DialogHeader>
          {qrModal && (
            <div className="flex flex-col items-center gap-3">
              {qrSvg && (
                <div
                  className="rounded-lg border border-border bg-white p-2 [&>svg]:h-48 [&>svg]:w-48"
                  dangerouslySetInnerHTML={{ __html: qrSvg }}
                />
              )}
              <code className="w-full break-all rounded-md bg-muted px-3 py-2 font-mono text-[11px]">
                {qrModal.link}
              </code>
            </div>
          )}
          <DialogFooter>
            {qrModal?.token && (
              <Button type="button" variant="outline" onClick={() => qrModal.token && copyWithToast(qrModal.token, t("Token 已复制"))}>
                {t("仅复制 Token")}
              </Button>
            )}
            <Button type="button" onClick={() => qrModal && copyWithToast(qrModal.link, t("中继分享口令已复制"))}>
              <Copy data-icon="inline-start" />
              {t("复制分享口令")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </div>
  );
}
