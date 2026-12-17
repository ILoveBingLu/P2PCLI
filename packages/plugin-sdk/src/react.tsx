// React 用法：mountPlugin 按挂载位置渲染对应的组件，组件里用 usePluginContext / useDevice 拿环境。

import { useSyncExternalStore, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import type { Device } from "./api-types.ts";
import { connect, getContext, onContextChange } from "./index.ts";
import type { MountPoint, PluginContext } from "./protocol.ts";

export type PluginViews = Partial<Record<MountPoint, ComponentType>>;

const messageStyle = { padding: 16, fontSize: 13, lineHeight: 1.6, color: "#888" } as const;

/**
 * 连上 P2PCLI，按 context.mount 渲染对应的组件。
 * root 不写就用 #root，没有就在 body 里新建一个。
 */
export function mountPlugin(views: PluginViews, opts: { root?: HTMLElement } = {}): void {
  let el = opts.root ?? document.getElementById("root");
  if (!el) {
    el = document.createElement("div");
    document.body.appendChild(el);
  }
  const root = createRoot(el);
  connect().then(
    (ctx) => {
      const View = views[ctx.mount];
      root.render(View ? <View /> : <p style={messageStyle}>这个插件没有放在「{ctx.mount}」位置的界面。</p>);
    },
    (e: unknown) => {
      root.render(<p style={messageStyle}>插件连不上 P2PCLI：{e instanceof Error ? e.message : String(e)}</p>);
    },
  );
}

function subscribe(onChange: () => void): () => void {
  return onContextChange(() => onChange());
}

/** 当前环境（主题、语言、挂载位置、设备）。变了会重新渲染。只能在 mountPlugin 渲染出来的组件里用 */
export function usePluginContext(): PluginContext {
  const ctx = useSyncExternalStore(subscribe, getContext);
  if (!ctx) throw new Error("还没连上 P2PCLI：usePluginContext 只能在 mountPlugin 渲染的组件里用");
  return ctx;
}

/** 挂在设备详情页时是那台设备；挂在侧栏时是 null */
export function useDevice(): Device | null {
  return usePluginContext().device;
}
