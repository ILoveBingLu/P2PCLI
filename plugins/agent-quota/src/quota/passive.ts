// Tier-0 被动读取的解析部分：照 canary passive.rs 搬过来。
// 这里只解析读到的文本，读文件本身在 src/collect.ts 里经开发包做。
// 只读 AI 工具自己留在电脑上的状态文件，不读任何凭据（见 safety.ts）。

import { extractTimestamp, parseJsonTimestamp } from "./time.ts";
import {
  displayNameForKind,
  finiteNumber,
  isObject,
  roundPercent,
  windowLabel,
  type AgentKind,
  type AgentQuotaSnapshot,
  type DeviceRef,
  type QuotaAvailability,
  type QuotaWindowEntry,
} from "./types.ts";

/** 被动快照超过 30 分钟就标成“不新鲜”，免得把旧数当实时值 */
export const PASSIVE_STALE_AFTER_SECS = 30 * 60;
/** Codex 日志每个文件只看最后 512 KiB */
export const CODEX_TAIL_BYTES = 512 * 1024;

export interface PassiveQuotaRead {
  agent_kind: AgentKind;
  availability: QuotaAvailability;
  windows: QuotaWindowEntry[];
  collected_at: number | null;
  stale: boolean;
  note_code: string | null;
}

export function passiveToSnapshot(read: PassiveQuotaRead, device: DeviceRef): AgentQuotaSnapshot {
  return {
    endpoint_id: device.id,
    device_name: device.name,
    platform: device.platform,
    agent_kind: read.agent_kind,
    agent_name: displayNameForKind(read.agent_kind),
    windows: read.windows,
    plan_summary: null,
    active_models: [],
    source_tier: "passive_file",
    availability: read.availability,
    collected_at: read.collected_at,
    stale: read.stale,
    breaker_state: { kind: "normal" },
    cooldown_until: null,
    tier1_authorized: false,
    last_error_code: read.note_code,
    is_local: device.local,
  };
}

const nonZero = (ts: number): number | null => (ts > 0 ? ts : null);

/**
 * 解析 Claude statusLine 写出的 ~/.claude/.statusline-ratelimits.json。
 * text 是 null 表示文件不存在（没配钩子）。fileMtime 是文件修改时间（秒），不知道传 0。
 */
export function readClaudeQuota(text: string | null, fileMtime: number, now: number): PassiveQuotaRead {
  if (text === null) {
    return {
      agent_kind: "claude",
      availability: "no_snapshot",
      windows: [],
      collected_at: null,
      stale: false,
      note_code: "claude_statusline_not_configured",
    };
  }
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return {
      agent_kind: "claude",
      availability: "error",
      windows: [],
      collected_at: nonZero(fileMtime),
      stale: true,
      note_code: "invalid_snapshot_json",
    };
  }
  return parseRatelimitsSnapshot("claude", value, fileMtime, now);
}

/** Gemini CLI 官方没有本机额度快照；只认显式写出的 ~/.gemini/statusline-ratelimits.json，绝不碰凭据文件 */
export function readGeminiQuota(text: string | null, fileMtime: number, now: number): PassiveQuotaRead {
  if (text !== null) {
    try {
      const parsed = parseRatelimitsSnapshot("gemini", JSON.parse(text), fileMtime, now);
      if (parsed.availability !== "no_snapshot") return parsed;
    } catch {
      // 坏 JSON 当没有
    }
  }
  return {
    agent_kind: "gemini",
    availability: "unsupported_passive",
    windows: [],
    collected_at: null,
    stale: false,
    note_code: "gemini_no_passive_file",
  };
}

