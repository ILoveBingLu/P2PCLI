import { useCallback, useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Checkbox, Popover } from "@heroui/react";
import {
  Check,
  Copy,
  Globe,
  Link2,
  LoaderCircle,
  ShieldAlert,
  Trash2,
  UserX,
} from "lucide-react";
import { renderSVG } from "uqr";
import { api, type RescueStatusView } from "../api";
import { writeClipboardText } from "@/lib/clipboard";
import { isMobile } from "@/lib/platform";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

function formatRemaining(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return `${String(m).padStart(2, "0")}:${String(rem).padStart(2, "0")}`;
}

/**
 * 桌面端标题栏的“临时浏览器救援”按钮：
 * 点开可生成 10 分钟有效的免安装救援口令与扫码链接，查看在线浏览器、随时踢出或一键吊销。
 */
export function RescueHostPopover() {
  const [status, setStatus] = useState<RescueStatusView | null>(null);
  const [serverInput, setServerInput] = useState("");
  const [serverEdited, setServerEdited] = useState(false);
  const [viewOnly, setViewOnly] = useState(false);
  const [busy, setBusy] = useState(false);
  const [nowUnix, setNowUnix] = useState(() => Math.floor(Date.now() / 1000));

  const applyStatus = useCallback((next: RescueStatusView) => {
    setStatus(next);
    setNowUnix(Math.floor(Date.now() / 1000));
    if (!serverEdited) {
      setServerInput(next.server_url || next.default_server_url || "");
    }
  }, [serverEdited]);

  const refresh = useCallback(async () => {
    if (isMobile) return;
    try {
      applyStatus(await api.rescueStatus());
    } catch {
      // 启动早期忽略
    }
  }, [applyStatus]);

  useEffect(() => {
    if (isMobile) return;
    void refresh();
    const unsub = listen("rescue-status-changed", () => void refresh());
    return () => {
      void unsub.then((fn) => fn());
    };
  }, [refresh]);

  useEffect(() => {
    if (!status?.active) return;
    const timer = window.setInterval(() => {
      const now = Math.floor(Date.now() / 1000);
      setNowUnix(now);
      if (status.expires_at_unix && now >= status.expires_at_unix) {
        void refresh();
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [status?.active, status?.expires_at_unix, refresh]);

  const svg = useMemo(
    () =>
      status?.active && status.viewer_url
        ? renderSVG(status.viewer_url, {
            border: 2,
            whiteColor: "#ffffff",
            blackColor: "#000000",
          })
        : null,
    [status?.active, status?.viewer_url],
  );

  if (isMobile) return null;

  const remaining =
    status?.active && status.expires_at_unix
      ? Math.max(0, status.expires_at_unix - nowUnix)
      : status?.remaining_secs ?? 0;

  const handleStart = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const next = await api.rescueStart(serverInput.trim() || null, viewOnly);
      setServerEdited(false);
      applyStatus(next);
      toast.success(t("已开启 10 分钟临时浏览器救援口令"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleRevoke = async () => {
    if (busy) return;
    setBusy(true);
    try {
      const next = await api.rescueRevoke();
      applyStatus(next);
      toast.success(t("已吊销救援口令并断开全部临时浏览器"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleCopy = async (value: string, okText: string) => {
    try {
      await writeClipboardText(value);
      toast.success(okText);
    } catch {
      toast.error(t("复制失败"));
    }
  };

  return (
    <Popover>
      <Button
        variant="ghost"
        size={status?.active ? "sm" : "icon-sm"}
        className={status?.active ? "titlebar-in-use" : undefined}
        aria-label={t("临时浏览器救援")}
        title={t("免安装浏览器临时远控救火（扫码 / 口令即连、10 分钟有效、关页毁钥）")}
      >
        {status?.active ? (
          <>
            <span className="titlebar-in-use-dot" aria-hidden="true" />
            <span className="tabular-nums text-xs">{formatRemaining(remaining)}</span>
          </>
        ) : (
          <Globe />
        )}
      </Button>
      <Popover.Content placement="bottom" offset={8} className="w-80 max-w-[calc(100vw-24px)]">
        <Popover.Arrow />
        <Popover.Dialog aria-label={t("临时浏览器救援")} className="flex flex-col gap-3 text-xs">
          <div className="flex items-center justify-between gap-2">
            <Popover.Heading>{t("临时浏览器救援")}</Popover.Heading>
            {status?.active && (
              <Badge variant="outline" className="tabular-nums">
                {status.view_only ? t("仅观看") : t("可远控")} · {formatRemaining(remaining)}
              </Badge>
            )}
          </div>

          {status?.active && status.passcode && status.viewer_url ? (
            <>
              {svg && (
                <div
                  className="phone-pair-qr self-center"
                  role="img"
                  aria-label={t("临时浏览器救援二维码")}
                  dangerouslySetInnerHTML={{ __html: svg }}
                />
              )}

              <div className="flex items-center justify-between gap-2 rounded-lg border border-border bg-muted/40 px-3 py-2">
                <div className="min-w-0">
                  <div className="text-[11px] text-muted-foreground">{t("临时救援口令（10 分钟内有效）")}</div>
                  <code className="block font-mono text-base font-bold tracking-wider">
                    {status.passcode}
                  </code>
                </div>
                <Button
                  type="button"
                  size="icon-xs"
                  variant="outline"
                  aria-label={t("复制救援口令")}
                  onClick={() => void handleCopy(status.passcode!, t("救援口令已复制"))}
                >
                  <Copy />
                </Button>
              </div>

              <div className="flex items-center gap-1.5">
                <code className="min-w-0 flex-1 truncate rounded bg-muted px-2 py-1 font-mono text-[11px]">
                  {status.viewer_url}
                </code>
                <Button
                  type="button"
                  size="xs"
                  variant="outline"
                  onClick={() => void handleCopy(status.viewer_url!, t("救援链接已复制"))}
                >
                  <Link2 data-icon="inline-start" />
                  {t("复制链接")}
                </Button>
              </div>

              {status.viewers.length > 0 && (
                <ul className="in-use-list">
                  {status.viewers.map((v) => (
                    <li key={v.viewer_id} className="in-use-item">
                      <div className="min-w-0 flex-1">
                        <div className="truncate font-medium">{v.viewer_label}</div>
                        <div className="in-use-meta">
                          SAS {v.sas_code} · {v.control ? t("远控中") : t("只看")}
                          {v.remote_ip ? ` · ${v.remote_ip}` : ""}
                        </div>
                      </div>
                      <Button
                        type="button"
                        size="xs"
                        variant="outline"
                        onClick={() =>
                          void api
                            .rescueKickViewer(v.viewer_id)
                            .then(() => {
                              toast.success(t("已断开该临时浏览器连接"));
                              void refresh();
                            })
                            .catch((e) => toast.error(String(e)))
                        }
                      >
                        <UserX data-icon="inline-start" />
                        {t("断开")}
                      </Button>
                    </li>
                  ))}
                </ul>
              )}

              <Button
                type="button"
                size="sm"
                variant="destructive"
                disabled={busy}
                onClick={() => void handleRevoke()}
              >
                {busy ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Trash2 data-icon="inline-start" />}
                {t("一键吊销口令并断开全部")}
              </Button>
            </>
          ) : (
            <>
              <p className="text-muted-foreground leading-relaxed">
                {t("生成 10 分钟有效的免安装链接与口令，对方用浏览器打开即可端到端加密救火；中继只转发密文，关闭网页即毁密钥。")}
              </p>

              <div className="flex flex-col gap-1">
                <label className="text-[11px] font-medium text-muted-foreground" htmlFor="rescue-host-server">
                  {t("救援中继服务器地址")}
                </label>
                <Input
                  id="rescue-host-server"
                  type="url"
                  className="h-8 text-xs"
                  placeholder="https://relay.example.com"
                  value={serverInput}
                  onChange={(e) => {
                    setServerEdited(true);
                    setServerInput(e.target.value);
                  }}
                />
              </div>

              <Checkbox
                isSelected={viewOnly}
                onChange={setViewOnly}
              >
                <Checkbox.Content className="gap-2 text-xs">
                  <Checkbox.Control>
                    <Checkbox.Indicator>
                      <Check className="size-3" />
                    </Checkbox.Indicator>
                  </Checkbox.Control>
                  {t("仅允许观看画面（禁用键鼠与终端）")}
                </Checkbox.Content>
              </Checkbox>

              {status?.error && (
                <div className="rounded-md bg-destructive/10 px-2.5 py-1.5 text-destructive">
                  {status.error}
                </div>
              )}

              <Button
                type="button"
                size="sm"
                disabled={busy}
                onClick={() => void handleStart()}
              >
                {busy && <LoaderCircle data-icon="inline-start" className="animate-spin" />}
                {t("生成 10 分钟救援口令")}
              </Button>
            </>
          )}

          <div className="flex items-start gap-1.5 text-[11px] text-muted-foreground">
            <ShieldAlert className="mt-0.5 size-3.5 shrink-0" />
            <span>{t("浏览器连入时本机仍会弹窗展示 6 位安全校验码，需你亲自点允许才会建立画面或终端。")}</span>
          </div>
        </Popover.Dialog>
      </Popover.Content>
    </Popover>
  );
}
