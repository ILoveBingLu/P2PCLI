import { useCallback, useEffect, useRef, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  api,
  type HostEvent,
  type ReceivedVersionNotice,
  type UpdateProgress,
  type UpdateView,
  type VersionSyncStatusView,
} from "../api";
import { t } from "@/i18n";
import { isMobile } from "@/lib/platform";

/** 启动后过一会儿查一次，之后每 6 小时查一次 */
const FIRST_CHECK_DELAY = 5_000;
const CHECK_EVERY = 6 * 60 * 60 * 1000;

export function useUpdater() {
  const [version, setVersion] = useState<string | null>(null);
  const [update, setUpdate] = useState<UpdateView | null>(null);
  const [checking, setChecking] = useState(false);
  const [checkedAt, setCheckedAt] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  /** 下载安装失败的原因；和后台检查失败分开，检查失败不算更新失败 */
  const [installError, setInstallError] = useState<string | null>(null);
  /** 点了“稍后”的版本，这次运行里不再提示；有更新的版本照样提示 */
  const [dismissed, setDismissed] = useState<string | null>(null);
  const [versionSync, setVersionSync] = useState<VersionSyncStatusView | null>(null);
  const [dismissedPeer, setDismissedPeer] = useState<string | null>(null);
  const busy = useRef(false);

  const refreshVersionSync = useCallback(async () => {
    if (isMobile) return;
    try {
      const st = await api.versionSyncStatus();
      setVersionSync(st);
    } catch {
      // 忽略预览或尚未就绪时的短暂错误
    }
  }, []);

  const check = useCallback(async () => {
    if (busy.current) return;
    busy.current = true;
    setChecking(true);
    setError(null);
    try {
      setUpdate(await api.checkUpdate());
      setCheckedAt(Date.now());
    } catch (e) {
      setError(String(e));
    } finally {
      busy.current = false;
      setChecking(false);
    }
  }, []);

  const install = useCallback(async () => {
    // 便携版：打开发布页，让用户下载新的 zip 解压覆盖
    if (update?.portable) {
      if (update.page) void api.openUrl(update.page).catch(() => {});
      return;
    }
    setInstalling(true);
    setError(null);
    setInstallError(null);
    setProgress(null);
    try {
      await api.installUpdate(setProgress);
    } catch (e) {
      setError(String(e));
      setInstallError(String(e));
      setInstalling(false);
    }
  }, [update]);

  const dismissPeerNotice = useCallback(async (targetVersion?: string | null) => {
    try {
      const next = await api.versionSyncDismiss(targetVersion ?? null);
      setVersionSync(next);
    } catch {
      // 忽略
    }
    if (targetVersion) {
      setDismissedPeer(targetVersion);
    }
  }, []);

  useEffect(() => {
    getVersion().then(setVersion).catch(() => {});
    // 手机上的更新走应用商店，不查
    if (isMobile) return;
    void refreshVersionSync();
    const first = window.setTimeout(() => void check(), FIRST_CHECK_DELAY);
    const timer = window.setInterval(() => void check(), CHECK_EVERY);
    let cancelled = false;
    const unsubs: Promise<() => void>[] = [];
    if (isTauri()) {
      unsubs.push(
        listen("version-sync-changed", () => {
          if (!cancelled) void refreshVersionSync();
        }),
        listen<HostEvent>("host-event", (e) => {
          if (cancelled) return;
          if (e.payload.type === "version_update_notified") {
            const received = e.payload.notice;
            setDismissed(null);
            setDismissedPeer(null);
            void refreshVersionSync();
            if (!received.channel_mismatch) {
              void check();
            }
          } else if (e.payload.type === "remote_update_requested") {
            setDismissed(null);
            setDismissedPeer(null);
            setInstalling(true);
            void refreshVersionSync();
          }
        }),
        listen<{ state: string; version?: string; downloaded?: number; total?: number | null; reason?: string }>(
          "remote-update-status",
          (e) => {
            if (cancelled) return;
            const p = e.payload;
            if (p.state === "downloading") {
              setInstalling(true);
              setProgress({
                event: "downloading",
                downloaded: p.downloaded ?? 0,
                total: p.total ?? null,
              });
            } else if (p.state === "installing") {
              setInstalling(true);
              setProgress({ event: "installing" });
            } else if (p.state === "failed" || p.state === "manual_required") {
              setInstalling(false);
              if (p.reason) setInstallError(p.reason);
            } else if (p.state === "up_to_date") {
              setInstalling(false);
            }
          },
        ),
      );
    }
    return () => {
      cancelled = true;
      window.clearTimeout(first);
      window.clearInterval(timer);
      for (const p of unsubs) {
        void p.then((fn) => fn());
      }
    };
  }, [check, refreshVersionSync]);

  const peerNotice: ReceivedVersionNotice | null =
    versionSync?.pending_notice &&
    dismissedPeer !== versionSync.pending_notice.notice.target_version
      ? versionSync.pending_notice
      : null;

  const dismiss = useCallback(() => {
    if (update) {
      setDismissed(update.version);
    }
    if (peerNotice) {
      void dismissPeerNotice(peerNotice.notice.target_version);
    }
  }, [update, peerNotice, dismissPeerNotice]);

  return {
    version,
    update,
    checking,
    checkedAt,
    error,
    installing,
    installError,
    progress,
    check,
    install,
    versionSync,
    peerNotice,
    refreshVersionSync,
    dismissPeerNotice,
    /** 主界面要不要提示新版本 */
    notify: (!!update && (installing || dismissed !== update.version)) || !!peerNotice,
    dismiss,
  };
}

/** 下载进度的文字 */
export function progressText(p: UpdateProgress | null) {
  if (!p) return t("正在准备下载…");
  if (p.event === "installing") return t("下载完成，正在安装，马上重启…");
  const mb = (n: number) => (n / 1024 / 1024).toFixed(1);
  return p.total
    ? t("正在下载 {{value}}%（{{value2}} / {{value3}} MB）", { value: Math.floor((p.downloaded / p.total) * 100), value2: mb(p.downloaded), value3: mb(p.total) })
    : t("正在下载 {{value}} MB", { value: mb(p.downloaded) });
}
