// 远程网页窗口（index.html?window=web）：一台设备一个。对方电脑上的浏览器标签页经 CDP 串流过来，
// 两种看法：「完整画面」是对方网页的截图流，键鼠发过去；「阅读模式」是对方把对话文字抽出来，本机排版。
// 窗口不直接连对方的服务：后端代连（api.webWindowWsOpen），协议和对方服务自带网页（web_window_assets/app.js）一致。
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  Checkbox, Description, Disclosure, Dropdown, Header, Label, Popover, Spinner, Switch, ToggleButton, ToggleButtonGroup,
} from "@heroui/react";
import {
  AppWindow, BookOpenText, Check, ChevronDown, CircleAlert, EllipsisVertical, Globe, Link2, Monitor, PlugZap,
  RefreshCw, SlidersHorizontal, Sparkles, SquarePen, X,
} from "lucide-react";
import { api, type WebWindowBoot } from "../../api";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Toaster, toast } from "@/components/ui/toast";
import { t, tr } from "@/i18n";
import { cn } from "@/lib/utils";
import { ReaderPane, type ReaderPaneHandle } from "./ReaderPane";
import { isAiChatUrl, readFileAsBase64, ScrollbackLruCache } from "./readerModel";
import "./webwindow.css";

const titlebarClass = !isTauri() ? "" : /Macintosh/.test(navigator.userAgent) ? "titlebar-macos" : /Windows/.test(navigator.userAgent) ? "titlebar-windows" : "";

// ---------- 偏好 ----------

type QualityPreset = "turbo" | "eco" | "balanced" | "lossless";
type ResizeMode = "emulate" | "window";
type ViewMode = "screen" | "reader";

interface Prefs {
  qualityPreset: QualityPreset;
  hidpi: boolean;
  resizeMode: ResizeMode;
  antiOcclusion: boolean;
  autoClipboard: boolean;
  geminiOnly: boolean;
  autoReaderForAi: boolean;
  stillCrisp: boolean;
  weakNetThrottle: boolean;
  optimisticScroll: boolean;
  quickSitesNewWindow: boolean;
  preferredTargetId: string | null;
}

const PREFS_KEY = "p2pcli.webwindow.prefs";
const DEFAULT_PREFS: Prefs = {
  qualityPreset: "balanced",
  hidpi: false,
  resizeMode: "emulate",
  antiOcclusion: true,
  autoClipboard: true,
  geminiOnly: false,
  autoReaderForAi: true,
  stillCrisp: true,
  weakNetThrottle: true,
  optimisticScroll: true,
  quickSitesNewWindow: true,
  preferredTargetId: null,
};

function loadPrefs(): Prefs {
  try {
    const raw = localStorage.getItem(PREFS_KEY);
    return raw ? { ...DEFAULT_PREFS, ...JSON.parse(raw) } : { ...DEFAULT_PREFS };
  } catch {
    return { ...DEFAULT_PREFS };
  }
}

function savePrefs(p: Prefs) {
  try { localStorage.setItem(PREFS_KEY, JSON.stringify(p)); } catch { /* 记不住就算了 */ }
}

function resolveQuality(preset: QualityPreset) {
  if (preset === "turbo") return { format: "jpeg", quality: 48 };
  if (preset === "eco") return { format: "jpeg", quality: 60 };
  if (preset === "lossless") return { format: "png", quality: 100 };
  return { format: "jpeg", quality: 82 };
}

const QUICK_SITES = [
  { label: "Gemini", url: "https://gemini.google.com/app" },
  { label: "ChatGPT", url: "https://chatgpt.com" },
  { label: "Claude", url: "https://claude.ai" },
  { label: "Grok", url: "https://grok.com" },
] as const;

// ---------- 类型 ----------

interface RemoteTarget { id: string; title?: string; url?: string; isGemini?: boolean }

type LinkStatus =
  | { kind: "connecting"; title: string; desc: string }
  | { kind: "ready" }
  | { kind: "needCdp"; title: string; desc: string; canWake: boolean; waitingDaily: boolean };

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Msg = Record<string, any>;

