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

const loaders: Record<ModuleId, () => Promise<{ default: ComponentType<ModulePanelProps> }>> = {
  external_sync: () => import("./externalSync/ExternalSyncPanel"),
  agent_quota: () => import("./agentQuota/AgentQuotaPanel"),
};

const cache = new Map<ModuleId, LazyPanel>();

/**
 * 仅在模块真正启用并被打开时才按需加载独立代码分包，未启用时零运行时初始化开销。
 */
export function getLazyModulePanel(id: ModuleId): LazyPanel {
  let panel = cache.get(id);
  if (!panel) {
    panel = lazy(loaders[id]);
    cache.set(id, panel);
  }
  return panel;
}
