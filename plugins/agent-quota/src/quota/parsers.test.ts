// 解析器的单元测试，用例照 canary 的 crates/core/tests/agent_quota.rs、passive.rs、probe.rs 搬过来。
// 运行：node --test plugins/agent-quota/src/quota/*.test.ts（只在另外两台电脑上跑）

import assert from "node:assert/strict";
import test from "node:test";
import {
  parseCodexRolloutText,
  pickLatestCodexCandidate,
  readClaudeQuota,
  readCodexQuota,
  readGeminiQuota,
  tailText,
} from "./passive.ts";
import {
  classifyNonSuccess,
  cliOutput,
  parseAgyUsageOutput,
  parseCodexRateLimitsOutput,
  parseMacosScutilProxy,
} from "./probe.ts";
import { parseJsonTimestamp, parseRfc3339Secs } from "./time.ts";

test("RFC 3339 解析：时区、毫秒、闰年", () => {
  assert.equal(parseRfc3339Secs("1970-01-01T00:00:00Z"), 0);
  assert.equal(parseRfc3339Secs("2026-12-14T15:10:00Z"), 1797261000);
  assert.equal(parseRfc3339Secs("2026-12-14T23:10:00.987+08:00"), 1797261000);
  assert.equal(parseRfc3339Secs("2026-12-14T23:10:00+0800"), 1797261000);
  assert.equal(parseRfc3339Secs("2024-02-29T12:00:00Z"), 1709208000);
  assert.equal(parseRfc3339Secs("2025-02-29T12:00:00Z"), null);
  assert.equal(parseRfc3339Secs("not-a-timestamp"), null);
  assert.equal(parseJsonTimestamp(1797261000), 1797261000);
  assert.equal(parseJsonTimestamp(1797261000123), 1797261000);
  assert.equal(parseJsonTimestamp(null), null);
});

test("Claude 快照：解析两个窗口，50 分钟前的标成不新鲜", () => {
  const now = 1_797_261_000;
  const text = JSON.stringify({
    rate_limits: {
      five_hour: { used_percentage: 34.2, resets_at: now + 1800 },
      seven_day: { used_percentage: 71.0, resets_at: now + 86400 },
    },
    at: "2026-12-14T14:20:00Z",
  });
  const r = readClaudeQuota(text, 0, now);
  assert.equal(r.availability, "ok");
  assert.equal(r.stale, true);
  assert.equal(r.windows.length, 2);
  assert.equal(r.windows[0]!.used_percent, 34.2);
  assert.equal(r.windows[0]!.minutes, 300);
  assert.equal(r.windows[1]!.minutes, 10080);

  const fresh = readClaudeQuota(text.replace("2026-12-14T14:20:00Z", "2026-12-14T15:00:00Z"), 0, now);
  assert.equal(fresh.stale, false);
});

test("Claude 快照：文件不存在、坏 JSON、窗口全过期", () => {
  const now = 1_797_261_000;
  assert.equal(readClaudeQuota(null, 0, now).availability, "no_snapshot");
  assert.equal(readClaudeQuota(null, 0, now).note_code, "claude_statusline_not_configured");
  const bad = readClaudeQuota("{oops", now - 10, now);
  assert.equal(bad.availability, "error");
  assert.equal(bad.note_code, "invalid_snapshot_json");
  const expired = readClaudeQuota(
    JSON.stringify({ rate_limits: { five_hour: { used_percentage: 10, resets_at: now - 1 } }, at: now - 60 }),
    0,
    now,
  );
  assert.equal(expired.availability, "expired");
  assert.equal(readClaudeQuota(JSON.stringify({ foo: 1 }), now - 5, now).note_code, "missing_rate_limits");
});

test("Gemini：没有显式缓存就是不支持被动读取（不碰 oauth 凭据）", () => {
  const now = 1_797_261_000;
  const r = readGeminiQuota(null, 0, now);
  assert.equal(r.availability, "unsupported_passive");
  assert.equal(r.windows.length, 0);
  const cached = readGeminiQuota(
    JSON.stringify({ rate_limits: { five_hour: { remaining_fraction: 0.25, resets_at: now + 60 } }, at: now }),
    0,
    now,
  );
  assert.equal(cached.availability, "ok");
  assert.equal(cached.windows[0]!.used_percent, 75);
});

