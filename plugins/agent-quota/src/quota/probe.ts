// Tier-1 官方 CLI 探针的输出解析：照 canary probe.rs 搬过来。
// 只认官方公开 CLI（agy usage --json、codex app-server）的输出；
// 不读 Cookie、钥匙串、OAuth 令牌，也不直接请求厂商的接口。

import { parseJsonTimestamp, parseRfc3339Secs } from "./time.ts";
import { windowsFromLimitIdMap } from "./passive.ts";
import { finiteNumber, isObject, roundPercent, windowLabel, type QuotaWindowEntry } from "./types.ts";

/** 单次探针最多等 30 秒 */
export const TIER1_PROBE_TIMEOUT_SECS = 30;

/** 跑一次官方 CLI 的结果（插件里由 exec 的结果换算过来） */
export interface CliExecOutput {
  not_found: boolean;
  unsupported_platform: boolean;
  timed_out: boolean;
  exit_code: number | null;
  stdout: string;
  stderr: string;
}

export function cliOutput(patch: Partial<CliExecOutput>): CliExecOutput {
  return { not_found: false, unsupported_platform: false, timed_out: false, exit_code: null, stdout: "", stderr: "", ...patch };
}

export type ProbeParseOutcome =
  | { kind: "ok"; windows: QuotaWindowEntry[]; collected_at: number; models: string[] }
  | { kind: "tripped403"; reason_code: string }
  | { kind: "rate_limited429"; reason_code: string }
  | { kind: "login_required" }
  | { kind: "not_found" }
  | { kind: "unsupported_platform" }
  | { kind: "timed_out" }
  | { kind: "error"; reason_code: string };

