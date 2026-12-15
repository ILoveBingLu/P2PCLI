import { useState } from "react";
import { AlertTriangle, Clock, ShieldAlert, ShieldCheck, Unlock } from "lucide-react";
import type { AgentQuotaSnapshot, QuotaMetricEntry, QuotaWindowEntry } from "../../api";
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
  budgetUsedPercent,
  clampPercent,
  groupMetricsByGroup,
  groupWindowsByModelGroup,
  quotaBarSeverity,
  remainingPercent,
  summarizeDurationParts,
  type QuotaDisplayMode,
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

function primaryTextClass(usedPercent: number): string {
  const sev = quotaBarSeverity(usedPercent);
  if (sev === "high") return "text-destructive";
  if (sev === "warn") return "text-amber-600 dark:text-amber-400";
  return "text-emerald-600 dark:text-emerald-400";
}

export function shortAvailabilityTag(snap: AgentQuotaSnapshot): string {
  switch (snap.availability) {
    case "ok":
      return t("可用");
    case "no_snapshot":
      return snap.agent_kind === "claude" ? t("待配钩子") : t("暂无快照");
    case "expired":
      return t("已过期");
    case "unsupported_passive":
      return t("暂不支持被动读取");
    case "not_authorized":
      return t("未授权探针");
    case "cli_not_found":
      return t("未安装 CLI");
    case "needs_login":
      return t("未登录订阅");
    case "breaker_tripped":
      return t("熔断保护中");
    case "unsupported_platform":
      return t("平台不支持");
    default:
      return snap.last_error_code === "timeout" ? t("探针超时") : t("读取异常");
  }
}

function availabilityNotice(snap: AgentQuotaSnapshot): string | null {
  switch (snap.availability) {
    case "ok":
      return null;
    case "no_snapshot":
      return snap.agent_kind === "claude"
        ? t("尚未检测到 Claude Code statusLine 快照文件（~/.claude/.statusline-ratelimits.json），可点击下方一键无损配置采集钩子。")
        : snap.agent_kind === "codex"
          ? t("暂未在 $CODEX_HOME/sessions 日志中读到 subscription rate_limits（可能是未用订阅跑过会话或仅用 API Key），也可授权 Codex 官方 CLI 探针。")
          : t("暂无缓存快照，可点击上方手动刷新获取最新官方配额。");
    case "expired":
      return t("最近记录的配额窗口均已过重置时间（通常已清零等待下一轮交互写入），或可点击手动刷新。");
    case "unsupported_passive":
      return snap.agent_kind === "gemini"
        ? t("Gemini CLI 暂未提供官方配额查询命令或本机只读快照文件（严格不抓凭证），仅展示显式缓存。")
        : snap.agent_kind === "cursor"
          ? t("已检测到 Cursor，但暂未提供无凭据只读配额快照（严格不读取浏览器 Cookie 或钥匙串）。")
          : t("未知 / 不支持被动读取（此工具无公开本地只读配额文件，绝不抓凭证探测）。");
    case "not_authorized":
      return t("Tier-1 官方 CLI 探针未授权（默认关闭，保护账号防误封）。");
    case "cli_not_found":
      return snap.agent_kind === "codex"
        ? t("未在当前机器常见目录或 PATH 检测到 codex 可执行文件（安装并登录后可立即重试，不锁定 15 分钟冷却）。")
        : t("未在当前机器常见安装目录或 PATH 检测到 agy 可执行文件（安装并登录后可立即重试）。");
    case "needs_login":
      return snap.agent_kind === "codex"
        ? t("Codex CLI 当前未登录 ChatGPT 订阅账号（若仅配置了 API Key 无订阅限额），运行 `codex login` 后可立即重试。")
        : t("官方 CLI 尚未在本机登录或钥匙串访问受限，请先在终端完成官方登录（不会自动弹浏览器）。");
    case "breaker_tripped":
      return t("已进入安全熔断保护，暂停该 Provider 的一切主动探测。");
    case "unsupported_platform":
      return t("当前平台（如移动端）不支持调用桌面 CLI 子进程探针。");
    default:
      if (snap.last_error_code === "timeout") {
        return t("官方 CLI 探针在 30 秒内未返回结果（请检查目标机器联网/系统代理连通性，仅退避 60 秒即可重试）。");
      }
      if (snap.last_error_code === "codex_no_ratelimits") {
        return t("Codex 官方 CLI 未返回订阅限额窗口（当前可能为 API Key 模式或无订阅限额）。");
      }
      return t("本次读取或探针执行失败（错误码：{{code}}）。", {
        code: snap.last_error_code ?? "unknown",
      });
  }
}

