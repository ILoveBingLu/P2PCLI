import { useState } from "react";
import { Popover, Tabs } from "@heroui/react";
import {
  Check,
  Copy,
  Eye,
  EyeOff,
  Laptop,
  Link,
  LoaderCircle,
  Lock,
  LockOpen,
  Monitor,
  RefreshCw,
  Wifi,
} from "lucide-react";
import { api, formatCode, type Overview } from "../api";
import { writeClipboardText } from "../lib/clipboard";
import { INVITE_DOWNLOAD_URL } from "../lib/inviteText";
import { Button } from "@/components/ui/button";
import { toast } from "@/components/ui/toast";
import { Tooltip, TooltipTrigger } from "@/components/ui/tooltip";
import { PhonePairPanel } from "./PhonePairPanel";
import { PlatformIcon } from "./PlatformIcon";
import { t } from "@/i18n";

function ServerStatus({ ov }: { ov: Overview | null }) {
  const state = ov?.server.state;
  const label = {
    none: t("未配置服务器"),
    connecting: t("连接中"),
    online: t("在线"),
    offline: t("离线"),
  };
  const servers = ov?.servers ?? [];
  const multi = servers.length > 1;
  const onlineCount = servers.filter((s) => s.status.state === "online").length;
  const text = multi && state === "online"
    ? `${label.online} (${onlineCount}/${servers.length})`
    : state
      ? label[state]
      : t("加载中");
  const status = (
    <span
      className="server-status"
      data-state={state ?? "loading"}
    >
      <span className="status-dot" />
      {text}
    </span>
  );
  if (multi) {
    const details = servers
      .map((s) => {
        const host = s.address.replace(/^wss?:\/\//, "").split("/")[0];
        const st = label[s.status.state];
        const extra = s.status.state === "offline" && s.status.error ? `: ${s.status.error}` : "";
        return `${host} · ${st}${extra}`;
      })
      .join("\n");
    return (
      <Tooltip content={details}>
        <TooltipTrigger role="group" aria-label={t("各牵线服务器状态")}>{status}</TooltipTrigger>
      </Tooltip>
    );
  }
  if (ov?.server.state !== "offline" || !ov.server.error) return status;

  return (
    <Tooltip content={ov.server.error}>
      <TooltipTrigger role="group" aria-label={t("服务器离线原因")}>{status}</TooltipTrigger>
    </Tooltip>
  );
}

export function LocalDevicePopover({
  ov,
  onRefresh,
  open,
  onOpenChange,
  onDiag,
}: {
  ov: Overview | null;
  onRefresh: () => void;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 打开网络诊断 */
  onDiag: () => void;
}) {
  const [tab, setTab] = useState<"code" | "phone">("code");
  const [refreshing, setRefreshing] = useState(false);
  const [locking, setLocking] = useState(false);
  const fixed = !!ov?.password_fixed;
  const [showPassword, setShowPassword] = useState(false);
  const [copied, setCopied] = useState<"code" | "password" | "ticket" | "invite" | null>(null);
  const [ticketBusy, setTicketBusy] = useState(false);

  const copy = async (text: string, id: "code" | "password" | "ticket" | "invite") => {
    try {
      await writeClipboardText(text);
      setCopied(id);
      toast.success(
        id === "code"
          ? t("设备码已复制")
          : id === "password"
            ? t("配对密码已复制")
            : id === "invite"
              ? t("设备码和配对密码已复制，整段发给对方就行")
              : t("连接票据已复制（可脱离牵线服务器直连）"),
      );
      window.setTimeout(
        () => setCopied((value) => (value === id ? null : value)),
        1800,
      );
    } catch {
      toast.error(t("复制失败，请手动选择并复制"));
    }
  };

  const copyTicket = async () => {
    if (ticketBusy) return;
    setTicketBusy(true);
    try {
      const ticket = await api.connectTicket(false);
      await copy(ticket, "ticket");
    } catch (e) {
      toast.error(t("生成连接票据失败：{{e}}", { e: String(e) }));
    } finally {
      setTicketBusy(false);
    }
  };

  /** 复制双码：设备码 + 配对密码整理成一段话，对方复制后点「新建连接」会自动填好 */
  const copyInvite = () => {
    if (!ov?.code) return;
    void copy(
      t("【P2PCLI】完整复制本消息，点击标题栏 P2PCLI「新建连接」即可对我发起远程协助\n设备ID：{{code}}\n设备验证码：{{password}}\n点击链接可前往下载：{{url}}", {
        code: ov.code,
        password: ov.password.toUpperCase(),
        url: INVITE_DOWNLOAD_URL,
      }),
      "invite",
    );
  };

  const refreshPassword = async () => {
    setRefreshing(true);
    try {
      await api.refreshPassword();
      onRefresh();
      toast.success(t("配对密码已更新"));
    } catch (e) {
      toast.error(t("更新失败：{{e}}", { e: String(e) }));
    } finally {
      setRefreshing(false);
    }
  };

  const toggleFixed = async () => {
    setLocking(true);
    try {
      await api.setPasswordFixed(!fixed);
      onRefresh();
      toast.success(fixed ? t("已取消固定，下次打开软件会换新密码") : t("配对密码已固定，重启也不变"));
    } catch (e) {
      toast.error(t("设置失败：{{e}}", { e: String(e) }));
    } finally {
      setLocking(false);
    }
  };

  return (
    <Popover
      isOpen={open}
      onOpenChange={(nextOpen) => {
        onOpenChange(nextOpen);
        if (!nextOpen) {
          setShowPassword(false);
          setCopied(null);
          // 二维码里有密码，下次打开先回到设备码那页
          setTab("code");
        }
      }}
    >
      <Button variant="ghost" size="icon-sm"
        aria-label={t("本机信息")} title={t("本机设备码、配对密码和手机扫码")}>
        <Monitor data-icon="inline-start" />
      </Button>
      <Popover.Content
        placement="bottom"
        offset={8}
        className="w-80 max-w-[calc(100vw-24px)]"
      >
        <Popover.Arrow />
        <Popover.Dialog aria-label={t("本机信息")} className="flex flex-col gap-4">
          <div className="flex items-center justify-between gap-3">
            <Popover.Heading>{t("本机信息")}</Popover.Heading>
            <ServerStatus ov={ov} />
          </div>
          <Tabs selectedKey={tab} onSelectionChange={(key) => setTab(key === "phone" ? "phone" : "code")}>
            <Tabs.ListContainer>
              <Tabs.List aria-label={t("本机信息")}>
                <Tabs.Tab id="code">{t("设备码与密码")}<Tabs.Indicator /></Tabs.Tab>
                <Tabs.Tab id="phone">{t("手机扫码")}<Tabs.Indicator /></Tabs.Tab>
              </Tabs.List>
            </Tabs.ListContainer>
            <Tabs.Panel id="code">
              <div className="flex flex-col gap-3">
                <div>
                  <div className="credential-label">{t("设备码")}</div>
                  <div className="credential-row">
                    {ov?.code ? (
                      <span className="device-code">{formatCode(ov.code)}</span>
                    ) : (
                      <span className="credential-placeholder">
                        {ov?.server.state === "none"
                          ? t("等待配置服务器")
                          : t("正在获取设备码…")}
                      </span>
                    )}
                    <Button
                      variant="ghost"
                      size="icon-sm"
                      disabled={!ov?.code}
                      aria-label={t("复制设备码")}
                      title={t("复制设备码")}
                      onClick={() => ov?.code && copy(ov.code, "code")}
                    >
                      {copied === "code" ? <Check /> : <Copy />}
                    </Button>
                  </div>
                </div>
                <div>
                  <div className="credential-label">{t("配对密码")}</div>
                  <div className="credential-row">
                    <span className="device-password">
                      {ov ? (showPassword ? ov.password : "••••••") : "—"}
                    </span>
                    <div className="flex shrink-0 items-center">
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        disabled={!ov}
                        aria-label={showPassword ? t("隐藏配对密码") : t("显示配对密码")}
                        title={showPassword ? t("隐藏配对密码") : t("显示配对密码")}
                        onClick={() => setShowPassword(!showPassword)}
                      >
                        {showPassword ? <EyeOff /> : <Eye />}
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        disabled={!ov}
                        aria-label={t("复制配对密码")}
                        title={t("复制配对密码")}
                        onClick={() => ov && copy(ov.password, "password")}
                      >
                        {copied === "password" ? <Check /> : <Copy />}
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        disabled={!ov || locking}
                        aria-label={fixed ? t("取消固定配对密码") : t("固定配对密码")}
                        aria-pressed={fixed}
                        title={fixed ? t("已固定，重启也不变；点击取消固定") : t("固定密码，重启也不变，对方以后用同一个密码就能连")}
                        onClick={toggleFixed}
                      >
                        {fixed ? <Lock className="text-accent" /> : <LockOpen />}
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        disabled={!ov || refreshing || fixed}
                        aria-label={t("刷新配对密码")}
                        title={fixed ? t("密码已固定，先取消固定才能换") : t("刷新密码，旧密码立即失效")}
                        onClick={refreshPassword}
                      >
                        {refreshing ? (
                          <LoaderCircle className="animate-spin" />
                        ) : (
                          <RefreshCw />
                        )}
                      </Button>
                    </div>
                  </div>
                </div>
              </div>
              <div className="flex flex-col gap-2 pt-1">
                <div className="device-caption min-w-0">
                  <Laptop />
                  <span className="truncate">{ov?.name ?? t("正在读取本机信息")}</span>
                  {ov && <PlatformIcon platform={ov.platform} />}
                </div>
                <div className="flex items-center justify-end gap-1.5">
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 shrink-0 px-2 text-xs"
                    disabled={!ov || ticketBusy}
                    title={t("复制包含直连地址的票据，牵线服务器不可用时也能让对方直连本机")}
                    onClick={() => void copyTicket()}
                  >
                    {ticketBusy ? (
                      <LoaderCircle className="size-3 animate-spin" />
                    ) : copied === "ticket" ? (
                      <Check className="size-3" />
                    ) : (
                      <Link className="size-3" />
                    )}
                    {t("复制连接票据")}
                  </Button>
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 shrink-0 px-2 text-xs"
                    disabled={!ov?.code}
                    title={t("把设备码和配对密码整理成一段话复制下来，对方复制后点「新建连接」会自动填好")}
                    onClick={copyInvite}
                  >
                    {copied === "invite" ? <Check className="size-3" /> : <Copy className="size-3" />}
                    {t("复制双码")}
                  </Button>
                </div>
              </div>
            </Tabs.Panel>
            <Tabs.Panel id="phone">
              <PhonePairPanel ov={ov} />
            </Tabs.Panel>
          </Tabs>
          <Button
            variant="ghost"
            size="sm"
            className="self-start"
            onClick={() => {
              onOpenChange(false);
              onDiag();
            }}
          >
            <Wifi data-icon="inline-start" />
            {t("网络诊断")}
          </Button>
        </Popover.Dialog>
      </Popover.Content>
    </Popover>
  );
}
