import { useEffect, useState } from "react";
import { ArrowDownToLine, ArrowUpFromLine, Check, LoaderCircle, RefreshCw, Rocket, Send, ShieldCheck, Users } from "lucide-react";
import { Switch } from "@heroui/react";
import {
  api,
  type FleetPeerVersionView,
  type PeerDistributeResult,
  type SyncPeerView,
  type SyncRole,
  type SyncStatusView,
  type VersionCompareStatus,
} from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

function versionBadge(status?: VersionCompareStatus | null, version?: string | null) {
  if (!status && !version) return null;
  if (status === "up_to_date") {
    return (
      <Badge variant="success" className="font-mono">
        {version ? `v${version} · ` : ""}
        {t("版本一致")}
      </Badge>
    );
  }
  if (status === "behind") {
    return (
      <Badge variant="warning" className="font-mono">
        {version ? `v${version} · ` : ""}
        {t("版本落后")}
      </Badge>
    );
  }
  if (status === "ahead") {
    return (
      <Badge variant="secondary" className="font-mono">
        {version ? `v${version} · ` : ""}
        {t("版本更高")}
      </Badge>
    );
  }
  if (status === "channel_mismatch") {
    return (
      <Badge variant="warning" className="font-mono">
        {version ? `v${version} · ` : ""}
        {t("通道不同")}
      </Badge>
    );
  }
  if (status === "unsupported_legacy") {
    return <Badge variant="warning">{t("旧版未支持")}</Badge>;
  }
  if (version) {
    return (
      <Badge variant="outline" className="font-mono">
        v{version}
      </Badge>
    );
  }
  return null;
}

