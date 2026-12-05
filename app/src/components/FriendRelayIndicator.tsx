import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Popover, Switch } from "@heroui/react";
import { Copy, Lock, Radio, Settings2, UserX } from "lucide-react";
import { api, type FriendRelayStatus } from "../api";
import { writeClipboardText } from "@/lib/clipboard";
import { formatBytesShort, quotaPercent } from "@/lib/friendRelay";
import { isMobile } from "@/lib/platform";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";

/** 标题栏好友共享中继快速开关与可观测浮层（仅桌面端） */
export function FriendRelayIndicator({ onOpenSettings }: { onOpenSettings: () => void }) {
  const [status, setStatus] = useState<FriendRelayStatus | null>(null);
  const [toggling, setToggling] = useState(false);

  const refresh = useCallback(async () => {
    if (isMobile) return;
    try {
      setStatus(await api.friendRelayStatus());
    } catch {
      // 预览或启动早期忽略
    }
  }, []);

  useEffect(() => {
    if (isMobile) return;
    void refresh();
    const unsub = listen("friend-relay-changed", () => void refresh());
    const timer = window.setInterval(() => void refresh(), 5000);
    return () => {
      window.clearInterval(timer);
      void unsub.then((fn) => fn());
    };
  }, [refresh]);

  // 没开好友共享中继时不占标题栏，开关在 设置 → 中继
  if (isMobile || !status?.running) return null;

  const running = status.running;
  const borrowerCount = status.active_peers.length;
  const hopCount = status.hop_sessions.length;
  const tripped = !!status.quota_tripped_reason;
  const paused = !!status.paused_reason;

  const toggle = async (next: boolean) => {
    if (toggling) return;
    setToggling(true);
    try {
      setStatus(await api.friendRelaySetEnabled(next));
      toast.success(next ? t("好友共享中继已开启") : t("已关闭好友共享中继"));
    } catch (e) {
      toast.error(String(e));
    } finally {
      setToggling(false);
    }
  };

  const label = !running
    ? t("好友中继")
    : tripped
      ? t("中继已熔断")
      : borrowerCount > 0
        ? t("中继借出中 · {{n}}", { n: borrowerCount })
        : hopCount > 0
          ? t("跳板转发 · {{n}}", { n: hopCount })
          : t("好友中继待命");

  return (
    <Popover>
      <Button
        variant="ghost"
        size="sm"
        className={running ? "titlebar-in-use" : "gap-1.5 text-xs text-muted-foreground"}
        aria-label={label}
        title={t("将本机作为好友中继分享给亲友（默认严格白名单 + 防 PCDN 限速）")}
      >
        {running ? (
          <span className="titlebar-in-use-dot" aria-hidden="true" />
        ) : (
          <Radio className="size-3.5" aria-hidden="true" />
        )}
        <span className="truncate">{label}</span>
      </Button>
      <Popover.Content placement="bottom" offset={8} className="w-80 max-w-[calc(100vw-24px)]">
        <Popover.Arrow />
        <Popover.Dialog aria-label={t("好友共享中继")} className="flex flex-col gap-3 text-xs">
          <div className="flex items-start justify-between gap-2">
            <div>
              <Popover.Heading>{t("将本机作为好友中继分享给亲友")}</Popover.Heading>
              <p className="mt-0.5 text-[11px] text-muted-foreground">
                {t("严格白名单 · 单友 {{mbps}} Mbps · 今日限 {{gb}} GB", {
                  mbps: status.config.per_client_mbps,
                  gb: Math.round((status.config.daily_quota_mb / 1024) * 10) / 10,
                })}
              </p>
            </div>
            <Switch
              aria-label={t("开启或关闭好友共享中继")}
              isSelected={status.config.enabled}
              isDisabled={toggling}
              onChange={(val) => void toggle(val)}
            >
              <Switch.Content><Switch.Control><Switch.Thumb /></Switch.Control></Switch.Content>
            </Switch>
          </div>

          <div className="flex items-center gap-1.5 rounded-md bg-muted/40 px-2.5 py-1.5 text-[11px] text-muted-foreground">
            <Lock className="size-3.5 shrink-0" />
            <span>{t("端到端 QUIC 零知识转发，本机看不到好友屏幕与终端内容。")}</span>
          </div>

          {tripped && (
            <div className="rounded-md bg-destructive/10 px-2.5 py-1.5 text-destructive">
              {status.quota_tripped_reason}
            </div>
          )}
          {!tripped && paused && (
            <div className="rounded-md bg-warning/10 px-2.5 py-1.5 text-warning">
              {status.paused_reason}
            </div>
          )}

          {running && status.primary_url && (
            <div className="flex items-center gap-1.5">
              <code className="min-w-0 flex-1 truncate rounded bg-muted px-2 py-1 font-mono text-[11px]">
                {status.primary_url}
              </code>
              <Button
                type="button"
                size="icon-xs"
                variant="outline"
                aria-label={t("复制中继地址")}
                onClick={() =>
                  void writeClipboardText(status.primary_url!).then(
                    () => toast.success(t("中继地址已复制")),
                    () => toast.error(t("复制失败")),
                  )
                }
              >
                <Copy />
              </Button>
            </div>
          )}

          <div className="flex items-center justify-between text-[11px] text-muted-foreground">
            <span>
              {t("今日已用")} {formatBytesShort(status.usage.day_bytes)} / {formatBytesShort(status.usage.daily_limit_bytes)}
            </span>
            <Badge variant="outline">{quotaPercent(status.usage.day_bytes, status.usage.daily_limit_bytes)}%</Badge>
          </div>

          {status.active_peers.length > 0 && (
            <ul className="in-use-list">
              {status.active_peers.map((p) => (
                <li key={p.endpoint_id} className="in-use-item">
                  <div className="min-w-0 flex-1">
                    <div className="truncate font-medium">{p.name}</div>
                    <div className="in-use-meta">
                      {p.auth_source} · {formatBytesShort(p.bytes_forwarded)}
                    </div>
                  </div>
                  <Button
                    type="button"
                    size="xs"
                    variant="outline"
                    onClick={() =>
                      void api
                        .friendRelayKickPeer(p.endpoint_id, true, true)
                        .then(() => {
                          toast.success(t("已踢出并吊销「{{name}}」", { name: p.name }));
                          void refresh();
                        })
                        .catch((e) => toast.error(String(e)))
                    }
                  >
                    <UserX data-icon="inline-start" />
                    {t("踢出")}
                  </Button>
                </li>
              ))}
            </ul>
          )}

          <Button type="button" size="sm" variant="outline" onClick={onOpenSettings}>
            <Settings2 data-icon="inline-start" />
            {t("管理白名单、Token 与配额护栏")}
          </Button>
        </Popover.Dialog>
      </Popover.Content>
    </Popover>
  );
}
