// 临时浏览器救援端 WebSocket 传输与 E2E 会话状态机（零 Tauri 依赖、零本地存储）。
// 严格串行化 WebCrypto 加解密队列，保证 AES-256-GCM 帧序号在异步微任务下按传输顺序严格单调递增。

import {
  decodeTermPayload,
  decodeVideoPayload,
  encodeTermPayload,
  FRAME_CONTROL,
  FRAME_TERM_DATA,
  FRAME_VIDEO,
  WebRescueCipher,
  WebRescueHandshake,
  type RescueViewerText,
} from "./rescueCrypto";
import type {
  ScreenCodec,
  ScreenCursorShape,
  ScreenInput,
  ScreenKeyProfile,
  ScreenVideoConfig,
} from "./screenCodecCore";

export type RescueQuality = "sharp" | "balanced" | "smooth";

export interface RescueDisplayMode {
  width: number;
  height: number;
  hidpi?: boolean;
}

export interface RescueDisplay {
  id: string;
  name: string;
  width: number;
  height: number;
  primary: boolean;
  refresh_hz?: number;
  modes?: RescueDisplayMode[];
  mode?: RescueDisplayMode;
  virtual?: boolean;
}

export interface RescueLockKeys {
  caps?: boolean;
  num?: boolean;
  scroll?: boolean;
}

export interface RescueScreenEncoderInfo {
  name: string;
  hardware: boolean;
}

export interface RescueScreenOpen {
  display?: string | null;
  quality?: RescueQuality;
  control: boolean;
  codecs?: ScreenCodec[];
  color_tags?: boolean;
  wide_gamut?: boolean;
  chroma444?: boolean;
  clipboard?: boolean;
  refresh_hz?: number;
  keyboard?: "mac" | "pc";
  translate_keys?: boolean;
  key_profile?: ScreenKeyProfile;
  alt_shortcuts?: boolean;
  lock_sync?: boolean;
  audio?: boolean;
  still_crisp?: boolean;
  adaptive_resolution?: boolean;
}

export interface RescueScreenStarted {
  displays: RescueDisplay[];
  display: string;
  control: boolean;
  control_note?: string | null;
  input_v2?: boolean;
  translate_keys?: boolean;
  key_config?: boolean;
  lock_keys?: RescueLockKeys;
  display_modes?: boolean;
  virtual_displays?: boolean;
  adaptive_quality?: boolean;
}

export type RescueScreenHostMsg =
  | { t: "paused"; reason: "relay" | "connecting" }
  | { t: "resumed" }
  | { t: "switched"; display: string }
  | { t: "displays"; displays: RescueDisplay[]; note?: string }
  | {
      t: "stats";
      bitrate: number;
      fps: number;
      target_fps?: number;
      encoder?: RescueScreenEncoderInfo;
      encode_us?: number;
      scale_percent?: number;
    }
  | { t: "cursor"; x: number; y: number; visible: boolean }
  | { t: "cursor_shape"; shape: ScreenCursorShape }
  | { t: "lock_keys"; state: RescueLockKeys };

export type RescueScreenViewerMsg =
  | { t: "ack"; seq: number }
  | { t: "key_frame" }
  | { t: "switch"; display: string }
  | { t: "set_quality"; quality: RescueQuality }
  | { t: "input"; ev: ScreenInput }
  | { t: "translate_keys"; on: boolean }
  | { t: "key_config"; profile: ScreenKeyProfile; alt_shortcuts: boolean }
  | { t: "send_chord"; codes: string[] }
  | { t: "sync_lock_keys"; state: RescueLockKeys };

export type RescueHostMsg =
  | {
      t: "approved";
      control: boolean;
      transport: string;
      host_name: string;
      host_platform: string;
      screen_supported: boolean;
      term_supported: boolean;
    }
  | { t: "rejected"; reason: string }
  | { t: "revoked"; reason: string }
  | { t: "screen_started"; started: RescueScreenStarted }
  | { t: "video_config"; config: ScreenVideoConfig }
  | { t: "screen_host"; msg: RescueScreenHostMsg }
  | { t: "screen_ended"; message?: string | null }
  | { t: "term_opened"; term_id: number; shell: string }
  | { t: "term_exit"; term_id: number; code?: number | null; reason?: string | null }
  | { t: "pong"; ts: number };

