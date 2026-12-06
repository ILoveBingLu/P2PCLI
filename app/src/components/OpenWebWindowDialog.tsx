// 远程网页窗口：受控机内置纯 Rust CDP 单标签页串流（自动探测 9333 cdp-share / 9222 浏览器 CDP），
// 主控端经 P2PCLI 加密端口转发并用 Chrome/Edge 独立应用窗口打开，无需额外脚本或手动配置转发。
import { useEffect, useState } from "react";
import { AppWindow, Globe, LoaderCircle, RefreshCw, Square } from "lucide-react";
import { api, type WebWindowOpenMode, type WebWindowStatusView } from "../api";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t, tr } from "@/i18n";

const OPEN_MODE_KEY = "p2pcli.webwindow.openMode";
const LAST_URL_KEY = "p2pcli.webwindow.lastUrl.";
const LAST_CDP_PORT_KEY = "p2pcli.webwindow.cdpPort.";

const PRESETS = [
  { id: "reuse", labelKey: "复用当前标签页", url: "" },
  { id: "gemini", label: "Gemini", url: "https://gemini.google.com/app" },
  { id: "chatgpt", label: "ChatGPT", url: "https://chatgpt.com" },
  { id: "claude", label: "Claude", url: "https://claude.ai" },
  { id: "grok", label: "Grok", url: "https://grok.com" },
] as const;

function loadOpenMode(): WebWindowOpenMode {
  try {
    const val = localStorage.getItem(OPEN_MODE_KEY);
    return val === "browser" ? "browser" : "app_window";
  } catch {
    return "app_window";
  }
}

function loadString(key: string): string {
  try { return localStorage.getItem(key) ?? ""; } catch { return ""; }
}

function saveString(key: string, val: string) {
  try { localStorage.setItem(key, val); } catch { /* 记不住就算了 */ }
}

