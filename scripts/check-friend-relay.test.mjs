import assert from "node:assert/strict";
import { test } from "node:test";
import {
  TTL_PRESETS,
  defaultFriendRelayGuardrails,
  formatBytesShort,
  formatDurationShort,
  gbToMb,
  isQuotaNearLimit,
  mbToGb,
  normalizeFriendRelayGuardrails,
  quotaPercent,
} from "../app/src/lib/friendRelay.ts";

test("quotaPercent and isQuotaNearLimit clamp and detect thresholds", () => {
  assert.equal(quotaPercent(0, 100), 0);
  assert.equal(quotaPercent(50, 0), 0);
  assert.equal(quotaPercent(-10, 100), 0);
  assert.equal(quotaPercent(85, 100), 85);
  assert.equal(quotaPercent(250, 100), 100);

  assert.equal(isQuotaNearLimit(80, 100), false);
  assert.equal(isQuotaNearLimit(85, 100), true);
  assert.equal(isQuotaNearLimit(100, 100), true);
  assert.equal(isQuotaNearLimit(100, 0), false);
});

test("formatBytesShort, mb/gb helpers and formatDurationShort", () => {
  assert.equal(formatBytesShort(0), "0 B");
  assert.equal(formatBytesShort(512), "512 B");
  assert.equal(formatBytesShort(1536), "1.50 KB");
  assert.equal(formatBytesShort(12 * 1024 * 1024), "12.0 MB");
  assert.equal(formatBytesShort(5 * 1024 ** 3), "5.00 GB");

  assert.equal(mbToGb(5120), 5);
  assert.equal(gbToMb(5), 5120);

  assert.equal(formatDurationShort(0), "0s");
  assert.equal(formatDurationShort(45), "45s");
  assert.equal(formatDurationShort(600), "10m");
  assert.equal(formatDurationShort(3720), "1h 2m");
  assert.equal(formatDurationShort(2 * 86400 + 3 * 3600), "2d 3h");
});

test("TTL_PRESETS and normalizeFriendRelayGuardrails enforce safe bounds", () => {
  assert.deepEqual(
    TTL_PRESETS.map((p) => p.secs),
    [3600, 86400, 7 * 86400, 30 * 86400],
  );

  const normalized = normalizeFriendRelayGuardrails({
    ...defaultFriendRelayGuardrails(),
    per_client_mbps: 30,
    total_mbps: 10,
    daily_quota_mb: 20480,
    monthly_quota_mb: 10240,
    max_concurrent_friends: 9,
    max_screen_mbps: 0,
    idle_start_hour: 27,
    idle_end_hour: -2,
  });
  assert.equal(normalized.per_client_mbps, 30);
  assert.equal(normalized.total_mbps, 30);
  assert.equal(normalized.daily_quota_mb, 20480);
  assert.equal(normalized.monthly_quota_mb, 20480);
  assert.equal(normalized.max_concurrent_friends, 5);
  assert.equal(normalized.max_screen_mbps, 1);
  assert.equal(normalized.idle_start_hour, 23);
  assert.equal(normalized.idle_end_hour, 0);
});
