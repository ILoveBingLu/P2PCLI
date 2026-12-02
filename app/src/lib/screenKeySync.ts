/**
 * 远程画面键盘同步辅助：
 * 1. 识别修饰键与粘贴组合键；
 * 2. 在 keydown / keyup 时将浏览器实际修饰键状态与已发往远端的 pressed 集合对齐，
 *    避免切窗（如 ⌘+Tab 切回后立刻按 ⌘+V）、IME 组字切换或漏收 keyup 导致修饰键丢失或卡键；
 * 3. 在无弹窗且焦点误落到 body 或工具栏按钮时自动把快捷键拉回远控输入，防止 ⌘+V 无反应或 ⌘+W/⌘+Q 误关本地窗口。
 */

export interface KeyModifierFlags {
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  altGraph?: boolean;
}

export interface KeySyncEvent {
  code: string;
  down: boolean;
}

const MODIFIER_RE = /^(Shift|Control|Alt|Meta)(Left|Right)$/;

const MOD_PAIRS: ReadonlyArray<{
  flag: "shiftKey" | "ctrlKey" | "altKey" | "metaKey";
  left: string;
  right: string;
}> = [
  { flag: "shiftKey", left: "ShiftLeft", right: "ShiftRight" },
  { flag: "ctrlKey", left: "ControlLeft", right: "ControlRight" },
  { flag: "altKey", left: "AltLeft", right: "AltRight" },
  { flag: "metaKey", left: "MetaLeft", right: "MetaRight" },
];

export function isModifierCode(code: string): boolean {
  return MODIFIER_RE.test(code);
}

/** 仅在真正的粘贴组合键（⌘/Ctrl+V 含 Shift/Option 变体，或 Shift+Insert）时提前轮询本机剪贴板 */
export function isPasteChord(ev: {
  code: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}): boolean {
  if (ev.code === "KeyV") return ev.metaKey || ev.ctrlKey;
  if (ev.code === "Insert") return ev.shiftKey && !ev.ctrlKey && !ev.metaKey && !ev.altKey;
  return false;
}

/**
 * keydown 前对齐修饰键：
 * - 浏览器报告某修饰键正按着、但 pressed 里左右两颗都不在（如 ⌘+Tab 切回后直接按 V、或刚从 IME 退出）→ 先补发左修饰键按下；
 * - 浏览器报告某修饰键已松开、但 pressed 里还残留（丢了 keyup）→ 先补发松开，避免卡键。
 */
export function reconcileModifiersOnKeyDown(
  pressed: Set<string>,
  ev: KeyModifierFlags,
  rawCode: string,
  mapCode: (code: string) => string = (c) => c,
): KeySyncEvent[] {
  const out: KeySyncEvent[] = [];
  const mapped = mapCode(rawCode);
  for (const { flag, left, right } of MOD_PAIRS) {
    const ml = mapCode(left);
    const mr = mapCode(right);
    if (rawCode === left || rawCode === right || mapped === ml || mapped === mr) continue;
    if (ev[flag]) {
      // Windows AltGr 会同时置 ctrlKey+altKey，此时右 Alt 已在 pressed 里，不要误补左 Ctrl
      if (flag === "ctrlKey" && ev.altGraph && pressed.has(mapCode("AltRight"))) continue;
      if (!pressed.has(ml) && !pressed.has(mr)) {
        pressed.add(ml);
        out.push({ code: ml, down: true });
      }
    } else {
      for (const m of [ml, mr]) {
        if (pressed.delete(m)) {
          out.push({ code: m, down: false });
        }
      }
    }
  }
  return out;
}

/**
 * keyup 时对称释放：
 * - 若按下了右修饰键（如 ⌘+Tab 切回时按住右 ⌘）而此前补发了左修饰键，松开右修饰键且标志位已归零时连同补发的左修饰键一起松开；
 * - macOS 上按住 ⌘ 时非修饰键抬起可能收不到，松开 ⌘ 时先把还按着的非修饰键松开。
 */
export function releaseKeysOnKeyUp(
  pressed: Set<string>,
  ev: KeyModifierFlags,
  rawCode: string,
  mapCode: (code: string) => string = (c) => c,
): KeySyncEvent[] {
  const mapped = mapCode(rawCode);
  const toRelease: string[] = [];
  if (pressed.delete(mapped)) {
    toRelease.push(mapped);
  }
  const pair = MOD_PAIRS.find((p) => p.left === rawCode || p.right === rawCode);
  if (pair && !ev[pair.flag]) {
    const sibling = mapCode(rawCode === pair.left ? pair.right : pair.left);
    if (sibling !== mapped && pressed.delete(sibling)) {
      toRelease.push(sibling);
    }
  }
  if (toRelease.length === 0) return [];

  const out: KeySyncEvent[] = [];
  if (rawCode === "MetaLeft" || rawCode === "MetaRight") {
    for (const other of [...pressed]) {
      if (!MODIFIER_RE.test(other)) {
        pressed.delete(other);
        out.push({ code: other, down: false });
      }
    }
  }
  for (const code of toRelease) {
    out.push({ code, down: false });
  }
  return out;
}

export interface RemoteFocusCheck {
  control: boolean;
  modalOpen: boolean;
  toolbarPopoverOpen: boolean;
  isInputFocused: boolean;
  activeTag: string | null;
  activeEditable: boolean;
  hasShortcutMod: boolean;
}

/**
 * 判断当前 keydown 是否应送往远端（必要时先自动恢复远控输入焦点）：
 * - 已聚焦画布或内嵌 IME 代理：放行；
 * - 弹窗或工具栏下拉开着、或焦点在本地可编辑输入框：不抢键；
 * - 焦点掉到 body/html（点黑边、关弹窗后），或按了带 Ctrl/⌘/Alt 的快捷键而焦点停在工具栏按钮上：
 *   自动拉回远控输入，避免 ⌘+V 无反应或 ⌘+W / ⌘+Q 漏给 macOS 默认菜单误关窗口。
 */
export function canRouteKeyToRemote(ctx: RemoteFocusCheck): boolean {
  if (!ctx.control || ctx.modalOpen || ctx.toolbarPopoverOpen) return false;
  if (ctx.isInputFocused) return true;
  if (ctx.activeEditable) return false;
  const tag = ctx.activeTag?.toUpperCase() ?? null;
  if (tag === null || tag === "BODY" || tag === "HTML") return true;
  return ctx.hasShortcutMod;
}
