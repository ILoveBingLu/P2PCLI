import { useCallback, useEffect, useMemo, useRef } from "react";
import { Channel } from "@tauri-apps/api/core";
import { useTranslation } from "react-i18next";
import {
  API_VERSION,
  CHANNEL,
  isChannelMessage,
  type CallMessage,
  type EventMessage,
  type HostMessage,
  type MountPoint,
  type NotifyMessage,
  type PluginContext,
  type ResultMessage,
} from "@p2pcli/plugin-sdk/protocol";
import { api } from "../api";
import { useAppTheme } from "@/lib/theme";
import { useAppVersion } from "@/components/useAppVersion";
import { toast } from "@/components/ui/toast";
import { pluginApi, type PluginInfo } from "./api";

export type PluginDevice = NonNullable<PluginContext["device"]>;
type CallError = Extract<ResultMessage, { ok: false }>["error"];

/**
 * 插件页面的沙箱：能跑脚本、提交表单、开新窗口；不给 allow-same-origin，插件碰不到主窗口和 Tauri。
 * 千万别加 allow-same-origin、allow-top-navigation*、allow-popups-to-escape-sandbox：
 * Tauri 把自己的自定义协议当本地页面，p2pplugin 的页面一旦成了主窗口（或不受沙箱的新窗口）就能直接调全部 Tauri 指令
 */
const SANDBOX = "allow-scripts allow-forms allow-popups";

/** 主程序 <html> 上的配色变量：当前配色写在 <style> 里的那些，加上 style 属性里直接设的 --变量 */
function themeVars(vars: Record<string, string>): Record<string, string> {
  const out: Record<string, string> = { ...vars };
  const style = document.documentElement.style;
  for (let i = 0; i < style.length; i++) {
    const name = style.item(i);
    if (name.startsWith("--")) out[name] = style.getPropertyValue(name).trim();
  }
  return out;
}

/** context 里和插件无关的部分：深浅色、配色、语言、版本号 */
function useHostContext() {
  const theme = useAppTheme();
  const { i18n } = useTranslation();
  const version = useAppVersion();
  const lang: PluginContext["lang"] = (i18n.resolvedLanguage ?? i18n.language ?? "").toLowerCase().startsWith("zh") ? "zh-CN" : "en";
  return useMemo(
    () => ({ theme: theme.mode, themeVars: themeVars(theme.vars), lang, appVersion: version ?? "" }),
    [theme, lang, version],
  );
}

/** 后端 reject 的是 CallError 对象；别的错（指令不存在之类）都算 failed */
function toCallError(err: unknown): CallError {
  if (typeof err === "object" && err !== null) {
    const { code, message } = err as { code?: unknown; message?: unknown };
    if (typeof code === "string" && typeof message === "string") return { code: code as CallError["code"], message };
  }
  return { code: "failed", message: err instanceof Error ? err.message : String(err) };
}

const focused = () => document.visibilityState === "visible" && document.hasFocus();

/**
 * 一个插件界面：沙箱 iframe 加消息桥。只认这个 iframe 发来的消息；
 * 调用转给后端 plugin_call，事件和结果转回去；卸下时取消还没结束的调用。
 */
export function PluginFrame({ plugin, mount, device }: {
  plugin: PluginInfo;
  mount: MountPoint;
  /** 挂在设备页时是那台设备 */
  device: PluginDevice | null;
}) {
  const frameRef = useRef<HTMLIFrameElement>(null);
  const ready = useRef(false);
  const host = useHostContext();
  const mod = plugin.module;

  const context: PluginContext = {
    apiVersion: API_VERSION,
    plugin: { id: mod.id, name: mod.name, version: mod.version ?? "" },
    mount,
    device,
    ...host,
  };
  // 设备对象每次渲染都是新的，按内容比较，变了才重发
  const contextKey = JSON.stringify(context);
  const latest = useRef({ context, plugin });
  latest.current = { context, plugin };

  // postMessage 只能发 "*"：沙箱里的页面来源是不透明的
  const post = useCallback((msg: HostMessage) => {
    frameRef.current?.contentWindow?.postMessage(msg, "*");
  }, []);

  useEffect(() => {
    if (ready.current) post({ channel: CHANNEL, type: "context", context: latest.current.context });
  }, [contextKey, post]);

  useEffect(() => {
    let alive = true;
    // 插件给的调用 id → 发给后端的 id（加上这个界面的前缀，几个界面之间不会撞）
    const calls = new Map<string, string>();
    const prefix = crypto.randomUUID();

    const onCall = (msg: CallMessage) => {
      if (typeof msg.id !== "string" || calls.has(msg.id)) return;
      const callId = `${prefix}:${msg.id}`;
      calls.set(msg.id, callId);
      const current = () => alive && calls.get(msg.id) === callId;
      const onEvent = new Channel<unknown>();
      onEvent.onmessage = (event) => {
        if (current()) post({ channel: CHANNEL, type: "event", id: msg.id, event: event as EventMessage["event"] });
      };
      void pluginApi.call(latest.current.plugin.module.id, callId, msg.call, onEvent).then(
        (value) => ({ ok: true as const, value }),
        (err: unknown) => ({ ok: false as const, error: toCallError(err) }),
      ).then((res) => {
        if (!current()) return;
        calls.delete(msg.id);
        post({ channel: CHANNEL, type: "result", id: msg.id, ...res });
      });
    };

    const onNotify = (msg: NotifyMessage) => {
      const { module } = latest.current.plugin;
      if (!module.permissions.includes("notify")) return;
      const body = typeof msg.body === "string" ? msg.body.trim().slice(0, 500) : "";
      if (!body) return;
      // 标题前面带上插件名，免得插件冒充主程序；名字里带 P2PCLI 的再加上插件标识，冒充不了
      const extra = typeof msg.title === "string" ? msg.title.trim().slice(0, 120) : "";
      const name = module.name.trim().toLowerCase().includes("p2pcli") ? `${module.name} [${module.id}]` : module.name;
      const title = extra ? `${name} · ${extra}` : name;
      if (focused()) toast.notice(title, { description: body });
      else void api.notify(title, body).catch(() => {});
    };

    const onMessage = (e: MessageEvent) => {
      // 只认这个插件 iframe 发来的
      const win = frameRef.current?.contentWindow;
      if (!win || e.source !== win) return;
      if (!isChannelMessage(e.data)) return;
      const data = e.data as { type: string };
      switch (data.type) {
        case "ready":
          ready.current = true;
          post({ channel: CHANNEL, type: "context", context: latest.current.context });
          break;
        case "call":
          onCall(data as CallMessage);
          break;
        case "cancel": {
          const callId = calls.get((data as { id?: unknown }).id as string);
          if (callId) void pluginApi.cancel(callId).catch(() => {});
          break;
        }
        case "notify":
          onNotify(data as NotifyMessage);
          break;
      }
    };

    window.addEventListener("message", onMessage);
    return () => {
      alive = false;
      window.removeEventListener("message", onMessage);
      ready.current = false;
      for (const callId of calls.values()) void pluginApi.cancel(callId).catch(() => {});
      calls.clear();
    };
  }, [post]);

  if (!plugin.entryUrl) return null;
  return (
    <iframe
      ref={frameRef}
      src={plugin.entryUrl}
      sandbox={SANDBOX}
      title={mod.name}
      referrerPolicy="no-referrer"
      className="block h-full w-full flex-1 border-0 bg-background"
    />
  );
}
