// 卡片展示用的纯函数：百分比、颜色档、倒计时、状态说明、排序。
// 照 canary app/src/modules/agentQuota/quotaHelpers.ts、QuotaCard.tsx 搬了用得到的部分。

import { isBreakerActive } from "./guard.ts";
import type { AgentQuotaSnapshot, QuotaWindowEntry } from "./types.ts";

export type QuotaSeverity = "normal" | "warn" | "high";

export function clampPercent(usedPercent: number): number {
  if (!Number.isFinite(usedPercent)) return 0;
  return Math.max(0, Math.min(100, Math.round(usedPercent * 10) / 10));
}

export function remainingPercent(usedPercent: number): number {
  return clampPercent(100 - clampPercent(usedPercent));
}

/** 用到 75% 发黄，90% 发红 */
export function quotaBarSeverity(usedPercent: number): QuotaSeverity {
  if (!Number.isFinite(usedPercent)) return "normal";
  if (usedPercent >= 90) return "high";
  if (usedPercent >= 75) return "warn";
  return "normal";
}

export function snapshotKey(s: Pick<AgentQuotaSnapshot, "endpoint_id" | "agent_kind">): string {
  return `${s.endpoint_id}:${s.agent_kind}`;
}

/** 有没有没过期的窗口 */
export function hasActiveWindows(s: AgentQuotaSnapshot, now: number): boolean {
  if (s.availability === "expired" || s.windows.length === 0) return false;
  return s.windows.some((w) => w.resets_at == null || w.resets_at > now);
}

/** 卡片上值得一看的：有额度数据，或者在熔断 */
export function isMeaningful(s: AgentQuotaSnapshot, now: number): boolean {
  return hasActiveWindows(s, now) || isBreakerActive(s.breaker_state, now);
}

export function snapshotMaxUsedPercent(s: AgentQuotaSnapshot): number {
  let peak = -1;
  for (const w of s.windows) peak = Math.max(peak, clampPercent(w.used_percent));
  return peak;
}

/** 用户点一下就能变有数据的（配钩子、授权探针、登录） */
function isActionable(s: AgentQuotaSnapshot): boolean {
  return ["no_snapshot", "not_authorized", "needs_login", "expired"].includes(s.availability);
}

/**
 * 排序：熔断告警最前 → 有额度数据的（新鲜的在前、用得多的在前、采集时间新的在前）
 * → 没数据但能处理的 → 其余；同档本机在前，再按设备名、工具名。不写死品牌顺序。
 */
export function compareSnapshots(a: AgentQuotaSnapshot, b: AgentQuotaSnapshot, now: number): number {
  const brkA = isBreakerActive(a.breaker_state, now);
  const brkB = isBreakerActive(b.breaker_state, now);
  if (brkA !== brkB) return brkA ? -1 : 1;

  const liveA = hasActiveWindows(a, now);
  const liveB = hasActiveWindows(b, now);
  if (liveA !== liveB) return liveA ? -1 : 1;

  if (liveA) {
    if (a.stale !== b.stale) return a.stale ? 1 : -1;
    const pa = snapshotMaxUsedPercent(a);
    const pb = snapshotMaxUsedPercent(b);
    if (pa !== pb) return pb - pa;
    const ca = a.collected_at ?? 0;
    const cb = b.collected_at ?? 0;
    if (ca !== cb) return cb - ca;
  } else {
    const actA = isActionable(a);
    const actB = isActionable(b);
    if (actA !== actB) return actA ? -1 : 1;
  }

  if (a.is_local !== b.is_local) return a.is_local ? -1 : 1;
  const dev = a.device_name.localeCompare(b.device_name);
  if (dev !== 0) return dev;
  return a.agent_kind.localeCompare(b.agent_kind);
}

/** 窗口按模型分组；有消耗的组排在完全没动过（0% 且没有重置时间）的组前面 */
export function groupWindowsByModelGroup(windows: QuotaWindowEntry[]): { groupName: string | null; windows: QuotaWindowEntry[] }[] {
  const out: { groupName: string | null; windows: QuotaWindowEntry[] }[] = [];
  for (const w of windows) {
    const g = w.group ?? null;
    const existing = out.find((e) => e.groupName === g);
    if (existing) existing.windows.push(w);
    else out.push({ groupName: g, windows: [w] });
  }
  out.sort((a, b) => {
    const ua = windowGroupIsUntouched(a.windows);
    const ub = windowGroupIsUntouched(b.windows);
    if (ua !== ub) return ua ? 1 : -1;
    const ma = Math.max(...a.windows.map((w) => clampPercent(w.used_percent)), 0);
    const mb = Math.max(...b.windows.map((w) => clampPercent(w.used_percent)), 0);
    return mb - ma;
  });
  return out;
}

export function windowGroupIsUntouched(windows: QuotaWindowEntry[]): boolean {
  return windows.length > 0 && windows.every((w) => clampPercent(w.used_percent) === 0 && w.resets_at == null);
}

