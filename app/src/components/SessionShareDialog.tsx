import { useEffect, useMemo, useRef, useState } from "react";
import { Copy, LoaderCircle, RefreshCw, Share2 } from "lucide-react";
import { renderSVG } from "uqr";
import { api, type SessionShare, type SessionShareLink } from "../api";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { toast } from "@/components/ui/toast";
import { writeClipboardText } from "@/lib/clipboard";
import { formatCountdown, linkSecondsLeft, markShareLinkHandled, splitShares } from "@/lib/sessionShare";
import { PlatformIcon } from "./PlatformIcon";
import { useRemarks } from "./Remarks";
import { t, tr } from "@/i18n";

const POLL_MS = 2000;

/** 要分享的会话 */
export interface ShareTarget { connId: number; sessionId: string; label: string }

/**
 * 分享一个会话：打开就生成一条一次性链接，扫码或打开链接的设备能用这一个会话。
 * 开着时一直看有没有人用上；关掉不作废链接（可能刚复制发出去）。
 */
export function SessionShareDialog({ target: { connId, sessionId, label }, onClose }: { target: ShareTarget; onClose: () => void }) {
  const remarks = useRemarks();
  const [shares, setShares] = useState<SessionShare[] | null>(null);
  const [link, setLink] = useState<(SessionShareLink & { issuedAt: number }) | null>(null);
  /** 对方那边已经没有这条链接了：过期，或者被作废 */
  const [gone, setGone] = useState(false);
  const [making, setMaking] = useState(false);
  const [readError, setReadError] = useState("");
  const [makeError, setMakeError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [revoking, setRevoking] = useState(false);
  const [now, setNow] = useState(Date.now);
  const linkId = useRef<string | null>(null);
  const makingRef = useRef(false);

  const read = async () => {
    const id = linkId.current;
    const list = await api.sessionShares(connId, sessionId);
    setShares(list);
    setReadError("");
    // 读的时候又换了一条的不算，等下一轮
    if (id && id === linkId.current) setGone(!list.some((s) => s.id === id));
  };

  const make = async () => {
    if (makingRef.current) return;
    makingRef.current = true;
    setMaking(true);
    setMakeError("");
    try {
      const next = await api.shareSession(connId, sessionId);
      markShareLinkHandled(next.link);
      linkId.current = next.id;
      setGone(false);
      setNow(Date.now());
      setLink({ ...next, issuedAt: Date.now() });
    } catch (error) {
      setMakeError(tr(String(error)));
    } finally {
      makingRef.current = false;
      setMaking(false);
    }
  };

  // 先读一次已有的分享，读到了再生成链接，然后每 2 秒看一次
  useEffect(() => {
    let stop = false;
    let timer: number | undefined;
    let loaded = false;
    const tick = async () => {
      try {
        await read();
        if (stop) return;
        if (!loaded && !linkId.current) void make();
        loaded = true;
      } catch (error) {
        if (stop) return;
        setReadError(tr(String(error)));
        // 第一次就读不了（比如对方版本太旧）：不接着试，等用户点重试
        if (!loaded) return;
      }
      timer = window.setTimeout(() => void tick(), POLL_MS);
    };
    void tick();
    return () => {
      stop = true;
      window.clearTimeout(timer);
    };
  }, [connId, sessionId, attempt]);

  useEffect(() => {
    if (!link) return;
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [link]);

  const { guests, current, unused } = splitShares(shares ?? [], link?.id ?? null);
  const guestName = (share: SessionShare) =>
    (share.guest && (remarks.device(share.guest.endpoint_id).trim() || share.guest.name.trim())) || t("未命名设备");
  const left = link ? linkSecondsLeft(link.issuedAt, current, now) : 0;
  const joined = current?.guest ? guestName(current) : null;
  const expired = !!link && !joined && (gone || left <= 0);
  // 白底黑块，四周留够白边，深色界面里手机也认得出来
  const svg = useMemo(() => link && renderSVG(link.link, { border: 2, whiteColor: "#ffffff", blackColor: "#000000" }), [link]);

  const revoke = async (ids: string[]) => {
    if (revoking) return;
    setRevoking(true);
    try {
      for (const id of ids) await api.revokeSessionShare(connId, sessionId, id);
      setConfirming(null);
      await read();
    } catch (error) {
      toast.error(tr(String(error)));
    } finally {
      setRevoking(false);
    }
  };
  const copy = () => {
    if (link) void writeClipboardText(link.link).then(() => toast.success(t("链接已复制")), () => toast.error(t("复制失败")));
  };
  const error = makeError || readError;

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("分享「{{label}}」", { label })}</DialogTitle>
          <DialogDescription>
            {t("对方扫码或打开链接，就能用这一个会话，不用密码。对方能在里面输入命令，只发给信得过的人。")}
          </DialogDescription>
        </DialogHeader>
        {guests.length > 0 && (
          <ul className="flex flex-col gap-2" aria-label={t("正在用这个会话的设备")}>
            {guests.map((share) => (
              <li key={share.id} className="flex items-center gap-2 rounded-lg border border-border px-3 py-2 text-sm">
                <PlatformIcon platform={share.guest?.platform ?? ""} decorative />
                <span className="min-w-0 flex-1">
                  <span className="block truncate">{guestName(share)}</span>
                  {confirming === share.id && <span className="block text-xs text-muted-foreground">{t("取消后对方马上断开")}</span>}
                </span>
                {confirming === share.id ? <>
                  <Button size="sm" variant="ghost" disabled={revoking} onPress={() => setConfirming(null)}>{t("不取消")}</Button>
                  <Button size="sm" variant="destructive" disabled={revoking} onPress={() => void revoke([share.id])}>
                    {revoking && <LoaderCircle data-icon="inline-start" className="animate-spin" />}{t("确定取消")}
                  </Button>
                </> : (
                  <Button size="sm" variant="outline" disabled={revoking} onPress={() => setConfirming(share.id)}>{t("取消分享")}</Button>
                )}
              </li>
            ))}
          </ul>
        )}
        <div className="flex flex-col items-center gap-3" aria-live="polite">
          {joined ? <>
            <p className="text-center text-sm">{t("{{name}} 已经能用这个会话了", { name: joined })}</p>
            <Button variant="outline" disabled={making} onPress={() => void make()}>
              {making ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Share2 data-icon="inline-start" />}
              {t("再分享给一台设备")}
            </Button>
          </> : expired ? <>
            <p className="text-center text-sm text-muted-foreground">{t("这条链接已失效")}</p>
            <Button variant="outline" disabled={making} onPress={() => void make()}>
              <RefreshCw data-icon="inline-start" className={making ? "animate-spin" : undefined} />
              {t("重新生成")}
            </Button>
          </> : link && svg ? <>
            {/* 链接比配对二维码长，放大一点好扫 */}
            <div className="phone-pair-qr" style={{ width: 256, height: 256 }} role="img" aria-label={t("分享这个会话的二维码")}
              dangerouslySetInnerHTML={{ __html: svg }} />
            <p className="text-xs text-muted-foreground" aria-live="off">{t("{{time}} 后失效，只能用一次", { time: formatCountdown(left) })}</p>
            <Button onPress={copy}><Copy data-icon="inline-start" />{t("复制链接")}</Button>
          </> : !error ? (
            <p className="flex items-center gap-2 py-8 text-sm text-muted-foreground" role="status">
              <LoaderCircle className="size-4 animate-spin" />{t("正在生成链接…")}
            </p>
          ) : null}
          {error && <p className="text-center text-sm text-destructive wrap-break-word" role="alert">{error}</p>}
          {error && !link && (
            <Button variant="outline" disabled={making} onPress={() => {
              setReadError("");
              setMakeError("");
              setAttempt((n) => n + 1);
            }}>
              <RefreshCw data-icon="inline-start" />{t("重试")}
            </Button>
          )}
        </div>
        {unused.length > 0 && (
          <div className="flex items-center justify-between gap-2 text-xs text-muted-foreground">
            <span>{t("还有 {{count}} 条没用的链接", { count: unused.length })}</span>
            <Button size="sm" variant="ghost" disabled={revoking} onPress={() => void revoke(unused.map((s) => s.id))}>{t("作废")}</Button>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
