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
  buildSmartQuotaOverview,
  clampPercent,
  classifySnapshotTier,
  deduplicateActiveModels,
  groupMetricsByGroup,
  groupQuotaSnapshots,
  groupWindowsByModelGroup,
  hasActiveBreaker,
  matchesQuotaSearch,
  orderDeviceBucketsForDisplay,
  partitionCardMetrics,
  quotaBarSeverity,
  remainingPercent,
  snapshotHasMeaningfulData,
  snapshotKey,
  summarizePeerProbeCounts,
  summarizePeerProbeDetails,
  windowGroupIsUntouched,
} from "../app/src/modules/agentQuota/quotaHelpers.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const NOW = 1_797_350_000;
const HOUR = 3600;
const DAY = 86400;

function makeSnap(overrides = {}) {
  return {
    endpoint_id: "local-ep-1234",
    device_name: "MacBook Pro",
    platform: "macos",
    agent_kind: "claude",
    agent_name: "Claude Code",
    windows: [
      { group: null, label: "5 小时", minutes: 300, used_percent: 34, resets_at: NOW + 3 * HOUR },
    ],
    metrics: [],
    active_models: [],
    source_tier: "passive_file",
    availability: "ok",
    collected_at: NOW - 300,
    stale: false,
    breaker_state: { kind: "normal" },
    cooldown_until: null,
    tier1_authorized: false,
    last_error_code: null,
    is_local: true,
    ...overrides,
  };
}

