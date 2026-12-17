// Tier-1 官方 CLI 探针的防封号护栏：照 canary guard.rs 搬过来，全是纯函数。
// - 每台设备、每个工具单独授权，默认全关
// - 每次真的跑过以后至少冷却 15 分钟
// - 429 按 1h → 6h → 24h 退避；403 / 违反条款一直停着，要用户手动解除；从不自动重试
// - 本机没装、没登录、平台不支持不进冷却；超时和临时错误只退避 60 秒
// 状态按设备存在插件的 storage 里（见 src/store.ts），这里只算。
// canary 的“前台低频自动刷新”没搬：插件只在用户点按钮时跑探针。

import {
  displayNameForKind,
  type AgentQuotaSnapshot,
  type BreakerState,
  type DeviceRef,
  type QuotaAvailability,
  type QuotaWindowEntry,
  type Tier1Provider,
  TIER1_PROVIDERS,
} from "./types.ts";
import type { ProbeParseOutcome } from "./probe.ts";

/** 每个工具两次探针之间至少隔 15 分钟 */
export const MIN_TIER1_COOLDOWN_SECS = 15 * 60;
/** 超时、临时错误只退避 60 秒 */
export const FAILURE_RETRY_COOLDOWN_SECS = 60;
/** 429 退避阶梯：1 小时 → 6 小时 → 24 小时 */
export const BACKOFF_429_TIERS_SECS = [3600, 21600, 86400] as const;
/** 探针结果超过 1 小时标成不新鲜 */
export const TIER1_STALE_AFTER_SECS = 60 * 60;

export interface Tier1ProviderState {
  /** 用户授权过没有（默认 false） */
  enabled: boolean;
  last_attempt_at: number | null;
  cooldown_until: number | null;
  breaker: BreakerState;
  cached_windows: QuotaWindowEntry[];
  cached_models: string[];
  cached_collected_at: number | null;
  last_availability: QuotaAvailability;
  last_error_code: string | null;
  /** 这次探针的随机标记：两个界面同时点时，靠它认出是谁抢到了 */
  attempt_id: string | null;
}

/** 一台设备的护栏状态 */
export interface DeviceGuardState {
  schema_version: 1;
  providers: Record<Tier1Provider, Tier1ProviderState>;
}

export function defaultProviderState(): Tier1ProviderState {
  return {
    enabled: false,
    last_attempt_at: null,
    cooldown_until: null,
    breaker: { kind: "normal" },
    cached_windows: [],
    cached_models: [],
    cached_collected_at: null,
    last_availability: "no_snapshot",
    last_error_code: null,
    attempt_id: null,
  };
}

export function defaultGuardState(): DeviceGuardState {
  return {
    schema_version: 1,
    providers: { antigravity: defaultProviderState(), codex: defaultProviderState() },
  };
}

/** 从 storage 读出来的值不一定完整（旧版本、被手改），补齐缺的字段 */
export function normalizeGuardState(raw: unknown): DeviceGuardState {
  const state = defaultGuardState();
  if (typeof raw !== "object" || raw === null) return state;
  const providers = (raw as { providers?: unknown }).providers;
  if (typeof providers !== "object" || providers === null) return state;
  for (const kind of TIER1_PROVIDERS) {
    const p = (providers as Record<string, unknown>)[kind];
    if (typeof p === "object" && p !== null) state.providers[kind] = { ...defaultProviderState(), ...(p as Partial<Tier1ProviderState>) };
  }
  return state;
}

export type Tier1GateDecision =
  | { kind: "allowed" }
  | { kind: "not_authorized" }
  | { kind: "breaker_403" }
  | { kind: "breaker_429"; retry_after: number; tier_secs: number }
  | { kind: "cooldown"; cooldown_until: number };

/** 用户手动点“查一次”时，按防封号的优先级判断能不能跑 */
export function evaluateTier1Gate(state: Tier1ProviderState, now: number): Tier1GateDecision {
  if (!state.enabled) return { kind: "not_authorized" };
  const b = state.breaker;
  if (b.kind === "tripped403") return { kind: "breaker_403" };
  if (b.kind === "backoff429" && now < b.retry_after) {
    return { kind: "breaker_429", retry_after: b.retry_after, tier_secs: b.tier_secs };
  }
  if (state.cooldown_until !== null && now < state.cooldown_until) {
    return { kind: "cooldown", cooldown_until: state.cooldown_until };
  }
  return { kind: "allowed" };
}

