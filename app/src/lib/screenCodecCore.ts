// 与 Tauri / 存储完全无关的 WebCodecs 解码、画布渲染、光标构建与键鼠输入合并核心。
// 桌面端（ScreenWindow.tsx）与免安装临时浏览器救援端（RescueScreenView.tsx）共用此模块。

export type ScreenCodec = "h264" | "h265";
export type ScreenMouseButton = "left" | "right" | "middle" | "back" | "forward";
export type ScreenKeyProfile = "auto" | "general" | "terminal" | "ide" | "raw";

export interface ScreenVideoConfig {
  codec: string;
  width: number;
  height: number;
  /** avcC / hvcC（base64） */
  description: string;
  /** 全范围（0~255）；没有就是视频范围（16~235） */
  full_range?: boolean;
  /** 色域；没有就是 sRGB */
  primaries?: "bt709" | "p3";
  /** 码流本身就是 4:4:4（H.265 Range Extensions）；没有就是 4:2:0 */
  chroma444?: boolean;
}

export interface ScreenCursorShape {
  id: number;
  width: number;
  height: number;
  hot_x: number;
  hot_y: number;
  scale: number;
  rgba: string;
}

export type ScreenInput =
  | { k: "move"; x: number; y: number }
  | { k: "button"; button: ScreenMouseButton; down: boolean; x: number; y: number }
  | { k: "wheel"; dx: number; dy: number; x: number; y: number }
  | { k: "key"; code: string; down: boolean }
  | { k: "release_all" }
  | { k: "text"; text: string }
  | { k: "relative_move"; dx: number; dy: number }
  | { k: "button_here"; button: ScreenMouseButton; down: boolean }
  | { k: "wheel_here"; dx: number; dy: number };

export interface CursorLook {
  url: string;
  width: number;
  height: number;
  hotX: number;
  hotY: number;
  css: string;
}

export const MOUSE_BUTTON_MAP: Record<number, ScreenMouseButton> = {
  0: "left",
  1: "middle",
  2: "right",
  3: "back",
  4: "forward",
};

const INPUT_COALESCE_MS = 16;

export function decodeBase64Bytes(b64: string): Uint8Array {
  const clean = b64.trim();
  const bin = atob(clean);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i += 1) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

export function isWideGamutDisplay(): boolean {
  return typeof matchMedia === "function" && matchMedia("(color-gamut: p3)").matches;
}

export function is420PixelFormat(fmt: VideoPixelFormat | null | undefined): boolean {
  if (!fmt) return false;
  return fmt.startsWith("I420") || fmt.startsWith("NV12");
}

export function videoCodecDisplayName(codec: string): string {
  return codec.startsWith("hvc1") || codec.startsWith("hev1") ? "H.265" : "H.264";
}

export function formatBitrateMbps(bps: number): string {
  const mbps = bps / 1e6;
  return mbps < 1 ? `${Math.round(bps / 1000)} kbps` : `${mbps.toFixed(1)} Mbps`;
}

let codecsProbe: Promise<ScreenCodec[]> | null = null;

/** 本机显卡能硬件解码的格式：优先 H.265（显卡支持时），H.264 保底 */
export function probeSupportedCodecs(): Promise<ScreenCodec[]> {
  codecsProbe ??= (async () => {
    if (typeof VideoDecoder === "undefined") return ["h264"];
    try {
      const s = await VideoDecoder.isConfigSupported({
        codec: "hvc1.1.6.L123.B0",
        codedWidth: 1920,
        codedHeight: 1080,
        hardwareAcceleration: "prefer-hardware",
      });
      return s.supported ? ["h265", "h264"] : ["h264"];
    } catch {
      return ["h264"];
    }
  })();
  return codecsProbe;
}

let hevc444Probe: Promise<boolean> | null = null;
let hevc444Broken = false;

export function markHevc444Broken(): void {
  hevc444Broken = true;
}

