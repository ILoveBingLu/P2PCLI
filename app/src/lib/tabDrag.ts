import type { PointerEvent as ReactPointerEvent } from "react";

/**
 * 拖终端标签：按住标签拖过 5 像素才算拖，在标签栏里左右拖是换位置，拖出标签栏交给 onOutside（分屏用）。
 *
 * 不用浏览器自带的拖放：Windows 上 Tauri 为了接住往窗口里拖的文件，把网页里的拖放事件关掉了，
 * 所以自己跟踪指针。标签上要有 data-tab-key，标签栏外面那层（不滚动的）用来放插入位置的竖线
 */
export interface TabDragOptions {
  key: number;
  /** 可以横向滚动的标签栏 */
  list: HTMLElement;
  /** 真的开始拖了（超过 5 像素） */
  onStart(): void;
  /** 插入位置竖线的横坐标（相对标签栏外层）；null 是指针不在标签栏里 */
  onIndicator(x: number | null): void;
  /** 指针在标签栏外面移动（分屏的落点提示）；离开标签栏外面时给 null */
  onOutside?(point: { x: number; y: number } | null): void;
  /** 在标签栏里松手：插到其余标签里的第 index 个位置 */
  onReorder(index: number): void;
  /** 在标签栏外面松手 */
  onDropOutside?(point: { x: number; y: number }): void;
  /** 拖完（不管放下还是按 Esc 取消） */
  onEnd(): void;
}

const THRESHOLD = 5;
/** 拖到标签栏两头这么近时自动滚动 */
const EDGE = 36;

export function beginTabDrag(e: ReactPointerEvent, o: TabDragOptions) {
  if (e.button !== 0 || e.pointerType === "touch") return;
  // 关闭按钮照常点
  if ((e.target as HTMLElement).closest("button")) return;
  const startX = e.clientX;
  const startY = e.clientY;
  let dragging = false;
  let index = -1;
  let inside = true;
  const outer = o.list.parentElement ?? o.list;

  const others = () =>
    [...o.list.querySelectorAll<HTMLElement>("[data-tab-key]")].filter((el) => el.dataset.tabKey !== String(o.key));

  const inList = (x: number, y: number) => {
    const r = outer.getBoundingClientRect();
    // 上下放宽一点，拖的时候手抖不至于一下就算拖出去
    return x >= r.left && x <= r.right && y >= r.top - 12 && y <= r.bottom + 12;
  };

  const move = (ev: PointerEvent) => {
    if (!dragging) {
      if (Math.hypot(ev.clientX - startX, ev.clientY - startY) < THRESHOLD) return;
      dragging = true;
      document.body.classList.add("tab-dragging");
      o.onStart();
    }
    ev.preventDefault();
    inside = inList(ev.clientX, ev.clientY);
    if (!inside) {
      o.onIndicator(null);
      o.onOutside?.({ x: ev.clientX, y: ev.clientY });
      return;
    }
    o.onOutside?.(null);
    const lr = o.list.getBoundingClientRect();
    if (ev.clientX < lr.left + EDGE) o.list.scrollLeft -= 12;
    else if (ev.clientX > lr.right - EDGE) o.list.scrollLeft += 12;
    const tabs = others();
    let i = tabs.findIndex((el) => {
      const r = el.getBoundingClientRect();
      return ev.clientX < r.left + r.width / 2;
    });
    if (i < 0) i = tabs.length;
    index = i;
    const or = outer.getBoundingClientRect();
    const edge = i < tabs.length
      ? tabs[i].getBoundingClientRect().left
      : tabs.length
        ? tabs[tabs.length - 1].getBoundingClientRect().right
        : lr.left;
    o.onIndicator(Math.max(0, Math.min(or.width, edge - or.left)));
  };

  const finish = (drop: boolean, ev?: PointerEvent) => {
    window.removeEventListener("pointermove", move, true);
    window.removeEventListener("pointerup", up, true);
    window.removeEventListener("pointercancel", cancel, true);
    window.removeEventListener("keydown", key, true);
    if (!dragging) return;
    document.body.classList.remove("tab-dragging");
    o.onIndicator(null);
    o.onOutside?.(null);
    if (drop && ev) {
      if (inside && index >= 0) o.onReorder(index);
      else if (!inside) o.onDropOutside?.({ x: ev.clientX, y: ev.clientY });
    }
    o.onEnd();
  };
  const up = (ev: PointerEvent) => finish(true, ev);
  const cancel = () => finish(false);
  const key = (ev: KeyboardEvent) => {
    if (ev.key !== "Escape" || !dragging) return;
    ev.preventDefault();
    ev.stopPropagation();
    finish(false);
  };

  window.addEventListener("pointermove", move, true);
  window.addEventListener("pointerup", up, true);
  window.addEventListener("pointercancel", cancel, true);
  window.addEventListener("keydown", key, true);
}

/** 把 key 那个标签挪到其余标签里的第 index 个位置 */
export function moveTab<T extends { key: number }>(tabs: T[], key: number, index: number): T[] {
  const tab = tabs.find((t) => t.key === key);
  if (!tab) return tabs;
  const rest = tabs.filter((t) => t.key !== key);
  rest.splice(Math.max(0, Math.min(index, rest.length)), 0, tab);
  return rest.every((t, i) => t === tabs[i]) ? tabs : rest;
}
