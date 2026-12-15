import type {
  AgentQuotaSnapshot,
  QuotaMetricEntry,
  QuotaOverview,
  QuotaWindowEntry,
  RemotePeerQuotaStatus,
} from "../../api";

export type QuotaViewMode = "overview" | "device" | "agent";
export type QuotaGroupBy = "device" | "agent";
export type QuotaDisplayMode = "remaining_first" | "used_first";
export type QuotaVisibilityMode = "active_only" | "with_history" | "all";
export type QuotaSignalTier =
  | "live_quota"
  | "recent_usage"
  | "stale_archive"
  | "inactive";
export type QuotaSeverity = "normal" | "warn" | "high";

/** 被动用量日志在此窗口内（默认 7 天）视为「近期活跃」，超过则归入「历史归档」折叠，避免数月前旧记录霸占首屏 */
export const RECENT_ACTIVITY_WINDOW_SECS = 7 * 86400;
/** 预算类指标超过 30 天无任何更新时归入历史归档 */
export const BUDGET_STALE_CUTOFF_SECS = 30 * 86400;
/** 实时窗口快照 6 小时内视为新鲜 */
const LIVE_FRESH_WINDOW_SECS = 6 * 3600;

export interface QuotaGroupBucket {
  key: string;
  title: string;
  subtitle?: string;
  isLocal?: boolean;
  platform?: string;
  agentKind?: string;
  items: AgentQuotaSnapshot[];
}

export interface PartitionedQuotaBucket extends QuotaGroupBucket {
  focusItems: AgentQuotaSnapshot[];
  archiveItems: AgentQuotaSnapshot[];
  inactiveItems: AgentQuotaSnapshot[];
  /** 向后兼容字段：focusItems + archiveItems */
  activeItems: AgentQuotaSnapshot[];
  hasPinned: boolean;
  hasBreaker: boolean;
  liveCount: number;
  recentCount: number;
  peakUsedPercent: number;
  freshestCollectedAt: number;
}

export interface OrderedQuotaView {
  visibleBuckets: PartitionedQuotaBucket[];
  hiddenArchiveBuckets: PartitionedQuotaBucket[];
  hiddenEmptyBuckets: PartitionedQuotaBucket[];
  autoExpandedArchive: boolean;
  totalLiveCards: number;
  totalRecentCards: number;
  totalArchiveCards: number;
  totalActiveCards: number;
  totalInactiveCards: number;
}

export interface SmartQuotaOverview {
  heroItems: AgentQuotaSnapshot[];
  recentItems: AgentQuotaSnapshot[];
  archiveItems: AgentQuotaSnapshot[];
  inactiveItems: AgentQuotaSnapshot[];
  autoExpandedArchive: boolean;
  totalMatched: number;
  counts: {
    pinned: number;
    live: number;
    recent: number;
    archive: number;
    inactive: number;
  };
}

const TIER_RANK: Record<QuotaSignalTier, number> = {
  live_quota: 0,
  recent_usage: 1,
  stale_archive: 2,
  inactive: 3,
};

export function snapshotKey(snap: Pick<AgentQuotaSnapshot, "endpoint_id" | "agent_kind">): string {
  return `${snap.endpoint_id}:${snap.agent_kind}`;
}

export function clampPercent(usedPercent: number): number {
  if (!Number.isFinite(usedPercent)) return 0;
  return Math.max(0, Math.min(100, Math.round(usedPercent * 10) / 10));
}

export function remainingPercent(usedPercent: number): number {
  const used = clampPercent(usedPercent);
  return clampPercent(100 - used);
}

export function quotaBarSeverity(usedPercent: number): QuotaSeverity {
  if (!Number.isFinite(usedPercent)) return "normal";
  if (usedPercent >= 90) return "high";
  if (usedPercent >= 75) return "warn";
  return "normal";
}

