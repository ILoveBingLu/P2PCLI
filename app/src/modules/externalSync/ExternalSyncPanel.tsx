import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { LoaderCircle, PowerOff, RefreshCw, Settings2, ShieldCheck, Trash2 } from "lucide-react";
import {
  api,
  type BackendTestReport,
  type DeviceEnrollmentCert,
  type PeerDistributeResult,
  type PendingSasRecord,
  type SignedRevocation,
  type SyncBackendConfig,
  type SyncBackendSecrets,
  type SyncPeerView,
  type SyncRole,
  type SyncRpcRequest,
  type SyncRpcResponse,
  type SyncStatusView,
  type TwoFaSetupOutput,
} from "@/api";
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
import type { ModulePanelProps } from "../registry";
import { BackendConfigSection } from "./BackendConfigSection";
import { PeerWhitelistSection } from "./PeerWhitelistSection";
import { TwoFactorSection } from "./TwoFactorSection";
import { VaultAuthSection } from "./VaultAuthSection";

type SyncTab = "overview" | "backend" | "peers" | "twofa";

export default function ExternalSyncPanel({
  module: mod,
  busy: moduleBusy,
  onDisable,
  onPurge,
  onOpenSettings,
}: ModulePanelProps) {
  const [tab, setTab] = useState<SyncTab>("overview");
  const [status, setStatus] = useState<SyncStatusView | null>(null);
  const [peers, setPeers] = useState<SyncPeerView[]>([]);
  const [enrolledCerts, setEnrolledCerts] = useState<DeviceEnrollmentCert[]>([]);
  const [revocations, setRevocations] = useState<SignedRevocation[]>([]);
  const [pendingSas, setPendingSas] = useState<PendingSasRecord[]>([]);
  const [setupOutput, setSetupOutput] = useState<TwoFaSetupOutput | null>(null);
  const [lastDistribute, setLastDistribute] = useState<PeerDistributeResult[]>([]);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmPurge, setConfirmPurge] = useState(false);
  const [preferredSasTarget, setPreferredSasTarget] = useState<string | null>(null);

  const loadAll = useCallback(async () => {
    setError(null);
    try {
      const [detailsRes, peersRes] = await Promise.all([
        api.externalSyncRpc({ op: "list_details" }),
        api.externalSyncRpc({ op: "peers_list" }),
      ]);
      if (detailsRes.res === "details") {
        setStatus(detailsRes.status);
        setEnrolledCerts(detailsRes.enrolled_certs);
        setRevocations(detailsRes.revocations);
        setPendingSas(detailsRes.pending_sas);
      }
      if (peersRes.res === "peers") {
        setPeers(peersRes.peers);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadAll();
    const unsubPromise = listen("external-sync-changed", () => {
      void loadAll();
    });
    return () => {
      void unsubPromise.then((fn) => fn());
    };
  }, [loadAll]);

  const callRpc = async (request: SyncRpcRequest): Promise<SyncRpcResponse | null> => {
    setBusy(true);
    setError(null);
    try {
      const resp = await api.externalSyncRpc(request);
      await loadAll();
      return resp;
    } catch (e) {
      const msg = String(e);
      setError(msg);
      toast.error(msg);
      return null;
    } finally {
      setBusy(false);
    }
  };

  if (loading && !status) {
    return (
      <div className="loading-state p-8" role="status">
        <LoaderCircle className="animate-spin" />
        {t("正在加载外置加密同步面板…")}
      </div>
    );
  }

  const effectiveBusy = busy || moduleBusy;

  const navTab = (id: SyncTab, label: string, badgeCount?: number) => (
    <Button
      type="button"
      size="sm"
      variant={tab === id ? "default" : "outline"}
      onPress={() => setTab(id)}
    >
      {label}
      {badgeCount != null && badgeCount > 0 && (
        <Badge variant="warning" className="ml-1.5">
          {badgeCount}
        </Badge>
      )}
    </Button>
  );

  return (
    <div className="mx-auto flex w-full max-w-4xl flex-col gap-4 p-4 sm:p-6">
      <Card>
        <CardHeader>
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex items-start gap-3">
              <div className="flex size-10 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface text-foreground">
                <ShieldCheck className="size-5" />
              </div>
              <div>
                <div className="flex flex-wrap items-center gap-2">
                  <CardTitle className="text-base">{tr(mod.name)}</CardTitle>
                  {status && (
                    <Badge variant={status.role === "anchor" ? "success" : "secondary"}>
                      {status.role === "anchor"
                        ? t("角色：Anchor 锚点机")
                        : status.role === "peer"
                          ? t("角色：Peer 纯 P2P 成员")
                          : t("角色：Off（未参与同步）")}
                    </Badge>
                  )}
                  <Badge variant="outline">{t("官方零托管・E2EE")}</Badge>
                </div>
                <p className="mt-1 text-xs leading-relaxed text-muted-foreground">
                  {t(
                    "仅同步设备连接历史、备注、受信/配对公钥名单与自建中继配置；本机私钥与云端凭据 / OAuth Token 永远留在本机不出境。",
                  )}
                </p>
              </div>
            </div>
            <Button type="button" size="sm" variant="ghost" onPress={() => void loadAll()}>
              <RefreshCw data-icon="inline-start" />
              {t("刷新")}
            </Button>
          </div>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}

          {status && (
            <div className="grid gap-2.5 sm:grid-cols-4">
              <div className="rounded-lg border border-border bg-muted-surface/40 p-2.5">
                <div className="text-[11px] text-muted-foreground">{t("Vault 状态")}</div>
                <div className="mt-0.5 text-xs font-semibold">
                  {!status.vault_initialized
                    ? t("未初始化")
                    : status.vault_unlocked
                      ? t("已解锁")
                      : status.two_fa_pending
                        ? t("待 2FA 验证")
                        : t("已锁定")}
                </div>
              </div>
              <div className="rounded-lg border border-border bg-muted-surface/40 p-2.5">
                <div className="text-[11px] text-muted-foreground">{t("本地增量序列 / 总事件")}</div>
                <div className="mt-0.5 font-mono text-xs font-semibold">
                  #{status.local_seq} / {status.known_event_count}
                </div>
              </div>
              <div className="rounded-lg border border-border bg-muted-surface/40 p-2.5">
                <div className="text-[11px] text-muted-foreground">{t("P2P 白名单 / 已入网")}</div>
                <div className="mt-0.5 font-mono text-xs font-semibold">
                  {status.allowed_peers_count} / {status.enrolled_count}
                </div>
              </div>
              <div className="rounded-lg border border-border bg-muted-surface/40 p-2.5">
                <div className="text-[11px] text-muted-foreground">{t("安全撤销纪元")}</div>
                <div className="mt-0.5 font-mono text-xs font-semibold">
                  epoch #{status.revocation_epoch}
                </div>
              </div>
            </div>
          )}

          <div className="flex flex-wrap gap-2">
            {navTab("overview", t("Vault 认证与概览"))}
            {navTab("backend", t("外置纯凭证存储"))}
            {navTab("peers", t("单锚点 P2P 白名单"))}
            {navTab("twofa", t("自托管 2FA"), pendingSas.filter((p) => p.state === "pending").length)}
          </div>
        </CardContent>
      </Card>

      {status && tab === "overview" && (
        <>
          <VaultAuthSection
            status={status}
            peers={peers}
            busy={effectiveBusy}
            onJoinAsPeer={(anchorEp) => {
              if (anchorEp) setPreferredSasTarget(anchorEp);
              setTab("twofa");
            }}
            onInit={async (passphrase, enableTotp, rememberKey) => {
              const resp = await callRpc({
                op: "init",
                passphrase,
                enable_totp: enableTotp,
                remember_unlock_key: rememberKey,
              });
              if (resp?.res === "initialized") {
                toast.success(
                  resp.warning ? resp.warning : t("加密 Vault 初始化完成，已自动设为 Anchor 锚点机"),
                );
                if (resp.two_fa) {
                  setSetupOutput(resp.two_fa);
                  setTab("twofa");
                }
                return resp.two_fa ?? null;
              }
              return null;
            }}
            onUnlock={async (passphrase, rememberKey) => {
              const resp = await callRpc({
                op: "unlock",
                passphrase,
                remember_unlock_key: rememberKey,
              });
              if (resp?.res === "status") {
                if (resp.status.two_fa_pending) {
                  toast.notice(t("主口令正确，请继续完成二次验证（2FA）"), { warning: true });
                  setTab("twofa");
                } else {
                  toast.success(t("Vault 已解锁"));
                }
              }
            }}
            onLock={async () => {
              await callRpc({ op: "lock" });
              toast.success(t("已锁定 Vault 并擦除内存密钥"));
            }}
          />

          <Alert>
            <AlertTitle>{t("命令行对等指令（Pure-CLI-first）")}</AlertTitle>
            <AlertDescription className="mt-1 font-mono text-xs leading-relaxed">
              p2pcli sync status · p2pcli sync init --enable-totp · p2pcli sync backend configure s3|github|webdav|folder · p2pcli sync role set anchor|peer · p2pcli sync push/pull/distribute · p2pcli sync 2fa setup/request/approve/verify/revoke
            </AlertDescription>
          </Alert>
        </>
      )}

      {status && tab === "backend" && (
        <BackendConfigSection
          status={status}
          busy={effectiveBusy}
          onConfigure={async (
            config: SyncBackendConfig,
            secrets: SyncBackendSecrets,
            allowEncryptedCache: boolean,
          ) => {
            const resp = await callRpc({
              op: "configure_backend",
              config,
              secrets,
              allow_encrypted_cache: allowEncryptedCache,
            });
            if (resp?.res === "backend_configured") {
              toast.success(
                resp.warning ? resp.warning : t("外置存储配置已安全保存"),
              );
            }
          }}
          onTest={async (): Promise<BackendTestReport | null> => {
            const resp = await callRpc({ op: "test_backend" });
            if (resp?.res === "backend_tested") {
              toast.success(resp.report.detail);
              return resp.report;
            }
            return null;
          }}
          onClear={async () => {
            const resp = await callRpc({ op: "clear_backend" });
            if (resp) toast.success(t("已清除外置存储配置与本机凭据"));
          }}
        />
      )}

      {status && tab === "peers" && (
        <PeerWhitelistSection
          status={status}
          peers={peers}
          busy={effectiveBusy}
          lastDistribute={lastDistribute}
          onSetRole={async (role: SyncRole, anchor?: string | null) => {
            const resp = await callRpc({
              op: "set_role",
              role,
              anchor_endpoint_id: anchor ?? null,
            });
            if (resp) toast.success(t("同步角色已切换为 {{role}}", { role }));
          }}
          onSetAutoAllow={async (enabled: boolean) => {
            const resp = await callRpc({ op: "set_auto_allow_enrolled", enabled });
            if (resp) {
              toast.success(
                enabled
                  ? t("已开启新设备 2FA 后自动放行")
                  : t("已切换为手动逐台审批白名单"),
              );
            }
          }}
          onAllowPeer={async (target: string, allow: boolean) => {
            const resp = await callRpc({ op: "peer_allow", target, allow });
            if (resp) {
              toast.success(allow ? t("已纳入 P2P 同步白名单") : t("已移出 P2P 同步白名单"));
            }
          }}
          onPush={async () => {
            const resp = await callRpc({ op: "push" });
            if (resp?.res === "sync_report") {
              toast.success(
                t("加密推送完成（上传 {{count}} 份增量）", {
                  count: resp.report.uploaded_events,
                }),
              );
            }
          }}
          onPull={async (peerTarget?: string | null) => {
            const resp = await callRpc({ op: "pull", peer_target: peerTarget ?? null });
            if (resp?.res === "sync_report") {
              toast.success(
                t("拉取合并完成（新增 {{count}} 份增量）", {
                  count: resp.report.downloaded_events,
                }),
              );
            }
          }}
          onDistribute={async (target?: string | null) => {
            const resp = await callRpc({ op: "distribute", target: target ?? null });
            if (resp?.res === "distributed") {
              setLastDistribute(resp.results);
              toast.success(t("已完成 P2P 机群白名单分发"));
            }
          }}
          onRefreshPeers={loadAll}
        />
      )}

      {status && tab === "twofa" && (
        <TwoFactorSection
          status={status}
          peers={peers}
          enrolledCerts={enrolledCerts}
          revocations={revocations}
          pendingSas={pendingSas}
          setupOutput={setupOutput}
          preferredSasTarget={preferredSasTarget}
          busy={effectiveBusy}
          onSetupTotp={async () => {
            const resp = await callRpc({ op: "setup2fa", regenerate_recovery: true });
            if (resp?.res === "two_fa_setup") {
              setSetupOutput(resp.setup);
              toast.success(t("已生成新的 TOTP 密钥与一次性恢复码"));
            }
          }}
          onVerifyTotp={async (code: string) => {
            const resp = await callRpc({ op: "verify2fa", code });
            if (resp?.res === "verified") {
              toast.success(t("TOTP 二次验证通过，设备已入网"));
            }
          }}
          onVerifyRecovery={async (code: string) => {
            const resp = await callRpc({ op: "verify_recovery", code });
            if (resp?.res === "verified") {
              toast.success(t("一次性恢复码验证通过，已签发新入网证书"));
            }
          }}
          onRequestSas={async (target: string) => {
            const resp = await callRpc({ op: "request_sas", target });
            if (resp?.res === "sas_requested") {
              toast.success(t("已发送 P2P SAS 入网申请"));
              return resp.request;
            }
            return null;
          }}
          onPollSas={async (target: string, requestId: string) => {
            const resp = await callRpc({
              op: "poll_sas",
              target,
              request_id: requestId,
            });
            if (resp?.res === "sas_poll_result") {
              if (resp.enrolled) {
                toast.success(t("对方已核准，本机成功入网"));
                return true;
              }
              toast.notice(t("对方尚未核准，请在对方设备上点按「核准入网」"));
            }
            return false;
          }}
          onApproveSas={async (requestIdOrDevice: string, approve: boolean) => {
            const resp = await callRpc({
              op: "approve_sas",
              request_id_or_device: requestIdOrDevice,
              approve,
            });
            if (resp?.res === "sas_approved") {
              toast.success(t("已核准设备 {{name}} 入网", { name: resp.cert.subject_name }));
            } else if (resp?.res === "sas_rejected") {
              toast.notice(resp.reason);
            }
          }}
          onRevokeDevice={async (endpointId: string, reason?: string | null) => {
            const resp = await callRpc({
              op: "revoke_device",
              target: endpointId,
              reason: reason ?? null,
            });
            if (resp?.res === "revoked") {
              toast.success(
                t("已撤销设备（epoch #{{epoch}}）并移出信任名单", {
                  epoch: resp.status.revocation_epoch,
                }),
              );
            }
          }}
        />
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <Button type="button" size="sm" variant="outline" isDisabled={effectiveBusy} onPress={onOpenSettings}>
          <Settings2 data-icon="inline-start" />
          {t("前往模块设置")}
        </Button>
        <div className="flex flex-wrap gap-2">
          <Button type="button" size="sm" variant="outline" isDisabled={effectiveBusy} onPress={onDisable}>
            <PowerOff data-icon="inline-start" />
            {t("停用模块")}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="destructive"
            isDisabled={effectiveBusy}
            onPress={() => setConfirmPurge(true)}
          >
            <Trash2 data-icon="inline-start" />
            {t("清除本机数据")}
          </Button>
        </div>
      </div>

      {confirmPurge && (
        <AlertDialog open={confirmPurge}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>{t("清除「{{name}}」的本机数据？", { name: tr(mod.name) })}</AlertDialogTitle>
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