export type RescueViewerMsg =
  | { t: "screen_start"; open: RescueScreenOpen }
  | { t: "screen_stop" }
  | { t: "screen_viewer"; msg: RescueScreenViewerMsg }
  | { t: "term_open"; term_id: number; cols: number; rows: number }
  | { t: "term_resize"; term_id: number; cols: number; rows: number }
  | { t: "term_close"; term_id: number }
  | { t: "ping"; ts: number }
  | { t: "disconnect" };

export type RescueConnectionPhase =
  | "idle"
  | "connecting"
  | "handshaking"
  | "awaiting_approval"
  | "connected"
  | "closed"
  | "error";

export interface RescueSessionSnapshot {
  phase: RescueConnectionPhase;
  sasCode: string | null;
  hostName: string | null;
  hostPlatform: string | null;
  control: boolean;
  screenSupported: boolean;
  termSupported: boolean;
  reason: string | null;
  pingMs: number | null;
}

export interface RescueTransport {
  onOpen: (() => void) | null;
  onText: ((data: string) => void) | null;
  onBinary: ((data: Uint8Array) => void) | null;
  onClose: ((reason: string) => void) | null;
  onError: ((err: string) => void) | null;
  sendText(data: string): void;
  sendBinary(data: Uint8Array): void;
  close(): void;
}

export class WebSocketRescueTransport implements RescueTransport {
  onOpen: (() => void) | null = null;
  onText: ((data: string) => void) | null = null;
  onBinary: ((data: Uint8Array) => void) | null = null;
  onClose: ((reason: string) => void) | null = null;
  onError: ((err: string) => void) | null = null;

  private ws: WebSocket | null;
  private closed = false;

  constructor(url: string) {
    const ws = new WebSocket(url);
    ws.binaryType = "arraybuffer";
    this.ws = ws;

    ws.onopen = () => {
      if (!this.closed) this.onOpen?.();
    };
    ws.onmessage = (ev) => {
      if (this.closed) return;
      if (typeof ev.data === "string") {
        this.onText?.(ev.data);
      } else if (ev.data instanceof ArrayBuffer) {
        this.onBinary?.(new Uint8Array(ev.data));
      } else if (ev.data instanceof Blob) {
        void ev.data.arrayBuffer().then((buf) => {
          if (!this.closed) this.onBinary?.(new Uint8Array(buf));
        });
      }
    };
    ws.onerror = () => {
      if (!this.closed) {
        this.onError?.("无法连接救援中继服务器（请检查服务器地址或 TLS 证书）");
      }
    };
    ws.onclose = (ev) => {
      if (!this.closed) {
        this.closed = true;
        this.onClose?.(ev.reason || "");
      }
    };
  }

  sendText(data: string): void {
    if (!this.closed && this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(data);
    }
  }

  sendBinary(data: Uint8Array): void {
    if (!this.closed && this.ws && this.ws.readyState === WebSocket.OPEN) {
      const view =
        data.buffer instanceof ArrayBuffer
          ? (data as Uint8Array<ArrayBuffer>)
          : new Uint8Array(data);
      this.ws.send(view);
    }
  }

  close(): void {
    this.closed = true;
    const ws = this.ws;
    this.ws = null;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      try {
        ws.close(1000, "viewer_closed");
      } catch {
        // 忽略关闭异常
      }
    }
  }
}

/** 官网（www.p2pcli.cn/rescue/）上的救火页面：页面在官网，数据经官方牵线服务器转发 */
const OFFICIAL_PAGE_HOSTS = ["www.p2pcli.cn", "p2pcli.cn"];
export const OFFICIAL_RESCUE_SERVER = "https://p2pcli.aiqji.cn";

/** 救援链接 # 后面带的转发服务器（server=…），只认 http(s)、ws(s) 地址，只取协议和主机 */
export function extractServerFromFragment(hash: string): string | null {
  const clean = hash.startsWith("#") ? hash.slice(1) : hash;
  if (!clean.includes("=")) return null;
  const val = new URLSearchParams(clean).get("server");
  if (!val) return null;
  try {
    const u = new URL(val);
    if (!["https:", "http:", "wss:", "ws:"].includes(u.protocol) || !u.host) return null;
    return `${u.protocol}//${u.host}`;
  } catch {
    return null;
  }
}

