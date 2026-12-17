import type { Counts } from "../sync/merge.ts";
import type { ImportSummary } from "../sync/snapshot.ts";
import { exportedAtMs } from "../sync/snapshot.ts";

export function fmtTime(ms: number | undefined): string {
  if (!ms) return "还没有";
  return new Date(ms).toLocaleString("zh-CN", { hour12: false });
}

export function fmtExported(at: number): string {
  return fmtTime(exportedAtMs(at));
}

const PLATFORM: Record<string, string> = {
  macos: "Mac",
  windows: "Windows",
  linux: "Linux",
  ios: "iPhone/iPad",
  android: "Android",
  harmony: "鸿蒙",
};

export function platformLabel(p: string): string {
  return PLATFORM[p] ?? p;
}

const COUNT_LABELS: [keyof Counts, string][] = [
  ["recent", "连接历史"],
  ["remarks", "备注"],
  ["trusted", "受信设备"],
  ["paired", "配对设备"],
  ["relays", "中继"],
];

/** “连接历史 3 · 备注 1”，全是 0 时给 empty */
export function countsText(c: Counts, empty = "没有内容"): string {
  const parts = COUNT_LABELS.filter(([k]) => c[k] > 0).map(([k, label]) => `${label} ${c[k]}`);
  return parts.length ? parts.join(" · ") : empty;
}

export function summaryText(s: ImportSummary): string {
  const counts: Counts = {
    recent: s.recent_added,
    remarks: s.remarks_added,
    trusted: s.trusted_added,
    paired: s.paired_added,
    relays: s.relays_added,
  };
  const added = countsText(counts, "");
  const base = added ? `新加了 ${added}` : "没有新内容，本机都有了";
  return s.skipped_self > 0 ? `${base}（跳过指向本机自己的 ${s.skipped_self} 条）` : base;
}

/** 设备 id 太长，界面上只显示前几位 */
export function shortId(id: string): string {
  return id.length > 12 ? `${id.slice(0, 8)}…` : id;
}