test("signal-aware grouping beats alphabetical device names and hardcoded agent order", () => {
  // Real-world regression scenario: local DESKTOP-Zhan99 only has a 286-day fossil Codex log,
  // LAPTOP & seoul-1 have 22–109d fossils, while x/y Mac Minis hold live 6m-old quotas and <=7d usage.
  const snaps = [
    makeSnap({
      endpoint_id: "win-desktop",
      device_name: "DESKTOP-Zhan99",
      platform: "windows",
      agent_kind: "codex",
      agent_name: "Codex",
      windows: [],
      metrics: [{ label: "历史会话 Token", kind: "usage", unit: "tokens", used: 229e6, display_value: "229.79M" }],
      collected_at: NOW - 286 * DAY,
      stale: true,
      is_local: true,
    }),
    makeSnap({
      endpoint_id: "win-desktop",
      device_name: "DESKTOP-Zhan99",
      platform: "windows",
      agent_kind: "gemini",
      agent_name: "Gemini CLI",
      windows: [],
      availability: "unsupported_passive",
      collected_at: null,
      is_local: true,
    }),
    makeSnap({
      endpoint_id: "win-laptop",
      device_name: "LAPTOP-CSGODF0K",
      platform: "windows",
      agent_kind: "codebuddy",
      agent_name: "CodeBuddy",
      windows: [],
      metrics: [{ label: "近期累计 Token", kind: "usage", unit: "tokens", used: 16e6, display_value: "16.16M" }],
      collected_at: NOW - 53 * DAY,
      stale: true,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "seoul-1",
      device_name: "seoul-1 (Ubuntu)",
      platform: "linux",
      agent_kind: "omp",
      agent_name: "Oh-My-Pi (OMP)",
      windows: [],
      metrics: [{ label: "会话消耗汇总", kind: "usage", unit: "tokens", used: 16300, display_value: "16.3K tokens" }],
      collected_at: NOW - 22 * DAY,
      stale: true,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "mac-xlx",
      device_name: "xlx的Mac mini",
      platform: "macos",
      agent_kind: "claude",
      agent_name: "Claude Code",
      windows: [],
      metrics: [{ label: "历史会话 Token", kind: "usage", unit: "tokens", used: 5.2e6, display_value: "5.22M" }],
      collected_at: NOW - 33 * DAY,
      stale: true,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "mac-xlx",
      device_name: "xlx的Mac mini",
      platform: "macos",
      agent_kind: "omp",
      agent_name: "Oh-My-Pi (OMP)",
      windows: [],
      metrics: [{ label: "会话消耗汇总", kind: "usage", unit: "usd", used: 0.01, display_value: "82.2K tokens" }],
      collected_at: NOW - 15 * HOUR,
      stale: true,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "mac-xlx",
      device_name: "xlx的Mac mini",
      platform: "macos",
      agent_kind: "antigravity",
      agent_name: "Antigravity CLI",
      windows: [
        { group: "Gemini Models", label: "5 小时", minutes: 300, used_percent: 11.7, resets_at: NOW + 3 * HOUR },
        { group: "Gemini Models", label: "7 天", minutes: 10080, used_percent: 32.2, resets_at: NOW + 4 * DAY },
      ],
      source_tier: "official_cli",
      collected_at: NOW - 360,
      stale: false,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "mac-yan",
      device_name: "yanchongwen的Mac mini",
      platform: "macos",
      agent_kind: "claude",
      agent_name: "Claude Code",
      windows: [],
      metrics: [{ label: "历史活动缓存", kind: "usage", unit: "requests", used: 463, display_value: "463 条消息" }],
      collected_at: NOW - 172 * DAY,
      stale: true,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "mac-yan",
      device_name: "yanchongwen的Mac mini",
      platform: "macos",
      agent_kind: "codebuddy",
      agent_name: "CodeBuddy",
      windows: [],
      metrics: [{ label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 3.41e6, display_value: "3.41M" }],
      collected_at: NOW - 31 * HOUR,
      stale: true,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "mac-yan",
      device_name: "yanchongwen的Mac mini",
      platform: "macos",
      agent_kind: "antigravity",
      agent_name: "Antigravity CLI",
      windows: [
        { group: "Gemini Models", label: "5 小时", minutes: 300, used_percent: 0.0, resets_at: NOW + 5 * HOUR },
        { group: "Gemini Models", label: "7 天", minutes: 10080, used_percent: 7.2, resets_at: NOW + 2 * DAY },
      ],
      source_tier: "official_cli",
      collected_at: NOW - 360,
      stale: false,
      is_local: false,
    }),
  ];

  // 1. Smart Overview: BOTH live quotas appear side-by-side at top, recent <=7d right below, >7d archived cleanly!
  const smart = buildSmartQuotaOverview(snaps, NOW);
  assert.deepEqual(
    smart.heroItems.map((s) => `${s.device_name}:${s.agent_kind}`),
    ["xlx的Mac mini:antigravity", "yanchongwen的Mac mini:antigravity"],
  );
  assert.deepEqual(
    smart.recentItems.map((s) => `${s.device_name}:${s.agent_kind}`),
    ["xlx的Mac mini:omp", "yanchongwen的Mac mini:codebuddy"],
  );
  // Historical archive ordered newest -> oldest (22d -> 33d -> 53d -> 172d -> 286d)
  assert.deepEqual(
    smart.archiveItems.map((s) => `${s.device_name}:${s.agent_kind}`),
    [
      "seoul-1 (Ubuntu):omp",
      "xlx的Mac mini:claude",
      "LAPTOP-CSGODF0K:codebuddy",
      "yanchongwen的Mac mini:claude",
      "DESKTOP-Zhan99:codex",
    ],
  );
  assert.equal(smart.inactiveItems.length, 1);
  assert.equal(smart.autoExpandedArchive, false);

  // 2. By Device + active_only: Mac Minis jump ahead of dormant local DESKTOP-Zhan99 & LAPTOP/seoul-1!
  const byDevice = buildOrderedQuotaView(
    groupQuotaSnapshots(snaps, "device", NOW),
    "active_only",
    NOW,
  );
  assert.deepEqual(
    byDevice.visibleBuckets.map((b) => b.title),
    ["xlx的Mac mini", "yanchongwen的Mac mini"],
  );
  // Inside each Mac Mini, live Antigravity comes BEFORE recent usage, and 33d/172d Claude is archived!
  assert.deepEqual(
    byDevice.visibleBuckets[0].focusItems.map((s) => s.agent_kind),
    ["antigravity", "omp"],
  );
  assert.deepEqual(
    byDevice.visibleBuckets[1].focusItems.map((s) => s.agent_kind),
    ["antigravity", "codebuddy"],
  );
  assert.deepEqual(
    byDevice.hiddenArchiveBuckets.map((b) => b.title),
    ["seoul-1 (Ubuntu)", "LAPTOP-CSGODF0K", "DESKTOP-Zhan99"],
  );

  // 3. By Agent + active_only: Live Antigravity jumps to #1, followed by recent OMP & CodeBuddy; stale brands folded!
  const byAgent = buildOrderedQuotaView(
    groupQuotaSnapshots(snaps, "agent", NOW),
    "active_only",
    NOW,
  );
  assert.deepEqual(
    byAgent.visibleBuckets.map((b) => b.agentKind),
    ["antigravity", "omp", "codebuddy"],
  );
  assert.deepEqual(
    byAgent.hiddenArchiveBuckets.map((b) => b.agentKind),
    ["claude", "codex"],
  );
  assert.deepEqual(
    byAgent.hiddenEmptyBuckets.map((b) => b.agentKind),
    ["gemini"],
  );
});