/**
 * 默认的转发服务器：链接里带了 server= 就用它；页面开在官网上就用官方牵线服务器；
 * 否则页面就是服务器自己带的（自建服务器），用页面所在的网站
 */
export function resolveDefaultRescueServerUrl(
  loc?: { protocol: string; origin: string; hash?: string; hostname?: string },
): string {
  const target =
    loc ?? (typeof window !== "undefined" ? window.location : undefined);
  if (!target) return "";
  const fromLink = target.hash ? extractServerFromFragment(target.hash) : null;
  if (fromLink) return fromLink;
  if (target.protocol === "http:" || target.protocol === "https:") {
    if (target.hostname && OFFICIAL_PAGE_HOSTS.includes(target.hostname)) {
      return OFFICIAL_RESCUE_SERVER;
    }
    return target.origin;
  }
  return "";
}

export function buildViewerWsUrl(serverBase: string, roomId: string): string {
  const raw = serverBase.trim();
  if (!raw) {
    throw new Error("请先填写牵线 / 救援中继服务器地址");
  }
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    throw new Error("服务器地址格式无效，请以 https:// 或 wss:// 开头");
  }
  let wsProto: string;
  if (parsed.protocol === "https:" || parsed.protocol === "wss:") {
    wsProto = "wss:";
  } else if (parsed.protocol === "http:" || parsed.protocol === "ws:") {
    wsProto = "ws:";
  } else {
    throw new Error(`不支持的服务器协议：${parsed.protocol}`);
  }
  return `${wsProto}//${parsed.host}/v1/rescue/viewer?room=${encodeURIComponent(roomId)}`;
}

export interface RescueClientCallbacks {
  onSnapshot?: (snap: RescueSessionSnapshot) => void;
  onHostControl?: (msg: RescueHostMsg) => void;
  onVideoFrame?: (frame: { seq: number; tsUs: number; key: boolean; data: Uint8Array }) => void;
  onTermData?: (termId: number, data: Uint8Array) => void;
}

const textEncoder = new TextEncoder();
const textDecoder = new TextDecoder();

/**
 * 浏览器端加密救援会话控制器。
 * 所有密钥、口令、帧队列仅存于此实例的内存中，调用 disconnectAndDestroy() 后立即销毁并清零。
 */
export class RescueClient {
  private readonly callbacks: RescueClientCallbacks;
  private readonly createTransport: (wsUrl: string) => RescueTransport;
  private snapshot: RescueSessionSnapshot = {
    phase: "idle",
    sasCode: null,
    hostName: null,
    hostPlatform: null,
    control: false,
    screenSupported: false,
    termSupported: false,
    reason: null,
    pingMs: null,
  };
  private transport: RescueTransport | null = null;
  private handshake: WebRescueHandshake | null = null;
  private cipher: WebRescueCipher | null = null;
  private txChain: Promise<void> = Promise.resolve();
  private rxChain: Promise<void> = Promise.resolve();
  private pingTimer: ReturnType<typeof setInterval> | null = null;
  private epoch = 0;

  constructor(
    callbacks: RescueClientCallbacks = {},
    createTransport: (wsUrl: string) => RescueTransport = (u) => new WebSocketRescueTransport(u),
  ) {
    this.callbacks = callbacks;
    this.createTransport = createTransport;
  }

  getSnapshot(): RescueSessionSnapshot {
    return { ...this.snapshot };
  }

  private setSnapshot(patch: Partial<RescueSessionSnapshot>): void {
    this.snapshot = { ...this.snapshot, ...patch };
    this.callbacks.onSnapshot?.(this.getSnapshot());
  }