function formatBytes(bytes: number) {
  if (!bytes) return "0 KB";
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function cdpButton(btn: number) {
  return btn === 0 ? "left" : btn === 1 ? "middle" : btn === 2 ? "right" : "none";
}

function modifiers(e: MouseEvent | KeyboardEvent | WheelEvent) {
  return (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
}

const CONTROL_KEYS = new Set(["Enter", "Backspace", "Delete", "Tab", "Escape", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"]);
const MODIFIER_ONLY_KEYS = new Set(["Control", "Shift", "Alt", "Meta", "CapsLock", "NumLock", "ScrollLock"]);

/** 按键是在本窗口自己的控件上（菜单、输入框、按钮），不是给对方网页的 */
function isOwnUiTarget(target: EventTarget | null, ime: HTMLElement | null) {
  if (!(target instanceof Element) || target === ime) return false;
  if (target.closest(".webwin-titlebar, .webwin-overlay, .webwin-reader, [role=dialog], [role=menu], [role=listbox]")) return true;
  return target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement || target instanceof HTMLSelectElement;
}

/** 标签页标题重名时补上序号和路径 */
function targetLabels(targets: RemoteTarget[]) {
  const base = (x: RemoteTarget) => (x.title || x.url || t("标签页")).slice(0, 40);
  const counts = new Map<string, number>();
  for (const x of targets) counts.set(base(x), (counts.get(base(x)) ?? 0) + 1);
  const seen = new Map<string, number>();
  return targets.map((x) => {
    const b = base(x);
    if ((counts.get(b) ?? 1) <= 1) return b;
    const n = (seen.get(b) ?? 0) + 1;
    seen.set(b, n);
    let path = "";
    try { const u = new URL(x.url ?? ""); path = (u.pathname + u.search).slice(0, 22); } catch { /* 不是网址 */ }
    return `${b} (#${n}${path ? ` · ${path}` : ""})`;
  });
}

export default function WebWindow() {
  const [boot, setBoot] = useState<WebWindowBoot | null>(null);
  const [bootError, setBootError] = useState<string | null>(null);
  const [status, setStatus] = useState<LinkStatus>({ kind: "connecting", title: t("正在连接对方的浏览器…"), desc: t("正在建立窗口通道，请稍候。") });
  const [viewMode, setViewMode] = useState<ViewMode>("screen");
  const [targets, setTargets] = useState<RemoteTarget[]>([]);
  const [activeTargetId, setActiveTargetId] = useState<string | null>(null);
  const [prefs, setPrefsState] = useState<Prefs>(loadPrefs);
  const [readerOffline, setReaderOffline] = useState(false);
  const [urlOpen, setUrlOpen] = useState(false);
  const [urlText, setUrlText] = useState("");
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const [tabsOpen, setTabsOpen] = useState(false);
  const [wakeBusy, setWakeBusy] = useState(false);
  const [managedBusy, setManagedBusy] = useState(false);
  const [perf, setPerf] = useState({ rtt: null as number | null, screenBytes: 0, frames: 0, readerWire: 0, readerRaw: 0 });

  const stageRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const imeRef = useRef<HTMLTextAreaElement>(null);
  const urlInputRef = useRef<HTMLInputElement>(null);
  const readerRef = useRef<ReaderPaneHandle>(null);

  // 串流时一直在变、不需要重画界面的东西
  const rt = useRef({
    gen: 0,
    mainId: null as number | null,
    ctrlId: null as number | null,
    ctrlGen: 0,
    clientId: null as string | null,
    reconnectTimer: null as number | null,
    reconnectDelay: 800,
    cdpPoll: null as number | null,
    pingTimer: null as number | null,
    pingSentAt: 0,
    remoteW: 1280,
    remoteH: 800,
    drawn: { x: 0, y: 0, w: 0, h: 0 },
    bitmap: null as ImageBitmap | null,
    pendingFrame: null as null | { format: number; w: number; h: number; flags: number; bytes: Uint8Array },
    decoding: false,
    readerChain: Promise.resolve() as Promise<void>,
    scrollCache: new ScrollbackLruCache(24),
    virtualScrollY: 0,
    previewOffsetY: 0,
    wheel: null as null | { x: number; y: number; dx: number; dy: number; modifiers: number },
    wheelTimer: null as number | null,
    lastMove: 0,
    imePos: { x: Math.round(window.innerWidth / 2), y: Math.round(window.innerHeight * 0.8) },
    composing: false,
    screenPastes: new Set<string>(),
    pasteSeq: 1,
    manualTabMode: new Map<string, ViewMode>(),
    currentUrl: "",
    stats: { screenBytes: 0, frames: 0, readerWire: 0, readerRaw: 0, rtt: null as number | null },
  });
  const prefsRef = useRef(prefs);
  const modeRef = useRef<ViewMode>(viewMode);
  const statusRef = useRef(status);
  const uiOpenRef = useRef(false);
  const targetsRef = useRef(targets);
  modeRef.current = viewMode;
  statusRef.current = status;
  targetsRef.current = targets;
  uiOpenRef.current = urlOpen || settingsOpen || menuOpen || tabsOpen;

  const setPrefs = useCallback((patch: Partial<Prefs>) => {
    const next = { ...prefsRef.current, ...patch };
    prefsRef.current = next;
    savePrefs(next);
    setPrefsState(next);
    return next;
  }, []);

  // ---------- 发消息 ----------

  const send = useCallback((obj: Msg) => {
    const id = rt.current.mainId;
    if (id == null) return false;
    void api.webWindowWsSend(id, JSON.stringify(obj)).catch(() => {});
    return true;
  }, []);

  const sendCtrl = useCallback((obj: Msg) => {
    const id = rt.current.ctrlId;
    if (id == null) return send(obj);
    void api.webWindowWsSend(id, JSON.stringify(obj)).catch(() => {});
    return true;
  }, [send]);

  const viewportConfig = useCallback((includeMode: boolean) => {
    const p = prefsRef.current;
    const q = resolveQuality(p.qualityPreset);
    const stage = stageRef.current;
    const cfg: Msg = {
      width: Math.max(320, Math.round(stage?.clientWidth ?? window.innerWidth)),
      height: Math.max(240, Math.round(stage?.clientHeight ?? window.innerHeight)),
      dpr: p.hidpi ? 2 : 1,
      format: q.format,
      quality: q.quality,
      qualityPreset: p.qualityPreset,
      resizeMode: p.resizeMode,
      antiOcclusion: p.antiOcclusion,
      autoClipboard: p.autoClipboard,
      stillCrisp: p.stillCrisp,
      weakNetThrottle: p.weakNetThrottle,
      autoReaderForAi: p.autoReaderForAi,
      preferredTargetId: p.preferredTargetId,
      frameAck: true,
    };
    if (includeMode) cfg.viewMode = modeRef.current;
    return cfg;
  }, []);

  // ---------- 画面 ----------

  const invalidateScrollCache = useCallback(() => {
    const r = rt.current;
    r.scrollCache.clear(r.bitmap);
    r.virtualScrollY = 0;
    r.previewOffsetY = 0;
  }, []);

  const scrollBucketKey = () => {
    const r = rt.current;
    return `${prefsRef.current.preferredTargetId ?? ""}|${r.currentUrl}|${Math.round(r.virtualScrollY / 60)}`;
  };

  const drawFrame = useCallback((bmp: ImageBitmap, offsetY = 0) => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;
    const scale = prefsRef.current.hidpi ? 2 : 1;
    const tw = Math.max(1, Math.round(rect.width * scale));
    const th = Math.max(1, Math.round(rect.height * scale));
    if (canvas.width !== tw || canvas.height !== th) {
      canvas.width = tw;
      canvas.height = th;
    }
    const cw = canvas.width;
    const ch = canvas.height;
    ctx.clearRect(0, 0, cw, ch);
    const bmpRatio = bmp.width / Math.max(1, bmp.height);
    const canvasRatio = cw / Math.max(1, ch);
    let dw = cw, dh = ch, dx = 0, dy = 0;
    if (Math.abs(bmpRatio - canvasRatio) > 0.01) {
      if (bmpRatio > canvasRatio) {
        dh = Math.round(cw / bmpRatio);
        dy = Math.round((ch - dh) / 2);
      } else {
        dw = Math.round(ch * bmpRatio);
        dx = Math.round((cw - dw) / 2);
      }
    }
    ctx.drawImage(bmp, dx, dy + Math.round(offsetY * scale), dw, dh);
    rt.current.drawn = { x: (dx / cw) * rect.width, y: (dy / ch) * rect.height, w: (dw / cw) * rect.width, h: (dh / ch) * rect.height };
  }, []);

  const decodeLoop = useCallback(async () => {
    const r = rt.current;
    if (r.decoding) return;
    r.decoding = true;
    try {
      while (r.pendingFrame) {
        const next = r.pendingFrame;
        r.pendingFrame = null;
        try {
          const mime = next.format === 2 ? "image/png" : next.format === 3 ? "image/webp" : "image/jpeg";
          const bmp = await createImageBitmap(new Blob([next.bytes as BlobPart], { type: mime }));
          r.previewOffsetY = 0;
          drawFrame(bmp, 0);
          const prev = r.bitmap;
          r.bitmap = bmp;
          if (prefsRef.current.optimisticScroll && (next.flags === 2 || next.format === 3 || next.format === 2)) {
            r.scrollCache.set(scrollBucketKey(), { bmp }, bmp);
          }
          if (prev && prev !== bmp && !r.scrollCache.owns(prev)) prev.close();
          if (next.w > 0 && next.h > 0) {
            r.remoteW = next.w;
            r.remoteH = next.h;
          }
        } catch {
          // 偶尔一帧坏了，跳过
        } finally {
          sendCtrl({ type: "frameAck" });
        }
      }
    } finally {
      r.decoding = false;
      if (r.pendingFrame) void decodeLoop();
    }
  }, [drawFrame, sendCtrl]);

  const focusImeAt = useCallback((x: number, y: number) => {
    if (modeRef.current === "reader") return;
    const ime = imeRef.current;
    if (!ime) return;
    const cx = Math.max(8, Math.min(Math.max(8, window.innerWidth - 230), Math.round(x)));
    const cy = Math.max(52, Math.min(Math.max(52, window.innerHeight - 36), Math.round(y)));
    rt.current.imePos = { x: cx, y: cy };
    ime.style.left = `${cx}px`;
    ime.style.top = `${cy}px`;
    if (document.activeElement !== ime) ime.focus({ preventScroll: true });
  }, []);

  /** 点完标题栏、关掉菜单后，把键盘交还给对方网页 */
  const refocusRemote = useCallback(() => {
    requestAnimationFrame(() => {
      if (modeRef.current === "reader") {
        readerRef.current?.focusInput();
        return;
      }
      if (!document.hasFocus() || statusRef.current.kind !== "ready" || uiOpenRef.current) return;
      const { x, y } = rt.current.imePos;
      focusImeAt(x, y);
    });
  }, [focusImeAt]);

  // ---------- 模式 ----------

  const applyViewMode = useCallback((mode: ViewMode) => {
    modeRef.current = mode;
    setViewMode(mode);
    requestAnimationFrame(() => {
      if (mode === "reader") readerRef.current?.focusInput();
      else focusImeAt(rt.current.imePos.x, rt.current.imePos.y);
    });
  }, [focusImeAt]);

  const switchViewMode = useCallback((forced?: ViewMode) => {
    const next = forced ?? (modeRef.current === "reader" ? "screen" : "reader");
    const target = prefsRef.current.preferredTargetId;
    if (target) rt.current.manualTabMode.set(target, next);
    if (next === "reader") readerRef.current?.reset();
    else invalidateScrollCache();
    applyViewMode(next);
    send({ type: "setMode", viewMode: next });
  }, [applyViewMode, invalidateScrollCache, send]);

  // ---------- 连接 ----------

  const stopCdpPolling = useCallback(() => {
    if (rt.current.cdpPoll != null) window.clearInterval(rt.current.cdpPoll);
    rt.current.cdpPoll = null;
  }, []);

  const closeCtrl = useCallback(() => {
    const r = rt.current;
    r.ctrlGen += 1;
    if (r.pingTimer != null) window.clearInterval(r.pingTimer);
    r.pingTimer = null;
    if (r.ctrlId != null) void api.webWindowWsClose(r.ctrlId).catch(() => {});
    r.ctrlId = null;
  }, []);

  const pingNow = useCallback(() => {
    rt.current.pingSentAt = performance.now();
    sendCtrl({ type: "ping", ts: Date.now() });
  }, [sendCtrl]);

  const onPong = () => {
    const r = rt.current;
    if (r.pingSentAt > 0) r.stats.rtt = Math.max(1, Math.round(performance.now() - r.pingSentAt));
  };

  const connectCtrl = useCallback((clientId: string) => {
    closeCtrl();
    const r = rt.current;
    const gen = r.ctrlGen;
    api.webWindowWsOpen(`/ws-ctrl?clientId=${encodeURIComponent(clientId)}`, (ev) => {
      if (gen !== rt.current.ctrlGen) return;
      if (ev.kind === "text") {
        try { if (JSON.parse(ev.text).type === "pong") onPong(); } catch { /* 不是 JSON */ }
      } else if (ev.kind === "closed") {
        rt.current.ctrlId = null;
      }
    }).then((id) => {
      if (gen !== rt.current.ctrlGen) {
        void api.webWindowWsClose(id).catch(() => {});
        return;
      }
      rt.current.ctrlId = id;
      pingNow();
      rt.current.pingTimer = window.setInterval(pingNow, 6000);
    }).catch(() => { /* 控制通道连不上就都走主通道 */ });
  }, [closeCtrl, pingNow]);

  // 收到消息的处理放在 ref 里，连接回调里总拿到最新的
  const handlers = useRef({ onText: (_msg: Msg) => {}, onBinary: (_buf: ArrayBuffer) => {}, onClosed: (_err?: string) => {} });

  const connect = useCallback(async () => {
    const r = rt.current;
    if (r.reconnectTimer != null) window.clearTimeout(r.reconnectTimer);
    r.reconnectTimer = null;
    stopCdpPolling();
    closeCtrl();
    if (r.mainId != null) void api.webWindowWsClose(r.mainId).catch(() => {});
    r.mainId = null;
    const gen = ++r.gen;
    if (!(modeRef.current === "reader" && readerRef.current?.hasContent())) {
      setStatus({ kind: "connecting", title: t("正在连接对方的浏览器…"), desc: t("正在建立窗口通道，请稍候。") });
    }
    try {
      const id = await api.webWindowWsOpen("/ws", (ev) => {
        if (gen !== rt.current.gen) return;
        if (ev.kind === "binary") handlers.current.onBinary(ev.data);
        else if (ev.kind === "text") {
          let msg: Msg;
          try { msg = JSON.parse(ev.text); } catch { return; }
          handlers.current.onText(msg);
        } else {
          rt.current.mainId = null;
          handlers.current.onClosed();
        }
      });
      if (gen !== rt.current.gen) {
        void api.webWindowWsClose(id).catch(() => {});
        return;
      }
      r.mainId = id;
      r.reconnectDelay = 800;
      const target = prefsRef.current.preferredTargetId;
      const hello = viewportConfig(false);
      const manual = target ? r.manualTabMode.get(target) : undefined;
      if (manual) hello.viewMode = manual;
      send({ type: "hello", ...hello });
    } catch (e) {
      if (gen === rt.current.gen) handlers.current.onClosed(tr(String(e)));
    }
  }, [closeCtrl, send, stopCdpPolling, viewportConfig]);

  const reconnectCdp = useCallback(() => {
    send({ type: "reconnect", ...viewportConfig(true) });
  }, [send, viewportConfig]);

  const startCdpPolling = useCallback(() => {
    stopCdpPolling();
    rt.current.cdpPoll = window.setInterval(() => {
      api.webWindowHttp<Msg>("GET", "/api/health").then((data) => {
        if (data?.cdpShare?.running && data?.cdpShare?.upstreamConnected) {
          stopCdpPolling();
          toast.success(t("对方的浏览器已就绪，正在加载画面…"));
          reconnectCdp();
        } else if (data?.relayTrigger?.message) {
          setStatus((s) => (s.kind === "needCdp" ? { ...s, desc: tr(String(data.relayTrigger.message)) } : s));
        }
      }).catch(() => {});
    }, 900);
  }, [reconnectCdp, stopCdpPolling]);

  const wakeCdp = useCallback(async () => {
    setWakeBusy(true);
    try {
      const data = await api.webWindowHttp<Msg>("POST", "/api/cdp/start");
      if (data?.started) {
        stopCdpPolling();
        reconnectCdp();
        return;
      }
      setStatus({
        kind: "needCdp",
        title: t("等对方的浏览器授权或启动"),
        desc: data?.message ? tr(String(data.message)) : t("请在对方的浏览器弹窗里点「允许」。"),
        canWake: true,
        waitingDaily: false,
      });
      startCdpPolling();
    } catch (e) {
      setStatus((s) => (s.kind === "ready" ? s : { ...s, desc: tr(String(e)) }));
    } finally {
      setWakeBusy(false);
    }
  }, [reconnectCdp, startCdpPolling, stopCdpPolling]);

  const useManagedBrowser = useCallback(async () => {
    setManagedBusy(true);
    stopCdpPolling();
    try {
      const data = await api.webWindowHttp<Msg>("POST", "/api/cdp/use-managed");
      if (data?.started) reconnectCdp();
      else setStatus((s) => (s.kind === "ready" ? s : { ...s, desc: data?.message ? tr(String(data.message)) : t("独立浏览器没有启动起来") }));
    } catch (e) {
      setStatus((s) => (s.kind === "ready" ? s : { ...s, desc: tr(String(e)) }));
    } finally {
      setManagedBusy(false);
    }
  }, [reconnectCdp, stopCdpPolling]);

  const updateTargets = useCallback((list: unknown, activeId?: string | null) => {
    if (!Array.isArray(list)) return;
    setTargets(list as RemoteTarget[]);
    targetsRef.current = list as RemoteTarget[];
    if (activeId !== undefined) setActiveTargetId(activeId);
    const active = (list as RemoteTarget[]).find((x) => x.id === (activeId ?? prefsRef.current.preferredTargetId));
    if (active?.url) rt.current.currentUrl = active.url;
  }, []);

  handlers.current.onText = (msg: Msg) => {
    const r = rt.current;
    switch (msg.type) {
      case "sessionInit":
        if (msg.clientId && msg.clientId !== r.clientId) {
          r.clientId = msg.clientId;
          connectCtrl(msg.clientId);
        }
        break;
      case "ready": {
        stopCdpPolling();
        if (msg.clientId && (r.ctrlId == null || msg.clientId !== r.clientId)) {
          r.clientId = msg.clientId;
          connectCtrl(msg.clientId);
        }
        if (msg.target?.id) setPrefs({ preferredTargetId: msg.target.id });
        invalidateScrollCache();
        updateTargets(msg.targets, msg.target?.id ?? null);
        setStatus({ kind: "ready" });
        setReaderOffline(false);
        applyViewMode(msg.config?.viewMode === "reader" ? "reader" : "screen");
        break;
      }
      case "modeAck":
        applyViewMode(msg.viewMode === "reader" ? "reader" : "screen");
        break;
      case "readerImage":
        readerRef.current?.handleImageResult(msg);
        break;
      case "pasteImageResult":
        if (r.screenPastes.delete(msg.pasteId)) {
          if (msg.ok) toast.success(t("截图已粘贴到对方网页"));
          else if (msg.status === "dialog_required") toast.notice(t("对方网页弹出了确认框，请在画面里点一下允许"), { warning: true });
          else toast.error(msg.reason ? t("截图没粘贴上（{{reason}}）", { reason: msg.reason }) : t("截图没粘贴上，点一下对方网页的输入框再试"));
        } else {
          readerRef.current?.handlePasteImageResult(msg);
        }
        break;
      case "readerSendAck":
        readerRef.current?.handleSendAck(msg);
        break;
      case "needCdp": {
        const text = msg.message || msg.relayTrigger?.message || t("对方电脑上没找到能用的浏览器（需要 Chrome 或 Edge）。");
        const waitingDaily = msg.status?.backend === "chrome-daily";
        setStatus(waitingDaily
          ? { kind: "needCdp", title: t("等对方在 Chrome 上点「允许」"), desc: tr(String(text)), canWake: false, waitingDaily }
          : { kind: "needCdp", title: t("需要启动或授权对方的浏览器"), desc: tr(String(text)), canWake: msg.canTriggerRelay !== false, waitingDaily });
        if (waitingDaily) startCdpPolling();
        break;
      }
      case "targets":
        updateTargets(msg.targets, prefsRef.current.preferredTargetId);
        break;
      case "switchFailed":
        updateTargets(msg.targets, msg.activeTargetId || prefsRef.current.preferredTargetId);
        if (msg.activeTargetId) setPrefs({ preferredTargetId: msg.activeTargetId });
        toast.error(msg.message ? tr(String(msg.message)) : t("切换标签页失败"));
        break;
      case "pageMeta":
        if (msg.url) r.currentUrl = msg.url;
        invalidateScrollCache();
        send({ type: "listTargets" });
        break;
      case "cursor":
        if (canvasRef.current) canvasRef.current.style.cursor = msg.cursor || "default";
        break;
      case "clipboard":
        if (typeof msg.text === "string" && msg.text.length > 0) {
          navigator.clipboard.writeText(msg.text)
            .then(() => toast.success(t("已复制到本机剪贴板（{{count}} 字）", { count: msg.text.length })))
            .catch(() => toast.notice(t("已选中内容，再按一次复制同步到本机")));
        }
        break;
      case "targetClosed":
        toast.notice(t("对方的标签页关了，正在重新连接…"));
        setPrefs({ preferredTargetId: null });
        invalidateScrollCache();
        reconnectCdp();
        break;
      case "pong":
        onPong();
        break;
      case "error":
        toast.error(msg.message ? tr(String(msg.message)) : t("对方网页出错了"));
        break;
      default:
        break;
    }
  };

  handlers.current.onBinary = (buf: ArrayBuffer) => {
    if (buf.byteLength < 2) return;
    const r = rt.current;
    const view = new DataView(buf);
    const type = view.getUint8(0);
    if (type === 1) {
      if (buf.byteLength <= 8) return;
      r.stats.screenBytes += buf.byteLength;
      r.stats.frames += 1;
      r.pendingFrame = {
        format: view.getUint8(1),
        w: view.getUint16(2, false),
        h: view.getUint16(4, false),
        flags: view.getUint16(6, false),
        bytes: new Uint8Array(buf, 8),
      };
      void decodeLoop();
    } else if (type === 2) {
      const flags = view.getUint8(1);
      const bytes = new Uint8Array(buf, 2);
      r.stats.readerWire += buf.byteLength;
      r.readerChain = r.readerChain.then(async () => {
        let text: string;
        if (flags === 1) {
          const stream = new Blob([bytes as BlobPart]).stream().pipeThrough(new DecompressionStream("gzip"));
          text = await new Response(stream).text();
        } else {
          text = new TextDecoder().decode(bytes);
        }
        rt.current.stats.readerRaw += text.length;
        readerRef.current?.handleMessage(JSON.parse(text));
        if (modeRef.current === "reader") setReaderOffline(false);
      }).catch(() => {});
    }
  };

  handlers.current.onClosed = (err?: string) => {
    const r = rt.current;
    closeCtrl();
    const delay = r.reconnectDelay;
    if (modeRef.current === "reader" && readerRef.current?.hasContent()) {
      setReaderOffline(true);
    } else {
      setStatus({
        kind: "connecting",
        title: t("连接断了，正在自动重连…"),
        desc: [err, t("{{secs}} 秒后重试", { secs: (delay / 1000).toFixed(1) })].filter(Boolean).join("\n"),
      });
    }
    if (r.reconnectTimer != null) window.clearTimeout(r.reconnectTimer);
    r.reconnectTimer = window.setTimeout(() => {
      rt.current.reconnectDelay = Math.min(8000, Math.round(delay * 1.5));
      void connect();
    }, delay);
  };

  // ---------- 启动 ----------

  useEffect(() => {
    api.webWindowBoot().then(setBoot).catch((e) => setBootError(tr(String(e))));
  }, []);

  useEffect(() => {
    if (!boot) return;
    void connect();
    const unlisten = listen("web-window-reattached", () => {
      void api.webWindowBoot().then(setBoot).catch(() => {});
      void connect();
    });
    const r = rt.current;
    return () => {
      void unlisten.then((u) => u());
      r.gen += 1;
      if (r.reconnectTimer != null) window.clearTimeout(r.reconnectTimer);
      stopCdpPolling();
      closeCtrl();
      if (r.mainId != null) void api.webWindowWsClose(r.mainId).catch(() => {});
      r.mainId = null;
    };
    // 只在拿到设备信息时连一次；端口变了由 web-window-reattached 触发重连
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [boot?.endpoint_id]);

  // 流量、延迟一秒刷新一次显示，不跟着每帧重画
  useEffect(() => {
    const timer = window.setInterval(() => {
      const s = rt.current.stats;
      setPerf((old) => (old.rtt === s.rtt && old.frames === s.frames && old.readerWire === s.readerWire
        ? old
        : { rtt: s.rtt, screenBytes: s.screenBytes, frames: s.frames, readerWire: s.readerWire, readerRaw: s.readerRaw }));
    }, 1000);
    return () => window.clearInterval(timer);
  }, []);

  const activeTarget = targets.find((x) => x.id === activeTargetId) ?? null;

  // 窗口标题：设备名 + 对方当前网页的标题
  useEffect(() => {
    if (!boot) return;
    const base = t("{{device}} — 远程网页", { device: boot.device_name });
    void getCurrentWindow().setTitle(activeTarget?.title ? `${activeTarget.title} · ${base}` : base).catch(() => {});
  }, [boot, activeTarget?.title]);

  // ---------- 鼠标、滚轮、键盘、输入法 ----------

  useEffect(() => {
    const canvas = canvasRef.current;
    const ime = imeRef.current;
    if (!canvas || !ime) return;
    const r = rt.current;

    const mapPoint = (e: MouseEvent) => {
      const rect = canvas.getBoundingClientRect();
      const d = r.drawn;
      const dw = Math.max(1, d.w || rect.width);
      const dh = Math.max(1, d.h || rect.height);
      const rx = Math.max(0, Math.min(1, (e.clientX - rect.left - d.x) / dw));
      const ry = Math.max(0, Math.min(1, (e.clientY - rect.top - d.y) / dh));
      return { x: Math.round(rx * r.remoteW), y: Math.round(ry * r.remoteH) };
    };

    const onMouseDown = (e: MouseEvent) => {
      e.preventDefault();
      invalidateScrollCache();
      focusImeAt(e.clientX, e.clientY);
      const pt = mapPoint(e);
      sendCtrl({ type: "mouse", action: "mousePressed", ...pt, button: cdpButton(e.button), buttons: e.buttons, clickCount: Math.max(1, e.detail || 1), modifiers: modifiers(e) });
    };
    const onMouseUp = (e: MouseEvent) => {
      if (e.target !== canvas) return;
      const pt = mapPoint(e);
      sendCtrl({ type: "mouse", action: "mouseReleased", ...pt, button: cdpButton(e.button), buttons: e.buttons, clickCount: Math.max(1, e.detail || 1), modifiers: modifiers(e) });
      if (modeRef.current === "screen" && !uiOpenRef.current && document.activeElement !== ime) focusImeAt(e.clientX, e.clientY);
    };
    const onMouseMove = (e: MouseEvent) => {
      if (prefsRef.current.weakNetThrottle && e.buttons === 0) return;
      const now = performance.now();
      if (now - r.lastMove < 24 && e.buttons === 0) return;
      r.lastMove = now;
      const pt = mapPoint(e);
      sendCtrl({ type: "mouse", action: "mouseMoved", ...pt, button: e.buttons & 1 ? "left" : e.buttons & 2 ? "right" : "none", buttons: e.buttons, modifiers: modifiers(e) });
    };
    const flushWheel = () => {
      r.wheelTimer = null;
      const w = r.wheel;
      r.wheel = null;
      if (w) sendCtrl({ type: "mouse", action: "mouseWheel", x: w.x, y: w.y, deltaX: w.dx, deltaY: w.dy, modifiers: w.modifiers });
    };
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const pt = mapPoint(e);
      const mods = modifiers(e);
      if (!r.wheel) r.wheel = { ...pt, dx: e.deltaX, dy: e.deltaY, modifiers: mods };
      else Object.assign(r.wheel, { ...pt, dx: r.wheel.dx + e.deltaX, dy: r.wheel.dy + e.deltaY, modifiers: mods });
      // 本机先把画面挪一挪（滚回看过的位置直接用缓存），对方的新画面到了再换
      if (prefsRef.current.optimisticScroll && !e.ctrlKey && !e.altKey && !e.metaKey && r.bitmap) {
        r.virtualScrollY += e.deltaY;
        const hit = r.scrollCache.get(scrollBucketKey());
        if (hit) {
          r.previewOffsetY = 0;
          drawFrame(hit.bmp, 0);
        } else {
          const maxShift = Math.round(canvas.clientHeight * 0.65);
          r.previewOffsetY = Math.max(-maxShift, Math.min(maxShift, r.previewOffsetY - e.deltaY * 0.75));
          drawFrame(r.bitmap, r.previewOffsetY);
        }
      }
      if (r.wheelTimer == null) r.wheelTimer = window.setTimeout(flushWheel, 35);
    };
    const onContextMenu = (e: Event) => e.preventDefault();

    const insertText = (text: string) => {
      if (!text || modeRef.current !== "screen") return;
      invalidateScrollCache();
      sendCtrl({ type: "insertText", text });
    };
    const onCompStart = () => { r.composing = true; };
    const onCompEnd = () => {
      r.composing = false;
      const text = ime.value;
      ime.value = "";
      insertText(text);
    };
    const onInput = (e: Event) => {
      const ie = e as InputEvent;
      if (r.composing || ie.isComposing || ie.inputType === "insertCompositionText" || ie.inputType === "insertFromPaste") return;
      const text = ime.value;
      ime.value = "";
      insertText(text);
    };
    const onImeBlur = () => {
      window.setTimeout(() => {
        if (!ime.value) r.composing = false;
        if (modeRef.current === "reader" || !document.hasFocus() || statusRef.current.kind !== "ready" || uiOpenRef.current) return;
        const active = document.activeElement;
        if (!active || active === document.body || active === document.documentElement || active === canvas) focusImeAt(r.imePos.x, r.imePos.y);
      }, 0);
    };
    // 完整画面里粘贴：截图发给对方网页贴进去，文字直接打进去
    const onPaste = (e: ClipboardEvent) => {
      if (modeRef.current === "reader") return;
      e.preventDefault();
      invalidateScrollCache();
      const item = Array.from(e.clipboardData?.items ?? []).find((i) => i.type.startsWith("image/"));
      const file = item?.getAsFile();
      if (item && file) {
        void readFileAsBase64(file).then((dataBase64) => {
          const pasteId = `screen-paste-${r.pasteSeq++}`;
          r.screenPastes.add(pasteId);
          if (send({ type: "pasteImage", pasteId, mimeType: item.type, fileName: file.name || "clipboard.png", dataBase64 })) {
            toast.notice(t("正在把截图发给对方…"));
          } else {
            r.screenPastes.delete(pasteId);
            toast.error(t("还没连上，截图粘贴不了"));
          }
        });
        return;
      }
      const text = e.clipboardData?.getData("text/plain");
      if (text) sendCtrl({ type: "insertText", text });
    };

    const onKeyDown = (e: KeyboardEvent) => {
      const ctrlOnly = e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey;
      if (e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === "f") {
        if (statusRef.current.kind !== "ready") return;
        e.preventDefault();
        switchViewMode();
        return;
      }
      if (ctrlOnly && e.key.toLowerCase() === "l") {
        e.preventDefault();
        setUrlOpen(true);
        return;
      }
      if (statusRef.current.kind !== "ready" || modeRef.current === "reader") return;
      if (isOwnUiTarget(e.target, ime) || uiOpenRef.current) return;
      // 单按修饰键、Ctrl+空格交给系统切输入法
      if (MODIFIER_ONLY_KEYS.has(e.key)) return;
      if (e.ctrlKey && !e.altKey && !e.metaKey && (e.code === "Space" || e.key === " ")) return;
      if (document.activeElement !== ime) focusImeAt(r.imePos.x, r.imePos.y);
      if (r.composing || e.isComposing || e.keyCode === 229 || e.key === "Process") return;
      // 粘贴让浏览器触发 paste 事件，文字、截图都走 onPaste
      if (ctrlOnly && e.key.toLowerCase() === "v") return;
      if (ctrlOnly && e.key.toLowerCase() === "r") {
        e.preventDefault();
        invalidateScrollCache();
        send({ type: "reload" });
        return;
      }
      if (!(e.ctrlKey || e.altKey || e.metaKey || CONTROL_KEYS.has(e.key) || e.key.length === 1)) return;
      e.preventDefault();
      invalidateScrollCache();
      sendCtrl({ type: "key", action: "keyDown", key: e.key, code: e.code, keyCode: e.keyCode, ctrlKey: e.ctrlKey, shiftKey: e.shiftKey, altKey: e.altKey, metaKey: e.metaKey });
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (statusRef.current.kind !== "ready" || modeRef.current === "reader") return;
      if (isOwnUiTarget(e.target, ime) || uiOpenRef.current) return;
      if (MODIFIER_ONLY_KEYS.has(e.key)) return;
      if (e.ctrlKey && !e.altKey && !e.metaKey && (e.code === "Space" || e.key === " ")) return;
      if (r.composing || e.isComposing || e.keyCode === 229 || e.key === "Process") return;
      if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === "v") return;
      sendCtrl({ type: "key", action: "keyUp", key: e.key, code: e.code, keyCode: e.keyCode, ctrlKey: e.ctrlKey, shiftKey: e.shiftKey, altKey: e.altKey, metaKey: e.metaKey });
    };
    const onWindowFocus = () => window.setTimeout(refocusRemote, 0);

    canvas.addEventListener("mousedown", onMouseDown);
    window.addEventListener("mouseup", onMouseUp);
    canvas.addEventListener("mousemove", onMouseMove);
    canvas.addEventListener("wheel", onWheel, { passive: false });
    canvas.addEventListener("contextmenu", onContextMenu);
    ime.addEventListener("compositionstart", onCompStart);
    ime.addEventListener("compositionend", onCompEnd);
    ime.addEventListener("input", onInput);
    ime.addEventListener("blur", onImeBlur);
    ime.addEventListener("paste", onPaste);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("focus", onWindowFocus);
    return () => {
      canvas.removeEventListener("mousedown", onMouseDown);
      window.removeEventListener("mouseup", onMouseUp);
      canvas.removeEventListener("mousemove", onMouseMove);
      canvas.removeEventListener("wheel", onWheel);
      canvas.removeEventListener("contextmenu", onContextMenu);
      ime.removeEventListener("compositionstart", onCompStart);
      ime.removeEventListener("compositionend", onCompEnd);
      ime.removeEventListener("input", onInput);
      ime.removeEventListener("blur", onImeBlur);
      ime.removeEventListener("paste", onPaste);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("focus", onWindowFocus);
    };
    // 回调都是稳定的；画面区域在窗口整个生命周期里都在
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // 画面区域大小变了：等 180ms 停稳后告诉对方，重新排版或改对方窗口大小
  useLayoutEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    let timer: number | null = null;
    const observer = new ResizeObserver(() => {
      if (timer != null) window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        invalidateScrollCache();
        const cfg = viewportConfig(false);
        send({ type: "resize", width: cfg.width, height: cfg.height, dpr: cfg.dpr });
        if (rt.current.bitmap) drawFrame(rt.current.bitmap, 0);
      }, 180);
    });
    observer.observe(stage);
    return () => {
      observer.disconnect();
      if (timer != null) window.clearTimeout(timer);
    };
  }, [drawFrame, invalidateScrollCache, send, viewportConfig]);

  // ---------- 标题栏动作 ----------

  const changeTarget = (id: string) => {
    if (!id) return;
    setPrefs({ preferredTargetId: id });
    setActiveTargetId(id);
    invalidateScrollCache();
    const target = targetsRef.current.find((x) => x.id === id);
    const desired = rt.current.manualTabMode.get(id)
      ?? (prefsRef.current.autoReaderForAi && target && isAiChatUrl(target.url) ? "reader" : "screen");
    send({ type: "switchTarget", targetId: id, viewMode: desired });
  };

  const submitUrl = (raw: string, newTab: boolean) => {
    const url = raw.trim();
    if (!url) {
      toast.notice(t("先输入网址"));
      urlInputRef.current?.focus();
      return;
    }
    invalidateScrollCache();
    send({ type: "openUrl", url, newTab });
    toast.notice(newTab ? t("正在对方浏览器的新窗口打开 {{url}}…", { url }) : t("正在打开 {{url}}…", { url }));
    setUrlOpen(false);
    refocusRemote();
  };

  const setStreamPref = (patch: Partial<Prefs>) => {
    setPrefs(patch);
    invalidateScrollCache();
    send({ type: "setConfig", ...viewportConfig(false) });
  };

  const setSwitchPref = (key: "autoReaderForAi" | "stillCrisp" | "weakNetThrottle" | "antiOcclusion" | "autoClipboard", on: boolean) => {
    setPrefs({ [key]: on });
    send({ type: "setConfig", [key]: on });
  };

  const runMenuAction = async (key: string) => {
    if (key === "cdp") {
      setStatus({ kind: "needCdp", title: t("正在唤起对方的浏览器…"), desc: t("对方弹出授权确认框时请点「允许」。"), canWake: true, waitingDaily: false });
      await wakeCdp();
    } else if (key === "wake") {
      try {
        const data = await api.webWindowHttp<Msg>("POST", "/api/window/wake");
        if (data?.ok) toast.success(data?.message ? tr(String(data.message)) : t("已把对方的浏览器窗口叫到前面"));
        else toast.error(data?.message ? tr(String(data.message)) : t("没能把对方的浏览器窗口叫到前面"));
      } catch (e) {
        toast.error(tr(String(e)));
      }
    } else if (key === "newChat") {
      send({ type: "newChat" });
      toast.notice(t("正在对方浏览器里新开 Gemini 对话…"));
    } else if (key === "closeTab") {
      const id = prefsRef.current.preferredTargetId;
      if (id) send({ type: "closeTarget", targetId: id });
    } else if (key === "reconnect") {
      void connect();
    }
  };

  // ---------- 画 ----------

  const visibleTargets = prefs.geminiOnly ? targets.filter((x) => x.isGemini || x.id === activeTargetId) : targets;
  const labels = targetLabels(visibleTargets);
  const ready = status.kind === "ready";
  const showOverlay = !ready && !(viewMode === "reader" && readerRef.current?.hasContent());
  const rttText = perf.rtt != null ? t("{{ms}} 毫秒", { ms: perf.rtt }) : t("测速中");
  const trafficText = formatBytes(viewMode === "reader" ? perf.readerWire : perf.screenBytes);
  const dotState = ready && !readerOffline ? "ready" : status.kind === "needCdp" || readerOffline ? "error" : "connecting";

  if (bootError) {
    return (
      <div className="webwin">
        <header className={cn("webwin-titlebar", titlebarClass)} data-tauri-drag-region />
        <div className="webwin-overlay">
          <div className="webwin-overlay-card">
            <CircleAlert className="webwin-overlay-icon is-error" aria-hidden="true" />
            <h1>{t("打不开远程网页窗口")}</h1>
            <p>{bootError}</p>
            <Button variant="secondary" onPress={() => void getCurrentWindow().close()}>{t("关闭窗口")}</Button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="webwin">
      <Toaster />
      {/* 顶栏就是窗口的标题栏：空白处能拖动窗口，双击最大化 */}
      <header className={cn("webwin-titlebar", titlebarClass)} data-tauri-drag-region>
        <div className="webwin-titlebar-title" data-tauri-drag-region title={boot?.device_name}>
          <span className={cn("webwin-status-dot", `is-${dotState}`)} aria-hidden="true" />
          <Globe aria-hidden="true" />
          <span className="truncate">{boot?.device_name ?? t("远程网页")}</span>
        </div>

        {ready && targets.length > 0 && (
          <Dropdown isOpen={tabsOpen} onOpenChange={(open) => { setTabsOpen(open); if (!open) refocusRemote(); }}>
            <Dropdown.Trigger className="webwin-tab-trigger" aria-label={t("切换对方浏览器的标签页")}>
              {activeTarget?.isGemini ? <Sparkles aria-hidden="true" /> : <AppWindow aria-hidden="true" />}
              <span className="truncate">{activeTarget ? (activeTarget.title || activeTarget.url || t("标签页")) : t("选择标签页")}</span>
              <ChevronDown aria-hidden="true" />
            </Dropdown.Trigger>
            <Dropdown.Popover placement="bottom start" className="webwin-menu">
              <Dropdown.Menu aria-label={t("对方浏览器的标签页")} onAction={(key) => changeTarget(String(key))}>
                <Dropdown.Section>
                  <Header>{t("对方浏览器的标签页")}</Header>
                  {visibleTargets.map((x, i) => (
                    <Dropdown.Item key={x.id} id={x.id} textValue={labels[i]}>
                      <span className="webwin-menu-icon" aria-hidden="true">{x.isGemini ? <Sparkles /> : <Globe />}</span>
                      <div className="flex min-w-0 flex-col">
                        <Label className="truncate">{labels[i]}</Label>
                        {x.url && <Description className="truncate">{x.url}</Description>}
                      </div>
                      {x.id === activeTargetId && <Check className="ml-auto size-4 shrink-0" aria-hidden="true" />}
                    </Dropdown.Item>
                  ))}
                </Dropdown.Section>
              </Dropdown.Menu>
            </Dropdown.Popover>
          </Dropdown>
        )}

        <div className="webwin-titlebar-spacer" data-tauri-drag-region />

        {ready && (
          <button type="button" className="webwin-stats"
            title={t("延迟 {{rtt}} · 阅读模式流量 {{wire}}（原文 {{raw}}） · 画面流量 {{screen}}（{{frames}} 帧）。点一下重新测速", {
              rtt: rttText, wire: formatBytes(perf.readerWire), raw: formatBytes(perf.readerRaw), screen: formatBytes(perf.screenBytes), frames: perf.frames,
            })}
            onClick={() => { pingNow(); refocusRemote(); }}>
            {rttText} · {trafficText}
          </button>
        )}

        {ready && (
          <ToggleButtonGroup aria-label={t("查看方式")} size="sm" selectionMode="single" disallowEmptySelection
            selectedKeys={[viewMode]}
            onSelectionChange={(keys) => {
              const key = [...keys][0];
              if (key && key !== modeRef.current) switchViewMode(key === "reader" ? "reader" : "screen");
            }}>
            <ToggleButton id="reader" aria-label={t("阅读模式")}><BookOpenText />{t("阅读")}</ToggleButton>
            <ToggleButton id="screen" aria-label={t("完整画面")}><Monitor />{t("画面")}</ToggleButton>
          </ToggleButtonGroup>
        )}

        <Button variant="ghost" size="icon-sm" aria-label={t("刷新")} title={t("刷新对方的网页（Ctrl+R）")} isDisabled={!ready}
          onPress={() => { invalidateScrollCache(); send({ type: "reload" }); refocusRemote(); }}>
          <RefreshCw />
        </Button>

        <Popover isOpen={urlOpen} onOpenChange={(open) => {
          setUrlOpen(open);
          if (open) {
            if (!urlText && activeTarget?.url) setUrlText(activeTarget.url);
            window.setTimeout(() => urlInputRef.current?.select(), 0);
          } else {
            refocusRemote();
          }
        }}>
          <Button variant="ghost" size="icon-sm" aria-label={t("打开网址")} title={t("在对方浏览器打开网址（Ctrl+L）")} isDisabled={!ready}>
            <Link2 />
          </Button>
          <Popover.Content placement="bottom end" offset={8} className="w-96 max-w-[calc(100vw-24px)]">
            <Popover.Dialog aria-label={t("打开网址")} className="flex flex-col gap-3">
              <Popover.Heading>{t("在对方浏览器打开网址")}</Popover.Heading>
              <form className="flex gap-2" onSubmit={(e) => { e.preventDefault(); submitUrl(urlText, false); }}>
                <Input ref={urlInputRef} autoFocus value={urlText} placeholder={t("输入网址，比如 chatgpt.com")} spellCheck={false} autoComplete="off"
                  onChange={(e) => setUrlText(e.currentTarget.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && (e.ctrlKey || e.shiftKey) && !e.nativeEvent.isComposing) {
                      e.preventDefault();
                      submitUrl(urlText, true);
                    }
                  }} />
                <Button type="submit" size="sm">{t("打开")}</Button>
              </form>
              <div className="flex items-center justify-between gap-2">
                <Description>{t("Shift+Enter 在新窗口打开")}</Description>
                <Button size="sm" variant="ghost" onPress={() => submitUrl(urlText, true)}>
                  <AppWindow data-icon="inline-start" />{t("新窗口打开")}
                </Button>
              </div>
              <div className="flex flex-col gap-2 border-t border-border pt-3">
                <div className="flex items-center justify-between gap-2">
                  <Label>{t("常用 AI 网站")}</Label>
                  <Checkbox isSelected={prefs.quickSitesNewWindow} onChange={(on) => setPrefs({ quickSitesNewWindow: on })}>
                    <Checkbox.Content className="gap-2 text-xs">
                      <Checkbox.Control><Checkbox.Indicator><Check className="size-3" /></Checkbox.Indicator></Checkbox.Control>
                      {t("在新窗口打开")}
                    </Checkbox.Content>
                  </Checkbox>
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {QUICK_SITES.map((s) => (
                    <Button key={s.url} size="sm" variant="outline" onPress={() => submitUrl(s.url, prefs.quickSitesNewWindow)}>
                      {s.label === "Gemini" && <Sparkles data-icon="inline-start" />}{s.label}
                    </Button>
                  ))}
                </div>
              </div>
            </Popover.Dialog>
          </Popover.Content>
        </Popover>

        <Popover isOpen={settingsOpen} onOpenChange={(open) => { setSettingsOpen(open); if (!open) refocusRemote(); }}>
          <Button variant="ghost" size="icon-sm" aria-label={t("画面与阅读设置")} title={t("画面与阅读设置")}>
            <SlidersHorizontal />
          </Button>
          <Popover.Content placement="bottom end" offset={8} className="w-[22rem] max-w-[calc(100vw-24px)]">
            <Popover.Dialog aria-label={t("画面与阅读设置")} className="webwin-settings">
              <Popover.Heading>{t("画面与阅读设置")}</Popover.Heading>
              <SettingRow label={t("画质")}>
                <ToggleButtonGroup aria-label={t("画质")} size="sm" selectionMode="single" disallowEmptySelection
                  selectedKeys={[prefs.qualityPreset]}
                  onSelectionChange={(keys) => { const k = [...keys][0]; if (k) setStreamPref({ qualityPreset: k as QualityPreset }); }}>
                  <ToggleButton id="turbo">{t("极速")}</ToggleButton>
                  <ToggleButton id="eco">{t("省流")}</ToggleButton>
                  <ToggleButton id="balanced">{t("均衡")}</ToggleButton>
                  <ToggleButton id="lossless">{t("无损")}</ToggleButton>
                </ToggleButtonGroup>
              </SettingRow>
              <SettingRow label={t("清晰度")}>
                <ToggleButtonGroup aria-label={t("清晰度")} size="sm" selectionMode="single" disallowEmptySelection
                  selectedKeys={[prefs.hidpi ? "hidpi" : "standard"]}
                  onSelectionChange={(keys) => { const k = [...keys][0]; if (k) setStreamPref({ hidpi: k === "hidpi" }); }}>
                  <ToggleButton id="standard">{t("标准")}</ToggleButton>
                  <ToggleButton id="hidpi">{t("高清 2×")}</ToggleButton>
                </ToggleButtonGroup>
              </SettingRow>
              <SettingRow label={t("窗口大小变化时")}>
                <ToggleButtonGroup aria-label={t("窗口大小变化时")} size="sm" selectionMode="single" disallowEmptySelection
                  selectedKeys={[prefs.resizeMode]}
                  onSelectionChange={(keys) => { const k = [...keys][0]; if (k) setStreamPref({ resizeMode: k as ResizeMode }); }}>
                  <ToggleButton id="emulate">{t("网页重新排版")}</ToggleButton>
                  <ToggleButton id="window">{t("调整对方窗口")}</ToggleButton>
                </ToggleButtonGroup>
              </SettingRow>
              <div className="webwin-settings-switches">
                <SwitchRow label={t("AI 对话页自动进阅读模式")} description={t("Gemini、ChatGPT、Claude、Grok 打开时直接用阅读模式")}
                  value={prefs.autoReaderForAi} onChange={(on) => setSwitchPref("autoReaderForAi", on)} />
                <SwitchRow label={t("停下来后补一帧清晰画面")} description={t("滚动停住 260 毫秒后补一帧清晰的 WebP")}
                  value={prefs.stillCrisp} onChange={(on) => setSwitchPref("stillCrisp", on)} />
                <SwitchRow label={t("省流：不发鼠标悬停")} description={t("没按住鼠标时移动不发给对方，网差时更跟手")}
                  value={prefs.weakNetThrottle} onChange={(on) => setSwitchPref("weakNetThrottle", on)} />
                <SwitchRow label={t("滚动先在本机预览")} description={t("滚轮一动先挪本机画面，滚回看过的位置直接用缓存")}
                  value={prefs.optimisticScroll} onChange={(on) => { setPrefs({ optimisticScroll: on }); if (!on) invalidateScrollCache(); }} />
                <SwitchRow label={t("对方窗口被挡住时自动补画面")} description={t("对方的浏览器被别的窗口盖住、停止出画面时自动补上")}
                  value={prefs.antiOcclusion} onChange={(on) => setSwitchPref("antiOcclusion", on)} />
                <SwitchRow label={t("复制的内容同步到本机")} description={t("在对方网页里点「复制」或按 Ctrl+C，自动放进本机剪贴板")}
                  value={prefs.autoClipboard} onChange={(on) => setSwitchPref("autoClipboard", on)} />
                <SwitchRow label={t("标签页只列 Gemini")} description={t("切换标签页时不列对方浏览器里的其他网页")}
                  value={prefs.geminiOnly} onChange={(on) => setPrefs({ geminiOnly: on })} />
              </div>
              <Description>{t("快捷键：Ctrl+Shift+F 切换阅读模式和完整画面，Ctrl+L 打开网址")}</Description>
            </Popover.Dialog>
          </Popover.Content>
        </Popover>

        <Dropdown isOpen={menuOpen} onOpenChange={(open) => { setMenuOpen(open); if (!open) refocusRemote(); }}>
          <Dropdown.Trigger className="webwin-icon-trigger" aria-label={t("更多")}>
            <EllipsisVertical aria-hidden="true" />
          </Dropdown.Trigger>
          <Dropdown.Popover placement="bottom end" className="webwin-menu">
            <Dropdown.Menu aria-label={t("更多")} disabledKeys={ready ? [] : ["newChat", "closeTab", "wake"]}
              onAction={(key) => void runMenuAction(String(key))}>
              <Dropdown.Section>
                <Header>{t("对方浏览器")}</Header>
                <MenuItem id="newChat" icon={<SquarePen />} label={t("新开 Gemini 对话")} description={t("在对方浏览器里新开一个 Gemini 窗口")} />
                <MenuItem id="wake" icon={<AppWindow />} label={t("把对方的浏览器叫到前面")} description={t("对方的浏览器窗口被挡住或最小化时用")} />
                <MenuItem id="closeTab" icon={<X />} label={t("关闭当前标签页")} />
              </Dropdown.Section>
              <Dropdown.Section>
                <Header>{t("连接")}</Header>
                <MenuItem id="cdp" icon={<PlugZap />} label={t("重新接上对方的浏览器")} description={t("画面卡住或对方浏览器重开过时用")} />
                <MenuItem id="reconnect" icon={<RefreshCw />} label={t("重新连接窗口")} />
              </Dropdown.Section>
            </Dropdown.Menu>
          </Dropdown.Popover>
        </Dropdown>
      </header>

      <div ref={stageRef} className="webwin-stage">
        <canvas ref={canvasRef} className={cn("webwin-canvas", viewMode === "reader" && "webwin-hidden")} />
        <ReaderPane ref={readerRef} active={viewMode === "reader"} offline={readerOffline}
          send={send} sendCtrl={(m) => void sendCtrl(m)} onSwitchToScreen={() => switchViewMode("screen")} />
        {/* 输入法代理：完整画面里打的字先进这里，拼好了再发给对方，候选框跟着点击位置走 */}
        <textarea ref={imeRef} className="webwin-ime" autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
          aria-label={t("输入到对方网页")} tabIndex={-1} />

        {showOverlay && (
          <div className="webwin-overlay" aria-live="polite">
            <div className="webwin-overlay-card">
              {status.kind === "connecting"
                ? <Spinner size="lg" className="webwin-overlay-icon" />
                : <CircleAlert className="webwin-overlay-icon is-warn" aria-hidden="true" />}
              <h1>{status.title}</h1>
              <p>{status.desc}</p>
              <div className="webwin-overlay-actions">
                {status.kind === "needCdp" && status.canWake && (
                  <Button onPress={() => void wakeCdp()} isDisabled={wakeBusy}>
                    {wakeBusy ? <Spinner size="sm" /> : <PlugZap data-icon="inline-start" />}
                    {wakeBusy ? t("正在唤起…") : t("唤起对方的浏览器")}
                  </Button>
                )}
                {status.kind === "needCdp" && status.waitingDaily && (
                  <Button variant="secondary" onPress={() => void useManagedBrowser()} isDisabled={managedBusy}>
                    {managedBusy ? <Spinner size="sm" /> : <AppWindow data-icon="inline-start" />}
                    {t("改用独立浏览器")}
                  </Button>
                )}
                <Button variant={status.kind === "needCdp" ? "ghost" : "secondary"} onPress={() => void connect()}>
                  <RefreshCw data-icon="inline-start" />{t("重新连接")}
                </Button>
              </div>
              {status.kind === "needCdp" && (
                <Disclosure className="webwin-help">
                  <Disclosure.Heading>
                    <Disclosure.Trigger className="webwin-help-trigger">{t("对方的浏览器怎么接上")}<Disclosure.Indicator /></Disclosure.Trigger>
                  </Disclosure.Heading>
                  <Disclosure.Content>
                    <Disclosure.Body>
                      <ol className="webwin-help-list">
                        <li>{t("默认用独立浏览器：对方电脑装了 Chrome 或 Edge 就行，P2PCLI 自动开一个单独配置的浏览器窗口，登录状态和对方日常用的浏览器分开。")}</li>
                        <li>{t("想用对方日常 Chrome 的登录状态：在对方的 Chrome（144 及以上）打开 chrome://inspect/#remote-debugging，勾选允许远程调试；之后每次连接在对方电脑上点一次「允许」。Mac 上读不到时，在「系统设置 → 隐私与安全性 → 文件与文件夹」里允许 P2PCLI 访问 Google Chrome。")}</li>
                        <li>{t("对方已经开着 cdp-share（9333）或浏览器远程调试（9222）时优先用它。")}</li>
                        <li>{t("对方装了 cdp-relay 时，点上面的「唤起对方的浏览器」，再在对方的 Chrome 上点一次「允许」。")}</li>
                      </ol>
                    </Disclosure.Body>
                  </Disclosure.Content>
                </Disclosure>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

function SettingRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="webwin-setting-row">
      <Label>{label}</Label>
      {children}
    </div>
  );
}

function SwitchRow({ label, description, value, onChange }: { label: string; description: string; value: boolean; onChange: (on: boolean) => void }) {
  return (
    <div className="webwin-switch-row">
      <div className="flex min-w-0 flex-col">
        <Label>{label}</Label>
        <Description>{description}</Description>
      </div>
      <Switch aria-label={label} isSelected={value} onChange={onChange}>
        <Switch.Content>
          <Switch.Control><Switch.Thumb /></Switch.Control>
        </Switch.Content>
      </Switch>
    </div>
  );
}

function MenuItem({ id, icon, label, description }: { id: string; icon: React.ReactNode; label: string; description?: string }) {
  return (
    <Dropdown.Item id={id} textValue={label}>
      <span className="webwin-menu-icon" aria-hidden="true">{icon}</span>
      <div className="flex min-w-0 flex-col">
        <Label>{label}</Label>
        {description && <Description>{description}</Description>}
      </div>
    </Dropdown.Item>
  );
}
