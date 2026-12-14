import type { NearbyDevice } from "../api";

/**
 * 过滤并去重局域网附近设备：
 * 1. 若传入本机 endpoint_id，兜底剔除自己；
 * 2. 同一个 endpoint_id 只保留一条（优先 online）；
 * 3. 若某台设备换号重连后已以相同 (platform, name) 在线，自动隐藏同名的旧离线幽灵项。
 */
export function dedupeNearby(nearby: NearbyDevice[], selfEndpointId?: string | null): NearbyDevice[] {
  const byId = new Map<string, NearbyDevice>();
  for (const d of nearby) {
    if (selfEndpointId && d.endpoint_id === selfEndpointId) continue;
    const prev = byId.get(d.endpoint_id);
    if (!prev || (!prev.online && d.online)) {
      byId.set(d.endpoint_id, d);
    }
  }
  const unique = [...byId.values()];
  const onlineKeys = new Set(
    unique.filter((d) => d.online).map((d) => `${d.platform}\0${d.name}`),
  );
  return unique.filter((d) => d.online || !onlineKeys.has(`${d.platform}\0${d.name}`));
}

/**
 * 当多台不同 endpoint_id 的设备在同一个列表里恰好同名时，
 * 仅对发生重名的条目附上短指纹后缀（如 ` · 1a2b3c`），避免看起来像“重复设备”且无法区分谁是谁。
 */
export function disambiguateLabels<T extends { endpoint_id: string }>(
  items: T[],
  labelOf: (item: T) => string,
): Map<string, string> {
  const seenIds = new Set<string>();
  const raw = new Map<string, string>();
  const counts = new Map<string, number>();

  for (const item of items) {
    if (seenIds.has(item.endpoint_id)) continue;
    seenIds.add(item.endpoint_id);
    const label = labelOf(item);
    raw.set(item.endpoint_id, label);
    counts.set(label, (counts.get(label) ?? 0) + 1);
  }

  const out = new Map<string, string>();
  for (const [id, label] of raw) {
    out.set(id, (counts.get(label) ?? 0) > 1 ? `${label} · ${id.slice(0, 6)}` : label);
  }
  return out;
}