export function OpenWebWindowDialog({ open, onOpenChange, connId, endpointId, deviceName, onStateChanged }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  connId: number;
  endpointId: string;
  deviceName: string;
  onStateChanged?: () => void;
}) {
  const [openMode, setOpenMode] = useState<WebWindowOpenMode>(loadOpenMode);
  const [customUrl, setCustomUrl] = useState<string>(() => loadString(LAST_URL_KEY + endpointId));
  const [cdpPortText, setCdpPortText] = useState<string>(() => loadString(LAST_CDP_PORT_KEY + endpointId));
  const [statusView, setStatusView] = useState<WebWindowStatusView | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [loadingStatus, setLoadingStatus] = useState(false);
  const [busy, setBusy] = useState(false);

  const refreshStatus = async () => {
    setLoadingStatus(true);
    setStatusError(null);
    try {
      const view = await api.webWindowStatus(connId);
      setStatusView(view);
    } catch (e) {
      setStatusError(tr(String(e)));
    } finally {
      setLoadingStatus(false);
    }
  };

  useEffect(() => {
    if (!open) return;
    setCustomUrl(loadString(LAST_URL_KEY + endpointId));
    setCdpPortText(loadString(LAST_CDP_PORT_KEY + endpointId));
    void refreshStatus();
    // 打开弹窗时刷新状态
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, connId, endpointId]);

  const remoteStatus = statusView?.status ?? null;
  const unsupportedRemote = Boolean(statusView && !statusView.supported_by_remote);

  const launch = async () => {
    if (unsupportedRemote || busy) return;
    const trimmedPort = cdpPortText.trim();
    let parsedPort: number | null = null;
    if (trimmedPort) {
      const n = Number(trimmedPort);
      if (!Number.isInteger(n) || n < 1 || n > 65535) {
        toast.error(t("自定义 CDP 端口必须是 1 到 65535 之间的整数"));
        return;
      }
      parsedPort = n;
    }

    const trimmedUrl = customUrl.trim();
    saveString(OPEN_MODE_KEY, openMode);
    saveString(LAST_URL_KEY + endpointId, trimmedUrl);
    saveString(LAST_CDP_PORT_KEY + endpointId, trimmedPort);

    setBusy(true);
    try {
      const started = await api.webWindowStart({
        conn_id: connId,
        initial_url: trimmedUrl || null,
        cdp_port: parsedPort,
        open_mode: openMode,
      });
      onStateChanged?.();
      onOpenChange(false);
      toast.success(t("已打开 {{name}} 的远程网页窗口（localhost:{{port}}）", {
        name: deviceName,
        port: started.local_port,
      }));
      if (openMode === "app_window" && started.opened_with === "browser") {
        toast.notice(t("未检测到 Chrome/Edge 等支持独立窗口的浏览器，已改用默认浏览器打开"));
      }
    } catch (e) {
      toast.error(tr(String(e)));
    } finally {
      setBusy(false);
    }
  };

  const stopService = async () => {
    setBusy(true);
    try {
      await api.webWindowStop(connId);
      onStateChanged?.();
      await refreshStatus();
      toast.success(t("已停止受控机上的远程网页窗口服务"));
    } catch (e) {
      toast.error(tr(String(e)));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(next) => !busy && onOpenChange(next)}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("打开 {{name}} 的远程网页窗口", { name: deviceName })}</DialogTitle>
          <DialogDescription>
            {t("通过 P2PCLI 内置加密转发与 CDP 单标签页串流，在本机以独立应用窗口操作对方电脑已登录的 Gemini、ChatGPT、Claude、Grok 或任意网页（无需额外脚本或手动配端口）。")}
          </DialogDescription>
        </DialogHeader>

        {statusError && (
          <div className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive" role="alert">
            {statusError}
          </div>
        )}

        {unsupportedRemote && (
          <div className="rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs" role="alert">
            {t("对方的 P2PCLI 版本较旧，请更新到包含远程网页窗口的 Canary 版本")}
          </div>
        )}

        {!unsupportedRemote && (
          <div className="flex flex-col gap-3 text-xs">
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted-surface/60 px-3 py-2">
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5 font-medium">
                  <span
                    className={`inline-block size-2 rounded-full ${
                      remoteStatus?.cdp_connected ? "bg-emerald-500" : "bg-amber-500"
                    }`}
                  />
                  <span>
                    {remoteStatus?.cdp_connected
                      ? t("远端 CDP 已就绪（{{backend}}）", {
                          backend: remoteStatus.cdp_port
                            ? `${remoteStatus.cdp_backend}:${remoteStatus.cdp_port}`
                            : remoteStatus.cdp_backend,
                        })
                      : t("远端 CDP 待连接或待授权")}
                  </span>
                  {remoteStatus?.server_running && (
                    <span className="text-muted-foreground">
                      · {statusView?.local_port ? `localhost:${statusView.local_port}` : `:${remoteStatus.server_port}`}
                    </span>
                  )}
                </div>
                <div className="mt-0.5 text-[11px] text-muted-foreground">
                  {remoteStatus ? tr(remoteStatus.detail) : t("正在检查远端浏览器 CDP 状态…")}
                </div>
              </div>
              <div className="flex items-center gap-1">
                <Button size="sm" variant="ghost" isDisabled={busy || loadingStatus} onPress={() => void refreshStatus()}>
                  <RefreshCw data-icon="inline-start" className={loadingStatus ? "animate-spin" : ""} />
                  {t("刷新")}
                </Button>
                {remoteStatus?.server_running && (
                  <Button size="sm" variant="ghost" isDisabled={busy} onPress={() => void stopService()}>
                    <Square data-icon="inline-start" />
                    {t("停止")}
                  </Button>
                )}
              </div>
            </div>

            <div className="flex flex-col gap-1.5">
              <span className="text-muted-foreground">{t("快捷站点预设")}</span>
              <div className="flex flex-wrap gap-1.5">
                {PRESETS.map((p) => {
                  const active = customUrl.trim() === p.url;
                  return (
                    <Button
                      key={p.id}
                      size="sm"
                      variant={active ? "outline" : "ghost"}
                      aria-pressed={active}
                      onPress={() => setCustomUrl(p.url)}
                    >
                      {"labelKey" in p ? t(p.labelKey) : p.label}
                    </Button>
                  );
                })}
              </div>
            </div>

            <div className="flex flex-col gap-1.5">
              <label htmlFor="web-window-url" className="text-muted-foreground">
                {t("任意网页地址（留空则复用远端当前标签页）")}
              </label>
              <Input
                id="web-window-url"
                value={customUrl}
                placeholder="https://gemini.google.com/app"
                onChange={(e) => setCustomUrl(e.currentTarget.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                    e.preventDefault();
                    void launch();
                  }
                }}
              />
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <span className="w-24 shrink-0 text-muted-foreground">{t("打开方式")}</span>
              <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={t("打开方式")}>
                <Button
                  size="sm"
                  variant={openMode === "app_window" ? "outline" : "ghost"}
                  aria-pressed={openMode === "app_window"}
                  onPress={() => setOpenMode("app_window")}
                >
                  {statusView?.app_window_browser
                    ? t("独立应用窗口（{{browser}}）", { browser: statusView.app_window_browser })
                    : t("独立应用窗口")}
                </Button>
                <Button
                  size="sm"
                  variant={openMode === "browser" ? "outline" : "ghost"}
                  aria-pressed={openMode === "browser"}
                  onPress={() => setOpenMode("browser")}
                >
                  {t("系统默认浏览器")}
                </Button>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <label htmlFor="web-window-cdp-port" className="w-24 shrink-0 text-muted-foreground">
                {t("CDP 端口")}
              </label>
              <Input
                id="web-window-cdp-port"
                className="h-8 flex-1 text-xs"
                value={cdpPortText}
                placeholder={t("留空自动探测（优先 cdp-share 9333，其次浏览器 9222）")}
                onChange={(e) => setCdpPortText(e.currentTarget.value)}
              />
            </div>
          </div>
        )}

        <DialogFooter>
          <Button variant="ghost" onPress={() => onOpenChange(false)} isDisabled={busy}>{t("取消")}</Button>
          <Button onPress={() => void launch()} isDisabled={busy || unsupportedRemote}>
            {busy
              ? <LoaderCircle data-icon="inline-start" className="animate-spin" />
              : openMode === "app_window" ? <AppWindow data-icon="inline-start" /> : <Globe data-icon="inline-start" />}
            {busy ? t("准备中…") : t("立即打开远程网页窗口")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