// ── 文字 ────────────────────────────────────────────────────

/** 秒数换成“3 小时 20 分”这种 */
export function formatDuration(secs: number): string {
  const s = Math.max(0, Math.floor(secs));
  if (s < 60) return `${s} 秒`;
  const mins = Math.floor(s / 60);
  if (mins < 60) return `${mins} 分钟`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return mins % 60 ? `${hours} 小时 ${mins % 60} 分` : `${hours} 小时`;
  const days = Math.floor(hours / 24);
  return hours % 24 ? `${days} 天 ${hours % 24} 小时` : `${days} 天`;
}

export function windowDisplayName(w: QuotaWindowEntry): string {
  if (w.label) return w.label;
  if (w.minutes % 1440 === 0) return `${w.minutes / 1440} 天`;
  if (w.minutes % 60 === 0) return `${w.minutes / 60} 小时`;
  return `${w.minutes} 分钟`;
}

export function resetText(w: QuotaWindowEntry, now: number): string {
  if (w.resets_at == null) return clampPercent(w.used_percent) <= 0 ? "未消耗" : "没写重置时间";
  if (w.resets_at <= now) return "已到重置时间";
  return `${formatDuration(w.resets_at - now)}后重置`;
}

export function freshnessText(s: AgentQuotaSnapshot, now: number): string {
  if (!s.collected_at) return "没有记录";
  const diff = Math.max(0, now - s.collected_at);
  if (diff < 60) return "刚刚更新";
  return `${formatDuration(diff)}前更新`;
}

export function sourceTierText(s: AgentQuotaSnapshot): string {
  return s.source_tier === "official_cli" ? "官方 CLI" : "本机文件";
}

export function availabilityTag(s: AgentQuotaSnapshot): string {
  switch (s.availability) {
    case "ok":
      return "可用";
    case "no_snapshot":
      return s.agent_kind === "claude" ? "待配钩子" : "暂无数据";
    case "expired":
      return "已过期";
    case "unsupported_passive":
      return "不支持被动读取";
    case "not_authorized":
      return "探针未授权";
    case "cli_not_found":
      return "没装 CLI";
    case "needs_login":
      return "未登录";
    case "breaker_tripped":
      return "熔断保护中";
    case "unsupported_platform":
      return "系统不支持";
    default:
      return s.last_error_code === "timeout" ? "探针超时" : "读取出错";
  }
}

/** 没数据时给用户看的一句说明；有数据是 null */
export function availabilityNotice(s: AgentQuotaSnapshot): string | null {
  switch (s.availability) {
    case "ok":
      return null;
    case "no_snapshot":
      if (s.agent_kind === "claude") return "还没读到 Claude Code 的状态栏快照（~/.claude/.statusline-ratelimits.json）。在设备页点“配置 Claude 状态栏钩子”，之后用一次 Claude Code 就有了。";
      if (s.agent_kind === "codex") return "Codex 的会话日志里没有订阅额度（可能还没用订阅跑过，或者只用了 API Key）。也可以在设备页用官方 CLI 查一次。";
      return "还没有数据。可以在设备页用官方 CLI 查一次。";
    case "expired":
      return "记下的额度窗口都已经过了重置时间，等下次使用时会更新，或者手动再查一次。";
    case "unsupported_passive":
      return s.agent_kind === "gemini"
        ? "Gemini CLI 没有官方的额度查询命令，也没有本机快照文件；插件不读登录凭据，所以这里没有数据。"
        : "这个工具没有公开的本机额度文件。";
    case "not_authorized":
      return "官方 CLI 探针默认关着（防止频繁查询被判异常）。需要时在设备页授权后手动查。";
    case "cli_not_found":
      return s.agent_kind === "codex"
        ? "这台电脑上没找到 codex 命令。装好并登录后可以马上再查，不用等冷却。"
        : "这台电脑上没找到 agy 命令。装好并登录后可以马上再查，不用等冷却。";
    case "needs_login":
      return s.agent_kind === "codex"
        ? "Codex CLI 没有登录 ChatGPT 订阅账号（只配了 API Key 没有订阅额度）。运行 codex login 后可以马上再查。"
        : "官方 CLI 还没登录。请先在那台电脑的终端里登录（不会自动弹浏览器）。";
    case "breaker_tripped":
      return "已进入熔断保护，暂停这个工具的一切主动查询。";
    case "unsupported_platform":
      return "这台设备的系统不支持跑桌面 CLI。";
    default:
      if (s.last_error_code === "timeout") return "官方 CLI 30 秒内没返回结果（检查那台电脑的网络和代理），1 分钟后可以再试。";
      if (s.last_error_code === "codex_no_ratelimits") return "Codex 官方 CLI 没返回订阅额度窗口（可能是 API Key 模式，没有订阅额度）。";
      if (s.last_error_code === "invalid_snapshot_json") return "快照文件不是合法的 JSON。";
      return `读取或查询失败（错误码：${s.last_error_code ?? "unknown"}）。`;
  }
}
