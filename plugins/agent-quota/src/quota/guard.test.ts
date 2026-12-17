// 护栏的单元测试：冷却、429 退避、403 熔断、没装 / 超时不锁 15 分钟、Codex 不出两张卡。
// 用例照 canary crates/core/tests/agent_quota.rs 的 tier1_* 和 codex_tier1_* 搬过来。
// 运行：node --test plugins/agent-quota/src/quota/*.test.ts（只在另外两台电脑上跑）

import assert from "node:assert/strict";
import test from "node:test";
import {
  applyProbeOutcome,
  assembleSnapshots,
  BACKOFF_429_TIERS_SECS,
  buildTier1Snapshot,
  defaultGuardState,
  evaluateTier1Gate,
  FAILURE_RETRY_COOLDOWN_SECS,
  MIN_TIER1_COOLDOWN_SECS,
  normalizeGuardState,
  recordAttemptStart,
  resetProviderBreaker,
  type DeviceGuardState,
} from "./guard.ts";
import { passiveToSnapshot, readCodexQuota } from "./passive.ts";
import { cliOutput, parseAgyUsageOutput, parseCodexRateLimitsOutput, type CliExecOutput } from "./probe.ts";
import type { DeviceRef } from "./types.ts";

const DEVICE: DeviceRef = { id: "ep-local", name: "TestMac", platform: "macos", local: true };

function agySuccess(): CliExecOutput {
  return cliOutput({
    exit_code: 0,
    stdout: JSON.stringify({
      status: "SUCCESS",
      command: {
        data: {
          groups: [{
            name: "Gemini Models",
            buckets: [
              { id: "gemini-5h", window: "5h", remaining_fraction: 0.9, reset_time: "2030-01-01T00:00:00Z" },
              { id: "gemini-weekly", window: "weekly", remaining_fraction: 0.8, reset_time: "2030-01-07T00:00:00Z" },
            ],
          }],
        },
      },
    }),
  });
}

/** 模拟用户点一次“查一次”：过护栏 → 记冷却 → 跑（假的）CLI → 记结果。返回有没有真的跑 */
function manualRefresh(guard: DeviceGuardState, out: CliExecOutput, now: number, provider: "antigravity" | "codex" = "antigravity"): boolean {
  const st = guard.providers[provider];
  if (evaluateTier1Gate(st, now).kind !== "allowed") return false;
  recordAttemptStart(st, now, "t");
  const outcome = provider === "antigravity" ? parseAgyUsageOutput(out, now) : parseCodexRateLimitsOutput(out, now);
  applyProbeOutcome(st, outcome, now);
  return true;
}

test("默认不授权；授权后才跑；15 分钟冷却跨“重开”仍然有效", () => {
  const t0 = 1_765_700_000;
  let guard = defaultGuardState();
  assert.equal(manualRefresh(guard, agySuccess(), t0), false);
  assert.equal(buildTier1Snapshot("antigravity", guard.providers.antigravity, DEVICE, t0).availability, "not_authorized");

  guard.providers.antigravity.enabled = true;
  assert.equal(manualRefresh(guard, agySuccess(), t0), true);
  const snap = buildTier1Snapshot("antigravity", guard.providers.antigravity, DEVICE, t0);
  assert.equal(snap.availability, "ok");
  assert.equal(snap.cooldown_until, t0 + MIN_TIER1_COOLDOWN_SECS);

  // 5 分钟后被冷却拦住
  assert.deepEqual(evaluateTier1Gate(guard.providers.antigravity, t0 + 300), { kind: "cooldown", cooldown_until: t0 + MIN_TIER1_COOLDOWN_SECS });
  assert.equal(manualRefresh(guard, agySuccess(), t0 + 300), false);

  // 存进 storage 再读出来（模拟关掉插件重开），10 分钟时依然冷却
  guard = normalizeGuardState(JSON.parse(JSON.stringify(guard)));
  assert.equal(manualRefresh(guard, agySuccess(), t0 + 600), false);

  // 满 15 分钟放行
  assert.equal(manualRefresh(guard, agySuccess(), t0 + MIN_TIER1_COOLDOWN_SECS), true);
});