function renderMetricBlock(
  m: QuotaMetricEntry,
  displayMode: QuotaDisplayMode,
  nowSecs: number,
  key: string,
) {
  if (m.kind === "budget") {
    const usedPct = budgetUsedPercent(m);
    const remPct = usedPct !== null ? remainingPercent(usedPct) : null;
    const barWidth =
      usedPct === null
        ? 0
        : displayMode === "remaining_first"
          ? remPct ?? 0
          : usedPct;
    return (
      <div
        key={key}
        className="flex flex-col gap-1 rounded-md border border-border/70 bg-muted-surface/35 px-2.5 py-2"
      >
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <span className="font-medium text-foreground">
            {m.label}
            {m.period ? (
              <span className="ml-1.5 text-[10px] font-normal text-muted-foreground">
                {m.period}
              </span>
            ) : null}
          </span>
          <span className="tabular-nums text-[11px] text-muted-foreground">
            {m.display_value ? (
              <strong className="font-semibold text-foreground">{m.display_value}</strong>
            ) : null}
            {remPct !== null && usedPct !== null ? (
              <span className="ml-1.5">
                {displayMode === "remaining_first"
                  ? t("剩 {{rem}}% · 已用 {{used}}%", {
                      rem: remPct.toFixed(1),
                      used: usedPct.toFixed(1),
                    })
                  : t("已用 {{used}}% · 剩 {{rem}}%", {
                      used: usedPct.toFixed(1),
                      rem: remPct.toFixed(1),
                    })}
              </span>
            ) : null}
            {m.resets_at ? ` · ${resetCountdownText(m.resets_at, nowSecs)}` : ""}
          </span>
        </div>
        {usedPct !== null && (
          <div
            className="h-1.5 w-full overflow-hidden rounded-full bg-muted-surface"
            role="progressbar"
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={Math.round(barWidth)}
            aria-label={m.label}
          >
            <div
              className={`h-full rounded-full transition-all ${barFillClass(usedPct)}`}
              style={{ width: `${Math.max(barWidth > 0 ? 3 : 0, barWidth)}%` }}
            />
          </div>
        )}
      </div>
    );
  }

  if (m.kind === "info") {
    return (
      <div
        key={key}
        className="flex flex-wrap items-center justify-between gap-1.5 rounded-md border border-border/60 bg-muted-surface/30 px-2.5 py-1.5 text-[11px]"
      >
        <span className="text-muted-foreground">{m.label}</span>
        <span className="truncate font-medium text-foreground">
          {m.display_value ?? "-"}
        </span>
      </div>
    );
  }

  // Usage 计量卡块（Token / Credits / USD / Requests）
  return (
    <div
      key={key}
      className="flex flex-col gap-0.5 rounded-md border border-border/60 bg-muted-surface/40 px-2.5 py-1.5"
    >
      <div className="flex items-center justify-between gap-1.5 text-[10px] text-muted-foreground">
        <span className="truncate">{m.label}</span>
        {m.period ? <span className="shrink-0">{m.period}</span> : null}
      </div>
      <div className="truncate text-xs font-semibold tabular-nums text-foreground">
        {m.display_value ?? (m.used !== null && m.used !== undefined ? `${m.used} ${m.unit}` : "-")}
      </div>
    </div>
  );
}

