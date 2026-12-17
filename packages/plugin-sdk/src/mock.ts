// 模拟主程序：不开 P2PCLI，在普通浏览器标签页里开发插件界面。
// 用法：在 mountPlugin / connect 之前调用 createMockHost({ permissions: manifest.permissions })。

import type { BackupSnapshot, Call, Device, Event, Method, Permission, Results } from "./api-types.ts";
import { __setDefaultTransport, P2PError } from "./index.ts";
import type { PluginClient, Transport } from "./index.ts";
import { API_VERSION, CHANNEL } from "./protocol.ts";
import type { HostMessage, PluginContext, PluginMessage } from "./protocol.ts";

/** 自己接管某个调用。emit 推事件（如 stdout、progress），signal 在插件取消时触发 */
export type MockHandler<M extends Method> = (
  call: Extract<Call, { method: M }>,
  tools: { emit(event: Event): void; signal: AbortSignal },
) => Results[M] | Promise<Results[M]>;

export type MockHandlers = { [M in Method]?: MockHandler<M> };

export interface MockHostOptions {
  /** 清单里声明的权限，照 plugin.json 抄（可以直接传 manifest.permissions）。没声明的调用返回 not_declared */
  permissions: readonly string[];
  /** 发给插件的环境，没写的用默认值 */
  context?: Partial<Omit<PluginContext, "plugin">> & { plugin?: Partial<PluginContext["plugin"]> };
  /** devices.list 返回的设备；默认一台本机 Mac、一台在线的 Windows */
  devices?: Device[];
  /** 存储的初始内容 */
  storage?: Record<string, unknown>;
  /** 其他调用怎么回；没写的一律失败（failed） */
  handlers?: MockHandlers;
  /** 默认 true：装成默认通道，顶层的 connect()、exec() 等都走它。false 时自己拿 transport 去 createClient */
  install?: boolean;
}

export interface MockHost {
  transport: Transport;
  /** install 为 true 时是默认客户端 */
  client: PluginClient | null;
  /** 当前存储内容 */
  storage: Map<string, unknown>;
  /** 插件发过的通知 */
  notifications: { title?: string; body: string }[];
  /** 改环境（换主题、换挂载位置等）并推给插件 */
  setContext(patch: Partial<PluginContext>): void;
}

const DEFAULT_DEVICES: Device[] = [
  { id: "mock-local", name: "这台电脑", platform: "macos", status: "online", local: true },
  { id: "mock-windows", name: "办公室 Windows", platform: "windows", status: "online", code: "123456789", local: false },
];

/** 调用要的权限，和 crates/core/src/plugin_api/mod.rs 的 Call::permission 一致 */
function permissionOf(call: Call): Permission {
  switch (call.method) {
    case "devices.list":
      return "devices.read";
    case "exec":
      return "exec";
    case "fs.read":
    case "fs.list":
      return "fs.read";
    case "fs.write":
    case "fs.edit":
      return "fs.write";
    case "files.send":
      return call.to === undefined ? "transfer" : "fs.write";
    case "files.pull":
      return "transfer";
    case "screen.capture":
      return "screenshot";
    case "storage.get":
    case "storage.set":
    case "storage.delete":
    case "storage.keys":
      return "storage";
    case "backup.export":
      return "backup.export";
    case "backup.import":
      return "backup.import";
  }
}

/** backup.export 的假数据：本机当来源，别的设备放进连接历史 */
function fakeSnapshot(devices: Device[]): BackupSnapshot {
  const local = devices.find((d) => d.local) ?? devices[0];
  const others = devices.filter((d) => d !== local);
  return {
    format: "p2pcli-backup",
    version: 1,
    source: { id: local?.id ?? "mock-local", name: local?.name ?? "这台电脑", platform: local?.platform ?? "macos" },
    exported_at: Date.now(),
    recent: others.map((d) => ({ id: d.id, code: d.code ?? "", name: d.name, platform: d.platform, last_used: Date.now() })),
    remarks: Object.fromEntries(others.slice(0, 1).map((d) => [d.id, { device: "模拟备注", sessions: {} }])),
    trusted: [],
    paired: others.map((d) => ({ id: d.id, name: d.name, platform: d.platform, added_at: Date.now() })),
    relays: { include_official: true, entries: [], device_preferred: {} },
  };
}

