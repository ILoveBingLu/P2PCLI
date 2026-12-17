import { lazy, type ComponentType, type LazyExoticComponent } from "react";
import type { ModuleId, ModuleView } from "../api";

export interface ModulePanelProps {
  module: ModuleView;
  busy: boolean;
  onDisable: () => void;
  onPurge: () => void;
  onOpenSettings: () => void;
}

type LazyPanel = LazyExoticComponent<ComponentType<ModulePanelProps>>;

/**
 * 主程序自带界面的插件：标识 → 按需加载的界面分包。现在一个都没有；
 * 用户装的插件自带界面，以后在隔离框架里渲染，不走这里。
 */
const loaders: Partial<Record<ModuleId, () => Promise<{ default: ComponentType<ModulePanelProps> }>>> = {};

const cache = new Map<ModuleId, LazyPanel>();

/**
 * 仅在插件真正启用并被打开时才按需加载独立代码分包，未启用时零运行时初始化开销。
 * 没有自带界面的插件返回 null，由调用方显示通用的状态页。
 */
export function getLazyModulePanel(id: ModuleId): LazyPanel | null {
  const load = loaders[id];
  if (!load) return null;
  let panel = cache.get(id);
  if (!panel) {
    panel = lazy(load);
    cache.set(id, panel);
  }
  return panel;
}
