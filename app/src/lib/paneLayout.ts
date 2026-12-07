/**
 * 终端分屏的布局：一棵左右（row）、上下（col）切开的树，叶子是一组标签（像 VS Code 的编辑器分组）。
 * 只记标签的编号，终端本身不在这里：挪标签、拆开、合并都只改位置，终端不会重新连接。
 * 这里全是纯函数，界面拿结果去摆
 */

export interface PaneGroup {
  kind: "group";
  id: number;
  /** 这一块里的标签，按标签栏上的顺序 */
  tabs: number[];
  /** 这一块正在显示的标签 */
  active: number | null;
}

export interface PaneSplit {
  kind: "split";
  /** row：左右并排；col：上下 */
  dir: "row" | "col";
  /** a 占的比例 */
  ratio: number;
  a: PaneNode;
  b: PaneNode;
}

export type PaneNode = PaneGroup | PaneSplit;

/** 拖到一块上的哪个位置：四边是拆开，中间是挪进这一块 */
export type PaneZone = "left" | "right" | "top" | "bottom" | "center";

export interface Rect { x: number; y: number; w: number; h: number }

/** 最多分成几块：再多每块都太小 */
export const MAX_GROUPS = 4;
/** 分隔线拖到多窄为止 */
export const MIN_RATIO = 0.15;

export const singleGroup = (id = 1): PaneGroup => ({ kind: "group", id, tabs: [], active: null });

export function groups(node: PaneNode): PaneGroup[] {
  return node.kind === "group" ? [node] : [...groups(node.a), ...groups(node.b)];
}

export function groupOf(node: PaneNode, key: number): PaneGroup | null {
  return groups(node).find((g) => g.tabs.includes(key)) ?? null;
}

function mapGroups(node: PaneNode, f: (g: PaneGroup) => PaneGroup): PaneNode {
  return node.kind === "group" ? f(node) : { ...node, a: mapGroups(node.a, f), b: mapGroups(node.b, f) };
}

/** 空了的块去掉，旁边那块占满；最后剩一块时它可以是空的 */
function collapse(node: PaneNode): PaneNode {
  if (node.kind === "group") return node;
  const a = collapse(node.a);
  const b = collapse(node.b);
  const empty = (n: PaneNode) => n.kind === "group" && n.tabs.length === 0;
  if (empty(a)) return b;
  if (empty(b)) return a;
  return { ...node, a, b };
}

function fixActive(g: PaneGroup): PaneGroup {
  if (g.active !== null && g.tabs.includes(g.active)) return g;
  return { ...g, active: g.tabs.length ? g.tabs[g.tabs.length - 1] : null };
}

/**
 * 跟着标签列表对一遍：关掉的标签拿掉，新开的放进 target 那一块（没有就放第一块），空了的块合并掉
 */
export function normalize(node: PaneNode, keys: number[], target: number | null): PaneNode {
  const alive = new Set(keys);
  let next = mapGroups(node, (g) => {
    const tabs = g.tabs.filter((k) => alive.has(k));
    return tabs.length === g.tabs.length ? g : { ...g, tabs };
  });
  const placed = new Set(groups(next).flatMap((g) => g.tabs));
  const fresh = keys.filter((k) => !placed.has(k));
  if (fresh.length) {
    const all = groups(next);
    const into = all.find((g) => g.id === target) ?? all[0];
    next = mapGroups(next, (g) => (g.id === into.id ? { ...g, tabs: [...g.tabs, ...fresh], active: fresh[fresh.length - 1] } : g));
  }
  next = collapse(next);
  return mapGroups(next, fixActive);
}

/** 让 key 成为它那一块正在显示的标签 */
export function activate(node: PaneNode, key: number): PaneNode {
  return mapGroups(node, (g) => (g.tabs.includes(key) && g.active !== key ? { ...g, active: key } : g));
}

/** 把标签挪到 to 那一块的第 index 个位置（不给就放最后），并显示它 */
export function moveTo(node: PaneNode, key: number, to: number, index?: number): PaneNode {
  const removed = mapGroups(node, (g) => (g.tabs.includes(key) ? { ...g, tabs: g.tabs.filter((k) => k !== key) } : g));
  const placed = mapGroups(removed, (g) => {
    if (g.id !== to) return g;
    const tabs = [...g.tabs];
    tabs.splice(index === undefined ? tabs.length : Math.max(0, Math.min(index, tabs.length)), 0, key);
    return { ...g, tabs, active: key };
  });
  return mapGroups(collapse(placed), fixActive);
}