export function budgetUsedPercent(metric: QuotaMetricEntry): number | null {
  if (metric.limit == null || !Number.isFinite(metric.limit) || metric.limit <= 0) {
    return null;
  }
  if (metric.used != null && Number.isFinite(metric.used)) {
    return clampPercent((metric.used / metric.limit) * 100);
  }
  if (metric.remaining != null && Number.isFinite(metric.remaining)) {
    return clampPercent(((metric.limit - metric.remaining) / metric.limit) * 100);
  }
  return null;
}

export function isSnapshotBreakerActive(
  snap: AgentQuotaSnapshot,
  nowSecs: number,
): boolean {
  if (snap.breaker_state.kind === "tripped403") return true;
  if (snap.breaker_state.kind === "backoff429") {
    return snap.breaker_state.retry_after > nowSecs;
  }
  return false;
}

export function hasActiveWindows(
  snap: AgentQuotaSnapshot,
  nowSecs: number,
): boolean {
  if (snap.availability === "expired" || snap.windows.length === 0) return false;
  return snap.windows.some((w) => w.resets_at == null || w.resets_at > nowSecs);
}

export function hasActiveBudget(
  snap: AgentQuotaSnapshot,
  nowSecs: number,
): boolean {
  const metrics = snap.metrics ?? [];
  const hasBudgetBar = metrics.some(
    (m) => m.kind === "budget" && budgetUsedPercent(m) !== null,
  );
  if (!hasBudgetBar) return false;
  if (snap.collected_at == null) return true;
  return Math.max(0, nowSecs - snap.collected_at) <= BUDGET_STALE_CUTOFF_SECS;
}

export function snapshotHasMeaningfulData(snap: AgentQuotaSnapshot): boolean {
  return (
    snap.availability === "ok" ||
    (snap.windows.length > 0 && snap.availability !== "expired") ||
    (snap.metrics?.length ?? 0) > 0
  );
}

/**
 * 品牌无关、设备名无关的客观信号分级：
 * - `live_quota`: 有未过期的百分比限额窗口（5h/7d/日/月等）或有效预算上限进度条
 * - `recent_usage`: 无限额窗口，但有真实消耗计量且近 7 天内有活跃记录
 * - `stale_archive`: 有历史统计或纯静态配置，但已超过 7 天未活跃
 * - `inactive`: 无数据 / 未配置 / 未安装 / 不支持被动读取
 */
export function classifySnapshotTier(
  snap: AgentQuotaSnapshot,
  nowSecs: number,
  recentWindowSecs: number = RECENT_ACTIVITY_WINDOW_SECS,
): QuotaSignalTier {
  if (hasActiveWindows(snap, nowSecs) || hasActiveBudget(snap, nowSecs)) {
    return "live_quota";
  }
  const metrics = snap.metrics ?? [];
  const hasUsage = metrics.some((m) => m.kind === "usage" || m.kind === "budget");
  if (hasUsage) {
    if (
      snap.collected_at != null &&
      Math.max(0, nowSecs - snap.collected_at) <= recentWindowSecs
    ) {
      return "recent_usage";
    }
    return "stale_archive";
  }
  if (metrics.length > 0 || snap.availability === "ok") {
    return "stale_archive";
  }
  return "inactive";
}

export function snapshotMaxUsedPercent(snap: AgentQuotaSnapshot): number {
  let peak = -1;
  for (const w of snap.windows) {
    const pct = clampPercent(w.used_percent);
    if (pct > peak) peak = pct;
  }
  for (const m of snap.metrics ?? []) {
    if (m.kind === "budget") {
      const pct = budgetUsedPercent(m);
      if (pct !== null && pct > peak) peak = pct;
    }
  }
  return peak;
}

export function snapshotIsActionableInactive(snap: AgentQuotaSnapshot): boolean {
  return (
    snap.availability === "no_snapshot" ||
    snap.availability === "not_authorized" ||
    snap.availability === "needs_login" ||
    snap.availability === "expired"
  );
}