export function QuotaCard({
  snapshot,
  nowSecs,
  showDeviceHeader,
  displayMode = "remaining_first",
  compactInactive = false,
  busy,
  canRemoteManage = false,
  onResetBreaker,
  onAuthorizeTier1,
  onInstallClaudeStatusline,
  onOpenClaudeGuide,
}: {
  snapshot: AgentQuotaSnapshot;
  nowSecs: number;
  showDeviceHeader: boolean;
  displayMode?: QuotaDisplayMode;
  compactInactive?: boolean;
  busy: boolean;
  canRemoteManage?: boolean;
  onResetBreaker: (provider: string) => void;
  onAuthorizeTier1?: (provider: "antigravity" | "codex") => void;
  onInstallClaudeStatusline?: () => void;
  onOpenClaudeGuide: () => void;
}) {
  const [confirmReset, setConfirmReset] = useState(false);

  const groupedWindows = groupWindowsByModelGroup(snapshot.windows);
  const metrics = snapshot.metrics ?? [];
  const groupedMetrics = groupMetricsByGroup(metrics);
  const activeModels = snapshot.active_models ?? [];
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

  const hasContent = groupedWindows.length > 0 || metrics.length > 0;
  const canInstallClaude =
    snapshot.agent_kind === "claude" &&
    snapshot.windows.length === 0 &&
    (snapshot.availability === "no_snapshot" ||
      snapshot.last_error_code === "claude_statusline_not_configured") &&
    (snapshot.is_local || canRemoteManage) &&
    Boolean(onInstallClaudeStatusline);

  const canAuthorizeAgy =
    snapshot.agent_kind === "antigravity" &&
    snapshot.availability === "not_authorized" &&
    (snapshot.is_local || canRemoteManage) &&
    Boolean(onAuthorizeTier1);

  const canAuthorizeCodex =
    snapshot.agent_kind === "codex" &&
    !snapshot.tier1_authorized &&
    (snapshot.availability === "no_snapshot" || snapshot.availability === "expired") &&
    (snapshot.is_local || canRemoteManage) &&
    Boolean(onAuthorizeTier1);

  // 淡化置后模式：对无有效数据的卡片渲染极简紧凑单行，不占大块空白且保留一键操作
  if (compactInactive && !hasContent && !is403 && !is429Active) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed border-border/80 bg-muted-surface/25 px-3 py-2 opacity-70 transition-opacity hover:opacity-100">
        <div className="flex min-w-0 items-center gap-2">
          <div className="flex size-6 shrink-0 items-center justify-center rounded-md border border-border/70 bg-muted-surface">
            <AgentIcon kind={snapshot.agent_kind} className="size-3.5" />
          </div>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="truncate text-xs font-medium text-foreground">
                {showDeviceHeader ? snapshot.device_name : snapshot.agent_name}
              </span>
              <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                {shortAvailabilityTag(snapshot)}
              </Badge>
            </div>
            <div className="truncate text-[10px] text-muted-foreground">
              {showDeviceHeader
                ? `${snapshot.agent_name} · ${platformLabel(snapshot.platform)}`
                : `${snapshot.device_name} · ${platformLabel(snapshot.platform)}`}
            </div>
          </div>
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {canInstallClaude && onInstallClaudeStatusline && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onPress={onInstallClaudeStatusline}
            >
              {t("一键配置")}
            </Button>
          )}
          {canAuthorizeAgy && onAuthorizeTier1 && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onPress={() => onAuthorizeTier1("antigravity")}
            >
              {t("授权探针")}
            </Button>
          )}
          {canAuthorizeCodex && onAuthorizeTier1 && (
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onPress={() => onAuthorizeTier1("codex")}
            >
              {t("启用 Codex 探针")}
            </Button>
          )}
        </div>
      </div>
    );
  }

  return (
    <Card className="flex flex-col">
      <CardHeader className="px-4 py-3 pb-2">
        <div className="flex flex-wrap items-start justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2.5">
            <div className="flex size-8 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface">
              <AgentIcon kind={snapshot.agent_kind} className="size-4" />
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-1.5">
                <CardTitle className="truncate text-sm">
                  {showDeviceHeader ? snapshot.device_name : snapshot.agent_name}
                </CardTitle>
                {snapshot.is_local && (
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {t("本机")}
                  </Badge>
                )}
              </div>
              <div className="mt-0.5 truncate text-[11px] text-muted-foreground">
                {showDeviceHeader
                  ? `${snapshot.agent_name} · ${platformLabel(snapshot.platform)}`
                  : `${snapshot.device_name} · ${platformLabel(snapshot.platform)}`}
                {snapshot.plan_summary ? ` · ${snapshot.plan_summary}` : ""}
              </div>
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-end gap-1">
            {snapshot.source_tier === "passive_file" ? (
              <Badge variant="secondary" className="gap-1 px-1.5 py-0 text-[10px]">
                <ShieldCheck className="size-3 text-emerald-500" aria-hidden="true" />
                {t("本机只读")}
              </Badge>
            ) : (
              <Badge variant="outline" className="gap-1 px-1.5 py-0 text-[10px]">
                <ShieldAlert className="size-3 text-amber-500" aria-hidden="true" />
                {t("官方 CLI")}
              </Badge>
            )}
            {snapshot.stale && (
              <Badge variant="warning" className="px-1.5 py-0 text-[10px]">
                {t("非实时")}
              </Badge>
            )}
          </div>
        </div>
      </CardHeader>

      <CardContent className="flex flex-1 flex-col gap-2.5 px-4 pb-3 pt-1">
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
                {t(
                  "已连续命中 {{hits}} 次限流，当前退避档位 {{tier}}，剩余 {{remain}} 后才允许再次手动探针。",
                  {
                    hits: snapshot.breaker_state.consecutive_hits,
                    tier: formatDurationLabel(snapshot.breaker_state.tier_secs),
                    remain: formatDurationLabel(
                      snapshot.breaker_state.retry_after - nowSecs,
                    ),
                  },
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
                    {t("手动解除退避")}
                  </Button>
                </div>
              )}
            </AlertDescription>
          </Alert>
        )}

        {groupedWindows.length > 0 && (
          <div className="flex flex-col gap-2.5">
            {groupedWindows.map((group) => (
              <div key={group.groupName ?? "__default"} className="flex flex-col gap-1.5">
                {group.groupName && (
                  <div className="text-[11px] font-medium text-muted-foreground">
                    {group.groupName}
                  </div>
                )}
                {group.windows.map((w, idx) => {
                  const usedPct = clampPercent(w.used_percent);
                  const remPct = remainingPercent(w.used_percent);
                  const barPct =
                    displayMode === "remaining_first" ? remPct : usedPct;
                  return (
                    <div
                      key={`${group.groupName ?? ""}:${w.minutes}:${idx}`}
                      className="flex flex-col gap-1"
                    >
                      <div className="flex flex-wrap items-baseline justify-between gap-2 text-xs">
                        <span className="font-medium text-foreground">
                          {windowDisplayName(w)}
                        </span>
                        <span className="tabular-nums text-[11px] text-muted-foreground">
                          {displayMode === "remaining_first" ? (
                            <>
                              <strong
                                className={`font-semibold ${primaryTextClass(usedPct)}`}
                              >
                                {t("剩余 {{pct}}%", { pct: remPct.toFixed(1) })}
                              </strong>
                              {" · "}
                              <span>
                                {t("已用 {{pct}}%", { pct: usedPct.toFixed(1) })}
                              </span>
                            </>
                          ) : (
                            <>
                              <strong
                                className={`font-semibold ${primaryTextClass(usedPct)}`}
                              >
                                {t("已用 {{pct}}%", { pct: usedPct.toFixed(1) })}
                              </strong>
                              {" · "}
                              <span>
                                {t("剩余 {{pct}}%", { pct: remPct.toFixed(1) })}
                              </span>
                            </>
                          )}
                          {" · "}
                          {resetCountdownText(w.resets_at, nowSecs)}
                        </span>
                      </div>
                      <div
                        className="h-2 w-full overflow-hidden rounded-full bg-muted-surface"
                        role="progressbar"
                        aria-valuemin={0}
                        aria-valuemax={100}
                        aria-valuenow={Math.round(barPct)}
                        aria-label={windowDisplayName(w)}
                      >
                        <div
                          className={`h-full rounded-full transition-all ${barFillClass(usedPct)}`}
                          style={{
                            width: `${Math.max(barPct > 0 ? 3 : 0, barPct)}%`,
                          }}
                        />
                      </div>
                    </div>
                  );
                })}
              </div>
            ))}
          </div>
        )}

        {groupedMetrics.length > 0 && (
          <div className="flex flex-col gap-2">
            {groupedMetrics.map((gm) => {
              const budgetOrInfo = gm.metrics.filter((m) => m.kind !== "usage");
              const usageOnly = gm.metrics.filter((m) => m.kind === "usage");
              return (
                <div
                  key={gm.groupName ?? "__metrics_default"}
                  className="flex flex-col gap-1.5"
                >
                  {gm.groupName && (
                    <div className="text-[11px] font-medium text-muted-foreground">
                      {gm.groupName}
                    </div>
                  )}
                  {budgetOrInfo.map((m, idx) =>
                    renderMetricBlock(
                      m,
                      displayMode,
                      nowSecs,
                      `bi:${gm.groupName ?? ""}:${m.label}:${idx}`,
                    ),
                  )}
                  {usageOnly.length > 0 && (
                    <div
                      className={
                        usageOnly.length >= 2
                          ? "grid grid-cols-1 gap-1.5 sm:grid-cols-2"
                          : "flex flex-col gap-1.5"
                      }
                    >
                      {usageOnly.map((m, idx) =>
                        renderMetricBlock(
                          m,
                          displayMode,
                          nowSecs,
                          `u:${gm.groupName ?? ""}:${m.label}:${idx}`,
                        ),
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}

        {!hasContent && notice && (
          <div className="rounded-lg border border-dashed border-border bg-muted-surface/40 p-2.5 text-xs leading-relaxed text-muted-foreground">
            <p>{notice}</p>
            {snapshot.agent_kind === "claude" &&
              snapshot.availability === "no_snapshot" && (
                <div className="mt-2 flex flex-wrap gap-2">
                  {(snapshot.is_local || canRemoteManage) && onInstallClaudeStatusline && (
                    <Button
                      type="button"
                      size="sm"
                      variant="default"
                      disabled={busy}
                      onPress={onInstallClaudeStatusline}
                    >
                      {t("一键无损配置配额采集")}
                    </Button>
                  )}
                  <Button
                    type="button"
                    size="sm"
                    variant="outline"
                    onPress={onOpenClaudeGuide}
                  >
                    {t("查看 Claude Code 配置指引")}
                  </Button>
                </div>
              )}
            {canAuthorizeAgy && onAuthorizeTier1 && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="mt-2"
                disabled={busy}
                onPress={() => onAuthorizeTier1("antigravity")}
              >
                {snapshot.is_local
                  ? t("授权并立即探测 Antigravity")
                  : t("授权此远端设备探针")}
              </Button>
            )}
            {canAuthorizeCodex && onAuthorizeTier1 && (
              <Button
                type="button"
                size="sm"
                variant="outline"
                className="mt-2"
                disabled={busy}
                onPress={() => onAuthorizeTier1("codex")}
              >
                {t("启用 Codex 官方 CLI 探针")}
              </Button>
            )}
          </div>
        )}

        {hasContent && canInstallClaude && onInstallClaudeStatusline && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-dashed border-border/80 bg-muted-surface/30 px-2.5 py-1.5 text-[11px] text-muted-foreground">
            <span>{t("尚未产生交互式 5h / 7d 窗口快照，可无损挂载 statusLine 补齐")}</span>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onPress={onInstallClaudeStatusline}
            >
              {t("一键配置")}
            </Button>
          </div>
        )}

        {activeModels.length > 0 && (
          <div className="flex flex-wrap items-center gap-1 pt-0.5">
            {activeModels.slice(0, 4).map((m) => (
              <span
                key={m}
                className="max-w-[180px] truncate rounded bg-muted-surface px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                title={m}
              >
                {m}
              </span>
            ))}
            {activeModels.length > 4 && (
              <span className="text-[10px] text-muted-foreground">
                +{activeModels.length - 4}
              </span>
            )}
          </div>
        )}

        <div className="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-border/60 pt-2 text-[11px] text-muted-foreground">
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
