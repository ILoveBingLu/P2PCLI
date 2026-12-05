import { useEffect, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";

/** 应用的版本号（读一次就记住）；不在 Tauri 里（网页预览）时是空 */
let cached: Promise<string | null> | null = null;
function readVersion(): Promise<string | null> {
  cached ??= isTauri() ? getVersion().catch(() => null) : Promise.resolve(null);
  return cached;
}

/** 判断当前应用是否处于 Canary 开发者预览通道 */
export function isCanaryVersion(version: string | null): boolean {
  return import.meta.env.VITE_P2PCLI_CHANNEL === "canary" || (version?.includes("-canary") ?? false);
}

/** 当前版本号，比如 "0.1.26"；还没读到或读不到时是空 */
export function useAppVersion(): string | null {
  const [version, setVersion] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    void readVersion().then((v) => alive && setVersion(v));
    return () => {
      alive = false;
    };
  }, []);
  return version;
}