/**
 * 通用信号优先排序器（绝不硬编码特定品牌或机器名顺序）：
 * 1. 用户置顶（⭐）永远最前
 * 2. 活跃 403/429 熔断告警紧随其后
 * 3. 信号分级：live_quota > recent_usage (<=7d) > stale_archive (>7d) > inactive
 * 4. live_quota 内部：新鲜度优先 -> 消耗压力（已用比例更高 / 正在活跃消耗者）优先 -> 最新采集时间
 * 5. recent_usage / stale_archive 内部：按最近活跃时间（新 -> 旧）排序，谁在用谁自动浮在最前
 * 6. inactive 内部：可一键配置 / 可授权项排在未安装 / 不支持之前
 */
export function compareSnapshotsByPriority(
  a: AgentQuotaSnapshot,
  b: AgentQuotaSnapshot,
  nowSecs: number,
  pinnedKeys: ReadonlySet<string> = new Set(),
): number {
  const pinA = pinnedKeys.has(snapshotKey(a));
  const pinB = pinnedKeys.has(snapshotKey(b));
  if (pinA !== pinB) return pinA ? -1 : 1;

  const brkA = isSnapshotBreakerActive(a, nowSecs);
  const brkB = isSnapshotBreakerActive(b, nowSecs);
  if (brkA !== brkB) return brkA ? -1 : 1;

  const tierA = classifySnapshotTier(a, nowSecs);
  const tierB = classifySnapshotTier(b, nowSecs);
  if (tierA !== tierB) return TIER_RANK[tierA] - TIER_RANK[tierB];

  const colA = a.collected_at ?? 0;
  const colB = b.collected_at ?? 0;

  if (tierA === "live_quota") {
    const freshA = !a.stale || (colA > 0 && nowSecs - colA <= LIVE_FRESH_WINDOW_SECS);
    const freshB = !b.stale || (colB > 0 && nowSecs - colB <= LIVE_FRESH_WINDOW_SECS);
    if (freshA !== freshB) return freshA ? -1 : 1;

    const peakA = snapshotMaxUsedPercent(a);
    const peakB = snapshotMaxUsedPercent(b);
    if (peakA !== peakB) return peakB - peakA;

    if (colA !== colB) return colB - colA;
  } else if (tierA === "recent_usage" || tierA === "stale_archive") {
    if (colA !== colB) return colB - colA;
    const mA = a.metrics?.length ?? 0;
    const mB = b.metrics?.length ?? 0;
    if (mA !== mB) return mB - mA;
  } else {
    const actA = snapshotIsActionableInactive(a);
    const actB = snapshotIsActionableInactive(b);
    if (actA !== actB) return actA ? -1 : 1;
  }

  if (a.is_local !== b.is_local) return a.is_local ? -1 : 1;
  const devCmp = a.device_name.localeCompare(b.device_name);
  if (devCmp !== 0) return devCmp;
  return a.agent_kind.localeCompare(b.agent_kind);
}

/**
 * 实时配额区（Zone 1）品牌亲和排布：
 * - 用户置顶项与熔断告警置最前
 * - 同品牌的跨机实时配额自动相邻并排（便于一眼横向对比多台机器的同一主力订阅）
 * - 品牌之间的顺序由各品牌内最高优先级的实时快照动态决定（零硬编码品牌偏好）
 */
export function orderHeroSnapshots(
  items: AgentQuotaSnapshot[],
  nowSecs: number,
  pinnedKeys: ReadonlySet<string> = new Set(),
): AgentQuotaSnapshot[] {
  const pinned: AgentQuotaSnapshot[] = [];
  const breakers: AgentQuotaSnapshot[] = [];
  const byBrand = new Map<string, AgentQuotaSnapshot[]>();

  for (const snap of items) {
    if (pinnedKeys.has(snapshotKey(snap))) {
      pinned.push(snap);
    } else if (isSnapshotBreakerActive(snap, nowSecs)) {
      breakers.push(snap);
    } else {
      const list = byBrand.get(snap.agent_kind);
      if (list) list.push(snap);
      else byBrand.set(snap.agent_kind, [snap]);
    }
  }

  pinned.sort((a, b) => compareSnapshotsByPriority(a, b, nowSecs, pinnedKeys));
  breakers.sort((a, b) => compareSnapshotsByPriority(a, b, nowSecs, pinnedKeys));

  const brandGroups = [...byBrand.values()].map((list) => {
    list.sort((a, b) => compareSnapshotsByPriority(a, b, nowSecs, pinnedKeys));
    return list;
  });
  brandGroups.sort((ga, gb) =>
    compareSnapshotsByPriority(ga[0], gb[0], nowSecs, pinnedKeys),
  );

  return [...pinned, ...breakers, ...brandGroups.flat()];
}

