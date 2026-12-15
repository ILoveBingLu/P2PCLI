import { useState } from "react";
import { AlertTriangle, Clock, ShieldAlert, ShieldCheck, Unlock } from "lucide-react";
import type { AgentQuotaSnapshot, QuotaWindowEntry } from "../../api";
import { platformLabel } from "../../api";
import { AgentIcon } from "@/components/Agent";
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
import { t } from "@/i18n";
import {
  clampPercent,
  groupWindowsByModelGroup,
  quotaBarSeverity,
  summarizeDurationParts,
} from "./quotaHelpers";

function formatDurationLabel(secs: number): string {
  const parts = summarizeDurationParts(secs);
  switch (parts.unit) {
    case "seconds":
      return t("{{value}} 秒", { value: parts.primary });
    case "minutes":
      return t("{{value}} 分钟", { value: parts.primary });
    case "hours":
      return parts.secondary
        ? t("{{hours}} 小时 {{mins}} 分钟", {
            hours: parts.primary,
            mins: parts.secondary,
          })
        : t("{{value}} 小时", { value: parts.primary });
    case "days":
      return parts.secondary
        ? t("{{days}} 天 {{hours}} 小时", {
            days: parts.primary,
            hours: parts.secondary,
          })
        : t("{{value}} 天", { value: parts.primary });
  }
}

function windowDisplayName(w: QuotaWindowEntry): string {
  if (w.minutes === 300) return t("5 小时限额");
  if (w.minutes === 10080) return t("周限（7 天）");
  if (w.minutes > 0 && w.minutes % 1440 === 0) {
    return t("{{value}} 天限额", { value: w.minutes / 1440 });
  }
  if (w.minutes > 0 && w.minutes % 60 === 0) {
    return t("{{value}} 小时限额", { value: w.minutes / 60 });
  }
  return w.label ? w.label : t("配额窗口");
}

function resetCountdownText(resetsAt: number | null | undefined, nowSecs: number): string {
  if (!resetsAt) return t("重置时间未写明");
  if (resetsAt <= nowSecs) return t("已到达重置时间");
  return t("{{duration}} 后重置", {
    duration: formatDurationLabel(resetsAt - nowSecs),
  });
}

function collectedAgeText(collectedAt: number | null | undefined, nowSecs: number): string {
  if (!collectedAt) return t("暂无采集记录");
  const diff = Math.max(0, nowSecs - collectedAt);
  if (diff < 60) return t("刚刚采集");
  return t("{{duration}}前采集", { duration: formatDurationLabel(diff) });
}

function barFillClass(usedPercent: number): string {
  const sev = quotaBarSeverity(usedPercent);
  if (sev === "high") return "bg-destructive";
  if (sev === "warn") return "bg-amber-500";
  return "bg-emerald-500";
}

function availabilityNotice(snap: AgentQuotaSnapshot): string | null {
  switch (snap.availability) {
    case "ok":
      return null;
    case "no_snapshot":
      return snap.agent_kind === "claude"
        ? t("尚未检测到 Claude Code statusLine 快照文件（~/.claude/.statusline-ratelimits.json）。")
        : snap.agent_kind === "codex"
          ? t("暂未在 $CODEX_HOME/sessions 日志中读到 rate_limits 记录。")
          : t("暂无缓存快照，可点击上方手动刷新获取最新官方配额。");
    case "expired":
      return t("最近记录的配额窗口均已过重置时间，等待下一次交互写入新快照。");
    case "unsupported_passive":
      return t("未知 / 不支持被动读取（此工具无公开本地只读配额文件，绝不抓凭证探测）。");
    case "not_authorized":
      return t("Tier-1 官方 CLI 探针未授权（默认关闭，保护账号防误封）。");
    case "cli_not_found":
      return t("未在当前机器检测到官方 CLI 可执行文件（agy）。");
    case "needs_login":
      return t("官方 CLI 尚未在本机登录，请先在终端完成官方登录（不会自动弹浏览器）。");
    case "breaker_tripped":
      return t("已进入安全熔断保护，暂停该 Provider 的一切主动探测。");
    case "unsupported_platform":
      return t("当前平台（如移动端）不支持调用桌面 CLI 子进程探针。");
    default:
      return t("本次读取或探针执行失败（错误码：{{code}}）。", {
        code: snap.last_error_code ?? "unknown",
      });
  }
}