function tryJson(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

/**
 * 解析 `agy usage --json`，或者认出 403 / 违反条款 / 429 这些熔断信号。
 * 退出码 0 且 status 是 SUCCESS 时，描述文字里出现 403、429 也不当熔断。
 */
export function parseAgyUsageOutput(out: CliExecOutput, now: number): ProbeParseOutcome {
  if (out.unsupported_platform) return { kind: "unsupported_platform" };
  if (out.not_found) return { kind: "not_found" };
  if (out.timed_out) return { kind: "timed_out" };

  const value = tryJson(out.stdout.trim());
  if (value !== undefined) {
    const status = isObject(value) && typeof value["status"] === "string" ? value["status"] : "";
    const hasError = isObject(value) && value["error"] != null;
    if (out.exit_code === 0 && !hasError && (status === "" || status.toLowerCase() === "success")) {
      const windows = extractAgyWindows(value, now);
      if (windows) return { kind: "ok", windows, collected_at: now, models: extractAgyModels(value) };
    }
    const classified = classifyNonSuccess(extractJsonErrorText(value), out.stderr, out.stdout);
    if (classified) return classified;
  }

  const classified = classifyNonSuccess("", out.stderr, out.stdout);
  if (classified) return classified;
  return { kind: "error", reason_code: out.exit_code === 0 ? "invalid_output" : "cli_failed" };
}

/** 解析 `codex app-server --stdio` 对 account/rateLimits/read（id 2）的 JSON-RPC 回复 */
export function parseCodexRateLimitsOutput(out: CliExecOutput, now: number): ProbeParseOutcome {
  if (out.unsupported_platform) return { kind: "unsupported_platform" };
  if (out.not_found) return { kind: "not_found" };
  if (out.timed_out) return { kind: "timed_out" };

  let target: Record<string, unknown> | null = null;
  for (const raw of out.stdout.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    const v = tryJson(line);
    if (!isObject(v)) continue;
    if (v["id"] === 2) {
      target = v;
      break;
    }
    if (v["result"] !== undefined || v["error"] !== undefined) target = v;
  }

  if (target) {
    const result = target["result"];
    if (result !== undefined) {
      const windows: QuotaWindowEntry[] = [];
      if (isObject(result)) {
        const rl = result["rateLimits"] ?? result["rate_limits"];
        if (isObject(rl)) collectCodexSnapshotWindows(rl, null, now, windows);
        if (windows.length === 0) {
          const byId = result["rateLimitsByLimitId"] ?? result["rate_limits_by_limit_id"];
          if (isObject(byId)) {
            windows.push(...windowsFromLimitIdMap(byId, (snap, group) => {
              const list: QuotaWindowEntry[] = [];
              collectCodexSnapshotWindows(snap, group, now, list);
              return list;
            }));
          }
        }
      }
      if (windows.length > 0) return { kind: "ok", windows, collected_at: now, models: [] };
      return { kind: "error", reason_code: "codex_no_ratelimits" };
    }
    const classified = classifyNonSuccess(extractJsonErrorText(target), out.stderr, out.stdout);
    if (classified) return classified;
  }

  const classified = classifyNonSuccess("", out.stderr, out.stdout);
  if (classified) return classified;
  return { kind: "error", reason_code: out.exit_code === 0 ? "invalid_output" : "cli_failed" };
}

function collectCodexSnapshotWindows(
  snap: Record<string, unknown>,
  group: string | null,
  now: number,
  out: QuotaWindowEntry[],
): void {
  for (const [key, defaultMins] of [["primary", 300], ["secondary", 10080]] as const) {
    const w = snap[key];
    if (!isObject(w)) continue;
    const usedRaw = finiteNumber(w["usedPercent"] ?? w["used_percent"] ?? w["used_percentage"]);
    if (usedRaw === null) continue;
    const used = roundPercent(usedRaw);
    const minsRaw = w["windowDurationMins"] ?? w["window_minutes"];
    const minutes = typeof minsRaw === "number" && Number.isInteger(minsRaw) && minsRaw > 0 ? minsRaw : defaultMins;
    const ts = parseJsonTimestamp(w["resetsAt"] ?? w["resets_at"] ?? w["reset_time"]);
    out.push({
      group,
      label: windowLabel(minutes),
      minutes,
      used_percent: used,
      resets_at: ts !== null && (ts > now || used === 0) ? ts : null,
    });
  }
}

function agyGroups(value: unknown): unknown[] | null {
  if (!isObject(value)) return null;
  const command = value["command"];
  const fromCommand = isObject(command) && isObject(command["data"]) ? command["data"]["groups"] : undefined;
  const data = value["data"];
  const fromData = isObject(data) ? data["groups"] : undefined;
  const groups = fromCommand ?? fromData ?? value["groups"];
  return Array.isArray(groups) ? groups : null;
}

function extractAgyWindows(value: unknown, now: number): QuotaWindowEntry[] | null {
  const groups = agyGroups(value);
  if (!groups) return null;
  const windows: QuotaWindowEntry[] = [];
  for (const group of groups) {
    if (!isObject(group)) continue;
    const name = typeof group["name"] === "string" ? group["name"].trim() : "";
    const groupName = name || null;
    const buckets = group["buckets"];
    if (!Array.isArray(buckets)) continue;
    const entries: QuotaWindowEntry[] = [];
    for (const bucket of buckets) {
      if (!isObject(bucket)) continue;
      const windowTag = typeof bucket["window"] === "string" ? bucket["window"].toLowerCase() : "";
      const idTag = typeof bucket["id"] === "string" ? bucket["id"].toLowerCase() : "";
      let minutes: number;
      if (windowTag === "5h" || windowTag === "five_hour" || idTag.includes("5h")) {
        minutes = 300;
      } else if (windowTag === "weekly" || windowTag === "7d" || windowTag === "seven_day" || idTag.includes("weekly")) {
        minutes = 10080;
      } else {
        continue;
      }
      const rem = finiteNumber(bucket["remaining_fraction"]);
      let used: number;
      if (rem !== null) {
        used = roundPercent((1 - rem) * 100);
      } else {
        const u = finiteNumber(bucket["used_percent"] ?? bucket["used_percentage"]);
        if (u === null) continue;
        used = roundPercent(u);
      }
      const rawReset = bucket["reset_time"] ?? bucket["resets_at"];
      let reset: number | null = null;
      if (typeof rawReset === "number" && Number.isInteger(rawReset) && rawReset >= 0) reset = rawReset;
      else if (typeof rawReset === "string") reset = parseRfc3339Secs(rawReset);
      entries.push({
        group: groupName,
        label: windowLabel(minutes),
        minutes,
        used_percent: used,
        resets_at: reset !== null && (reset > now || used === 0) ? reset : null,
      });
    }
    // 每组按 5 小时 → 7 天排
    entries.sort((a, b) => a.minutes - b.minutes);
    windows.push(...entries);
  }
  return windows.length > 0 ? windows : null;
}

/** 从每组的 description（“...: 模型A, 模型B”）里取模型名，最多 8 个 */
function extractAgyModels(value: unknown): string[] {
  const groups = agyGroups(value);
  if (!groups) return [];
  const models: string[] = [];
  for (const group of groups) {
    if (!isObject(group) || typeof group["description"] !== "string") continue;
    const desc = group["description"];
    const idx = desc.indexOf(":");
    const listPart = idx >= 0 ? desc.slice(idx + 1) : desc;
    for (const item of listPart.split(",")) {
      const clean = item.trim();
      if (clean && !models.includes(clean)) {
        models.push(clean);
        if (models.length >= 8) return models;
      }
    }
  }
  return models;
}

function extractJsonErrorText(value: unknown): string {
  if (!isObject(value)) return "";
  const parts: string[] = [];
  const err = value["error"];
  const candidates: unknown[] = [
    value["status"],
    err,
    isObject(err) ? err["message"] : undefined,
    isObject(err) ? err["code"] : undefined,
    value["message"],
  ];
  for (const v of candidates) {
    if (typeof v === "string") parts.push(v);
    else if (typeof v === "number" && Number.isInteger(v) && v >= 0) parts.push(String(v));
  }
  return parts.join(" ");
}

const FORBIDDEN_MARKERS = [
  "403",
  "tos violation",
  "terms of service",
  "forbidden",
  "permission_denied",
  "permission denied",
  "account suspended",
  "account banned",
  "account disabled",
  "violat",
];
// 先认明确的 429，免得把 “read rate limits” 这种字样当成限流
const STRICT_RATE_LIMIT_MARKERS = [
  "429",
  "too many requests",
  "resource_exhausted",
  "rate limit exceeded",
  "rate_limit_exceeded",
  "quota exceeded",
];
const LOGIN_MARKERS = [
  "not logged in",
  "login required",
  "please login",
  "unauthenticated",
  "no active account",
  "sign in",
  "chatgpt authentication required",
  "authentication required",
];

/** 按文字认失败原因：403 优先（要手动解除），再 429，再未登录 */
export function classifyNonSuccess(jsonErr: string, stderr: string, stdout: string): ProbeParseOutcome | null {
  const combined = `${jsonErr}\n${stderr}\n${stdout}`.toLowerCase();
  if (!combined.trim()) return null;
  if (FORBIDDEN_MARKERS.some((m) => combined.includes(m))) return { kind: "tripped403", reason_code: "tos_or_forbidden_403" };
  if (STRICT_RATE_LIMIT_MARKERS.some((m) => combined.includes(m))) return { kind: "rate_limited429", reason_code: "rate_limited_429" };
  if (LOGIN_MARKERS.some((m) => combined.includes(m))) return { kind: "login_required" };
  if ((combined.includes("rate limit") || combined.includes("rate_limit")) && !combined.includes("read rate limit")) {
    return { kind: "rate_limited429", reason_code: "rate_limited_429" };
  }
  return null;
}

/**
 * 解析 macOS `scutil --proxy` 的输出，只取开着的系统代理。
 * P2PCLI 后台进程不一定带代理环境变量，官方 CLI 连不上网时靠它补上。
 */
export function parseMacosScutilProxy(output: string): [string, string][] {
  const lines = output.split(/\r?\n/);
  const field = (key: string): string | null => {
    for (const line of lines) {
      const trimmed = line.trim();
      if (!trimmed.startsWith(key)) continue;
      const rest = trimmed.slice(key.length).trimStart();
      if (!rest.startsWith(":")) continue;
      const val = rest.slice(1).trim();
      if (val) return val;
    }
    return null;
  };
  const envs: [string, string][] = [];
  const add = (enable: string, hostKey: string, portKey: string, scheme: string, names: [string, string]) => {
    const host = field(hostKey);
    const port = field(portKey);
    if (field(enable) === "1" && host && port) {
      const url = `${scheme}://${host}:${port}`;
      envs.push([names[0], url], [names[1], url]);
    }
  };
  add("HTTPEnable", "HTTPProxy", "HTTPPort", "http", ["HTTP_PROXY", "http_proxy"]);
  add("HTTPSEnable", "HTTPSProxy", "HTTPSPort", "http", ["HTTPS_PROXY", "https_proxy"]);
  add("SOCKSEnable", "SOCKSProxy", "SOCKSPort", "socks5", ["ALL_PROXY", "all_proxy"]);
  return envs;
}