/** 当前会话中是否支持 H.265 4:4:4 硬件解码；仅存内存，若运行时解码失败可通过 markHevc444Broken 回退 4:2:0 */
export function probeHevc444Support(): Promise<boolean> {
  if (hevc444Broken) return Promise.resolve(false);
  hevc444Probe ??= (async () => {
    if (typeof VideoDecoder === "undefined") return false;
    if (!(await probeSupportedCodecs()).includes("h265")) return false;
    for (const codec of [
      "hvc1.4.10.L123.9E.8",
      "hvc1.4.10.L153.9E.8",
      "hvc1.4.10.L123.90",
      "hev1.4.10.L123.90",
    ]) {
      try {
        const s = await VideoDecoder.isConfigSupported({
          codec,
          codedWidth: 1920,
          codedHeight: 1080,
          hardwareAcceleration: "prefer-hardware",
        });
        if (s.supported) return true;
      } catch {
        // 继续探测下一个 profile 字符串
      }
    }
    return false;
  })();
  return hevc444Probe.then((ok) => ok && !hevc444Broken);
}

export function buildVideoDecoderConfig(
  cfg: ScreenVideoConfig,
  preferHardware = true,
): VideoDecoderConfig {
  const base: VideoDecoderConfig = {
    codec: cfg.codec,
    codedWidth: cfg.width,
    codedHeight: cfg.height,
    description: decodeBase64Bytes(cfg.description),
    optimizeForLatency: true,
    colorSpace: {
      primaries: (cfg.primaries === "p3" ? "smpte432" : "bt709") as VideoColorPrimaries,
      transfer: "iec61966-2-1",
      matrix: "bt709",
      fullRange: cfg.full_range === true,
    },
  };
  return preferHardware ? { ...base, hardwareAcceleration: "prefer-hardware" } : base;
}

/** 将被控端 RGBA 光标缩放到 1x CSS 尺寸并生成 Data URL 与 CSS cursor 声明 */
export function buildCursorLook(shape: ScreenCursorShape): CursorLook | null {
  if (typeof document === "undefined") return null;
  try {
    const full = document.createElement("canvas");
    full.width = shape.width;
    full.height = shape.height;
    const fullCtx = full.getContext("2d");
    if (!fullCtx) return null;
    const rgba = decodeBase64Bytes(shape.rgba);
    const bytes = new Uint8ClampedArray(rgba.byteLength);
    bytes.set(rgba);
    fullCtx.putImageData(new ImageData(bytes, shape.width, shape.height), 0, 0);

    const scale = shape.scale > 0 ? shape.scale : 1;
    const width = Math.max(1, Math.round(shape.width / scale));
    const height = Math.max(1, Math.round(shape.height / scale));
    const small = document.createElement("canvas");
    small.width = width;
    small.height = height;
    const ctx = small.getContext("2d");
    if (!ctx) return null;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(full, 0, 0, width, height);
    const url = small.toDataURL("image/png");
    const hotX = Math.min(width - 1, Math.max(0, Math.round(shape.hot_x / scale)));
    const hotY = Math.min(height - 1, Math.max(0, Math.round(shape.hot_y / scale)));
    return {
      url,
      width,
      height,
      hotX,
      hotY,
      css: `url(${url}) ${hotX} ${hotY}, default`,
    };
  } catch {
    return null;
  }
}

const META_CTRL_SWAP: Record<string, string> = {
  MetaLeft: "ControlLeft",
  MetaRight: "ControlRight",
  ControlLeft: "MetaLeft",
  ControlRight: "MetaRight",
};

/** 跨平台快捷键物理键位映射（Mac ↔ Windows/Linux 时按档位决定是否对调 ⌘ 与 Ctrl） */
export function mapCrossPlatformKeyCode(
  code: string,
  keyProfile: ScreenKeyProfile,
  localIsMac: boolean,
  remotePlatform: string,
): string {
  const remoteMac = remotePlatform === "macos";
  if (keyProfile === "raw" || localIsMac === remoteMac) {
    return code;
  }
  return META_CTRL_SWAP[code] ?? code;
}