/** 多词快速筛选：支持空格分隔同时匹配设备名、工具名、模型名、窗口组名与摘要 */
export function matchesQuotaSearch(
  snap: AgentQuotaSnapshot,
  rawQuery: string,
): boolean {
  const trimmed = rawQuery.trim().toLowerCase();
  if (!trimmed) return true;
  const tokens = trimmed.split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return true;

  const parts: string[] = [
    snap.device_name,
    snap.agent_name,
    snap.agent_kind,
    snap.platform,
    snap.endpoint_id.slice(0, 8),
  ];
  if (snap.plan_summary) parts.push(snap.plan_summary);
  for (const w of snap.windows) {
    if (w.group) parts.push(w.group);
    if (w.label) parts.push(w.label);
  }
  for (const m of snap.metrics ?? []) {
    if (m.group) parts.push(m.group);
    parts.push(m.label);
    if (m.display_value) parts.push(m.display_value);
  }
  for (const model of snap.active_models ?? []) {
    parts.push(model);
  }
  const haystack = parts.join(" ").toLowerCase();
  return tokens.every((tok) => haystack.includes(tok));
}

export function buildSmartQuotaOverview(
  snapshots: AgentQuotaSnapshot[],
  nowSecs: number,
  options: {
    pinnedKeys?: ReadonlySet<string>;
    searchQuery?: string;
    recentWindowSecs?: number;
  } = {},
): SmartQuotaOverview {
  const pinnedKeys = options.pinnedKeys ?? new Set<string>();
  const query = options.searchQuery ?? "";
  const recentWindowSecs = options.recentWindowSecs ?? RECENT_ACTIVITY_WINDOW_SECS;

  const filtered = query.trim()
    ? snapshots.filter((s) => matchesQuotaSearch(s, query))
    : snapshots;

  const heroRaw: AgentQuotaSnapshot[] = [];
  const recentItems: AgentQuotaSnapshot[] = [];
  const archiveItems: AgentQuotaSnapshot[] = [];
  const inactiveItems: AgentQuotaSnapshot[] = [];

  let pinnedCount = 0;
  let liveCount = 0;

  for (const snap of filtered) {
    const pinned = pinnedKeys.has(snapshotKey(snap));
    const breaker = isSnapshotBreakerActive(snap, nowSecs);
    const tier = classifySnapshotTier(snap, nowSecs, recentWindowSecs);
    if (pinned) pinnedCount += 1;
    if (tier === "live_quota") liveCount += 1;

    if (pinned || breaker || tier === "live_quota") {
      heroRaw.push(snap);
    } else if (tier === "recent_usage") {
      recentItems.push(snap);
    } else if (tier === "stale_archive") {
      archiveItems.push(snap);
    } else {
      inactiveItems.push(snap);
    }
  }

  const heroItems = orderHeroSnapshots(heroRaw, nowSecs, pinnedKeys);
  recentItems.sort((a, b) => compareSnapshotsByPriority(a, b, nowSecs, pinnedKeys));
  archiveItems.sort((a, b) => compareSnapshotsByPriority(a, b, nowSecs, pinnedKeys));
  inactiveItems.sort((a, b) => compareSnapshotsByPriority(a, b, nowSecs, pinnedKeys));

  const autoExpandedArchive =
    heroItems.length === 0 && recentItems.length === 0 && archiveItems.length > 0;

  return {
    heroItems,
    recentItems,
    archiveItems,
    inactiveItems,
    autoExpandedArchive,
    totalMatched: filtered.length,
    counts: {
      pinned: pinnedCount,
      live: liveCount,
      recent: recentItems.length,
      archive: archiveItems.length,
      inactive: inactiveItems.length,
    },
  };
}

