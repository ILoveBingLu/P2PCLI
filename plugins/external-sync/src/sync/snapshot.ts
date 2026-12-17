// backup.export 导出、backup.import 导入的快照。
// 插件只认 format、version、source、exported_at 这几个字段；其他内容原样搬运，
// 只知道“列表里每条有 id”“映射按设备 id 做键”，具体字段由主程序决定。

export interface SnapshotSource {
  id: string;
  name: string;
  platform: string;
}

/** 列表里的一条：有 id，别的字段插件不看 */
export type Item = { id: string } & Record<string, unknown>;

export interface BackupSnapshot {
  format: "p2pcli-backup";
  version: 1;
  source: SnapshotSource;
  /** 导出时间。按主程序给的原样保存，比较新旧时直接比大小 */
  exported_at: number;
  recent: Item[];
  /** 设备 id → 备注 */
  remarks: Record<string, unknown>;
  trusted: Item[];
  paired: Item[];
  relays: {
    include_official: boolean;
    entries: Item[];
    /** 设备 id → 优先用的中继 */
    device_preferred: Record<string, string>;
  } & Record<string, unknown>;
}

export interface ImportSummary {
  recent_added: number;
  remarks_added: number;
  trusted_added: number;
  paired_added: number;
  relays_added: number;
  skipped_self: number;
}

/** 解密出来的东西是不是一份能用的快照；不是就返回原因 */
export function snapshotProblem(value: unknown): string | null {
  const s = value as Partial<BackupSnapshot> | null;
  if (!s || typeof s !== "object") return "内容不是对象";
  if (s.format !== "p2pcli-backup") return "不是 P2PCLI 的备份";
  if (s.version !== 1) return `备份版本是 ${String(s.version)}，这个插件只认 1，请升级插件`;
  const src = s.source as Partial<SnapshotSource> | undefined;
  if (!src || typeof src.id !== "string" || !src.id) return "备份里没有来源设备";
  if (typeof s.exported_at !== "number" || !Number.isFinite(s.exported_at)) return "备份里没有导出时间";
  for (const key of ["recent", "trusted", "paired"] as const) {
    if (s[key] !== undefined && !isItemList(s[key])) return `备份里的 ${key} 格式不对`;
  }
  if (s.remarks !== undefined && !isPlainObject(s.remarks)) return "备份里的 remarks 格式不对";
  if (s.relays !== undefined) {
    if (!isPlainObject(s.relays)) return "备份里的 relays 格式不对";
    if (s.relays.entries !== undefined && !isItemList(s.relays.entries)) return "备份里的中继列表格式不对";
    if (s.relays.device_preferred !== undefined && !isPlainObject(s.relays.device_preferred)) return "备份里的优先中继格式不对";
  }
  return null;
}

/** 补齐缺的字段，后面的代码就不用到处判空 */
export function normalizeSnapshot(s: BackupSnapshot): BackupSnapshot {
  const relays = isPlainObject(s.relays) ? s.relays : ({} as BackupSnapshot["relays"]);
  return {
    ...s,
    source: { id: s.source.id, name: String(s.source.name ?? ""), platform: String(s.source.platform ?? "") },
    recent: s.recent ?? [],
    remarks: s.remarks ?? {},
    trusted: s.trusted ?? [],
    paired: s.paired ?? [],
    relays: {
      ...relays,
      include_official: relays.include_official ?? true,
      entries: relays.entries ?? [],
      device_preferred: relays.device_preferred ?? {},
    },
  };
}

export function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function isItemList(v: unknown): v is Item[] {
  return Array.isArray(v) && v.every((x) => isPlainObject(x) && typeof x.id === "string");
}

/** exported_at 可能是秒也可能是毫秒，统一成毫秒给界面显示 */
export function exportedAtMs(at: number): number {
  return at < 1e12 ? at * 1000 : at;
}