test("429：1h → 6h → 24h 退避，期间手动也不跑", () => {
  const rl = cliOutput({ exit_code: 1, stderr: "HTTP 429 Too Many Requests (RESOURCE_EXHAUSTED)" });
  const guard = defaultGuardState();
  guard.providers.antigravity.enabled = true;
  const t0 = 1_765_700_000;

  assert.equal(manualRefresh(guard, rl, t0), true);
  assert.deepEqual(guard.providers.antigravity.breaker, {
    kind: "backoff429",
    tripped_at: t0,
    retry_after: t0 + BACKOFF_429_TIERS_SECS[0],
    consecutive_hits: 1,
    tier_secs: 3600,
    reason_code: "rate_limited_429",
  });
  assert.equal(manualRefresh(guard, rl, t0 + 1800), false);

  const t1 = t0 + 3600;
  assert.equal(manualRefresh(guard, rl, t1), true);
  assert.deepEqual(guard.providers.antigravity.breaker, {
    kind: "backoff429",
    tripped_at: t1,
    retry_after: t1 + BACKOFF_429_TIERS_SECS[1],
    consecutive_hits: 2,
    tier_secs: 21600,
    reason_code: "rate_limited_429",
  });

  const t2 = t1 + 21600;
  assert.equal(manualRefresh(guard, rl, t2), true);
  assert.equal(guard.providers.antigravity.breaker.kind, "backoff429");
  if (guard.providers.antigravity.breaker.kind === "backoff429") {
    assert.equal(guard.providers.antigravity.breaker.tier_secs, 86400);
    assert.equal(guard.providers.antigravity.breaker.consecutive_hits, 3);
  }
  // 第 4 次还是 24h
  const t3 = t2 + 86400;
  assert.equal(manualRefresh(guard, rl, t3), true);
  if (guard.providers.antigravity.breaker.kind === "backoff429") assert.equal(guard.providers.antigravity.breaker.tier_secs, 86400);
});

test("403 违反条款：一直停着，手动解除后恢复", () => {
  const forbidden = cliOutput({ exit_code: 1, stdout: '{"status":"ERROR","error":{"code":403,"message":"Terms of Service violation"}}' });
  const guard = defaultGuardState();
  guard.providers.antigravity.enabled = true;
  const t0 = 1_765_700_000;

  assert.equal(manualRefresh(guard, forbidden, t0), true);
  const snap = buildTier1Snapshot("antigravity", guard.providers.antigravity, DEVICE, t0);
  assert.equal(snap.availability, "breaker_tripped");
  assert.deepEqual(snap.breaker_state, { kind: "tripped403", tripped_at: t0, reason_code: "tos_or_forbidden_403" });

  // 48 小时后还是不跑
  assert.equal(manualRefresh(guard, agySuccess(), t0 + 48 * 3600), false);

  const tReset = t0 + 48 * 3600;
  resetProviderBreaker(guard.providers.antigravity, tReset);
  assert.equal(guard.providers.antigravity.cooldown_until, null);
  assert.equal(manualRefresh(guard, agySuccess(), tReset), true);
  const recovered = buildTier1Snapshot("antigravity", guard.providers.antigravity, DEVICE, tReset);
  assert.equal(recovered.availability, "ok");
  assert.deepEqual(recovered.breaker_state, { kind: "normal" });
});

