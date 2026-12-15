import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  bucketHasActiveQuota,
  budgetUsedPercent,
  buildOrderedQuotaView,
  clampPercent,
  groupMetricsByGroup,
  groupQuotaSnapshots,
  groupWindowsByModelGroup,
  hasActiveBreaker,
  orderDeviceBucketsForDisplay,
  quotaBarSeverity,
  remainingPercent,
  snapshotHasMeaningfulData,
  summarizePeerProbeCounts,
  summarizePeerProbeDetails,
} from "../app/src/modules/agentQuota/quotaHelpers.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function makeSnap(overrides = {}) {
  return {
    endpoint_id: "local-ep-1234",
    device_name: "MacBook Pro",
    platform: "macos",
    agent_kind: "claude",
    agent_name: "Claude Code",
    windows: [
      { group: null, label: "5 小时", minutes: 300, used_percent: 34, resets_at: 2000 },
    ],
    source_tier: "passive_file",
    availability: "ok",
    collected_at: 1000,
    stale: false,
    breaker_state: { kind: "normal" },
    cooldown_until: null,
    tier1_authorized: false,
    last_error_code: null,
    is_local: true,
    ...overrides,
  };
}

test("quota grouping sorts local machine first and groups cleanly by device or brand", () => {
  const snaps = [
    makeSnap({
      endpoint_id: "remote-1",
      device_name: "Win Workstation",
      platform: "windows",
      agent_kind: "codex",
      agent_name: "Codex",
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "local-1",
      device_name: "My Mac",
      agent_kind: "gemini",
      agent_name: "Gemini CLI",
      is_local: true,
    }),
    makeSnap({
      endpoint_id: "local-1",
      device_name: "My Mac",
      agent_kind: "claude",
      agent_name: "Claude Code",
      is_local: true,
    }),
  ];

  const byDevice = groupQuotaSnapshots(snaps, "device");
  assert.equal(byDevice.length, 2);
  assert.equal(byDevice[0].title, "My Mac");
  assert.deepEqual(
    byDevice[0].items.map((i) => i.agent_kind),
    ["claude", "gemini"],
  );

  const byAgent = groupQuotaSnapshots(snaps, "agent");
  assert.deepEqual(
    byAgent.map((b) => b.agentKind),
    ["claude", "codex", "gemini"],
  );
});

test("quota helper severity thresholds, model groups, peer counts, and breaker checks", () => {
  assert.equal(quotaBarSeverity(20), "normal");
  assert.equal(quotaBarSeverity(75), "warn");
  assert.equal(quotaBarSeverity(90), "high");
  assert.equal(clampPercent(120), 100);
  assert.equal(clampPercent(-5), 0);

  const grouped = groupWindowsByModelGroup([
    { group: "Gemini Models", minutes: 300, used_percent: 5.1 },
    { group: "Gemini Models", minutes: 10080, used_percent: 12.4 },
    { group: "Claude and GPT models", minutes: 300, used_percent: 0 },
  ]);
  assert.equal(grouped.length, 2);
  assert.equal(grouped[0].windows.length, 2);

  const counts = summarizePeerProbeCounts([
    { endpoint_id: "1", device_name: "A", platform: "macos", state: "ok", snapshot_count: 2, collected_at: 1 },
    { endpoint_id: "2", device_name: "B", platform: "windows", state: "module_disabled", snapshot_count: 0, collected_at: 1 },
    { endpoint_id: "3", device_name: "C", platform: "linux", state: "old_version_or_unsupported", snapshot_count: 0, collected_at: 1 },
    { endpoint_id: "4", device_name: "D", platform: "macos", state: "offline", snapshot_count: 0, collected_at: 1 },
  ]);
  assert.deepEqual(counts, { okCount: 1, skippedCount: 2, offlineCount: 1 });

  const details = summarizePeerProbeDetails([
    { endpoint_id: "1", device_name: "A", platform: "macos", state: "ok", snapshot_count: 2, collected_at: 1, trusted: true, can_remote_manage: true },
    { endpoint_id: "2", device_name: "B", platform: "windows", state: "module_disabled", snapshot_count: 0, collected_at: 1, trusted: true, can_remote_manage: true },
    { endpoint_id: "3", device_name: "C", platform: "linux", state: "module_disabled", snapshot_count: 0, collected_at: 1, trusted: false, can_remote_manage: false },
    { endpoint_id: "4", device_name: "D", platform: "macos", state: "old_version_or_unsupported", snapshot_count: 0, collected_at: 1 },
    { endpoint_id: "5", device_name: "E", platform: "windows", state: "offline", snapshot_count: 0, collected_at: 1 },
  ]);
  assert.deepEqual(details, {
    okCount: 1,
    disabledCount: 2,
    legacyCount: 1,
    notPairedCount: 0,
    offlineCount: 1,
    remoteManageableDisabledCount: 1,
  });

  const emptyLocalPlusActiveRemote = groupQuotaSnapshots(
    [
      makeSnap({
        endpoint_id: "win-local",
        device_name: "DESKTOP-Zhan99",
        platform: "windows",
        availability: "expired",
        windows: [{ group: null, label: "5 小时", minutes: 300, used_percent: 0, resets_at: 100 }],
        is_local: true,
      }),
      makeSnap({
        endpoint_id: "mac-remote",
        device_name: "M2Canary",
        platform: "macos",
        availability: "ok",
        is_local: false,
      }),
    ],
    "device",
  );
  assert.equal(emptyLocalPlusActiveRemote[0].isLocal, true);
  assert.equal(bucketHasActiveQuota(emptyLocalPlusActiveRemote[0].items), false);
  const reordered = orderDeviceBucketsForDisplay(emptyLocalPlusActiveRemote);
  assert.equal(reordered[0].title, "M2Canary");
  assert.equal(reordered[1].title, "DESKTOP-Zhan99");

  assert.equal(
    hasActiveBreaker(
      {
        module_enabled: true,
        generated_at: 100,
        config: {
          tier1_providers: {},
          auto_refresh_enabled: false,
          auto_refresh_interval_secs: 900,
          min_cooldown_secs: 900,
        },
        snapshots: [
          makeSnap({
            breaker_state: { kind: "tripped403", tripped_at: 90, reason_code: "tos_or_forbidden_403" },
          }),
        ],
        peers: [],
        refresh_outcome: { attempted: false, skipped_reasons: [] },
      },
      100,
    ),
    true,
  );
});

