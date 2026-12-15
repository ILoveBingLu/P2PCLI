import { useEffect, useMemo, useState } from "react";
import { Check, Copy, KeySquare, QrCode, ShieldAlert, ShieldCheck, UserX, X } from "lucide-react";
import { renderSVG } from "uqr";
import type {
  DeviceEnrollmentCert,
  PendingSasRecord,
  SasRequestCreated,
  SignedRevocation,
  SyncPeerView,
  SyncStatusView,
  TwoFaSetupOutput,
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
import { Field, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";
import { writeClipboardText } from "@/lib/clipboard";

function copyText(text: string, msg: string) {
  void writeClipboardText(text).then(
    () => toast.success(msg),
    () => toast.error(t("复制失败，请手动选中复制")),
  );
}

export function TwoFactorSection({
  status,
  peers,
  enrolledCerts,
  revocations,
  pendingSas,
  setupOutput,
  preferredSasTarget,
  busy,
  onSetupTotp,
  onVerifyTotp,
  onVerifyRecovery,
  onRequestSas,
  onPollSas,
  onApproveSas,
  onRevokeDevice,
}: {
  status: SyncStatusView;
  peers: SyncPeerView[];
  enrolledCerts: DeviceEnrollmentCert[];
  revocations: SignedRevocation[];
  pendingSas: PendingSasRecord[];
  setupOutput: TwoFaSetupOutput | null;
  preferredSasTarget?: string | null;
  busy: boolean;
  onSetupTotp: () => Promise<void>;
  onVerifyTotp: (code: string) => Promise<void>;
  onVerifyRecovery: (code: string) => Promise<void>;
  onRequestSas: (target: string) => Promise<SasRequestCreated | null>;
  onPollSas: (target: string, requestId: string) => Promise<boolean>;
  onApproveSas: (requestIdOrDevice: string, approve: boolean) => Promise<void>;
  onRevokeDevice: (endpointId: string, reason?: string | null) => Promise<void>;
}) {
  const [sasTarget, setSasTarget] = useState(
    preferredSasTarget ?? status.anchor_endpoint_id ?? "",
  );
  useEffect(() => {
    const next = preferredSasTarget ?? status.anchor_endpoint_id;
    if (next) {
      setSasTarget(next);
    }
  }, [preferredSasTarget, status.anchor_endpoint_id]);
  const [activeSas, setActiveSas] = useState<SasRequestCreated | null>(null);
  const [totpInput, setTotpInput] = useState("");
  const [recoveryInput, setRecoveryInput] = useState("");
  const [revokeTarget, setRevokeTarget] = useState<DeviceEnrollmentCert | null>(null);
  const [revokeReason, setRevokeReason] = useState("");

  const qrSvg = useMemo(
    () =>
      setupOutput?.otpauth_uri
        ? renderSVG(setupOutput.otpauth_uri, {
            border: 2,
            whiteColor: "#ffffff",
            blackColor: "#000000",
          })
        : "",
    [setupOutput],
  );

  const handleRequestSas = async () => {
    if (!sasTarget.trim()) {
      toast.error(t("请先填写或选择一台在线的已入网受信设备"));
      return;
    }
    const res = await onRequestSas(sasTarget.trim());
    if (res) setActiveSas(res);
  };

  const handlePollSas = async () => {
    if (!activeSas) return;
    const enrolled = await onPollSas(activeSas.approver_endpoint_id, activeSas.request_id);
    if (enrolled) setActiveSas(null);
  };

  return (
    <div className="flex flex-col gap-4">
      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2 text-sm">
            <ShieldCheck className="size-4" />
            {t("模式 A（默认免服务器）：既有受信设备 P2P 6 位 SAS 核准")}
          </CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          <p className="text-xs leading-relaxed text-muted-foreground">
            {t(
              "新设备向手边任一在线已入网设备发起申请，两边核对 6 位短验证码（SAS）与设备指纹一致后，由持有设备签发绑定 Vault 根身份的 Ed25519 入网证书。",
            )}
          </p>

          {pendingSas.length > 0 && (
            <div className="flex flex-col gap-2">
              <div className="text-xs font-medium">{t("待本机核准的入网申请")}</div>
              {pendingSas.map((rec) => (
                <div
                  key={rec.request.request_id}
                  className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-muted-surface/40 p-3"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-xs font-semibold">{rec.request.candidate_name}</span>
                      <Badge variant="outline">{rec.request.candidate_platform}</Badge>
                      <Badge variant="warning">{t("SAS: {{code}}", { code: rec.sas_code })}</Badge>
                    </div>
                    <div className="mt-1 font-mono text-[11px] text-muted-foreground">
                      {t("设备指纹：{{fp}}", { fp: rec.candidate_fingerprint })} · {rec.request.request_id}
                    </div>
                  </div>
                  {rec.state === "pending" ? (
                    <div className="flex gap-2">
                      <Button
                        type="button"
                        size="sm"
                        isDisabled={busy}
                        onPress={() => void onApproveSas(rec.request.request_id, true)}
                      >
                        <Check data-icon="inline-start" />
                        {t("核准入网")}
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        isDisabled={busy}
                        onPress={() => void onApproveSas(rec.request.request_id, false)}
                      >
                        <X data-icon="inline-start" />
                        {t("拒绝")}
                      </Button>
                    </div>
                  ) : (
                    <Badge variant="secondary">{rec.state}</Badge>
                  )}
                </div>
              ))}
            </div>
          )}

          {!status.two_fa_enrolled && (
            <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
              <Field>
                <FieldLabel>{t("【必选】向哪台在线受信 / 锚点设备发起入网申请")}</FieldLabel>
                <Input
                  value={sasTarget}
                  onChange={(e) => setSasTarget(e.target.value)}
                  placeholder={t("输入设备名、9 位设备码或公钥")}
                />
                {peers.length > 0 && (
                  <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
                    <span className="text-xs text-muted-foreground">{t("可选已知设备：")}</span>
                    {peers.map((p) => (
                      <Button
                        key={p.endpoint_id}
                        type="button"
                        size="xs"
                        variant={sasTarget.trim() === p.endpoint_id ? "secondary" : "outline"}
                        onPress={() => setSasTarget(p.endpoint_id)}
                      >
                        {p.name} ({p.fingerprint})
                      </Button>
                    ))}
                  </div>
                )}
              </Field>
              <div className="flex flex-wrap gap-2">
                <Button
                  type="button"
                  size="sm"
                  isDisabled={busy}
                  onPress={() => void handleRequestSas()}
                >
                  {t("发起 P2P SAS 入网申请")}
                </Button>
                {activeSas && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    isDisabled={busy}
                    onPress={() => void handlePollSas()}
                  >
                    {t("检查核准状态")}
                  </Button>
                )}
              </div>
              {activeSas && (
                <Alert>
                  <AlertTitle>{t("请核对以下 6 位短验证码一致后再在对方设备上点按「核准入网」")}</AlertTitle>
                  <AlertDescription className="mt-1 flex flex-col gap-1 font-mono text-xs">
                    <div>{t("SAS 短验证码：{{code}}", { code: activeSas.sas_code })}</div>
                    <div>{t("本机设备指纹：{{fp}}", { fp: activeSas.local_fingerprint })}</div>
                    <div>{t("申请单号：{{id}}", { id: activeSas.request_id })}</div>
                  </AlertDescription>
                </Alert>
              )}
            </div>
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <div className="flex flex-wrap items-center justify-between gap-2">
            <CardTitle className="flex items-center gap-2 text-sm">
              <QrCode className="size-4" />
              {t("模式 B（离线标准）：自托管 RFC 6238 TOTP 与一次性恢复码")}
            </CardTitle>
            {status.vault_unlocked && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                isDisabled={busy}
                onPress={() => void onSetupTotp()}
              >
                <KeySquare data-icon="inline-start" />
                {status.totp_enabled ? t("重置 TOTP 与恢复码") : t("开启 TOTP 二次验证")}
              </Button>
            )}
          </div>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {setupOutput && (
            <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-4">
              <Alert variant="warning">
                <ShieldAlert className="size-4" />
                <AlertTitle>{t("请立即扫描二维码并离线抄写以下一次性恢复码")}</AlertTitle>
                <AlertDescription>
                  {t("恢复码仅在此刻明文显示一次；当原 Anchor 损坏失联时，可凭任意新设备 + 外部备份 + 主口令 + 恢复码立即重建锚点。")}
                </AlertDescription>
              </Alert>
              <div className="flex flex-wrap items-start gap-4">
                {qrSvg && (
                  <div
                    className="size-40 shrink-0 overflow-hidden rounded-lg bg-white p-2"
                    role="img"
                    aria-label={t("TOTP 认证器二维码")}
                    dangerouslySetInnerHTML={{ __html: qrSvg }}
                  />
                )}
                <div className="flex min-w-[220px] flex-1 flex-col gap-2 text-xs">
                  <div className="font-medium">{t("Base32 手动密钥（可用于 1Password / Bitwarden / Google Authenticator）")}</div>
                  <div className="flex items-center gap-2">
                    <code className="rounded border border-border bg-background px-2 py-1 font-mono text-xs">
                      {setupOutput.totp_secret_b32}
                    </code>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onPress={() => copyText(setupOutput.totp_secret_b32, t("已复制 TOTP 密钥"))}
                    >
                      <Copy data-icon="inline-start" />
                      {t("复制")}
                    </Button>
                  </div>
                  <div className="mt-1 font-medium">{t("8 组一次性恢复码")}</div>
                  <div className="grid grid-cols-2 gap-1.5 font-mono text-xs">
                    {setupOutput.recovery_codes.map((c) => (
                      <div key={c} className="rounded border border-border bg-background px-2 py-1">
                        {c}
                      </div>
                    ))}
                  </div>
                  <div>
                    <Button
                      type="button"
                      size="sm"
                      variant="outline"
                      onPress={() =>
                        copyText(setupOutput.recovery_codes.join("\n"), t("已复制全部恢复码"))
                      }
                    >
                      <Copy data-icon="inline-start" />
                      {t("复制全部恢复码")}
                    </Button>
                  </div>
                </div>
              </div>
            </div>
          )}

          <div className="grid gap-3 sm:grid-cols-2">
            <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted-surface/40 p-3">
              <Field>
                <FieldLabel>{t("输入 6 位 TOTP 验证码完成授权")}</FieldLabel>
                <Input
                  value={totpInput}
                  onChange={(e) => setTotpInput(e.target.value)}
                  placeholder="123456"
                  maxLength={8}
                />
              </Field>
              <Button
                type="button"
                size="sm"
                isDisabled={busy || !totpInput.trim()}
                onPress={() => {
                  const code = totpInput.trim();
                  setTotpInput("");
                  void onVerifyTotp(code);
                }}
              >
                {t("验证 TOTP")}
              </Button>
            </div>
            <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted-surface/40 p-3">
              <Field>
                <FieldLabel>{t("灾难恢复：输入一次性恢复码")}</FieldLabel>
                <Input
                  value={recoveryInput}
                  onChange={(e) => setRecoveryInput(e.target.value)}
                  placeholder="XXXX-XXXX-XXXX"
                />
              </Field>
              <Button
                type="button"
                size="sm"
                variant="outline"
                isDisabled={busy || !recoveryInput.trim()}
                onPress={() => {
                  const code = recoveryInput.trim();
                  setRecoveryInput("");
                  void onVerifyRecovery(code);
                }}
              >
                {t("使用恢复码验证并接管")}
              </Button>
            </div>
          </div>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle className="flex items-center gap-2 text-sm">
            <UserX className="size-4" />
            {t("已入网设备证书与设备撤销（revocation_epoch={{epoch}}）", {
              epoch: status.revocation_epoch,
            })}
          </CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col gap-3">
          {enrolledCerts.length === 0 ? (
            <p className="text-xs text-muted-foreground">{t("暂无已签发设备证书（初始化或完成 2FA 后显示）。")}</p>
          ) : (
            <div className="flex flex-col gap-2">
              {enrolledCerts.map((cert) => {
                const isSelf = cert.subject_endpoint_id === status.local_endpoint_id;
                return (
                  <div
                    key={cert.cert_id}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-border bg-muted-surface/30 p-3"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-xs font-medium">{cert.subject_name}</span>
                        <Badge variant="outline">{cert.method}</Badge>
                        {isSelf && <Badge variant="secondary">{t("本机")}</Badge>}
                      </div>
                      <div className="mt-1 truncate font-mono text-[11px] text-muted-foreground">
                        {cert.subject_fingerprint} · {cert.subject_endpoint_id}
                      </div>
                    </div>
                    {!isSelf && status.vault_unlocked && (
                      <Button
                        type="button"
                        size="sm"
                        variant="destructive"
                        isDisabled={busy}
                        onPress={() => {
                          setRevokeReason("");
                          setRevokeTarget(cert);
                        }}
                      >
                        <UserX data-icon="inline-start" />
                        {t("踢除并撤销")}
                      </Button>
                    )}
                  </div>
                );
              })}
            </div>
          )}

          {revocations.length > 0 && (
            <div className="flex flex-col gap-1.5 rounded-lg border border-border bg-muted-surface/30 p-3 text-xs">
              <div className="font-medium">{t("已撤销设备纪元记录")}</div>
              {revocations.map((r) => (
                <div key={`${r.revocation_epoch}:${r.revoked_endpoint_id}`} className="font-mono text-[11px] text-muted-foreground">
                  epoch #{r.revocation_epoch} · {r.revoked_endpoint_id}
                  {r.reason ? ` (${r.reason})` : ""}
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

      {revokeTarget && (
        <AlertDialog open={Boolean(revokeTarget)}>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("踢除并撤销设备「{{name}}」？", { name: revokeTarget.subject_name })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t("将立即提升 revocation_epoch 并签发撤销记录，该设备将被立即移出 trust / paired 名单、P2P 分发白名单与 Vault 写入权限。")}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <Field>
              <FieldLabel>{t("【可选】撤销原因")}</FieldLabel>
              <Input
                value={revokeReason}
                onChange={(e) => setRevokeReason(e.target.value)}
                placeholder={t("例如：设备遗失 / 淘汰重装")}
              />
            </Field>
            <AlertDialogFooter>
              <Button type="button" variant="outline" onPress={() => setRevokeTarget(null)}>
                {t("取消")}
              </Button>
              <Button
                type="button"
                variant="destructive"
                onPress={() => {
                  const ep = revokeTarget.subject_endpoint_id;
                  const reason = revokeReason.trim() || null;
                  setRevokeTarget(null);
                  void onRevokeDevice(ep, reason);
                }}
              >
                {t("确认撤销")}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}
    </div>
  );
}