test("universal brand-agnostic rules work identically for Claude/Codex users, Budget users, Archive fallback, Pinning & Search", () => {
  // User B: Claude Max + Codex Plus across 2 machines (ZERO Antigravity!)
  const claudeCodexSnaps = [
    makeSnap({
      endpoint_id: "box-a",
      device_name: "Box A",
      agent_kind: "codex",
      agent_name: "Codex",
      windows: [{ group: null, label: "5 小时", minutes: 300, used_percent: 82.0, resets_at: NOW + 2 * HOUR }],
      collected_at: NOW - 120,
      is_local: false,
    }),
    makeSnap({
      endpoint_id: "box-b",
      device_name: "Box B",
      agent_kind: "claude",
      agent_name: "Claude Code",
      windows: [{ group: null, label: "5 小时", minutes: 300, used_percent: 45.0, resets_at: NOW + 3 * HOUR }],
      collected_at: NOW - 100,
      is_local: true,
    }),
    makeSnap({
      endpoint_id: "box-b",
      device_name: "Box B",
      agent_kind: "codex",
      agent_name: "Codex",
      windows: [{ group: null, label: "5 小时", minutes: 300, used_percent: 15.0, resets_at: NOW + 4 * HOUR }],
      collected_at: NOW - 180,
      is_local: true,
    }),
    makeSnap({
      endpoint_id: "box-a",
      device_name: "Box A",
      agent_kind: "claude",
      agent_name: "Claude Code",
      windows: [{ group: null, label: "5 小时", minutes: 300, used_percent: 12.0, resets_at: NOW + 3 * HOUR }],
      collected_at: NOW - 200,
      is_local: false,
    }),
  ];
  const smartB = buildSmartQuotaOverview(claudeCodexSnaps, NOW);
  // Codex brand has higher peak urgency (82% > 45%), so BOTH Codex cards sit side-by-side FIRST, followed by BOTH Claude cards side-by-side!
  assert.deepEqual(
    smartB.heroItems.map((s) => `${s.agent_kind}@${s.device_name}`),
    ["codex@Box A", "codex@Box B", "claude@Box B", "claude@Box A"],
  );

  // User C: Pure Budget (CC-Switch daily USD limit) + Recent Kiro (2h ago) + 60d old log
  const budgetAndKiro = [
    makeSnap({
      endpoint_id: "dev-1",
      device_name: "Studio",
      agent_kind: "cc_switch",
      agent_name: "CC-Switch",
      windows: [],
      metrics: [
        { label: "日预算", kind: "budget", unit: "usd", used: 18, limit: 50, remaining: 32, display_value: "$18/$50" },
      ],
      collected_at: NOW - 600,
    }),
    makeSnap({
      endpoint_id: "dev-1",
      device_name: "Studio",
      agent_kind: "kiro",
      agent_name: "Kiro",
      windows: [],
      metrics: [{ label: "近 24 小时积分", kind: "usage", unit: "credits", used: 14.5, display_value: "14.5 credits" }],
      collected_at: NOW - 2 * HOUR,
    }),
    makeSnap({
      endpoint_id: "dev-1",
      device_name: "Studio",
      agent_kind: "opencode",
      agent_name: "OpenCode",
      windows: [],
      metrics: [{ label: "历史消息消耗", kind: "usage", unit: "tokens", used: 10000, display_value: "10K" }],
      collected_at: NOW - 60 * DAY,
    }),
  ];
  assert.equal(classifySnapshotTier(budgetAndKiro[0], NOW), "live_quota");
  assert.equal(classifySnapshotTier(budgetAndKiro[1], NOW), "recent_usage");
  assert.equal(classifySnapshotTier(budgetAndKiro[2], NOW), "stale_archive");

  // User pinning: pinning the 60d OpenCode archive elevates it straight to Zone 1 heroItems!
  const pinned = new Set([snapshotKey(budgetAndKiro[2])]);
  const smartPinned = buildSmartQuotaOverview(budgetAndKiro, NOW, { pinnedKeys: pinned });
  assert.deepEqual(
    smartPinned.heroItems.map((s) => s.agent_kind),
    ["opencode", "cc_switch"],
  );
  assert.equal(smartPinned.archiveItems.length, 0);

  // Archive-only fallback: never show blank screen when ZERO live & ZERO recent
  const archiveOnly = [budgetAndKiro[2]];
  const smartFallback = buildSmartQuotaOverview(archiveOnly, NOW);
  assert.equal(smartFallback.autoExpandedArchive, true);
  assert.equal(smartFallback.archiveItems.length, 1);

  // Multi-token search matches device + model/window group across tiers
  assert.equal(matchesQuotaSearch(claudeCodexSnaps[0], "box a codex"), true);
  assert.equal(matchesQuotaSearch(claudeCodexSnaps[0], "box-b codex"), false);
  assert.equal(matchesQuotaSearch(claudeCodexSnaps[1], "box b claude"), true);
});