function compareBucketsBySignal(
  a: PartitionedQuotaBucket,
  b: PartitionedQuotaBucket,
  nowSecs: number,
  pinnedKeys: ReadonlySet<string>,
): number {
  if (a.hasPinned !== b.hasPinned) return a.hasPinned ? -1 : 1;
  if (a.hasBreaker !== b.hasBreaker) return a.hasBreaker ? -1 : 1;

  const hasLiveA = a.liveCount > 0;
  const hasLiveB = b.liveCount > 0;
  if (hasLiveA !== hasLiveB) return hasLiveA ? -1 : 1;
  if (hasLiveA && hasLiveB) {
    if (a.peakUsedPercent !== b.peakUsedPercent) {
      return b.peakUsedPercent - a.peakUsedPercent;
    }
    if (a.liveCount !== b.liveCount) return b.liveCount - a.liveCount;
    if (a.freshestCollectedAt !== b.freshestCollectedAt) {
      return b.freshestCollectedAt - a.freshestCollectedAt;
    }
  }

  const hasRecentA = a.recentCount > 0;
  const hasRecentB = b.recentCount > 0;
  if (hasRecentA !== hasRecentB) return hasRecentA ? -1 : 1;
  if (hasRecentA && hasRecentB) {
    if (a.freshestCollectedAt !== b.freshestCollectedAt) {
      return b.freshestCollectedAt - a.freshestCollectedAt;
    }
  }

  const hasArchiveA = a.archiveItems.length > 0;
  const hasArchiveB = b.archiveItems.length > 0;
  if (hasArchiveA !== hasArchiveB) return hasArchiveA ? -1 : 1;
  if (hasArchiveA && hasArchiveB) {
    if (a.freshestCollectedAt !== b.freshestCollectedAt) {
      return b.freshestCollectedAt - a.freshestCollectedAt;
    }
  }

  const topA = a.items[0];
  const topB = b.items[0];
  if (topA && topB) {
    const cmp = compareSnapshotsByPriority(topA, topB, nowSecs, pinnedKeys);
    if (cmp !== 0) return cmp;
  }

  if (Boolean(a.isLocal) !== Boolean(b.isLocal)) return a.isLocal ? -1 : 1;
  return a.title.localeCompare(b.title);
}

export function groupQuotaSnapshots(
  snapshots: AgentQuotaSnapshot[],
  groupBy: QuotaGroupBy,
  nowSecs: number = Math.floor(Date.now() / 1000),
  pinnedKeys: ReadonlySet<string> = new Set(),
): QuotaGroupBucket[] {
  const map = new Map<string, QuotaGroupBucket>();

  for (const snap of snapshots) {
    const key =
      groupBy === "device"
        ? `dev:${snap.endpoint_id}`
        : `agent:${snap.agent_kind}`;
    let bucket = map.get(key);
    if (!bucket) {
      bucket =
        groupBy === "device"
          ? {
              key,
              title: snap.device_name,
              subtitle: snap.endpoint_id.slice(0, 8),
              isLocal: snap.is_local,
              platform: snap.platform,
              items: [],
            }
          : {
              key,
              title: snap.agent_name,
              agentKind: snap.agent_kind,
              items: [],
            };
      map.set(key, bucket);
    }
    bucket.items.push(snap);
  }

  const buckets = [...map.values()];
  for (const b of buckets) {
    b.items.sort((a, c) => compareSnapshotsByPriority(a, c, nowSecs, pinnedKeys));
  }

  return buckets;
}

/**
 * 对「按机器」与「按 Agent 品牌」两种分组视图统一生效的信号分级排序与折叠：
 * - 桶内与桶间完全按真实信号强度排序（置顶 > 熔断 > 实时配额 > 近 7 天活跃 > 历史归档 > 无数据）
 * - 彻底摒弃按设备字母序或固定品牌表死排，保证主控机无活跃数据时远端活跃机器依然排在首屏
 * - `active_only` 模式下：仅有历史归档（>7 天）或完全无数据的分组各自折叠在底部，若全局无近期活跃则自动展开历史避免空白
 */
