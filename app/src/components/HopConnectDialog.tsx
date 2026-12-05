import { useEffect, useMemo, useState } from "react";
import { ArrowRightLeft, Cable, LoaderCircle, ShieldCheck } from "lucide-react";
import { Checkbox } from "@heroui/react";
import { Check } from "lucide-react";
import { api, type Connected, type ConnectFail, type Overview } from "../api";
import { Alert, AlertDescription } from "@/components/ui/alert";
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

export function HopConnectDialog({
  open,
  onOpenChange,
  helperEndpointId,
  helperName,
  ov,
  onConnected,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  helperEndpointId: string;
  helperName: string;
  ov: Overview | null;
  onConnected: (res: Connected) => void;
}) {
  const [target, setTarget] = useState("");
  const [password, setPassword] = useState("");
  const [mutual, setMutual] = useState(false);
  const [busy, setBusy] = useState(false);
  const [standbyBusy, setStandbyBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const candidateTargets = useMemo(() => {
    const map = new Map<string, { endpoint_id: string; name: string; code?: string }>();
    if (!ov) return [];
    for (const r of ov.recent) {
      if (r.endpoint_id !== helperEndpointId && r.endpoint_id !== ov.endpoint_id) {
        map.set(r.endpoint_id, { endpoint_id: r.endpoint_id, name: r.name, code: r.code });
      }
    }
    for (const d of [...ov.trusted, ...ov.paired]) {
      if (d.endpoint_id !== helperEndpointId && d.endpoint_id !== ov.endpoint_id && !map.has(d.endpoint_id)) {
        map.set(d.endpoint_id, { endpoint_id: d.endpoint_id, name: d.name });
      }
    }
    return [...map.values()];
  }, [helperEndpointId, ov]);

  useEffect(() => {
    if (!open) return;
    setError(null);
    if (!target && candidateTargets.length > 0) {
      setTarget(candidateTargets[0].code || candidateTargets[0].endpoint_id);
    }
  }, [candidateTargets, open, target]);

  const registerStandby = async () => {
    if (standbyBusy) return;
    setStandbyBusy(true);
    setError(null);
    try {
      await api.friendHopRegisterStandby(helperEndpointId);
      toast.success(t("已在本机与「{{name}}」之间建立跳板待命通道，其它好友现可直接经它连入本机", { name: helperName }));
    } catch (e) {
      setError(String(e));
    } finally {
      setStandbyBusy(false);
    }
  };

  const submit = async () => {
    const trimmedTarget = target.trim();
    if (!trimmedTarget) {
      setError(t("请填写或选择要连接的目标设备（设备码、公钥或连接票据）"));
      return;
    }
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const res = await api.connectViaHop(
        helperEndpointId,
        trimmedTarget,
        password.trim() || null,
        mutual,
      );
      onOpenChange(false);
      onConnected(res);
    } catch (e: unknown) {
      const fail = e as Partial<ConnectFail>;
      const msg = typeof fail?.message === "string" ? fail.message : String(e);
      setError(msg);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(next) => !busy && onOpenChange(next)}>
      <DialogContent>
        <DialogHeader>
          <div className="dialog-symbol">
            <ArrowRightLeft />
          </div>
          <DialogTitle>{t("通过好友「{{name}}」跳板连接", { name: helperName })}</DialogTitle>
          <DialogDescription>
            {t("双方均处于严格对称 NAT 且无公网映射端口时，经信任好友在应用层接力双直连 QUIC 密文。无需路由器开埠。")}
          </DialogDescription>
        </DialogHeader>

        <Alert>
          <ShieldCheck className="size-4" />
          <AlertDescription>
            {t("跳板好友仅看到加密流量并需点击一次确认；终端命令与远程画面内容对跳板完全不可见。")}
          </AlertDescription>
        </Alert>

        <div className="flex flex-col gap-3">
          {candidateTargets.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-xs text-muted-foreground">{t("快速选择目标：")}</span>
              {candidateTargets.slice(0, 6).map((item) => {
                const value = item.code || item.endpoint_id;
                const active = target.trim() === item.code || target.trim() === item.endpoint_id;
                return (
                  <Button
                    key={item.endpoint_id}
                    type="button"
                    size="xs"
                    variant={active ? "secondary" : "outline"}
                    onClick={() => setTarget(value)}
                  >
                    {item.name}
                  </Button>
                );
              })}
            </div>
          )}

          <Field>
            <FieldLabel htmlFor="hop-target-input">{t("目标好友设备")}</FieldLabel>
            <Input
              id="hop-target-input"
              variant="secondary"
              value={target}
              onChange={(e) => setTarget(e.target.value)}
              placeholder={t("9 位设备码、64 位公钥，或 p2pcli://connect?... 票据")}
              spellCheck={false}
              autoComplete="off"
              disabled={busy}
            />
            <FieldDescription>
              {t("目标设备需连着同一个跳板好友（先在该设备上点“注册为跳板待命”，或提供其可直连票据/地址）。")}
            </FieldDescription>
          </Field>

          <Field>
            <FieldLabel htmlFor="hop-password-input">{t("配对密码（如目标非本机受信设备）")}</FieldLabel>
            <Input
              id="hop-password-input"
              type="password"
              variant="secondary"
              value={password}
              onChange={(e) => setPassword(e.target.value)}
              placeholder={t("已配对过或受信设备可留空")}
              disabled={busy}
            />
          </Field>

          <Checkbox isSelected={mutual} onChange={setMutual} isDisabled={busy}>
            <Checkbox.Content className="gap-2 text-xs">
              <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
              {t("连上后顺便记住互相信任，下次直接连")}
            </Checkbox.Content>
          </Checkbox>

          {error && (
            <Alert variant="destructive">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
        </div>

        <DialogFooter className="flex-wrap justify-between gap-2">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={busy || standbyBusy}
            onClick={() => void registerStandby()}
          >
            {standbyBusy ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Cable data-icon="inline-start" />}
            {t("注册本机为跳板待命")}
          </Button>
          <div className="flex items-center gap-2">
            <Button type="button" variant="outline" disabled={busy} onClick={() => onOpenChange(false)}>
              {t("取消")}
            </Button>
            <Button type="button" disabled={busy} onClick={() => void submit()}>
              {busy && <LoaderCircle data-icon="inline-start" className="animate-spin" />}
              <Badge variant="outline" className="mr-1 px-1 py-0 text-[10px]">ALPN_HOP</Badge>
              {t("发起跳板直连")}
            </Button>
          </div>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
