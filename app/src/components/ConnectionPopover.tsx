import { Checkbox, Description, InputOTP, Popover, REGEXP_ONLY_DIGITS } from "@heroui/react";
import { Fragment, useEffect, useRef, useState } from "react";
import { ArrowUpRight, Check, ClipboardPaste, LoaderCircle, LockKeyhole, Plus, Share2 } from "lucide-react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Field, FieldGroup, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { PlatformIcon } from "./PlatformIcon";
import type { useConnection } from "./useConnection";
import { isConnectTicket, normalizeConnectTicket, parseConnectTicketPreview } from "@/lib/connectTicket";
import { readClipboardText } from "@/lib/clipboard";
import { parseConnectText } from "@/lib/connectText";
import { extractShareLink, isShareLinkHandled } from "@/lib/sessionShare";
import { t } from "@/i18n";

// Let the popover paint before OTP focus/selection initialization runs.
function focusDeviceCodeAfterPaint(input: HTMLInputElement | null) {
  if (!input) return;
  let frame = requestAnimationFrame(() => {
    frame = requestAnimationFrame(() => {
      const active = document.activeElement;
      const dialog = input.closest('[role="dialog"]');
      // Do not steal focus if the user (or a connection error) chose another field.
      if (input.isConnected && !input.disabled &&
        (!active || active === document.body || active === dialog)) {
        input.focus({ preventScroll: true });
      }
    });
  });
  return () => cancelAnimationFrame(frame);
}