test("quota helper severity thresholds, window grouping, metric partitioning, model dedup, peer counts, and breaker checks", () => {
  assert.equal(quotaBarSeverity(20), "normal");
  assert.equal(quotaBarSeverity(75), "warn");
  assert.equal(quotaBarSeverity(90), "high");
  assert.equal(clampPercent(120), 100);
  assert.equal(clampPercent(-5), 0);
  assert.equal(remainingPercent(21.4), 78.6);
  assert.equal(remainingPercent(120), 0);

  // Active group sorts ahead of untouched 0% group; untouched detection works cleanly
  const grouped = groupWindowsByModelGroup([
    { group: "Claude and GPT models", minutes: 300, used_percent: 0, resets_at: null },
    { group: "Claude and GPT models", minutes: 10080, used_percent: 0, resets_at: null },
    { group: "Gemini Models", minutes: 300, used_percent: 5.1, resets_at: NOW + 3600 },
    { group: "Gemini Models", minutes: 10080, used_percent: 12.4, resets_at: NOW + 5 * DAY },
  ]);
  assert.equal(grouped.length, 2);
  assert.equal(grouped[0].groupName, "Gemini Models");
  assert.equal(windowGroupIsUntouched(grouped[0].windows), false);
  assert.equal(grouped[1].groupName, "Claude and GPT models");
  assert.equal(windowGroupIsUntouched(grouped[1].windows), true);

  // Metric partitioning keeps cards compact (<=2 headline metrics visible, rest collapsible)
  const { primary, extra } = partitionCardMetrics(
    [
      { group: null, label: "已配置线路", kind: "info", unit: "text", display_value: "a · b" },
      { group: null, label: "会话消耗汇总", kind: "usage", unit: "usd", used: 1.2 },
      { group: "模型调用统计", label: "glm-5.3-flash", kind: "usage", unit: "tokens", used: 9000 },
      { group: "模型调用统计", label: "qwen4", kind: "usage", unit: "tokens", used: 8000 },
    ],
    2,
  );
  assert.equal(primary.length, 2);
  assert.equal(primary[0].label, "会话消耗汇总");
  assert.equal(extra.length, 2);

  // Deduplicate active models already shown as metric labels
  assert.deepEqual(
    deduplicateActiveModels(
      ["glm-5.3-flash", "qwen4", "claude-opus-5-5"],
      [{ label: "glm-5.3-flash", kind: "usage", unit: "tokens" }],
    ),
    ["qwen4", "claude-opus-5-5"],
  );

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

  const groupedMetrics = groupMetricsByGroup([
    { group: "预算", label: "日预算", kind: "budget", unit: "usd", used: 10, limit: 50 },
    { group: "预算", label: "月预算", kind: "budget", unit: "usd", used: 20, limit: 100 },
    { group: null, label: "近 7 天 Token", kind: "usage", unit: "tokens", used: 5000 },
  ]);
  assert.equal(groupedMetrics.length, 2);
  assert.equal(groupedMetrics[0].metrics.length, 2);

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
    NOW,
  );
  assert.equal(bucketHasActiveQuota(emptyLocalPlusActiveRemote[0].items), false);
  const reordered = orderDeviceBucketsForDisplay(emptyLocalPlusActiveRemote);
  assert.equal(reordered[0].title, "M2Canary");
  assert.equal(reordered[1].title, "DESKTOP-Zhan99");

  assert.equal(snapshotHasMeaningfulData(makeSnap()), true);
  assert.equal(
    snapshotHasMeaningfulData(makeSnap({ windows: [], metrics: [], availability: "no_snapshot" })),
    false,
  );

  assert.equal(
    hasActiveBreaker(
      {
        module_enabled: true,
        generated_at: NOW,
        config: {
          tier1_providers: {},
          auto_refresh_enabled: false,
          auto_refresh_interval_secs: 900,
          min_cooldown_secs: 900,
        },
        snapshots: [
          makeSnap({
            breaker_state: { kind: "tripped403", tripped_at: NOW - 10, reason_code: "tos_or_forbidden_403" },
          }),
        ],
        peers: [],
        refresh_outcome: { attempted: false, skipped_reasons: [] },
      },
      NOW,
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