/**
 * 把标签拖到 target 那一块的某一边：那一块拆成两半，标签单独放到这一边的新块里。
 * 那一块只有这一个标签时拆不了（拆出来另一半是空的），原样返回
 */
export function splitWith(node: PaneNode, target: number, zone: Exclude<PaneZone, "center">, key: number, newId: number): PaneNode {
  const into = groups(node).find((g) => g.id === target);
  if (!into || (into.tabs.length === 1 && into.tabs[0] === key)) return node;
  if (groups(node).length >= MAX_GROUPS) return node;
  const removed = mapGroups(node, (g) => (g.tabs.includes(key) ? { ...g, tabs: g.tabs.filter((k) => k !== key) } : g));
  const fresh: PaneGroup = { kind: "group", id: newId, tabs: [key], active: key };
  const replace = (n: PaneNode): PaneNode => {
    if (n.kind === "group") {
      if (n.id !== target) return n;
      const dir = zone === "left" || zone === "right" ? "row" : "col";
      const first = zone === "left" || zone === "top";
      return { kind: "split", dir, ratio: 0.5, a: first ? fresh : n, b: first ? n : fresh };
    }
    return { ...n, a: replace(n.a), b: replace(n.b) };
  };
  return mapGroups(collapse(replace(removed)), fixActive);
}

/** 每一块占整个区域的哪一块（0~1 的比例） */
export function rects(node: PaneNode, area: Rect = { x: 0, y: 0, w: 1, h: 1 }, out = new Map<number, Rect>()): Map<number, Rect> {
  if (node.kind === "group") {
    out.set(node.id, area);
    return out;
  }
  if (node.dir === "row") {
    const w = area.w * node.ratio;
    rects(node.a, { ...area, w }, out);
    rects(node.b, { ...area, x: area.x + w, w: area.w - w }, out);
  } else {
    const h = area.h * node.ratio;
    rects(node.a, { ...area, h }, out);
    rects(node.b, { ...area, y: area.y + h, h: area.h - h }, out);
  }
  return out;
}

/** 每条分隔线：在树里的位置（a/b 组成的路径）、方向、所在的区域，拖动时按它改比例 */
export interface Divider { path: string; dir: "row" | "col"; area: Rect; ratio: number }

export function dividers(node: PaneNode, area: Rect = { x: 0, y: 0, w: 1, h: 1 }, path = "", out: Divider[] = []): Divider[] {
  if (node.kind === "group") return out;
  out.push({ path, dir: node.dir, area, ratio: node.ratio });
  if (node.dir === "row") {
    const w = area.w * node.ratio;
    dividers(node.a, { ...area, w }, `${path}a`, out);
    dividers(node.b, { ...area, x: area.x + w, w: area.w - w }, `${path}b`, out);
  } else {
    const h = area.h * node.ratio;
    dividers(node.a, { ...area, h }, `${path}a`, out);
    dividers(node.b, { ...area, y: area.y + h, h: area.h - h }, `${path}b`, out);
  }
  return out;
}

export function setRatio(node: PaneNode, path: string, ratio: number): PaneNode {
  if (node.kind === "group") return node;
  if (!path) return { ...node, ratio: Math.max(MIN_RATIO, Math.min(1 - MIN_RATIO, ratio)) };
  return path[0] === "a"
    ? { ...node, a: setRatio(node.a, path.slice(1), ratio) }
    : { ...node, b: setRatio(node.b, path.slice(1), ratio) };
}

/** 指针落在一块的内容区里：靠哪条边（边上四分之一）就是哪边，中间是挪进这一块 */
export function zoneAt(r: DOMRect | { left: number; top: number; width: number; height: number }, x: number, y: number, canSplit: boolean): PaneZone {
  if (!canSplit) return "center";
  const fx = (x - r.left) / r.width;
  const fy = (y - r.top) / r.height;
  const edges: [PaneZone, number][] = [["left", fx], ["right", 1 - fx], ["top", fy], ["bottom", 1 - fy]];
  const [zone, d] = edges.reduce((best, cur) => (cur[1] < best[1] ? cur : best));
  return d < 0.25 ? zone : "center";
}

/** 落点提示盖住的部分（相对这一块内容区的比例） */
export function zoneRect(zone: PaneZone): Rect {
  switch (zone) {
    case "left": return { x: 0, y: 0, w: 0.5, h: 1 };
    case "right": return { x: 0.5, y: 0, w: 0.5, h: 1 };
    case "top": return { x: 0, y: 0, w: 1, h: 0.5 };
    case "bottom": return { x: 0, y: 0.5, w: 1, h: 0.5 };
    default: return { x: 0, y: 0, w: 1, h: 1 };
  }
}