export function createMockHost(opts: MockHostOptions): MockHost {
  const declared = new Set(opts.permissions);
  const devices = opts.devices ?? DEFAULT_DEVICES;
  const store = new Map<string, unknown>(Object.entries(opts.storage ?? {}));
  const notifications: MockHost["notifications"] = [];
  const handlers = (opts.handlers ?? {}) as Record<string, MockHandler<Method> | undefined>;
  const running = new Map<string, AbortController>();
  const listeners = new Set<(message: HostMessage) => void>();

  const { plugin, ...rest } = opts.context ?? {};
  const mount = rest.mount ?? "sidebar";
  let context: PluginContext = {
    apiVersion: API_VERSION,
    plugin: { id: "com.example.mock", name: "模拟插件", version: "0.0.0", ...plugin },
    mount,
    device: mount === "deviceTab" ? (devices.find((d) => !d.local) ?? null) : null,
    theme: "light",
    themeVars: {},
    lang: "zh-CN",
    appVersion: "0.0.0-mock",
    ...rest,
  };

  // 和真的主程序一样异步回消息
  const deliver = (message: HostMessage) => {
    void Promise.resolve().then(() => {
      for (const l of [...listeners]) l(message);
    });
  };
  const sendContext = () => deliver({ channel: CHANNEL, type: "context", context });

  async function answer(id: string, call: Call, signal: AbortSignal): Promise<unknown> {
    const perm = permissionOf(call);
    if (!declared.has(perm)) {
      throw new P2PError("not_declared", `插件清单里没有声明 ${perm} 权限，不能调用 ${call.method}`);
    }
    if ("device" in call && !devices.some((d) => d.id === call.device)) {
      throw new P2PError("no_such_device", `没有这台设备：${call.device}`);
    }
    const handler = handlers[call.method];
    if (handler) {
      const emit = (event: Event) => {
        if (!signal.aborted) deliver({ channel: CHANNEL, type: "event", id, event });
      };
      return handler(call as Extract<Call, { method: Method }>, { emit, signal });
    }
    switch (call.method) {
      case "devices.list":
        return devices;
      case "storage.get":
        return store.has(call.key) ? store.get(call.key) : null;
      case "storage.set":
        if (!call.key) throw new P2PError("invalid_argument", "存储的键不能为空");
        // 真主程序存成 JSON，这里也过一遍，存不进 JSON 的值会在开发时就暴露
        store.set(call.key, JSON.parse(JSON.stringify(call.value ?? null)));
        return null;
      case "storage.delete":
        return store.delete(call.key);
      case "storage.keys":
        return [...store.keys()].sort();
      case "backup.export":
        return fakeSnapshot(devices);
      case "backup.import":
        if (call.snapshot?.format !== "p2pcli-backup" || call.snapshot.version !== 1) {
          throw new P2PError("invalid_argument", "不是 P2PCLI 的备份：format 要是 p2pcli-backup，version 要是 1");
        }
        // 模拟环境不真的导入，什么都没加
        return { recent_added: 0, remarks_added: 0, trusted_added: 0, paired_added: 0, relays_added: 0, skipped_self: 0 };
      default:
        throw new P2PError("failed", `模拟环境没有实现 ${call.method}：在 createMockHost 的 handlers 里自己写一个`);
    }
  }

  function handle(message: PluginMessage) {
    switch (message.type) {
      case "ready":
        sendContext();
        break;
      case "call": {
        const { id, call } = message;
        const controller = new AbortController();
        running.set(id, controller);
        answer(id, call, controller.signal).then(
          (value) => {
            if (running.delete(id)) deliver({ channel: CHANNEL, type: "result", id, ok: true, value: value ?? null });
          },
          (e: unknown) => {
            if (!running.delete(id)) return;
            const error = e instanceof P2PError
              ? { code: e.code, message: e.message }
              : { code: "failed" as const, message: e instanceof Error ? e.message : String(e) };
            deliver({ channel: CHANNEL, type: "result", id, ok: false, error });
          },
        );
        break;
      }
      case "cancel":
        running.get(message.id)?.abort();
        running.delete(message.id);
        break;
      case "notify":
        if (!declared.has("notify")) {
          console.warn("[p2pcli 模拟] 清单里没有声明 notify 权限，真主程序会丢掉这条通知");
          break;
        }
        notifications.push(message.title === undefined ? { body: message.body } : { title: message.title, body: message.body });
        console.info(`[p2pcli 模拟] 通知：${message.title ? `${message.title}：` : ""}${message.body}`);
        break;
    }
  }

  const transport: Transport = {
    send: handle,
    listen(handler) {
      listeners.add(handler);
      return () => {
        listeners.delete(handler);
      };
    },
  };

  return {
    transport,
    client: opts.install === false ? null : __setDefaultTransport(transport),
    storage: store,
    notifications,
    setContext(patch) {
      context = { ...context, ...patch };
      sendContext();
    },
  };
}