export function QuotaCard({
  snapshot,
  nowSecs,
  showDeviceHeader,
  busy,
  canRemoteManage = false,
  onResetBreaker,
  onAuthorizeTier1,
  onOpenClaudeGuide,
  onOpenGuardSettings,
}: {
  snapshot: AgentQuotaSnapshot;
  nowSecs: number;
  showDeviceHeader: boolean;
  busy: boolean;
  canRemoteManage?: boolean;
  onResetBreaker: (provider: string) => void;
  onAuthorizeTier1?: () => void;
  onOpenClaudeGuide: () => void;
  onOpenGuardSettings: () => void;
}) {
  const [confirmReset, setConfirmReset] = useState(false);

  const groupedWindows = groupWindowsByModelGroup(snapshot.windows);
  const notice = availabilityNotice(snapshot);
  const exactCollectedTime = snapshot.collected_at
    ? new Date(snapshot.collected_at * 1000).toLocaleString()
    : undefined;

  const is403 = snapshot.breaker_state.kind === "tripped403";
  const is429Active =
    snapshot.breaker_state.kind === "backoff429" &&
    snapshot.breaker_state.retry_after > nowSecs;
  const cooldownRemaining =
    snapshot.cooldown_until && snapshot.cooldown_until > nowSecs
      ? snapshot.cooldown_until - nowSecs
      : null;

  return (
    <Card className="flex flex-col">
      <CardHeader className="pb-3">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2.5">
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface">
              <AgentIcon kind={snapshot.agent_kind} className="size-4" />
            </div>
            <div className="min-w-0">
              <CardTitle className="truncate text-sm">
                {showDeviceHeader
                  ? snapshot.device_name
                  : snapshot.agent_name}
              </CardTitle>
              <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-muted-foreground">
                <span>
                  {showDeviceHeader
                    ? `${snapshot.agent_name} · ${platformLabel(snapshot.platform)}`
                    : `${snapshot.device_name} · ${platformLabel(snapshot.platform)}`}
                </span>
                {snapshot.is_local && (
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {t("本机")}
                  </Badge>
                )}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-end gap-1.5">
            {snapshot.source_tier === "passive_file" ? (
              <Badge variant="secondary" className="gap-1 text-[11px]">
                <ShieldCheck className="size-3 text-emerald-500" aria-hidden="true" />
                {t("本机静态文件・零风险")}
              </Badge>
            ) : (
              <Badge variant="outline" className="gap-1 text-[11px]">
                <ShieldAlert className="size-3 text-amber-500" aria-hidden="true" />
                {t("官方 CLI 手动探针")}
              </Badge>
            )}
            {snapshot.stale && (
              <Badge variant="warning" className="text-[11px]">
                {t("快照已过期")}
              </Badge>
            )}
          </div>
        </div>
      </CardHeader>

      <CardContent className="flex flex-1 flex-col gap-3">
        {is403 && snapshot.breaker_state.kind === "tripped403" && (
          <Alert variant="destructive">
            <AlertTriangle className="size-4" />
            <AlertTitle>{t("403 / ToS 永久熔断已触发（零自动重试）")}</AlertTitle>
            <AlertDescription className="flex flex-col gap-2 text-xs">
              <span>
                {t(
                  "检测到官方返回 403 / 权限或服务条款风险信号，已立即永久锁死该 CLI 主动探针。请先检查账号与网络状态确认安全，切勿频繁重试。",
                )}
              </span>
              {(snapshot.is_local || canRemoteManage) && (
                <div>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={busy}
                    onPress={() => setConfirmReset(true)}
                  >
                    <Unlock data-icon="inline-start" />
                    {t("手动解除熔断")}
                  </Button>
                </div>
              )}
            </AlertDescription>
          </Alert>
        )}

        {is429Active && snapshot.breaker_state.kind === "backoff429" && (
          <Alert variant="destructive">
            <AlertTriangle className="size-4" />
            <AlertTitle>{t("429 限流指数退避中（零自动重试）")}</AlertTitle>
            <AlertDescription className="flex flex-col gap-2 text-xs">
              <span>
                {t("已连续命中 {{hits}} 次限流，当前退避档位 {{tier}}，剩余 {{remain}} 后才允许再次手动探针。", {
                  hits: snapshot.breaker_state.consecutive_hits,
                  tier: formatDurationLabel(snapshot.breaker_state.tier_secs),
                  remain: formatDurationLabel(snapshot.breaker_state.retry_after - nowSecs),
                })}
              </span>
              {(snapshot.is_local || canRemoteManage) && (
                <div>
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    disabled={busy}
                    onPress={() => setConfirmReset(true)}
                  >
                    <Unlock data-icon="inline-start" />
                    {t("手动解除退避")}
                  </Button>
                </div>
              )}
            </AlertDescription>
          </Alert>
        )}

        {groupedWindows.length > 0 ? (
          <div className="flex flex-col gap-3">
            {groupedWindows.map((group) => (
              <div key={group.groupName ?? "__default"} className="flex flex-col gap-2">
                {group.groupName && (
                  <div className="text-[11px] font-medium text-muted-foreground">
                    {group.groupName}
                  </div>
                )}
                {group.windows.map((w, idx) => {
                  const pct = clampPercent(w.used_percent);
                  return (
                    <div
                      key={`${group.groupName ?? ""}:${w.minutes}:${idx}`}
                      className="flex flex-col gap-1"
                    >
                      <div className="flex items-center justify-between gap-2 text-xs">
                        <span className="font-medium text-foreground">
                          {windowDisplayName(w)}
                        </span>
                        <span className="tabular-nums text-muted-foreground">
                          <strong className="font-semibold text-foreground">
                            {pct.toFixed(1)}%
                          </strong>
                          {" · "}
                          {resetCountdownText(w.resets_at, nowSecs)}
                        </span>
                      </div>
                      <div
                        className="h-2 w-full overflow-hidden rounded-full bg-muted-surface"
                        role="progressbar"
                        aria-valuemin={0}
                        aria-valuemax={100}
                        aria-valuenow={Math.round(pct)}
                        aria-label={windowDisplayName(w)}
                      >
                        <div
                          className={`h-full rounded-full transition-all ${barFillClass(pct)}`}
                          style={{ width: `${Math.max(pct > 0 ? 3 : 0, pct)}%` }}
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            ))}
          </div>
        ) : (
          notice && (
            <div className="rounded-lg border border-dashed border-border bg-muted-surface/40 p-3 text-xs leading-relaxed text-muted-foreground">
              <p>{notice}</p>
              {snapshot.agent_kind === "claude" &&
                snapshot.availability === "no_snapshot" && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="mt-2"
                    onPress={onOpenClaudeGuide}
                  >
                    {t("查看 Claude Code 配置指引")}
                  </Button>
                )}
              {snapshot.source_tier === "official_cli" &&
                snapshot.availability === "not_authorized" &&
                snapshot.is_local && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="mt-2"
                    onPress={onOpenGuardSettings}
                  >
                    {t("前往显式授权设置")}
                  </Button>
                )}
              {snapshot.source_tier === "official_cli" &&
                snapshot.availability === "not_authorized" &&
                !snapshot.is_local &&
                canRemoteManage &&
                onAuthorizeTier1 && (
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    className="mt-2"
                    disabled={busy}
                    onPress={onAuthorizeTier1}
                  >
                    {t("授权此远端设备探针")}
                  </Button>
                )}
            </div>
          )
        )}

        <div className="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-border/60 pt-2.5 text-[11px] text-muted-foreground">
          <span className="flex items-center gap-1" title={exactCollectedTime}>
            <Clock className="size-3" aria-hidden="true" />
            {collectedAgeText(snapshot.collected_at, nowSecs)}
          </span>
          {cooldownRemaining !== null && (
            <Badge variant="outline" className="text-[10px] tabular-nums">
              {t("冷却锁定：{{duration}}", {
                duration: formatDurationLabel(cooldownRemaining),
              })}
            </Badge>
          )}
        </div>
      </CardContent>

      {confirmReset && (
        <AlertDialog open>
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {t("确认手动解除「{{name}}」熔断状态？", {
                  name: snapshot.agent_name,
                })}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {t(
                  "解除前请确认官方 CLI 本身可正常执行，否则再次触发 403 / 429 将会立即重新熔断。单家 Provider 的 15 分钟最小冷却护栏仍将持续生效。",
                )}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <Button
                type="button"
                variant="outline"
                onPress={() => setConfirmReset(false)}
              >
                {t("取消")}
              </Button>
              <Button
                type="button"
                variant="destructive"
                onPress={() => {
                  setConfirmReset(false);
                  onResetBreaker(snapshot.agent_kind);
                }}
              >
                {t("确认解除")}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
      )}
    </Card>
  );
}
