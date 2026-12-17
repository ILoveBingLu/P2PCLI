// 配额快照的数据形状，照 canary 分支 crates/core/src/agent_quota/mod.rs 搬过来，字段名保持下划线写法。
// 这个目录（src/quota/）只放纯函数，不碰开发包和 React，方便单元测试。

/** 数据从哪来：被动读文件（Tier-0）或跑官方 CLI（Tier-1） */
export type QuotaSourceTier = "passive_file" | "official_cli";

export type QuotaAvailability =
  | "ok"
  | "no_snapshot"
  | "expired"
  | "unsupported_passive"
  | "not_authorized"
  | "cli_not_found"
  | "needs_login"
  | "breaker_tripped"
  | "unsupported_platform"
  | "error";

/** 熔断状态：429 按 1h → 6h → 24h 退避；403 一直停着，要手动解除 */
export type BreakerState =
  | { kind: "normal" }
  | {
    kind: "backoff429";
    tripped_at: number;
    retry_after: number;
    consecutive_hits: number;
    tier_secs: number;
    reason_code: string;
  }
  | { kind: "tripped403"; tripped_at: number; reason_code: string };

/** 一个限额窗口，如 5 小时、7 天。时间都是 Unix 秒 */
export interface QuotaWindowEntry {
  /** 模型分组名（agy 有多个分组，Codex 有多个 limit id） */
  group?: string | null;
  label?: string | null;
  minutes: number;
  used_percent: number;
  resets_at?: number | null;
}

/** 一台设备上一个 AI 工具的额度卡片 */
export interface AgentQuotaSnapshot {
  /** 设备 id（devices.list 的 id） */
  endpoint_id: string;
  device_name: string;
  platform: string;
  agent_kind: AgentKind;
  agent_name: string;
  windows: QuotaWindowEntry[];
  plan_summary?: string | null;
  active_models: string[];
  source_tier: QuotaSourceTier;
  availability: QuotaAvailability;
  collected_at?: number | null;
  stale: boolean;
  breaker_state: BreakerState;
  cooldown_until?: number | null;
  tier1_authorized: boolean;
  last_error_code?: string | null;
  is_local: boolean;
}

export type AgentKind = "claude" | "codex" | "gemini" | "antigravity";

/** 能用官方 CLI 查额度的工具 */
export type Tier1Provider = "antigravity" | "codex";
export const TIER1_PROVIDERS: readonly Tier1Provider[] = ["antigravity", "codex"];

export function displayNameForKind(kind: string): string {
  switch (kind) {
    case "claude":
      return "Claude Code";
    case "codex":
      return "Codex";
    case "antigravity":
      return "Antigravity CLI";
    case "gemini":
      return "Gemini CLI";
    default:
      return kind;
  }
}

/** 百分比限制在 0–100，保留一位小数 */
export function roundPercent(v: number): number {
  if (!Number.isFinite(v)) return 0;
  const clamped = Math.min(100, Math.max(0, v));
  return Math.round(clamped * 10) / 10;
}

/** 当前 Unix 秒 */
export function nowSecs(): number {
  return Math.floor(Date.now() / 1000);
}

/** 设备在快照里要带的三样 */
export interface DeviceRef {
  id: string;
  name: string;
  platform: string;
  local: boolean;
}

export function windowLabel(minutes: number): string | null {
  if (minutes === 300) return "5 小时";
  if (minutes === 10080) return "7 天";
  return null;
}

/** 判断 JSON 值是不是普通对象 */
export function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** 取一个有限的数，取不到是 null */
export function finiteNumber(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) ? v : null;
}
