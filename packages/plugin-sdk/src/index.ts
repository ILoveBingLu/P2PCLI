// @p2pcli/plugin-sdk：插件界面（iframe 里的网页）和 P2PCLI 桌面端通信。
// 消息格式见 protocol.ts，每个调用的含义见 docs/plugins/AGENTS.md。

import type {
  BackupSnapshot,
  Call,
  Device,
  DeviceId,
  DirListing,
  ErrorCode,
  Event,
  ExecResult,
  FileText,
  ImportSummary,
  Method,
  Results,
  Saved,
  ScreenshotInfo,
  TransferInfo,
} from "./api-types.ts";
import { CHANNEL, PROTOCOL_VERSION, isChannelMessage } from "./protocol.ts";
import type { HostMessage, PluginContext, PluginMessage } from "./protocol.ts";

export type * from "./api-types.ts";
export { API_VERSION, CHANNEL, PROTOCOL_VERSION, isChannelMessage } from "./protocol.ts";
export type {
  CallMessage,
  CancelMessage,
  ContextMessage,
  EventMessage,
  HostMessage,
  MountPoint,
  NotifyMessage,
  PluginContext,
  PluginManifest,
  PluginMessage,
  ReadyMessage,
  ResultMessage,
} from "./protocol.ts";

// ── 错误 ─────────────────────────────────────────────────────

/** 调用失败。code 稳定，按它分情况处理；message 是给人看的中文 */
export class P2PError extends Error {
  readonly code: ErrorCode;

  constructor(code: ErrorCode, message: string) {
    super(message);
    this.name = "P2PError";
    this.code = code;
  }
}

export function isP2PError(e: unknown): e is P2PError {
  if (e instanceof P2PError) return true;
  // 页面里打进了两份开发包时 instanceof 不灵，按形状再认一次
  return e instanceof Error && e.name === "P2PError" && typeof (e as { code?: unknown }).code === "string";
}

function abortError(): DOMException {
  return new DOMException("调用已取消", "AbortError");
}

// ── 通道 ─────────────────────────────────────────────────────

/** 收发消息的通道。默认走 postMessage 和父窗口通信；模拟主程序和测试会换掉它 */
export interface Transport {
  send(message: PluginMessage): void;
  /** 收主程序发来的消息，返回取消订阅 */
  listen(handler: (message: HostMessage) => void): () => void;
}

/** 默认通道：只和父窗口（P2PCLI）说话，只收父窗口发来的插件消息 */
function windowTransport(): Transport {
  if (typeof window === "undefined") throw new Error("这里没有 window：不在浏览器里，请用 createMockHost() 或 createClient()");
  if (window.parent === window) {
    throw new Error("插件没有在 P2PCLI 里打开：请在 P2PCLI 里打开插件，或者开发时先调用 createMockHost()（@p2pcli/plugin-sdk/mock）");
  }
  return {
    // 主程序的源在各平台不一样（tauri://localhost、http://tauri.localhost），这里不限定；收的时候核对来源
    send: (message) => window.parent.postMessage(message, "*"),
    listen(handler) {
      const onMessage = (e: MessageEvent) => {
        if (e.source !== window.parent || !isChannelMessage(e.data)) return;
        handler(e.data as HostMessage);
      };
      window.addEventListener("message", onMessage);
      return () => window.removeEventListener("message", onMessage);
    },
  };
}

// ── 客户端 ───────────────────────────────────────────────────

export interface CallOptions {
  /** 结果之前推送的事件（stdout、stderr、progress、connecting） */
  onEvent?: (event: Event) => void;
  /** 取消后会通知主程序结束这次调用，Promise 以 AbortError 失败 */
  signal?: AbortSignal;
}

export type ExecOutput = ExecResult & { stdout: string; stderr: string };

export interface ExecOptions {
  /** 在哪个目录跑，不写是对方的用户目录 */
  cwd?: string;
  /** 超时秒数，不写不限时 */
  timeoutSecs?: number;
  signal?: AbortSignal;
  /** 每收到一段输出调一次，已经按 UTF-8 解好 */
  onStdout?: (text: string) => void;
  onStderr?: (text: string) => void;
}

export interface TransferOptions {
  onProgress?: (transfer: TransferInfo) => void;
  signal?: AbortSignal;
}

