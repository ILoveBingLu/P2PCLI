import { useState } from "react";
import { Check, KeyRound, Lock, ShieldCheck, ShieldAlert, Unlock, Users } from "lucide-react";
import { Checkbox } from "@heroui/react";
import type { SyncPeerView, SyncStatusView, TwoFaSetupOutput } from "@/api";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { t } from "@/i18n";

export function VaultAuthSection({
  status,
  peers,
  busy,
  onInit,
  onUnlock,
  onLock,
  onJoinAsPeer,
}: {
  status: SyncStatusView;
  peers: SyncPeerView[];
  busy: boolean;
  onInit: (
    passphrase: string,
    enableTotp: boolean,
    rememberUnlockKey: boolean,
  ) => Promise<TwoFaSetupOutput | null>;
  onUnlock: (passphrase: string, rememberUnlockKey: boolean) => Promise<void>;
  onLock: () => Promise<void>;
  onJoinAsPeer?: (anchorEndpointId?: string) => void;
}) {
  const [passphrase, setPassphrase] = useState("");
  const [confirmPassphrase, setConfirmPassphrase] = useState("");
  const [enableTotp, setEnableTotp] = useState(true);
  const [rememberKey, setRememberKey] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);

  const handleInitClick = async () => {
    setFormError(null);
    if (passphrase.length < 6) {
      setFormError(t("主口令长度至少 6 位，建议使用高强度短语。"));
      return;
    }
    if (passphrase !== confirmPassphrase) {
      setFormError(t("两次输入的主口令不一致，请重新核对。"));
      return;
    }
    await onInit(passphrase, enableTotp, rememberKey);
    setPassphrase("");
    setConfirmPassphrase("");
  };

  const handleUnlockClick = async () => {
    setFormError(null);
    if (!passphrase) {
      setFormError(t("请输入 Vault 主口令。"));
      return;
    }
    await onUnlock(passphrase, rememberKey);
    setPassphrase("");
  };

  return (
    <Card>
      <CardHeader>
        <div className="flex flex-wrap items-center justify-between gap-2">
          <CardTitle className="flex items-center gap-2 text-sm">
            <KeyRound className="size-4" />
            {t("端到端加密 Vault 主口令")}
          </CardTitle>
          {status.vault_unlocked ? (
            <Badge variant="success">{t("已解锁（E2EE 就绪）")}</Badge>
          ) : status.two_fa_pending ? (
            <Badge variant="warning">{t("待完成 2FA 二次验证")}</Badge>
          ) : status.vault_initialized ? (
            <Badge variant="outline">{t("已锁定")}</Badge>
          ) : (
            <Badge variant="secondary">{t("尚未初始化")}</Badge>
          )}
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <p className="text-xs leading-relaxed text-muted-foreground">
          {t(
            "主口令在本地经 Argon2id 衍生主密钥，所有外置备份与 P2P 分发增量均以 XChaCha20-Poly1305 加密。官方与云端存储均只能看到密文，本机私钥与第三方凭证永不出境。",
          )}
        </p>

        {formError && (
          <Alert variant="destructive">
            <AlertDescription>{formError}</AlertDescription>
          </Alert>
        )}

        {!status.vault_initialized && (
          <div className="flex flex-col gap-3">
            <div className="flex flex-col gap-3 rounded-lg border border-primary/30 bg-primary/5 p-3.5">
              <div className="flex items-center gap-2 text-xs font-semibold">
                <Users className="size-4 text-primary" />
                {t("情况 B：如果已有主锚点机，点下方设备直接作为 Peer 从机加入（不要重复新建 Vault）")}
              </div>
              <p className="text-[11px] leading-relaxed text-muted-foreground">
                {t(
                  "只需在一台主控/锚点机初始化 Vault。其余电脑直接选定该锚点机发起 P2P 6 位 SAS 核准，即可自动共享同一加密库并成为 Peer。",
                )}
              </p>
              {peers.length > 0 ? (
                <div className="flex flex-wrap items-center gap-1.5">
                  {peers.map((p) => (
                    <Button
                      key={p.endpoint_id}
                      type="button"
                      size="xs"
                      variant={p.online ? "default" : "outline"}
                      isDisabled={busy}
                      onPress={() => onJoinAsPeer?.(p.endpoint_id)}
                    >
                      {p.name} ({p.fingerprint})
                      {p.online ? ` · ${t("在线")}` : ""}
                    </Button>
                  ))}
                </div>
              ) : (
                <div>
                  <Button
                    type="button"
                    size="xs"
                    variant="outline"
                    isDisabled={busy}
                    onPress={() => onJoinAsPeer?.(undefined)}
                  >
                    {t("前往「自托管 2FA」填写锚点机设备码／公钥加入")}
                  </Button>
                </div>
              )}
            </div>

            <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
              <div className="text-xs font-semibold">
                {t("情况 A：首次启用外置同步 → 在本机新建加密 Vault（自动设为主锚点机 Anchor）")}
              </div>
              <Field>
                <FieldLabel>{t("【必选】设置 Vault 主口令")}</FieldLabel>
                <Input
                  type="password"
                  value={passphrase}
                  onChange={(e) => setPassphrase(e.target.value)}
                  placeholder={t("至少 6 位，用于本地 Argon2id 主密钥衍生")}
                  autoComplete="new-password"
                />
                <FieldDescription>
                  {t("请妥善记忆或写入密码管理器；主口令遗失且无备份密钥时无法解密历史 Vault。")}
                </FieldDescription>
              </Field>
              <Field>
                <FieldLabel>{t("【必选】确认 Vault 主口令")}</FieldLabel>
                <Input
                  type="password"
                  value={confirmPassphrase}
                  onChange={(e) => setConfirmPassphrase(e.target.value)}
                  placeholder={t("再次输入主口令")}
                  autoComplete="new-password"
                />
              </Field>
              <div className="flex flex-col gap-2">
                <Checkbox isSelected={enableTotp} onChange={setEnableTotp}>
                  <Checkbox.Content className="gap-2 text-xs">
                    <Checkbox.Control>
                      <Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator>
                    </Checkbox.Control>
                    <span>
                      {t("【可选・推荐】初始化时同时生成 RFC 6238 TOTP 二维码与 8 组一次性恢复码")}
                    </span>
                  </Checkbox.Content>
                </Checkbox>
                <Checkbox isSelected={rememberKey} onChange={setRememberKey}>
                  <Checkbox.Content className="gap-2 text-xs">
                    <Checkbox.Control>
                      <Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator>
                    </Checkbox.Control>
                    <span>
                      {t("【可选】将衍生解锁密钥安全存入系统凭据区（重启后免重复输口令）")}
                    </span>
                  </Checkbox.Content>
                </Checkbox>
              </div>
              <div className="flex justify-end">
                <Button
                  type="button"
                  isDisabled={busy}
                  onPress={() => void handleInitClick()}
                >
                  <ShieldCheck data-icon="inline-start" />
                  {t("初始化加密 Vault")}
                </Button>
              </div>
            </div>
          </div>
        )}

        {status.vault_initialized && !status.vault_unlocked && (
          <div className="flex flex-col gap-3 rounded-lg border border-border bg-muted-surface/40 p-3.5">
            {status.two_fa_pending ? (
              <Alert variant="warning">
                <ShieldAlert className="size-4" />
                <AlertTitle>{t("新设备需要完成二次验证（2FA）")}</AlertTitle>
                <AlertDescription>
                  {t(
                    "本机已通过主口令验证，但尚未持有有效入网证书。请前往下方「自托管 2FA」页签输入 TOTP 验证码、一次性恢复码，或向在线受信设备发起 P2P SAS 核准。",
                  )}
                </AlertDescription>
              </Alert>
            ) : (
              <>
                <Field>
                  <FieldLabel>{t("【必选】输入 Vault 主口令解锁")}</FieldLabel>
                  <Input
                    type="password"
                    value={passphrase}
                    onChange={(e) => setPassphrase(e.target.value)}
                    placeholder={t("输入主口令以解锁本地同步与加解密能力")}
                    autoComplete="current-password"
                  />
                </Field>
                <Checkbox isSelected={rememberKey} onChange={setRememberKey}>
                  <Checkbox.Content className="gap-2 text-xs">
                    <Checkbox.Control>
                      <Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator>
                    </Checkbox.Control>
                    <span>
                      {t("【可选】在系统凭据区记住衍生解锁密钥")}
                    </span>
                  </Checkbox.Content>
                </Checkbox>
                <div className="flex justify-end">
                  <Button
                    type="button"
                    isDisabled={busy}
                    onPress={() => void handleUnlockClick()}
                  >
                    <Unlock data-icon="inline-start" />
                    {t("解锁 Vault")}
                  </Button>
                </div>
              </>
            )}
          </div>
        )}

        {status.vault_unlocked && (
          <div className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border bg-muted-surface/40 p-3">
            <div className="flex flex-col gap-0.5 text-xs">
              <div>
                <span className="text-muted-foreground">{t("Vault 标识：")}</span>
                <span className="font-mono">{status.vault_id}</span>
              </div>
              <div>
                <span className="text-muted-foreground">{t("本机设备指纹：")}</span>
                <span className="font-mono">{status.local_fingerprint}</span>
              </div>
            </div>
            <Button
              type="button"
              size="sm"
              variant="outline"
              isDisabled={busy}
              onPress={() => void onLock()}
            >
              <Lock data-icon="inline-start" />
              {t("立即锁定（擦除内存密钥）")}
            </Button>
          </div>
        )}
      </CardContent>
    </Card>
  );
}
