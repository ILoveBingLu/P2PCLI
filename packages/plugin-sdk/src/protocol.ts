// 插件界面（iframe）和 P2PCLI 桌面端之间的消息格式，以及插件清单 plugin.json 的格式。
// 两边都按这份来：插件这头是本开发包，主程序那头是 app/src/plugins/（阶段 1）。改这里要两边一起改。

import type { Call, CallError, Device, Event, Permission } from "./api-types";

/** 所有消息都带这个字段，用来和页面上别的 postMessage 区分开 */
export const CHANNEL = "p2pcli-plugin";

/** 消息格式的版本，和接口版本分开算 */
export const PROTOCOL_VERSION = 1;

/** 接口版本，清单里的 apiVersion */
export const API_VERSION = 1;

/** 主程序给插件留的位置 */
export type MountPoint = "sidebar" | "deviceTab";

/** 主程序告诉插件的环境；加载时发一次，变了（换主题、换设备）再发 */
export interface PluginContext {
  apiVersion: typeof API_VERSION;
  plugin: { id: string; name: string; version: string };
  /** 这一份界面挂在哪 */
  mount: MountPoint;
  /** 挂在设备详情页时是那台设备；挂在侧栏时是 null */
  device: Device | null;
  theme: "light" | "dark";
  /** 主程序当前配色的 CSS 变量（如 "--accent": "#3b82f6"），插件把它们设到自己的 <html> 上，颜色就和主程序一样 */
  themeVars: Record<string, string>;
  lang: "zh-CN" | "en";
  /** P2PCLI 的版本号 */
  appVersion: string;
}

// ── 插件 → 主程序 ────────────────────────────────────────────

/** 插件加载好了，可以收 context 了。主程序收到后回 context */
export interface ReadyMessage {
  channel: typeof CHANNEL;
  protocol: typeof PROTOCOL_VERSION;
  type: "ready";
}

/** 发一次调用。id 由插件生成，同一个界面里不重复 */
export interface CallMessage {
  channel: typeof CHANNEL;
  type: "call";
  id: string;
  call: Call;
}

/** 取消一次还没结束的调用 */
export interface CancelMessage {
  channel: typeof CHANNEL;
  type: "cancel";
  id: string;
}

/** 发系统通知（要 notify 权限） */
export interface NotifyMessage {
  channel: typeof CHANNEL;
  type: "notify";
  title?: string;
  body: string;
}

export type PluginMessage = ReadyMessage | CallMessage | CancelMessage | NotifyMessage;

// ── 主程序 → 插件 ────────────────────────────────────────────

export interface ContextMessage {
  channel: typeof CHANNEL;
  type: "context";
  context: PluginContext;
}

/** 调用过程中的事件 */
export interface EventMessage {
  channel: typeof CHANNEL;
  type: "event";
  id: string;
  event: Event;
}

/** 调用的结果，每个 id 只有一条 */
export type ResultMessage =
  | { channel: typeof CHANNEL; type: "result"; id: string; ok: true; value: unknown }
  | { channel: typeof CHANNEL; type: "result"; id: string; ok: false; error: CallError };

export type HostMessage = ContextMessage | EventMessage | ResultMessage;

// ── 清单 plugin.json ─────────────────────────────────────────

export interface PluginManifest {
  /** 插件标识，规则见 docs/plugins/AGENTS.md */
  id: string;
  name: string;
  /** 语义化版本，如 1.2.0 */
  version: string;
  apiVersion: typeof API_VERSION;
  description?: string;
  author?: string;
  homepage?: string;
  /** 用到的权限，一个都不能少 */
  permissions: Permission[];
  ui?: {
    /** 界面入口，插件包里的相对路径，如 ui/index.html */
    entry: string;
    /** 挂在哪些位置，至少一个 */
    mounts: MountPoint[];
    /** 图标，插件包里的相对路径（PNG 或 SVG） */
    icon?: string;
  };
}

/** 判断一条 postMessage 是不是插件消息（不检查来源，来源由收的一方自己核对） */
export function isChannelMessage(data: unknown): data is { channel: typeof CHANNEL; type: string } {
  return typeof data === "object" && data !== null && (data as { channel?: unknown }).channel === CHANNEL
    && typeof (data as { type?: unknown }).type === "string";
}