test("Codex：按日志里的事件时间挑最新，不被延迟的文件修改时间误导（NTFS）", () => {
  const now = 1_797_261_000; // 2026-12-14T15:10:00Z
  const r5 = now + 3600;
  const r7 = now + 86400;
  const line = (ts: string, p: number, s: number) =>
    JSON.stringify({
      timestamp: ts,
      type: "event_msg",
      payload: {
        type: "token_count",
        rate_limits: {
          primary: { used_percent: p, window_minutes: 300, resets_at: r5 },
          secondary: { used_percent: s, window_minutes: 10080, resets_at: r7 },
        },
      },
    });
  // A：文件修改时间很新（5 秒前），但事件是 1 小时前
  const a = parseCodexRolloutText(`${line("2026-12-14T14:10:00Z", 11, 4)}\n`, "rollout-a.jsonl", now - 5);
  // B：修改时间停在 2 小时前，事件是 10 秒前
  const b = parseCodexRolloutText(`${line("2026-12-14T15:09:50Z", 67.5, 22)}\n`, "rollout-b.jsonl", now - 7200);
  assert.ok(a && b);
  const best = pickLatestCodexCandidate([a, b]);
  const read = readCodexQuota(best, now);
  assert.equal(read.availability, "ok");
  assert.equal(read.collected_at, now - 10);
  assert.equal(read.stale, false);
  assert.equal(read.windows[0]!.used_percent, 67.5);
  assert.equal(read.windows[1]!.used_percent, 22);
});

test("Codex：倒着找最后一条带额度的事件，跳过半截行；rate_limits_by_limit_id 分组", () => {
  const now = 1_797_261_000;
  const text = [
    '{"partial":',
    JSON.stringify({ timestamp: now - 100, rate_limits: { primary: { used_percent: 5 } } }),
    JSON.stringify({ timestamp: now - 50, type: "other" }),
  ].join("\n");
  const c = parseCodexRolloutText(text, "x.jsonl", 0);
  assert.equal(c?.event_ts, now - 100);
  assert.equal(c?.windows[0]!.used_percent, 5);

  const grouped = parseCodexRolloutText(
    JSON.stringify({
      ts: now,
      payload: {
        rate_limits: { other: 1 },
        rate_limits_by_limit_id: {
          codex: { primary: { usedPercent: 10, windowDurationMins: 300 } },
          "gpt-5-pro": { limitName: "GPT-5 Pro", secondary: { usedPercent: 40 } },
        },
      },
    }),
    "y.jsonl",
    0,
  );
  assert.equal(grouped?.windows.length, 2);
  assert.equal(grouped?.windows[0]!.group, null);
  assert.equal(grouped?.windows[1]!.group, "GPT-5 Pro");
  assert.equal(grouped?.windows[1]!.minutes, 10080);

  assert.equal(readCodexQuota(null, now).note_code, "codex_no_session_ratelimits");
  assert.equal(tailText("abcdef", 3), "def");
});

function agyJson(reset5h: string, resetWeekly: string, desc = "Within each group, models share a weekly limit and a 5-hour limit.") {
  return cliOutput({
    exit_code: 0,
    stdout: JSON.stringify({
      conversation_id: "",
      status: "SUCCESS",
      command: {
        name: "usage",
        data: {
          description: desc,
          groups: [
            {
              name: "Gemini Models",
              buckets: [
                { id: "gemini-weekly", name: "Weekly Limit Remaining", window: "weekly", remaining_fraction: 0.8762611746788025, reset_time: resetWeekly },
                { id: "gemini-5h", name: "Five Hour Limit Remaining", window: "5h", remaining_fraction: 0.9485859274864197, reset_time: reset5h },
              ],
            },
            {
              name: "Claude and GPT models",
              buckets: [
                { id: "3p-weekly", name: "Weekly Limit Remaining", window: "weekly", remaining_fraction: 1.0 },
                { id: "3p-5h", name: "Five Hour Limit Remaining", window: "5h", remaining_fraction: 1.0 },
              ],
            },
          ],
        },
      },
    }),
  });
}

test("agy usage --json：真实的多分组格式", () => {
  const now = 1_765_700_000;
  const r = parseAgyUsageOutput(agyJson("2026-12-20T00:00:13Z", "2026-12-21T00:00:13Z"), now);
  assert.equal(r.kind, "ok");
  if (r.kind !== "ok") return;
  assert.equal(r.windows.length, 4);
  assert.equal(r.windows[0]!.group, "Gemini Models");
  assert.equal(r.windows[0]!.minutes, 300);
  assert.equal(r.windows[0]!.used_percent, 5.1);
  assert.equal(r.windows[1]!.minutes, 10080);
  assert.equal(r.windows[1]!.used_percent, 12.4);
  assert.equal(r.windows[2]!.group, "Claude and GPT models");
  assert.equal(r.windows[2]!.used_percent, 0);

  // 退出码 0 且 status=SUCCESS 时，描述里出现 403 / 429 也不当熔断
  const tricky = parseAgyUsageOutput(agyJson("2026-12-20T00:00:13Z", "2026-12-21T00:00:13Z", "mention 403 and 429 safely"), now);
  assert.equal(tricky.kind, "ok");
});

