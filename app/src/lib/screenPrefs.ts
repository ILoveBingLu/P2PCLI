/** 远控窗口按设备独立记忆的交互与画质偏好（v2：含默认清晰度、上次屏幕、视口缩放、静止补清晰、弱网降分辨率、断线无感重连）。 */

export type ScreenKeyProfile = "auto" | "general" | "terminal" | "ide" | "raw";
export type ScreenQualityPref = "sharp" | "balanced" | "smooth";
export type ScreenViewportPref = "fit" | "native";

export interface ScreenDevicePrefs {
  version: 2;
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
  /** 按设备记忆默认画质档位 */
  quality: ScreenQualityPref;
  /** 按设备记忆上次查看的显示器 ID（分屏子窗口不会覆盖主偏好或按自身显示） */
  lastDisplay: string | null;
  /** 按设备记忆视图适配方式：适应窗口或 1:1 原始像素 */
  viewportMode: ScreenViewportPref;
  /** 画面静止约 400ms 后自动触发一帧高画质关键帧刷新（默认开启） */
  stillCrispRefresh: boolean;
  /** 持续低码率拥塞时动态阶梯降分辨率并在恢复后回升（默认开启） */
  adaptiveResolution: boolean;
  /** 短暂断网时保留最后一帧并后台无感重连（默认开启） */
  seamlessReconnect: boolean;
  /** 仿 Apollo：连接 Windows 端时按本地窗口动态匹配虚拟显示器比例与缩放（默认关闭） */
  vddAutoMatch: boolean;
  /** 启用动态虚拟屏时暂停对方物理显示器输出并在断开时强制还原（默认关闭） */
  vddPausePhysical: boolean;
}

const PREFS_PREFIX = "p2pcli.screen.prefs.";
const VALID_PROFILES: ReadonlySet<string> = new Set(["auto", "general", "terminal", "ide", "raw"]);
const VALID_QUALITIES: ReadonlySet<string> = new Set(["sharp", "balanced", "smooth"]);
const VALID_VIEWPORTS: ReadonlySet<string> = new Set(["fit", "native"]);

export const DEFAULT_SCREEN_PREFS: ScreenDevicePrefs = {
  version: 2,
  naturalScrollInvert: false,
  wheelSpeed: 1,
  keyProfile: "auto",
  altShortcuts: false,
  inlineIme: true,
  grabOnFullscreen: true,
  edgePanInNativeZoom: true,
  quality: "balanced",
  lastDisplay: null,
  viewportMode: "fit",
  stillCrispRefresh: true,
  adaptiveResolution: true,
  seamlessReconnect: true,
  vddAutoMatch: false,
  vddPausePhysical: false,
};

export function clampWheelSpeed(value: number): number {
  if (!Number.isFinite(value)) return 1;
  const clamped = Math.min(3, Math.max(0.5, value));
  return Math.round(clamped * 100) / 100;
}

/** 将 v1 或不完整的历史记录无缝迁移并校验为 v2 结构 */
export function migrateScreenPrefs(raw: Record<string, unknown> | Partial<ScreenDevicePrefs> | null | undefined): ScreenDevicePrefs {
  if (!raw || typeof raw !== "object") {
    return { ...DEFAULT_SCREEN_PREFS };
  }
  const src = raw as Partial<ScreenDevicePrefs>;
  const rawDisplay = typeof src.lastDisplay === "string" ? src.lastDisplay.trim() : "";
  return {
    version: 2,
    naturalScrollInvert: Boolean(src.naturalScrollInvert),
    wheelSpeed: clampWheelSpeed(typeof src.wheelSpeed === "number" ? src.wheelSpeed : 1),
    keyProfile: typeof src.keyProfile === "string" && VALID_PROFILES.has(src.keyProfile)
      ? (src.keyProfile as ScreenKeyProfile)
      : DEFAULT_SCREEN_PREFS.keyProfile,
    altShortcuts: Boolean(src.altShortcuts),
    inlineIme: src.inlineIme === undefined ? DEFAULT_SCREEN_PREFS.inlineIme : Boolean(src.inlineIme),
    grabOnFullscreen: src.grabOnFullscreen === undefined ? DEFAULT_SCREEN_PREFS.grabOnFullscreen : Boolean(src.grabOnFullscreen),
    edgePanInNativeZoom: src.edgePanInNativeZoom === undefined ? DEFAULT_SCREEN_PREFS.edgePanInNativeZoom : Boolean(src.edgePanInNativeZoom),
    quality: typeof src.quality === "string" && VALID_QUALITIES.has(src.quality)
      ? (src.quality as ScreenQualityPref)
      : DEFAULT_SCREEN_PREFS.quality,
    lastDisplay: rawDisplay.length > 0 ? rawDisplay : null,
    viewportMode: typeof src.viewportMode === "string" && VALID_VIEWPORTS.has(src.viewportMode)
      ? (src.viewportMode as ScreenViewportPref)
      : DEFAULT_SCREEN_PREFS.viewportMode,
    stillCrispRefresh: src.stillCrispRefresh === undefined ? DEFAULT_SCREEN_PREFS.stillCrispRefresh : Boolean(src.stillCrispRefresh),
    adaptiveResolution: src.adaptiveResolution === undefined ? DEFAULT_SCREEN_PREFS.adaptiveResolution : Boolean(src.adaptiveResolution),
    seamlessReconnect: src.seamlessReconnect === undefined ? DEFAULT_SCREEN_PREFS.seamlessReconnect : Boolean(src.seamlessReconnect),
    vddAutoMatch: src.vddAutoMatch === undefined ? DEFAULT_SCREEN_PREFS.vddAutoMatch : Boolean(src.vddAutoMatch),
    vddPausePhysical: src.vddPausePhysical === undefined ? DEFAULT_SCREEN_PREFS.vddPausePhysical : Boolean(src.vddPausePhysical),
  };
}

export function normalizeScreenPrefs(raw: Partial<ScreenDevicePrefs> | Record<string, unknown> | null | undefined): ScreenDevicePrefs {
  return migrateScreenPrefs(raw);
}

export function loadScreenPrefs(endpointId: string): ScreenDevicePrefs {
  if (!endpointId) return { ...DEFAULT_SCREEN_PREFS };
  try {
    if (typeof localStorage === "undefined") return { ...DEFAULT_SCREEN_PREFS };
    const raw = localStorage.getItem(`${PREFS_PREFIX}${endpointId}`);
    if (!raw) return { ...DEFAULT_SCREEN_PREFS };
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    const migrated = migrateScreenPrefs(parsed);
    if (parsed?.version !== 2) {
      localStorage.setItem(`${PREFS_PREFIX}${endpointId}`, JSON.stringify(migrated));
    }
    return migrated;
  } catch {
    return { ...DEFAULT_SCREEN_PREFS };
  }
}

export function saveScreenPrefs(endpointId: string, prefs: Partial<ScreenDevicePrefs>): ScreenDevicePrefs {
  const next = normalizeScreenPrefs({ ...loadScreenPrefs(endpointId), ...prefs });
  if (endpointId) {
    try {
      if (typeof localStorage === "undefined") return next;
      localStorage.setItem(`${PREFS_PREFIX}${endpointId}`, JSON.stringify(next));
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