export interface DecodedFrameInfo {
  width: number;
  height: number;
  timestamp: number;
  format: VideoPixelFormat | null;
}

export interface WebCodecsRendererCallbacks {
  onConfigured?: (info: {
    codec: string;
    width: number;
    height: number;
    hardware: boolean;
    chroma444: boolean;
    usedSystemFallback: boolean;
  }) => void;
  onFrameDrawn?: (info: DecodedFrameInfo) => void;
  onRequestKeyFrame?: () => void;
  onHevc444Fallback?: () => void;
  /** 协商了 Display P3，但解码器解出来的帧丢了 smpte432 原色标记（WKWebView 会这样）：
   *  再画到 display-p3 画布会二次压色、发灰偏色。调用方记下来，重开画面改走 sRGB */
  onP3Lost?: () => void;
  onError?: (message: string) => void;
  onDecoderRuntimeError?: () => void;
}

interface HeldFrame {
  data: Uint8Array;
  tsUs: number;
  key: boolean;
  onFrameDrawn?: (info: DecodedFrameInfo) => void;
}

/**
 * 封装 WebCodecs VideoDecoder + 单槽 rAF Canvas 2D 渲染。
 * 支持异步探测硬件能力期间暂存关键帧、自动退回 4:2:0，并在 destroy() 时清零画布与解码器。
 */
export class WebCodecsScreenRenderer {
  private callbacks: WebCodecsRendererCallbacks;
  private decoder: VideoDecoder | null = null;
  private canvas: HTMLCanvasElement | null = null;
  private ctx2d: CanvasRenderingContext2D | null = null;
  private ctx2dCanvas: HTMLCanvasElement | null = null;
  private ctx2dColorSpace: PredefinedColorSpace | null = null;
  private waitingForKey = true;
  private chroma444 = false;
  private formatSeen = false;
  private expectP3 = false;
  private primariesChecked = false;
  private hardware = false;
  private configuring: Promise<void> = Promise.resolve();
  private configPending = 0;
  private configEpoch = 0;
  private held: HeldFrame[] = [];
  private pendingFrame: { frame: VideoFrame; cb?: (info: DecodedFrameInfo) => void } | null = null;
  private rafId: number | null = null;
  private lastKeyAskMs = 0;
  private destroyed = false;
  private frameCallbacks = new Map<number, (info: DecodedFrameInfo) => void>();

  constructor(callbacks: WebCodecsRendererCallbacks = {}) {
    this.callbacks = callbacks;
  }

  get decodeQueueSize(): number {
    return this.decoder?.decodeQueueSize ?? 0;
  }

  get isHardware(): boolean {
    return this.hardware;
  }

  setCanvas(canvas: HTMLCanvasElement | null): void {
    if (this.canvas !== canvas) {
      this.canvas = canvas;
      this.ctx2d = null;
      this.ctx2dCanvas = null;
      this.ctx2dColorSpace = null;
    }
  }

  configure(cfg: ScreenVideoConfig, canvas?: HTMLCanvasElement | null): Promise<void> {
    if (this.destroyed) return Promise.resolve();
    if (canvas !== undefined) {
      this.setCanvas(canvas);
    }
    this.configPending += 1;
    const epoch = this.configEpoch;
    this.configuring = this.configuring.then(async () => {
      try {
        await this.configureInternal(cfg, epoch);
      } finally {
        this.configPending = Math.max(0, this.configPending - 1);
        if (this.configPending === 0 && !this.destroyed && epoch === this.configEpoch) {
          const frames = this.held;
          this.held = [];
          for (const f of frames) {
            this.decodeFrame(f.data, f.tsUs, f.key, f.onFrameDrawn);
          }
        }
      }
    });
    return this.configuring;
  }

