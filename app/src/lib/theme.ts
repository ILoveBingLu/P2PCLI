// 界面主题 = 外观（跟随系统 / 浅色 / 深色）× 配色（默认、午夜蓝……）。
// 界面颜色写成 HeroUI 的 CSS 变量，放进一张 <style> 表；终端和代码编辑器要具体色值，也从这里拿。
// 终端区域不管浅色深色都是深色：终端相关的元素带 `dark terminal-scope` 类，
// HeroUI 的 .dark 给它整套暗色变量，下面 .terminal-scope 再盖上当前配色的暗色版。
import { useSyncExternalStore } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { t } from "@/i18n";

export type ThemeId = "default" | "midnight" | "forest" | "dusk" | "amber" | "black";
export type Appearance = "system" | "light" | "dark";
export type Mode = "light" | "dark";

export interface TerminalColors {
  background: string;
  foreground: string;
  cursor: string;
  selectionBackground: string;
}

export interface EditorColors {
  base: "vs" | "vs-dark";
  background: string;
  lineHighlight: string;
  lineNumber: string;
  lineNumberActive: string;
  widget: string;
  widgetBorder: string;
}

/** 某个配色在某种外观下的全部颜色 */
export interface AppTheme {
  id: ThemeId;
  mode: Mode;
  /** 设置页色块：底色、卡片色、强调色 */
  preview: [string, string, string];
  /** 挂在 <html> 上的变量；默认配色只有本软件自己的几个，其余用 HeroUI 自带的 */
  vars: Record<string, string>;
  terminal: TerminalColors;
  editor: EditorColors;
}

const THEME_KEY = "p2pcli.theme";
const APPEARANCE_KEY = "p2pcli.appearance";
const STYLE_ID = "p2pcli-theme";