  async connect(opts: {
    serverUrl: string;
    code: string;
    viewerLabel?: string;
  }): Promise<void> {
    this.cleanupSession("idle", null, false);
    const myEpoch = ++this.epoch;

    this.setSnapshot({
      phase: "connecting",
      sasCode: null,
      hostName: null,
      hostPlatform: null,
      control: false,
      screenSupported: false,
      termSupported: false,
      reason: null,
      pingMs: null,
    });

    let wsUrl: string;
    let clientHello: RescueViewerText;
    try {
      const begun = await WebRescueHandshake.begin(opts.code, opts.viewerLabel);
      if (myEpoch !== this.epoch) {
        begun.handshake.destroy();
        return;
      }
      this.handshake = begun.handshake;
      clientHello = begun.clientHello;
      wsUrl = buildViewerWsUrl(opts.serverUrl, begun.handshake.roomId);
    } catch (e) {
      this.cleanupSession("idle");
      this.setSnapshot({ phase: "error", reason: e instanceof Error ? e.message : String(e) });
      return;
    }

    const transport = this.createTransport(wsUrl);
    this.transport = transport;

    transport.onOpen = () => {
      if (myEpoch !== this.epoch) return;
      this.setSnapshot({ phase: "handshaking" });
      transport.sendText(JSON.stringify(clientHello));
    };

    transport.onText = (raw) => {
      if (myEpoch !== this.epoch) return;
      let msg: RescueViewerText;
      try {
        msg = JSON.parse(raw) as RescueViewerText;
      } catch {
        return;
      }
      if (msg.t === "error") {
        const reason = msg.message || "连接已断开";
        this.cleanupSession("error", reason);
        return;
      }
      if (msg.t === "server_hello" && this.handshake) {
        const hs = this.handshake;
        this.handshake = null;
        // 串入 rxChain，确保紧随 ServerHello 之后到达的首个加密二进制帧严格等待 cipher 就绪
        this.rxChain = this.rxChain.then(async () => {
          if (myEpoch !== this.epoch) {
            hs.destroy();
            return;
          }
          try {
            const done = await hs.complete(msg);
            if (myEpoch !== this.epoch) {
              done.cipher.destroy();
              return;
            }
            this.cipher = done.cipher;
            this.setSnapshot({
              phase: "awaiting_approval",
              sasCode: done.sasCode,
              hostName: done.hostName ?? null,
              hostPlatform: done.hostPlatform ?? null,
            });
          } catch (e) {
            if (myEpoch !== this.epoch) return;
            const reason = e instanceof Error ? e.message : String(e);
            this.cleanupSession("error", reason);
          }
        });
      }
    };

    transport.onBinary = (wire) => {
      if (myEpoch !== this.epoch) return;
      // 等 handshake.complete() 落定后再串联解密（两者在同一 WS 连接上顺序到达，先入 rxChain）
      this.rxChain = this.rxChain.then(async () => {
        if (myEpoch !== this.epoch) return;
        const cipher = this.cipher;
        if (!cipher || cipher.isDestroyed) return;
        try {
          const { frameType, payload } = await cipher.decrypt(wire);
          if (myEpoch !== this.epoch) return;
          this.handleDecryptedFrame(myEpoch, frameType, payload);
        } catch (e) {
          if (myEpoch !== this.epoch) return;
          const reason = e instanceof Error ? e.message : String(e);
          this.cleanupSession("error", reason);
        }
      });
    };

    transport.onError = (err) => {
      if (myEpoch !== this.epoch) return;
      this.cleanupSession("error", err);
    };

    transport.onClose = (reason) => {
      if (myEpoch !== this.epoch) return;
      if (this.snapshot.phase === "error" || this.snapshot.phase === "closed") return;
      this.cleanupSession(
        "closed",
        reason || "救援会话已结束",
      );
    };
  }

  private handleDecryptedFrame(epoch: number, frameType: number, payload: Uint8Array): void {
    if (epoch !== this.epoch) return;
    if (frameType === FRAME_VIDEO) {
      const parsed = decodeVideoPayload(payload);
      this.callbacks.onVideoFrame?.(parsed);
      return;
    }
    if (frameType === FRAME_TERM_DATA) {
      const parsed = decodeTermPayload(payload);
      this.callbacks.onTermData?.(parsed.termId, parsed.data);
      return;
    }
    if (frameType === FRAME_CONTROL) {
      const msg = JSON.parse(textDecoder.decode(payload)) as RescueHostMsg;
      if (msg.t === "approved") {
        this.setSnapshot({
          phase: "connected",
          control: msg.control,
          hostName: msg.host_name,
          hostPlatform: msg.host_platform,
          screenSupported: msg.screen_supported,
          termSupported: msg.term_supported,
        });
        this.startPingLoop(epoch);
      } else if (msg.t === "rejected") {
        this.cleanupSession("closed", msg.reason || "被控端拒绝了此次连接");
      } else if (msg.t === "revoked") {
        this.cleanupSession("closed", msg.reason || "临时救援口令已被被控端吊销");
      } else if (msg.t === "pong") {
        this.setSnapshot({ pingMs: Math.max(0, Date.now() - msg.ts) });
      }
      this.callbacks.onHostControl?.(msg);
    }
  }

