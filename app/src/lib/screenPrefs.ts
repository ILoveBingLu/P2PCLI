/** 远控窗口按设备独立记忆的交互偏好（滚轮方向/倍速、键位场景、替代热键、内嵌 IME 等）。 */

export type ScreenKeyProfile = "auto" | "general" | "terminal" | "ide" | "raw";

export interface ScreenDevicePrefs {
  /** 反转滚轮方向（Mac 自然滚动与 Windows 滚轮习惯互换） */
  naturalScrollInvert: boolean;
  /** 滚轮速度倍率（0.5x ~ 3.0x） */
  wheelSpeed: number;
  /** 快捷键场景档位 */
  keyProfile: ScreenKeyProfile;
  /** 开启防系统抢键替代映射（Win/⌘+CapsLock、Ctrl+\ 等） */
  altShortcuts: boolean;
  /** 启用随打随出透明内嵌 IME 组字浮层 */
  inlineIme: boolean;
  /** 全屏或进入时自动接管系统保留键 */
  grabOnFullscreen: boolean;
  /** 1:1 原始像素放大时允许鼠标移向窗口边缘平滑平移 */
  edgePanInNativeZoom: boolean;
}

const PREFS_PREFIX = "p2pcli.screen.prefs.";
const VALID_PROFILES: ReadonlySet<string> = new Set(["auto", "general", "terminal", "ide", "raw"]);

export const DEFAULT_SCREEN_PREFS: ScreenDevicePrefs = {
  naturalScrollInvert: false,
  wheelSpeed: 1,
  keyProfile: "auto",
  altShortcuts: false,
  inlineIme: true,
  grabOnFullscreen: true,
  edgePanInNativeZoom: true,
};

export function clampWheelSpeed(value: number): number {
  if (!Number.isFinite(value)) return 1;
  const clamped = Math.min(3, Math.max(0.5, value));
  return Math.round(clamped * 100) / 100;
}

export function normalizeScreenPrefs(raw: Partial<ScreenDevicePrefs> | null | undefined): ScreenDevicePrefs {
  const src = raw ?? {};
  return {
    naturalScrollInvert: Boolean(src.naturalScrollInvert),
    wheelSpeed: clampWheelSpeed(typeof src.wheelSpeed === "number" ? src.wheelSpeed : 1),
    keyProfile: typeof src.keyProfile === "string" && VALID_PROFILES.has(src.keyProfile)
      ? (src.keyProfile as ScreenKeyProfile)
      : DEFAULT_SCREEN_PREFS.keyProfile,
    altShortcuts: Boolean(src.altShortcuts),
    inlineIme: src.inlineIme === undefined ? DEFAULT_SCREEN_PREFS.inlineIme : Boolean(src.inlineIme),
    grabOnFullscreen: src.grabOnFullscreen === undefined ? DEFAULT_SCREEN_PREFS.grabOnFullscreen : Boolean(src.grabOnFullscreen),
    edgePanInNativeZoom: src.edgePanInNativeZoom === undefined ? DEFAULT_SCREEN_PREFS.edgePanInNativeZoom : Boolean(src.edgePanInNativeZoom),
  };
}

export function loadScreenPrefs(endpointId: string): ScreenDevicePrefs {
  if (!endpointId) return { ...DEFAULT_SCREEN_PREFS };
  try {
    if (typeof localStorage === "undefined") return { ...DEFAULT_SCREEN_PREFS };
    const raw = localStorage.getItem(`${PREFS_PREFIX}${endpointId}`);
    if (!raw) return { ...DEFAULT_SCREEN_PREFS };
    return normalizeScreenPrefs(JSON.parse(raw) as Partial<ScreenDevicePrefs>);
  } catch {
    return { ...DEFAULT_SCREEN_PREFS };
  }
}

export function saveScreenPrefs(endpointId: string, prefs: Partial<ScreenDevicePrefs>): ScreenDevicePrefs {
  const next = normalizeScreenPrefs({ ...loadScreenPrefs(endpointId), ...prefs });
  if (endpointId) {
    try {
      if (typeof localStorage !== "undefined") {
        localStorage.setItem(`${PREFS_PREFIX}${endpointId}`, JSON.stringify(next));
      }
    } catch {
      // 存储不可用时只在本次会话生效
    }
  }
  return next;
}

/** 按当前设备的自然滚动反转和滚轮速度倍率换算发给远端的 dx / dy */
export function transformWheelDelta(
  dx: number,
  dy: number,
  prefs: Pick<ScreenDevicePrefs, "naturalScrollInvert" | "wheelSpeed">,
): { dx: number; dy: number } {
  const speed = clampWheelSpeed(prefs.wheelSpeed);
  const sign = prefs.naturalScrollInvert ? -1 : 1;
  return {
    dx: dx * speed * sign,
    dy: dy * speed * sign,
  };
}