/** 跑官方 CLI 之前先记下冷却：不管成功、超时还是界面被关掉，15 分钟内都不会再跑 */
export function recordAttemptStart(state: Tier1ProviderState, now: number, attemptId: string): void {
  state.last_attempt_at = now;
  state.cooldown_until = now + MIN_TIER1_COOLDOWN_SECS;
  state.attempt_id = attemptId;
}

export function recordProbeSuccess(
  state: Tier1ProviderState,
  windows: QuotaWindowEntry[],
  collectedAt: number,
  models: string[],
): void {
  state.breaker = { kind: "normal" };
  state.cached_windows = windows;
  state.cached_models = models;
  state.cached_collected_at = collectedAt;
  state.last_availability = windows.length === 0 ? "no_snapshot" : "ok";
  state.last_error_code = null;
}

export function record403Trip(state: Tier1ProviderState, now: number, reasonCode: string): void {
  state.breaker = { kind: "tripped403", tripped_at: now, reason_code: reasonCode };
  if (state.cached_windows.length === 0) state.last_availability = "breaker_tripped";
  state.last_error_code = reasonCode;
}

export function record429Backoff(state: Tier1ProviderState, now: number, reasonCode: string): void {
  const nextHits = state.breaker.kind === "backoff429" ? state.breaker.consecutive_hits + 1 : 1;
  const idx = Math.min(nextHits - 1, BACKOFF_429_TIERS_SECS.length - 1);
  const tierSecs = BACKOFF_429_TIERS_SECS[idx]!;
  const retryAfter = now + tierSecs;
  // 退避期不短于常规冷却：退避结束前手动也点不动
  state.cooldown_until = state.cooldown_until === null ? retryAfter : Math.max(state.cooldown_until, retryAfter);
  state.breaker = {
    kind: "backoff429",
    tripped_at: now,
    retry_after: retryAfter,
    consecutive_hits: nextHits,
    tier_secs: tierSecs,
    reason_code: reasonCode,
  };
  if (state.cached_windows.length === 0) state.last_availability = "breaker_tripped";
  state.last_error_code = reasonCode;
}

/**
 * 没碰到厂商服务器的失败。只有真打到服务器（成功 / 429 / 403）才保持 15 分钟以上的锁；
 * 没装、没登录、平台不支持可以马上再试；超时、临时错误退避 60 秒。
 */
export function recordNonBreakerFailure(
  state: Tier1ProviderState,
  availability: QuotaAvailability,
  errorCode: string,
  now: number,
): void {
  if (state.cached_windows.length === 0) state.last_availability = availability;
  state.last_error_code = errorCode;
  if (availability === "cli_not_found" || availability === "needs_login" || availability === "unsupported_platform") {
    state.cooldown_until = null;
  } else {
    state.cooldown_until = now + FAILURE_RETRY_COOLDOWN_SECS;
  }
}

/** 把一次探针的解析结果记进状态 */
export function applyProbeOutcome(state: Tier1ProviderState, outcome: ProbeParseOutcome, now: number): void {
  switch (outcome.kind) {
    case "ok":
      recordProbeSuccess(state, outcome.windows, outcome.collected_at, outcome.models);
      break;
    case "tripped403":
      record403Trip(state, now, outcome.reason_code);
      break;
    case "rate_limited429":
      record429Backoff(state, now, outcome.reason_code);
      break;
    case "login_required":
      recordNonBreakerFailure(state, "needs_login", "login_required", now);
      break;
    case "not_found":
      recordNonBreakerFailure(state, "cli_not_found", "cli_not_found", now);
      break;
    case "unsupported_platform":
      recordNonBreakerFailure(state, "unsupported_platform", "unsupported_platform", now);
      break;
    case "timed_out":
      recordNonBreakerFailure(state, "error", "timeout", now);
      break;
    case "error":
      recordNonBreakerFailure(state, "error", outcome.reason_code, now);
      break;
  }
}