/** { rate_limits: { five_hour, seven_day }, at } 这种格式 */
export function parseRatelimitsSnapshot(
  agentKind: AgentKind,
  value: unknown,
  fileMtime: number,
  now: number,
): PassiveQuotaRead {
  const limits = isObject(value) ? value["rate_limits"] : undefined;
  if (!isObject(limits)) {
    return {
      agent_kind: agentKind,
      availability: "no_snapshot",
      windows: [],
      collected_at: nonZero(fileMtime),
      stale: true,
      note_code: "missing_rate_limits",
    };
  }

  const collectedAt = extractTimestamp(value) ?? extractTimestamp(limits) ?? fileMtime;
  let windows: QuotaWindowEntry[] = [];
  for (const [key, minutes, label] of [["five_hour", 300, "5 小时"], ["seven_day", 10080, "7 天"]] as const) {
    const w = limits[key];
    if (!isObject(w)) continue;
    const used = parseUsedPercent(w);
    if (used === null) continue;
    windows.push({
      group: null,
      label,
      minutes,
      used_percent: used,
      resets_at: parseJsonTimestamp(w["resets_at"] ?? w["reset_time"]),
    });
  }

  if (windows.length === 0) {
    return {
      agent_kind: agentKind,
      availability: "no_snapshot",
      windows,
      collected_at: nonZero(collectedAt),
      stale: true,
      note_code: "empty_windows",
    };
  }

  windows = windows.filter((w) => w.resets_at == null || w.resets_at > now);
  const ageStale = collectedAt === 0 || now - collectedAt > PASSIVE_STALE_AFTER_SECS;
  if (windows.length === 0) {
    return {
      agent_kind: agentKind,
      availability: "expired",
      windows,
      collected_at: nonZero(collectedAt),
      stale: true,
      note_code: "windows_expired",
    };
  }
  return {
    agent_kind: agentKind,
    availability: "ok",
    windows,
    collected_at: nonZero(collectedAt),
    stale: ageStale,
    note_code: null,
  };
}

/** used_percentage / used_percent / usedPercent，或者 remaining_fraction 换算 */
export function parseUsedPercent(w: Record<string, unknown>): number | null {
  const used = finiteNumber(w["used_percentage"] ?? w["used_percent"] ?? w["usedPercent"]);
  if (used !== null) return roundPercent(used);
  const rem = finiteNumber(w["remaining_fraction"]);
  if (rem !== null) return roundPercent((1 - rem) * 100);
  return null;
}

// ── Codex 会话日志 ──────────────────────────────────────────

export interface CodexCandidate {
  file_name: string;
  file_mtime: number;
  /** 日志 JSON 里自带的事件时间 */
  event_ts: number | null;
  /** 有事件时间用事件时间，没有用文件修改时间 */
  effective_ts: number;
  windows: QuotaWindowEntry[];
}

/** 文本只留最后 maxChars 个字符（第一行可能是半截，解析会跳过它） */
export function tailText(text: string, maxChars: number = CODEX_TAIL_BYTES): string {
  return text.length > maxChars ? text.slice(text.length - maxChars) : text;
}

/**
 * 从一个 rollout-*.jsonl 的（尾部）文本里，倒着找最后一条带 rate_limits 的事件。
 * Windows NTFS 的修改时间会延迟，所以按日志里的事件时间算新鲜度。
 */
export function parseCodexRolloutText(text: string, fileName: string, fileMtime: number): CodexCandidate | null {
  const lines = text.split(/\r?\n/);
  for (let i = lines.length - 1; i >= 0; i--) {
    const line = lines[i]!;
    if (!line.includes("rate_limits") && !line.includes("rateLimits")) continue;
    let value: unknown;
    try {
      value = JSON.parse(line);
    } catch {
      continue;
    }
    const limits = findObjectByKey(value, "rate_limits") ?? findObjectByKey(value, "rateLimits");
    if (!limits) continue;
    let windows = extractCodexWindows(limits, null);
    if (windows.length === 0) {
      const byId = findObjectByKey(value, "rate_limits_by_limit_id") ?? findObjectByKey(value, "rateLimitsByLimitId");
      if (byId) windows = windowsFromLimitIdMap(byId, (snap, group) => extractCodexWindows(snap, group));
    }
    if (windows.length === 0) continue;
    const payload = isObject(value) ? value["payload"] : undefined;
    const eventTs = extractTimestamp(value) ?? extractTimestamp(payload) ?? extractTimestamp(limits);
    return {
      file_name: fileName,
      file_mtime: fileMtime,
      event_ts: eventTs,
      effective_ts: eventTs ?? fileMtime,
      windows,
    };
  }
  return null;
}

