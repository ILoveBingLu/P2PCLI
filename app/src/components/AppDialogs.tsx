import { useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  ArrowRightLeft,
  Check,
  FileDown,
  FileText,
  Globe,
  KeyRound,
  Laptop,
  LoaderCircle,
  Lock,
  Monitor,
  RefreshCw,
  Share2,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { Checkbox, Description } from "@heroui/react";
import {
  api,
  formatSize,
  platformLabel,
  type Diagnosis,
  type FileRequest,
  type HopRequest,
  type IncomingRequest,
  type RelayOfferRequest,
  type RescueApprovalRequest,
  type ScreenRequest,
} from "../api";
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
import { Tooltip, TooltipTrigger } from "@/components/ui/tooltip";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  FieldGroup,
} from "@/components/ui/field";
import { Ipv6CheckupWizard } from "./Ipv6CheckupWizard";
import { intlLocale, t } from "@/i18n";

export function ApproveDialog({
  req,
  onRespond,
}: {
  req: IncomingRequest;
  onRespond: (
    r: IncomingRequest,
    allow: boolean,
    trust: boolean,
  ) => Promise<void>;
}) {
  const [trust, setTrust] = useState(false);
  const [left, setLeft] = useState(60);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const sending = useRef(false);
  const expired = useRef(false);
  const deadline = useRef(Date.now() + 60000);

  const respond = useCallback(
    async (allow: boolean, remember = false) => {
      if (sending.current) return;
      sending.current = true;
      setBusy(true);
      setError(null);
      try {
        await onRespond(req, allow, remember);
      } catch (e) {
        setError(String(e));
      } finally {
        sending.current = false;
        setBusy(false);
      }
    },
    [onRespond, req],
  );

  useEffect(() => {
    const timer = window.setInterval(
      () =>
        setLeft(Math.max(0, Math.ceil((deadline.current - Date.now()) / 1000))),
      1000,
    );
    return () => window.clearInterval(timer);
  }, []);
  useEffect(() => {
    if (left === 0 && !expired.current) {
      expired.current = true;
      void respond(false);
    }
  }, [left, respond]);

  return (
    <AlertDialog open>
      <AlertDialogContent>
        <AlertDialogHeader>
          <div className="dialog-symbol">
            <ShieldCheck />
          </div>
          <AlertDialogTitle>{req.known ? t("你连接过的设备请求控制本机") : t("新的连接请求")}</AlertDialogTitle>
          <AlertDialogDescription>
            {req.known
              ? t("你之前连接过这台设备，它现在要反过来使用本机（比如它上面的 AI 要在本机跑命令、传文件）。它没有输入配对密码，是否允许由你决定。")
              : t("一台远程设备请求使用你的本机终端。")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <div className="request-device">
          <div className="device-symbol">
            <Laptop />
          </div>
          <div className="min-w-0">
            <strong className="block truncate">{req.name}</strong>
            <span>{platformLabel(req.platform)}</span>
          </div>
          <Badge variant="outline">{req.known ? t("你连接过它") : t("待授权")}</Badge>
        </div>
        <div className="fingerprint">
          <span>{t("设备指纹")}</span>
          <Tooltip content={req.remote}>
            <TooltipTrigger role="group" aria-label={t("完整设备指纹")} className="ml-auto">
              <code>{req.remote.slice(0, 16)}</code>
            </TooltipTrigger>
          </Tooltip>
        </div>
        <Alert variant="warning">
          <ShieldAlert />
          <AlertTitle>{t("请确认你认识这台设备")}</AlertTitle>
          <AlertDescription>
            {t("允许后，对方可以在你的电脑上执行命令，拥有与你操作终端相同的权限。")}
          </AlertDescription>
        </Alert>
        <FieldGroup>
          <div>
            <Checkbox
              isSelected={trust}
              onChange={setTrust}
              isDisabled={busy || left === 0}
            >
              <Checkbox.Content className="gap-3 text-sm">
                <Checkbox.Control>
                  <Checkbox.Indicator>
                    <Check className="size-3" />
                  </Checkbox.Indicator>
                </Checkbox.Control>
                {req.known ? t("互相信任这台设备") : t("信任这台设备")}
              </Checkbox.Content>
              <Description className="pl-7 text-xs text-muted-foreground">
                {req.known ? t("以后它再来控制本机不用再点允许。仅建议用于自己的设备。") : t("以后连接免密码、免确认。仅建议用于自己的设备。")}
              </Description>
            </Checkbox>
          </div>
        </FieldGroup>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <AlertDialogFooter>
          <Button
            variant="outline"
            disabled={busy}
            autoFocus
            onClick={() => respond(false)}
          >
            {t("拒绝")}{left > 0 ? `（${left}s）` : ""}
          </Button>
          <Button
            disabled={busy || left === 0}
            onClick={() => respond(true, trust)}
          >
            {busy ? (
              <LoaderCircle className="animate-spin" data-icon="inline-start" />
            ) : (
              <Check data-icon="inline-start" />
            )}
            {t("允许连接")}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** 没配对过的设备要发文件过来：60 秒内不点就当不收 */
export function FileApproveDialog({
  req,
  inboxDir,
  onRespond,
}: {
  req: FileRequest;
  /** 收件目录，显示文件会放在哪 */
  inboxDir: string | null;
  onRespond: (r: FileRequest, accept: boolean) => Promise<void>;
}) {
  const [left, setLeft] = useState(60);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const deadline = useRef(Date.now() + 60000);
  const sending = useRef(false);

  const respond = useCallback(
    async (accept: boolean) => {
      if (sending.current) return;
      sending.current = true;
      setBusy(true);
      setError(null);
      try {
        await onRespond(req, accept);
      } catch (e) {
        setError(String(e));
      } finally {
        sending.current = false;
        setBusy(false);
      }
    },
    [onRespond, req],
  );

  useEffect(() => {
    const timer = window.setInterval(
      () => setLeft(Math.max(0, Math.ceil((deadline.current - Date.now()) / 1000))),
      1000,
    );
    return () => window.clearInterval(timer);
  }, []);
  useEffect(() => {
    if (left === 0) void respond(false);
  }, [left, respond]);

  const more = req.files > req.items.length ? t("等 {{files}} 个文件", { files: req.files }) : t("{{files}} 个文件", { files: req.files });
  return (
    <AlertDialog open>
      <AlertDialogContent>
        <AlertDialogHeader>
          <div className="dialog-symbol">
            <FileDown />
          </div>
          <AlertDialogTitle>{t("有设备要发文件给你")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("这台设备没跟你配对过，要你同意才收。")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <div className="request-device">
          <div className="device-symbol">
            <Laptop />
          </div>
          <div className="min-w-0">
            <strong className="block truncate">{req.name}</strong>
            <span>{platformLabel(req.platform)}</span>
          </div>
          <Badge variant="outline">{formatSize(req.total)}</Badge>
        </div>
        <div className="flex min-w-0 flex-col gap-1 text-sm">
          <span className="truncate" title={req.items.join(intlLocale().startsWith("zh") ? "、" : ", ")}>{req.items.join(intlLocale().startsWith("zh") ? "、" : ", ")}{req.files > 1 ? `${intlLocale().startsWith("zh") ? "，" : ", "}${more}` : ""}</span>
          {inboxDir && (
            <span className="truncate text-xs text-muted-foreground" title={inboxDir}>
              {t("会放在 {{dir}} 下的 {{name}} 文件夹", { dir: inboxDir, name: req.name })}
            </span>
          )}
        </div>
        <div className="fingerprint">
          <span>{t("设备指纹")}</span>
          <Tooltip content={req.remote}>
            <TooltipTrigger role="group" aria-label={t("完整设备指纹")} className="ml-auto">
              <code>{req.remote.slice(0, 16)}</code>
            </TooltipTrigger>
          </Tooltip>
        </div>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <AlertDialogFooter>
          <Button variant="outline" disabled={busy} autoFocus onClick={() => respond(false)}>
            {t("不收")}{left > 0 ? `（${left}s）` : ""}
          </Button>
          <Button disabled={busy || left === 0} onClick={() => respond(true)}>
            {busy ? <LoaderCircle className="animate-spin" data-icon="inline-start" /> : <Check data-icon="inline-start" />}
            {t("接收")}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** 没受信的设备要看本机画面：60 秒内不点就当拒绝。能选只让看，还是也让操作键盘鼠标 */
export function ScreenApproveDialog({
  req,
  onRespond,
}: {
  req: ScreenRequest;
  onRespond: (r: ScreenRequest, allow: boolean, control: boolean) => Promise<void>;
}) {
  const [left, setLeft] = useState(60);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const deadline = useRef(Date.now() + 60000);
  const sending = useRef(false);

  const respond = useCallback(
    async (allow: boolean, control: boolean) => {
      if (sending.current) return;
      sending.current = true;
      setBusy(true);
      setError(null);
      try {
        await onRespond(req, allow, control);
      } catch (e) {
        setError(String(e));
      } finally {
        sending.current = false;
        setBusy(false);
      }
    },
    [onRespond, req],
  );

  useEffect(() => {
    const timer = window.setInterval(
      () => setLeft(Math.max(0, Math.ceil((deadline.current - Date.now()) / 1000))),
      1000,
    );
    return () => window.clearInterval(timer);
  }, []);
  useEffect(() => {
    if (left === 0) void respond(false, false);
  }, [left, respond]);

  const offerControl = req.control && !req.view_only;
  return (
    <AlertDialog open>
      <AlertDialogContent>
        <AlertDialogHeader>
          <div className="dialog-symbol">
            <Monitor />
          </div>
          <AlertDialogTitle>{req.control ? t("有设备想查看并操作本机画面") : t("有设备想查看本机画面")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("对方会看到这台电脑屏幕上的所有内容。只在你认识这台设备时允许，随时可以在标题栏右边停止。")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <div className="request-device">
          <div className="device-symbol">
            <Laptop />
          </div>
          <div className="min-w-0">
            <strong className="block truncate">{req.name}</strong>
            <span>{platformLabel(req.platform)}</span>
          </div>
        </div>
        <div className="fingerprint">
          <span>{t("设备指纹")}</span>
          <Tooltip content={req.remote}>
            <TooltipTrigger role="group" aria-label={t("完整设备指纹")} className="ml-auto">
              <code>{req.remote.slice(0, 16)}</code>
            </TooltipTrigger>
          </Tooltip>
        </div>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <AlertDialogFooter>
          <Button variant="outline" disabled={busy} autoFocus onClick={() => respond(false, false)}>
            {t("拒绝")}{left > 0 ? `（${left}s）` : ""}
          </Button>
          {offerControl && (
            <Button variant="outline" disabled={busy || left === 0} onClick={() => respond(true, false)}>
              {t("只让看")}
            </Button>
          )}
          <Button disabled={busy || left === 0} onClick={() => respond(true, offerControl)}>
            {busy ? <LoaderCircle className="animate-spin" data-icon="inline-start" /> : <Check data-icon="inline-start" />}
            {offerControl ? t("允许查看和操作") : t("允许查看")}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

export function DiagDialog({
  onClose,
  publicKey,
  onOpenSettings,
}: {
  onClose: () => void;
  publicKey: string | null;
  onOpenSettings?: () => void;
}) {
  const [diagnosis, setDiagnosis] = useState<Diagnosis | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [logError, setLogError] = useState<string | null>(null);
  const [openingLogs, setOpeningLogs] = useState(false);
  const showLogs = async () => {
    setOpeningLogs(true);
    setLogError(null);
    try { await api.showLogs(); }
    catch (error) { setLogError(String(error)); }
    finally { setOpeningLogs(false); }
  };
  const run = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      setDiagnosis(await api.diagnose());
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }, []);
  useEffect(() => {
    void run();
  }, [run]);
  const d = diagnosis;
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="dialog-wide dialog-wizard">
        <DialogHeader>
          <div className="dialog-symbol">
            <Activity />
          </div>
          <DialogTitle>{t("网络诊断")}</DialogTitle>
          <DialogDescription>
            {t("五层傻瓜化 IPv6 唤醒体检、代理避让、路由器引导与完整专业详情。")}
          </DialogDescription>
        </DialogHeader>
        <div className="dialog-scroll">
          {busy && !d && (
            <div className="loading-state" role="status">
              <LoaderCircle className="animate-spin" />
              <span>{t("正在检测网络，请稍候…")}</span>
            </div>
          )}
          {error && (
            <Alert variant="destructive">
              <AlertTitle>{t("检测失败")}</AlertTitle>
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          {d && (
            <Ipv6CheckupWizard
              diagnosis={d}
              publicKey={publicKey}
              busy={busy}
              onRerun={run}
              onOpenSettings={onOpenSettings}
            />
          )}
          {logError && <p role="alert" className="mt-3 text-sm text-danger">{logError}</p>}
        </div>
        <DialogFooter>
          <Button variant="outline" onClick={showLogs} disabled={openingLogs}>
            <FileText data-icon="inline-start" />
            {t("查看日志")}
          </Button>
          <Button variant="outline" onClick={run} disabled={busy}>
            <RefreshCw
              className={busy ? "animate-spin" : undefined}
              data-icon="inline-start"
            />
            {busy ? t("检测中…") : t("重新检测")}
          </Button>
          <Button onClick={onClose}>{t("完成")}</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/** 好友主动借出他的共享中继名片给本机：点“立即采用”写进中继池并立即生效、解封画面 */
export function RelayOfferDialog({
  req,
  onRespond,
}: {
  req: RelayOfferRequest;
  onRespond: (req: RelayOfferRequest, accept: boolean) => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const respond = async (accept: boolean) => {
    if (busy) return;
    setBusy(true);
    try {
      await onRespond(req, accept);
    } finally {
      setBusy(false);
    }
  };

  return (
    <AlertDialog open>
      <AlertDialogContent>
        <AlertDialogHeader>
          <div className="dialog-symbol">
            <Share2 />
          </div>
          <AlertDialogTitle>{t("好友「{{name}}」向你借出中继", { name: req.name })}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("对方（{{platform}}）发来一张加密中继授权名片。采用后将加入本机中继池并优先用于你们之间的连接。", {
              platform: platformLabel(req.platform),
            })}
          </AlertDialogDescription>
        </AlertDialogHeader>

        <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted/30 p-3 text-xs">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="text-sm font-medium">{req.offer.name}</span>
            <Badge variant={req.offer.allow_screen ? "success" : "outline"}>
              <Monitor className="mr-1 size-3" />
              {req.offer.allow_screen ? t("允许远程画面") : t("仅终端")}
            </Badge>
            <Badge variant="outline">
              <KeyRound className="mr-1 size-3" />
              {t("绑定短期 Token")}
            </Badge>
            {req.offer.tls_fingerprint && (
              <Badge variant="outline">
                <ShieldCheck className="mr-1 size-3" />
                {t("TLS 指纹钉选")}
              </Badge>
            )}
          </div>
          <code className="break-all font-mono text-[11px] text-muted-foreground">{req.offer.url}</code>
          {req.offer.expires_at_unix && (
            <span className="text-[11px] text-muted-foreground">
              {t("授权有效期至")}：{new Date(req.offer.expires_at_unix * 1000).toLocaleString(intlLocale())}
            </span>
          )}
        </div>

        <Alert>
          <Lock className="size-4" />
          <AlertDescription>
            {t("端到端 QUIC 零知识隐私保护：好友只帮忙转发密文数据包，看不到你的屏幕内容与终端输入。")}
          </AlertDescription>
        </Alert>

        <AlertDialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={() => void respond(false)}>
            {t("暂不采用")}
          </Button>
          <Button type="button" disabled={busy} onClick={() => void respond(true)}>
            {busy && <LoaderCircle data-icon="inline-start" className="animate-spin" />}
            {t("立即采用")}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** 两位对称 NAT 好友请求通过本机充当免开埠应用层加密跳板（ALPN_HOP） */
export function HopApproveDialog({
  req,
  onRespond,
}: {
  req: HopRequest;
  onRespond: (req: HopRequest, allow: boolean) => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const respond = async (allow: boolean) => {
    if (busy) return;
    setBusy(true);
    try {
      await onRespond(req, allow);
    } finally {
      setBusy(false);
    }
  };

  return (
    <AlertDialog open>
      <AlertDialogContent>
        <AlertDialogHeader>
          <div className="dialog-symbol">
            <ArrowRightLeft />
          </div>
          <AlertDialogTitle>{t("允许好友通过本机加密跳板连接吗？")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("好友「{{requester}}」（{{platform}}）处于严格对称 NAT 后，希望通过本机转发加密数据包连向「{{target}}」。", {
              requester: req.requester_name,
              platform: platformLabel(req.requester_platform),
              target: req.target_name,
            })}
          </AlertDialogDescription>
        </AlertDialogHeader>

        <Alert>
          <Lock className="size-4" />
          <AlertTitle>{t("零知识转发 · 免开端口")}</AlertTitle>
          <AlertDescription>
            {t("本机仅在应用层转发 QUIC 密文，看不到双方的屏幕与终端内容，也无需路由器开埠；可随时在好友中继面板一键终止。")}
          </AlertDescription>
        </Alert>

        <AlertDialogFooter>
          <Button type="button" variant="outline" disabled={busy} onClick={() => void respond(false)}>
            {t("拒绝")}
          </Button>
          <Button type="button" disabled={busy} onClick={() => void respond(true)}>
            {busy && <LoaderCircle data-icon="inline-start" className="animate-spin" />}
            {t("允许转发")}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

/** 临时浏览器请求通过端到端加密通道接入本机救火：60 秒内不点即自动拒绝，支持核对 6 位 SAS 校验码并选只看或完整远控 */
export function RescueApproveDialog({
  req,
  onRespond,
}: {
  req: RescueApprovalRequest;
  onRespond: (req: RescueApprovalRequest, allow: boolean, control: boolean) => Promise<void>;
}) {
  const [left, setLeft] = useState(60);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const deadline = useRef(Date.now() + 60000);
  const sending = useRef(false);

  const respond = useCallback(
    async (allow: boolean, control: boolean) => {
      if (sending.current) return;
      sending.current = true;
      setBusy(true);
      setError(null);
      try {
        await onRespond(req, allow, control);
      } catch (e) {
        setError(String(e));
      } finally {
        sending.current = false;
        setBusy(false);
      }
    },
    [onRespond, req],
  );

  useEffect(() => {
    const timer = window.setInterval(
      () => setLeft(Math.max(0, Math.ceil((deadline.current - Date.now()) / 1000))),
      1000,
    );
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    if (left === 0) void respond(false, false);
  }, [left, respond]);

  return (
    <AlertDialog open>
      <AlertDialogContent>
        <AlertDialogHeader>
          <div className="dialog-symbol">
            <Globe />
          </div>
          <AlertDialogTitle>{t("临时浏览器请求接入本机")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("有外部浏览器拿着你的 10 分钟临时救援口令发起了连接。请先核对下方 6 位安全校验码与对方屏幕上显示的一致，再决定是否放行。")}
          </AlertDialogDescription>
        </AlertDialogHeader>

        <div className="request-device">
          <div className="device-symbol">
            <Globe />
          </div>
          <div className="min-w-0">
            <strong className="block truncate">{req.viewer_label}</strong>
            <span>{req.remote_ip ?? t("未知来源地址")}</span>
          </div>
          <Badge variant="outline">{req.view_only_forced ? t("会话限制只看") : t("浏览器救火")}</Badge>
        </div>

        <div className="flex flex-col items-center gap-1 rounded-lg border border-amber-500/40 bg-amber-500/10 p-3 text-center">
          <span className="text-xs text-muted-foreground">{t("端到端安全校验码（SAS）")}</span>
          <code className="font-mono text-2xl font-bold tracking-[0.22em] text-amber-300">
            {req.sas_code}
          </code>
          <span className="text-[11px] text-muted-foreground">
            {t("若双方数字不一致，可能存在中间人拦截，请立即拒绝！")}
          </span>
        </div>

        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}

        <AlertDialogFooter>
          <Button variant="outline" disabled={busy} autoFocus onClick={() => void respond(false, false)}>
            {t("拒绝")}{left > 0 ? `（${left}s）` : ""}
          </Button>
          <Button variant="outline" disabled={busy || left === 0} onClick={() => void respond(true, false)}>
            {t("仅允许观看")}
          </Button>
          {!req.view_only_forced && (
            <Button disabled={busy || left === 0} onClick={() => void respond(true, true)}>
              {busy ? <LoaderCircle className="animate-spin" data-icon="inline-start" /> : <Check data-icon="inline-start" />}
              {t("允许远控与终端")}
            </Button>
          )}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