/** 插件能用的全部接口。顶层导出的函数都转给默认客户端 */
export interface PluginApi {
  devices: { list(): Promise<Device[]> };
  exec(device: DeviceId, command: string, opts?: ExecOptions): Promise<ExecOutput>;
  fs: {
    read(device: DeviceId, path: string): Promise<FileText>;
    list(device: DeviceId, path: string): Promise<DirListing>;
    write(device: DeviceId, path: string, text: string): Promise<Saved>;
    edit(device: DeviceId, path: string, oldText: string, newText: string, opts?: { all?: boolean }): Promise<Saved>;
  };
  files: {
    send(device: DeviceId, paths: string[], opts?: TransferOptions & { to?: string }): Promise<TransferInfo>;
    pull(device: DeviceId, paths: string[], opts?: TransferOptions): Promise<TransferInfo>;
  };
  screen: { capture(device: DeviceId, opts?: { display?: string; maxWidth?: number }): Promise<ScreenshotInfo> };
  storage: {
    get<T = unknown>(key: string): Promise<T | null>;
    set(key: string, value: unknown): Promise<void>;
    delete(key: string): Promise<boolean>;
    keys(): Promise<string[]>;
  };
  ui: { notify(body: string, opts?: { title?: string }): void };
  backup: {
    /** 读出本机的设备名单、备注、中继设置（不含记住的密码、私钥）；中继口令会带上，要加密保存 */
    export(opts?: { signal?: AbortSignal }): Promise<BackupSnapshot>;
    /** 合进本机，只加不改；每次都弹窗问用户 */
    import(snapshot: BackupSnapshot, opts?: { signal?: AbortSignal }): Promise<ImportSummary>;
  };
}

export interface PluginClient extends PluginApi {
  connect(): Promise<PluginContext>;
  getContext(): PluginContext | null;
  onContextChange(cb: (context: PluginContext) => void): () => void;
  call<M extends Method>(call: Extract<Call, { method: M }>, opts?: CallOptions): Promise<Results[M]>;
  /** 停止收消息，没结束的调用以 AbortError 失败 */
  dispose(): void;
}

interface Pending {
  resolve(value: unknown): void;
  reject(reason: unknown): void;
  onEvent?: (event: Event) => void;
  cleanup(): void;
}