export function buildOrderedQuotaView(
  buckets: QuotaGroupBucket[],
  visibility: QuotaVisibilityMode,
  nowSecs: number = Math.floor(Date.now() / 1000),
  pinnedKeys: ReadonlySet<string> = new Set(),
  recentWindowSecs: number = RECENT_ACTIVITY_WINDOW_SECS,
): OrderedQuotaView {
  const partitionedAll: PartitionedQuotaBucket[] = [];
  let totalLiveCards = 0;
  let totalRecentCards = 0;
  let totalArchiveCards = 0;
  let totalInactiveCards = 0;

  for (const bucket of buckets) {
    const sorted = [...bucket.items].sort((a, b) =>
      compareSnapshotsByPriority(a, b, nowSecs, pinnedKeys),
    );
    const focusItems: AgentQuotaSnapshot[] = [];
    const archiveItems: AgentQuotaSnapshot[] = [];
    const inactiveItems: AgentQuotaSnapshot[] = [];

    let hasPinned = false;
    let hasBreaker = false;
    let liveCount = 0;
    let recentCount = 0;
    let peakUsedPercent = -1;
    let freshestCollectedAt = 0;

    for (const snap of sorted) {
      const pinned = pinnedKeys.has(snapshotKey(snap));
      const breaker = isSnapshotBreakerActive(snap, nowSecs);
      const tier = classifySnapshotTier(snap, nowSecs, recentWindowSecs);

      if (pinned) hasPinned = true;
      if (breaker) hasBreaker = true;
      if (tier === "live_quota") {
        liveCount += 1;
        totalLiveCards += 1;
        const p = snapshotMaxUsedPercent(snap);
        if (p > peakUsedPercent) peakUsedPercent = p;
      } else if (tier === "recent_usage") {
        recentCount += 1;
        totalRecentCards += 1;
      }

      if (snap.collected_at != null && snap.collected_at > freshestCollectedAt) {
        freshestCollectedAt = snap.collected_at;
      }

      if (pinned || breaker || tier === "live_quota" || tier === "recent_usage") {
        focusItems.push(snap);
      } else if (tier === "stale_archive") {
        archiveItems.push(snap);
        totalArchiveCards += 1;
      } else {
        inactiveItems.push(snap);
        totalInactiveCards += 1;
      }
    }

    partitionedAll.push({
      ...bucket,
      items: [...focusItems, ...archiveItems, ...inactiveItems],
      focusItems,
      archiveItems,
      inactiveItems,
      activeItems: [...focusItems, ...archiveItems],
      hasPinned,
      hasBreaker,
      liveCount,
      recentCount,
      peakUsedPercent,
      freshestCollectedAt,
    });
  }

  partitionedAll.sort((a, b) =>
    compareBucketsBySignal(a, b, nowSecs, pinnedKeys),
  );

  const focusBuckets = partitionedAll.filter((b) => b.focusItems.length > 0);
  const archiveOnlyBuckets = partitionedAll.filter(
    (b) => b.focusItems.length === 0 && b.archiveItems.length > 0,
  );
  const emptyBuckets = partitionedAll.filter(
    (b) => b.focusItems.length === 0 && b.archiveItems.length === 0,
  );

  const totalActiveCards = totalLiveCards + totalRecentCards + totalArchiveCards;

  if (visibility === "active_only") {
    if (focusBuckets.length > 0) {
      return {
        visibleBuckets: focusBuckets,
        hiddenArchiveBuckets: archiveOnlyBuckets,
        hiddenEmptyBuckets: emptyBuckets,
        autoExpandedArchive: false,
        totalLiveCards,
        totalRecentCards,
        totalArchiveCards,
        totalActiveCards,
        totalInactiveCards,
      };
    }
    if (archiveOnlyBuckets.length > 0) {
      return {
        visibleBuckets: archiveOnlyBuckets,
        hiddenArchiveBuckets: [],
        hiddenEmptyBuckets: emptyBuckets,
        autoExpandedArchive: true,
        totalLiveCards,
        totalRecentCards,
        totalArchiveCards,
        totalActiveCards,
        totalInactiveCards,
      };
    }
    return {
      visibleBuckets: emptyBuckets,
      hiddenArchiveBuckets: [],
      hiddenEmptyBuckets: [],
      autoExpandedArchive: false,
      totalLiveCards,
      totalRecentCards,
      totalArchiveCards,
      totalActiveCards,
      totalInactiveCards,
    };
  }

  if (visibility === "with_history") {
    const withData = [...focusBuckets, ...archiveOnlyBuckets];
    if (withData.length > 0) {
      return {
        visibleBuckets: withData,
        hiddenArchiveBuckets: [],
        hiddenEmptyBuckets: emptyBuckets,
        autoExpandedArchive: false,
        totalLiveCards,
        totalRecentCards,
        totalArchiveCards,
        totalActiveCards,
        totalInactiveCards,
      };
    }
  }

  return {
    visibleBuckets: partitionedAll,
    hiddenArchiveBuckets: [],
    hiddenEmptyBuckets: [],
    autoExpandedArchive: false,
    totalLiveCards,
    totalRecentCards,
    totalArchiveCards,
    totalActiveCards,
    totalInactiveCards,
  };
}

