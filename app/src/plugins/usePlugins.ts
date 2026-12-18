import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { isMobile } from "@/lib/platform";
import { pluginApi, type MountPoint, type PluginInfo } from "./api";

export interface PluginsState {
  plugins: PluginInfo[];
  /** 读失败时的原因；读不到当成一个都没装 */
  error: string | null;
  refresh: () => Promise<void>;
}

/** 读装了的插件，插件有变化（modules-changed）就重读。手机上不读 */
export function usePlugins(): PluginsState {
  const [plugins, setPlugins] = useState<PluginInfo[]>([]);
  const [error, setError] = useState<string | null>(null);

  const refresh = useCallback(async () => {
    if (isMobile) return;
    try {
      // 旧版本后端、预览页的假后端可能回空：当成一个都没装
      const list = await pluginApi.list();
      setPlugins(Array.isArray(list) ? list : []);
      setError(null);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  useEffect(() => {
    if (isMobile) return;
    void refresh();
    const unsub = listen("modules-changed", () => void refresh());
    return () => {
      void unsub.then((fn) => fn());
    };
  }, [refresh]);

  return { plugins, error, refresh };
}

/** 启用了、有界面、挂在这个位置的插件 */
export function pluginsAt(plugins: readonly PluginInfo[], mount: MountPoint): PluginInfo[] {
  return plugins.filter((p) => p.module.enabled && !!p.entryUrl && p.mounts.includes(mount));
}