export function PeerWhitelistSection({
  status,
  peers,
  busy,
  lastDistribute,
  onSetRole,
  onSetAutoAllow,
  onAllowPeer,
  onPush,
  onPull,
  onDistribute,
  onRefreshPeers,
}: {
  status: SyncStatusView;
  peers: SyncPeerView[];
  busy: boolean;
  lastDistribute: PeerDistributeResult[];
  onSetRole: (role: SyncRole, anchor?: string | null) => Promise<void>;
  onSetAutoAllow: (enabled: boolean) => Promise<void>;
  onAllowPeer: (target: string, allow: boolean) => Promise<void>;
  onPush: () => Promise<void>;
  onPull: (peerTarget?: string | null) => Promise<void>;
  onDistribute: (target?: string | null) => Promise<void>;
  onRefreshPeers: () => Promise<void>;
}) {
  const [anchorInput, setAnchorInput] = useState(status.anchor_endpoint_id ?? "");
  const [fleetVersions, setFleetVersions] = useState<Record<string, FleetPeerVersionView>>({});
  const [versionScanning, setVersionScanning] = useState(false);
  const [versionNotifying, setVersionNotifying] = useState(false);
  const [notifyingTarget, setNotifyingTarget] = useState<string | null>(null);

  useEffect(() => {
    setAnchorInput(status.anchor_endpoint_id ?? "");
  }, [status.anchor_endpoint_id]);

  const checkWhitelistVersions = async () => {
    setVersionScanning(true);
    try {
      const payload = await api.versionSyncFleet("anchor_peers");
      const next: Record<string, FleetPeerVersionView> = {};
      for (const p of payload.peers) {
        next[p.endpoint_id] = p;
      }
      setFleetVersions(next);
      await onRefreshPeers();
    } catch (e) {
      toast.error(String(e));
    } finally {
      setVersionScanning(false);
    }
  };

  const notifyWhitelistVersions = async (targetEp?: string | null) => {
    if (targetEp) {
      setNotifyingTarget(targetEp);
    } else {
      setVersionNotifying(true);
    }
    try {
      const res = await api.versionSyncRemoteUpdate({
        target: targetEp ?? null,
        scope: "anchor_peers",
        force: Boolean(targetEp),
        queueOffline: true,
        allowExecFallback: true,
        notifyOnly: false,
      });
      const started = res.results.filter((r) => r.outcome === "update_started").length;
      const sent = res.results.filter((r) => r.outcome === "notified").length;
      const queued = res.results.filter((r) => r.outcome === "offline_queued").length;
      if (targetEp && res.results[0]) {
        const first = res.results[0];
        if (first.outcome === "failed" || first.outcome === "rejected_not_trusted") {
          toast.error(first.detail || first.outcome);
        } else {
          toast.success(first.detail || t("已向 {{name}} 触发远程更新", { name: first.name }));
        }
      } else if (res.results.length === 0) {
        toast.notice(t("白名单中暂无可操作的成员设备"));
      } else {
        toast.success(
          t("白名单远程更新已处理：已启动升级 {{started}} 台，提醒 {{sent}} 台，离线排队 {{queued}} 台", {
            started,
            sent,
            queued,
          }),
        );
      }
      await checkWhitelistVersions();
    } catch (e) {
      toast.error(String(e));
    } finally {
      setVersionNotifying(false);
      setNotifyingTarget(null);
    }
  };

  const roleCard = (
    role: SyncRole,
    title: string,
    desc: string,
  ) => {
    const active = status.role === role;
    return (
      <button
        type="button"
        disabled={busy}
        onClick={() => {
          if (active && role !== "peer") return;
          void onSetRole(role, role === "peer" ? anchorInput.trim() || null : null);
        }}
        className={`flex flex-col gap-1 rounded-lg border p-3 text-left transition-colors disabled:opacity-60 ${
          active
            ? "border-primary bg-primary/10 text-foreground"
            : "border-border bg-muted-surface/40 text-muted-foreground hover:bg-muted-surface"
        }`}
      >
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs font-semibold text-foreground">{title}</span>
          {active && <Check className="size-3.5 text-primary" />}
        </div>
        <span className="text-xs leading-relaxed">{desc}</span>
      </button>
    );
  };

  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="flex items-center gap-2 text-sm">
            <Users className="size-4" />
            {t("单锚点角色与 P2P 机群分发白名单")}
          </CardTitle>
          <Button type="button" size="sm" variant="ghost" onPress={() => void onRefreshPeers()}>
            <RefreshCw data-icon="inline-start" />
            {t("刷新名单")}
          </Button>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <div className="grid gap-2.5 sm:grid-cols-3">
          {roleCard(
            "anchor",
            t("Anchor（云端锚点机）"),
            t("连接外置存储（R2 / PAT / WebDAV / 本地同步盘），并作为在线网关向白名单 Peer 分发密文。"),
          )}
          {roleCard(
            "peer",
            t("Peer（纯 P2P 成员）"),
            t("免登 Google 或填云端凭证；仅经 P2P 加密通道与锚点机或互信成员同步 Vault 增量。"),
          )}
          {roleCard(
            "off",
            t("Off（排除在本机群外）"),
            t("临时/公用设备仅做单向控制，不收发机群名单、备注与同步增量。"),
          )}
        </div>

        {status.role === "peer" && (
          <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted-surface/40 p-3">
            <div className="flex flex-wrap items-end gap-2">
              <Field className="min-w-[220px] flex-1">
                <FieldLabel>{t("【可选】指定主 Anchor 锚点设备（设备名 / 设备码 / 公钥）")}</FieldLabel>
                <Input
                  value={anchorInput}
                  onChange={(e) => setAnchorInput(e.target.value)}
                  placeholder={t("留空则从白名单内任一在线锚点/成员拉取")}
                />
                <FieldDescription>
                  {t("核准 SAS 后会自动绑定锚点，也可点击下方已知设备快速选定。")}
                </FieldDescription>
              </Field>
              <Button
                type="button"
                size="sm"
                isDisabled={busy}
                onPress={() => void onSetRole("peer", anchorInput.trim() || null)}
              >
                {t("保存锚点绑定")}
              </Button>
            </div>
            {peers.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="text-xs text-muted-foreground">{t("可选锚点设备：")}</span>
                {peers.map((p) => (
                  <Button
                    key={p.endpoint_id}
                    type="button"
                    size="xs"
                    variant={anchorInput.trim() === p.endpoint_id ? "secondary" : "outline"}
                    onPress={() => setAnchorInput(p.endpoint_id)}
                  >
                    {p.name} ({p.fingerprint})
                  </Button>
                ))}
              </div>
            )}
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-muted-surface/40 p-3">
          <div className="min-w-0 flex-1">
            <div className="text-xs font-medium">{t("新设备通过 2FA 后自动纳入 P2P 分发白名单")}</div>
            <div className="text-xs text-muted-foreground">
              {t("关闭时需由您在下方列表中逐台手动点按「允许分发」，适合严格控制公用/测试设备。")}
            </div>
          </div>
          <Switch
            isSelected={status.auto_allow_enrolled_peers}
            onChange={(val) => {
              if (!busy) void onSetAutoAllow(val);
            }}
            aria-label={t("新设备通过 2FA 后自动纳入 P2P 分发白名单")}
          >
            <Switch.Content>
              <Switch.Control><Switch.Thumb /></Switch.Control>
            </Switch.Content>
          </Switch>
        </div>

        <div className="flex flex-wrap gap-2">
          <Button type="button" size="sm" isDisabled={busy} onPress={() => void onPush()}>
            <ArrowUpFromLine data-icon="inline-start" />
            {t("加密推送本机增量 (push)")}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            isDisabled={busy}
            onPress={() => void onPull(null)}
          >
            <ArrowDownToLine data-icon="inline-start" />
            {t("拉取并无冲突合并 (pull)")}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            isDisabled={busy}
            onPress={() => void onDistribute(null)}
          >
            <Send data-icon="inline-start" />
            {t("分发至全部白名单设备 (distribute)")}
          </Button>
          {status.role === "anchor" && (
            <>
              <Button
                type="button"
                size="sm"
                variant="outline"
                isDisabled={busy || versionScanning}
                onPress={() => void checkWhitelistVersions()}
              >
                {versionScanning ? (
                  <LoaderCircle data-icon="inline-start" className="animate-spin" />
                ) : (
                  <RefreshCw data-icon="inline-start" />
                )}
                {t("检测白名单版本")}
              </Button>
              <Button
                type="button"
                size="sm"
                variant="secondary"
                isDisabled={busy || versionNotifying || versionScanning}
                onPress={() => void notifyWhitelistVersions(null)}
              >
                {versionNotifying ? (
                  <LoaderCircle data-icon="inline-start" className="animate-spin" />
                ) : (
                  <Rocket data-icon="inline-start" />
                )}
                {t("一键远程更新白名单落后设备")}
              </Button>
            </>
          )}
        </div>

        {lastDistribute.length > 0 && (
          <Alert>
            <AlertTitle>{t("最近一次 P2P 分发结果")}</AlertTitle>
            <AlertDescription>
              <ul className="mt-1 flex flex-col gap-1 text-xs">
                {lastDistribute.map((r) => (
                  <li key={r.endpoint_id}>
                    {r.ok
                      ? t("✔ {{name}}：推送 {{pushed}} 份，拉回 {{pulled}} 份", {
                          name: r.name,
                          pushed: r.pushed_events,
                          pulled: r.pulled_events,
                        })
                      : t("✘ {{name}}：{{err}}", {
                          name: r.name,
                          err: r.error ?? t("失败"),
                        })}
                  </li>
                ))}
              </ul>
            </AlertDescription>
          </Alert>
        )}

        <div className="flex flex-col gap-2">
          {peers.length === 0 ? (
            <p className="text-xs text-muted-foreground">
              {t("暂无已配对或受信设备；先通过 P2PCLI 配对连接设备后，可在此精确勾选允许同步的成员。")}
            </p>
          ) : (
            peers.map((p) => {
              const liveVer = fleetVersions[p.endpoint_id];
              const peerVer = liveVer?.version ?? p.app_version;
              const peerStatus = liveVer?.status ?? p.version_status;
              return (
              <div
                key={p.endpoint_id}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted-surface/30 p-3"
              >
                <div className="min-w-0 flex-1">
                  <div className="flex flex-row flex-wrap items-center gap-1.5">
                    <span className="text-xs font-medium">{p.name}</span>
                    <Badge variant="outline">{p.platform}</Badge>
                    {p.online && <Badge variant="success">{t("在线")}</Badge>}
                    {versionBadge(peerStatus, peerVer)}
                    {p.enrolled ? (
                      <Badge variant="secondary">
                        <ShieldCheck className="mr-1 size-3" />
                        {t("2FA 已入网")}
                      </Badge>
                    ) : (
                      <Badge variant="outline">{t("未完成 2FA")}</Badge>
                    )}
                    {p.revoked && <Badge variant="destructive">{t("已撤销")}</Badge>}
                  </div>
                  <div className="mt-1 truncate font-mono text-[11px] text-muted-foreground">
                    {p.fingerprint} · {p.endpoint_id}
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  {status.role === "anchor" &&
                    p.allowed_for_p2p &&
                    !p.revoked &&
                    (peerStatus === "behind" || peerStatus === "unsupported_legacy") && (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        isDisabled={busy || notifyingTarget === p.endpoint_id}
                        onPress={() => void notifyWhitelistVersions(p.endpoint_id)}
                      >
                        <Rocket data-icon="inline-start" />
                        {t("一键远程更新")}
                      </Button>
                    )}
                  {!p.revoked && (
                    <Button
                      type="button"
                      size="sm"
                      variant={p.allowed_for_p2p ? "secondary" : "outline"}
                      isDisabled={busy}
                      onPress={() => void onAllowPeer(p.endpoint_id, !p.allowed_for_p2p)}
                    >
                      {p.allowed_for_p2p ? t("移出白名单") : t("允许 P2P 分发")}
                    </Button>
                  )}
                </div>
              </div>
              );
            })
          )}
        </div>
      </CardContent>
    </Card>
  );
}