/** 多个文件里选最新的：事件时间 > 有没有事件时间 > 文件修改时间 > 文件名 */
export function pickLatestCodexCandidate(list: CodexCandidate[]): CodexCandidate | null {
  let best: CodexCandidate | null = null;
  for (const c of list) {
    if (!best || compareCandidate(c, best) > 0) best = c;
  }
  return best;
}

function compareCandidate(a: CodexCandidate, b: CodexCandidate): number {
  if (a.effective_ts !== b.effective_ts) return a.effective_ts - b.effective_ts;
  const ea = a.event_ts !== null ? 1 : 0;
  const eb = b.event_ts !== null ? 1 : 0;
  if (ea !== eb) return ea - eb;
  if (a.file_mtime !== b.file_mtime) return a.file_mtime - b.file_mtime;
  return a.file_name < b.file_name ? -1 : a.file_name > b.file_name ? 1 : 0;
}

/** 选出来的最新一条换成 Codex 的被动读取结果 */
export function readCodexQuota(best: CodexCandidate | null, now: number): PassiveQuotaRead {
  if (!best) {
    return {
      agent_kind: "codex",
      availability: "no_snapshot",
      windows: [],
      collected_at: null,
      stale: false,
      note_code: "codex_no_session_ratelimits",
    };
  }
  const collectedAt = best.effective_ts;
  const windows = best.windows.filter((w) => w.resets_at == null || w.resets_at > now);
  const ageStale = collectedAt === 0 || now - collectedAt > PASSIVE_STALE_AFTER_SECS;
  if (windows.length === 0) {
    return {
      agent_kind: "codex",
      availability: "expired",
      windows,
      collected_at: nonZero(collectedAt),
      stale: true,
      note_code: "windows_expired",
    };
  }
  return {
    agent_kind: "codex",
    availability: "ok",
    windows,
    collected_at: nonZero(collectedAt),
    stale: ageStale,
    note_code: null,
  };
}

function extractCodexWindows(limits: Record<string, unknown>, group: string | null): QuotaWindowEntry[] {
  const out: QuotaWindowEntry[] = [];
  for (const [key, defaultMinutes] of [["primary", 300], ["secondary", 10080]] as const) {
    const w = limits[key];
    if (!isObject(w)) continue;
    const used = parseUsedPercent(w);
    if (used === null) continue;
    const minutes = positiveInt(w["window_minutes"] ?? w["windowDurationMins"]) ?? defaultMinutes;
    out.push({
      group,
      label: windowLabel(minutes),
      minutes,
      used_percent: used,
      resets_at: parseJsonTimestamp(w["resets_at"] ?? w["resetsAt"] ?? w["reset_time"]),
    });
  }
  return out;
}

/** rate_limits_by_limit_id：每个 limit id 一组，组名取 limitName，没有就用 id（id 是 codex 时不写组名） */
export function windowsFromLimitIdMap(
  byId: Record<string, unknown>,
  extract: (snap: Record<string, unknown>, group: string | null) => QuotaWindowEntry[],
): QuotaWindowEntry[] {
  const out: QuotaWindowEntry[] = [];
  // serde_json 的对象按键排好序，这里也排一下，结果和 canary 一致
  for (const limitId of Object.keys(byId).sort()) {
    const snap = byId[limitId];
    if (!isObject(snap)) continue;
    const name = snap["limitName"] ?? snap["limit_name"];
    const trimmed = typeof name === "string" ? name.trim() : "";
    const group = trimmed || (limitId !== "codex" ? limitId : null);
    out.push(...extract(snap, group));
  }
  return out;
}

/** 深度优先找第一个叫 key 的对象值 */
export function findObjectByKey(value: unknown, key: string): Record<string, unknown> | null {
  if (!isObject(value)) return null;
  const direct = value[key];
  if (isObject(direct)) return direct;
  for (const v of Object.values(value)) {
    const found = findObjectByKey(v, key);
    if (found) return found;
  }
  return null;
}

function positiveInt(v: unknown): number | null {
  return typeof v === "number" && Number.isInteger(v) && v > 0 ? v : null;
}

/** 是不是 Codex 日志文件名 */
export function isJsonl(name: string): boolean {
  return name.toLowerCase().endsWith(".jsonl");
}