  private startPingLoop(epoch: number): void {
    if (this.pingTimer) {
      clearInterval(this.pingTimer);
    }
    this.pingTimer = setInterval(() => {
      if (epoch !== this.epoch || this.snapshot.phase !== "connected") return;
      this.sendControl({ t: "ping", ts: Date.now() });
    }, 5000);
  }

  private enqueueEncrypted(frameType: number, payload: Uint8Array): void {
    const myEpoch = this.epoch;
    this.txChain = this.txChain.then(async () => {
      if (myEpoch !== this.epoch) return;
      const cipher = this.cipher;
      const transport = this.transport;
      if (!cipher || cipher.isDestroyed || !transport) return;
      const wire = await cipher.encrypt(frameType, payload);
      if (myEpoch !== this.epoch) return;
      transport.sendBinary(wire);
    });
  }

  sendControl(msg: RescueViewerMsg): void {
    const payload = textEncoder.encode(JSON.stringify(msg));
    this.enqueueEncrypted(FRAME_CONTROL, payload);
  }

  sendScreenStart(open: RescueScreenOpen): void {
    this.sendControl({ t: "screen_start", open });
  }

  sendScreenStop(): void {
    this.sendControl({ t: "screen_stop" });
  }

  sendScreenViewer(msg: RescueScreenViewerMsg): void {
    this.sendControl({ t: "screen_viewer", msg });
  }

  openTerminal(termId: number, cols: number, rows: number): void {
    this.sendControl({ t: "term_open", term_id: termId, cols, rows });
  }

  resizeTerminal(termId: number, cols: number, rows: number): void {
    this.sendControl({ t: "term_resize", term_id: termId, cols, rows });
  }

  closeTerminal(termId: number): void {
    this.sendControl({ t: "term_close", term_id: termId });
  }

  sendTermData(termId: number, data: Uint8Array): void {
    this.enqueueEncrypted(FRAME_TERM_DATA, encodeTermPayload(termId, data));
  }

  /** 主动断开并立即彻底销毁密钥与缓冲 */
  disconnectAndDestroy(reason = "已断开连接并销毁临时会话密钥"): void {
    if (this.cipher && !this.cipher.isDestroyed && this.transport) {
      try {
        this.sendControl({ t: "disconnect" });
      } catch {
        // 忽略关闭前最佳努力发送失败
      }
    }
    const transport = this.transport;
    const cipher = this.cipher;
    const hs = this.handshake;
    this.epoch += 1;
    this.transport = null;
    this.cipher = null;
    this.handshake = null;
    if (this.pingTimer) {
      clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
    this.setSnapshot({
      phase: "closed",
      sasCode: null,
      control: false,
      screenSupported: false,
      termSupported: false,
      reason,
      pingMs: null,
    });
    // 给 txChain 一点微任务时间发掉 Disconnect 后关闭 WS 并销毁密钥
    void this.txChain
      .catch(() => {})
      .finally(() => {
        cipher?.destroy();
        hs?.destroy();
        transport?.close();
      });
  }

  private cleanupSession(
    nextPhase: RescueConnectionPhase,
    reason: string | null = null,
    emitState = true,
  ): void {
    this.epoch += 1;
    if (this.pingTimer) {
      clearInterval(this.pingTimer);
      this.pingTimer = null;
    }
    this.handshake?.destroy();
    this.handshake = null;
    this.cipher?.destroy();
    this.cipher = null;
    this.transport?.close();
    this.transport = null;
    if (emitState) {
      this.setSnapshot({
        phase: nextPhase,
        sasCode: null,
        control: false,
        screenSupported: false,
        termSupported: false,
        reason,
        pingMs: null,
      });
    }
  }
}