test("agy：403 违反条款、429 限流、未登录、没装、超时", () => {
  const now = 1_765_700_000;
  assert.deepEqual(
    parseAgyUsageOutput(cliOutput({ exit_code: 1, stdout: '{"status":"ERROR","error":{"code":403,"message":"Terms of Service violation"}}' }), now),
    { kind: "tripped403", reason_code: "tos_or_forbidden_403" },
  );
  assert.deepEqual(
    parseAgyUsageOutput(cliOutput({ exit_code: 1, stderr: "HTTP 429 Too Many Requests (RESOURCE_EXHAUSTED)" }), now),
    { kind: "rate_limited429", reason_code: "rate_limited_429" },
  );
  assert.deepEqual(parseAgyUsageOutput(cliOutput({ exit_code: 1, stderr: "not logged in" }), now), { kind: "login_required" });
  assert.deepEqual(parseAgyUsageOutput(cliOutput({ not_found: true }), now), { kind: "not_found" });
  assert.deepEqual(parseAgyUsageOutput(cliOutput({ timed_out: true }), now), { kind: "timed_out" });
  assert.deepEqual(parseAgyUsageOutput(cliOutput({ exit_code: 0, stdout: "hello" }), now), { kind: "error", reason_code: "invalid_output" });
  assert.deepEqual(parseAgyUsageOutput(cliOutput({ exit_code: 2 }), now), { kind: "error", reason_code: "cli_failed" });
});

test("codex app-server：成功、要登录、429", () => {
  const now = 1_797_300_000;
  const ok = parseCodexRateLimitsOutput(
    cliOutput({
      exit_code: 0,
      stdout: `{"id":1,"result":{"codexHome":"/tmp/.codex"}}\n{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":24.5,"windowDurationMins":300,"resetsAt":${now + 3600}},"secondary":{"usedPercent":8.0,"windowDurationMins":10080,"resetsAt":${now + 86400}}}}}`,
    }),
    now,
  );
  assert.equal(ok.kind, "ok");
  if (ok.kind === "ok") {
    assert.equal(ok.windows.length, 2);
    assert.equal(ok.windows[0]!.minutes, 300);
    assert.equal(ok.windows[0]!.used_percent, 24.5);
    assert.equal(ok.windows[1]!.minutes, 10080);
    assert.equal(ok.windows[1]!.used_percent, 8);
  }

  const auth = parseCodexRateLimitsOutput(
    cliOutput({
      exit_code: 0,
      stdout: '{"id":1,"result":{"codexHome":"/tmp"}}\n{"error":{"code":-32600,"message":"chatgpt authentication required to read rate limits"},"id":2}',
    }),
    now,
  );
  assert.deepEqual(auth, { kind: "login_required" });

  assert.deepEqual(
    parseCodexRateLimitsOutput(cliOutput({ exit_code: 1, stderr: "HTTP 429 Too Many Requests" }), now),
    { kind: "rate_limited429", reason_code: "rate_limited_429" },
  );
  assert.deepEqual(
    parseCodexRateLimitsOutput(cliOutput({ exit_code: 0, stdout: '{"id":2,"result":{}}' }), now),
    { kind: "error", reason_code: "codex_no_ratelimits" },
  );
});

test("失败文字分类：“read rate limits” 不算 429", () => {
  assert.equal(classifyNonSuccess("", "", ""), null);
  assert.equal(classifyNonSuccess("failed to read rate limits", "", ""), null);
  assert.deepEqual(classifyNonSuccess("rate limit hit", "", ""), { kind: "rate_limited429", reason_code: "rate_limited_429" });
  assert.deepEqual(classifyNonSuccess("", "Forbidden", ""), { kind: "tripped403", reason_code: "tos_or_forbidden_403" });
});

test("scutil --proxy：只取开着的 HTTP / HTTPS / SOCKS 代理", () => {
  const sample = `<dictionary> {
  FTPPassive : 1
  HTTPEnable : 1
  HTTPPort : 7890
  HTTPProxy : 127.0.0.1
  HTTPSEnable : 1
  HTTPSPort : 7890
  HTTPSProxy : 127.0.0.1
  SOCKSEnable : 0
  SOCKSPort : 1080
  SOCKSProxy : 127.0.0.1
}`;
  assert.deepEqual(parseMacosScutilProxy(sample), [
    ["HTTP_PROXY", "http://127.0.0.1:7890"],
    ["http_proxy", "http://127.0.0.1:7890"],
    ["HTTPS_PROXY", "http://127.0.0.1:7890"],
    ["https_proxy", "http://127.0.0.1:7890"],
  ]);
});