test("没装、没登录不进冷却；超时只退避 60 秒；成功后恢复 15 分钟冷却", () => {
  const guard = defaultGuardState();
  guard.providers.antigravity.enabled = true;
  const st = guard.providers.antigravity;
  const t0 = 1_765_700_000;

  assert.equal(manualRefresh(guard, cliOutput({ not_found: true }), t0), true);
  let snap = buildTier1Snapshot("antigravity", st, DEVICE, t0);
  assert.equal(snap.availability, "cli_not_found");
  assert.equal(snap.cooldown_until, null);

  assert.equal(manualRefresh(guard, cliOutput({ exit_code: 1, stderr: "not logged in" }), t0 + 5), true);
  snap = buildTier1Snapshot("antigravity", st, DEVICE, t0 + 5);
  assert.equal(snap.availability, "needs_login");
  assert.equal(snap.cooldown_until, null);

  const tTo = t0 + 10;
  assert.equal(manualRefresh(guard, cliOutput({ timed_out: true }), tTo), true);
  snap = buildTier1Snapshot("antigravity", st, DEVICE, tTo);
  assert.equal(snap.availability, "error");
  assert.equal(snap.last_error_code, "timeout");
  assert.equal(snap.cooldown_until, tTo + FAILURE_RETRY_COOLDOWN_SECS);

  assert.equal(manualRefresh(guard, agySuccess(), tTo + 30), false);

  const tOk = tTo + FAILURE_RETRY_COOLDOWN_SECS;
  assert.equal(manualRefresh(guard, agySuccess(), tOk), true);
  snap = buildTier1Snapshot("antigravity", st, DEVICE, tOk);
  assert.equal(snap.availability, "ok");
  assert.equal(snap.cooldown_until, tOk + MIN_TIER1_COOLDOWN_SECS);
});

test("Codex 探针结果并进同一张卡，不出两张 Codex 卡", () => {
  const now = 1_797_300_000;
  const guard = defaultGuardState();
  const passive = [passiveToSnapshot(readCodexQuota(null, now), DEVICE)];

  // 没授权：只有一张被动卡，探针不跑
  const before = assembleSnapshots(passive, guard, DEVICE, now);
  assert.equal(before.filter((s) => s.agent_kind === "codex").length, 1);
  assert.equal(manualRefresh(guard, cliOutput({}), now, "codex"), false);

  guard.providers.codex.enabled = true;
  const out = cliOutput({
    exit_code: 0,
    stdout: `{"id":1,"result":{}}\n{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":31.0,"windowDurationMins":300,"resetsAt":${now + 3600}},"secondary":{"usedPercent":12.5,"windowDurationMins":10080,"resetsAt":${now + 86400}}}}}`,
  });
  assert.equal(manualRefresh(guard, out, now, "codex"), true);
  const after = assembleSnapshots(passive, guard, DEVICE, now);
  const cards = after.filter((s) => s.agent_kind === "codex");
  assert.equal(cards.length, 1);
  assert.equal(cards[0]!.availability, "ok");
  assert.equal(cards[0]!.source_tier, "official_cli");
  assert.equal(cards[0]!.tier1_authorized, true);
  assert.equal(cards[0]!.windows[0]!.used_percent, 31);
  assert.equal(cards[0]!.windows[1]!.used_percent, 12.5);
  // Antigravity 只有探针卡
  assert.equal(after.filter((s) => s.agent_kind === "antigravity").length, 1);
});

test("被动卡更新时保留被动卡，只带上探针的冷却和熔断", () => {
  const now = 1_797_300_000;
  const guard = defaultGuardState();
  guard.providers.codex.enabled = true;
  guard.providers.codex.cooldown_until = now + 100;
  const fresh = passiveToSnapshot(
    {
      agent_kind: "codex",
      availability: "ok",
      windows: [{ minutes: 300, used_percent: 50, resets_at: now + 600 }],
      collected_at: now - 5,
      stale: false,
      note_code: null,
    },
    DEVICE,
  );
  const [card] = assembleSnapshots([fresh], guard, DEVICE, now).filter((s) => s.agent_kind === "codex");
  assert.equal(card!.source_tier, "passive_file");
  assert.equal(card!.tier1_authorized, true);
  assert.equal(card!.cooldown_until, now + 100);
});

test("storage 里读出来的残缺状态会补齐", () => {
  const s = normalizeGuardState({ providers: { codex: { enabled: true } } });
  assert.equal(s.providers.codex.enabled, true);
  assert.deepEqual(s.providers.codex.breaker, { kind: "normal" });
  assert.equal(s.providers.antigravity.enabled, false);
  assert.equal(normalizeGuardState(null).providers.codex.enabled, false);
});