export function groupWindowsByModelGroup(
  windows: QuotaWindowEntry[],
): Array<{ groupName: string | null; windows: QuotaWindowEntry[] }> {
  const out: Array<{ groupName: string | null; windows: QuotaWindowEntry[] }> = [];
  for (const w of windows) {
    const g = w.group ?? null;
    const existing = out.find((entry) => entry.groupName === g);
    if (existing) {
      existing.windows.push(w);
    } else {
      out.push({ groupName: g, windows: [w] });
    }
  }
  // 将正在消耗（或有重置倒计时）的模型池组排在完全未消耗（0% 且无重置时间）的组前面
  out.sort((a, b) => {
    const untouchedA = windowGroupIsUntouched(a.windows);
    const untouchedB = windowGroupIsUntouched(b.windows);
    if (untouchedA !== untouchedB) return untouchedA ? 1 : -1;
    const maxA = Math.max(...a.windows.map((w) => clampPercent(w.used_percent)), 0);
    const maxB = Math.max(...b.windows.map((w) => clampPercent(w.used_percent)), 0);
    return maxB - maxA;
  });
  return out;
}

/** 该模型池组下所有窗口均未消耗（0% 且无重置倒计时），可用紧凑双栏条展示节省垂直空间 */
export function windowGroupIsUntouched(windows: QuotaWindowEntry[]): boolean {
  return (
    windows.length > 0 &&
    windows.every(
      (w) => clampPercent(w.used_percent) === 0 && w.resets_at == null,
    )
  );
}

export function groupMetricsByGroup(
  metrics: QuotaMetricEntry[],
): Array<{ groupName: string | null; metrics: QuotaMetricEntry[] }> {
  const out: Array<{ groupName: string | null; metrics: QuotaMetricEntry[] }> = [];
  for (const m of metrics) {
    const g = m.group ?? null;
    const existing = out.find((entry) => entry.groupName === g);
    if (existing) {
      existing.metrics.push(m);
    } else {
      out.push({ groupName: g, metrics: [m] });
    }
  }
  return out;
}

/** 从被动物料指标中挑出最核心的 1-2 条摘要与其余明细，避免单张卡片撑到 500px 破坏首屏密度 */
export function partitionCardMetrics(
  metrics: QuotaMetricEntry[],
  maxPrimary: number = 2,
): { primary: QuotaMetricEntry[]; extra: QuotaMetricEntry[] } {
  if (metrics.length <= maxPrimary) {
    return { primary: metrics, extra: [] };
  }
  const scored = metrics.map((m, idx) => {
    let score = 0;
    if (m.kind === "budget") score = 300;
    else if (m.kind === "usage" && !m.group) score = 200;
    else if (m.kind === "usage") score = 120;
    else score = 40; // info
    return { m, idx, score };
  });
  scored.sort((a, b) => b.score - a.score || a.idx - b.idx);
  const chosenIndices = new Set(scored.slice(0, maxPrimary).map((x) => x.idx));
  const primary: QuotaMetricEntry[] = [];
  const extra: QuotaMetricEntry[] = [];
  metrics.forEach((m, idx) => {
    if (chosenIndices.has(idx)) primary.push(m);
    else extra.push(m);
  });
  return { primary, extra };
}

