/** 远程画面工具栏「快捷键 & 系统动作」清单、旧端兼容组合键展开与快捷指令面板筛选。 */

export type ShortcutTarget = "all" | "windows" | "macos";

export interface SystemShortcutAction {
  id: string;
  label: string;
  keys: string;
  target: ShortcutTarget;
  codes: string[];
  note?: string;
  keywords?: string;
}

export interface PaletteItem {
  id: string;
  group: "shortcut" | "action";
  label: string;
  shortcut?: string;
  description?: string;
  keywords?: string;
}

export type ChordKeyInput = { k: "key"; code: string; down: boolean };

export const SYSTEM_SHORTCUTS: SystemShortcutAction[] = [
  // Windows 系统动作
  {
    id: "win-ctrl-alt-del",
    label: "发送 Ctrl+Alt+Del",
    keys: "Ctrl + Alt + Del",
    target: "windows",
    codes: ["ControlLeft", "AltLeft", "Delete"],
    note: "安全桌面需高权限服务",
    keywords: "cad task security lock 锁屏 任务 安全",
  },
  {
    id: "win-alt-tab",
    label: "切换窗口 (Alt+Tab)",
    keys: "Alt + Tab",
    target: "windows",
    codes: ["AltLeft", "Tab"],
    keywords: "switch window alt tab 切换 窗口",
  },
  {
    id: "win-alt-shift-tab",
    label: "反向切换窗口 (Alt+Shift+Tab)",
    keys: "Alt + Shift + Tab",
    target: "windows",
    codes: ["AltLeft", "ShiftLeft", "Tab"],
    keywords: "reverse switch window 反向 切换",
  },
  {
    id: "win-tab",
    label: "任务视图 (Win+Tab)",
    keys: "Win + Tab",
    target: "windows",
    codes: ["MetaLeft", "Tab"],
    keywords: "task view virtual desktop 任务视图 虚拟桌面",
  },
  {
    id: "win-d",
    label: "显示桌面 (Win+D)",
    keys: "Win + D",
    target: "windows",
    codes: ["MetaLeft", "KeyD"],
    keywords: "desktop minimize 显示桌面 最小化",
  },
  {
    id: "win-l",
    label: "锁定电脑 (Win+L)",
    keys: "Win + L",
    target: "windows",
    codes: ["MetaLeft", "KeyL"],
    keywords: "lock screen 锁屏 锁定",
  },
  {
    id: "win-ctrl-shift-esc",
    label: "任务管理器 (Ctrl+Shift+Esc)",
    keys: "Ctrl + Shift + Esc",
    target: "windows",
    codes: ["ControlLeft", "ShiftLeft", "Escape"],
    keywords: "task manager 进程 任务管理器",
  },
  {
    id: "win-e",
    label: "文件资源管理器 (Win+E)",
    keys: "Win + E",
    target: "windows",
    codes: ["MetaLeft", "KeyE"],
    keywords: "explorer files 资源管理器 文件夹",
  },
  {
    id: "win-r",
    label: "运行对话框 (Win+R)",
    keys: "Win + R",
    target: "windows",
    codes: ["MetaLeft", "KeyR"],
    keywords: "run cmd 运行",
  },
  {
    id: "win-v",
    label: "剪贴板历史 (Win+V)",
    keys: "Win + V",
    target: "windows",
    codes: ["MetaLeft", "KeyV"],
    keywords: "clipboard history 剪贴板",
  },
  {
    id: "win-space",
    label: "切换输入法 (Win+Space)",
    keys: "Win + Space",
    target: "windows",
    codes: ["MetaLeft", "Space"],
    keywords: "ime input language 输入法",
  },
  {
    id: "win-alt-f4",
    label: "关闭当前窗口 (Alt+F4)",
    keys: "Alt + F4",
    target: "windows",
    codes: ["AltLeft", "F4"],
    keywords: "close quit 关闭 退出",
  },
  // macOS 系统动作
  {
    id: "mac-spotlight",
    label: "聚焦搜索 (⌘+Space)",
    keys: "⌘ + Space",
    target: "macos",
    codes: ["MetaLeft", "Space"],
    keywords: "spotlight search 搜索 聚焦",
  },
  {
    id: "mac-cmd-tab",
    label: "切换应用 (⌘+Tab)",
    keys: "⌘ + Tab",
    target: "macos",
    codes: ["MetaLeft", "Tab"],
    keywords: "switch app application 切换 应用",
  },
  {
    id: "mac-mission-control",
    label: "调度中心 (⌃+↑)",
    keys: "⌃ + ↑",
    target: "macos",
    codes: ["ControlLeft", "ArrowUp"],
    keywords: "mission control overview 调度中心 桌面总览",
  },
  {
    id: "mac-space-left",
    label: "上一个桌面 (⌃+←)",
    keys: "⌃ + ←",
    target: "macos",
    codes: ["ControlLeft", "ArrowLeft"],
    keywords: "space desktop previous 上一个 空间 桌面",
  },
  {
    id: "mac-space-right",
    label: "下一个桌面 (⌃+→)",
    keys: "⌃ + →",
    target: "macos",
    codes: ["ControlLeft", "ArrowRight"],
    keywords: "space desktop next 下一个 空间 桌面",
  },
  {
    id: "mac-force-quit",
    label: "强制退出应用 (⌘+⌥+Esc)",
    keys: "⌘ + ⌥ + Esc",
    target: "macos",
    codes: ["MetaLeft", "AltLeft", "Escape"],
    keywords: "force quit 强制退出",
  },
  {
    id: "mac-hide",
    label: "隐藏当前应用 (⌘+H)",
    keys: "⌘ + H",
    target: "macos",
    codes: ["MetaLeft", "KeyH"],
    keywords: "hide window 隐藏",
  },
  {
    id: "mac-lock",
    label: "锁定屏幕 (⌃+⌘+Q)",
    keys: "⌃ + ⌘ + Q",
    target: "macos",
    codes: ["ControlLeft", "MetaLeft", "KeyQ"],
    keywords: "lock screen 锁屏",
  },
  // 通用快捷
  {
    id: "all-esc",
    label: "发送 Esc",
    keys: "Esc",
    target: "all",
    codes: ["Escape"],
    keywords: "escape cancel 取消",
  },
  {
    id: "all-ctrl-c",
    label: "终端中断 (Ctrl+C)",
    keys: "Ctrl + C",
    target: "all",
    codes: ["ControlLeft", "KeyC"],
    keywords: "sigint interrupt 中断",
  },
];

