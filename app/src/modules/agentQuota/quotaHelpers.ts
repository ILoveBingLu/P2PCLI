import type {
  AgentQuotaSnapshot,
  QuotaMetricEntry,
  QuotaOverview,
  QuotaWindowEntry,
  RemotePeerQuotaStatus,
} from "../../api";

export type QuotaGroupBy = "device" | "agent";
export type QuotaDisplayMode = "remaining_first" | "used_first";
export type QuotaVisibilityMode = "active_only" | "dim_inactive" | "all";
export type QuotaSeverity = "normal" | "warn" | "high";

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
  activeItems: AgentQuotaSnapshot[];
  inactiveItems: AgentQuotaSnapshot[];
}

export interface OrderedQuotaView {
  visibleBuckets: PartitionedQuotaBucket[];
  hiddenEmptyBuckets: PartitionedQuotaBucket[];
  totalActiveCards: number;
  totalInactiveCards: number;
}

const AGENT_ORDER: Record<string, number> = {
  claude: 0,
  codex: 1,
  antigravity: 2,
  codebuddy: 3,
  omp: 4,
  kiro: 5,
  opencode: 6,
  cc_switch: 7,
  cursor: 8,
  gemini: 9,
};

function agentRank(kind: string): number {
  return AGENT_ORDER[kind] ?? 99;
}

export function snapshotHasMeaningfulData(snap: AgentQuotaSnapshot): boolean {
  return (
    snap.availability === "ok" ||
    (snap.windows.length > 0 && snap.availability !== "expired") ||
    (snap.metrics?.length ?? 0) > 0
  );
}

export function groupQuotaSnapshots(
  snapshots: AgentQuotaSnapshot[],
  groupBy: QuotaGroupBy,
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
    b.items.sort((a, c) => {
      if (groupBy === "device") {
        const rankDiff = agentRank(a.agent_kind) - agentRank(c.agent_kind);
        return rankDiff !== 0 ? rankDiff : a.agent_kind.localeCompare(c.agent_kind);
      }
      if (a.is_local !== c.is_local) return a.is_local ? -1 : 1;
      return a.device_name.localeCompare(c.device_name);
    });
  }

  buckets.sort((a, c) => {
    if (groupBy === "device") {
      if (Boolean(a.isLocal) !== Boolean(c.isLocal)) return a.isLocal ? -1 : 1;
      return a.title.localeCompare(c.title);
    }
    const rankDiff =
      agentRank(a.agentKind ?? "") - agentRank(c.agentKind ?? "");
    return rankDiff !== 0 ? rankDiff : a.title.localeCompare(c.title);
  });

  return buckets;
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
  return out;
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

/**
 * 对「按机器」与「按 Agent 品牌」两种视图统一生效的排序与过滤：
 * - 桶内永远把有真实数据的项排在前面、空白/未配置项排在后面；
 * - 桶间永远把有数据的分组排在前面；
 * - 在 `active_only` 模式下，完全无数据的空分组收进 `hiddenEmptyBuckets` 供底部一行折叠展开。
 */
export function buildOrderedQuotaView(
  buckets: QuotaGroupBucket[],
  visibility: QuotaVisibilityMode,
): OrderedQuotaView {
  const activeBuckets: PartitionedQuotaBucket[] = [];
  const emptyBuckets: PartitionedQuotaBucket[] = [];
  let totalActiveCards = 0;
  let totalInactiveCards = 0;

  for (const bucket of buckets) {
    const activeItems: AgentQuotaSnapshot[] = [];
    const inactiveItems: AgentQuotaSnapshot[] = [];
    for (const snap of bucket.items) {
      if (snapshotHasMeaningfulData(snap)) {
        activeItems.push(snap);
      } else {
        inactiveItems.push(snap);
      }
    }
    totalActiveCards += activeItems.length;
    totalInactiveCards += inactiveItems.length;

    const partitioned: PartitionedQuotaBucket = {
      ...bucket,
      items: [...activeItems, ...inactiveItems],
      activeItems,
      inactiveItems,
    };
    if (activeItems.length > 0) {
      activeBuckets.push(partitioned);
    } else {
      emptyBuckets.push(partitioned);
    }
  }

  if (visibility === "active_only" && activeBuckets.length > 0) {
    return {
      visibleBuckets: activeBuckets,
      hiddenEmptyBuckets: emptyBuckets,
      totalActiveCards,
      totalInactiveCards,
    };
  }

  return {
    visibleBuckets: [...activeBuckets, ...emptyBuckets],
    hiddenEmptyBuckets: [],
    totalActiveCards,
    totalInactiveCards,
  };
}

export function hasActiveBreaker(overview: QuotaOverview | null, nowSecs: number): boolean {
  if (!overview) return false;
  return overview.snapshots.some((s) => {
    if (s.breaker_state.kind === "tripped403") return true;
    if (s.breaker_state.kind === "backoff429") {
      return s.breaker_state.retry_after > nowSecs;
    }
    return false;
  });
}
