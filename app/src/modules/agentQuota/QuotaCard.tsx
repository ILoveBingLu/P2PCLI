import { useState } from "react";
import {
  AlertTriangle,
  ChevronDown,
  ChevronUp,
  Clock,
  Laptop,
  ShieldAlert,
  ShieldCheck,
  Star,
  Unlock,
} from "lucide-react";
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
  classifySnapshotTier,
  deduplicateActiveModels,
  groupMetricsByGroup,
  groupWindowsByModelGroup,
  isSnapshotBreakerActive,
  partitionCardMetrics,
  quotaBarSeverity,
  remainingPercent,
  summarizeDurationParts,
  windowGroupIsUntouched,
  type QuotaDisplayMode,
  type QuotaViewMode,
} from "./quotaHelpers";

export type QuotaCardDensity = "hero" | "compact" | "archive" | "inactive";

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

function formatShortAge(secs: number): string {
  const parts = summarizeDurationParts(secs);
  switch (parts.unit) {
    case "seconds":
      return t("刚刚");
    case "minutes":
      return t("{{value}} 分钟前", { value: parts.primary });
    case "hours":
      return t("{{value}} 小时前", { value: parts.primary });
    case "days":
      return t("{{value}} 天前", { value: parts.primary });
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

function resetCountdownText(
  resetsAt: number | null | undefined,
  usedPct: number,
  nowSecs: number,
): string {
  if (!resetsAt) {
    return usedPct <= 0 ? t("未消耗") : t("重置时间未写明");
  }
  if (resetsAt <= nowSecs) return t("已到达重置时间");
  return t("{{duration}} 后重置", {
    duration: formatDurationLabel(resetsAt - nowSecs),
  });
}

function freshnessText(
  snapshot: AgentQuotaSnapshot,
  nowSecs: number,
): string {
  if (!snapshot.collected_at) return t("暂无记录");
  const diff = Math.max(0, nowSecs - snapshot.collected_at);
  const isLiveProbe =
    snapshot.source_tier === "official_cli" || snapshot.windows.length > 0;
  if (diff < 60) {
    return isLiveProbe ? t("刚刚刷新") : t("刚刚活跃");
  }
  const dur = formatShortAge(diff);
  return isLiveProbe
    ? t("{{age}}刷新", { age: dur })
    : t("最近活跃 {{age}}", { age: dur });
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

function summarizeSnapshotHeadline(
  snap: AgentQuotaSnapshot,
  displayMode: QuotaDisplayMode,
): string {
  if (snap.windows.length > 0) {
    const first = snap.windows[0];
    const used = clampPercent(first.used_percent);
    const rem = remainingPercent(first.used_percent);
    return displayMode === "remaining_first"
      ? t("{{win}} 剩 {{rem}}%", { win: windowDisplayName(first), rem: rem.toFixed(1) })
      : t("{{win}} 已用 {{used}}%", { win: windowDisplayName(first), used: used.toFixed(1) });
  }
  const metrics = snap.metrics ?? [];
  const { primary } = partitionCardMetrics(metrics, 1);
  if (primary.length > 0) {
    const m = primary[0];
    const val =
      m.display_value ??
      (m.used !== null && m.used !== undefined ? `${m.used} ${m.unit}` : "-");
    return `${m.label}：${val}`;
  }
  return snap.plan_summary ?? shortAvailabilityTag(snap);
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
        className="flex flex-col gap-1.5 rounded-lg border border-border/70 bg-muted-surface/35 px-3 py-2"
      >
        <div className="flex flex-wrap items-baseline justify-between gap-2">
          <span className="text-xs font-medium text-foreground">
            {m.label}
            {m.period ? (
              <span className="ml-1.5 text-[10px] font-normal text-muted-foreground">
                {m.period}
              </span>
            ) : null}
          </span>
          <span className="flex flex-wrap items-baseline gap-1.5 tabular-nums">
            {remPct !== null && usedPct !== null ? (
              displayMode === "remaining_first" ? (
                <>
                  <strong className={`text-sm font-bold ${primaryTextClass(usedPct)}`}>
                    {remPct.toFixed(1)}%
                  </strong>
                  <span className="text-[11px] text-muted-foreground">
                    {t("剩")} · {t("已用 {{pct}}%", { pct: usedPct.toFixed(1) })}
                  </span>
                </>
              ) : (
                <>
                  <strong className={`text-sm font-bold ${primaryTextClass(usedPct)}`}>
                    {usedPct.toFixed(1)}%
                  </strong>
                  <span className="text-[11px] text-muted-foreground">
                    {t("已用")} · {t("剩 {{pct}}%", { pct: remPct.toFixed(1) })}
                  </span>
                </>
              )
            ) : null}
            {m.display_value ? (
              <span className="text-[11px] font-medium text-foreground">
                {m.display_value}
              </span>
            ) : null}
            {m.resets_at ? (
              <span className="text-[11px] text-muted-foreground">
                · {resetCountdownText(m.resets_at, usedPct ?? 0, nowSecs)}
              </span>
            ) : null}
          </span>
        </div>
        {usedPct !== null && (
          <div
            className="h-2 w-full overflow-hidden rounded-full bg-muted-surface"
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
        className="flex flex-wrap items-center justify-between gap-1.5 rounded-md border border-border/60 bg-muted-surface/30 px-2.5 py-1 text-[11px]"
      >
        <span className="text-muted-foreground">{m.label}</span>
        <span className="truncate font-medium text-foreground">
          {m.display_value ?? "-"}
        </span>
      </div>
    );
  }

  return (
    <div
      key={key}
      className="flex flex-col gap-0.5 rounded-md border border-border/60 bg-muted-surface/35 px-2.5 py-1.5"
    >
      <div className="flex items-center justify-between gap-1.5 text-[10px] text-muted-foreground">
        <span className="truncate">{m.label}</span>
        {m.period ? <span className="shrink-0">{m.period}</span> : null}
      </div>
      <div className="truncate text-xs font-semibold tabular-nums text-foreground">
        {m.display_value ??
          (m.used !== null && m.used !== undefined ? `${m.used} ${m.unit}` : "-")}
      </div>
    </div>
  );
}

export function QuotaCard({
  snapshot,
  nowSecs,
  contextMode = "overview",
  displayMode = "remaining_first",
  density = "hero",
  isPinned = false,
  onTogglePin,
  busy,
  canRemoteManage = false,
  onResetBreaker,
  onAuthorizeTier1,
  onInstallClaudeStatusline,
  onOpenClaudeGuide,
}: {
  snapshot: AgentQuotaSnapshot;
  nowSecs: number;
  contextMode?: QuotaViewMode;
  displayMode?: QuotaDisplayMode;
  density?: QuotaCardDensity;
  isPinned?: boolean;
  onTogglePin?: () => void;
  busy: boolean;
  canRemoteManage?: boolean;
  onResetBreaker: (provider: string) => void;
  onAuthorizeTier1?: (provider: "antigravity" | "codex") => void;
  onInstallClaudeStatusline?: () => void;
  onOpenClaudeGuide: () => void;
}) {
  const [confirmReset, setConfirmReset] = useState(false);
  const [detailsExpanded, setDetailsExpanded] = useState(false);
  const [archiveExpanded, setArchiveExpanded] = useState(false);

  const groupedWindows = groupWindowsByModelGroup(snapshot.windows);
  const metrics = snapshot.metrics ?? [];
  const tier = classifySnapshotTier(snapshot, nowSecs);
  const notice = availabilityNotice(snapshot);
  const exactCollectedTime = snapshot.collected_at
    ? new Date(snapshot.collected_at * 1000).toLocaleString()
    : undefined;

  const is403 = snapshot.breaker_state.kind === "tripped403";
  const is429Active =
    snapshot.breaker_state.kind === "backoff429" &&
    snapshot.breaker_state.retry_after > nowSecs;
  const breakerActive = isSnapshotBreakerActive(snapshot, nowSecs);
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

  const primaryTitle =
    contextMode === "agent" ? snapshot.device_name : snapshot.agent_name;

  const pinButton = onTogglePin ? (
    <button
      type="button"
      onClick={onTogglePin}
      aria-label={isPinned ? t("取消置顶") : t("置顶到最前")}
      title={isPinned ? t("取消置顶") : t("置顶到最前")}
      className={`inline-flex size-6 shrink-0 items-center justify-center rounded-md border transition-colors ${
        isPinned
          ? "border-amber-400/70 bg-amber-500/15 text-amber-500 hover:bg-amber-500/25"
          : "border-transparent text-muted-foreground/60 hover:border-border hover:bg-muted-surface hover:text-foreground"
      }`}
    >
      <Star
        className={`size-3.5 ${isPinned ? "fill-current" : ""}`}
        aria-hidden="true"
      />
    </button>
  ) : null;

  // 1. 极简无数据 / 待配置行（inactive 模式）
  if (density === "inactive" && !hasContent && !breakerActive) {
    return (
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-dashed border-border/80 bg-muted-surface/20 px-3 py-2 opacity-80 transition-opacity hover:opacity-100">
        <div className="flex min-w-0 items-center gap-2">
          <div className="flex size-6 shrink-0 items-center justify-center rounded-md border border-border/70 bg-muted-surface">
            <AgentIcon kind={snapshot.agent_kind} className="size-3.5" />
          </div>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="truncate text-xs font-medium text-foreground">
                {primaryTitle}
              </span>
              {contextMode === "overview" && (
                <span className="truncate rounded bg-muted-surface px-1.5 py-0.5 text-[10px] text-muted-foreground">
                  {snapshot.device_name}
                </span>
              )}
              <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                {shortAvailabilityTag(snapshot)}
              </Badge>
            </div>
          </div>
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {canInstallClaude && onInstallClaudeStatusline && (
            <Button
              type="button"
              size="xs"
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
              size="xs"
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
              size="xs"
              variant="outline"
              disabled={busy}
              onPress={() => onAuthorizeTier1("codex")}
            >
              {t("启用 Codex 探针")}
            </Button>
          )}
          {pinButton}
        </div>
      </div>
    );
  }

  // 2. 紧凑历史归档行（超过 7 天未活跃项，默认 1 行紧凑，点击可就地展开详情）
  if (density === "archive" && !archiveExpanded && !breakerActive) {
    const headline = summarizeSnapshotHeadline(snapshot, displayMode);
    const ageLabel = snapshot.collected_at
      ? formatShortAge(Math.max(0, nowSecs - snapshot.collected_at))
      : t("无时间记录");
    return (
      <div className="flex items-center justify-between gap-2.5 rounded-lg border border-border/75 bg-card/70 px-3 py-2 transition-colors hover:bg-card">
        <div className="flex min-w-0 flex-1 items-center gap-2.5">
          <div className="flex size-7 shrink-0 items-center justify-center rounded-md border border-border/70 bg-muted-surface/70">
            <AgentIcon kind={snapshot.agent_kind} className="size-3.5 opacity-80" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="truncate text-xs font-semibold text-foreground">
                {primaryTitle}
              </span>
              {contextMode === "overview" && (
                <span className="inline-flex max-w-[140px] items-center gap-1 truncate rounded bg-muted-surface px-1.5 py-0.5 text-[10px] text-muted-foreground">
                  {snapshot.device_name}
                </span>
              )}
              <span
                className="shrink-0 text-[10px] text-muted-foreground"
                title={exactCollectedTime}
              >
                {ageLabel}
              </span>
            </div>
            <div className="mt-0.5 truncate text-[11px] tabular-nums text-muted-foreground">
              {headline}
            </div>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {canInstallClaude && onInstallClaudeStatusline && (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              disabled={busy}
              onPress={onInstallClaudeStatusline}
            >
              {t("配钩子")}
            </Button>
          )}
          <Button
            type="button"
            size="xs"
            variant="ghost"
            onPress={() => setArchiveExpanded(true)}
          >
            {t("详情")}
            <ChevronDown className="ml-0.5 size-3" />
          </Button>
          {pinButton}
        </div>
      </div>
    );
  }

  // 3. 实时配额卡（hero）与近期活跃紧凑卡（compact / 展开后的归档卡）
  const shouldCompactMetrics =
    groupedWindows.length === 0 && !detailsExpanded && metrics.length > 2;
  const { primary: primaryMetrics, extra: extraMetrics } = shouldCompactMetrics
    ? partitionCardMetrics(metrics, 2)
    : { primary: metrics, extra: [] };
  const visibleMetrics = detailsExpanded ? metrics : primaryMetrics;
  const groupedVisibleMetrics = groupMetricsByGroup(visibleMetrics);
  const dedupedModels = deduplicateActiveModels(
    snapshot.active_models ?? [],
    visibleMetrics,
  );
  const isFreshLive =
    tier === "live_quota" &&
    !snapshot.stale &&
    snapshot.collected_at != null &&
    nowSecs - snapshot.collected_at <= 3600;

  return (
    <Card
      className={`flex flex-col ${
        isPinned
          ? "border-amber-400/60 shadow-xs"
          : tier === "live_quota"
            ? "border-border shadow-xs"
            : "border-border/80"
      }`}
    >
      <CardHeader className="px-3.5 pb-1.5 pt-3">
        <div className="flex items-start justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <div className="flex size-7 shrink-0 items-center justify-center rounded-lg border border-border bg-muted-surface">
              <AgentIcon kind={snapshot.agent_kind} className="size-4" />
            </div>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-1.5">
                <CardTitle className="truncate text-sm font-semibold">
                  {primaryTitle}
                </CardTitle>
                {contextMode === "overview" && (
                  <Badge
                    variant="secondary"
                    className="max-w-[165px] gap-1 truncate px-1.5 py-0 text-[10px] font-medium"
                  >
                    <Laptop className="size-2.5 shrink-0 opacity-75" aria-hidden="true" />
                    <span className="truncate">{snapshot.device_name}</span>
                  </Badge>
                )}
                {snapshot.is_local && (
                  <Badge variant="outline" className="px-1.5 py-0 text-[10px]">
                    {t("本机")}
                  </Badge>
                )}
                {isPinned && (
                  <Badge variant="warning" className="px-1.5 py-0 text-[10px]">
                    {t("已置顶")}
                  </Badge>
                )}
              </div>
              {snapshot.plan_summary && (
                <div className="mt-0.5 truncate text-[11px] text-muted-foreground">
                  {contextMode === "agent"
                    ? `${platformLabel(snapshot.platform)} · ${snapshot.plan_summary}`
                    : snapshot.plan_summary}
                </div>
              )}
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-1">
            {isFreshLive ? (
              <span
                className="inline-flex items-center gap-1 rounded-full bg-emerald-500/10 px-2 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400"
                title={exactCollectedTime}
              >
                <span className="size-1.5 rounded-full bg-emerald-500" aria-hidden="true" />
                {freshnessText(snapshot, nowSecs)}
              </span>
            ) : snapshot.collected_at ? (
              <span
                className="inline-flex items-center gap-1 text-[10px] text-muted-foreground"
                title={exactCollectedTime}
              >
                <Clock className="size-3" aria-hidden="true" />
                {freshnessText(snapshot, nowSecs)}
              </span>
            ) : null}
            {density === "archive" && archiveExpanded && (
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onPress={() => setArchiveExpanded(false)}
              >
                {t("收起")}
                <ChevronUp className="ml-0.5 size-3" />
              </Button>
            )}
            {pinButton}
          </div>
        </div>
      </CardHeader>

      <CardContent className="flex flex-1 flex-col gap-2 px-3.5 pb-3 pt-1">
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
            {groupedWindows.map((group) => {
              const untouched =
                groupedWindows.length > 1 && windowGroupIsUntouched(group.windows);

              if (untouched) {
                return (
                  <div
                    key={group.groupName ?? "__default"}
                    className="rounded-lg border border-border/60 bg-muted-surface/25 px-2.5 py-2"
                  >
                    <div className="mb-1.5 flex items-center justify-between gap-2">
                      {group.groupName && (
                        <span className="text-[11px] font-medium text-muted-foreground">
                          {group.groupName}
                        </span>
                      )}
                      <span className="text-[10px] text-muted-foreground">
                        {t("未消耗")}
                      </span>
                    </div>
                    <div className="grid grid-cols-2 gap-2">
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
                            <div className="flex items-baseline justify-between gap-1 text-[11px]">
                              <span className="truncate text-muted-foreground">
                                {windowDisplayName(w)}
                              </span>
                              <span className="shrink-0 font-semibold tabular-nums text-emerald-600 dark:text-emerald-400">
                                {displayMode === "remaining_first"
                                  ? t("剩 {{pct}}%", { pct: remPct.toFixed(0) })
                                  : t("已用 {{pct}}%", { pct: usedPct.toFixed(0) })}
                              </span>
                            </div>
                            <div
                              className="h-1.5 w-full overflow-hidden rounded-full bg-muted-surface"
                              role="progressbar"
                              aria-valuemin={0}
                              aria-valuemax={100}
                              aria-valuenow={Math.round(barPct)}
                              aria-label={windowDisplayName(w)}
                            >
                              <div
                                className={`h-full rounded-full ${barFillClass(usedPct)}`}
                                style={{
                                  width: `${Math.max(barPct > 0 ? 3 : 0, barPct)}%`,
                                }}
                              />
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                );
              }

              return (
                <div
                  key={group.groupName ?? "__default"}
                  className="flex flex-col gap-2"
                >
                  {group.groupName && (
                    <div className="text-[11px] font-semibold text-foreground/80">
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
                        <div className="flex flex-wrap items-baseline justify-between gap-2">
                          <div className="flex flex-wrap items-baseline gap-1.5">
                            <span className="text-xs font-medium text-foreground">
                              {windowDisplayName(w)}
                            </span>
                            <span className="text-[11px] text-muted-foreground">
                              · {resetCountdownText(w.resets_at, usedPct, nowSecs)}
                            </span>
                          </div>
                          <div className="flex items-baseline gap-1.5 tabular-nums">
                            {displayMode === "remaining_first" ? (
                              <>
                                <strong
                                  className={`text-sm font-bold ${primaryTextClass(usedPct)}`}
                                >
                                  {t("剩余 {{pct}}%", { pct: remPct.toFixed(1) })}
                                </strong>
                                <span className="text-[11px] text-muted-foreground">
                                  ({t("已用 {{pct}}%", { pct: usedPct.toFixed(1) })})
                                </span>
                              </>
                            ) : (
                              <>
                                <strong
                                  className={`text-sm font-bold ${primaryTextClass(usedPct)}`}
                                >
                                  {t("已用 {{pct}}%", { pct: usedPct.toFixed(1) })}
                                </strong>
                                <span className="text-[11px] text-muted-foreground">
                                  ({t("剩余 {{pct}}%", { pct: remPct.toFixed(1) })})
                                </span>
                              </>
                            )}
                          </div>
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
              );
            })}
          </div>
        )}

        {groupedVisibleMetrics.length > 0 && (
          <div className="flex flex-col gap-1.5">
            {groupedVisibleMetrics.map((gm) => {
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

            {(extraMetrics.length > 0 || (detailsExpanded && metrics.length > 2)) && (
              <div className="flex justify-start">
                <Button
                  type="button"
                  size="xs"
                  variant="ghost"
                  className="h-6 px-1.5 text-[11px] text-muted-foreground"
                  onPress={() => setDetailsExpanded((v) => !v)}
                >
                  {detailsExpanded
                    ? t("收起明细")
                    : t("展开全部 {{count}} 项明细", { count: metrics.length })}
                  {detailsExpanded ? (
                    <ChevronUp className="ml-0.5 size-3" />
                  ) : (
                    <ChevronDown className="ml-0.5 size-3" />
                  )}
                </Button>
              </div>
            )}
          </div>
        )}

        {!hasContent && notice && (
          <div className="rounded-lg border border-dashed border-border bg-muted-surface/40 p-2.5 text-xs leading-relaxed text-muted-foreground">
            <p>{notice}</p>
            {snapshot.agent_kind === "claude" &&
              snapshot.availability === "no_snapshot" && (
                <div className="mt-2 flex flex-wrap gap-2">
                  {(snapshot.is_local || canRemoteManage) &&
                    onInstallClaudeStatusline && (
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

        {dedupedModels.length > 0 && (
          <div className="flex flex-wrap items-center gap-1">
            {dedupedModels.slice(0, 3).map((m) => (
              <span
                key={m}
                className="max-w-[175px] truncate rounded bg-muted-surface px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                title={m}
              >
                {m}
              </span>
            ))}
            {dedupedModels.length > 3 && (
              <span
                className="text-[10px] text-muted-foreground"
                title={dedupedModels.slice(3).join(", ")}
              >
                +{dedupedModels.length - 3}
              </span>
            )}
          </div>
        )}

        <div className="mt-auto flex flex-wrap items-center justify-between gap-2 border-t border-border/50 pt-1.5 text-[11px] text-muted-foreground">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1" title={exactCollectedTime}>
              {snapshot.source_tier === "passive_file" ? (
                <>
                  <ShieldCheck className="size-3 text-emerald-500" aria-hidden="true" />
                  {t("本机只读")}
                </>
              ) : (
                <>
                  <ShieldAlert className="size-3 text-amber-500" aria-hidden="true" />
                  {t("官方 CLI")}
                </>
              )}
            </span>
            {cooldownRemaining !== null && (
              <span className="rounded bg-muted-surface px-1.5 py-0.5 text-[10px] tabular-nums">
                {t("冷却 {{duration}}", {
                  duration: formatDurationLabel(cooldownRemaining),
                })}
              </span>
            )}
          </div>

          {hasContent && canInstallClaude && onInstallClaudeStatusline && (
            <Button
              type="button"
              size="xs"
              variant="outline"
              disabled={busy}
              onPress={onInstallClaudeStatusline}
            >
              {t("补齐 5h/7d 窗口")}
            </Button>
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
