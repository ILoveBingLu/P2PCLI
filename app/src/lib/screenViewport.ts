/** 远程画面视口坐标换算（适应窗口 / 1:1 原始像素 / 捏合缩放 / 平移）与空格拖动画布状态机。 */

export type ViewportMode = "fit" | "native";

export interface ViewportState {
  mode: ViewportMode;
  /** fit 模式下的捏合放大倍数（1 ~ 8） */
  zoom: number;
  /** 相对居中位置的平移量（CSS 像素） */
  panX: number;
  panY: number;
}

export interface Size2D {
  width: number;
  height: number;
}

export interface ContentRect {
  left: number;
  top: number;
  width: number;
  height: number;
  scale: number;
  scrollable: boolean;
}

export interface StageRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export const INITIAL_VIEWPORT: ViewportState = {
  mode: "fit",
  zoom: 1,
  panX: 0,
  panY: 0,
};

function clamp(v: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, v));
}

export function fitScale(stage: Size2D, frame: Size2D): number {
  if (stage.width <= 0 || stage.height <= 0 || frame.width <= 0 || frame.height <= 0) return 1;
  return Math.min(stage.width / frame.width, stage.height / frame.height);
}

export function nativePixelScale(dpr: number): number {
  return 1 / (Number.isFinite(dpr) && dpr > 0 ? dpr : 1);
}

export function clampPan(state: ViewportState, stage: Size2D, frame: Size2D, dpr: number): ViewportState {
  if (stage.width <= 0 || stage.height <= 0 || frame.width <= 0 || frame.height <= 0) {
    return { ...state, panX: 0, panY: 0 };
  }
  const zoom = state.mode === "fit" ? clamp(Number.isFinite(state.zoom) ? state.zoom : 1, 1, 8) : 1;
  const scale = state.mode === "native" ? nativePixelScale(dpr) : fitScale(stage, frame) * zoom;
  const width = frame.width * scale;
  const height = frame.height * scale;
  const maxPanX = Math.max(0, (width - stage.width) / 2);
  const maxPanY = Math.max(0, (height - stage.height) / 2);
  return {
    mode: state.mode,
    zoom,
    panX: maxPanX === 0 ? 0 : clamp(state.panX, -maxPanX, maxPanX),
    panY: maxPanY === 0 ? 0 : clamp(state.panY, -maxPanY, maxPanY),
  };
}

export function computeContentRect(state: ViewportState, stage: Size2D, frame: Size2D, dpr: number): ContentRect {
  const clamped = clampPan(state, stage, frame, dpr);
  const scale = clamped.mode === "native" ? nativePixelScale(dpr) : fitScale(stage, frame) * clamped.zoom;
  const width = frame.width * scale;
  const height = frame.height * scale;
  const left = (stage.width - width) / 2 + clamped.panX;
  const top = (stage.height - height) / 2 + clamped.panY;
  return {
    left,
    top,
    width,
    height,
    scale,
    scrollable: width > stage.width + 0.5 || height > stage.height + 0.5,
  };
}

/** 鼠标屏幕坐标 → 远端归一化坐标（0~1） */
export function clientToRemote(
  clientX: number,
  clientY: number,
  stage: StageRect,
  content: ContentRect,
): { x: number; y: number; inside: boolean } | null {
  if (content.width <= 0 || content.height <= 0) return null;
  const sx = clientX - stage.left;
  const sy = clientY - stage.top;
  const rx = (sx - content.left) / content.width;
  const ry = (sy - content.top) / content.height;
  return {
    x: clamp(rx, 0, 1),
    y: clamp(ry, 0, 1),
    inside: rx >= 0 && rx <= 1 && ry >= 0 && ry <= 1,
  };
}

/** 远端归一化坐标（0~1） → stage 内偏移坐标 */
export function remoteToStage(rx: number, ry: number, content: ContentRect): { left: number; top: number } {
  return {
    left: content.left + rx * content.width,
    top: content.top + ry * content.height,
  };
}