/** 去除已经在指标标签中展示过的重复模型名，减少卡片底部视觉噪点 */
export function deduplicateActiveModels(
  activeModels: string[],
  renderedMetrics: QuotaMetricEntry[],
): string[] {
  if (activeModels.length === 0) return [];
  const shown = new Set(
    renderedMetrics.map((m) => m.label.trim().toLowerCase()),
  );
  return activeModels.filter((name) => !shown.has(name.trim().toLowerCase()));
}

export function summarizeDurationParts(secs: number): {
  unit: "seconds" | "minutes" | "hours" | "days";
  primary: number;
  secondary?: number;
} {
  const clean = Math.max(0, Math.floor(secs));
  if (clean < 60) return { unit: "seconds", primary: clean };
  const mins = Math.floor(clean / 60);
  if (mins < 60) return { unit: "minutes", primary: mins };
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hours < 24) {
    return { unit: "hours", primary: hours, secondary: remMins };
  }
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return { unit: "days", primary: days, secondary: remHours };
}

export function summarizePeerProbeCounts(peers: RemotePeerQuotaStatus[]): {
  okCount: number;
  skippedCount: number;
  offlineCount: number;
} {
  let okCount = 0;
  let skippedCount = 0;
  let offlineCount = 0;
  for (const p of peers) {
    if (p.state === "ok") {
      okCount += 1;
    } else if (
      p.state === "module_disabled" ||
      p.state === "old_version_or_unsupported" ||
      p.state === "not_paired"
    ) {
      skippedCount += 1;
    } else {
      offlineCount += 1;
    }
  }
  return { okCount, skippedCount, offlineCount };
}

export interface PeerProbeDetailCounts {
  okCount: number;
  disabledCount: number;
  legacyCount: number;
  notPairedCount: number;
  offlineCount: number;
  remoteManageableDisabledCount: number;
}

export function summarizePeerProbeDetails(
  peers: RemotePeerQuotaStatus[],
): PeerProbeDetailCounts {
  let okCount = 0;
  let disabledCount = 0;
  let legacyCount = 0;
  let notPairedCount = 0;
  let offlineCount = 0;
  let remoteManageableDisabledCount = 0;
  for (const p of peers) {
    switch (p.state) {
      case "ok":
        okCount += 1;
        break;
      case "module_disabled":
        disabledCount += 1;
        if (p.can_remote_manage) {
          remoteManageableDisabledCount += 1;
        }
        break;
      case "old_version_or_unsupported":
        legacyCount += 1;
        break;
      case "not_paired":
        notPairedCount += 1;
        break;
      default:
        offlineCount += 1;
        break;
    }
  }
  return {
    okCount,
    disabledCount,
    legacyCount,
    notPairedCount,
    offlineCount,
    remoteManageableDisabledCount,
  };
}

export function bucketHasActiveQuota(items: AgentQuotaSnapshot[]): boolean {
  return items.some(snapshotHasMeaningfulData);
}

export function orderDeviceBucketsForDisplay(
  buckets: QuotaGroupBucket[],
): QuotaGroupBucket[] {
  const active: QuotaGroupBucket[] = [];
  const inactive: QuotaGroupBucket[] = [];
  for (const bucket of buckets) {
    if (bucketHasActiveQuota(bucket.items)) {
      active.push(bucket);
    } else {
      inactive.push(bucket);
    }
  }
  return [...active, ...inactive];
}

export function hasActiveBreaker(overview: QuotaOverview | null, nowSecs: number): boolean {
  if (!overview) return false;
  return overview.snapshots.some((s) => isSnapshotBreakerActive(s, nowSecs));
}
