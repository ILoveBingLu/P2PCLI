// 网页版 VS Code：受控机按需下载运行微软官方 `code serve-web`，主控端稳定端口转发并用应用窗口或浏览器打开
import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import { ArrowUp, ExternalLink, Folder, Globe, House, LoaderCircle, RefreshCw, Square } from "lucide-react";
import {
  api,
  formatSize,
  type ControllerProxyExit,
  type DirListing,
  type WebIdeDataMode,
  type WebIdeOpenMode,
  type WebIdeProgress,
  type WebIdeProgressEvent,
  type WebIdeProxyMode,
  type WebIdeStatusView,
} from "../api";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { toast } from "@/components/ui/toast";
import { t, tr } from "@/i18n";

const OPEN_MODE_KEY = "p2pcli.webide.openMode";
const DATA_MODE_KEY = "p2pcli.webide.dataMode";
const PROXY_MODE_KEY = "p2pcli.webide.proxyMode";
const PROXY_EXIT_KEY = "p2pcli.webide.proxyExit";
const EXT_PROXY_KEY = "p2pcli.webide.externalProxy";
const LAST_PATH_KEY = "p2pcli.webide.lastPath.";

function loadPref<T extends string>(key: string, allowed: readonly T[], fallback: T): T {
  try {
    const val = localStorage.getItem(key) as T | null;
    return val && allowed.includes(val) ? val : fallback;
  } catch {
    return fallback;
  }
}

function loadStringPref(key: string): string {
  try { return localStorage.getItem(key) ?? ""; } catch { return ""; }
}

function savePref(key: string, value: string) {
  try { localStorage.setItem(key, value); } catch { /* 记不住就算了 */ }
}