  private async configureInternal(cfg: ScreenVideoConfig, epoch: number): Promise<void> {
    this.closeDecoderOnly();
    if (this.destroyed || epoch !== this.configEpoch) return;

    if (typeof VideoDecoder === "undefined") {
      this.callbacks.onError?.("当前环境不支持 WebCodecs VideoDecoder 硬件解码");
      return;
    }

    const chroma444 = cfg.chroma444 === true;
    this.chroma444 = chroma444;
    this.formatSeen = false;
    this.expectP3 = cfg.primaries === "p3";
    this.primariesChecked = false;

    let chosen = buildVideoDecoderConfig(cfg, true);
    let usedSystemFallback = false;
    try {
      const support = await VideoDecoder.isConfigSupported(chosen);
      if (this.destroyed || epoch !== this.configEpoch) return;
      if (!support.supported && chroma444) {
        markHevc444Broken();
        this.callbacks.onHevc444Fallback?.();
        return;
      }
      if (!support.supported) {
        chosen = buildVideoDecoderConfig(cfg, false);
        usedSystemFallback = true;
      }
    } catch {
      chosen = buildVideoDecoderConfig(cfg, false);
      usedSystemFallback = true;
    }

    if (this.destroyed || epoch !== this.configEpoch) return;

    this.hardware = chosen.hardwareAcceleration === "prefer-hardware";
    this.callbacks.onConfigured?.({
      codec: cfg.codec,
      width: cfg.width,
      height: cfg.height,
      hardware: this.hardware,
      chroma444,
      usedSystemFallback,
    });

    const decoder = new VideoDecoder({
      output: (frame) => {
        if (this.destroyed || epoch !== this.configEpoch) {
          frame.close();
          return;
        }
        if (!this.primariesChecked) {
          this.primariesChecked = true;
          const primaries = frame.colorSpace?.primaries as string | null | undefined;
          if (this.expectP3 && primaries != null && primaries !== "smpte432") {
            frame.close();
            this.reset();
            this.callbacks.onP3Lost?.();
            return;
          }
        }
        const cb = this.frameCallbacks.get(frame.timestamp);
        if (cb) this.frameCallbacks.delete(frame.timestamp);
        this.enqueueRenderFrame(frame, cb);
      },
      error: () => {
        if (this.destroyed || epoch !== this.configEpoch) return;
        if (this.chroma444 && !this.formatSeen) {
          markHevc444Broken();
          this.reset();
          this.callbacks.onHevc444Fallback?.();
          return;
        }
        this.reset();
        this.callbacks.onDecoderRuntimeError?.();
        this.requestKeyFrameThrottled();
      },
    });

    try {
      decoder.configure(chosen);
    } catch (e) {
      try {
        decoder.close();
      } catch {
        // 忽略关闭异常
      }
      this.callbacks.onError?.(String(e));
      return;
    }

    this.decoder = decoder;
    this.waitingForKey = true;
  }

  decodeFrame(
    data: Uint8Array,
    tsUs: number,
    key: boolean,
    onFrameDrawn?: (info: DecodedFrameInfo) => void,
  ): void {
    if (this.destroyed) return;
    if (this.configPending > 0) {
      this.held.push({ data, tsUs, key, onFrameDrawn });
      return;
    }
    const d = this.decoder;
    if (!d || d.state !== "configured" || (this.waitingForKey && !key)) {
      this.requestKeyFrameThrottled();
      return;
    }
    this.waitingForKey = false;
    if (onFrameDrawn) {
      this.frameCallbacks.set(tsUs, onFrameDrawn);
      if (this.frameCallbacks.size > 128) {
        const oldest = this.frameCallbacks.keys().next().value;
        if (oldest !== undefined) this.frameCallbacks.delete(oldest);
      }
    }
    try {
      d.decode(
        new EncodedVideoChunk({
          type: key ? "key" : "delta",
          timestamp: tsUs,
          data,
        }),
      );
    } catch {
      this.frameCallbacks.delete(tsUs);
      this.reset();
      this.callbacks.onDecoderRuntimeError?.();
      this.requestKeyFrameThrottled();
    }
  }

