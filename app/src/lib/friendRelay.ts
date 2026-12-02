/**
 * 好友共享中继的纯计算辅助函数（配额占比、预警判断、流量与时长格式化、护栏边界收敛）。
 * 注意：保持纯 TypeScript、不依赖前端构建别名，便于 Node 原生单元测试直接导入。
 */

export type TtlPresetKey = "1h" | "24h" | "7d" | "30d";

export const TTL_PRESETS: readonly { key: TtlPresetKey; secs: number }[] = [
  { key: "1h", secs: 3600 },
  { key: "24h", secs: 86_400 },
  { key: "7d", secs: 7 * 86_400 },
  { key: "30d", secs: 30 * 86_400 },
];

export interface FriendRelayGuardrailsInput {
  per_client_mbps: number;
  total_mbps: number;
  daily_quota_mb: number;
  monthly_quota_mb: number;
  max_concurrent_friends: number;
  max_screen_mbps: number;
  idle_start_hour: number;
  idle_end_hour: number;
}

export function defaultFriendRelayGuardrails(): FriendRelayGuardrailsInput {
  return {
    per_client_mbps: 20,
    total_mbps: 40,
    daily_quota_mb: 5 * 1024,
    monthly_quota_mb: 100 * 1024,
    max_concurrent_friends: 4,
    max_screen_mbps: 18,
    idle_start_hour: 23,
    idle_end_hour: 8,
  };
}

function clampInt(value: number, min: number, max: number, fallback: number): number {
  if (!Number.isFinite(value)) return fallback;
  return Math.min(max, Math.max(min, Math.round(value)));
}

export function mbToGb(mb: number): number {
  if (!Number.isFinite(mb) || mb <= 0) return 0;
  return Math.round((mb / 1024) * 10) / 10;
}

export function gbToMb(gb: number): number {
  if (!Number.isFinite(gb) || gb <= 0) return 1024;
  return Math.max(1, Math.round(gb * 1024));
}

/** 将界面输入的护栏参数收敛到与 Rust FriendRelayConfig::normalized 一致的安全范围 */
export function normalizeFriendRelayGuardrails(
  input: FriendRelayGuardrailsInput,
): FriendRelayGuardrailsInput {
  const defaults = defaultFriendRelayGuardrails();
  const perClient = clampInt(input.per_client_mbps, 1, 200, defaults.per_client_mbps);
  const total = Math.max(perClient, clampInt(input.total_mbps, 1, 500, defaults.total_mbps));
  const daily = clampInt(input.daily_quota_mb, 1, 1024 * 1024, defaults.daily_quota_mb);
  const monthly = Math.max(daily, clampInt(input.monthly_quota_mb, 1, 10 * 1024 * 1024, defaults.monthly_quota_mb));
  return {
    per_client_mbps: perClient,
    total_mbps: total,
    daily_quota_mb: daily,
    monthly_quota_mb: monthly,
    max_concurrent_friends: clampInt(input.max_concurrent_friends, 1, 5, defaults.max_concurrent_friends),
    max_screen_mbps: clampInt(input.max_screen_mbps, 1, 50, defaults.max_screen_mbps),
    idle_start_hour: clampInt(input.idle_start_hour, 0, 23, defaults.idle_start_hour),
    idle_end_hour: clampInt(input.idle_end_hour, 0, 23, defaults.idle_end_hour),
  };
}

/** 计算已用流量占限额的百分比（0~100 整数） */
export function quotaPercent(usedBytes: number, limitBytes: number): number {
  if (!Number.isFinite(usedBytes) || !Number.isFinite(limitBytes) || limitBytes <= 0) {
    return 0;
  }
  const pct = Math.round((Math.max(0, usedBytes) / limitBytes) * 100);
  return Math.min(100, Math.max(0, pct));
}

/** 判断流量消耗是否接近或达到熔断阈值（默认 85%） */
export function isQuotaNearLimit(
  usedBytes: number,
  limitBytes: number,
  threshold = 0.85,
): boolean {
  if (!Number.isFinite(usedBytes) || !Number.isFinite(limitBytes) || limitBytes <= 0) {
    return false;
  }
  return Math.max(0, usedBytes) >= limitBytes * threshold;
}

/** 把字节数格式化为紧凑人类可读字符串 */
export function formatBytesShort(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let idx = 0;
  while (value >= 1024 && idx < units.length - 1) {
    value /= 1024;
    idx += 1;
  }
  if (idx === 0) return `${Math.round(value)} B`;
  const precision = value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(precision)} ${units[idx]}`;
}

/** 将秒数格式化为紧凑时长字符串（如 45s、12m、3h 20m、2d 4h） */
export function formatDurationShort(totalSeconds: number): string {
  if (!Number.isFinite(totalSeconds) || totalSeconds <= 0) return "0s";
  const secs = Math.floor(totalSeconds);
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hours < 24) return remMins ? `${hours}h ${remMins}m` : `${hours}h`;
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return remHours ? `${days}d ${remHours}h` : `${days}d`;
}
