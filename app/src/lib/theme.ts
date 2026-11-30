// 界面主题：都是暗色，只换底色的色调和强调色。
// 界面颜色写成 HeroUI 的 CSS 变量挂到 <html> 上，终端和代码编辑器要的是具体色值，也从这里拿，三处用同一套颜色。
import { t } from "@/i18n";

export type ThemeId = "default" | "midnight" | "forest" | "dusk" | "amber" | "black";

export interface TerminalColors {
  background: string;
  foreground: string;
  cursor: string;
  selectionBackground: string;
}

export interface EditorColors {
  background: string;
  lineNumber: string;
  lineNumberActive: string;
  widget: string;
  widgetBorder: string;
}

export interface AppTheme {
  id: ThemeId;
  label: () => string;
  /** 设置页色块：底色、卡片色、强调色 */
  preview: [string, string, string];
  /** 挂到 <html> 上的 CSS 变量；默认主题是空的，照旧用 HeroUI 的暗色 */
  vars: Record<string, string>;
  terminal: TerminalColors;
  editor: EditorColors;
}

const STORAGE_KEY = "p2pcli.theme";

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

/** 各层的亮度，跟 HeroUI 默认暗色的层次一致 */
const TINTED = { background: 0.135, terminal: 0.19, surface: 0.21, surface2: 0.257, surface3: 0.272, default: 0.274, segment: 0.396, border: 0.28, separator: 0.25 };
/** 纯黑：底色和终端都是 #000，适合 OLED 屏幕 */
const BLACK = { background: 0, terminal: 0, surface: 0.16, surface2: 0.2, surface3: 0.22, default: 0.22, segment: 0.33, border: 0.22, separator: 0.18 };

interface Spec {
  id: ThemeId;
  label: () => string;
  /** 底色的色相和饱和度 */
  hue: number;
  chroma: number;
  /** 强调色 [亮度, 饱和度, 色相]；不写就用 HeroUI 默认的蓝 */
  accent?: [number, number, number];
  /** 强调色太亮时按钮上的字用深色 */
  darkOnAccent?: boolean;
  levels?: typeof TINTED;
}

function build(spec: Spec): AppTheme {
  const { hue: h, chroma: c } = spec;
  const lv = spec.levels ?? TINTED;
  const at = (l: number) => hex(l, l === 0 ? 0 : c, h);
  const accent = spec.accent ? hex(...spec.accent) : hex(0.6204, 0.195, 253.83);
  const surface = at(lv.surface);
  const border = at(lv.border);
  const terminal = at(lv.terminal);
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
    "--muted": hex(0.705, Math.min(c, 0.03), h),
    "--terminal": terminal,
    "--selection": accent + "4d",
  };
  if (spec.accent) vars["--accent"] = accent;
  if (spec.darkOnAccent) vars["--accent-foreground"] = "var(--eclipse)";
  const foreground = hex(0.93, Math.min(c, 0.012), h);
  return {
    id: spec.id,
    label: spec.label,
    preview: [vars["--background"], surface, accent],
    vars,
    terminal: { background: terminal, foreground, cursor: foreground, selectionBackground: accent + "4d" },
    editor: {
      background: terminal,
      lineNumber: hex(0.48, Math.min(c, 0.02), h),
      lineNumberActive: hex(0.8, Math.min(c, 0.02), h),
      widget: surface,
      widgetBorder: border,
    },
  };
}

const DEFAULT_THEME: AppTheme = {
  id: "default",
  label: () => t("默认"),
  preview: [hex(0.12, 0.005, 285.823), hex(0.2103, 0.0059, 285.89), hex(0.6204, 0.195, 253.83)],
  vars: {},
  terminal: { background: "#111114", foreground: "#e6e8ee", cursor: "#e6e8ee", selectionBackground: "#8b7cf84d" },
  editor: { background: "#111114", lineNumber: "#5a5a66", lineNumberActive: "#b8b8c4", widget: "#1b1b20", widgetBorder: "#2a2a31" },
};

export const THEMES: AppTheme[] = [
  DEFAULT_THEME,
  build({ id: "midnight", label: () => t("午夜蓝"), hue: 258, chroma: 0.03, accent: [0.66, 0.15, 245] }),
  build({ id: "forest", label: () => t("森林"), hue: 165, chroma: 0.022, accent: [0.74, 0.15, 160], darkOnAccent: true }),
  build({ id: "dusk", label: () => t("暮紫"), hue: 295, chroma: 0.03, accent: [0.66, 0.19, 293] }),
  build({ id: "amber", label: () => t("琥珀"), hue: 60, chroma: 0.014, accent: [0.8, 0.15, 75], darkOnAccent: true }),
  build({ id: "black", label: () => t("纯黑"), hue: 0, chroma: 0, levels: BLACK }),
];

function find(id: string | null): AppTheme {
  return THEMES.find((theme) => theme.id === id) ?? DEFAULT_THEME;
}

function readStored(): string | null {
  try {
    return localStorage.getItem(STORAGE_KEY);
  } catch {
    return null;
  }
}

let current = find(readStored());
const listeners = new Set<(theme: AppTheme) => void>();
/** 上次挂到 <html> 上的变量，换主题时先清掉 */
let applied: string[] = [];

function apply(theme: AppTheme) {
  const style = document.documentElement.style;
  for (const name of applied) style.removeProperty(name);
  for (const [name, value] of Object.entries(theme.vars)) style.setProperty(name, value);
  applied = Object.keys(theme.vars);
  document.documentElement.dataset.appTheme = theme.id;
}

function change(theme: AppTheme) {
  if (theme === current) return;
  current = theme;
  apply(theme);
  for (const listener of listeners) listener(theme);
}

export function currentTheme(): AppTheme {
  return current;
}

export function setTheme(id: ThemeId) {
  try {
    if (id === "default") localStorage.removeItem(STORAGE_KEY);
    else localStorage.setItem(STORAGE_KEY, id);
  } catch {
    // 存不下就只管这一次
  }
  change(find(id));
}

/** 主题换了就通知；返回取消订阅 */
export function onThemeChange(listener: (theme: AppTheme) => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/** 启动时挂上存好的主题；编辑器、远程画面这些单独窗口在别的窗口换了主题时也跟着换 */
export function initTheme() {
  apply(current);
  window.addEventListener("storage", (event) => {
    if (event.key === STORAGE_KEY || event.key === null) change(find(readStored()));
  });
}