  private requestKeyFrameThrottled(): void {
    const now = Date.now();
    if (now - this.lastKeyAskMs > 1000) {
      this.lastKeyAskMs = now;
      this.callbacks.onRequestKeyFrame?.();
    }
  }

  private enqueueRenderFrame(
    frame: VideoFrame,
    cb?: (info: DecodedFrameInfo) => void,
  ): void {
    if (this.pendingFrame) {
      this.pendingFrame.frame.close();
    }
    this.pendingFrame = { frame, cb };

    if (typeof requestAnimationFrame !== "function") {
      this.flushRenderFrame();
      return;
    }
    if (this.rafId == null) {
      this.rafId = requestAnimationFrame(() => {
        this.rafId = null;
        this.flushRenderFrame();
      });
    }
  }

  private flushRenderFrame(): void {
    const entry = this.pendingFrame;
    this.pendingFrame = null;
    if (!entry) return;
    const { frame, cb } = entry;
    try {
      if (this.destroyed) return;
      const format = frame.format ?? null;
      this.formatSeen = true;
      const width = frame.displayWidth;
      const height = frame.displayHeight;
      const canvas = this.canvas;
      if (canvas) {
        if (canvas.width !== width || canvas.height !== height) {
          canvas.width = width;
          canvas.height = height;
        }
        // 只有码流本身标明 Display P3 且本机是广色域屏时才开 display-p3 画布；
        // 普通 sRGB 码流直接走 srgb 画布，避免在广色域屏上每帧多做一次 8 位 sRGB→P3 量化，同时缓存上下文避免每帧调 matchMedia/getContext
        const wantColorSpace: PredefinedColorSpace =
          this.expectP3 && isWideGamutDisplay() ? "display-p3" : "srgb";
        if (
          this.ctx2d == null ||
          this.ctx2dCanvas !== canvas ||
          this.ctx2dColorSpace !== wantColorSpace
        ) {
          this.ctx2d = canvas.getContext("2d", { colorSpace: wantColorSpace });
          this.ctx2dCanvas = canvas;
          this.ctx2dColorSpace = wantColorSpace;
        }
        this.ctx2d?.drawImage(frame, 0, 0);
      }
      const info: DecodedFrameInfo = {
        width,
        height,
        timestamp: frame.timestamp,
        format,
      };
      cb?.(info);
      this.callbacks.onFrameDrawn?.(info);
    } finally {
      frame.close();
    }
  }

  private closeDecoderOnly(): void {
    try {
      this.decoder?.close();
    } catch {
      // 解码器可能已关闭
    }
    this.decoder = null;
    this.waitingForKey = true;
  }

  reset(): void {
    this.configEpoch += 1;
    this.held = [];
    this.frameCallbacks.clear();
    if (this.rafId != null && typeof cancelAnimationFrame === "function") {
      cancelAnimationFrame(this.rafId);
      this.rafId = null;
    }
    if (this.pendingFrame) {
      this.pendingFrame.frame.close();
      this.pendingFrame = null;
    }
    this.closeDecoderOnly();
  }

  /** 彻底销毁渲染器并擦除画布像素（关页毁钥要求） */
  destroy(): void {
    this.destroyed = true;
    this.reset();
    if (this.canvas) {
      try {
        const ctx = this.canvas.getContext("2d");
        ctx?.clearRect(0, 0, this.canvas.width, this.canvas.height);
        this.canvas.width = 0;
        this.canvas.height = 0;
      } catch {
        // 忽略脱离文档时的画布清理异常
      }
      this.canvas = null;
      this.ctx2d = null;
      this.ctx2dCanvas = null;
      this.ctx2dColorSpace = null;
    }
  }
}

