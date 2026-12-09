// 一键部署自建中继：只填服务器 IP、用户名、密码（域名可选），软件自己 SSH 上去装好、测通、加进中继列表。
// 进度分四步显示，出错时直接说哪里不对、去哪改；专业选项都收在「高级选项」里。
import { useMemo, useState } from "react";
import { Checkbox, Disclosure, ToggleButton, ToggleButtonGroup } from "@heroui/react";
import {
  Check, CircleAlert, CircleCheck, CircleX, Copy, KeyRound, LoaderCircle, Lock, Server, Share2,
} from "lucide-react";
import { api, type EasyDeployEvent, type EasyDeployResult, type EasyDeployStep, type RelayEntry } from "../api";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
} from "@/components/ui/dialog";
import { Field, FieldDescription, FieldGroup, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { isMobile } from "@/lib/platform";
import { cn } from "@/lib/utils";
import { t, tr } from "@/i18n";

const INSTALL_SH_URL = "https://raw.githubusercontent.com/ILoveBingLu/P2PCLI/main/crates/server/install.sh";

type StepState = "pending" | "running" | "done" | "failed";
const STEPS: EasyDeployStep[] = ["connect", "check", "install", "verify"];

function stepLabel(step: EasyDeployStep) {
  switch (step) {
    case "connect": return t("连接服务器");
    case "check": return t("检查服务器");
    case "install": return t("安装并启动中继");
    case "verify": return t("测试能不能连上");
  }
}

function shellQuote(s: string) {
  return `'${s.replace(/'/g, "'\\''")}'`;
}

export function RelayDeployDialog({ open, onOpenChange, onDeployed, onShare }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 部署好了：把节点加进中继列表 */
  onDeployed: (entry: RelayEntry) => Promise<void>;
  onShare: (entry: RelayEntry) => void;
}) {
  const [host, setHost] = useState("");
  const [user, setUser] = useState("root");
  const [password, setPassword] = useState("");
  const [domain, setDomain] = useState("");
  // 高级选项
  const [sshPort, setSshPort] = useState("22");
  const [authKind, setAuthKind] = useState<"password" | "key">("password");
  const [keyPath, setKeyPath] = useState("");
  const [name, setName] = useState("");
  const [maxMbps, setMaxMbps] = useState("");
  const [withRendezvous, setWithRendezvous] = useState(false);
  const [mirror, setMirror] = useState("");

  const [running, setRunning] = useState(false);
  const [steps, setSteps] = useState<Record<EasyDeployStep, StepState> | null>(null);
  const [logs, setLogs] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<EasyDeployResult | null>(null);

  const reset = () => {
    setSteps(null);
    setLogs([]);
    setError(null);
    setResult(null);
  };

  const close = (next: boolean) => {
    if (running) return;
    onOpenChange(next);
    if (!next) {
      // 密码不留在界面里
      setPassword("");
      reset();
    }
  };

  const manualCommand = useMemo(() => {
    const m = mirror.trim();
    const d = domain.trim();
    const parts = [withRendezvous ? "--with-relay" : "--relay-only"];
    parts.push(d ? `--relay-mode domain --relay-domain ${shellQuote(d)}` : "--relay-mode auto");
    if (name.trim()) parts.push(`--relay-name ${shellQuote(name.trim())}`);
    if (Number(maxMbps) > 0) parts.push(`--relay-max-screen-mbps ${Number(maxMbps)}`);
    if (m) parts.push(`--mirror ${shellQuote(m)}`);
    return `curl -fsSL ${m ? m : ""}${INSTALL_SH_URL} | sudo bash -s -- ${parts.join(" ")}`;
  }, [domain, maxMbps, mirror, name, withRendezvous]);

  const copyCommand = () => {
    navigator.clipboard.writeText(manualCommand).then(
      () => toast.success(t("已复制安装命令")),
      () => toast.error(t("复制失败，请手动选中复制")),
    );
  };

  const start = async () => {
    if (!host.trim()) {
      toast.error(t("请填写服务器 IP"));
      return;
    }
    if (authKind === "password" && !password) {
      toast.error(t("请填写服务器的登录密码"));
      return;
    }
    const port = Number(sshPort.trim() || 22);
    if (!Number.isInteger(port) || port < 1 || port > 65535) {
      toast.error(t("SSH 端口要是 1 到 65535 之间的数字"));
      return;
    }
    reset();
    setRunning(true);
    setSteps({ connect: "pending", check: "pending", install: "pending", verify: "pending" });
    const onEvent = (ev: EasyDeployEvent) => {
      if (ev.kind === "step") setSteps((s) => (s ? { ...s, [ev.step]: ev.state } : s));
      else setLogs((l) => [...l.slice(-400), ev.line]);
    };
    try {
      const res = await api.relayEasyDeploy({
        host: host.trim(),
        port,
        user: user.trim() || "root",
        auth: authKind === "password"
          ? { kind: "password", password }
          : { kind: "key", path: keyPath.trim() || null, passphrase: password || null },
        domain: domain.trim() || null,
        name: name.trim() || null,
        max_screen_mbps: Number(maxMbps) > 0 ? Math.round(Number(maxMbps)) : null,
        with_rendezvous: withRendezvous,
        mirror: mirror.trim() || null,
      }, onEvent);
      setResult(res);
      setPassword("");
      await onDeployed(res.entry);
      if (res.verified) toast.success(t("中继部署好了，已加入中继列表"));
    } catch (e) {
      setError(tr(String(e)));
    } finally {
      setRunning(false);
    }
  };

  const started = steps != null;

  return (
    <Dialog open={open} onOpenChange={close}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle>{t("部署自己的中继服务器")}</DialogTitle>
          <DialogDescription>
            {isMobile
              ? t("在电脑上的 P2PCLI 里可以一键部署。也可以登录服务器，运行下面这条命令。")
              : t("准备一台 Linux 云服务器，填上登录信息就行。软件会自动安装、申请证书、测试，装好后自动加到中继列表。")}
          </DialogDescription>
        </DialogHeader>

        {isMobile ? (
          <ManualCommand command={manualCommand} onCopy={copyCommand} />
        ) : !started ? (
          <FieldGroup className="gap-3">
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-[1fr_9rem]">
              <Field>
                <FieldLabel>{t("服务器 IP")}</FieldLabel>
                <Input variant="secondary" value={host} onChange={(e) => setHost(e.target.value)} placeholder="1.2.3.4" spellCheck={false} autoFocus />
              </Field>
              <Field>
                <FieldLabel>{t("用户名")}</FieldLabel>
                <Input variant="secondary" value={user} onChange={(e) => setUser(e.target.value)} placeholder="root" spellCheck={false} />
              </Field>
            </div>
            <Field>
              <FieldLabel>{authKind === "password" ? t("密码") : t("私钥密码（没有就不填）")}</FieldLabel>
              <Input variant="secondary" type="password" value={password} onChange={(e) => setPassword(e.target.value)}
                autoComplete="off"
                onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing) void start(); }} />
              <FieldDescription>
                {authKind === "password"
                  ? t("服务商发给你的服务器密码，只用来这次登录，不会保存。")
                  : t("用这台电脑上的 SSH 私钥登录。")}
              </FieldDescription>
            </Field>
            <Field>
              <FieldLabel>{t("域名（可选）")}</FieldLabel>
              <Input variant="secondary" value={domain} onChange={(e) => setDomain(e.target.value)} placeholder="relay.example.com" spellCheck={false} />
              <FieldDescription>
                {t("有自己的域名就填。填之前先到域名后台把它解析到这台服务器的 IP；用 Cloudflare 的要关掉代理（小云朵点成灰色）。不填也能用。")}
              </FieldDescription>
            </Field>

            <Disclosure>
              <Disclosure.Heading>
                <Disclosure.Trigger className="flex items-center gap-1 text-xs text-muted-foreground hover:text-foreground">
                  {t("高级选项")}<Disclosure.Indicator />
                </Disclosure.Trigger>
              </Disclosure.Heading>
              <Disclosure.Content>
                <Disclosure.Body className="flex flex-col gap-3 pt-3">
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <Field>
                      <FieldLabel>{t("登录方式")}</FieldLabel>
                      <ToggleButtonGroup aria-label={t("登录方式")} size="sm" selectionMode="single" disallowEmptySelection
                        selectedKeys={[authKind]}
                        onSelectionChange={(keys) => { const k = [...keys][0]; if (k) setAuthKind(k === "key" ? "key" : "password"); }}>
                        <ToggleButton id="password"><Lock />{t("密码")}</ToggleButton>
                        <ToggleButton id="key"><KeyRound />{t("密钥")}</ToggleButton>
                      </ToggleButtonGroup>
                    </Field>
                    <Field>
                      <FieldLabel>{t("SSH 端口")}</FieldLabel>
                      <Input variant="secondary" value={sshPort} onChange={(e) => setSshPort(e.target.value)} placeholder="22" />
                    </Field>
                  </div>
                  {authKind === "key" && (
                    <Field>
                      <FieldLabel>{t("私钥路径")}</FieldLabel>
                      <Input variant="secondary" value={keyPath} onChange={(e) => setKeyPath(e.target.value)} placeholder={t("不填就用 ~/.ssh/id_ed25519 等默认私钥")} spellCheck={false} />
                    </Field>
                  )}
                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <Field>
                      <FieldLabel>{t("节点名称")}</FieldLabel>
                      <Input variant="secondary" value={name} onChange={(e) => setName(e.target.value)} placeholder={t("不填就用域名或 IP")} />
                    </Field>
                    <Field>
                      <FieldLabel>{t("远程画面最高码率（Mbps）")}</FieldLabel>
                      <Input variant="secondary" value={maxMbps} onChange={(e) => setMaxMbps(e.target.value)} placeholder={t("默认 12，带宽大可以调高")} />
                    </Field>
                  </div>
                  <Field>
                    <FieldLabel>{t("下载加速前缀")}</FieldLabel>
                    <Input variant="secondary" value={mirror} onChange={(e) => setMirror(e.target.value)} placeholder="https://..." spellCheck={false} />
                    <FieldDescription>{t("国内服务器连不上 GitHub 时填，海外服务器不用管。")}</FieldDescription>
                  </Field>
                  <Checkbox isSelected={withRendezvous} onChange={setWithRendezvous}>
                    <Checkbox.Content className="gap-2 text-sm">
                      <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                      {t("同时当牵线服务器（多用一个 UDP 7788 端口）")}
                    </Checkbox.Content>
                  </Checkbox>
                  <div className="flex flex-col gap-1.5">
                    <FieldLabel>{t("自己在服务器上装")}</FieldLabel>
                    <ManualCommand command={manualCommand} onCopy={copyCommand} />
                  </div>
                </Disclosure.Body>
              </Disclosure.Content>
            </Disclosure>
          </FieldGroup>
        ) : (
          <div className="flex flex-col gap-3">
            <ol className="flex flex-col gap-2">
              {STEPS.map((step) => {
                const st = steps[step];
                return (
                  <li key={step} className={cn("flex items-center gap-2.5 text-sm", st === "pending" && "text-muted-foreground")}>
                    {st === "running" ? <LoaderCircle className="size-4 animate-spin text-accent" aria-hidden="true" />
                      : st === "done" ? <CircleCheck className="size-4 text-success" aria-hidden="true" />
                      : st === "failed" ? <CircleX className="size-4 text-destructive" aria-hidden="true" />
                      : <span className="inline-block size-4 rounded-full border border-border" aria-hidden="true" />}
                    <span>{stepLabel(step)}</span>
                  </li>
                );
              })}
            </ol>

            {error && (
              <Alert variant="destructive">
                <CircleAlert />
                <AlertDescription>{error}</AlertDescription>
              </Alert>
            )}
            {result?.warning && (
              <Alert variant="warning">
                <CircleAlert />
                <AlertDescription>{tr(result.warning)}</AlertDescription>
              </Alert>
            )}
            {result?.verified && (
              <Alert variant="success">
                <CircleCheck />
                <AlertDescription>{t("部署好了，已经加进中继列表。点「分享给朋友」把口令发给要用的人，他们导入后就能用。")}</AlertDescription>
              </Alert>
            )}

            {logs.length > 0 && (
              <Disclosure defaultExpanded={Boolean(error)}>
                <Disclosure.Heading>
                  <Disclosure.Trigger className="flex items-center gap-1 text-xs text-muted-foreground hover:text-foreground">
                    {t("详细过程")}<Disclosure.Indicator />
                  </Disclosure.Trigger>
                </Disclosure.Heading>
                <Disclosure.Content>
                  <Disclosure.Body>
                    <pre className="mt-2 max-h-48 overflow-auto rounded-md bg-muted-surface p-2.5 font-mono text-[11px] whitespace-pre-wrap break-all">
                      {logs.join("\n")}
                    </pre>
                  </Disclosure.Body>
                </Disclosure.Content>
              </Disclosure>
            )}
          </div>
        )}

        <DialogFooter>
          {isMobile ? (
            <Button type="button" variant="outline" onClick={() => close(false)}>{t("关闭")}</Button>
          ) : !started ? (
            <>
              <Button type="button" variant="outline" onClick={() => close(false)}>{t("取消")}</Button>
              <Button type="button" isDisabled={!host.trim()} onPress={() => void start()}>
                <Server data-icon="inline-start" />{t("开始部署")}
              </Button>
            </>
          ) : running ? (
            <Button type="button" isDisabled>
              <LoaderCircle data-icon="inline-start" className="animate-spin" />{t("正在部署，通常一两分钟…")}
            </Button>
          ) : result ? (
            <>
              <Button type="button" variant="outline" onClick={() => close(false)}>{t("完成")}</Button>
              <Button type="button" onPress={() => { onShare(result.entry); close(false); }}>
                <Share2 data-icon="inline-start" />{t("分享给朋友")}
              </Button>
            </>
          ) : (
            <>
              <Button type="button" variant="outline" onClick={() => close(false)}>{t("关闭")}</Button>
              <Button type="button" onPress={reset}>{t("改一下再试")}</Button>
            </>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

function ManualCommand({ command, onCopy }: { command: string; onCopy: () => void }) {
  return (
    <div className="flex flex-col gap-2">
      <pre className="overflow-x-auto rounded-md bg-muted-surface p-2.5 font-mono text-[11px] whitespace-pre-wrap break-all select-all">
        {command}
      </pre>
      <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
        <span>{t("装完会打印一行 p2pcli://relay 开头的口令，复制后在中继列表点「导入口令 / 二维码」。")}</span>
        <Button type="button" size="sm" variant="outline" onClick={onCopy}>
          <Copy data-icon="inline-start" />{t("复制命令")}
        </Button>
      </div>
    </div>
  );
}