export function OpenWebIdeDialog({ open, onOpenChange, connId, endpointId, deviceName, onStateChanged }: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  connId: number;
  endpointId: string;
  deviceName: string;
  onStateChanged?: () => void;
}) {
  const [openMode, setOpenMode] = useState<WebIdeOpenMode>(() => loadPref(OPEN_MODE_KEY, ["app_window", "browser"] as const, "app_window"));
  const [dataMode, setDataMode] = useState<WebIdeDataMode>(() => loadPref(DATA_MODE_KEY, ["reuse", "isolated"] as const, "reuse"));
  const [proxyMode, setProxyMode] = useState<WebIdeProxyMode>(() => loadPref(PROXY_MODE_KEY, ["auto", "direct", "controller_proxy"] as const, "auto"));
  const [proxyExit, setProxyExit] = useState<ControllerProxyExit>(() => loadPref(PROXY_EXIT_KEY, ["direct_exit", "external_proxy"] as const, "direct_exit"));
  const [externalProxy, setExternalProxy] = useState<string>(() => loadStringPref(EXT_PROXY_KEY));
  const [acceptLicense, setAcceptLicense] = useState(false);

  const [statusView, setStatusView] = useState<WebIdeStatusView | null>(null);
  const [statusError, setStatusError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [switchingProxy, setSwitchingProxy] = useState(false);
  const [progress, setProgress] = useState<WebIdeProgress | null>(null);
  const [relayConfirm, setRelayConfirm] = useState<{ forceUpdate: boolean } | null>(null);

  const [listing, setListing] = useState<DirListing | null>(null);
  const [pathText, setPathText] = useState("");
  const [loadingDir, setLoadingDir] = useState(false);
  const [browseError, setBrowseError] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const [active, setActive] = useState(0);
  const dirReq = useRef(0);
  const listRef = useRef<HTMLDivElement>(null);

  const refreshStatus = async (mode = dataMode) => {
    setStatusError(null);
    try {
      const view = await api.webIdeStatus(connId, mode);
      setStatusView(view);
      if (view.license_accepted) setAcceptLicense(true);
    } catch (e) {
      setStatusError(tr(String(e)));
    }
  };

  const browse = async (path: string, fallbackHome = false) => {
    const id = ++dirReq.current;
    setLoadingDir(true);
    setBrowseError(null);
    try {
      const next = await api.listDir(connId, path);
      if (id !== dirReq.current) return;
      setListing(next);
      setPathText(next.path === "\\" ? "" : next.path);
      setFilter("");
      setActive(0);
    } catch (e) {
      if (id !== dirReq.current) return;
      if (fallbackHome && path) return void browse("");
      setBrowseError(tr(String(e)));
    } finally {
      if (id === dirReq.current) setLoadingDir(false);
    }
  };

  useEffect(() => {
    if (!open) {
      dirReq.current++;
      return;
    }
    setProgress(null);
    setRelayConfirm(null);
    setListing(null);
    void refreshStatus(dataMode);
    void browse(loadStringPref(LAST_PATH_KEY + endpointId), true);
    // 打开弹窗时初始化
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, connId, endpointId]);

  useEffect(() => {
    if (!open) return;
    const unlisten = listen<WebIdeProgressEvent>("web-ide-progress", (ev) => {
      if (ev.payload.conn_id === connId) setProgress(ev.payload.progress);
    });
    return () => { void unlisten.then((fn) => fn()); };
  }, [open, connId]);

  const shown = useMemo(() => {
    const dirs = listing?.dirs ?? [];
    const query = filter.trim().toLowerCase();
    return query ? dirs.filter((name) => name.toLowerCase().includes(query)) : dirs;
  }, [listing, filter]);

  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  const join = (name: string) => {
    const base = listing!.path;
    const sep = base.includes("\\") && !base.includes("/") ? "\\" : "/";
    return base.endsWith(sep) ? base + name : base + sep + name;
  };

  const atDrives = listing?.path === "\\";
  const target = listing && !atDrives ? listing.path : null;
  const remoteStatus = statusView?.status ?? null;
  const licenseReady = Boolean(statusView?.license_accepted || acceptLicense);
  const unsupportedRemote = Boolean(statusView && !statusView.supported_by_remote);
  const unsupportedPlatform = Boolean(remoteStatus && !remoteStatus.supported);

  const run = async (opts?: { forceUpdate?: boolean; allowRelay?: boolean }) => {
    if (!target || unsupportedRemote || unsupportedPlatform) return;
    const forceUpdate = opts?.forceUpdate ?? false;
    const allowRelay = opts?.allowRelay ?? false;
    if (!licenseReady) {
      toast.error(t("请先勾选同意微软 VS Code 许可协议"));
      return;
    }
    savePref(OPEN_MODE_KEY, openMode);
    savePref(DATA_MODE_KEY, dataMode);
    savePref(PROXY_MODE_KEY, proxyMode);
    savePref(PROXY_EXIT_KEY, proxyExit);
    savePref(EXT_PROXY_KEY, externalProxy.trim());

    setBusy(true);
    setRelayConfirm(null);
    setProgress(null);
    try {
      const started = await api.webIdeStart({
        conn_id: connId,
        folder: target,
        open_mode: openMode,
        data_mode: dataMode,
        proxy_mode: proxyMode,
        proxy_exit: proxyExit,
        external_proxy: externalProxy.trim() || null,
        force_update: forceUpdate,
        accept_license: true,
        allow_relay_download: allowRelay,
      });
      savePref(LAST_PATH_KEY + endpointId, target);
      onStateChanged?.();
      onOpenChange(false);
      toast.success(t("已在网页版 VS Code 打开 {{name}}：{{path}}", { name: deviceName, path: target }));
      if (openMode === "app_window" && started.opened_with === "browser") {
        toast.notice(t("未检测到 Chrome/Edge 等支持独立窗口的浏览器，已改用默认浏览器打开"));
      }
    } catch (e) {
      const msg = String(e);
      if (msg.includes("web_ide_relay_confirm")) {
        setRelayConfirm({ forceUpdate });
      } else {
        toast.error(tr(msg));
      }
    } finally {
      setBusy(false);
      void refreshStatus(dataMode);
    }
  };

  const toggleLiveProxy = async () => {
    if (!remoteStatus?.running) return;
    const nextMode: WebIdeProxyMode = remoteStatus.using_controller_proxy ? "direct" : "controller_proxy";
    setSwitchingProxy(true);
    try {
      const [, usingProxy] = await api.webIdeSetProxy(connId, nextMode, proxyExit, externalProxy.trim() || null);
      onStateChanged?.();
      await refreshStatus(dataMode);
      toast.success(usingProxy ? t("已免重启热切换为借用主控机网络") : t("已免重启热切换为受控机直连"));
    } catch (e) {
      toast.error(tr(String(e)));
    } finally {
      setSwitchingProxy(false);
    }
  };

  const stopService = async () => {
    setBusy(true);
    try {
      await api.webIdeStop(connId);
      onStateChanged?.();
      await refreshStatus(dataMode);
      toast.success(t("已停止受控机上的网页版 VS Code"));
    } catch (e) {
      toast.error(tr(String(e)));
    } finally {
      setBusy(false);
    }
  };

  const onListKey = (e: KeyboardEvent) => {
    if (!listing) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((i) => Math.min(i + 1, shown.length - 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((i) => Math.max(i - 1, 0));
    } else if (e.key === "Enter" && !e.nativeEvent.isComposing) {
      e.preventDefault();
      if (e.metaKey || e.ctrlKey) void run();
      else if (shown[active]) void browse(join(shown[active]));
    } else if (e.key === "Backspace" && !filter && listing.parent) {
      e.preventDefault();
      void browse(listing.parent);
    }
  };

  const rows = useMemo(() => shown.map((name, i) => (
    <button key={name} type="button" role="option" data-index={i} aria-selected={i === active}
      className="dir-picker-item" onClick={() => void browse(join(name))}>
      <Folder /><span className="truncate">{name}</span>
    </button>
    // eslint-disable-next-line react-hooks/exhaustive-deps
  )), [shown, active, connId]);

  const pct = progress?.percent != null ? Math.min(100, Math.max(0, Math.round(progress.percent))) : null;

  return (
    <Dialog open={open} onOpenChange={(next) => !busy && onOpenChange(next)}>
      <DialogContent className="max-w-xl">
        <DialogHeader>
          <DialogTitle>{t("用网页版 VS Code 打开 {{name}} 上的文件夹", { name: deviceName })}</DialogTitle>
          <DialogDescription>
            {t("受控机运行微软官方 code serve-web 并在本地端口打开完整 VS Code 界面（主题、布局与快捷键完整保留）。仅支持受控机为 64 位系统（x64 / ARM64），不支持 32 位 Windows。")}
          </DialogDescription>
        </DialogHeader>

        {statusError && (
          <div className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive" role="alert">
            {statusError}
          </div>
        )}

        {unsupportedRemote && (
          <div className="rounded-md border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs" role="alert">
            {t("对方的 P2PCLI 版本较旧，不支持网页版 VS Code，请更新对方的 P2PCLI")}
          </div>
        )}

        {unsupportedPlatform && (
          <div className="rounded-md border border-destructive/40 bg-destructive/10 px-3 py-2 text-xs text-destructive" role="alert">
            {tr(remoteStatus?.unsupported_reason ?? t("受控机系统暂不支持网页版 VS Code（仅支持 64 位系统）"))}
          </div>
        )}

        {remoteStatus?.running && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border border-border bg-muted-surface/60 px-3 py-2 text-xs">
            <div className="min-w-0 flex-1">
              <div className="font-medium">
                {t("受控端服务运行中")} · {statusView?.local_port ? `localhost:${statusView.local_port}` : `:${remoteStatus.port}`}
              </div>
              <div className="text-muted-foreground">
                {remoteStatus.using_controller_proxy ? t("当前出口：经主控机代理（扩展安装与请求自动走主控机）") : t("当前出口：受控机直连")}
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-1.5">
              <Button size="sm" variant="outline" isDisabled={busy || switchingProxy} onPress={() => void toggleLiveProxy()}>
                {switchingProxy ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Globe data-icon="inline-start" />}
                {remoteStatus.using_controller_proxy ? t("切回直连（免重启）") : t("借主控机网（免重启）")}
              </Button>
              <Button size="sm" variant="ghost" isDisabled={busy || !target} onPress={() => void run({ forceUpdate: true })}>
                <RefreshCw data-icon="inline-start" />{t("检查更新")}
              </Button>
              <Button size="sm" variant="ghost" isDisabled={busy} onPress={() => void stopService()}>
                <Square data-icon="inline-start" />{t("停止")}
              </Button>
            </div>
          </div>
        )}

        {!unsupportedRemote && !unsupportedPlatform && (
          <div className="flex min-w-0 flex-col gap-3">
            <div className="editor-folder">
              <div className="dir-picker-head">
                <Button variant="ghost" size="icon-xs" aria-label={t("上一级")} title={t("上一级（删除键）")}
                  isDisabled={!listing?.parent || loadingDir} onPress={() => listing?.parent && void browse(listing.parent)}>
                  <ArrowUp />
                </Button>
                <Button variant="ghost" size="icon-xs" aria-label={t("用户目录")} title={t("用户目录")}
                  isDisabled={loadingDir} onPress={() => void browse("")}>
                  <House />
                </Button>
                <Input className="editor-folder-path" value={atDrives ? "" : pathText} placeholder={atDrives ? t("所有磁盘") : "~/projects/app"}
                  aria-label={t("对方电脑上的文件夹")} title={t("可以直接改路径，回车跳过去")}
                  onChange={(e) => setPathText(e.currentTarget.value)}
                  onKeyDown={(e) => { if (e.key === "Enter" && !e.nativeEvent.isComposing) { e.preventDefault(); void browse(pathText.trim()); } }} />
                {loadingDir && <LoaderCircle className="dir-picker-spin animate-spin" aria-label={t("读取中")} />}
              </div>
              <div className="dir-picker-filter">
                <Input autoFocus value={filter} placeholder={t("筛选子目录")} aria-label={t("筛选子目录")}
                  onChange={(e) => { setFilter(e.target.value); setActive(0); }} onKeyDown={onListKey} />
              </div>
              <div ref={listRef} className="dir-picker-list editor-folder-list" role="listbox" aria-label={t("子目录")}>
                {listing ? rows : loadingDir && <div className="dir-picker-empty">{t("读取中…")}</div>}
                {listing && shown.length === 0 && !loadingDir &&
                  <div className="dir-picker-empty">{filter ? t("没有匹配的子目录") : t("没有子目录")}</div>}
                {listing?.truncated && <div className="dir-picker-empty">{t("子目录太多，只列出了前 {{shown}} 个，可以输入名字筛选", { shown: listing.dirs.length })}</div>}
              </div>
              {browseError && <div className="dir-picker-error" role="alert">{browseError}</div>}
            </div>

            <div className="grid gap-2 text-xs">
              <div className="flex flex-wrap items-center gap-2">
                <span className="w-24 shrink-0 text-muted-foreground">{t("打开方式")}</span>
                <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={t("打开方式")}>
                  <Button size="sm" variant={openMode === "app_window" ? "outline" : "ghost"} aria-pressed={openMode === "app_window"}
                    onPress={() => setOpenMode("app_window")}>
                    {statusView?.app_window_browser
                      ? t("独立应用窗口（{{browser}}）", { browser: statusView.app_window_browser })
                      : t("独立应用窗口")}
                  </Button>
                  <Button size="sm" variant={openMode === "browser" ? "outline" : "ghost"} aria-pressed={openMode === "browser"}
                    onPress={() => setOpenMode("browser")}>
                    {t("系统默认浏览器")}
                  </Button>
                </div>
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <span className="w-24 shrink-0 text-muted-foreground">{t("下载与扩展网络")}</span>
                <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={t("下载与扩展网络")}>
                  {([
                    ["auto", t("自动借网")],
                    ["controller_proxy", t("始终走主控机")],
                    ["direct", t("仅受控机直连")],
                  ] as const).map(([id, label]) => (
                    <Button key={id} size="sm" variant={proxyMode === id ? "outline" : "ghost"} aria-pressed={proxyMode === id}
                      onPress={() => setProxyMode(id)}>
                      {label}
                    </Button>
                  ))}
                </div>
              </div>

              {proxyMode !== "direct" && (
                <div className="flex flex-wrap items-center gap-2">
                  <span className="w-24 shrink-0 text-muted-foreground">{t("主控机出口")}</span>
                  <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
                    <Button size="sm" variant={proxyExit === "direct_exit" ? "outline" : "ghost"} aria-pressed={proxyExit === "direct_exit"}
                      onPress={() => setProxyExit("direct_exit")}>
                      {t("本机直出（系统 TUN / VPN）")}
                    </Button>
                    <Button size="sm" variant={proxyExit === "external_proxy" ? "outline" : "ghost"} aria-pressed={proxyExit === "external_proxy"}
                      onPress={() => setProxyExit("external_proxy")}>
                      {t("指定外部代理")}
                    </Button>
                    {proxyExit === "external_proxy" && (
                      <Input className="h-7 w-40 text-xs" value={externalProxy}
                        placeholder={statusView?.configured_proxy ?? "127.0.0.1:7890"}
                        aria-label={t("外部 HTTP 代理地址")}
                        onChange={(e) => setExternalProxy(e.currentTarget.value)} />
                    )}
                  </div>
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2">
                <span className="w-24 shrink-0 text-muted-foreground">{t("扩展与设置目录")}</span>
                <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={t("扩展与设置目录")}>
                  <Button size="sm" variant={dataMode === "reuse" ? "outline" : "ghost"} aria-pressed={dataMode === "reuse"}
                    onPress={() => { setDataMode("reuse"); void refreshStatus("reuse"); }}>
                    {t("复用受控机现有扩展（推荐）")}
                  </Button>
                  <Button size="sm" variant={dataMode === "isolated" ? "outline" : "ghost"} aria-pressed={dataMode === "isolated"}
                    onPress={() => { setDataMode("isolated"); void refreshStatus("isolated"); }}>
                    {t("P2PCLI 独立目录")}
                  </Button>
                </div>
              </div>
            </div>

            {!statusView?.license_accepted && (
              <div className="flex flex-col gap-2 rounded-md border border-border bg-muted-surface/50 px-3 py-2 text-xs">
                <p className="text-muted-foreground">
                  {t("受控机将按需从微软官方直接下载独立的 VS Code CLI 与网页服务端组件（首次约 250 MB），P2PCLI 不做任何二次打包分发。")}
                </p>
                <div className="flex flex-wrap items-center gap-3">
                  <label className="flex cursor-pointer items-center gap-2 font-medium">
                    <input type="checkbox" checked={acceptLicense} onChange={(e) => setAcceptLicense(e.currentTarget.checked)} />
                    <span>{t("我已阅读并同意微软 VS Code 许可协议")}</span>
                  </label>
                  <button type="button" className="inline-flex items-center gap-1 text-primary underline"
                    onClick={() => void api.webIdeOpenLicense("vscode").catch((err) => toast.error(tr(String(err))))}>
                    <span>{t("VS Code CLI 条款")}</span><ExternalLink className="size-3" />
                  </button>
                  <button type="button" className="inline-flex items-center gap-1 text-primary underline"
                    onClick={() => void api.webIdeOpenLicense("server").catch((err) => toast.error(tr(String(err))))}>
                    <span>{t("VS Code Server 条款")}</span><ExternalLink className="size-3" />
                  </button>
                </div>
              </div>
            )}

            {progress && (
              <div className="flex flex-col gap-1 rounded-md border border-border px-3 py-2 text-xs" role="status">
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate font-medium">{tr(progress.message)}</span>
                  <span className="shrink-0 text-muted-foreground">
                    {progress.using_controller_proxy ? t("主控机代理") : t("受控机直连")}
                    {progress.speed_bps ? ` · ${formatSize(progress.speed_bps)}/s` : ""}
                  </span>
                </div>
                {progress.downloaded_bytes != null && (
                  <div className="flex items-center justify-between text-[11px] text-muted-foreground">
                    <span>
                      {formatSize(progress.downloaded_bytes)}
                      {progress.total_bytes ? ` / ${formatSize(progress.total_bytes)}` : ""}
                    </span>
                    {pct != null && <span>{pct}%</span>}
                  </div>
                )}
                {pct != null && (
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted-surface">
                    <div className="h-full bg-primary transition-all" style={{ width: `${pct}%` }} />
                  </div>
                )}
              </div>
            )}

            {relayConfirm && (
              <div className="flex flex-col gap-2 rounded-md border border-amber-500/50 bg-amber-500/10 px-3 py-2 text-xs" role="alert">
                <p>{t("当前连接走的是中继链路。通过主控机代理首次下载 VS Code 组件（约 250 MB）会占用较长时间并消耗中继流量，确认继续吗？")}</p>
                <div className="flex gap-2">
                  <Button size="sm" onPress={() => void run({ forceUpdate: relayConfirm.forceUpdate, allowRelay: true })}>
                    {t("通过中继继续下载")}
                  </Button>
                  <Button size="sm" variant="ghost" onPress={() => setRelayConfirm(null)}>{t("取消")}</Button>
                </div>
              </div>
            )}
          </div>
        )}

        <DialogFooter>
          <Button variant="ghost" onPress={() => onOpenChange(false)} isDisabled={busy}>{t("取消")}</Button>
          <Button onPress={() => void run()}
            isDisabled={busy || !target || loadingDir || unsupportedRemote || unsupportedPlatform || !licenseReady}>
            {busy ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <Globe data-icon="inline-start" />}
            {busy ? t("准备中…") : t("用网页版 VS Code 打开")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