/**
 * 16ms 输入合并器：
 * 高频 mouse_move / relative_move / wheel / wheel_here 合并成最新一次批量下发，
 * 离散按键/点击在发出前先冲刷挂起移动，确保点击坐标与按压顺序严格一致。
 */
export class ScreenInputCoalescer {
  private readonly onFlush: (events: ScreenInput[]) => void;
  private readonly flushMs: number;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private lastFlushAt = 0;
  private pendingMove: { k: "move"; x: number; y: number } | null = null;
  private pendingWheel: { k: "wheel"; dx: number; dy: number; x: number; y: number } | null = null;
  private pendingRel: { k: "relative_move"; dx: number; dy: number } | null = null;
  private pendingWheelHere: { k: "wheel_here"; dx: number; dy: number } | null = null;
  private queue: ScreenInput[] = [];
  private destroyed = false;

  constructor(onFlush: (events: ScreenInput[]) => void, flushMs = INPUT_COALESCE_MS) {
    this.onFlush = onFlush;
    this.flushMs = Math.max(1, flushMs);
  }

  enqueueMove(x: number, y: number): void {
    if (this.destroyed) return;
    this.pendingMove = { k: "move", x, y };
    this.scheduleFlush();
  }

  enqueueWheel(dx: number, dy: number, x: number, y: number): void {
    if (this.destroyed) return;
    if (this.pendingWheel) {
      this.pendingWheel.dx += dx;
      this.pendingWheel.dy += dy;
      this.pendingWheel.x = x;
      this.pendingWheel.y = y;
    } else {
      this.pendingWheel = { k: "wheel", dx, dy, x, y };
    }
    this.scheduleFlush();
  }

  enqueueRelativeMove(dx: number, dy: number): void {
    if (this.destroyed) return;
    if (this.pendingRel) {
      this.pendingRel.dx += dx;
      this.pendingRel.dy += dy;
    } else {
      this.pendingRel = { k: "relative_move", dx, dy };
    }
    this.scheduleFlush();
  }

  enqueueWheelHere(dx: number, dy: number): void {
    if (this.destroyed) return;
    if (this.pendingWheelHere) {
      this.pendingWheelHere.dx += dx;
      this.pendingWheelHere.dy += dy;
    } else {
      this.pendingWheelHere = { k: "wheel_here", dx, dy };
    }
    this.scheduleFlush();
  }

  pushImmediate(ev: ScreenInput): void {
    if (this.destroyed) return;
    if (this.pendingMove) {
      this.queue.push(this.pendingMove);
      this.pendingMove = null;
    }
    this.queue.push(ev);
    this.flushNow();
  }

  private scheduleFlush(): void {
    if (this.timer != null || this.destroyed) return;
    const now = typeof performance !== "undefined" ? performance.now() : Date.now();
    const wait = Math.max(0, this.flushMs - (now - this.lastFlushAt));
    this.timer = setTimeout(() => {
      this.timer = null;
      this.flushNow();
    }, wait);
  }

  flushNow(): void {
    if (this.timer != null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    if (this.destroyed) return;
    this.lastFlushAt = typeof performance !== "undefined" ? performance.now() : Date.now();
    const batch = this.queue;
    this.queue = [];
    if (this.pendingMove) {
      batch.push(this.pendingMove);
      this.pendingMove = null;
    }
    if (this.pendingWheel) {
      batch.push(this.pendingWheel);
      this.pendingWheel = null;
    }
    if (this.pendingRel) {
      batch.push(this.pendingRel);
      this.pendingRel = null;
    }
    if (this.pendingWheelHere) {
      batch.push(this.pendingWheelHere);
      this.pendingWheelHere = null;
    }
    if (batch.length > 0) {
      this.onFlush(batch);
    }
  }

  reset(): void {
    if (this.timer != null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.pendingMove = null;
    this.pendingWheel = null;
    this.pendingRel = null;
    this.pendingWheelHere = null;
    this.queue = [];
  }

  destroy(): void {
    this.destroyed = true;
    this.reset();
  }
}