/** 根据远端平台排序系统快捷键：对应目标系统优先，通用在后，另一系统折后 */
export function shortcutsForPlatform(platform?: string | null): SystemShortcutAction[] {
  const rank = (target: ShortcutTarget): number => {
    if (platform === "macos") return target === "macos" ? 0 : target === "all" ? 1 : 2;
    if (platform === "windows") return target === "windows" ? 0 : target === "all" ? 1 : 2;
    return target === "all" ? 0 : 1;
  };
  return [...SYSTEM_SHORTCUTS].sort((a, b) => rank(a.target) - rank(b.target));
}

/** 兼容旧版被连端：将一组物理键展开为先按后逆序松开的输入事件序列 */
export function buildChordEvents(codes: readonly string[]): ChordKeyInput[] {
  const limited = codes.slice(0, 8);
  const out: ChordKeyInput[] = [];
  for (const code of limited) out.push({ k: "key", code, down: true });
  for (let i = limited.length - 1; i >= 0; i--) out.push({ k: "key", code: limited[i], down: false });
  return out;
}

/** 快捷指令面板多词模糊筛选 */
export function filterPaletteCommands<T extends { label: string; shortcut?: string; description?: string; keywords?: string }>(
  items: readonly T[],
  query: string,
): T[] {
  const tokens = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (tokens.length === 0) return [...items];
  return items.filter((item) => {
    const haystack = `${item.label} ${item.shortcut ?? ""} ${item.description ?? ""} ${item.keywords ?? ""}`.toLowerCase();
    return tokens.every((tok) => haystack.includes(tok));
  });
}