/** OKLCH 转成 #rrggbb，终端和编辑器只认十六进制 */
function hex(l: number, c: number, h: number): string {
  const a = c * Math.cos((h * Math.PI) / 180);
  const b = c * Math.sin((h * Math.PI) / 180);
  const l1 = (l + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m1 = (l - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s1 = (l - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const linear = [
    4.0767416621 * l1 - 3.3077115913 * m1 + 0.2309699292 * s1,
    -1.2684380046 * l1 + 2.6097574011 * m1 - 0.3413193965 * s1,
    -0.0041960863 * l1 - 0.7034186147 * m1 + 1.707614701 * s1,
  ];
  return "#" + linear.map((x) => {
    const v = x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055;
    return Math.round(Math.min(1, Math.max(0, v)) * 255).toString(16).padStart(2, "0");
  }).join("");
}

interface Levels { background: number; terminal: number; surface: number; surface2: number; surface3: number; default: number; segment: number; border: number; separator: number }
/** 各层的亮度，跟 HeroUI 默认的层次一致 */
const DARK: Levels = { background: 0.135, terminal: 0.19, surface: 0.21, surface2: 0.257, surface3: 0.272, default: 0.274, segment: 0.396, border: 0.28, separator: 0.25 };
const LIGHT: Levels = { background: 0.965, terminal: 0.19, surface: 0.995, surface2: 0.95, surface3: 0.935, default: 0.94, segment: 0.995, border: 0.9, separator: 0.92 };
/** 纯黑 / 纯白：深色时底色和终端都是 #000，适合 OLED；浅色时底色是 #fff */
const BLACK: Levels = { background: 0, terminal: 0, surface: 0.16, surface2: 0.2, surface3: 0.22, default: 0.22, segment: 0.33, border: 0.22, separator: 0.18 };
const WHITE: Levels = { background: 1, terminal: 0, surface: 0.975, surface2: 0.955, surface3: 0.94, default: 0.95, segment: 1, border: 0.91, separator: 0.93 };

interface Spec {
  id: ThemeId;
  /** 底色的色相和饱和度 */
  hue: number;
  chroma: number;
  /** 强调色 [亮度, 饱和度, 色相]；不写就用 HeroUI 默认的蓝 */
  accent?: [number, number, number];
  /** 强调色太亮时按钮上的字用深色 */
  darkOnAccent?: boolean;
  dark?: Levels;
  light?: Levels;
}

const HEROUI_ACCENT = hex(0.6204, 0.195, 253.83);

/** 默认配色：界面全用 HeroUI 自带的颜色，这里只给终端和编辑器配色 */
function buildDefault(mode: Mode): AppTheme {
  const terminal = "#111114";
  const editor: EditorColors = mode === "dark"
    ? { base: "vs-dark", background: terminal, lineHighlight: "#ffffff08", lineNumber: "#5a5a66", lineNumberActive: "#b8b8c4", widget: "#1b1b20", widgetBorder: "#2a2a31" }
    : { base: "vs", background: "#ffffff", lineHighlight: "#0000000a", lineNumber: "#9a9aa6", lineNumberActive: "#3a3a44", widget: "#f6f6f8", widgetBorder: "#e2e2e8" };
  const selection = mode === "dark" ? "#8b7cf84d" : HEROUI_ACCENT + "33";
  return {
    id: "default",
    mode,
    preview: mode === "dark"
      ? [hex(0.12, 0.005, 285.823), hex(0.2103, 0.0059, 285.89), HEROUI_ACCENT]
      : [hex(0.9702, 0, 0), "#ffffff", HEROUI_ACCENT],
    vars: { "--terminal": terminal, "--editor": editor.background, "--selection": selection },
    terminal: { background: terminal, foreground: "#e6e8ee", cursor: "#e6e8ee", selectionBackground: "#8b7cf84d" },
    editor,
  };
}

function build(spec: Spec, mode: Mode): AppTheme {
  const { hue: h } = spec;
  const dark = mode === "dark";
  // 浅色底上同样的饱和度显得更艳，减一点
  const c = dark ? spec.chroma : spec.chroma * 0.6;
  const lv = dark ? spec.dark ?? DARK : spec.light ?? LIGHT;
  const darkLv = spec.dark ?? DARK;
  const at = (l: number) => hex(l, l === 0 || l === 1 ? 0 : c, h);
  const accent = spec.accent ? hex(...spec.accent) : HEROUI_ACCENT;
  const surface = at(lv.surface);
  const border = at(lv.border);
  // 终端永远是深色，用这个配色的暗色版
  const terminal = hex(darkLv.terminal, darkLv.terminal === 0 ? 0 : spec.chroma, h);
  const editorBackground = dark ? terminal : surface;
  const vars: Record<string, string> = {
    "--background": at(lv.background),
    "--surface": surface,
    "--overlay": surface,
    "--field-background": surface,
    "--surface-secondary": at(lv.surface2),
    "--surface-tertiary": at(lv.surface3),
    "--default": at(lv.default),
    "--segment": at(lv.segment),
    "--border": border,
    "--separator": at(lv.separator),
    "--muted": dark ? hex(0.705, Math.min(c, 0.03), h) : hex(0.55, Math.min(c, 0.03), h),
    "--terminal": terminal,
    "--editor": editorBackground,
    "--selection": accent + (dark ? "4d" : "33"),
  };
  if (!dark) vars["--foreground"] = hex(0.22, Math.min(c, 0.02), h);
  if (spec.accent) vars["--accent"] = accent;
  if (spec.darkOnAccent) vars["--accent-foreground"] = "var(--eclipse)";
  const terminalForeground = hex(0.93, Math.min(spec.chroma, 0.012), h);
  return {
    id: spec.id,
    mode,
    preview: [vars["--background"], surface, accent],
    vars,
    terminal: { background: terminal, foreground: terminalForeground, cursor: terminalForeground, selectionBackground: accent + "4d" },
    editor: {
      base: dark ? "vs-dark" : "vs",
      background: editorBackground,
      lineHighlight: dark ? "#ffffff08" : "#0000000a",
      lineNumber: dark ? hex(0.48, Math.min(c, 0.02), h) : hex(0.65, Math.min(c, 0.02), h),
      lineNumberActive: dark ? hex(0.8, Math.min(c, 0.02), h) : hex(0.3, Math.min(c, 0.02), h),
      widget: dark ? surface : at(lv.surface2),
      widgetBorder: border,
    },
  };
}

const SPECS: Record<Exclude<ThemeId, "default">, Spec> = {
  midnight: { id: "midnight", hue: 258, chroma: 0.03, accent: [0.66, 0.15, 245] },
  forest: { id: "forest", hue: 165, chroma: 0.022, accent: [0.74, 0.15, 160], darkOnAccent: true },
  dusk: { id: "dusk", hue: 295, chroma: 0.03, accent: [0.66, 0.19, 293] },
  amber: { id: "amber", hue: 60, chroma: 0.014, accent: [0.8, 0.15, 75], darkOnAccent: true },
  black: { id: "black", hue: 0, chroma: 0, dark: BLACK, light: WHITE },
};

export const THEME_IDS: ThemeId[] = ["default", "midnight", "forest", "dusk", "amber", "black"];

export function themeLabel(id: ThemeId, mode: Mode): string {
  switch (id) {
    case "default": return t("默认");
    case "midnight": return t("午夜蓝");
    case "forest": return t("森林");
    case "dusk": return t("暮紫");
    case "amber": return t("琥珀");
    case "black": return mode === "dark" ? t("纯黑") : t("纯白");
  }
}

export function resolveTheme(id: ThemeId, mode: Mode): AppTheme {
  return id === "default" ? buildDefault(mode) : build(SPECS[id], mode);
}

function read(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function write(key: string, value: string | null) {
  try {
    if (value === null) localStorage.removeItem(key);
    else localStorage.setItem(key, value);
  } catch {
    // 存不下就只管这一次
  }
}

const readId = (): ThemeId => {
  const id = read(THEME_KEY);
  return THEME_IDS.includes(id as ThemeId) ? id as ThemeId : "default";
};
const readAppearance = (): Appearance => {
  const value = read(APPEARANCE_KEY);
  return value === "light" || value === "dark" ? value : "system";
};

const systemDark = typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: dark)") : null;
/** 手机端和远程画面窗口固定深色 */
let forceDark = false;
let themeId = readId();
let appearance = readAppearance();
let current = resolveTheme(themeId, resolveMode());
const listeners = new Set<(theme: AppTheme) => void>();

function resolveMode(): Mode {
  if (forceDark) return "dark";
  if (appearance !== "system") return appearance;
  return systemDark && !systemDark.matches ? "light" : "dark";
}

function css(selector: string, vars: Record<string, string>): string {
  return `${selector} {\n${Object.entries(vars).map(([name, value]) => `  ${name}: ${value};`).join("\n")}\n}`;
}

function apply(theme: AppTheme) {
  const root = document.documentElement;
  root.classList.toggle("dark", theme.mode === "dark");
  root.classList.toggle("light", theme.mode === "light");
  root.dataset.appTheme = theme.id;
  // 终端区域用同一配色的暗色版；只取界面变量，--terminal 从 <html> 继承
  const scope = { ...(theme.mode === "dark" ? theme : resolveTheme(theme.id, "dark")).vars };
  delete scope["--terminal"];
  delete scope["--editor"];
  let style = document.getElementById(STYLE_ID);
  if (!style) {
    style = document.createElement("style");
    style.id = STYLE_ID;
    document.head.appendChild(style);
  }
  style.textContent = `${css(":root", theme.vars)}\n${css(".terminal-scope", scope)}\n`;
}

/** 让窗口本身（标题栏按钮、系统滚动条、网页的 prefers-color-scheme）也跟着外观走 */
function applyWindowTheme() {
  if (forceDark || !("__TAURI_INTERNALS__" in window)) return;
  void getCurrentWindow().setTheme(appearance === "system" ? null : appearance).catch(() => {});
}

function refresh() {
  const next = resolveTheme(themeId, resolveMode());
  if (next.id === current.id && next.mode === current.mode) return;
  current = next;
  apply(next);
  for (const listener of listeners) listener(next);
}

export function currentTheme(): AppTheme {
  return current;
}

export function currentAppearance(): Appearance {
  return appearance;
}

export function setThemeId(id: ThemeId) {
  themeId = id;
  write(THEME_KEY, id === "default" ? null : id);
  refresh();
}

export function setAppearance(next: Appearance) {
  appearance = next;
  write(APPEARANCE_KEY, next === "system" ? null : next);
  applyWindowTheme();
  refresh();
}

/** 主题换了就通知；返回取消订阅 */
export function onThemeChange(listener: (theme: AppTheme) => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** 组件里读当前主题，换了会重新渲染 */
export function useAppTheme(): AppTheme {
  return useSyncExternalStore(onThemeChange, currentTheme);
}

/**
 * 启动时挂上存好的主题。系统深浅色变了跟着变；
 * 编辑器这类单独窗口在别的窗口改了设置时也跟着变（localStorage 的 storage 事件）。
 */
export function initTheme(options: { forceDark?: boolean } = {}) {
  forceDark = !!options.forceDark;
  current = resolveTheme(themeId, resolveMode());
  apply(current);
  applyWindowTheme();
  systemDark?.addEventListener("change", refresh);
  window.addEventListener("storage", (event) => {
    if (event.key !== null && event.key !== THEME_KEY && event.key !== APPEARANCE_KEY) return;
    themeId = readId();
    const nextAppearance = readAppearance();
    if (nextAppearance !== appearance) {
      appearance = nextAppearance;
      applyWindowTheme();
    }
    refresh();
  });
}