/** 按给定通道建一个客户端。一般不用直接调，用顶层导出的函数就行 */
export function createClient(transport: Transport): PluginClient {
  let context: PluginContext | null = null;
  let connecting: Promise<PluginContext> | null = null;
  let resolveConnect: ((ctx: PluginContext) => void) | null = null;
  const listeners = new Set<(context: PluginContext) => void>();
  const pending = new Map<string, Pending>();
  const idPrefix = Math.random().toString(36).slice(2, 8);
  let seq = 0;

  const stop = transport.listen((msg) => {
    switch (msg.type) {
      case "context": {
        context = msg.context;
        applyTheme(msg.context);
        resolveConnect?.(msg.context);
        resolveConnect = null;
        for (const cb of [...listeners]) cb(msg.context);
        break;
      }
      case "event": {
        const p = pending.get(msg.id);
        if (!p?.onEvent) return;
        try {
          p.onEvent(msg.event);
        } catch (e) {
          console.error("[p2pcli] 处理调用事件时出错", e);
        }
        break;
      }
      case "result": {
        const p = pending.get(msg.id);
        if (!p) return;
        pending.delete(msg.id);
        p.cleanup();
        if (msg.ok) p.resolve(msg.value);
        else p.reject(new P2PError(msg.error.code, msg.error.message));
        break;
      }
    }
  });

  function connect(): Promise<PluginContext> {
    if (!connecting) {
      connecting = new Promise((resolve) => {
        if (context) return resolve(context);
        resolveConnect = resolve;
      });
      transport.send({ channel: CHANNEL, protocol: PROTOCOL_VERSION, type: "ready" });
    }
    return connecting;
  }

  function call<M extends Method>(c: Extract<Call, { method: M }>, opts: CallOptions = {}): Promise<Results[M]> {
    const { signal, onEvent } = opts;
    if (signal?.aborted) return Promise.reject(abortError());
    const id = `${idPrefix}-${++seq}`;
    return new Promise<Results[M]>((resolve, reject) => {
      let sent = false;
      const onAbort = () => {
        if (!pending.delete(id)) return;
        if (sent) transport.send({ channel: CHANNEL, type: "cancel", id });
        reject(abortError());
      };
      signal?.addEventListener("abort", onAbort, { once: true });
      pending.set(id, {
        resolve: resolve as (value: unknown) => void,
        reject,
        onEvent,
        cleanup: () => signal?.removeEventListener("abort", onAbort),
      });
      // 先等主程序回了 context 再发，保证 ready 在前
      connect().then(() => {
        if (!pending.has(id)) return;
        sent = true;
        transport.send({ channel: CHANNEL, type: "call", id, call: c });
      });
    });
  }

  const api = buildApi({
    call,
    notify(body, title) {
      connect().then(() => transport.send({ channel: CHANNEL, type: "notify", body, ...(title !== undefined && { title }) }));
    },
  });

  return {
    ...api,
    connect,
    getContext: () => context,
    onContextChange(cb) {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
    call,
    dispose() {
      stop();
      for (const [id, p] of pending) {
        pending.delete(id);
        p.cleanup();
        p.reject(abortError());
      }
      listeners.clear();
    },
  };
}

/** 上一次设到 <html> 上的主程序配色变量，下次没有了要删掉 */
let appliedVars: string[] = [];

/** 主程序换主题、换语言时，跟着改 <html> 的 dark 类、lang 和配色变量，@p2pcli/plugin-ui 的样式就对上了 */
function applyTheme(ctx: PluginContext): void {
  if (typeof document === "undefined") return;
  const html = document.documentElement;
  html.classList.toggle("dark", ctx.theme === "dark");
  html.style.colorScheme = ctx.theme;
  html.lang = ctx.lang;
  const vars = Object.entries(ctx.themeVars ?? {}).filter(([name, value]) => name.startsWith("--") && typeof value === "string");
  const names = new Set(vars.map(([name]) => name));
  for (const name of appliedVars) if (!names.has(name)) html.style.removeProperty(name);
  for (const [name, value] of vars) html.style.setProperty(name, value);
  appliedVars = [...names];
}

// ── 把底层调用包成好用的函数 ─────────────────────────────────

interface Core {
  call<M extends Method>(call: Extract<Call, { method: M }>, opts?: CallOptions): Promise<Results[M]>;
  notify(body: string, title?: string): void;
}

/** 去掉值是 undefined 的字段，线上 JSON 里不带它们 */
function defined<T extends object>(obj: T): T {
  return Object.fromEntries(Object.entries(obj).filter(([, v]) => v !== undefined)) as T;
}

/** base64 → 字节 */
function fromBase64(data: string): Uint8Array {
  const bin = atob(data);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  return bytes;
}

function buildApi(core: Core): PluginApi {
  return {
    devices: { list: () => core.call({ method: "devices.list" }) },

    async exec(device, command, opts = {}) {
      // 每路输出一个解码器，多字节字符被拆在两段里也能拼对
      const streams = {
        stdout: { decoder: new TextDecoder(), text: "", cb: opts.onStdout },
        stderr: { decoder: new TextDecoder(), text: "", cb: opts.onStderr },
      };
      const push = (s: (typeof streams)["stdout"], chunk: string) => {
        if (!chunk) return;
        s.text += chunk;
        s.cb?.(chunk);
      };
      const result = await core.call(
        defined({ method: "exec" as const, device, command, cwd: opts.cwd, timeout_secs: opts.timeoutSecs }),
        {
          signal: opts.signal,
          onEvent(e) {
            if (e.event === "stdout" || e.event === "stderr") {
              const s = streams[e.event];
              push(s, s.decoder.decode(fromBase64(e.data), { stream: true }));
            }
          },
        },
      );
      push(streams.stdout, streams.stdout.decoder.decode());
      push(streams.stderr, streams.stderr.decoder.decode());
      return { ...result, stdout: streams.stdout.text, stderr: streams.stderr.text };
    },

    fs: {
      read: (device, path) => core.call({ method: "fs.read", device, path }),
      list: (device, path) => core.call({ method: "fs.list", device, path }),
      write: (device, path, text) => core.call({ method: "fs.write", device, path, text }),
      edit: (device, path, oldText, newText, opts = {}) =>
        core.call(defined({ method: "fs.edit" as const, device, path, old: oldText, new: newText, all: opts.all })),
    },

    files: {
      send: (device, paths, opts = {}) =>
        core.call(defined({ method: "files.send" as const, device, paths, to: opts.to }), progressOptions(opts)),
      pull: (device, paths, opts = {}) => core.call({ method: "files.pull", device, paths }, progressOptions(opts)),
    },

    screen: {
      capture: (device, opts = {}) =>
        core.call(defined({ method: "screen.capture" as const, device, display: opts.display, max_width: opts.maxWidth })),
    },

    storage: {
      get: async <T>(key: string) => (await core.call({ method: "storage.get", key })) as T | null,
      set: async (key, value) => {
        await core.call({ method: "storage.set", key, value });
      },
      delete: (key) => core.call({ method: "storage.delete", key }),
      keys: () => core.call({ method: "storage.keys" }),
    },

    ui: { notify: (body, opts = {}) => core.notify(body, opts.title) },

    backup: {
      export: (opts = {}) => core.call({ method: "backup.export" }, { signal: opts.signal }),
      import: (snapshot, opts = {}) => core.call({ method: "backup.import", snapshot }, { signal: opts.signal }),
    },
  };
}

function progressOptions(opts: TransferOptions): CallOptions {
  const { onProgress, signal } = opts;
  return {
    signal,
    onEvent: onProgress && ((e) => {
      if (e.event === "progress") onProgress(e.transfer);
    }),
  };
}

// ── 默认客户端和顶层函数 ─────────────────────────────────────

let defaultClient: PluginClient | null = null;
/** 顶层 onContextChange 的订阅放在这里，换客户端（装模拟主程序）也不丢 */
const contextListeners = new Set<(context: PluginContext) => void>();

function install(c: PluginClient): PluginClient {
  c.onContextChange((ctx) => {
    for (const cb of [...contextListeners]) cb(ctx);
  });
  defaultClient = c;
  return c;
}

function client(): PluginClient {
  return defaultClient ?? install(createClient(windowTransport()));
}

/** 拿默认客户端办事；不在 P2PCLI 里时以 Promise 失败的形式报出来，而不是直接抛 */
function withClient<T>(fn: (c: PluginClient) => Promise<T>): Promise<T> {
  try {
    return fn(client());
  } catch (e) {
    return Promise.reject(e);
  }
}

/**
 * 内部用：换掉默认客户端的通道（createMockHost 靠它）。
 * 要在第一次调用 connect() 或任何接口之前换；没结束的调用会以 AbortError 失败。
 */
export function __setDefaultTransport(transport: Transport): PluginClient {
  defaultClient?.dispose();
  return install(createClient(transport));
}

/** 告诉主程序插件加载好了，等它发来环境信息。多次调用拿到的是同一个 Promise */
export function connect(): Promise<PluginContext> {
  return withClient((c) => c.connect());
}

/** 当前环境信息；还没连上是 null */
export function getContext(): PluginContext | null {
  return defaultClient?.getContext() ?? null;
}

/** 环境变了（换主题、换设备）时回调；返回取消订阅 */
export function onContextChange(cb: (context: PluginContext) => void): () => void {
  contextListeners.add(cb);
  return () => {
    contextListeners.delete(cb);
  };
}

/** 底层调用：直接发一个 Call，拿原样的结果 */
export function call<M extends Method>(c: Extract<Call, { method: M }>, opts?: CallOptions): Promise<Results[M]> {
  return withClient((cl) => cl.call(c, opts));
}

const api = buildApi({
  call: (c, opts) => withClient((cl) => cl.call(c, opts)),
  notify(body, title) {
    try {
      client().ui.notify(body, title === undefined ? {} : { title });
    } catch (e) {
      console.warn("[p2pcli] 通知没发出去", e);
    }
  },
});

/** 设备列表（权限 devices.read）。第一项是本机 */
export const devices = api.devices;
/** 在设备上跑命令（权限 exec），输出已解码成文字 */
export const exec = api.exec;
/** 读写对方的文本文件（fs.read / fs.write） */
export const fs = api.fs;
/** 发文件、拉文件（transfer；files.send 带 to 要 fs.write） */
export const files = api.files;
/** 截屏（screenshot，每次都弹窗） */
export const screen = api.screen;
/** 插件自己的键值存储（storage） */
export const storage = api.storage;
/** 系统通知（notify） */
export const ui = api.ui;
/** 备份：读出本机设备名单、备注、中继（backup.export），导入（backup.import，每次弹窗） */
export const backup = api.backup;
