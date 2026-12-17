// 把几台设备的快照合成一份，好只调用一次 backup.import（用户只看到一次确认）。
// 规则：列表按 id 去重，同一个 id 以导出时间最新的那份为准；映射按键合并，同一个键也是最新的为准。
// 主程序那边的导入只加不删，所以这里也不处理“删除”。

import type { BackupSnapshot, Item } from "./snapshot.ts";
import { isPlainObject, normalizeSnapshot } from "./snapshot.ts";

export interface Counts {
  recent: number;
  remarks: number;
  trusted: number;
  paired: number;
  relays: number;
}

/** 按导出时间从旧到新排；时间一样按来源 id 排，结果和传入顺序无关 */
function oldestFirst(snaps: BackupSnapshot[]): BackupSnapshot[] {
  return [...snaps].sort((a, b) => a.exported_at - b.exported_at || (a.source.id < b.source.id ? -1 : a.source.id > b.source.id ? 1 : 0));
}

/** 去重用的键：一般是 id；中继条目的 id 可能是空的（主程序导入时按地址补），这时按地址认 */
export function itemKey(item: Item): string {
  if (item.id) return `id:${item.id}`;
  if (typeof item.url === "string" && item.url.trim()) return `url:${item.url.trim()}`;
  return `json:${JSON.stringify(item)}`;
}

/** 几个列表按 id 合并：后面的（更新的）覆盖前面的，顺序按第一次出现 */
function mergeLists(lists: Item[][]): Item[] {
  const byKey = new Map<string, Item>();
  for (const list of lists) for (const item of list) byKey.set(itemKey(item), item);
  return [...byKey.values()];
}

/** 空值：新的是空、旧的有内容时，不拿空的盖掉旧的（比如新设备上这台没写备注，旧设备上写了） */
function isEmptyValue(v: unknown): boolean {
  return v === undefined || v === null || v === "";
}

/**
 * 两个值合并，b 更新。都是对象就逐键合并（备注这类“设备 → { 设备备注, 会话备注 }”能合到会话一级），
 * 否则 b 为准，但 b 是空值时保留 a。
 */
function mergeValue(a: unknown, b: unknown, depth: number): unknown {
  if (isEmptyValue(b) && !isEmptyValue(a)) return a;
  if (depth > 0 && isPlainObject(a) && isPlainObject(b)) {
    const out: Record<string, unknown> = { ...a };
    for (const [k, v] of Object.entries(b)) {
      if (k !== "__proto__") out[k] = Object.hasOwn(a, k) ? mergeValue(a[k], v, depth - 1) : v;
    }
    return out;
  }
  return b;
}

function mergeMaps<V>(maps: Record<string, V>[]): Record<string, V> {
  const out: Record<string, V> = {};
  for (const m of maps) {
    for (const [k, v] of Object.entries(m)) {
      // 键来自解密出来的 JSON：__proto__ 赋值会改原型，跳过
      if (k !== "__proto__") out[k] = (Object.hasOwn(out, k) ? mergeValue(out[k], v, 3) : v) as V;
    }
  }
  return out;
}

/**
 * 合并几份快照。没有快照返回 null。
 * 合并结果的 source、exported_at、include_official 取最新的那份。
 */
export function mergeSnapshots(input: BackupSnapshot[]): BackupSnapshot | null {
  if (input.length === 0) return null;
  const snaps = oldestFirst(input.map(normalizeSnapshot));
  const newest = snaps[snaps.length - 1];
  return {
    format: "p2pcli-backup",
    version: 1,
    source: newest.source,
    exported_at: newest.exported_at,
    recent: mergeLists(snaps.map((s) => s.recent)),
    remarks: mergeMaps(snaps.map((s) => s.remarks)),
    trusted: mergeLists(snaps.map((s) => s.trusted)),
    paired: mergeLists(snaps.map((s) => s.paired)),
    relays: {
      include_official: newest.relays.include_official,
      entries: mergeLists(snaps.map((s) => s.relays.entries)),
      device_preferred: mergeMaps(snaps.map((s) => s.relays.device_preferred)),
    },
  };
}

/** 一份快照里各有多少条 */
export function countSnapshot(snapshot: BackupSnapshot): Counts {
  const s = normalizeSnapshot(snapshot);
  return {
    recent: s.recent.length,
    remarks: Object.keys(s.remarks).length,
    trusted: s.trusted.length,
    paired: s.paired.length,
    relays: s.relays.entries.length,
  };
}

/**
 * incoming 里有多少条是本机 local 还没有的（按 id / 键算）。
 * 只是给用户的预估：导入时主程序还会跳过本机自己等情况，实际数字以 backup.import 的结果为准。
 */
export function countNew(incoming: BackupSnapshot, local: BackupSnapshot | null): Counts {
  const s = normalizeSnapshot(incoming);
  const l = local ? normalizeSnapshot(local) : null;
  const ids = (list: Item[] | undefined) => new Set((list ?? []).map(itemKey));
  const fresh = (list: Item[], have: Set<string>) => list.filter((x) => !have.has(itemKey(x))).length;
  const localRemarks = new Set(Object.keys(l?.remarks ?? {}));
  return {
    recent: fresh(s.recent, ids(l?.recent)),
    remarks: Object.keys(s.remarks).filter((k) => !localRemarks.has(k)).length,
    trusted: fresh(s.trusted, ids(l?.trusted)),
    paired: fresh(s.paired, ids(l?.paired)),
    relays: fresh(s.relays.entries, ids(l?.relays.entries)),
  };
}

export function totalOf(c: Counts): number {
  return c.recent + c.remarks + c.trusted + c.paired + c.relays;
}