export function ConnectionPopover({ open, onOpenChange, connection, ownCode = null }: {
  open: boolean;
  /** 本机设备码：剪贴板里是自己刚复制的双码时不填 */
  ownCode?: string | null;
  onOpenChange: (open: boolean) => void;
  connection: ReturnType<typeof useConnection>;
}) {
  const { target, setTarget, password, setPassword, mutual, setMutual, busy, error, setError, pwRef, doConnect, lanTarget, setLanTarget } = connection;
  const [ticketMode, setTicketMode] = useState(false);
  const [pasteBusy, setPasteBusy] = useState(false);
  const usingTicket = ticketMode || isConnectTicket(target);
  const ticketPreview = usingTicket ? parseConnectTicketPreview(target) : null;
  const isDeviceCodeComplete = /^\d{9}$/.test(target);
  const canSubmit = lanTarget !== null || (usingTicket ? ticketPreview !== null : isDeviceCodeComplete);

  // 打开面板时看一眼剪贴板：是对方「复制双码」发来的那段话就填好设备码和密码，是连接票据就切到票据。
  // 已经填着别的设备（比如重连要密码时弹出来的）不动它
  const [clipFilled, setClipFilled] = useState<string | null>(null);
  /** 剪贴板里有别人分享的会话：不自动打开（链接只能用一次），给个按钮 */
  const [clipShare, setClipShare] = useState<string | null>(null);
  /** 打开别人分享的会话：不用设备码和密码，关掉面板直接连 */
  const openShare = (link: string) => {
    setClipShare(null);
    setTicketMode(false);
    setTarget("");
    setError(null);
    onOpenChange(false);
    return doConnect(link, "");
  };
  const latest = useRef({ target, lanTarget, busy, ownCode });
  latest.current = { target, lanTarget, busy, ownCode };
  useEffect(() => {
    setClipShare(null);
    if (!open) return;
    let alive = true;
    readClipboardText()
      .then((text) => {
        const cur = latest.current;
        if (!alive || !text || cur.busy || cur.lanTarget) return;
        const share = extractShareLink(text);
        if (share) {
          if (!cur.target && !isShareLinkHandled(share)) setClipShare(share);
          return;
        }
        const invite = parseConnectText(text);
        if (invite) {
          if (invite.target === cur.ownCode || (cur.target && cur.target !== invite.target)) return;
          setTicketMode(false);
          setTarget(invite.target);
          setPassword(invite.password);
          setError(null);
          setClipFilled(invite.target);
        } else if (isConnectTicket(text) && !cur.target) {
          const ticket = normalizeConnectTicket(text);
          setTicketMode(true);
          setTarget(ticket);
          setError(null);
          setClipFilled(ticket);
        }
      })
      .catch(() => { /* 读不了剪贴板就照常手填 */ });
    return () => { alive = false; };
  }, [open, setTarget, setPassword, setError]);
  const showClipHint = clipFilled !== null && clipFilled === target && !lanTarget;
  const pasteAndConnect = async () => {
    if (busy || pasteBusy) return;
    setPasteBusy(true);
    try {
      const raw = (await readClipboardText()).trim();
      if (!raw) {
        toast.notice(t("剪贴板里还没有内容"));
        return;
      }
      const share = extractShareLink(raw);
      if (share) {
        await openShare(share);
        return;
      }
      const passcode = parseConnectText(raw);
      if (passcode) {
        setLanTarget(null);
        setTicketMode(false);
        setError(null);
        setTarget(passcode.target);
        setPassword(passcode.password);
        await doConnect(passcode.target, passcode.password, null);
        return;
      }
      if (isConnectTicket(raw)) {
        const ticket = normalizeConnectTicket(raw);
        if (parseConnectTicketPreview(ticket)) {
          setLanTarget(null);
          setTicketMode(true);
          setError(null);
          setTarget(ticket);
          await doConnect(ticket, password, null);
          return;
        }
      }
      const digits = raw.replace(/\D/g, "");
      if (/^\d{9}$/.test(digits) && raw.length <= 24) {
        setLanTarget(null);
        setTicketMode(false);
        setError(null);
        setTarget(digits);
        toast.notice(t("已填入设备码，请补充配对密码"));
        window.setTimeout(() => pwRef.current?.focus(), 0);
        return;
      }
      toast.notice(t("剪贴板里没有识别到设备码和配对密码"));
    } catch {
      toast.error(t("读取剪贴板失败"));
    } finally {
      setPasteBusy(false);
    }
  };

  return (
    <Popover isOpen={open} onOpenChange={onOpenChange}>
      <Button variant="ghost" size="icon-sm" aria-label={t("新建连接")} title={t("新建连接")}>
        <Plus />
      </Button>
      <Popover.Content
        placement="bottom"
        offset={8}
        className="w-[26rem] max-w-[calc(100vw-24px)]"
      >
        <Popover.Arrow />
        <Popover.Dialog aria-label={t("连接远程设备")} className="max-h-[calc(100dvh-72px)] overflow-y-auto">
          <section className="connect-section" aria-labelledby="connect-title">
            <div className="section-title">
              <Popover.Heading id="connect-title">{t("连接远程设备")}</Popover.Heading>
              <ArrowUpRight />
            </div>
            <form
              onSubmit={(e) => {
                e.preventDefault();
                if (!canSubmit) return;
                void (lanTarget
                  ? doConnect(lanTarget.endpoint_id, password, lanTarget)
                  : doConnect(target, password));
              }}
            >
              <FieldGroup className="gap-3">
                {clipShare && (
                  <div className="flex items-center gap-2 rounded-lg border border-border px-3 py-2 text-sm">
                    <Share2 className="size-4 shrink-0 text-muted-foreground" />
                    <span className="min-w-0 flex-1">{t("剪贴板里有别人分享的会话")}</span>
                    <Button type="button" size="sm" disabled={busy} onPress={() => void openShare(clipShare)}>{t("打开")}</Button>
                  </div>
                )}
                {lanTarget ? (
                  <Field data-disabled={busy}>
                    <FieldLabel>{t("局域网设备")}</FieldLabel>
                    <div className="lan-target">
                      <PlatformIcon platform={lanTarget.platform} />
                      <span className="truncate">{lanTarget.name}</span>
                      <Button
                        variant="link"
                        size="sm"
                        className="ml-auto"
                        disabled={busy}
                        onPress={() => { setLanTarget(null); setError(null); }}
                      >
                        {t("改用设备码")}
                      </Button>
                    </div>
                  </Field>
                ) : usingTicket ? (
                  <Field data-disabled={busy}>
                    <div className="flex items-center justify-between gap-2">
                      <FieldLabel htmlFor="remote-ticket">{t("连接票据")}</FieldLabel>
                      <Button
                        variant="link"
                        size="sm"
                        className="h-auto p-0 text-xs"
                        disabled={busy}
                        onPress={() => { setTicketMode(false); setTarget(""); setError(null); }}
                      >
                        {t("改用设备码")}
                      </Button>
                    </div>
                    <Input
                      id="remote-ticket"
                      variant="secondary"
                      value={target}
                      placeholder="p2pcli://connect?id=..."
                      onChange={(e) => {
                        const share = extractShareLink(e.target.value);
                        if (share) void openShare(share);
                        else setTarget(e.target.value);
                      }}
                      disabled={busy}
                      spellCheck={false}
                      autoComplete="off"
                      autoFocus
                    />
                    {ticketPreview ? (
                      <Description className="text-xs text-muted-foreground">
                        {t("已识别直连票据（含 {{count}} 条地址，可脱离牵线服务器直连）", { count: ticketPreview.hintsCount })}
                      </Description>
                    ) : target.trim() ? (
                      <Description className="text-xs text-danger">
                        {t("票据格式无效，请粘贴完整的 p2pcli://connect?... 文本")}
                      </Description>
                    ) : null}
                  </Field>
                ) : (
                  <Field data-disabled={busy}>
                    <div className="flex items-center justify-between gap-2">
                      <FieldLabel htmlFor="remote-code">{t("设备码")}</FieldLabel>
                      <Button
                        variant="link"
                        size="sm"
                        className="h-auto p-0 text-xs"
                        disabled={busy}
                        onPress={() => { setTicketMode(true); setTarget(""); setError(null); }}
                      >
                        {t("粘贴连接票据")}
                      </Button>
                    </div>
                    <InputOTP
                      id="remote-code"
                      className="gap-2"
                      variant="secondary"
                      ref={focusDeviceCodeAfterPaint}
                      pushPasswordManagerStrategy="none"
                      aria-label={t("设备码，9 位数字")}
                      maxLength={9}
                      minLength={9}
                      required
                      pattern={REGEXP_ONLY_DIGITS}
                      inputMode="numeric"
                      value={target}
                      onChange={setTarget}
                      onPaste={(e) => {
                        const text = e.clipboardData?.getData("text") ?? "";
                        const share = extractShareLink(text);
                        if (share) {
                          e.preventDefault();
                          void openShare(share);
                          return;
                        }
                        if (isConnectTicket(text)) {
                          e.preventDefault();
                          setTicketMode(true);
                          setTarget(normalizeConnectTicket(text));
                          return;
                        }
                        const parsed = parseConnectText(text);
                        if (parsed) {
                          e.preventDefault();
                          setTicketMode(false);
                          setLanTarget(null);
                          setError(null);
                          setTarget(parsed.target);
                          setPassword(parsed.password);
                          toast.success(t("已自动拆填设备码和配对密码"));
                        }
                      }}
                      pasteTransformer={(text) => text.replace(/[\s-]/g, "")}
                      isDisabled={busy}
                      spellCheck={false}
                      autoComplete="off"
                    >
                      {[0, 3, 6].map((start) => (
                        <Fragment key={start}>
                          {start > 0 && (
                            <InputOTP.Separator aria-hidden="true" className="bg-muted-foreground/60" />
                          )}
                        <InputOTP.Group className="flex-1">
                          {[0, 1, 2].map((offset) => (
                            <InputOTP.Slot key={offset} index={start + offset} />
                          ))}
                        </InputOTP.Group>
                      </Fragment>
                    ))}
                  </InputOTP>
                </Field>
                )}
                <Field data-disabled={busy}>
                  <FieldLabel htmlFor="remote-password">{t("配对密码")}</FieldLabel>
                  <Input
                    id="remote-password"
                    variant="secondary"
                    ref={pwRef}
                    type="password"
                    placeholder={t("输入对方的配对密码")}
                    value={password}
                    onChange={(e) => setPassword(e.target.value)}
                    onPaste={(e) => {
                      const text = e.clipboardData?.getData("text") ?? "";
                      const share = extractShareLink(text);
                      if (share) {
                        e.preventDefault();
                        void openShare(share);
                        return;
                      }
                      const parsed = parseConnectText(text);
                      if (parsed) {
                        e.preventDefault();
                        setTicketMode(false);
                        setLanTarget(null);
                        setError(null);
                        setTarget(parsed.target);
                        setPassword(parsed.password);
                        toast.success(t("已自动拆填设备码和配对密码"));
                      }
                    }}
                    disabled={busy}
                    spellCheck={false}
                    autoComplete="off"
                  />
                </Field>
                <Checkbox isSelected={mutual} onChange={setMutual} isDisabled={busy}>
                  <Checkbox.Content className="gap-3 text-sm">
                    <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                    {t("互相信任")}
                  </Checkbox.Content>
                  <Description className="pl-7 text-xs text-muted-foreground">
                    {t("同时允许这台设备以后直接控制我，不再要密码和确认，它上面的 AI 就能直接操作我这台电脑。不勾的话，它再来连我时我这边会弹窗问我。仅建议用于自己的设备。")}
                  </Description>
                </Checkbox>
                {showClipHint && !error && (
                  <Description className="text-xs text-muted-foreground">
                    {t("已从剪贴板读取对方发来的连接信息，确认后点连接")}
                  </Description>
                )}
                {error && (
                  <Alert variant="destructive">
                    <AlertDescription>{error}</AlertDescription>
                  </Alert>
                )}
                <div className="flex items-center gap-2">
                  <Button
                    type="button"
                    variant="outline"
                    className="shrink-0"
                    disabled={busy || pasteBusy}
                    title={t("读取剪贴板中的完整连接口令或票据并立即连接")}
                    onClick={() => void pasteAndConnect()}
                  >
                    {pasteBusy ? (
                      <LoaderCircle data-icon="inline-start" className="animate-spin" />
                    ) : (
                      <ClipboardPaste data-icon="inline-start" />
                    )}
                    {t("一贴即连")}
                  </Button>
                  <Button
                    type="submit"
                    className="flex-1"
                    disabled={busy || !canSubmit}
                  >
                    {busy ? (
                      <LoaderCircle
                        data-icon="inline-start"
                        className="animate-spin"
                      />
                    ) : (
                      <ArrowUpRight data-icon="inline-start" />
                    )}
                    {busy ? t("正在连接…") : t("连接设备")}
                  </Button>
                </div>
              </FieldGroup>
            </form>
            <div className="connect-note">
              <LockKeyhole />
              {t("输对对方的配对密码即可直接连接")}
            </div>
          </section>

        </Popover.Dialog>
      </Popover.Content>
    </Popover>
  );
}