test("AgentQuotaPanel honors HeroUI conditional AlertDialog and zero isDisabled on Switch", () => {
  const panelSrc = readFileSync(
    path.join(root, "app/src/modules/agentQuota/AgentQuotaPanel.tsx"),
    "utf8",
  );
  const cardSrc = readFileSync(
    path.join(root, "app/src/modules/agentQuota/QuotaCard.tsx"),
    "utf8",
  );

  assert.doesNotMatch(panelSrc, /<Switch[\s\S]*?isDisabled/);
  assert.match(panelSrc, /\{confirmTier1\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
  assert.match(panelSrc, /\{confirmRemoteTier1\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
  assert.match(panelSrc, /\{confirmPurge\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
  assert.match(cardSrc, /\{confirmReset\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
});

test("production bundle keeps AgentQuotaPanel lazy chunk separate from main entry", () => {
  const assetsDir = path.join(root, "app/dist/assets");
  if (!existsSync(assetsDir)) {
    const res = spawnSync("pnpm", ["run", "build:web"], {
      cwd: root,
      encoding: "utf8",
      shell: process.platform === "win32",
    });
    assert.equal(res.status, 0, res.stderr || res.stdout);
  }
  const files = readdirSync(assetsDir);
  const quotaChunk = files.find((f) => /^AgentQuotaPanel-.*\.js$/.test(f));
  const mainEntry = files.find((f) => /^index-.*\.js$/.test(f));
  assert.ok(quotaChunk, "missing lazy AgentQuotaPanel chunk");
  assert.ok(mainEntry, "missing main index entry");

  const mainCode = readFileSync(path.join(assetsDir, mainEntry), "utf8");
  assert.equal(
    mainCode.includes("Tier-1 官方 CLI 探针授权与防封号频控"),
    false,
    "main bundle must not inline AgentQuotaPanel body",
  );
});

test("remainingPercent, budgetUsedPercent, snapshotHasMeaningfulData, and buildOrderedQuotaView", () => {
  assert.equal(remainingPercent(21.4), 78.6);
  assert.equal(remainingPercent(120), 0);
  assert.equal(remainingPercent(-5), 100);

  assert.equal(
    budgetUsedPercent({
      label: "日预算",
      kind: "budget",
      unit: "usd",
      used: 18.4,
      limit: 50,
      remaining: 31.6,
    }),
    36.8,
  );
  assert.equal(
    budgetUsedPercent({
      label: "Token",
      kind: "usage",
      unit: "tokens",
      used: 1000,
      limit: null,
      remaining: null,
    }),
    null,
  );

  // Metric-only snapshots (OMP / Kiro / CC-Switch) count as meaningful active data
  const ompMetricOnly = makeSnap({
    endpoint_id: "mac-1",
    device_name: "Mac 1",
    agent_kind: "omp",
    agent_name: "OMP",
    windows: [],
    metrics: [
      {
        group: "模型调用统计",
        label: "glm-5.3-flash",
        kind: "usage",
        unit: "tokens",
        used: 91200,
        display_value: "91.2K out",
      },
    ],
    availability: "ok",
    is_local: true,
  });
  const emptyGemini = makeSnap({
    endpoint_id: "mac-1",
    device_name: "Mac 1",
    agent_kind: "gemini",
    agent_name: "Gemini CLI",
    windows: [],
    metrics: [],
    availability: "unsupported_passive",
    is_local: true,
  });
  const emptyWinClaude = makeSnap({
    endpoint_id: "win-empty",
    device_name: "Empty Win",
    platform: "windows",
    agent_kind: "claude",
    agent_name: "Claude Code",
    windows: [],
    metrics: [],
    availability: "no_snapshot",
    is_local: false,
  });
  const activeWinKiro = makeSnap({
    endpoint_id: "win-laptop",
    device_name: "Laptop",
    platform: "windows",
    agent_kind: "kiro",
    agent_name: "Kiro CLI",
    windows: [],
    metrics: [
      {
        group: "积分消耗",
        label: "近 7 天 Credits",
        kind: "usage",
        unit: "credits",
        used: 12.5,
        display_value: "12.50 credits",
      },
    ],
    availability: "ok",
    is_local: false,
  });

  assert.equal(snapshotHasMeaningfulData(ompMetricOnly), true);
  assert.equal(snapshotHasMeaningfulData(emptyGemini), false);
  assert.equal(snapshotHasMeaningfulData(emptyWinClaude), false);
  assert.equal(snapshotHasMeaningfulData(activeWinKiro), true);

  const groupedMetrics = groupMetricsByGroup([
    { group: "预算", label: "日预算", kind: "budget", unit: "usd", used: 10, limit: 50 },
    { group: "预算", label: "月预算", kind: "budget", unit: "usd", used: 20, limit: 100 },
    { group: null, label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 5000 },
  ]);
  assert.equal(groupedMetrics.length, 2);
  assert.equal(groupedMetrics[0].metrics.length, 2);

  const snaps = [emptyWinClaude, emptyGemini, ompMetricOnly, activeWinKiro];

  // 1. By device + active_only: active machines first, empty machine collapsed to hiddenEmptyBuckets, empty card hidden inside Mac 1
  const devActiveOnly = buildOrderedQuotaView(groupQuotaSnapshots(snaps, "device"), "active_only");
  assert.equal(devActiveOnly.totalActiveCards, 2);
  assert.equal(devActiveOnly.totalInactiveCards, 2);
  assert.equal(devActiveOnly.visibleBuckets.length, 2);
  assert.equal(devActiveOnly.hiddenEmptyBuckets.length, 1);
  assert.equal(devActiveOnly.hiddenEmptyBuckets[0].title, "Empty Win");
  assert.equal(devActiveOnly.visibleBuckets[0].title, "Mac 1");
  assert.equal(devActiveOnly.visibleBuckets[0].activeItems.length, 1);
  assert.equal(devActiveOnly.visibleBuckets[0].inactiveItems.length, 1);

  // 2. By agent + active_only: active brands first, empty brands (Claude / Gemini) collapsed to hiddenEmptyBuckets!
  const agentActiveOnly = buildOrderedQuotaView(groupQuotaSnapshots(snaps, "agent"), "active_only");
  assert.deepEqual(
    agentActiveOnly.visibleBuckets.map((b) => b.agentKind),
    ["omp", "kiro"],
  );
  assert.deepEqual(
    agentActiveOnly.hiddenEmptyBuckets.map((b) => b.agentKind),
    ["claude", "gemini"],
  );

  // 3. By agent + dim_inactive: all buckets visible, active brands strictly sorted ahead of empty brands
  const agentDim = buildOrderedQuotaView(groupQuotaSnapshots(snaps, "agent"), "dim_inactive");
  assert.equal(agentDim.hiddenEmptyBuckets.length, 0);
  assert.deepEqual(
    agentDim.visibleBuckets.map((b) => b.agentKind),
    ["omp", "kiro", "claude", "gemini"],
  );
});