/** 用户手动解除熔断：被 429 拉长的冷却恢复成不超过常规 15 分钟 */
export function resetProviderBreaker(state: Tier1ProviderState, now: number): void {
  state.breaker = { kind: "normal" };
  state.last_error_code = null;
  const cd = state.last_attempt_at === null ? null : state.last_attempt_at + MIN_TIER1_COOLDOWN_SECS;
  state.cooldown_until = cd !== null && cd > now ? cd : null;
  state.last_availability = state.cached_windows.length === 0 ? "no_snapshot" : "ok";
}

export function isBreakerActive(breaker: BreakerState, now: number): boolean {
  if (breaker.kind === "tripped403") return true;
  if (breaker.kind === "backoff429") return now < breaker.retry_after;
  return false;
}

/** 按缓存的探针结果拼出卡片 */
export function buildTier1Snapshot(
  kind: Tier1Provider,
  state: Tier1ProviderState,
  device: DeviceRef,
  now: number,
): AgentQuotaSnapshot {
  const windows = state.cached_windows.filter((w) => w.resets_at == null || w.resets_at > now);
  const breakerActive = isBreakerActive(state.breaker, now);

  let availability: QuotaAvailability;
  if (!state.enabled) availability = "not_authorized";
  else if (breakerActive && windows.length === 0) availability = "breaker_tripped";
  else if (windows.length > 0) availability = "ok";
  else if (state.cached_windows.length > 0) availability = "expired";
  else if (["cli_not_found", "needs_login", "unsupported_platform", "error"].includes(state.last_availability)) {
    availability = state.last_availability;
  } else availability = "no_snapshot";

  const stale = state.cached_collected_at === null
    ? false
    : now - state.cached_collected_at > TIER1_STALE_AFTER_SECS || windows.length === 0;

  const planSummary = windows.length === 0
    ? null
    : kind === "antigravity"
      ? "Antigravity 订阅（分组 5h / 周限）"
      : "ChatGPT / Codex 订阅（5h / 周限）";

  return {
    endpoint_id: device.id,
    device_name: device.name,
    platform: device.platform,
    agent_kind: kind,
    agent_name: displayNameForKind(kind),
    windows,
    plan_summary: planSummary,
    active_models: [...state.cached_models],
    source_tier: "official_cli",
    availability,
    collected_at: state.cached_collected_at,
    stale,
    breaker_state: state.breaker,
    cooldown_until: state.cooldown_until !== null && state.cooldown_until > now ? state.cooldown_until : null,
    tier1_authorized: state.enabled,
    last_error_code: state.last_error_code,
    is_local: device.local,
  };
}

/**
 * 把被动卡片和探针卡片拼成一台设备的全部卡片。
 * Codex 两边都有：授权过探针就合成一张（谁新用谁），不出两张 Codex 卡。
 * Antigravity 只有探针卡。
 */
export function assembleSnapshots(
  passive: AgentQuotaSnapshot[],
  guard: DeviceGuardState,
  device: DeviceRef,
  now: number,
): AgentQuotaSnapshot[] {
  const snapshots = passive.map((s) => ({ ...s }));
  for (const kind of TIER1_PROVIDERS) {
    const st = guard.providers[kind];
    const tier1 = buildTier1Snapshot(kind, st, device, now);
    const slotIdx = kind === "codex" ? snapshots.findIndex((s) => s.agent_kind === "codex") : -1;
    if (slotIdx < 0) {
      snapshots.push(tier1);
      continue;
    }
    if (!st.enabled) continue;
    const slot = snapshots[slotIdx]!;
    const passiveOk = slot.availability === "ok";
    const passiveHasWindows = slot.windows.length > 0;
    const tier1Ok = tier1.availability === "ok";
    const keepPassive = passiveOk && (!tier1Ok || (passiveHasWindows && (slot.collected_at ?? -1) >= (tier1.collected_at ?? -1)));
    if (keepPassive) {
      slot.tier1_authorized = true;
      slot.breaker_state = tier1.breaker_state;
      slot.cooldown_until = tier1.cooldown_until;
      if (!passiveHasWindows && slot.last_error_code == null) slot.last_error_code = tier1.last_error_code;
    } else {
      const merged = { ...tier1 };
      if (merged.active_models.length === 0 && slot.active_models.length > 0) merged.active_models = [...slot.active_models];
      if (merged.plan_summary == null) merged.plan_summary = slot.plan_summary;
      snapshots[slotIdx] = merged;
    }
  }
  return snapshots;
}