/** 以当前指针为锚点进行触控板双指捏合缩放 */
export function applyPinchZoom(
  state: ViewportState,
  stage: Size2D,
  frame: Size2D,
  dpr: number,
  factor: number,
  anchorX: number,
  anchorY: number,
): ViewportState {
  if (stage.width <= 0 || stage.height <= 0 || frame.width <= 0 || frame.height <= 0 || !Number.isFinite(factor) || factor <= 0) {
    return state;
  }
  const base = fitScale(stage, frame);
  if (base <= 0) return state;
  const prev = computeContentRect(state, stage, frame, dpr);
  const rx = prev.width > 0 ? clamp((anchorX - prev.left) / prev.width, 0, 1) : 0.5;
  const ry = prev.height > 0 ? clamp((anchorY - prev.top) / prev.height, 0, 1) : 0.5;
  const nextScale = prev.scale * factor;
  const nextZoom = clamp(nextScale / base, 1, 8);
  if (nextZoom <= 1.02) {
    return { mode: "fit", zoom: 1, panX: 0, panY: 0 };
  }
  const newW = frame.width * base * nextZoom;
  const newH = frame.height * base * nextZoom;
  const panX = anchorX - rx * newW - (stage.width - newW) / 2;
  const panY = anchorY - ry * newH - (stage.height - newH) / 2;
  return clampPan({ mode: "fit", zoom: nextZoom, panX, panY }, stage, frame, dpr);
}

/** 放大或 1:1 模式下鼠标贴近边缘时的平滑平移增量（作用于 panX / panY） */
export function computeEdgePanDelta(
  cursorX: number,
  cursorY: number,
  stage: Size2D,
  edgePx = 36,
  maxSpeedPx = 18,
): { dx: number; dy: number } {
  if (stage.width <= 0 || stage.height <= 0 || edgePx <= 0 || maxSpeedPx <= 0) {
    return { dx: 0, dy: 0 };
  }
  let dx = 0;
  let dy = 0;
  if (cursorX >= 0 && cursorX < edgePx) {
    dx = ((edgePx - cursorX) / edgePx) * maxSpeedPx;
  } else if (cursorX <= stage.width && cursorX > stage.width - edgePx) {
    dx = -((cursorX - (stage.width - edgePx)) / edgePx) * maxSpeedPx;
  }
  if (cursorY >= 0 && cursorY < edgePx) {
    dy = ((edgePx - cursorY) / edgePx) * maxSpeedPx;
  } else if (cursorY <= stage.height && cursorY > stage.height - edgePx) {
    dy = -((cursorY - (stage.height - edgePx)) / edgePx) * maxSpeedPx;
  }
  return { dx, dy };
}

export type SpacePanAction =
  | { kind: "pass" }
  | { kind: "consume" }
  | { kind: "tap_space" }
  | { kind: "flush_down_then_pass" };

/**
 * 空格拖动画布状态机（仅在画面可平移时介入）：
 * - 正常快速打字（包括 Space 与下一字符重叠按下）立即补发 Space down，绝不丢字或打乱顺序。
 * - 按住 Space 后若鼠标移动/拖拽则转为平移视角，松开时不再误发空格。
 * - 带有 Ctrl/Alt/Meta 修饰键（如 Spotlight ⌘+Space / Win+Space）直接透传。
 */
export class SpacePanMachine {
  private state: "idle" | "armed" | "panning" | "flushed" = "idle";

  get isHolding(): boolean {
    return this.state === "armed" || this.state === "panning";
  }

  get isPanning(): boolean {
    return this.state === "panning";
  }

  onKeyDown(code: string, opts: { scrollable: boolean; repeat: boolean; hasModifiers: boolean }): SpacePanAction {
    if (code === "Space") {
      if (this.state === "idle") {
        if (!opts.scrollable || opts.hasModifiers) return { kind: "pass" };
        this.state = "armed";
        return { kind: "consume" };
      }
      if (this.state === "armed" || this.state === "panning") {
        return { kind: "consume" };
      }
      return { kind: "pass" };
    }
    if (this.state === "armed") {
      this.state = "flushed";
      return { kind: "flush_down_then_pass" };
    }
    if (this.state === "panning") {
      return { kind: "consume" };
    }
    return { kind: "pass" };
  }

  onKeyUp(code: string): SpacePanAction {
    if (code !== "Space") return { kind: "pass" };
    const prev = this.state;
    this.state = "idle";
    if (prev === "armed") return { kind: "tap_space" };
    if (prev === "panning") return { kind: "consume" };
    return { kind: "pass" };
  }

  /** 在按住 Space 期间开始指针按下或拖动 */
  onPointerDragStart(): boolean {
    if (this.state === "armed") {
      this.state = "panning";
      return true;
    }
    return this.state === "panning";
  }

  reset(): void {
    this.state = "idle";
  }
}
