import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type ModuleId, type ModuleView } from "../api";

export interface OptionalModulesState {
  modules: ModuleView[];
  loading: boolean;
  error: string | null;
  busyId: ModuleId | null;
  refresh: () => Promise<void>;
  setEnabled: (
    id: ModuleId,
    enabled: boolean,
    riskAcknowledged?: boolean | null,
  ) => Promise<ModuleView>;
  purgeData: (id: ModuleId) => Promise<ModuleView>;
}

/**
 * 读取并订阅可选子模块注册表；未启用任何子模块时不触发任何子模块轮询或懒加载包。
 */
export function useOptionalModules(): OptionalModulesState {
  const [modules, setModules] = useState<ModuleView[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<ModuleId | null>(null);

  const refresh = useCallback(async () => {
    try {
      const list = await api.modulesList();
      setModules(list);
      setError(null);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const unsub = listen("modules-changed", () => {
      void refresh();
    });
    return () => {
      void unsub.then((fn) => fn());
    };
  }, [refresh]);

  const applyView = useCallback((updated: ModuleView) => {
    setModules((prev) =>
      prev.some((m) => m.id === updated.id)
        ? prev.map((m) => (m.id === updated.id ? updated : m))
        : [...prev, updated],
    );
  }, []);

  const setEnabled = useCallback(
    async (id: ModuleId, enabled: boolean, riskAcknowledged?: boolean | null) => {
      setBusyId(id);
      try {
        const updated = await api.modulesSetEnabled(id, enabled, riskAcknowledged);
        applyView(updated);
        setError(null);
        return updated;
      } finally {
        setBusyId((cur) => (cur === id ? null : cur));
      }
    },
    [applyView],
  );

  const purgeData = useCallback(
    async (id: ModuleId) => {
      setBusyId(id);
      try {
        const updated = await api.modulesPurgeData(id);
        applyView(updated);
        setError(null);
        return updated;
      } finally {
        setBusyId((cur) => (cur === id ? null : cur));
      }
    },
    [applyView],
  );

  return { modules, loading, error, busyId, refresh, setEnabled, purgeData };
}
