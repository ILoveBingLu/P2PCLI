import { Badge, cn } from "@p2pcli/plugin-ui";
import { isBreakerActive } from "../quota/guard.ts";
import type { AgentQuotaSnapshot, QuotaWindowEntry } from "../quota/types.ts";
import {
  availabilityNotice,
  availabilityTag,
  clampPercent,
  formatDuration,
  freshnessText,
  groupWindowsByModelGroup,
  quotaBarSeverity,
  remainingPercent,
  resetText,
  sourceTierText,
  windowDisplayName,
} from "../quota/view.ts";

const BAR = { normal: "bg-emerald-500", warn: "bg-amber-500", high: "bg-destructive" } as const;
const TEXT = {
  normal: "text-emerald-600 dark:text-emerald-400",
  warn: "text-amber-600 dark:text-amber-400",
  high: "text-destructive",
} as const;

function WindowBar({ w, now }: { w: QuotaWindowEntry; now: number }) {
  const used = clampPercent(w.used_percent);
  const sev = quotaBarSeverity(used);
  return (
    <div className="flex flex-col gap-1">
      <div className="flex items-baseline justify-between gap-2 text-xs">
        <span className="text-muted-foreground">{windowDisplayName(w)}</span>
        <span>
          <span className={cn("font-medium tabular-nums", TEXT[sev])}>已用 {used.toFixed(1)}%</span>
          <span className="text-muted-foreground"> · 剩 {remainingPercent(used).toFixed(1)}%</span>
        </span>
      </div>
      <div
        className="h-1.5 w-full overflow-hidden rounded-full bg-muted"
        role="progressbar"
        aria-valuenow={used}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-label={`${windowDisplayName(w)} 已用 ${used}%`}
      >
        <div className={cn("h-full rounded-full", BAR[sev])} style={{ width: `${used}%` }} />
      </div>
      <span className="text-[11px] text-muted-foreground">{resetText(w, now)}</span>
    </div>
  );
}

function BreakerLine({ s, now }: { s: AgentQuotaSnapshot; now: number }) {
  const b = s.breaker_state;
  if (!isBreakerActive(b, now)) return null;
  const text = b.kind === "tripped403"
    ? "官方服务返回了 403 / 违反条款，已停止查询，要你手动解除。"
    : b.kind === "backoff429"
      ? `被限流（429），第 ${b.consecutive_hits} 次，${formatDuration(b.retry_after - now)}后才能再查。`
      : "";
  return <p className="text-xs text-destructive">{text}</p>;
}

/** 一台设备上一个 AI 工具的额度卡片 */
export function QuotaCard({ snapshot: s, now, showDevice }: { snapshot: AgentQuotaSnapshot; now: number; showDevice?: boolean }) {
  const notice = availabilityNotice(s);
  const groups = groupWindowsByModelGroup(s.windows);
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-border bg-card p-3">
      <div className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <div className="truncate font-medium">{s.agent_name}</div>
          {showDevice && <div className="truncate text-xs text-muted-foreground">{s.device_name}</div>}
        </div>
        <div className="flex shrink-0 flex-wrap justify-end gap-1">
          <Badge variant="outline">{sourceTierText(s)}</Badge>
          <Badge variant={s.availability === "ok" ? (s.stale ? "warning" : "success") : s.availability === "breaker_tripped" ? "destructive" : "secondary"}>
            {s.availability === "ok" && s.stale ? "不新鲜" : availabilityTag(s)}
          </Badge>
        </div>
      </div>

      {groups.map((g) => (
        <div key={g.groupName ?? ""} className="flex flex-col gap-2">
          {g.groupName && <div className="text-xs font-medium text-muted-foreground">{g.groupName}</div>}
          {g.windows.map((w, i) => <WindowBar key={`${w.minutes}-${i}`} w={w} now={now} />)}
        </div>
      ))}

      {s.plan_summary && <p className="text-xs text-muted-foreground">{s.plan_summary}</p>}
      {s.active_models.length > 0 && (
        <p className="truncate text-xs text-muted-foreground" title={s.active_models.join("、")}>
          模型：{s.active_models.join("、")}
        </p>
      )}
      <BreakerLine s={s} now={now} />
      {notice && <p className="text-xs text-muted-foreground">{notice}</p>}

      <div className="flex flex-wrap gap-x-3 text-[11px] text-muted-foreground">
        <span>{freshnessText(s, now)}</span>
        {s.stale && s.availability === "ok" && <span>数据可能已经变了</span>}
        {s.cooldown_until != null && s.cooldown_until > now && <span>冷却中，{formatDuration(s.cooldown_until - now)}后可再查</span>}
      </div>
    </div>
  );
}
