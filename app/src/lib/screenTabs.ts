/**
 * 单窗口多远控分页与画中画纯状态工具函数。
 */
export interface ScreenTabItem {
  endpoint_id: string;
  name: string;
  platform: string;
}

export function upsertScreenTab<T extends ScreenTabItem>(tabs: readonly T[], tab: T): T[] {
  const idx = tabs.findIndex((item) => item.endpoint_id === tab.endpoint_id);
  if (idx < 0) return [...tabs, tab];
  return tabs.map((item, i) => (i === idx ? { ...item, ...tab } : item));
}

export function removeScreenTab<T extends ScreenTabItem>(
  tabs: readonly T[],
  endpointId: string,
  activeId: string,
): { tabs: T[]; activeId: string | null } {
  const idx = tabs.findIndex((item) => item.endpoint_id === endpointId);
  if (idx < 0) {
    return { tabs: [...tabs], activeId: tabs.length ? activeId : null };
  }
  const next = tabs.filter((item) => item.endpoint_id !== endpointId);
  if (next.length === 0) {
    return { tabs: [], activeId: null };
  }
  const nextActive = activeId === endpointId
    ? next[Math.min(idx, next.length - 1)].endpoint_id
    : activeId;
  return { tabs: next, activeId: nextActive };
}

export function reorderScreenTabs<T extends ScreenTabItem>(
  tabs: readonly T[],
  fromId: string,
  toId: string,
): T[] {
  if (fromId === toId) return [...tabs];
  const fromIdx = tabs.findIndex((item) => item.endpoint_id === fromId);
  const toIdx = tabs.findIndex((item) => item.endpoint_id === toId);
  if (fromIdx < 0 || toIdx < 0) return [...tabs];
  const next = [...tabs];
  const [moved] = next.splice(fromIdx, 1);
  next.splice(toIdx, 0, moved);
  return next;
}

export function cycleScreenTab(
  tabs: readonly ScreenTabItem[],
  activeId: string,
  delta: number,
): string | null {
  if (tabs.length === 0) return null;
  const idx = tabs.findIndex((item) => item.endpoint_id === activeId);
  if (idx < 0) return tabs[0].endpoint_id;
  const nextIdx = (((idx + delta) % tabs.length) + tabs.length) % tabs.length;
  return tabs[nextIdx].endpoint_id;
}

export function shouldDetachFromDrag(
  clientY: number,
  barTop: number,
  barBottom: number,
  thresholdPx = 42,
): boolean {
  return clientY < barTop - thresholdPx || clientY > barBottom + thresholdPx;
}

export function clampPipOpacity(value: number, min = 0.35, max = 1.0): number {
  if (!Number.isFinite(value)) return max;
  return Math.min(max, Math.max(min, value));
}
