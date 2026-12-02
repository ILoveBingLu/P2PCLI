// 远程画面的单独窗口：每台设备一个，终端右侧悬浮条里的显示器按钮打开。
// 画面在对方电脑上用硬件编码（H.264），这里用 WebCodecs 交给显卡解码，解出来的帧直接画到 canvas 上。
// 键盘按物理位置（KeyboardEvent.code）发过去，对方按它自己的键盘布局出字；鼠标坐标按画面的 0~1 发。
// 画面只走直连：连接落到中继上时对方暂停发画面，终端照常能用，直连恢复后自动接着放。
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Description, Dropdown, Header, Label } from "@heroui/react";
import {
  AppWindow,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ClipboardCopy,
  Combine,
  Command,
  Crosshair,
  Expand,
  GripHorizontal,
  Keyboard,
  LayoutGrid,
  LoaderCircle,
  Lock,
  Maximize2,
  Mic,
  MicOff,
  Monitor,
  MousePointer2,
  MousePointerClick,
  PictureInPicture2,
  RefreshCw,
  Search,
  Send,
  Shield,
  ShieldCheck,
  Shrink,
  SlidersHorizontal,
  SquareArrowOutUpRight,
  TriangleAlert,
  Type,
  Unlock,
  Upload,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import { PcmPlayer } from "./audioPlayer";
import { MicCapturer } from "./micCapturer";
import {
  api,
  displayRefreshHz,
  type HostPrivilegeStatus,
  type KeyGrabEventPayload,
  type KeyGrabStatusView,
  type ScreenDisplay,
  type ScreenDisplayMode,
  type ScreenInput,
  type ScreenKeyProfile,
  type ScreenLockKeys,
  type PathInfo,
  type RemoteInfo,
  type ScreenCodec,
  type ScreenCursorShape,
  type ScreenDropClipboardEvent,
  type ScreenEncoderInfo,
  type ScreenMouseButton,
  type ScreenQuality,
  type ScreenStarted,
  type ScreenStreamEvent,
  type ScreenTabEntry,
  type ScreenVideoConfig,
  type ScreenViewerMsg,
  type ScreenWindowStateView,
} from "../api";
import {
  clampPipOpacity,
  cycleScreenTab,
  reorderScreenTabs,
  shouldDetachFromDrag,
} from "@/lib/screenTabs";
import {
  DEFAULT_SCREEN_PREFS,
  loadScreenPrefs,
  saveScreenPrefs,
  transformWheelDelta,
  type ScreenDevicePrefs,
} from "@/lib/screenPrefs";
import {
  buildChordEvents,
  filterPaletteCommands,
  shortcutsForPlatform,
  type PaletteItem,
  type SystemShortcutAction,
} from "@/lib/screenShortcuts";
import {
  INITIAL_VIEWPORT,
  SpacePanMachine,
  applyPinchZoom,
  clampPan,
  clientToRemote,
  computeContentRect,
  computeEdgePanDelta,
  remoteToStage,
  type Size2D,
  type ViewportState,
} from "@/lib/screenViewport";
import { ScreenImeController } from "@/lib/screenIme";
import {
  INITIAL_RECONNECT_STATE,
  MAX_AUTO_RECONNECT_ATTEMPTS,
  computeReconnectDelayMs,
  isTransientDisconnect,
  shouldFreezeLastFrame,
  type ReconnectUiState,
} from "@/lib/screenReconnect";
import { Button } from "@/components/ui/button";
import { Toaster, toast } from "@/components/ui/toast";
import { ConnectionCard, Row, Section } from "./ConnectionCard";
import { pickScreenDropZone, type ScreenDropZone } from "@/lib/screenDropZone";
import { t } from "@/i18n";

/** 这台电脑的屏幕是广色域（Display P3） */
const WIDE_GAMUT = typeof matchMedia === "function" && matchMedia("(color-gamut: p3)").matches;

/** 隔这么久问一次这台设备现在用哪条连接（断开、重连都能跟上） */
const CONNECTION_POLL_MS = 2000;
/** 鼠标移动和滚轮最多这么久合并发一次（约一帧） */
const INPUT_FLUSH_MS = 16;

type Phase =
  | { kind: "waiting" } // 还没连上这台设备
  | { kind: "asking" } // 等对方同意
  | { kind: "live" }
  | { kind: "reconnecting"; message: string }
  | { kind: "error"; message: string }
  | { kind: "ended"; message: string | null };

const isMac = navigator.userAgent.includes("Mac");
// 和主窗口一样：标题栏自己画，给系统原生的窗口按钮留位置
const nativeMac = isTauri() && /Macintosh/.test(navigator.userAgent);
const nativeWindows = isTauri() && /Windows/.test(navigator.userAgent);

const modeLabel = (m: ScreenDisplayMode) => `${m.width} × ${m.height}${m.hidpi ? " (HiDPI)" : ""}`;
const sameMode = (a?: ScreenDisplayMode, b?: ScreenDisplayMode) =>
  !!a && !!b && a.width === b.width && a.height === b.height && !!a.hidpi === !!b.hidpi;
/** 新建虚拟屏的两种：HiDPI 更细（像素是两倍、码率高一些），普通的省流量 */
const VIRTUAL_HIDPI: ScreenDisplayMode = { width: 1920, height: 1080, hidpi: true };
const VIRTUAL_PLAIN: ScreenDisplayMode = { width: 1920, height: 1080 };

function shortcutLabel(item: SystemShortcutAction): string {
  switch (item.id) {
    case "win-ctrl-alt-del": return t("发送 Ctrl+Alt+Del");
    case "win-alt-tab": return t("切换窗口 (Alt+Tab)");
    case "win-alt-shift-tab": return t("反向切换窗口 (Alt+Shift+Tab)");
    case "win-tab": return t("任务视图 (Win+Tab)");
    case "win-d": return t("显示桌面 (Win+D)");
    case "win-l": return t("锁定电脑 (Win+L)");
    case "win-ctrl-shift-esc": return t("任务管理器 (Ctrl+Shift+Esc)");
    case "win-e": return t("文件资源管理器 (Win+E)");
    case "win-r": return t("运行对话框 (Win+R)");
    case "win-v": return t("剪贴板历史 (Win+V)");
    case "win-space": return t("切换输入法 (Win+Space)");
    case "win-alt-f4": return t("关闭当前窗口 (Alt+F4)");
    case "mac-spotlight": return t("聚焦搜索 (⌘+Space)");
    case "mac-cmd-tab": return t("切换应用 (⌘+Tab)");
    case "mac-mission-control": return t("调度中心 (⌃+↑)");
    case "mac-space-left": return t("上一个桌面 (⌃+←)");
    case "mac-space-right": return t("下一个桌面 (⌃+→)");
    case "mac-force-quit": return t("强制退出应用 (⌘+⌥+Esc)");
    case "mac-hide": return t("隐藏当前应用 (⌘+H)");
    case "mac-lock": return t("锁定屏幕 (⌃+⌘+Q)");
    case "all-esc": return t("发送 Esc");
    case "all-ctrl-c": return t("终端中断 (Ctrl+C)");
    default: return item.label;
  }
}

function shortcutNote(item: SystemShortcutAction): string | undefined {
  if (item.id === "win-ctrl-alt-del") return t("安全桌面需高权限服务");
  return item.note;
}

/** 工具栏的屏幕菜单：切屏幕、分屏独立窗口、换分辨率、建删虚拟屏 */
function DisplayMenu({ started, display, busy, vddAutoMatch, vddPausePhysical, onSwitch, onMode, onAdd, onRemove, onOpenNewWindow, onExpandAll, onToggleVddAutoMatch, onToggleVddPausePhysical }: {
  started: ScreenStarted;
  display: string | null;
  busy: boolean;
  vddAutoMatch: boolean;
  vddPausePhysical: boolean;
  onSwitch: (d: ScreenDisplay) => void;
  onMode: (d: ScreenDisplay, mode: ScreenDisplayMode) => void;
  onAdd: (mode: ScreenDisplayMode) => void;
  onRemove: (d: ScreenDisplay) => void;
  onOpenNewWindow: (d: ScreenDisplay) => void;
  onExpandAll: () => void;
  onToggleVddAutoMatch: (on: boolean) => void;
  onToggleVddPausePhysical: (on: boolean) => void;
}) {
  const displays = started.displays;
  const cur = displays.find((d) => d.id === display);
  const modes = (started.display_modes && cur?.modes) || [];
  // 外接显示器系统不给 HiDPI 档：提示用虚拟屏
  const noHidpi = !!cur && !cur.virtual && modes.length > 0 && !modes.some((m) => m.hidpi) && started.virtual_displays;
  const act = (key: string) => {
    const sep = key.indexOf(":");
    const [kind, arg] = sep >= 0 ? [key.slice(0, sep), key.slice(sep + 1)] : [key, ""];
    if (kind === "d") {
      const d = displays.find((x) => x.id === arg);
      if (d) onSwitch(d);
    } else if (kind === "win") {
      const d = displays.find((x) => x.id === arg);
      if (d) onOpenNewWindow(d);
    } else if (kind === "expand") {
      onExpandAll();
    } else if (kind === "m" && cur) {
      const m = modes[Number(arg)];
      if (m && !sameMode(m, cur.mode)) onMode(cur, m);
    } else if (kind === "add") onAdd(arg === "hidpi" ? VIRTUAL_HIDPI : VIRTUAL_PLAIN);
    else if (kind === "remove" && cur) onRemove(cur);
    else if (kind === "vdd-match") onToggleVddAutoMatch(!vddAutoMatch);
    else if (kind === "vdd-pause") onToggleVddPausePhysical(!vddPausePhysical);
  };
  return (
    <Dropdown>
      <Dropdown.Trigger className="screen-display-trigger" isDisabled={busy} aria-label={t("屏幕")}>
        {busy ? <LoaderCircle className="animate-spin" aria-hidden="true" /> : <Monitor aria-hidden="true" />}
        <span>{cur?.name ?? t("屏幕")}</span>
        <ChevronDown aria-hidden="true" />
      </Dropdown.Trigger>
      <Dropdown.Popover placement="bottom start" className="screen-display-menu">
        <Dropdown.Menu aria-label={t("屏幕")} onAction={(key) => act(String(key))}>
          <Dropdown.Section>
            <Header>{t("屏幕")}</Header>
            {displays.map((d) => (
              <Dropdown.Item key={`d:${d.id}`} id={`d:${d.id}`} textValue={d.name}>
                <div className="flex min-w-0 flex-col">
                  <Label>{d.name}</Label>
                  <Description>{d.mode ? modeLabel(d.mode) : `${d.width} × ${d.height}`}</Description>
                </div>
                {d.id === display && <Check className="ml-auto size-4" aria-hidden="true" />}
              </Dropdown.Item>
            ))}
          </Dropdown.Section>
          {displays.length > 1 ? (
            <Dropdown.Section>
              <Header>{t("独立窗口")}</Header>
              {displays.map((d) => (
                <Dropdown.Item key={`win:${d.id}`} id={`win:${d.id}`} textValue={t("独立窗口打开 {{name}}", { name: d.name })}>
                  <SquareArrowOutUpRight className="size-3.5 shrink-0" aria-hidden="true" />
                  <Label>{t("独立窗口打开 {{name}}", { name: d.name })}</Label>
                </Dropdown.Item>
              ))}
              <Dropdown.Item key="expand:all" id="expand:all" textValue={t("在独立窗口展开全部屏幕")}>
                <AppWindow className="size-3.5 shrink-0" aria-hidden="true" />
                <Label>{t("在独立窗口展开全部屏幕")}</Label>
              </Dropdown.Item>
            </Dropdown.Section>
          ) : null}
          {modes.length > 0 ? (
            <Dropdown.Section>
              <Header>{t("分辨率")}</Header>
              {modes.map((m, i) => (
                <Dropdown.Item key={`m:${i}`} id={`m:${i}`} textValue={modeLabel(m)}>
                  <Label>{modeLabel(m)}</Label>
                  {sameMode(m, cur?.mode) && <Check className="ml-auto size-4" aria-hidden="true" />}
                </Dropdown.Item>
              ))}
            </Dropdown.Section>
          ) : null}
          {started.virtual_displays ? (
            <Dropdown.Section>
              <Header>{t("虚拟屏")}</Header>
              <Dropdown.Item key="add:hidpi" id="add:hidpi" textValue={t("新建虚拟屏（HiDPI）")}>
                <div className="flex min-w-0 flex-col">
                  <Label>{t("新建虚拟屏（HiDPI）")}</Label>
                  <Description>{t("1920 × 1080，像素是两倍，字更细")}</Description>
                </div>
              </Dropdown.Item>
              <Dropdown.Item key="add:plain" id="add:plain" textValue={t("新建虚拟屏")}>
                <div className="flex min-w-0 flex-col">
                  <Label>{t("新建虚拟屏")}</Label>
                  <Description>{t("1920 × 1080，省流量")}</Description>
                </div>
              </Dropdown.Item>
              {cur?.virtual ? (
                <Dropdown.Item key="remove:" id="remove:" textValue={t("删除这块虚拟屏")} variant="danger">
                  <Label>{t("删除这块虚拟屏")}</Label>
                </Dropdown.Item>
              ) : null}
            </Dropdown.Section>
          ) : null}
          {started.vdd_dynamic_match ? (
            <Dropdown.Section>
              <Header>{t("自适应虚拟屏 (Apollo)")}</Header>
              <Dropdown.Item key="vdd-match" id="vdd-match" textValue={t("按窗口比例动态匹配虚拟屏")}>
                <div className="flex min-w-0 flex-col">
                  <Label>{t("按窗口比例动态匹配虚拟屏")}</Label>
                  <Description>{t("连接时自动创建贴合本机窗口比例与 HiDPI 的虚拟屏")}</Description>
                </div>
                {vddAutoMatch && <Check className="ml-auto size-4" aria-hidden="true" />}
              </Dropdown.Item>
              <Dropdown.Item key="vdd-pause" id="vdd-pause" textValue={t("开启时暂停对方物理显示器")}>
                <div className="flex min-w-0 flex-col">
                  <Label>{t("开启时暂停对方物理显示器")}</Label>
                  <Description>{t("仅保留虚拟屏输出，断开时强制恢复原桌面布局")}</Description>
                </div>
                {vddPausePhysical && <Check className="ml-auto size-4" aria-hidden="true" />}
              </Dropdown.Item>
            </Dropdown.Section>
          ) : null}
        </Dropdown.Menu>
        <p className="screen-display-note">
          {noHidpi
            ? t("这块显示器系统没给 HiDPI 档。要更细的画面，可以新建一块 HiDPI 虚拟屏。")
            : t("虚拟屏在对方电脑上看不见，只在远程画面里用；画面都关了 30 秒后自动收掉。")}
        </p>
      </Dropdown.Popover>
    </Dropdown>
  );
}

function b64(s: string): Uint8Array {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

const BUTTONS: ScreenMouseButton[] = ["left", "middle", "right", "back", "forward"];

/** 本机显卡能硬件解码的格式。H.265 只在显卡能解时才要（软件解 H.265 太费 CPU），H.264 总是能用 */
let codecsProbe: Promise<ScreenCodec[]> | null = null;
function supportedCodecs(): Promise<ScreenCodec[]> {
  codecsProbe ??= (async () => {
    if (typeof VideoDecoder === "undefined") return ["h264"];
    try {
      const s = await VideoDecoder.isConfigSupported({ codec: "hvc1.1.6.L123.B0", codedWidth: 1920, codedHeight: 1080, hardwareAcceleration: "prefer-hardware" });
      return s.supported ? ["h265", "h264"] : ["h264"];
    } catch {
      return ["h264"];
    }
  })();
  return codecsProbe;
}

/**
 * 显卡能不能解真正的 4:4:4（H.265 Range Extensions 档次，每个像素都有自己的颜色）。能才请对方用 4:4:4；
 * 不能就老老实实 4:2:0，不拿别的办法凑。解码器嘴上说能、实际解不了时记下来（见 hevc444Broken），这次运行里不再要
 */
let hevc444Probe: Promise<boolean> | null = null;
let hevc444Broken = false;
function supportsHevc444(): Promise<boolean> {
  hevc444Probe ??= (async () => {
    if (typeof VideoDecoder === "undefined") return false;
    if (!(await supportedCodecs()).includes("h265")) return false;
    // 档次 4（Range Extensions），几种常见的等级写法都试一下
    // 第一个是 NVIDIA 编码器实际出的 4:4:4 码流的写法（8 位、4:4:4 的限制标志），后面几个是别的常见写法
    for (const codec of ["hvc1.4.10.L123.9E.8", "hvc1.4.10.L153.9E.8", "hvc1.4.10.L123.90", "hev1.4.10.L123.90"]) {
      try {
        const s = await VideoDecoder.isConfigSupported({ codec, codedWidth: 1920, codedHeight: 1080, hardwareAcceleration: "prefer-hardware" });
        if (s.supported) return true;
      } catch { /* 下一个 */ }
    }
    return false;
  })();
  return hevc444Probe.then((ok) => ok && !hevc444Broken);
}

/** 解码出来的画面像素格式是不是 4:2:0 的（解码器把 4:4:4 降了）；不知道（显存里的画面）时是 null */
function is420Format(format: VideoPixelFormat | null): boolean | null {
  if (!format) return null;
  return format.startsWith("I420") || format.startsWith("NV12");
}

/** 解码配置里的 codec 字符串是哪种格式 */
function codecName(codec: string) {
  return codec.startsWith("hvc1") || codec.startsWith("hev1") ? "H.265" : "H.264";
}

/** 对方指针的样子做成本机能用的指针：按屏幕点的大小（Retina 的 2 倍图缩回 1 倍），热点也换算过去 */
interface CursorLook { url: string; width: number; height: number; hotX: number; hotY: number; css: string }

function cursorLook(s: ScreenCursorShape): CursorLook | null {
  try {
    const full = document.createElement("canvas");
    full.width = s.width;
    full.height = s.height;
    full.getContext("2d")!.putImageData(new ImageData(new Uint8ClampedArray(b64(s.rgba)), s.width, s.height), 0, 0);
    const scale = s.scale > 0 ? s.scale : 1;
    const width = Math.max(1, Math.round(s.width / scale));
    const height = Math.max(1, Math.round(s.height / scale));
    const small = document.createElement("canvas");
    small.width = width;
    small.height = height;
    const ctx = small.getContext("2d")!;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(full, 0, 0, width, height);
    const url = small.toDataURL("image/png");
    const hotX = Math.min(width - 1, Math.max(0, Math.round(s.hot_x / scale)));
    const hotY = Math.min(height - 1, Math.max(0, Math.round(s.hot_y / scale)));
    return { url, width, height, hotX, hotY, css: `url(${url}) ${hotX} ${hotY}, default` };
  } catch {
    return null;
  }
}

/** 传输速率：小于 1 Mbps 时用 kbps，不然一直显示 0.0 */
function formatMbps(mbps: number) {
  return mbps < 1 ? `${Math.round(mbps * 1000)} kbps` : `${mbps.toFixed(1)} Mbps`;
}

/** 后端的错误文字带着“relay:”“denied:”这样的前缀，给人看时去掉 */
function readable(message: string) {
  return message.replace(/^(relay|denied|permission):\s*/, "");
}

/** 远程控制时和对方互通剪贴板，默认开；关掉的人记在本机 */
const CLIPBOARD_KEY = "p2pcli.screen.clipboard";
function loadShareClipboard() {
  try { return localStorage.getItem(CLIPBOARD_KEY) !== "off"; } catch { return true; }
}
const AUDIO_KEY = "p2pcli.screen.audio";
function loadAudioOn() {
  try { return localStorage.getItem(AUDIO_KEY) !== "off"; } catch { return true; }
}

interface ScreenSessionPaneProps {
  tab: ScreenTabEntry;
  initialDisplay: string | null;
  initialDisplayName: string | null;
  isHub: boolean;
  canSwitchHubTabs: boolean;
  active: boolean;
  pip: boolean;
  pipViewOnly: boolean;
  fullscreen: boolean;
  toolbarShown: boolean;
  toolbarRef: React.RefObject<HTMLDivElement | null>;
  tabBar: ReactNode;
  onToggleFullscreen: () => Promise<void>;
  onRevealToolbar: () => void;
  onCancelHide: () => void;
  onScheduleHide: (delay: number) => void;
  onEnterPip: () => void;
  onExitPip: () => void;
  onMergeToHub: (endpointId: string, deviceName: string, platform: string) => void;
  onRawGrabChange: (active: boolean) => void;
}

function defaultWindowState(info: {
  endpoint_id: string;
  device_name: string;
  platform: string;
  window_label?: string;
  is_hub?: boolean;
}): ScreenWindowStateView {
  return {
    window_label: info.window_label ?? "screen",
    is_hub: info.is_hub ?? false,
    tabs: [{ endpoint_id: info.endpoint_id, name: info.device_name, platform: info.platform }],
    active_endpoint_id: info.endpoint_id,
    pip: false,
    pip_opacity: 0.92,
    native_opacity_supported: true,
  };
}

export default function ScreenWindow() {
  const [winState, setWinState] = useState<ScreenWindowStateView | null>(null);
  const [displayLock, setDisplayLock] = useState<{ display: string | null; displayName: string | null }>({
    display: null,
    displayName: null,
  });
  const [pipViewOnly, setPipViewOnly] = useState(true);
  const prevPipRef = useRef(false);
  const [fullscreen, setFullscreen] = useState(false);
  const fullscreenRef = useRef(false);
  fullscreenRef.current = fullscreen;
  const ownFullscreen = useRef(false);
  const toolbarRef = useRef<HTMLDivElement | null>(null);
  const [toolbarShown, setToolbarShown] = useState(false);
  const hideTimer = useRef<number | null>(null);
  const rawGrabMapRef = useRef(new Map<string, boolean>());
  const tabBarRef = useRef<HTMLDivElement>(null);
  const [dragState, setDragState] = useState<{ endpointId: string; name: string; detachReady: boolean } | null>(null);

  const applyWinState = useCallback((next: ScreenWindowStateView | null | undefined) => {
    if (!next) return;
    if (next.pip && !prevPipRef.current) {
      setPipViewOnly(true);
      ownFullscreen.current = false;
      setFullscreen(false);
    }
    prevPipRef.current = next.pip;
    setWinState(next);
  }, []);

  useEffect(() => {
    let alive = true;
    void Promise.all([
      api.screenWindowInfo(),
      api.screenGetWindowTabs().catch(() => null),
    ]).then(([info, tabs]) => {
      if (!alive) return;
      setDisplayLock({ display: info.display ?? null, displayName: info.display_name ?? null });
      applyWinState(tabs ?? defaultWindowState(info));
    }).catch(() => {});
    if (!isTauri()) return () => { alive = false; };
    const unsub = listen<ScreenWindowStateView>("screen-tabs-updated", (ev) => {
      if (alive) applyWinState(ev.payload);
    });
    return () => {
      alive = false;
      void unsub.then((u) => u());
    };
  }, [applyWinState]);

  const activeTab = useMemo(() => {
    if (!winState || winState.tabs.length === 0) return null;
    return winState.tabs.find((t) => t.endpoint_id === winState.active_endpoint_id) ?? winState.tabs[0];
  }, [winState]);

  useEffect(() => {
    if (!activeTab) return;
    const title = displayLock.displayName
      ? t("{{device}} · {{display}} — 远程画面", { device: activeTab.name, display: displayLock.displayName })
      : t("{{device}} — 远程画面", { device: activeTab.name });
    void getCurrentWindow().setTitle(title).catch(() => {});
  }, [activeTab, displayLock.displayName]);

  const toggleFullscreen = useCallback(async () => {
    const on = await api.screenSetFullscreen(!fullscreenRef.current).catch(() => fullscreenRef.current);
    ownFullscreen.current = on;
    setFullscreen(on);
  }, []);

  useEffect(() => {
    const w = getCurrentWindow();
    let alive = true;
    const unlisten = w.onResized(() => {
      void w.isFullscreen().then((v) => { if (alive) setFullscreen(ownFullscreen.current || v); }).catch(() => {});
    });
    return () => { alive = false; void unlisten.then((f) => f()); };
  }, []);

  const cancelHide = useCallback(() => {
    if (hideTimer.current != null) window.clearTimeout(hideTimer.current);
    hideTimer.current = null;
  }, []);

  const scheduleHide = useCallback((delay: number) => {
    cancelHide();
    hideTimer.current = window.setTimeout(function check() {
      const bar = toolbarRef.current;
      if (bar && (bar.matches(":hover") || bar.querySelector('[aria-expanded="true"]'))) {
        hideTimer.current = window.setTimeout(check, 500);
        return;
      }
      hideTimer.current = null;
      setToolbarShown(false);
    }, delay);
  }, [cancelHide]);

  useEffect(() => {
    if (!fullscreen || winState?.pip) {
      cancelHide();
      setToolbarShown(false);
      return;
    }
    setToolbarShown(true);
    scheduleHide(1500);
    const onMove = (e: PointerEvent) => {
      if (e.clientY > 4) return;
      cancelHide();
      setToolbarShown(true);
    };
    window.addEventListener("pointermove", onMove);
    return () => {
      window.removeEventListener("pointermove", onMove);
      cancelHide();
    };
  }, [fullscreen, winState?.pip, cancelHide, scheduleHide]);

  const revealToolbar = useCallback(() => {
    cancelHide();
    setToolbarShown(true);
  }, [cancelHide]);

  const switchTab = useCallback(async (endpointId: string) => {
    setWinState((prev) => (prev ? { ...prev, active_endpoint_id: endpointId } : prev));
    try {
      applyWinState(await api.screenSetActiveTab(endpointId));
    } catch (e) {
      toast.error(String(e));
    }
  }, [applyWinState]);

  const closeTab = useCallback(async (endpointId: string) => {
    try {
      const next = await api.screenCloseTab(endpointId);
      if (next) applyWinState(next);
    } catch (e) {
      toast.error(String(e));
    }
  }, [applyWinState]);

  const detachTab = useCallback(async (endpointId: string, screenX?: number, screenY?: number) => {
    try {
      await api.screenDetachTab(endpointId, screenX, screenY);
    } catch (e) {
      toast.error(String(e));
    }
  }, []);

  const mergeToHub = useCallback(async (endpointId: string, name: string, platform: string) => {
    try {
      await api.screenMergeToHub(endpointId, name, platform);
    } catch (e) {
      toast.error(String(e));
    }
  }, []);

  const setPip = useCallback(async (enabled: boolean) => {
    try {
      applyWinState(await api.screenSetPip(enabled));
    } catch (e) {
      toast.error(String(e));
    }
  }, [applyWinState]);

  useEffect(() => {
    if (!winState?.is_hub || winState.tabs.length <= 1) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (!e.ctrlKey || e.code !== "Tab" || e.metaKey || e.altKey) return;
      if (rawGrabMapRef.current.get(winState.active_endpoint_id)) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.repeat) return;
      const next = cycleScreenTab(winState.tabs, winState.active_endpoint_id, e.shiftKey ? -1 : 1);
      if (next) void switchTab(next);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [winState?.is_hub, winState?.tabs, winState?.active_endpoint_id, switchTab]);

  const startTabDrag = (e: React.PointerEvent, tab: ScreenTabEntry) => {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest(".screen-tab-actions")) return;
    const startX = e.clientX;
    const startY = e.clientY;
    let moved = false;
    let detachReady = false;
    let reordered = false;
    let latestTabs = winState?.tabs ?? [];
    const onMove = (mv: PointerEvent) => {
      if (!moved && Math.hypot(mv.clientX - startX, mv.clientY - startY) <= 6) return;
      moved = true;
      const barRect = tabBarRef.current?.getBoundingClientRect();
      detachReady = barRect ? shouldDetachFromDrag(mv.clientY, barRect.top, barRect.bottom, 42) : false;
      setDragState({ endpointId: tab.endpoint_id, name: tab.name, detachReady });
      if (detachReady || !tabBarRef.current) return;
      const nodes = [...tabBarRef.current.querySelectorAll<HTMLElement>("[data-ep]")];
      const hovered = nodes.find((node) => {
        const ep = node.dataset.ep;
        if (!ep || ep === tab.endpoint_id) return false;
        const r = node.getBoundingClientRect();
        return mv.clientX >= r.left && mv.clientX <= r.right;
      });
      if (hovered?.dataset.ep) {
        const nextTabs = reorderScreenTabs(latestTabs, tab.endpoint_id, hovered.dataset.ep);
        if (nextTabs.map((t) => t.endpoint_id).join(",") !== latestTabs.map((t) => t.endpoint_id).join(",")) {
          latestTabs = nextTabs;
          reordered = true;
          setWinState((prev) => (prev ? { ...prev, tabs: nextTabs } : prev));
        }
      }
    };
    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      setDragState(null);
    };
    const onCancel = () => cleanup();
    const onUp = (up: PointerEvent) => {
      cleanup();
      if (!moved) {
        void switchTab(tab.endpoint_id);
        return;
      }
      if (detachReady) {
        void detachTab(tab.endpoint_id, up.screenX, up.screenY);
      } else if (reordered) {
        void api.screenReorderTabs(latestTabs.map((t) => t.endpoint_id)).then(applyWinState).catch(() => {});
      }
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
  };

  const tabs = winState?.tabs ?? [];
  const isHub = !!winState?.is_hub;
  const pip = !!winState?.pip;
  const showTabBar = isHub && tabs.length > 1 && !pip && (!fullscreen || toolbarShown);
  const tabBarNode = showTabBar ? (
    <div ref={tabBarRef} className="screen-tab-bar" role="tablist" aria-label={t("远控设备分页")}>
      {tabs.map((tab) => {
        const isCurrent = tab.endpoint_id === (activeTab?.endpoint_id ?? "");
        const draggingThis = dragState?.endpointId === tab.endpoint_id;
        return (
          <div
            key={tab.endpoint_id}
            data-ep={tab.endpoint_id}
            role="tab"
            aria-selected={isCurrent}
            data-active={isCurrent ? "" : undefined}
            data-dragging={draggingThis ? "" : undefined}
            data-detach-ready={draggingThis && dragState?.detachReady ? "" : undefined}
            className="screen-tab-item"
            title={`${tab.name} (${t("支持拖出拆分或 Ctrl+Tab 切换")})`}
            onPointerDown={(e) => startTabDrag(e, tab)}
          >
            <Monitor className="size-3.5 shrink-0 opacity-75" />
            <span className="screen-tab-title">{tab.name}</span>
            <span className="screen-tab-actions">
              <button
                type="button"
                className="screen-tab-icon-btn"
                title={t("拆分为独立窗口")}
                aria-label={t("拆分为独立窗口")}
                onClick={(e) => {
                  e.stopPropagation();
                  void detachTab(tab.endpoint_id);
                }}
              >
                <SquareArrowOutUpRight />
              </button>
              <button
                type="button"
                className="screen-tab-icon-btn"
                title={t("关闭此分页")}
                aria-label={t("关闭此分页")}
                onClick={(e) => {
                  e.stopPropagation();
                  void closeTab(tab.endpoint_id);
                }}
              >
                <X />
              </button>
            </span>
          </div>
        );
      })}
      {dragState?.detachReady && (
        <span className="screen-tab-detach-pill">
          {t("松开拆分「{{name}}」为独立窗口", { name: dragState.name })}
        </span>
      )}
    </div>
  ) : null;

  return (
    <div
      className="screen-window"
      data-fullscreen={fullscreen ? "" : undefined}
      data-toolbar-shown={toolbarShown ? "" : undefined}
      data-pip={pip ? "" : undefined}
      data-hub={isHub ? "" : undefined}
      style={pip && winState && !winState.native_opacity_supported ? { opacity: winState.pip_opacity } : undefined}
    >
      {pip && activeTab && winState && (
        <div className="screen-pip-overlay" data-tauri-drag-region>
          <div className="screen-pip-drag" data-tauri-drag-region>
            <GripHorizontal className="size-3.5 shrink-0" />
            <span className="truncate font-medium">{activeTab.name}</span>
          </div>
          <div className="screen-pip-actions">
            {tabs.length > 1 && (
              <>
                <button
                  type="button"
                  className="screen-pip-btn"
                  title={t("上一台设备")}
                  aria-label={t("上一台设备")}
                  onClick={() => {
                    const next = cycleScreenTab(tabs, activeTab.endpoint_id, -1);
                    if (next) void switchTab(next);
                  }}
                >
                  <ChevronLeft />
                </button>
                <button
                  type="button"
                  className="screen-pip-btn"
                  title={t("下一台设备")}
                  aria-label={t("下一台设备")}
                  onClick={() => {
                    const next = cycleScreenTab(tabs, activeTab.endpoint_id, 1);
                    if (next) void switchTab(next);
                  }}
                >
                  <ChevronRight />
                </button>
              </>
            )}
            <button
              type="button"
              className={`screen-pip-btn${pipViewOnly ? " is-active" : ""}`}
              title={pipViewOnly ? t("防误触只看中，点击解锁鼠标键盘操作") : t("可交互中，点击锁定防误触")}
              aria-label={pipViewOnly ? t("解锁画中画操作") : t("锁定画中画只看")}
              onClick={() => setPipViewOnly((v) => !v)}
            >
              {pipViewOnly ? <Lock /> : <MousePointerClick />}
            </button>
            <label className="screen-pip-opacity" title={t("调节画中画透明度")}>
              <input
                type="range"
                min={35}
                max={100}
                value={Math.round(winState.pip_opacity * 100)}
                aria-label={t("画中画透明度")}
                onChange={(e) => {
                  const val = clampPipOpacity(Number(e.target.value) / 100);
                  setWinState((prev) => (prev ? { ...prev, pip_opacity: val } : prev));
                  void api.screenSetPipOpacity(val).catch(() => {});
                }}
              />
              <span>{Math.round(winState.pip_opacity * 100)}%</span>
            </label>
            <button
              type="button"
              className="screen-pip-btn"
              title={t("恢复正常窗口")}
              aria-label={t("恢复正常窗口")}
              onClick={() => void setPip(false)}
            >
              <Maximize2 />
            </button>
          </div>
        </div>
      )}
      {tabs.map((tab) => {
        const isActive = tab.endpoint_id === (activeTab?.endpoint_id ?? "");
        return (
          <div
            key={tab.endpoint_id}
            className="screen-pane-slot"
            data-active={isActive ? "" : undefined}
            style={{ display: isActive ? "flex" : "none" }}
          >
            <ScreenSessionPane
              tab={tab}
              initialDisplay={displayLock.display}
              initialDisplayName={displayLock.displayName}
              isHub={isHub}
              canSwitchHubTabs={isHub && tabs.length > 1}
              active={isActive}
              pip={pip}
              pipViewOnly={pipViewOnly}
              fullscreen={fullscreen}
              toolbarShown={toolbarShown}
              toolbarRef={toolbarRef}
              tabBar={isActive ? tabBarNode : null}
              onToggleFullscreen={toggleFullscreen}
              onRevealToolbar={revealToolbar}
              onCancelHide={cancelHide}
              onScheduleHide={scheduleHide}
              onEnterPip={() => void setPip(true)}
              onExitPip={() => void setPip(false)}
              onMergeToHub={(ep, nm, pf) => void mergeToHub(ep, nm, pf)}
              onRawGrabChange={(v) => {
                rawGrabMapRef.current.set(tab.endpoint_id, v);
              }}
            />
          </div>
        );
      })}
      <Toaster />
    </div>
  );
}

function ScreenSessionPane({
  tab,
  initialDisplay,
  initialDisplayName,
  isHub,
  canSwitchHubTabs,
  active,
  pip,
  pipViewOnly,
  fullscreen,
  toolbarShown,
  toolbarRef,
  tabBar,
  onToggleFullscreen,
  onRevealToolbar,
  onCancelHide,
  onScheduleHide,
  onEnterPip,
  onExitPip,
  onMergeToHub,
  onRawGrabChange,
}: ScreenSessionPaneProps) {
  const activeRef = useRef(active);
  activeRef.current = active;
  const pipBlockedRef = useRef(pip && pipViewOnly);
  pipBlockedRef.current = pip && pipViewOnly;
  const [device, setDevice] = useState<{
    endpointId: string;
    name: string;
    platform: string;
    display?: string | null;
    displayName?: string | null;
  } | null>(null);
  const [prefs, setPrefs] = useState<ScreenDevicePrefs>(() => ({ ...DEFAULT_SCREEN_PREFS }));
  const prefsRef = useRef(prefs);
  prefsRef.current = prefs;
  const [connId, setConnId] = useState<number | null>(null);
  const [phase, setPhase] = useState<Phase>({ kind: "waiting" });
  const phaseRef = useRef(phase);
  phaseRef.current = phase;
  const [reconnectUi, setReconnectUi] = useState<ReconnectUiState>(INITIAL_RECONNECT_STATE);
  const hasDecodedFrameRef = useRef(false);
  const manualEndedRef = useRef(false);
  const reconnectTimerRef = useRef<number | null>(null);
  const reconnectAttemptRef = useRef(0);
  const reconnectBusyRef = useRef(false);
  const runReconnectStepRef = useRef<(immediate?: boolean) => void>(() => {});
  const [started, setStarted] = useState<ScreenStarted | null>(null);
  const startedRef = useRef(started);
  startedRef.current = started;
  const [display, setDisplay] = useState<string | null>(null);
  const displayRef = useRef(display);
  displayRef.current = display;
  const openDisplayRef = useRef<string | null>(null);
  const [paused, setPaused] = useState<"relay" | "connecting" | null>(null);
  /** 隐私屏：对方说现在盖没盖着；想不想盖（重连以后照着它再盖上）；等对方回话 */
  const [privacy, setPrivacy] = useState(false);
  const privacyWant = useRef(false);
  const [privacyBusy, setPrivacyBusy] = useState(false);
  const [displayBusy, setDisplayBusy] = useState(false);
  const [stats, setStats] = useState<{ fps: number; bitrate: number; target?: number; encoder?: ScreenEncoderInfo; encodeMs?: number; scalePercent?: number } | null>(null);
  const [quality, setQuality] = useState<ScreenQuality>("balanced");
  const qualityRef = useRef(quality);
  qualityRef.current = quality;
  const [control, setControl] = useState(true);
  const [swapMeta, setSwapMeta] = useState(true);
  const [shareClipboard, setShareClipboard] = useState(loadShareClipboard);
  /** 放对方的声音；关掉时对方也不录了 */
  const [audioOn, setAudioOn] = useState(loadAudioOn);
  const audioOnRef = useRef(audioOn);
  audioOnRef.current = audioOn;
  /** 浏览器不让自动出声（这个窗口还没被点过）：提示点一下 */
  const [audioBlocked, setAudioBlocked] = useState(false);
  const player = useRef<PcmPlayer | null>(null);
  /** 双向远程麦克风穿透：严格默认关闭，仅本次会话手动开启且绝不持久化 */
  const [micOn, setMicOn] = useState(false);
  const micOnRef = useRef(false);
  micOnRef.current = micOn;
  const [micBusy, setMicBusy] = useState(false);
  const micCapturer = useRef<MicCapturer | null>(null);
  const stopMic = useCallback(() => {
    micCapturer.current?.stop();
    micCapturer.current = null;
    micOnRef.current = false;
    setMicOn(false);
    setMicBusy(false);
  }, []);
  /** 被控端遇 UIPI / UAC / 安全桌面拦截提示 */
  const [privilegeAlert, setPrivilegeAlert] = useState<{ reason: string; status: HostPrivilegeStatus } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [hwNote, setHwNote] = useState<string | null>(null);
  // 连接详情：对方信息、线路，解码器在用的格式
  const [info, setInfo] = useState<RemoteInfo | null>(null);
  const [path, setPath] = useState<PathInfo | null>(null);
  /** 解码器在解什么：chroma444 是对方说码流是 4:4:4；format 是解出来第一帧的像素格式（看解码器有没有偷偷降成 4:2:0） */
  const [decode, setDecode] = useState<{ codec: string; width: number; height: number; hardware: boolean; chroma444: boolean; format?: VideoPixelFormat | null } | null>(null);
  const formatSeen = useRef(false);
  const chroma444Ref = useRef(false);
  // 对方单独报来的指针：样子和位置。对方是老版本时收不到，那时指针画在画面里
  const [look, setLook] = useState<CursorLook | null>(null);
  const [remoteCursor, setRemoteCursor] = useState<{ x: number; y: number; visible: boolean } | null>(null);
  const lookRef = useRef<CursorLook | null>(null);
  lookRef.current = look;
  const remoteCursorRef = useRef(remoteCursor);
  remoteCursorRef.current = remoteCursor;
  const insideRef = useRef(false);

  const stageRef = useRef<HTMLDivElement>(null);
  const imeInputRef = useRef<HTMLInputElement>(null);
  const imeCtrl = useRef(new ScreenImeController());
  const [imeText, setImeText] = useState("");
  const [stageSize, setStageSize] = useState<Size2D>({ width: 0, height: 0 });
  const [frameSize, setFrameSize] = useState<Size2D>({ width: 0, height: 0 });
  const [viewport, setViewport] = useState<ViewportState>(INITIAL_VIEWPORT);
  const stageSizeRef = useRef(stageSize);
  stageSizeRef.current = stageSize;
  const frameSizeRef = useRef(frameSize);
  frameSizeRef.current = frameSize;
  const viewportRef = useRef(viewport);
  viewportRef.current = viewport;
  const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
  const contentRect = computeContentRect(viewport, stageSize, frameSize, dpr);
  const contentRectRef = useRef(contentRect);
  contentRectRef.current = contentRect;
  const spacePanRef = useRef(new SpacePanMachine());
  const [spaceHolding, setSpaceHolding] = useState(false);
  const panDragRef = useRef<{ mode: "space" | "middle"; moved: boolean; startX: number; startY: number; lastX: number; lastY: number } | null>(null);
  const edgeCursorRef = useRef<{ x: number; y: number } | null>(null);
  const physicalCtrlRef = useRef(false);
  const touchSwipeRef = useRef<{ fingers: number; startX: number; startY: number; handled: boolean } | null>(null);

  const [grabEnabled, setGrabEnabled] = useState(false);
  const [grabStatus, setGrabStatus] = useState<KeyGrabStatusView>({ active: false, supported: false, degraded_reason: null });
  const [remoteLocks, setRemoteLocks] = useState<ScreenLockKeys | null>(null);
  const [menuOpen, setMenuOpen] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [paletteQuery, setPaletteQuery] = useState("");
  const [paletteIndex, setPaletteIndex] = useState(0);
  const [desktopStripOpen, setDesktopStripOpen] = useState(false);
  const modalOpenRef = useRef(false);
  const popoverRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const update = () => {
      if (stage.clientWidth > 0 && stage.clientHeight > 0) {
        setStageSize({ width: stage.clientWidth, height: stage.clientHeight });
      }
    };
    update();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", update);
      return () => window.removeEventListener("resize", update);
    }
    const ro = new ResizeObserver(update);
    ro.observe(stage);
    return () => ro.disconnect();
  }, [active]);

  const canvasRef = useRef<HTMLCanvasElement>(null);
  const screenId = useRef<number | null>(null);
  const decoder = useRef<VideoDecoder | null>(null);
  const needKey = useRef(true);
  const queue = useRef<ScreenViewerMsg[]>([]);
  const pendingMove = useRef<ScreenInput | null>(null);
  const pendingWheel = useRef<{ dx: number; dy: number; x: number; y: number } | null>(null);
  /** 锁定鼠标时攒着的相对移动和滚轮，和普通的移动一样按帧合并 */
  const pendingRel = useRef<{ dx: number; dy: number } | null>(null);
  const pendingWheelHere = useRef<{ dx: number; dy: number } | null>(null);
  /** 鼠标锁定在画面里（玩游戏用）：发移动量，不发位置 */
  const [locked, setLocked] = useState(false);
  const lockedRef = useRef(false);
  lockedRef.current = locked;
  /** 送文字的小框 */
  const [textOpen, setTextOpen] = useState(false);
  const [textValue, setTextValue] = useState("");
  modalOpenRef.current = textOpen || paletteOpen || menuOpen;
  /** 拖着文件进窗口时亮起的分区 */
  const [dropZone, setDropZone] = useState<ScreenDropZone | null>(null);
  // 延迟和首帧：收到每帧的时间（按序号），本机从收到到画出来的平均耗时，对方同意以后多久出第一帧
  const recvAt = useRef(new Map<number, number>());
  const decodeMs = useRef<number | null>(null);
  const [decodeShown, setDecodeShown] = useState<number | null>(null);
  const liveAt = useRef<number | null>(null);
  const firstFrameDone = useRef(false);
  const [firstFrameMs, setFirstFrameMs] = useState<number | null>(null);
  /** 对方同意了，过了一会儿还没收到第一帧：多半是对方显示器关了或在睡眠 */
  const [noFrame, setNoFrame] = useState(false);
  const flushScheduled = useRef(false);
  const lastFlush = useRef(0);
  const controlRef = useRef(control);
  controlRef.current = control && !!started?.control;
  const swapRef = useRef(swapMeta);
  swapRef.current = swapMeta;
  /** 对方替我们转换快捷键：键原样发，开关告诉对方；老版本的对方由本机对调 ⌘ 和 Ctrl */
  const translateRef = useRef(false);
  translateRef.current = !!started?.translate_keys;
  /** 现在互通剪贴板：自己开着、在操作、对方也同意 */
  const clipboardRef = useRef(false);
  clipboardRef.current = shareClipboard && controlRef.current && !!started?.clipboard;
  /** 下一次发消息前先把本机剪贴板发过去 */
  const syncClipboard = useRef(false);

  const initedEndpointRef = useRef<string | null>(null);
  // 初始化该分片的设备交互偏好、显示器和音视频状态（分片切后台保持挂载但静音）
  useEffect(() => {
    if (initedEndpointRef.current !== tab.endpoint_id) {
      initedEndpointRef.current = tab.endpoint_id;
      const loaded = loadScreenPrefs(tab.endpoint_id);
      prefsRef.current = loaded;
      setPrefs(loaded);
      setQuality(loaded.quality);
      qualityRef.current = loaded.quality;
      if (loaded.viewportMode === "native") {
        setViewport({ mode: "native", zoom: 1, panX: 0, panY: 0 });
      }
      const translateOn = loaded.keyProfile !== "raw";
      setSwapMeta(translateOn);
      swapRef.current = translateOn;
      if (initialDisplay) {
        openDisplayRef.current = initialDisplay;
        setDisplay(initialDisplay);
        displayRef.current = initialDisplay;
        // 分屏辅窗口默认静音，避免多个窗口同时播放双倍声音
        setAudioOn(false);
        audioOnRef.current = false;
      } else if (loaded.lastDisplay) {
        openDisplayRef.current = loaded.lastDisplay;
        setDisplay(loaded.lastDisplay);
        displayRef.current = loaded.lastDisplay;
      }
    }
    setDevice({
      endpointId: tab.endpoint_id,
      name: tab.name,
      platform: tab.platform,
      display: initialDisplay,
      displayName: initialDisplayName,
    });
  }, [tab.endpoint_id, tab.name, tab.platform, initialDisplay, initialDisplayName]);

  // 这台设备现在用哪条连接
  useEffect(() => {
    if (!device) return;
    let stop = false;
    let current: number | null = null;
    const check = () => api.screenConnection(device.endpointId, current).then((id) => {
      if (stop) return;
      current = id ?? null;
      setConnId(current);
    }).catch(() => {});
    void check();
    const timer = window.setInterval(check, CONNECTION_POLL_MS);
    const unlisten = listen("remote-closed", () => void check());
    return () => { stop = true; window.clearInterval(timer); void unlisten.then((u) => u()); };
  }, [device?.endpointId]);

  // 标题栏连接按钮上的线路和延时：每 2 秒取一次；对方信息换连接时取一次
  useEffect(() => {
    if (connId == null) { setPath(null); return; }
    let stop = false;
    void api.remoteInfo(connId).then((i) => { if (!stop) setInfo(i); }).catch(() => {});
    const tick = () => api.pathInfo(connId).then((p) => { if (!stop) setPath(p); }).catch(() => {});
    void tick();
    const timer = window.setInterval(tick, 2000);
    return () => { stop = true; window.clearInterval(timer); };
  }, [connId]);

  // ---------------------------------------------------------------- 发消息：鼠标移动和滚轮按帧合并，其他的按顺序马上发

  const flush = useCallback(() => {
    flushScheduled.current = false;
    lastFlush.current = performance.now();
    const id = screenId.current;
    const msgs = queue.current;
    if (pendingMove.current) { msgs.push({ t: "input", ev: pendingMove.current }); pendingMove.current = null; }
    if (pendingWheel.current) { msgs.push({ t: "input", ev: { k: "wheel", ...pendingWheel.current } }); pendingWheel.current = null; }
    if (pendingRel.current) { msgs.push({ t: "input", ev: { k: "relative_move", ...pendingRel.current } }); pendingRel.current = null; }
    if (pendingWheelHere.current) { msgs.push({ t: "input", ev: { k: "wheel_here", ...pendingWheelHere.current } }); pendingWheelHere.current = null; }
    queue.current = [];
    const clipboard = syncClipboard.current;
    syncClipboard.current = false;
    if (id == null || (msgs.length === 0 && !clipboard)) return;
    void api.screenSend(id, msgs, clipboard).catch(() => {});
  }, []);

  const send = useCallback((msg: ScreenViewerMsg, coalesce = false) => {
    if (!coalesce) {
      // 先把攒着的移动发掉，保证顺序：先移到那儿再按下
      if (pendingMove.current) { queue.current.push({ t: "input", ev: pendingMove.current }); pendingMove.current = null; }
      queue.current.push(msg);
      flush();
      return;
    }
    // 按 16 毫秒合并一次。不用 requestAnimationFrame：窗口被系统当成不可见、不出新帧时它根本不触发，
    // 移动和滚轮就一直攒着发不出去（画面照样在动，因为画面是解码回调画的），对面只收到点击
    if (!flushScheduled.current) {
      flushScheduled.current = true;
      window.setTimeout(flush, Math.max(0, INPUT_FLUSH_MS - (performance.now() - lastFlush.current)));
    }
  }, [flush]);

  const deviceRef = useRef(device);
  deviceRef.current = device;
  const canExtraInput = phase.kind === "live" && control && !!started?.control && !!started?.input_v2;
  const canExtraInputRef = useRef(canExtraInput);
  canExtraInputRef.current = canExtraInput;

  const focusRemoteInput = useCallback(() => {
    if (modalOpenRef.current) return;
    if (canExtraInputRef.current && prefsRef.current.inlineIme && imeInputRef.current) {
      imeInputRef.current.focus({ preventScroll: true });
    } else {
      canvasRef.current?.focus({ preventScroll: true });
    }
  }, []);

  const isInputFocused = useCallback(() => {
    const el = document.activeElement;
    return el === canvasRef.current || (imeInputRef.current != null && el === imeInputRef.current);
  }, []);

  const clearReconnectTimer = useCallback(() => {
    if (reconnectTimerRef.current != null) {
      window.clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
  }, []);

  const cancelAutoReconnect = useCallback(() => {
    manualEndedRef.current = true;
    clearReconnectTimer();
    reconnectAttemptRef.current = 0;
    reconnectBusyRef.current = false;
    setReconnectUi(INITIAL_RECONNECT_STATE);
    setPhase({ kind: "ended", message: t("已停止自动重连") });
  }, [clearReconnectTimer]);

  const updatePrefs = useCallback((patch: Partial<ScreenDevicePrefs>) => {
    const id = deviceRef.current?.endpointId ?? "";
    const next = saveScreenPrefs(id, patch);
    prefsRef.current = next;
    setPrefs(next);
    if (patch.keyProfile !== undefined || patch.altShortcuts !== undefined) {
      const translateOn = next.keyProfile !== "raw";
      setSwapMeta(translateOn);
      swapRef.current = translateOn;
      if (screenId.current != null) {
        if (startedRef.current?.key_config) {
          send({ t: "key_config", profile: next.keyProfile, alt_shortcuts: next.altShortcuts });
        } else if (startedRef.current?.translate_keys && patch.keyProfile !== undefined) {
          send({ t: "translate_keys", on: translateOn });
        }
      }
    }
    if (patch.stillCrispRefresh !== undefined || patch.adaptiveResolution !== undefined) {
      if (screenId.current != null && startedRef.current?.adaptive_quality) {
        send({
          t: "adaptive_config",
          still_crisp: next.stillCrispRefresh,
          adaptive_resolution: next.adaptiveResolution,
        });
      }
    }
    if (patch.seamlessReconnect === false && phaseRef.current.kind === "reconnecting") {
      cancelAutoReconnect();
    }
    if (patch.inlineIme !== undefined) {
      imeCtrl.current.reset();
      setImeText("");
      requestAnimationFrame(focusRemoteInput);
    }
  }, [cancelAutoReconnect, focusRemoteInput, send]);

  runReconnectStepRef.current = (immediate = false) => {
    if (manualEndedRef.current || !prefsRef.current.seamlessReconnect || !deviceRef.current) {
      return;
    }
    if (reconnectBusyRef.current) return;
    clearReconnectTimer();
    const nextAttempt = reconnectAttemptRef.current;
    if (nextAttempt >= MAX_AUTO_RECONNECT_ATTEMPTS) {
      setReconnectUi(INITIAL_RECONNECT_STATE);
      setPhase((prev) => ({
        kind: "ended",
        message: prev.kind === "reconnecting" && prev.message ? prev.message : t("画面已结束"),
      }));
      return;
    }
    const delay = immediate ? 0 : computeReconnectDelayMs(nextAttempt);
    setReconnectUi((prev) => ({ ...prev, active: true, attempt: nextAttempt + 1, retrying: delay === 0 }));
    reconnectTimerRef.current = window.setTimeout(async () => {
      reconnectTimerRef.current = null;
      const dev = deviceRef.current;
      if (manualEndedRef.current || !prefsRef.current.seamlessReconnect || !dev) return;
      reconnectBusyRef.current = true;
      reconnectAttemptRef.current = nextAttempt + 1;
      setReconnectUi((prev) => ({ ...prev, active: true, attempt: reconnectAttemptRef.current, retrying: true }));
      try {
        const liveId = await api.screenConnection(dev.endpointId, connIdRef.current).catch(() => null);
        if (manualEndedRef.current) return;
        if (liveId != null) {
          connIdRef.current = liveId;
          setConnId(liveId);
          setAttempt((n) => n + 1);
          return;
        }
        const conn = await api.screenReconnect(dev.endpointId);
        if (manualEndedRef.current) return;
        const prevConn = connIdRef.current;
        connIdRef.current = conn.conn_id;
        setConnId(conn.conn_id);
        setInfo(conn.info);
        setPath(conn.path);
        if (prevConn === conn.conn_id) {
          setAttempt((n) => n + 1);
        }
      } catch (err) {
        const msg = String(err);
        if (!isTransientDisconnect(msg)) {
          manualEndedRef.current = true;
          setReconnectUi(INITIAL_RECONNECT_STATE);
          setPhase({ kind: "error", message: readable(msg) });
          return;
        }
        setReconnectUi((prev) => ({ ...prev, retrying: false, lastError: readable(msg) }));
        reconnectBusyRef.current = false;
        runReconnectStepRef.current(false);
        return;
      } finally {
        reconnectBusyRef.current = false;
      }
    }, delay);
  };

  useEffect(() => {
    const onOnline = () => {
      if (phaseRef.current.kind === "reconnecting" && !manualEndedRef.current) {
        reconnectBusyRef.current = false;
        runReconnectStepRef.current(true);
      }
    };
    window.addEventListener("online", onOnline);
    return () => {
      window.removeEventListener("online", onOnline);
      clearReconnectTimer();
    };
  }, [clearReconnectTimer]);

  const sendChord = useCallback((codes: readonly string[]) => {
    if (!controlRef.current || screenId.current == null || codes.length === 0) return;
    if (startedRef.current?.key_config) {
      send({ t: "send_chord", codes: [...codes] });
    } else {
      for (const ev of buildChordEvents(codes)) {
        send({ t: "input", ev });
      }
    }
  }, [send]);

  const syncLocalLocks = useCallback(async (forceCaps?: boolean) => {
    if (!controlRef.current || screenId.current == null || !startedRef.current?.key_config) return;
    const base = await api.screenLocalLockKeys().catch(() => null);
    const state = forceCaps !== undefined ? { ...(base ?? {}), caps: forceCaps } : base;
    if (state && screenId.current != null) {
      send({ t: "sync_lock_keys", state });
    }
  }, [send]);

  const toggleViewportMode = useCallback(() => {
    let nextMode: "fit" | "native" = "fit";
    setViewport((v) => {
      if (v.mode === "native" || v.zoom > 1.02) {
        nextMode = "fit";
        return INITIAL_VIEWPORT;
      }
      nextMode = "native";
      return clampPan({ mode: "native", zoom: 1, panX: 0, panY: 0 }, stageSizeRef.current, frameSizeRef.current, window.devicePixelRatio || 1);
    });
    updatePrefs({ viewportMode: nextMode });
    requestAnimationFrame(focusRemoteInput);
  }, [focusRemoteInput, updatePrefs]);

  const openDisplayWindow = useCallback((d: ScreenDisplay) => {
    const dev = deviceRef.current;
    if (!dev) return;
    void api.openScreenWindow(dev.endpointId, dev.name, dev.platform, d.id, d.name).catch((e) => toast.error(String(e)));
  }, []);

  const expandAllDisplays = useCallback(() => {
    const dev = deviceRef.current;
    const all = startedRef.current?.displays ?? [];
    if (!dev || all.length <= 1) return;
    let opened = 0;
    for (const d of all) {
      if (d.id === displayRef.current) continue;
      opened += 1;
      void api.openScreenWindow(dev.endpointId, dev.name, dev.platform, d.id, d.name).catch((e) => toast.error(String(e)));
    }
    if (opened > 0) {
      toast.notice(t("已在独立窗口打开其余 {{count}} 块屏幕", { count: opened }));
    }
  }, []);

  const triggerDesktopAction = useCallback((dir: "prev" | "overview" | "next") => {
    const remoteMac = deviceRef.current?.platform === "macos";
    const codes = remoteMac
      ? (dir === "prev" ? ["ControlLeft", "ArrowLeft"] : dir === "next" ? ["ControlLeft", "ArrowRight"] : ["ControlLeft", "ArrowUp"])
      : (dir === "prev" ? ["ControlLeft", "MetaLeft", "ArrowLeft"] : dir === "next" ? ["ControlLeft", "MetaLeft", "ArrowRight"] : ["MetaLeft", "Tab"]);
    sendChord(codes);
    requestAnimationFrame(focusRemoteInput);
  }, [focusRemoteInput, sendChord]);

  // ---------------------------------------------------------------- 解码

  const resetDecoder = useCallback(() => {
    try { decoder.current?.close(); } catch { /* 已经关了 */ }
    decoder.current = null;
    needKey.current = true;
  }, []);

  // 本机实际收到的：每秒多少帧、多少字节。对方报的码率是编码器的目标（上限），画面不动时实际传得少得多
  const recvFrames = useRef(0);
  const recvBytes = useRef(0);
  const [recv, setRecv] = useState<{ fps: number; mbps: number } | null>(null);
  useEffect(() => {
    let last = performance.now();
    const timer = window.setInterval(() => {
      const now = performance.now();
      const secs = (now - last) / 1000;
      if (screenId.current != null) {
        setRecv({ fps: Math.round(recvFrames.current / secs), mbps: recvBytes.current * 8 / secs / 1e6 });
        setDecodeShown(decodeMs.current);
        // 对方同意 5 秒了还一帧都没有：提示可能是显示器关着
        if (!firstFrameDone.current && liveAt.current != null && now - liveAt.current > 5000) setNoFrame(true);
      }
      recvFrames.current = 0;
      recvBytes.current = 0;
      last = now;
    }, 1000);
    return () => window.clearInterval(timer);
  }, []);

  // 诊断：解出了多少帧、出错几次，每 5 秒报给后端记日志
  const decodedCount = useRef(0);
  const errorCount = useRef(0);
  const hardwareRef = useRef(false);
  useEffect(() => {
    let last = performance.now();
    const timer = window.setInterval(() => {
      const id = screenId.current;
      const now = performance.now();
      if (id != null) {
        void api.screenReport(id, decodedCount.current, errorCount.current, decoder.current?.decodeQueueSize ?? 0, hardwareRef.current, (now - last) / 1000).catch(() => {});
      }
      decodedCount.current = 0;
      errorCount.current = 0;
      last = now;
    }, 5000);
    return () => window.clearInterval(timer);
  }, []);

  const draw = useCallback((frame: VideoFrame) => {
    decodedCount.current += 1;
    // 从收到这帧到画出来用了多久（平滑一下）；时间戳就是序号 × 1000
    const now = performance.now();
    const seq = Math.round(frame.timestamp / 1000);
    const at = recvAt.current.get(seq);
    if (at != null) {
      recvAt.current.delete(seq);
      decodeMs.current = decodeMs.current == null ? now - at : decodeMs.current * 0.9 + (now - at) * 0.1;
    }
    if (!firstFrameDone.current && liveAt.current != null) {
      firstFrameDone.current = true;
      setFirstFrameMs(Math.round(now - liveAt.current));
      setNoFrame(false);
    }
    // 记下解出来的像素格式：诊断面板按实际解出来的说 4:4:4 还是 4:2:0
    if (!formatSeen.current) {
      formatSeen.current = true;
      const format = frame.format;
      setDecode((d) => (d ? { ...d, format } : d));
    }
    const canvas = canvasRef.current;
    if (canvas) {
      if (canvas.width !== frame.displayWidth || canvas.height !== frame.displayHeight) {
        canvas.width = frame.displayWidth;
        canvas.height = frame.displayHeight;
        setFrameSize({ width: frame.displayWidth, height: frame.displayHeight });
      }
      // 画布按屏幕的色域开：广色域屏幕上 P3 的画面不会被压回 sRGB；sRGB 的画面浏览器自己换算
      canvas.getContext("2d", { colorSpace: WIDE_GAMUT ? "display-p3" : "srgb" })?.drawImage(frame, 0, 0);
      hasDecodedFrameRef.current = true;
    }
    frame.close();
  }, []);

  const configure = useCallback(async (config: ScreenVideoConfig) => {
    resetDecoder();
    if (typeof VideoDecoder === "undefined") {
      setPhase({ kind: "error", message: t("这台电脑的系统版本太旧，不支持硬件解码画面，请更新系统") });
      return;
    }
    const chroma444 = config.chroma444 === true;
    chroma444Ref.current = chroma444;
    formatSeen.current = false;
    const base: VideoDecoderConfig = {
      codec: config.codec,
      codedWidth: config.width,
      codedHeight: config.height,
      description: b64(config.description),
      optimizeForLatency: true,
      // 电脑屏幕的颜色：sRGB 曲线、BT.709 矩阵；范围和色域按对方解码配置里标的（老版本不标，是视频范围、sRGB）。
      // 明确告诉解码器，不让它按电视的 BT.709 曲线去猜，颜色和对方屏幕上一致
      colorSpace: {
        primaries: (config.primaries === "p3" ? "smpte432" : "bt709") as VideoColorPrimaries,
        transfer: "iec61966-2-1",
        matrix: "bt709",
        fullRange: config.full_range === true,
      },
    };
    // 先要显卡解码，不行再让系统自己挑
    let chosen: VideoDecoderConfig = { ...base, hardwareAcceleration: "prefer-hardware" };
    try {
      const support = await VideoDecoder.isConfigSupported(chosen);
      if (!support.supported && chroma444) {
        // 探测时说能解 4:4:4，真到这个码流又不行：记下来，重新打开画面，这次只要 4:2:0
        hevc444Broken = true;
        setAttempt((n) => n + 1);
        return;
      }
      if (!support.supported) {
        chosen = base;
        setHwNote(t("显卡不支持这个画面，改用系统解码"));
      } else {
        setHwNote(null);
      }
    } catch {
      chosen = base;
    }
    setDecode({ codec: config.codec, width: config.width, height: config.height, hardware: chosen.hardwareAcceleration === "prefer-hardware", chroma444 });
    hardwareRef.current = chosen.hardwareAcceleration === "prefer-hardware";
    const d = new VideoDecoder({
      output: draw,
      error: () => {
        // 4:4:4 一帧都没解出来就出错：这块显卡其实解不了，重新打开画面，这次只要 4:2:0
        if (chroma444Ref.current && !formatSeen.current) {
          hevc444Broken = true;
          resetDecoder();
          setAttempt((n) => n + 1);
          return;
        }
        // 解码出错：重建解码器，要一个关键帧
        errorCount.current += 1;
        resetDecoder();
        send({ t: "key_frame" });
      },
    });
    try {
      d.configure(chosen);
    } catch (e) {
      setPhase({ kind: "error", message: t("解码器配置失败：{{message}}", { message: String(e) }) });
      return;
    }
    decoder.current = d;
    needKey.current = true;
  }, [draw, resetDecoder, send]);

  // 配置解码器要先异步问显卡支不支持；这期间紧跟着到的关键帧先存着，配好再按顺序喂进去，不然会一直等不到关键帧
  const configuring = useRef<Promise<void>>(Promise.resolve());
  const configPending = useRef(0);
  const held = useRef<Extract<ScreenStreamEvent, { t: "frame" }>[]>([]);
  const lastKeyAsk = useRef(0);

  const decodeFrame = useCallback((ev: Extract<ScreenStreamEvent, { t: "frame" }>) => {
    const d = decoder.current;
    if (!d || d.state !== "configured" || (needKey.current && !ev.key)) {
      // 解不了这帧：跟对方要一个关键帧，一秒最多要一次
      if (Date.now() - lastKeyAsk.current > 1000) {
        lastKeyAsk.current = Date.now();
        send({ t: "key_frame" });
      }
      return;
    }
    needKey.current = false;
    recvAt.current.set(ev.seq, performance.now());
    // 解码出错丢掉的帧不会画出来，别一直攒着
    if (recvAt.current.size > 240) recvAt.current.delete(recvAt.current.keys().next().value!);
    try {
      d.decode(new EncodedVideoChunk({ type: ev.key ? "key" : "delta", timestamp: ev.seq * 1000, data: ev.data }));
    } catch {
      resetDecoder();
      send({ t: "key_frame" });
    }
  }, [resetDecoder, send]);

  const onEvent = useCallback((ev: ScreenStreamEvent) => {
    switch (ev.t) {
      case "config":
        configPending.current += 1;
        configuring.current = configuring.current.then(async () => {
          await configure(ev.config);
          configPending.current -= 1;
          if (configPending.current === 0) {
            const frames = held.current;
            held.current = [];
            frames.forEach(decodeFrame);
          }
        });
        return;
      case "audio": {
        if (!player.current) {
          player.current = new PcmPlayer();
          player.current.onBlocked = setAudioBlocked;
        }
        player.current.setMuted(!activeRef.current || !audioOnRef.current);
        player.current.push(ev.pcm);
        return;
      }
      case "frame":
        recvFrames.current += 1;
        recvBytes.current += ev.data.byteLength;
        if (configPending.current > 0) {
          held.current.push(ev);
          return;
        }
        decodeFrame(ev);
        return;
      case "host":
        if (ev.msg.t === "paused") setPaused(ev.msg.reason);
        else if (ev.msg.t === "resumed") setPaused(null);
        else if (ev.msg.t === "switched") setDisplay(ev.msg.display);
        else if (ev.msg.t === "stats") setStats({ fps: ev.msg.fps, bitrate: ev.msg.bitrate, target: ev.msg.target_fps, encoder: ev.msg.encoder, encodeMs: ev.msg.encode_us ? ev.msg.encode_us / 1000 : undefined, scalePercent: ev.msg.scale_percent });
        else if (ev.msg.t === "cursor") setRemoteCursor({ x: ev.msg.x, y: ev.msg.y, visible: ev.msg.visible });
        else if (ev.msg.t === "cursor_shape") setLook(cursorLook(ev.msg.shape));
        else if (ev.msg.t === "lock_keys") setRemoteLocks(ev.msg.state);
        else if (ev.msg.t === "privacy") {
          setPrivacy(ev.msg.on);
          setPrivacyBusy(false);
          if (ev.msg.note) toast.notice(ev.msg.note);
        }
        else if (ev.msg.t === "displays") {
          const displays = ev.msg.displays;
          setStarted((s) => (s ? { ...s, displays } : s));
          setDisplayBusy(false);
          if (ev.msg.note) toast.notice(ev.msg.note);
        } else if (ev.msg.t === "privilege_blocked") {
          setPrivilegeAlert({ reason: ev.msg.reason, status: ev.msg.status });
        }
        return;
      case "notice":
        // 剪贴板内容走中继传：中继只是兜底，会比较慢
        if (ev.kind === "clip_relay") toast.notice(t("剪贴板里的内容正在经中继传，会比较慢；直连接通后会自动切过去"));
        return;
      case "closed": {
        screenId.current = null;
        stopMic();
        resetDecoder();
        setStats(null);
        setRecv(null);
        setRemoteLocks(null);
        const reason = ev.reason ? readable(ev.reason) : null;
        if (!manualEndedRef.current && shouldFreezeLastFrame(prefsRef.current.seamlessReconnect, hasDecodedFrameRef.current, isTransientDisconnect(ev.reason))) {
          reconnectAttemptRef.current = 0;
          setPhase({ kind: "reconnecting", message: reason ?? "" });
          runReconnectStepRef.current(true);
        } else {
          clearReconnectTimer();
          setReconnectUi(INITIAL_RECONNECT_STATE);
          setPhase({ kind: "ended", message: reason });
        }
        return;
      }
    }
  }, [clearReconnectTimer, configure, decodeFrame, resetDecoder, stopMic]);

  // ---------------------------------------------------------------- 开始看：连上设备就开，断了等重连再开

  useEffect(() => {
    if (connId == null) {
      if (phaseRef.current.kind === "reconnecting") {
        return;
      }
      const msg = t("和这台设备的连接断开了，重新连上后会自动接着看");
      if (screenId.current != null) {
        if (!manualEndedRef.current && shouldFreezeLastFrame(prefsRef.current.seamlessReconnect, hasDecodedFrameRef.current, true)) {
          reconnectAttemptRef.current = 0;
          setPhase({ kind: "reconnecting", message: msg });
          runReconnectStepRef.current(true);
        } else {
          setPhase({ kind: "ended", message: msg });
        }
      } else {
        setPhase({ kind: "waiting" });
      }
      return;
    }
    let cancelled = false;
    const wasReconnecting = phaseRef.current.kind === "reconnecting";
    void (async () => {
      const ok = await api.remoteSupportsScreen(connId).catch(() => false);
      if (cancelled) return;
      if (!ok) {
        manualEndedRef.current = true;
        clearReconnectTimer();
        setReconnectUi(INITIAL_RECONNECT_STATE);
        setPhase({ kind: "error", message: t("对方的 P2PCLI 版本较旧或系统不支持远程画面，请更新对方的 P2PCLI") });
        return;
      }
      if (!wasReconnecting) {
        setPhase({ kind: "asking" });
      }
      try {
        const [codecs, chroma444, refreshHz] = await Promise.all([
          supportedCodecs(),
          supportsHevc444(),
          displayRefreshHz(),
        ]);
        if (cancelled) return;
        const sSize = stageSizeRef.current;
        const vddMatch =
          prefsRef.current.vddAutoMatch && sSize.width > 0 && sSize.height > 0
            ? {
                width: Math.max(640, Math.round(sSize.width * dpr)),
                height: Math.max(480, Math.round(sSize.height * dpr)),
                scale_percent: Math.round(dpr * 100),
                refresh_hz: refreshHz || 60,
                pause_physical: prefsRef.current.vddPausePhysical,
              }
            : null;
        const opened = await api.screenOpen(
          connId,
          qualityRef.current,
          true,
          displayRef.current ?? openDisplayRef.current,
          codecs,
          chroma444,
          isMac ? "mac" : "pc",
          prefsRef.current.keyProfile !== "raw",
          prefsRef.current.keyProfile,
          prefsRef.current.altShortcuts,
          true,
          audioOnRef.current,
          onEvent,
          {
            stillCrisp: prefsRef.current.stillCrispRefresh,
            adaptiveResolution: prefsRef.current.adaptiveResolution,
          },
          vddMatch,
        );
        if (cancelled) { void api.screenClose(opened.screen_id); return; }
        screenId.current = opened.screen_id;
        setStarted(opened.started);
        if (opened.started.host_privilege?.uipi_blocked) {
          setPrivilegeAlert({
            reason: opened.started.host_privilege.blocked_process
              ?? t("被控端当前前台窗口正以管理员或高权限身份运行（UIPI 隔离），未启用系统服务时鼠标与键盘可能无法穿透。"),
            status: opened.started.host_privilege,
          });
        } else {
          setPrivilegeAlert(null);
        }
        setRemoteLocks(opened.started.lock_keys ?? null);
        setDisplayBusy(false);
        setDisplay(opened.started.display);
        displayRef.current = opened.started.display;
        if (!deviceRef.current?.display && deviceRef.current?.endpointId && opened.started.display !== prefsRef.current.lastDisplay) {
          const updated = saveScreenPrefs(deviceRef.current.endpointId, { lastDisplay: opened.started.display });
          prefsRef.current = updated;
          setPrefs(updated);
        }
        // 同步锁定键和 key_config 是同一版加的：对方不认 key_config 就不认 sync_lock_keys，
        // 旧版被控端收到不认识的消息会直接结束画面
        if (opened.started.control && opened.started.key_config) {
          void api.screenLocalLockKeys().then((local) => {
            if (local && screenId.current === opened.screen_id) {
              send({ t: "sync_lock_keys", state: local });
            }
          }).catch(() => {});
        }
        // 重连以后对方那边的隐私屏已经撤了：之前开着就再盖上
        setPrivacy(false);
        setPrivacyBusy(false);
        if (privacyWant.current && opened.started.privacy && opened.started.control) {
          setPrivacyBusy(true);
          void api.screenSend(opened.screen_id, [{ t: "privacy", on: true }]).catch(() => setPrivacyBusy(false));
        }
        if (opened.started.clipboard && (!shareClipboard || !activeRef.current)) void api.screenSetClipboard(opened.screen_id, false).catch(() => {});
        clearReconnectTimer();
        manualEndedRef.current = false;
        reconnectAttemptRef.current = 0;
        reconnectBusyRef.current = false;
        setReconnectUi(INITIAL_RECONNECT_STATE);
        setPaused(null);
        liveAt.current = performance.now();
        firstFrameDone.current = false;
        setFirstFrameMs(null);
        setNoFrame(false);
        decodeMs.current = null;
        recvAt.current.clear();
        setPhase({ kind: "live" });
        // 画面拿到焦点，直接就能打字
        requestAnimationFrame(focusRemoteInput);
      } catch (e) {
        if (!cancelled) {
          const raw = String(e);
          if (!manualEndedRef.current && shouldFreezeLastFrame(prefsRef.current.seamlessReconnect, hasDecodedFrameRef.current, isTransientDisconnect(raw))) {
            setPhase({ kind: "reconnecting", message: readable(raw) });
            runReconnectStepRef.current(false);
          } else {
            clearReconnectTimer();
            setReconnectUi(INITIAL_RECONNECT_STATE);
            setPhase({ kind: "error", message: readable(raw) });
          }
        }
      }
    })();
    return () => {
      cancelled = true;
      stopMic();
      if (screenId.current != null) void api.screenClose(screenId.current);
      screenId.current = null;
      resetDecoder();
    };
    // 画质、屏幕在看的过程中换，不重新开
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connId, attempt]);

  // 关窗口时停掉
  useEffect(() => {
    const stop = () => { if (screenId.current != null) void api.screenClose(screenId.current); };
    window.addEventListener("beforeunload", stop);
    return () => window.removeEventListener("beforeunload", stop);
  }, []);

  // ---------------------------------------------------------------- 键鼠、视口与系统键接管

  /** 鼠标在画面上的位置（0~1）；按适应 / 1:1 / 捏合缩放后的实际内容矩形换算 */
  const pos = useCallback((e: { clientX: number; clientY: number }) => {
    const stage = stageRef.current;
    const rect = contentRectRef.current;
    if (!stage || rect.width <= 0 || rect.height <= 0) return null;
    return clientToRemote(e.clientX, e.clientY, stage.getBoundingClientRect(), rect);
  }, []);

  /** 画面上的本机指针：操作时换成对方指针的样子（跟手，零延迟）；拖拽平移时用 grab/grabbing */
  const applyCursor = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let css = "default";
    if (panDragRef.current?.moved) css = "grabbing";
    else if (spaceHolding && contentRectRef.current.scrollable) css = "grab";
    else if (controlRef.current && insideRef.current) {
      const remote = remoteCursorRef.current;
      if (!remote || !remote.visible) css = "none";
      else css = lookRef.current?.css ?? "default";
    }
    if (canvas.style.cursor !== css) canvas.style.cursor = css;
  }, [spaceHolding]);
  // 换了画布或视口变化时同步光标样式
  useEffect(applyCursor, [applyCursor, look, remoteCursor?.visible, control, started, spaceHolding, viewport]);

  /** 锁定鼠标时一个 CSS 像素算对方屏幕上几个像素 */
  const remotePerCss = () => {
    const d = started?.displays.find((x) => x.id === display);
    const shownWidth = contentRectRef.current.width;
    const frameW = frameSizeRef.current.width;
    return shownWidth > 0 ? (d?.width ?? (frameW || 1)) / shownWidth : 1;
  };

  const panBy = useCallback((dx: number, dy: number) => {
    setViewport((v) =>
      clampPan(
        { ...v, panX: v.panX + dx, panY: v.panY + dy },
        stageSizeRef.current,
        frameSizeRef.current,
        window.devicePixelRatio || 1,
      ),
    );
  }, []);

  const onPointerMove = (e: React.PointerEvent) => {
    if (!activeRef.current || pipBlockedRef.current) return;
    if (!lockedRef.current && stageRef.current) {
      const sr = stageRef.current.getBoundingClientRect();
      edgeCursorRef.current = { x: e.clientX - sr.left, y: e.clientY - sr.top };
    }
    const drag = panDragRef.current;
    if (drag) {
      const dx = e.clientX - drag.lastX;
      const dy = e.clientY - drag.lastY;
      drag.lastX = e.clientX;
      drag.lastY = e.clientY;
      if (!drag.moved && Math.hypot(e.clientX - drag.startX, e.clientY - drag.startY) > 4) {
        drag.moved = true;
        applyCursor();
      }
      if (drag.moved && (dx !== 0 || dy !== 0)) panBy(dx, dy);
      return;
    }
    if (lockedRef.current) {
      if (!controlRef.current) return;
      const k = remotePerCss();
      const r = pendingRel.current ?? { dx: 0, dy: 0 };
      r.dx += e.movementX * k; r.dy += e.movementY * k;
      pendingRel.current = r;
      send({ t: "input", ev: { k: "relative_move", ...r } }, true);
      return;
    }
    const p = pos(e);
    if (p && insideRef.current !== p.inside) {
      insideRef.current = p.inside;
      applyCursor();
    }
    if (!controlRef.current || !p) return;
    pendingMove.current = { k: "move", x: p.x, y: p.y };
    send({ t: "input", ev: pendingMove.current }, true);
  };

  const onPointerButton = (e: React.PointerEvent, down: boolean) => {
    if (!activeRef.current || pipBlockedRef.current) return;
    if (down) {
      if (e.button === 0 && !lockedRef.current && spacePanRef.current.onPointerDragStart()) {
        panDragRef.current = { mode: "space", moved: true, startX: e.clientX, startY: e.clientY, lastX: e.clientX, lastY: e.clientY };
        (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
        focusRemoteInput();
        applyCursor();
        e.preventDefault();
        return;
      }
      if (e.button === 1 && !lockedRef.current && contentRectRef.current.scrollable) {
        panDragRef.current = { mode: "middle", moved: false, startX: e.clientX, startY: e.clientY, lastX: e.clientX, lastY: e.clientY };
        (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
        focusRemoteInput();
        e.preventDefault();
        return;
      }
    } else if (panDragRef.current) {
      const drag = panDragRef.current;
      if ((drag.mode === "space" && e.button === 0) || (drag.mode === "middle" && e.button === 1)) {
        panDragRef.current = null;
        applyCursor();
        e.preventDefault();
        if (!drag.moved && drag.mode === "middle" && controlRef.current) {
          const p = pos(e);
          if (p && p.inside) {
            send({ t: "input", ev: { k: "button", button: "middle", down: true, x: p.x, y: p.y } });
            send({ t: "input", ev: { k: "button", button: "middle", down: false, x: p.x, y: p.y } });
          }
        }
        return;
      }
    }
    if (!controlRef.current) return;
    if (lockedRef.current) {
      const button = BUTTONS[e.button];
      if (!button) return;
      e.preventDefault();
      send({ t: "input", ev: { k: "button_here", button, down } });
      return;
    }
    const p = pos(e);
    if (!p || (down && !p.inside)) return;
    const button = BUTTONS[e.button];
    if (!button) return;
    e.preventDefault();
    if (down) { (e.target as HTMLElement).setPointerCapture?.(e.pointerId); focusRemoteInput(); }
    send({ t: "input", ev: { k: "button", button, down, x: p.x, y: p.y } });
  };

  // 1:1 或放大模式下贴近画面边缘平滑平移视角
  useEffect(() => {
    if (phase.kind !== "live" || locked || !prefs.edgePanInNativeZoom || !contentRect.scrollable) return;
    let raf = 0;
    const step = () => {
      const cur = edgeCursorRef.current;
      if (cur && insideRef.current && !panDragRef.current) {
        const { dx, dy } = computeEdgePanDelta(cur.x, cur.y, stageSizeRef.current);
        if (dx !== 0 || dy !== 0) panBy(dx, dy);
      }
      raf = window.requestAnimationFrame(step);
    };
    raf = window.requestAnimationFrame(step);
    return () => window.cancelAnimationFrame(raf);
  }, [phase.kind, locked, prefs.edgePanInNativeZoom, contentRect.scrollable, panBy]);

  // 滚轮与触控板双指捏合缩放：用非被动监听拦截页面滚动
  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const onWheel = (e: WheelEvent) => {
      if (!activeRef.current || pipBlockedRef.current) return;
      if (e.ctrlKey && !physicalCtrlRef.current && !lockedRef.current && frameSizeRef.current.width > 0) {
        e.preventDefault();
        const r = stage.getBoundingClientRect();
        const factor = Math.exp(-e.deltaY * 0.01);
        setViewport((v) =>
          applyPinchZoom(
            v,
            stageSizeRef.current,
            frameSizeRef.current,
            window.devicePixelRatio || 1,
            factor,
            e.clientX - r.left,
            e.clientY - r.top,
          ),
        );
        return;
      }
      if (!controlRef.current) return;
      e.preventDefault();
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? stage.clientHeight : 1;
      const scaled = transformWheelDelta(e.deltaX * unit, e.deltaY * unit, prefsRef.current);
      if (lockedRef.current) {
        const w = pendingWheelHere.current ?? { dx: 0, dy: 0 };
        w.dx += scaled.dx; w.dy += scaled.dy;
        pendingWheelHere.current = w;
        send({ t: "input", ev: { k: "wheel_here", ...w } }, true);
        return;
      }
      const p = pos(e);
      if (!p) return;
      const w = pendingWheel.current ?? { dx: 0, dy: 0, x: p.x, y: p.y };
      w.dx += scaled.dx; w.dy += scaled.dy; w.x = p.x; w.y = p.y;
      pendingWheel.current = w;
      send({ t: "input", ev: { k: "wheel", ...w } }, true);
    };
    stage.addEventListener("wheel", onWheel, { passive: false });
    return () => stage.removeEventListener("wheel", onWheel);
  }, [pos, send, phase.kind]);

  // 三指触屏轻扫切换远端虚拟桌面 / Space
  const onStageTouchStart = (e: React.TouchEvent) => {
    if (!activeRef.current || pipBlockedRef.current || !controlRef.current || lockedRef.current) return;
    if (e.touches.length === 3) {
      const avgX = (e.touches[0].clientX + e.touches[1].clientX + e.touches[2].clientX) / 3;
      const avgY = (e.touches[0].clientY + e.touches[1].clientY + e.touches[2].clientY) / 3;
      touchSwipeRef.current = { fingers: 3, startX: avgX, startY: avgY, handled: false };
    } else {
      touchSwipeRef.current = null;
    }
  };
  const onStageTouchMove = (e: React.TouchEvent) => {
    const sw = touchSwipeRef.current;
    if (!sw || sw.handled || e.touches.length !== 3) return;
    const avgX = (e.touches[0].clientX + e.touches[1].clientX + e.touches[2].clientX) / 3;
    const avgY = (e.touches[0].clientY + e.touches[1].clientY + e.touches[2].clientY) / 3;
    const dx = avgX - sw.startX;
    const dy = avgY - sw.startY;
    if (Math.abs(dx) > 64 && Math.abs(dx) > Math.abs(dy) * 1.4) {
      sw.handled = true;
      triggerDesktopAction(dx < 0 ? "next" : "prev");
    } else if (dy < -64 && Math.abs(dy) > Math.abs(dx) * 1.4) {
      sw.handled = true;
      triggerDesktopAction("overview");
    }
  };
  const onStageTouchEnd = (e: React.TouchEvent) => {
    if (e.touches.length < 3) touchSwipeRef.current = null;
  };

  /** 发出去按下、还没发抬起的键 */
  const pressed = useRef(new Set<string>());
  /** 窗口或画面失焦、切到只看时：对面按着的键和鼠标全松开 */
  const releaseAll = useCallback(() => {
    pressed.current.clear();
    spacePanRef.current.reset();
    panDragRef.current = null;
    physicalCtrlRef.current = false;
    setSpaceHolding(false);
    imeCtrl.current.reset();
    setImeText("");
    if (imeInputRef.current) imeInputRef.current.value = "";
    if (screenId.current != null) send({ t: "input", ev: { k: "release_all" } });
  }, [send]);

  const mapKeyCode = useCallback((code: string) => {
    const remoteMac = deviceRef.current?.platform === "macos";
    if (translateRef.current || !swapRef.current || isMac === remoteMac) return code;
    const swap: Record<string, string> = { MetaLeft: "ControlLeft", MetaRight: "ControlRight", ControlLeft: "MetaLeft", ControlRight: "MetaRight" };
    return swap[code] ?? code;
  }, []);

  const autoGrabRef = useRef(false);
  useEffect(() => {
    if (fullscreen && prefs.grabOnFullscreen && phase.kind === "live" && control && !!started?.control) {
      autoGrabRef.current = true;
      setGrabEnabled(true);
    } else if (!fullscreen && autoGrabRef.current) {
      autoGrabRef.current = false;
      setGrabEnabled(false);
    }
  }, [fullscreen, prefs.grabOnFullscreen, phase.kind, control, started?.control]);

  const modalPaused = textOpen || paletteOpen || menuOpen;
  const wantGrab = active && !pip && phase.kind === "live" && control && !!started?.control && grabEnabled;
  useEffect(() => {
    onRawGrabChange(active && !pip && grabEnabled);
  }, [active, pip, grabEnabled, onRawGrabChange]);
  useEffect(() => {
    if (!active) return;
    if (isTauri()) {
      void api.screenSetKeyGrab(wantGrab, modalPaused).then(setGrabStatus).catch(() => {});
    }
    const kb = (navigator as Navigator & { keyboard?: { lock?: (keys?: string[]) => Promise<void>; unlock?: () => void } }).keyboard;
    if (kb) {
      if (fullscreen && wantGrab && !modalPaused) {
        try { void kb.lock?.(["Escape", "MetaLeft", "MetaRight", "AltLeft", "AltRight", "Tab"])?.catch(() => {}); } catch { /* 忽略不支持的宿主 */ }
      } else {
        try { kb.unlock?.(); } catch { /* 忽略 */ }
      }
    }
  }, [active, wantGrab, modalPaused, fullscreen]);

  useEffect(() => () => {
    onRawGrabChange(false);
    if (activeRef.current && isTauri()) void api.screenSetKeyGrab(false, false).catch(() => {});
    const kb = (navigator as Navigator & { keyboard?: { unlock?: () => void } }).keyboard;
    try { kb?.unlock?.(); } catch { /* 忽略 */ }
  }, [onRawGrabChange]);

  useEffect(() => {
    if (!isTauri() || !active) return;
    let alive = true;
    const unlisten = listen<KeyGrabEventPayload>("screen-grab-event", (event) => {
      if (!alive || !activeRef.current) return;
      const p = event.payload;
      if (p.kind === "escaped") {
        autoGrabRef.current = false;
        setGrabEnabled(false);
        setGrabStatus((s) => ({ ...s, active: false }));
        releaseAll();
        toast.notice(t("已释放系统键锁定，本地快捷键已恢复"));
        return;
      }
      if (!controlRef.current || screenId.current == null || modalOpenRef.current || pipBlockedRef.current) return;
      const mapped = mapKeyCode(p.code);
      if (p.down) {
        const ensureMod = (activeMod: boolean, leftRaw: string, rightRaw: string) => {
          if (!activeMod) return;
          const ml = mapKeyCode(leftRaw);
          const mr = mapKeyCode(rightRaw);
          if (mapped === ml || mapped === mr) return;
          if (!pressed.current.has(ml) && !pressed.current.has(mr)) {
            pressed.current.add(ml);
            send({ t: "input", ev: { k: "key", code: ml, down: true } });
          }
        };
        ensureMod(p.shift, "ShiftLeft", "ShiftRight");
        ensureMod(p.ctrl, "ControlLeft", "ControlRight");
        ensureMod(p.alt, "AltLeft", "AltRight");
        ensureMod(p.meta, "MetaLeft", "MetaRight");
        pressed.current.add(mapped);
        send({ t: "input", ev: { k: "key", code: mapped, down: true } });
      } else if (pressed.current.delete(mapped)) {
        send({ t: "input", ev: { k: "key", code: mapped, down: false } });
      }
    });
    return () => { alive = false; void unlisten.then((f) => f()); };
  }, [active, mapKeyCode, releaseAll, send]);

  // 回到远控窗口焦点时重新对齐锁定键状态
  useEffect(() => {
    if (!active) return;
    const onFocus = () => {
      if (phase.kind === "live" && controlRef.current && !pipBlockedRef.current) {
        void syncLocalLocks();
        if (!modalOpenRef.current) requestAnimationFrame(focusRemoteInput);
      }
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [active, phase.kind, syncLocalLocks, focusRemoteInput]);

  // 点击外部关闭“快捷键与输入”弹出面板
  useEffect(() => {
    if (!active || !menuOpen) return;
    const onDown = (e: PointerEvent) => {
      if (popoverRef.current && !popoverRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    window.addEventListener("pointerdown", onDown, true);
    return () => window.removeEventListener("pointerdown", onDown, true);
  }, [active, menuOpen]);

  const toggleRef = useRef<() => Promise<void>>(async () => {});
  // 键盘：支持指令面板热键、全屏热键、空格拖动画布、内嵌 IME 组字透传与物理按键发送
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent, down: boolean) => {
      if (pipBlockedRef.current) return;
      if (canSwitchHubTabs && !grabEnabled && e.ctrlKey && e.code === "Tab" && !e.metaKey && !e.altKey) {
        return;
      }
      if (e.code === "ControlLeft" || e.code === "ControlRight") {
        physicalCtrlRef.current = down;
      }
      if (!e.code || e.code === "Unidentified") return;
      // 快捷指令面板：Cmd/Ctrl + Shift + K
      if (!pip && down && !e.repeat && (isMac ? e.metaKey : e.ctrlKey) && e.shiftKey && e.code === "KeyK") {
        e.preventDefault();
        e.stopPropagation();
        setMenuOpen(false);
        setPaletteOpen((v) => !v);
        setPaletteQuery("");
        setPaletteIndex(0);
        return;
      }
      // 进出全屏的快捷键本机自己处理，不发给对方：macOS ⌃⌘F，别的系统 F11
      if (!pip && (isMac ? e.code === "KeyF" && e.metaKey && e.ctrlKey : e.code === "F11")) {
        e.preventDefault();
        e.stopPropagation();
        if (down && !e.repeat) void toggleRef.current();
        return;
      }
      if (down && modalOpenRef.current) {
        if (e.code === "Escape" && menuOpen) {
          e.preventDefault();
          e.stopPropagation();
          setMenuOpen(false);
          requestAnimationFrame(focusRemoteInput);
        }
        return;
      }
      const code = mapKeyCode(e.code);
      if (down) {
        if (!controlRef.current || !isInputFocused()) return;
        const imePassthrough = imeCtrl.current.shouldLetImeHandleKeyDown(
          { key: e.key, code: e.code, keyCode: e.keyCode, isComposing: e.isComposing, ctrlKey: e.ctrlKey, metaKey: e.metaKey, altKey: e.altKey },
          canExtraInputRef.current && prefsRef.current.inlineIme,
        );
        if (imePassthrough) return;
        const sp = spacePanRef.current.onKeyDown(e.code, {
          scrollable: contentRectRef.current.scrollable && !lockedRef.current,
          repeat: e.repeat,
          hasModifiers: e.ctrlKey || e.altKey || e.metaKey,
        });
        setSpaceHolding(spacePanRef.current.isHolding);
        if (sp.kind === "consume") {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        if (sp.kind === "flush_down_then_pass") {
          pressed.current.add("Space");
          send({ t: "input", ev: { k: "key", code: "Space", down: true } });
        }
        pressed.current.add(code);
        // 粘贴键（Ctrl/⌘+V、Shift+Insert）：马上看一眼本机剪贴板，刚复制的先过去，对方读到的就是它
        if (clipboardRef.current && (e.code === "KeyV" || e.code === "Insert")) syncClipboard.current = true;
      } else {
        const sp = spacePanRef.current.onKeyUp(e.code);
        setSpaceHolding(spacePanRef.current.isHolding);
        if (sp.kind === "consume") {
          e.preventDefault();
          e.stopPropagation();
          return;
        }
        if (sp.kind === "tap_space") {
          e.preventDefault();
          e.stopPropagation();
          if (controlRef.current && isInputFocused()) {
            send({ t: "input", ev: { k: "key", code: "Space", down: true } });
            send({ t: "input", ev: { k: "key", code: "Space", down: false } });
          }
          return;
        }
        // 抬起只要按下时发过就一定发，焦点挪走了也发，免得对面一直按着
        if (!pressed.current.delete(code)) return;
        // macOS 上按着 ⌘ 时其它键抬起收不到：松开 ⌘ 时把一起按着的键都松开
        if (e.code === "MetaLeft" || e.code === "MetaRight") {
          for (const other of [...pressed.current]) {
            if (!/^(Shift|Control|Alt|Meta)/.test(other)) {
              pressed.current.delete(other);
              send({ t: "input", ev: { k: "key", code: other, down: false } });
            }
          }
        }
      }
      e.preventDefault();
      e.stopPropagation();
      send({ t: "input", ev: { k: "key", code, down } });
    };
    const kd = (e: KeyboardEvent) => onKey(e, true);
    const ku = (e: KeyboardEvent) => onKey(e, false);
    window.addEventListener("keydown", kd, true);
    window.addEventListener("keyup", ku, true);
    window.addEventListener("blur", releaseAll);
    const canvas = canvasRef.current;
    const ime = imeInputRef.current;
    canvas?.addEventListener("blur", releaseAll);
    ime?.addEventListener("blur", releaseAll);
    return () => {
      window.removeEventListener("keydown", kd, true);
      window.removeEventListener("keyup", ku, true);
      window.removeEventListener("blur", releaseAll);
      canvas?.removeEventListener("blur", releaseAll);
      ime?.removeEventListener("blur", releaseAll);
    };
  }, [active, pip, canSwitchHubTabs, grabEnabled, device, send, releaseAll, mapKeyCode, isInputFocused, focusRemoteInput, menuOpen]);

  // 切换分页或锁进画中画只看时立刻松开本端状态
  useEffect(() => {
    if (!active || (pip && pipViewOnly)) {
      releaseAll();
      setMenuOpen(false);
      setPaletteOpen(false);
      setTextOpen(false);
    }
  }, [active, pip, pipViewOnly, releaseAll]);

  // 仅激活分页保持声音播放，后台分页自动静音；卸载时销毁播放器
  useEffect(() => {
    player.current?.setMuted(!active || !audioOn);
    if (active && audioOn) player.current?.resume();
  }, [active, audioOn]);

  useEffect(() => {
    if (screenId.current != null && started?.clipboard) {
      void api.screenSetClipboard(screenId.current, active && shareClipboard && control && !!started.control).catch(() => {});
    }
  }, [active, shareClipboard, control, started]);

  // 浏览器要用户点过、按过键才让出声：窗口里随便点一下就开
  useEffect(() => {
    if (!active) return;
    const wake = () => player.current?.resume();
    window.addEventListener("pointerdown", wake, true);
    window.addEventListener("keydown", wake, true);
    return () => {
      window.removeEventListener("pointerdown", wake, true);
      window.removeEventListener("keydown", wake, true);
    };
  }, [active]);

  useEffect(() => () => {
    stopMic();
    player.current?.close();
    player.current = null;
  }, [stopMic]);
  const toggleAudio = () => {
    const on = !audioOn;
    setAudioOn(on);
    try { localStorage.setItem(AUDIO_KEY, on ? "on" : "off"); } catch { /* 存不了就只管这次 */ }
    player.current?.setMuted(!on);
    if (on) player.current?.resume();
    if (screenId.current != null) void api.screenSetAudio(screenId.current, on).catch(() => {});
  };
  const toggleMic = async () => {
    const sid = screenId.current;
    if (sid == null || micBusy || !started?.mic_token) return;
    if (!started.mic_driver_ready) {
      toast.notice(t("被控端未检测到虚拟麦克风驱动（推荐在被控端安装 VB-Audio Virtual Cable 后于「设置 → 远程画面」选择 CABLE Input）。"));
    }
    if (micOnRef.current) {
      stopMic();
      await api.screenSetMic(sid, false).catch(() => {});
      return;
    }
    setMicBusy(true);
    let remoteEnabled = false;
    try {
      await api.screenSetMic(sid, true);
      remoteEnabled = true;
      const capturer = await MicCapturer.start((pcm) => {
        const curId = screenId.current;
        if (curId != null && micOnRef.current) {
          void api.screenPushMicPcm(curId, pcm).catch(() => {});
        }
      });
      if (screenId.current !== sid) {
        capturer.stop();
        await api.screenSetMic(sid, false).catch(() => {});
        return;
      }
      micCapturer.current = capturer;
      micOnRef.current = true;
      setMicOn(true);
    } catch (e) {
      if (remoteEnabled) {
        await api.screenSetMic(sid, false).catch(() => {});
      }
      stopMic();
      toast.error(String(e));
    } finally {
      setMicBusy(false);
    }
  };
  const hasAudio = !!started?.audio_token;

  const toggleShareClipboard = () => {
    const on = !shareClipboard;
    setShareClipboard(on);
    try { localStorage.setItem(CLIPBOARD_KEY, on ? "on" : "off"); } catch { /* 存不了就只管这次 */ }
    if (screenId.current != null) void api.screenSetClipboard(screenId.current, on).catch(() => {});
  };

  // 切到“只看”：按着的键和鼠标全松开
  useEffect(() => {
    if (!control) releaseAll();
  }, [control, releaseAll]);

  // ---------------------------------------------------------------- 锁定鼠标、送文字、拖文件

  // 锁定鼠标：系统按 Esc 解锁，这里跟着系统的状态走
  useEffect(() => {
    if (!active) return;
    const onChange = () => setLocked(!!canvasRef.current && document.pointerLockElement === canvasRef.current);
    const onError = () => toast.error(t("这个窗口锁定不了鼠标"));
    document.addEventListener("pointerlockchange", onChange);
    document.addEventListener("pointerlockerror", onError);
    return () => {
      document.removeEventListener("pointerlockchange", onChange);
      document.removeEventListener("pointerlockerror", onError);
    };
  }, [active]);
  // 不能操作了（切到只看、对方断了、切换分页）就解锁
  useEffect(() => {
    if ((!canExtraInput || !active || pip) && document.pointerLockElement === canvasRef.current) {
      document.exitPointerLock();
    }
  }, [canExtraInput, active, pip]);
  const toggleLock = () => {
    if (locked) { document.exitPointerLock(); return; }
    const canvas = canvasRef.current;
    if (!canvas) return;
    canvas.focus();
    try {
      const r = canvas.requestPointerLock() as unknown;
      if (r instanceof Promise) r.then(() => toast.notice(t("鼠标锁定在画面里了，按 Esc 退出"))).catch(() => toast.error(t("这个窗口锁定不了鼠标")));
      else toast.notice(t("鼠标锁定在画面里了，按 Esc 退出"));
    } catch {
      toast.error(t("这个窗口锁定不了鼠标"));
    }
  };

  const sendText = () => {
    const text = textValue;
    if (!text || !canExtraInput) return;
    send({ t: "input", ev: { k: "text", text } });
    setTextValue("");
    setTextOpen(false);
    requestAnimationFrame(focusRemoteInput);
  };
  // 拖文件进画面窗口：左侧进收件夹，右侧尝试直达对方焦点文件夹/桌面并写入剪贴板
  const connIdRef = useRef(connId);
  connIdRef.current = connId;
  useEffect(() => {
    if (!isTauri() || !active) {
      setDropZone(null);
      return;
    }
    let unlisten: (() => void) | undefined;
    let unlistenClip: (() => void) | undefined;
    let disposed = false;
    const timers: number[] = [];
    void getCurrentWebview().onDragDropEvent(async (event) => {
      if (!activeRef.current) return;
      const e = event.payload;
      const target = deviceRef.current;
      if (e.type === "leave") return setDropZone(null);
      const zone = pickScreenDropZone(e.position?.x, window.innerWidth, window.devicePixelRatio);
      if (e.type === "enter" || e.type === "over") return setDropZone(target ? zone : null);
      setDropZone(null);
      if (!target || !e.paths.length) return;
      try {
        const res = await api.screenDropFiles(target.endpointId, connIdRef.current, e.paths, zone);
        if (res.mode === "focus") {
          toast.notice(
            res.source === "explorer"
              ? t("正在发往 {{name}} 的焦点文件夹…", { name: target.name })
              : res.source === "desktop"
                ? t("正在发往 {{name}} 的桌面…", { name: target.name })
                : t("正在发往 {{name}} 的收件夹…", { name: target.name }),
          );
        } else {
          toast.notice(t("正在发给 {{name}}…", { name: target.name }));
        }
        const id = res.transfer_id;
        // 发完了报一声：左区直接报保存位置，右区等待对方剪贴板写入回执
        const check = window.setInterval(() => {
          void api.transfers().then((list) => {
            const x = list.find((tr) => tr.id === id);
            if (!x || x.finished_at == null) return;
            window.clearInterval(check);
            if (x.state === "done") {
              if (res.mode !== "focus") {
                toast.success(t("已发到 {{name}}：{{path}}", { name: target.name, path: x.paths.length > 1 ? (x.dir ?? x.paths[0]) : (x.paths[0] ?? x.dir ?? "") }));
              }
            } else {
              toast.error(t("没发成：{{error}}", { error: x.error ?? x.state }));
            }
          }).catch(() => {});
        }, 1000);
        timers.push(check);
      } catch (error) {
        toast.error(t("发不了：{{error}}", { error: String(error) }));
      }
    }).then((u) => { if (disposed) u(); else unlisten = u; }).catch(() => {});
    void listen<ScreenDropClipboardEvent>("screen-drop-clipboard", (ev) => {
      const p = ev.payload;
      const target = deviceRef.current;
      if (!target) return;
      if (connIdRef.current != null && p.conn_id !== connIdRef.current) return;
      if (p.ok) {
        toast.success(
          p.source === "explorer"
            ? t("已放入 {{name}} 的焦点文件夹并写入剪贴板，可直接 Ctrl+V", { name: target.name })
            : p.source === "desktop"
              ? t("已放入 {{name}} 的桌面并写入剪贴板，可直接 Ctrl+V", { name: target.name })
              : t("已放入 {{name}} 的收件夹并写入剪贴板，可直接 Ctrl+V", { name: target.name }),
        );
      } else {
        toast.success(t("已放入 {{name}}：{{path}}", { name: target.name, path: p.target }));
      }
    }).then((u) => { if (disposed) u(); else unlistenClip = u; }).catch(() => {});
    return () => { disposed = true; unlisten?.(); unlistenClip?.(); timers.forEach((x) => window.clearInterval(x)); };
  }, [active]);

  // ---------------------------------------------------------------- 工具栏

  const changeQuality = (q: ScreenQuality) => {
    setQuality(q);
    qualityRef.current = q;
    updatePrefs({ quality: q });
    if (screenId.current != null) send({ t: "set_quality", quality: q });
  };
  const changeDisplay = (d: ScreenDisplay) => {
    if (d.id === display) return;
    setDisplay(d.id);
    displayRef.current = d.id;
    if (!deviceRef.current?.display) {
      updatePrefs({ lastDisplay: d.id });
    }
    if (screenId.current != null) send({ t: "switch", display: d.id });
  };
  // 换分辨率、建删虚拟屏：发出去以后等对方回新的屏幕列表，期间菜单点不了
  const displayAction = (msg: ScreenViewerMsg) => {
    if (screenId.current == null) return;
    setDisplayBusy(true);
    send(msg);
  };
  const toggleFullscreen = onToggleFullscreen;
  const revealToolbar = onRevealToolbar;
  toggleRef.current = onToggleFullscreen;
  const reconnect = () => {
    manualEndedRef.current = false;
    reconnectAttemptRef.current = 0;
    if (phaseRef.current.kind === "reconnecting") {
      runReconnectStepRef.current(true);
    } else {
      setAttempt((n) => n + 1);
    }
  };

  const platformsDiffer = !!device?.platform && (device.platform === "macos") !== isMac;
  const live = phase.kind === "live";
  const canControl = !!started?.control;
  const vddResizeTimer = useRef<number | null>(null);
  const lastVddSig = useRef<string>("");
  useEffect(() => {
    if (vddResizeTimer.current != null) {
      window.clearTimeout(vddResizeTimer.current);
      vddResizeTimer.current = null;
    }
    if (!live || !canControl || !started?.vdd_dynamic_match || !prefs.vddAutoMatch) {
      lastVddSig.current = "";
      return;
    }
    if (stageSize.width <= 0 || stageSize.height <= 0 || screenId.current == null) return;
    const w = Math.max(640, Math.round(stageSize.width * dpr));
    const h = Math.max(480, Math.round(stageSize.height * dpr));
    const scale = Math.round(dpr * 100);
    const sig = `${w}x${h}@${scale}:${prefs.vddPausePhysical ? 1 : 0}`;
    if (sig === lastVddSig.current) return;
    vddResizeTimer.current = window.setTimeout(() => {
      vddResizeTimer.current = null;
      void displayRefreshHz().then((refreshHz) => {
        if (screenId.current == null || !prefsRef.current.vddAutoMatch) return;
        lastVddSig.current = sig;
        send({
          t: "match_virtual_display",
          req: {
            width: w,
            height: h,
            scale_percent: scale,
            refresh_hz: refreshHz || 60,
            pause_physical: prefsRef.current.vddPausePhysical,
          },
        });
      });
    }, 500);
    return () => {
      if (vddResizeTimer.current != null) {
        window.clearTimeout(vddResizeTimer.current);
        vddResizeTimer.current = null;
      }
    };
  }, [live, canControl, started?.vdd_dynamic_match, prefs.vddAutoMatch, prefs.vddPausePhysical, stageSize.width, stageSize.height, dpr, send]);
  const toggleVddAutoMatch = (on: boolean) => {
    updatePrefs({ vddAutoMatch: on });
    if (screenId.current != null && started?.vdd_dynamic_match && !on) {
      send({ t: "disable_matched_virtual_display" });
    }
  };
  const toggleVddPausePhysical = (on: boolean) => {
    updatePrefs({ vddPausePhysical: on });
  };
  const latency = stats?.encodeMs != null && path?.rtt_ms != null && decodeShown != null ? stats.encodeMs + path.rtt_ms / 2 + decodeShown : null;
  const platformShortcuts = useMemo(() => shortcutsForPlatform(device?.platform), [device?.platform]);

  const paletteItems = useMemo(() => {
    type Entry = PaletteItem & { run: () => void };
    const entries: Entry[] = platformShortcuts.map((s) => ({
      id: `sc:${s.id}`,
      group: "shortcut",
      label: shortcutLabel(s),
      shortcut: s.keys,
      description: shortcutNote(s),
      keywords: s.keywords,
      run: () => sendChord(s.codes),
    }));
    entries.push({
      id: "act:viewport",
      group: "action",
      label: viewport.mode === "native" || viewport.zoom > 1.02 ? t("恢复适应窗口大小") : t("切换到 1:1 原始像素"),
      description: t("高清屏逐像素显示，支持按住空格拖动或贴近边缘平移"),
      keywords: "1:1 zoom native fit 缩放 像素",
      run: toggleViewportMode,
    });
    if (canControl && control && grabStatus.supported) {
      entries.push({
        id: "act:grab",
        group: "action",
        label: grabEnabled ? t("释放系统键锁定") : t("锁定系统快捷键"),
        shortcut: "Ctrl×2 / Ctrl+Alt+Shift+E",
        description: t("接管 Alt+Tab / Win / ⌘+Tab 等系统保留热键"),
        keywords: "grab lock key 系统键 接管 逃生",
        run: () => { autoGrabRef.current = false; setGrabEnabled((v) => !v); },
      });
    }
    entries.push({
      id: "act:pip",
      group: "action",
      label: pip ? t("退出画中画小窗") : t("画中画小窗"),
      keywords: "pip picture in picture 画中画 置顶 小窗",
      run: () => { if (pip) onExitPip(); else onEnterPip(); },
    });
    entries.push({
      id: "act:fullscreen",
      group: "action",
      label: fullscreen ? t("退出全屏") : t("全屏"),
      shortcut: isMac ? "⌃⌘F" : "F11",
      keywords: "fullscreen 全屏",
      run: () => { void toggleFullscreen(); },
    });
    if (canControl && control) {
      entries.push({
        id: "act:sync-locks",
        group: "action",
        label: t("同步锁定键（Caps / Num / Scroll）"),
        keywords: "capslock numlock scrolllock 锁定键 大写",
        run: () => { void syncLocalLocks(); },
      });
    }
    if (canExtraInput) {
      entries.push({
        id: "act:send-text",
        group: "action",
        label: t("送文字输入框"),
        keywords: "text ime 文字 输入法",
        run: () => setTextOpen(true),
      });
    }
    if (canControl && started?.privacy) {
      entries.push({
        id: "act:privacy",
        group: "action",
        label: privacy ? t("撤掉隐私屏") : t("开启隐私屏"),
        keywords: "privacy blackout 隐私屏",
        run: () => {
          const on = !privacy;
          privacyWant.current = on;
          setPrivacyBusy(true);
          send({ t: "privacy", on });
        },
      });
    }
    if (started && started.displays.length > 1) {
      entries.push({
        id: "act:expand-displays",
        group: "action",
        label: t("在独立窗口展开全部屏幕"),
        keywords: "display monitor multi 多屏 分屏 独立窗口",
        run: expandAllDisplays,
      });
    }
    entries.push({
      id: "act:wheel-reset",
      group: "action",
      label: t("重置滚轮倍速与滚动方向"),
      keywords: "scroll wheel natural 自然滚动 滚轮",
      run: () => updatePrefs({ wheelSpeed: 1, naturalScrollInvert: false }),
    });
    return entries;
  }, [platformShortcuts, viewport.mode, viewport.zoom, toggleViewportMode, canControl, control, grabStatus.supported, grabEnabled, pip, onEnterPip, onExitPip, fullscreen, toggleFullscreen, syncLocalLocks, canExtraInput, started, privacy, send, expandAllDisplays, updatePrefs]);

  const filteredPalette = useMemo(() => filterPaletteCommands(paletteItems, paletteQuery), [paletteItems, paletteQuery]);
  const safePaletteIndex = filteredPalette.length === 0 ? 0 : Math.min(paletteIndex, filteredPalette.length - 1);

  const canvasStyle: React.CSSProperties =
    frameSize.width > 0 && stageSize.width > 0
      ? {
          left: `${contentRect.left}px`,
          top: `${contentRect.top}px`,
          width: `${contentRect.width}px`,
          height: `${contentRect.height}px`,
        }
      : { inset: 0, width: "100%", height: "100%", objectFit: "contain" };

  const imePillPos = useMemo(() => {
    if (!imeText) return null;
    if (remoteCursor?.visible && frameSize.width > 0 && stageSize.width > 0) {
      const pt = remoteToStage(remoteCursor.x, remoteCursor.y, contentRect);
      return {
        left: Math.min(Math.max(12, pt.left + 12), Math.max(12, stageSize.width - 260)),
        top: Math.min(Math.max(12, pt.top + 22), Math.max(12, stageSize.height - 54)),
      };
    }
    return null;
  }, [imeText, remoteCursor, frameSize.width, stageSize.width, stageSize.height, contentRect]);

  const handleImeCommit = (commit: string | null, clearInput: boolean) => {
    if (clearInput && imeInputRef.current) imeInputRef.current.value = "";
    if (commit && canExtraInput) {
      send({ t: "input", ev: { k: "text", text: commit } });
    }
  };

  return (
    <>
      {!pip && (
      <div ref={toolbarRef} className={`screen-toolbar${nativeMac ? " titlebar-macos" : ""}${nativeWindows ? " titlebar-windows" : ""}`}
        data-tauri-drag-region={fullscreen ? undefined : true}
        onPointerEnter={() => { if (fullscreen) onCancelHide(); }}
        onPointerLeave={() => { if (fullscreen) onScheduleHide(600); }}>
        <div className="screen-toolbar-title" data-tauri-drag-region={fullscreen ? undefined : true}>
          <Monitor />
          <span className="truncate">{device?.displayName ? `${device.name} · ${device.displayName}` : (device?.name ?? "")}</span>
        </div>
        {live && canControl && control && (grabStatus.supported || grabStatus.degraded_reason === "accessibility_required") && (
          grabStatus.degraded_reason === "accessibility_required" ? (
            <button type="button" className="screen-grab-pill is-warn"
              title={t("未授予辅助功能权限，系统热键由本机处理。点击打开系统设置授权后重试")}
              onClick={() => void api.screenOpenPermissionSettings(false).catch(() => {})}>
              <TriangleAlert />
              <span>{t("辅助功能未授权")}</span>
            </button>
          ) : (
            <button type="button" className={`screen-grab-pill${grabStatus.active ? " is-active" : ""}`}
              title={grabStatus.active
                ? t("系统键已锁定（Alt+Tab / Win / ⌘+Tab 将发往远端）。双击右 Ctrl 或长按 Ctrl+Alt+Shift+E 可随时释放")
                : t("锁定系统快捷键（让 Alt+Tab / Win / ⌘+Tab / Ctrl+方向 直接发往远端）")}
              onClick={() => {
                autoGrabRef.current = false;
                setGrabEnabled((v) => !v);
                requestAnimationFrame(focusRemoteInput);
              }}>
              {grabStatus.active ? <Lock /> : <Unlock />}
              <span>{grabStatus.active ? t("系统键已锁定") : t("锁定系统键")}</span>
            </button>
          )
        )}
        {live && recv && !paused && (
          <span className="screen-stats" title={t("每秒收到的帧数 · 画面实际传输速率")}>
            {t("{{fps}} 帧/秒", { fps: recv.fps })} · {formatMbps(recv.mbps)}
          </span>
        )}
        {connId != null && info && (
          <ConnectionCard connId={connId} info={info} path={path ?? undefined} placement="bottom end" className="screen-path-button"
            extra={live ? (
              <Section>
                <Row
                  label={t("画面")}
                  value={paused === "relay"
                    ? t("已暂停（连接走中继）")
                    : paused
                      ? t("正在找直连线路")
                      : decode
                        ? `${decode.width} × ${decode.height}${stats?.scalePercent != null && stats.scalePercent < 100 ? ` · ${t("弱网缩放 {{pct}}%", { pct: stats.scalePercent })}` : ""}`
                        : t("统计中…")}
                />
                <Row label={t("帧率")} value={recv && !paused ? t("{{fps}} 帧/秒", { fps: recv.fps }) : "—"} hint={t("本机每秒收到的画面帧数。对方画面不动时会发得少")} />
                {stats?.target ? <Row label={t("帧率上限")} value={t("{{fps}} 帧/秒", { fps: stats.target })} hint={t("按两边屏幕的刷新率定，取小的那个；流畅档固定 30")} /> : null}
                <Row label={t("传输速率")} value={recv && !paused ? formatMbps(recv.mbps) : "—"} hint={t("画面每秒实际传过来的数据量")} />
                <Row label={t("码率上限")} value={stats && !paused ? `${(stats.bitrate / 1e6).toFixed(1)} Mbps` : "—"} hint={t("对方编码器最多用到的码率，网络差时会自动往下降；画面变化少时实际用不到这么多")} />
                <Row label={t("编码")} value={decode ? `${codecName(decode.codec)} · ${decode.codec}` : "—"} mono />
                <Row label={t("色彩")} value={!decode ? "—" : !decode.chroma444 ? "4:2:0" : is420Format(decode.format ?? null) ? t("4:2:0（本机解码器把 4:4:4 降成了 4:2:0）") : "4:4:4"}
                  hint={t("4:4:4 是每个像素都有自己的颜色，彩色小字、细线清楚；4:2:0 是四个像素共用一份颜色。两边显卡都支持 H.265 的 4:4:4 时才有，不支持就是 4:2:0")} />
                <Row label={t("解码")} value={decode ? (decode.hardware && !hwNote ? t("显卡硬件解码") : t("系统解码")) : "—"} />
                <Row label={t("对方编码")} value={stats?.encoder ? `${stats.encoder.name} · ${stats.encoder.hardware ? t("硬件") : t("软件")}` : "—"}
                  hint={t("对方用哪个编码器压画面。软件编码会卡、很费对方的 CPU，一般是对方显卡驱动有问题")} />
                <Row label={t("延迟（估计）")} value={latency != null ? t("约 {{ms}} 毫秒", { ms: Math.round(latency) }) : "—"}
                  hint={latency != null ? t("对方编码 {{e}} 毫秒 + 网络单程约 {{n}} 毫秒 + 本机解码显示 {{d}} 毫秒。不算对方屏幕刷新、抓屏和本机屏幕刷新的时间", { e: stats!.encodeMs!.toFixed(1), n: Math.round(path!.rtt_ms! / 2), d: decodeShown!.toFixed(1) }) : t("对方是老版本，或者还在统计")} />
                <Row label={t("声音")} value={!hasAudio ? t("对方不能传声音") : audioOn ? t("Opus 48 kHz 立体声") : t("已静音")}
                  hint={t("对方电脑正在放的声音。静音时对方不录，不占带宽；对方是老版本或者系统不支持时没有声音")} />
                <Row label={t("首帧")} value={firstFrameMs != null ? t("{{ms}} 毫秒", { ms: firstFrameMs }) : "—"} hint={t("对方同意以后，过了多久画面出来")} />
              </Section>
            ) : undefined} />
        )}
        {live && started && canControl && (started.display_modes || started.virtual_displays || started.vdd_dynamic_match) && (
          <DisplayMenu started={started} display={display} busy={displayBusy}
            vddAutoMatch={prefs.vddAutoMatch}
            vddPausePhysical={prefs.vddPausePhysical}
            onSwitch={changeDisplay}
            onMode={(d, mode) => displayAction({ t: "set_mode", display: d.id, mode })}
            onAdd={(mode) => displayAction({ t: "add_virtual", mode })}
            onRemove={(d) => displayAction({ t: "remove_virtual", display: d.id })}
            onOpenNewWindow={openDisplayWindow}
            onExpandAll={expandAllDisplays}
            onToggleVddAutoMatch={toggleVddAutoMatch}
            onToggleVddPausePhysical={toggleVddPausePhysical} />
        )}
        {live && started && !(canControl && (started.display_modes || started.virtual_displays || started.vdd_dynamic_match)) && started.displays.length > 1 && (
          <>
            <div className="screen-segment" role="group" aria-label={t("屏幕")}>
              {started.displays.map((d) => (
                <button key={d.id} type="button" data-active={d.id === display ? "" : undefined} onClick={() => changeDisplay(d)}
                  title={`${d.name} · ${d.width}×${d.height}`}>{d.name}</button>
              ))}
            </div>
            <Button variant="ghost" size="icon-sm" className="screen-tool"
              title={t("在独立窗口展开全部屏幕")} aria-label={t("在独立窗口展开全部屏幕")}
              onPress={expandAllDisplays}>
              <AppWindow />
            </Button>
          </>
        )}
        {live && (
          <div className="screen-segment" role="group" aria-label={t("画质")}>
            {([["sharp", t("清晰")], ["balanced", t("均衡")], ["smooth", t("流畅")]] as const).map(([q, label]) => (
              <button key={q} type="button" data-active={quality === q ? "" : undefined} onClick={() => changeQuality(q)}>{label}</button>
            ))}
          </div>
        )}
        {live && (
          <Button variant="ghost" size="icon-sm" className="screen-tool screen-zoom-btn"
            data-active={viewport.mode === "native" || viewport.zoom > 1.02 ? "" : undefined}
            title={viewport.mode === "native" || viewport.zoom > 1.02
              ? t("点击恢复适应窗口（当前可按住空格拖动或贴近边缘平移）")
              : t("切换到 1:1 原始像素（支持触控板双指捏合放大）")}
            aria-label={t("缩放视图")}
            onPress={toggleViewportMode}>
            <span className="screen-zoom-label">
              {viewport.mode === "native" ? "1:1" : viewport.zoom > 1.02 ? `${Math.round(viewport.zoom * 100)}%` : t("适应")}
            </span>
          </Button>
        )}
        {live && (
          <Button variant="ghost" size="icon-sm" className="screen-tool"
            disabled={!canControl}
            title={!canControl ? (started?.control_note ?? t("对方只允许查看")) : control ? t("正在操作对方电脑，点一下改成只看") : t("只看不操作，点一下开始操作")}
            aria-label={control ? t("操作") : t("只看")}
            onPress={() => setControl((c) => !c)}>
            {control && canControl ? <MousePointerClick /> : <MousePointer2 />}
          </Button>
        )}
        {device && (
          <div ref={popoverRef} className="screen-popover-wrap">
            <Button variant="ghost" size="icon-sm" className="screen-tool" data-active={menuOpen ? "" : undefined}
              title={t("画质、快捷键与重连设置")}
              aria-label={t("画质、快捷键与重连设置")}
              onPress={() => setMenuOpen((v) => !v)}>
              <SlidersHorizontal />
            </Button>
            {menuOpen && (
              <div className="screen-menu-popover" role="dialog" aria-label={t("画质、快捷键与重连设置")}>
                {live && canControl && control && (
                  <>
                    <div className="screen-menu-head">
                      <span>{t("快捷键与输入")}</span>
                      <button type="button" className="screen-menu-palette-btn" onClick={() => { setMenuOpen(false); setPaletteOpen(true); setPaletteQuery(""); setPaletteIndex(0); }}>
                        <Command />
                        <span>{t("指令面板")}</span>
                        <kbd>{isMac ? "⌘⇧K" : "Ctrl+⇧K"}</kbd>
                      </button>
                    </div>
                    <div className="screen-menu-section">
                      <div className="screen-menu-section-title">{t("发送系统快捷键")}</div>
                      <div className="screen-shortcut-grid">
                        {platformShortcuts.slice(0, 12).map((s) => (
                          <button key={s.id} type="button" className="screen-shortcut-item" title={shortcutNote(s)}
                            onClick={() => { sendChord(s.codes); setMenuOpen(false); requestAnimationFrame(focusRemoteInput); }}>
                            <span className="truncate">{shortcutLabel(s)}</span>
                            <kbd>{s.keys}</kbd>
                          </button>
                        ))}
                      </div>
                    </div>
                    <div className="screen-menu-section">
                      <div className="screen-menu-section-title">{t("快捷键场景档位")}</div>
                      <div className="screen-profile-row" role="group" aria-label={t("快捷键场景档位")}>
                        {([
                          ["auto", t("自动")],
                          ["general", t("通用")],
                          ["terminal", t("终端")],
                          ["ide", "IDE"],
                          ["raw", t("原样")],
                        ] as [ScreenKeyProfile, string][]).map(([p, label]) => (
                          <button key={p} type="button" className="screen-profile-btn"
                            data-active={prefs.keyProfile === p ? "" : undefined}
                            onClick={() => updatePrefs({ keyProfile: p })}>
                            {label}
                          </button>
                        ))}
                      </div>
                    </div>
                    <div className="screen-menu-section">
                      <div className="screen-menu-section-title">{t("交互偏好（按设备记忆）")}</div>
                      <label className="screen-menu-toggle">
                        <input type="checkbox" checked={prefs.altShortcuts}
                          onChange={(e) => updatePrefs({ altShortcuts: e.target.checked })} />
                        <span>{t("防抢键替代映射（Win/⌘+CapsLock、Ctrl+\\）")}</span>
                      </label>
                      <label className="screen-menu-toggle">
                        <input type="checkbox" checked={prefs.naturalScrollInvert}
                          onChange={(e) => updatePrefs({ naturalScrollInvert: e.target.checked })} />
                        <span>{t("反转滚轮方向（自然滚动互换）")}</span>
                      </label>
                      <label className="screen-menu-toggle">
                        <input type="checkbox" checked={prefs.inlineIme}
                          onChange={(e) => updatePrefs({ inlineIme: e.target.checked })} />
                        <span>{t("随打随出透明内嵌输入法")}</span>
                      </label>
                      <label className="screen-menu-toggle">
                        <input type="checkbox" checked={prefs.grabOnFullscreen}
                          onChange={(e) => updatePrefs({ grabOnFullscreen: e.target.checked })} />
                        <span>{t("全屏时自动锁定系统快捷键")}</span>
                      </label>
                      <label className="screen-menu-toggle">
                        <input type="checkbox" checked={prefs.edgePanInNativeZoom}
                          onChange={(e) => updatePrefs({ edgePanInNativeZoom: e.target.checked })} />
                        <span>{t("1:1 放大时允许鼠标贴边平移")}</span>
                      </label>
                      <div className="screen-speed-row">
                        <span>{t("滚轮速度")}</span>
                        <div className="screen-speed-ctrl">
                          <button type="button" onClick={() => updatePrefs({ wheelSpeed: prefs.wheelSpeed - 0.25 })}>−</button>
                          <span>{prefs.wheelSpeed.toFixed(2)}×</span>
                          <button type="button" onClick={() => updatePrefs({ wheelSpeed: prefs.wheelSpeed + 0.25 })}>+</button>
                        </div>
                      </div>
                    </div>
                  </>
                )}
                <div className="screen-menu-section">
                  <div className="screen-menu-section-title">{t("画质与连接韧性（按设备记忆）")}</div>
                  <label className="screen-menu-toggle">
                    <input type="checkbox" checked={prefs.stillCrispRefresh}
                      onChange={(e) => updatePrefs({ stillCrispRefresh: e.target.checked })} />
                    <span>{t("画面静止自动补清晰（400ms 无变化重编高画质关键帧）")}</span>
                  </label>
                  <label className="screen-menu-toggle">
                    <input type="checkbox" checked={prefs.adaptiveResolution}
                      onChange={(e) => updatePrefs({ adaptiveResolution: e.target.checked })} />
                    <span>{t("弱网自适应降分辨率（拥塞时自动降长边，恢复后回升）")}</span>
                  </label>
                  <label className="screen-menu-toggle">
                    <input type="checkbox" checked={prefs.seamlessReconnect}
                      onChange={(e) => updatePrefs({ seamlessReconnect: e.target.checked })} />
                    <span>{t("短断线定格最后一帧并无感重连")}</span>
                  </label>
                </div>
              </div>
            )}
          </div>
        )}
        {live && canControl && control && remoteLocks?.caps != null && (
          <button type="button" className={`screen-caps-pill${remoteLocks.caps ? " is-on" : ""}`}
            title={t("远端 CapsLock：{{caps}}{{num}}{{scroll}}（点击切换远端大写锁定）", {
              caps: remoteLocks.caps ? "ON" : "OFF",
              num: remoteLocks.num == null ? "" : ` · Num ${remoteLocks.num ? "ON" : "OFF"}`,
              scroll: remoteLocks.scroll == null ? "" : ` · Scroll ${remoteLocks.scroll ? "ON" : "OFF"}`,
            })}
            onClick={() => { void syncLocalLocks(!remoteLocks.caps); requestAnimationFrame(focusRemoteInput); }}>
            CAPS
          </button>
        )}
        {live && canControl && platformsDiffer && (
          <Button variant="ghost" size="icon-sm" className="screen-tool" data-active={swapMeta ? "" : undefined}
            title={!started?.translate_keys
              ? (swapMeta ? t("⌘ 和 Ctrl 已对调（按本机习惯用快捷键），点一下改回原样") : t("⌘ 和 Ctrl 按原样发送，点一下对调"))
              : isMac
                ? (swapMeta ? t("快捷键按 Mac 的习惯：⌘C 复制、⌘← 到行首、⌥← 按词跳、⌘Q 退出，对方换成 Windows 的按法；单按 ⌘ 是 Win 键，⌃ 点击是右键。点一下改成原样发送") : t("按键原样发送（⌘ 就是对方的 Win 键），点一下改成按 Mac 的习惯"))
                : (swapMeta ? t("快捷键按 Windows 的习惯：Ctrl+C 复制、Home 到行首、Ctrl+← 按词跳，对方换成 Mac 的按法；对方前台是终端时 Ctrl 还是 Ctrl（Ctrl+C 中断），Ctrl+Shift+C/V 复制粘贴。点一下改成原样发送") : t("按键原样发送（Ctrl 就是 Mac 的 ⌃），点一下改成按 Windows 的习惯"))}
            aria-label={started?.translate_keys ? t("按本机习惯用快捷键") : t("对调 ⌘ 和 Ctrl")}
            onPress={() => {
              const on = !swapMeta;
              updatePrefs({ keyProfile: on ? "auto" : "raw" });
            }}>
            <Keyboard />
          </Button>
        )}
        {live && canControl && started?.clipboard && (
          <Button variant="ghost" size="icon-sm" className="screen-tool" data-active={shareClipboard ? "" : undefined}
            title={shareClipboard ? t("剪贴板互通：文字、图片、文件都能在两台电脑之间复制粘贴，粘贴时才传。点一下关掉") : t("剪贴板不互通，点一下打开")}
            aria-label={t("剪贴板互通")}
            onPress={toggleShareClipboard}>
            <ClipboardCopy />
          </Button>
        )}
        {live && canControl && started?.privacy && (
          <Button variant="ghost" size="icon-sm" className="screen-tool" data-active={privacy ? "" : undefined}
            disabled={privacyBusy}
            title={privacy
              ? t("隐私屏开着：对方电脑的屏幕被盖住，那边的键盘鼠标也被拦住，只有你能操作。断开时自动撤掉。点一下撤掉")
              : t("隐私屏：盖住对方电脑的屏幕、拦住那边的键盘鼠标，旁边的人看不到你在做什么，你这边照常看和操作")}
            aria-label={t("隐私屏")}
            onPress={() => {
              const on = !privacy;
              privacyWant.current = on;
              setPrivacyBusy(true);
              send({ t: "privacy", on });
            }}>
            {privacy ? <ShieldCheck /> : <Shield />}
          </Button>
        )}
        {live && hasAudio && (
          <Button variant="ghost" size="icon-sm" className="screen-tool"
            title={audioOn ? t("正在放对方电脑的声音，点一下静音") : t("对方电脑的声音已静音，点一下打开")}
            aria-label={audioOn ? t("静音") : t("打开声音")}
            onPress={toggleAudio}>
            {audioOn ? <Volume2 /> : <VolumeX />}
          </Button>
        )}
        {live && !!started?.mic_token && (
          <Button variant="ghost" size="icon-sm" className="screen-tool"
            data-active={micOn ? "" : undefined}
            disabled={micBusy}
            title={!started.mic_driver_ready
              ? t("被控端未检测到虚拟麦克风驱动（点此查看配置提示）")
              : micOn
                ? t("正在向对方发送本机麦克风声音，点一下关闭（默认关闭）")
                : t("开启双向麦克风穿透：将本机语音实时送入对方虚拟麦克风（默认关闭）")}
            aria-label={micOn ? t("关闭麦克风") : t("开启麦克风")}
            onPress={() => void toggleMic()}>
            {micOn ? <Mic /> : <MicOff />}
          </Button>
        )}
        {canExtraInput && (
          <Button variant="ghost" size="icon-sm" className="screen-tool" data-active={textOpen ? "" : undefined}
            title={t("送一段文字过去：用本机的输入法打，对方没装中文输入法也能输入")}
            aria-label={t("送文字")}
            onPress={() => setTextOpen((v) => !v)}>
            <Type />
          </Button>
        )}
        {canExtraInput && (
          <Button variant="ghost" size="icon-sm" className="screen-tool" data-active={locked ? "" : undefined}
            title={locked ? t("鼠标锁定在画面里（玩游戏用），按 Esc 解锁") : t("把鼠标锁定在画面里：发移动量而不是位置，第一人称游戏转视角要用这个")}
            aria-label={t("锁定鼠标")}
            onPress={toggleLock}>
            <Crosshair />
          </Button>
        )}
        {!isHub && device && !device.display && (
          <Button
            variant="ghost"
            size="icon-sm"
            className="screen-tool"
            title={t("合并到分页窗口")}
            aria-label={t("合并到分页窗口")}
            onPress={() => onMergeToHub(device.endpointId, device.name, device.platform)}
          >
            <Combine />
          </Button>
        )}
        <Button
          variant="ghost"
          size="icon-sm"
          className="screen-tool"
          title={t("画中画小窗（置顶角落、可调透明度与防误触）")}
          aria-label={t("画中画小窗")}
          onPress={onEnterPip}
        >
          <PictureInPicture2 />
        </Button>
        <Button variant="ghost" size="icon-sm" className="screen-tool" title={`${fullscreen ? t("退出全屏") : t("全屏")}（${isMac ? "⌃⌘F" : "F11"}）`} aria-label={t("全屏")} onPress={() => void toggleFullscreen()}>
          {fullscreen ? <Shrink /> : <Expand />}
        </Button>
      </div>
      )}
      {tabBar}
      {fullscreen && !pip && !toolbarShown && (
        <button type="button" className="screen-reveal-tab" aria-label={t("显示工具栏")} title={t("显示工具栏")}
          onPointerEnter={revealToolbar} onClick={revealToolbar}>
          <ChevronDown />
        </button>
      )}
      <div ref={stageRef} className="screen-stage"
        onTouchStart={onStageTouchStart}
        onTouchMove={onStageTouchMove}
        onTouchEnd={onStageTouchEnd}>
        <input ref={imeInputRef} className="screen-ime-proxy" type="text"
          aria-label={t("远程输入法代理")}
          autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
          onCompositionStart={(e) => {
            const res = imeCtrl.current.onCompositionStart(e.data);
            setImeText(res.text);
          }}
          onCompositionUpdate={(e) => {
            const res = imeCtrl.current.onCompositionUpdate(e.data);
            setImeText(res.text);
          }}
          onCompositionEnd={(e) => {
            const res = imeCtrl.current.onCompositionEnd(e.data, imeInputRef.current?.value ?? "");
            setImeText(res.text);
            handleImeCommit(res.commit, res.clearInput);
          }}
          onInput={(e) => {
            const ne = e.nativeEvent as InputEvent;
            const res = imeCtrl.current.onInput({
              data: ne.data ?? null,
              value: e.currentTarget.value,
              isComposing: ne.isComposing,
              inputType: ne.inputType,
            });
            setImeText(res.composing ? res.text : "");
            handleImeCommit(res.commit, res.clearInput);
          }} />
        <canvas ref={canvasRef} className="screen-canvas" tabIndex={0}
          style={pip && pipViewOnly ? { ...canvasStyle, cursor: "default" } : canvasStyle}
          data-control={live && control && canControl && !(pip && pipViewOnly) ? "" : undefined}
          onPointerMove={onPointerMove}
          onPointerDown={(e) => onPointerButton(e, true)}
          onPointerUp={(e) => onPointerButton(e, false)}
          onDoubleClick={() => { if (pip && pipViewOnly) onExitPip(); }}
          onPointerLeave={() => { insideRef.current = false; edgeCursorRef.current = null; applyCursor(); }}
          onContextMenu={(e) => e.preventDefault()} />
        {live && (!(control && canControl) || locked) && look && remoteCursor?.visible && frameSize.width > 0 && (() => {
          const pt = remoteToStage(remoteCursor.x, remoteCursor.y, contentRect);
          return <img className="screen-remote-cursor" src={look.url} alt="" width={look.width} height={look.height} style={{ left: pt.left - look.hotX, top: pt.top - look.hotY }} />;
        })()}
        {live && imeText && (
          <div className="screen-ime-pill" style={imePillPos ?? undefined}>
            {imeText}
          </div>
        )}
        {live && canControl && control && !locked && (
          <div className="screen-desktop-trigger"
            onPointerEnter={() => setDesktopStripOpen(true)}
            onPointerLeave={() => setDesktopStripOpen(false)}>
            {desktopStripOpen && (
              <div className="screen-desktop-strip" role="toolbar" aria-label={t("虚拟桌面切换")}>
                <button type="button" title={t("上一个桌面")} onClick={() => triggerDesktopAction("prev")}>
                  <ChevronLeft />
                  <span>{t("上一桌面")}</span>
                </button>
                <button type="button" title={t("任务视图 / 调度中心")} onClick={() => triggerDesktopAction("overview")}>
                  <LayoutGrid />
                  <span>{t("总览")}</span>
                </button>
                <button type="button" title={t("下一个桌面")} onClick={() => triggerDesktopAction("next")}>
                  <span>{t("下一桌面")}</span>
                  <ChevronRight />
                </button>
              </div>
            )}
          </div>
        )}
        {textOpen && canExtraInput && (
          <div className="screen-text-panel" role="dialog" aria-label={t("送文字")}>
            <textarea autoFocus value={textValue} maxLength={10000}
              placeholder={t("在这里打字（可以用本机的输入法），回车发送，Shift + 回车换行")}
              onChange={(e) => setTextValue(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") { e.preventDefault(); setTextOpen(false); requestAnimationFrame(focusRemoteInput); }
                else if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) { e.preventDefault(); sendText(); }
              }} />
            <div className="screen-text-actions">
              <Button variant="ghost" size="icon-sm" aria-label={t("关闭")} title={t("关闭")} onPress={() => { setTextOpen(false); requestAnimationFrame(focusRemoteInput); }}><X /></Button>
              <Button size="sm" isDisabled={!textValue} onPress={sendText}><Send data-icon="inline-start" />{t("发送")}</Button>
            </div>
          </div>
        )}
        {paletteOpen && (
          <div className="screen-palette-backdrop" onClick={() => { setPaletteOpen(false); requestAnimationFrame(focusRemoteInput); }}>
            <div className="screen-palette" role="dialog" aria-label={t("快捷指令面板")} onClick={(e) => e.stopPropagation()}>
              <div className="screen-palette-search">
                <Search aria-hidden="true" />
                <input autoFocus value={paletteQuery} placeholder={t("搜索系统快捷键、视图与远程操作…")}
                  onChange={(e) => { setPaletteQuery(e.target.value); setPaletteIndex(0); }}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") {
                      e.preventDefault();
                      setPaletteOpen(false);
                      requestAnimationFrame(focusRemoteInput);
                    } else if (e.key === "ArrowDown") {
                      e.preventDefault();
                      setPaletteIndex((i) => (filteredPalette.length ? (i + 1) % filteredPalette.length : 0));
                    } else if (e.key === "ArrowUp") {
                      e.preventDefault();
                      setPaletteIndex((i) => (filteredPalette.length ? (i - 1 + filteredPalette.length) % filteredPalette.length : 0));
                    } else if (e.key === "Enter" && filteredPalette[safePaletteIndex]) {
                      e.preventDefault();
                      filteredPalette[safePaletteIndex].run();
                      setPaletteOpen(false);
                      requestAnimationFrame(focusRemoteInput);
                    }
                  }} />
              </div>
              <div className="screen-palette-list">
                {filteredPalette.length === 0 ? (
                  <div className="screen-palette-empty">{t("没有匹配的快捷指令")}</div>
                ) : filteredPalette.map((item, idx) => (
                  <button key={item.id} type="button"
                    className={`screen-palette-item${idx === safePaletteIndex ? " is-selected" : ""}`}
                    onMouseEnter={() => setPaletteIndex(idx)}
                    onClick={() => {
                      item.run();
                      setPaletteOpen(false);
                      requestAnimationFrame(focusRemoteInput);
                    }}>
                    <div className="min-w-0 flex-1 text-left">
                      <div className="truncate font-medium">{item.label}</div>
                      {item.description ? <div className="truncate text-xs opacity-65">{item.description}</div> : null}
                    </div>
                    {item.shortcut ? <kbd className="screen-palette-kbd">{item.shortcut}</kbd> : null}
                  </button>
                ))}
              </div>
            </div>
          </div>
        )}
        {privilegeAlert && (
          <div
            role="status"
            className="absolute top-3 left-1/2 z-20 flex max-w-[min(640px,calc(100%-24px))] -translate-x-1/2 items-center gap-2.5 rounded-lg border border-amber-500/50 bg-amber-950/90 px-3 py-2 text-xs text-amber-100 shadow-lg backdrop-blur"
          >
            <TriangleAlert className="size-4 shrink-0 text-amber-400" aria-hidden="true" />
            <span className="min-w-0 flex-1 leading-snug">{privilegeAlert.reason}</span>
            {privilegeAlert.status.can_install_service && !privilegeAlert.status.service_running && (
              <Button
                size="xs"
                variant="outline"
                className="border-amber-400/50 bg-amber-500/20 text-amber-100 hover:bg-amber-500/30"
                onPress={() => {
                  send({ t: "prompt_service_install" });
                  toast.notice(t("已在被控端拉起系统服务安装授权窗口"));
                }}
              >
                {t("一键安装系统服务")}
              </Button>
            )}
            <button
              type="button"
              className="rounded p-0.5 text-amber-200/80 hover:bg-amber-500/20 hover:text-amber-100"
              aria-label={t("关闭提示")}
              onClick={() => setPrivilegeAlert(null)}
            >
              <X className="size-3.5" />
            </button>
          </div>
        )}
        {live && hasAudio && audioOn && audioBlocked && (
          <button type="button" className="screen-audio-hint" onClick={() => player.current?.resume()}>
            <Volume2 />{t("点一下画面就能听到对方的声音")}
          </button>
        )}
        {dropZone && device && (
          <div className="screen-overlay screen-overlay-soft screen-drop-hint">
            <div className="screen-drop-zones">
              <div className={`screen-drop-zone${dropZone === "inbox" ? " is-active" : ""}`}>
                <Upload />
                <p className="screen-drop-zone-title">{t("存进收件夹（默认）")}</p>
                <p className="screen-overlay-note">{t("放开保存到 {{name}} 的 P2PCLI 收件夹", { name: device.name })}</p>
              </div>
              <div className={`screen-drop-zone${dropZone === "focus" ? " is-active" : ""}`}>
                <ClipboardCopy />
                <p className="screen-drop-zone-title">{t("直达焦点文件夹 / 桌面")}</p>
                <p className="screen-overlay-note">{t("不覆盖同名文件，传完自动写入对方剪贴板，可直接 Ctrl+V")}</p>
              </div>
            </div>
          </div>
        )}
        {live && noFrame && !paused && (
          <div className="screen-overlay screen-overlay-soft">
            <Monitor />
            <p>{t("还没收到对方的画面")}</p>
            <p className="screen-overlay-note">{t("对方的显示器可能关着或在睡眠。在画面上动一下鼠标、按个键，通常就能把它叫醒")}</p>
          </div>
        )}
        {phase.kind === "reconnecting" && (
          <>
            <div className="screen-reconnect-bar" aria-hidden="true" />
            <div className="screen-reconnect-chip" role="status">
              <LoaderCircle className="animate-spin" />
              <span className="truncate">{t("网络中断，正在无感重连…（第 {{attempt}} 次）", { attempt: Math.max(1, reconnectUi.attempt) })}</span>
              <button type="button" className="screen-reconnect-chip-btn" onClick={() => runReconnectStepRef.current(true)}>
                {t("立即重试")}
              </button>
              <button type="button" className="screen-reconnect-chip-btn is-danger" onClick={cancelAutoReconnect}>
                {t("断开")}
              </button>
            </div>
          </>
        )}
        {phase.kind !== "live" && phase.kind !== "reconnecting" && (
          <div className="screen-overlay">
            {phase.kind === "waiting" && <><LoaderCircle className="animate-spin" /><p>{t("正在等这台设备连上…")}</p><p className="screen-overlay-note">{t("在主窗口里连上这台设备后，画面会自动打开")}</p></>}
            {phase.kind === "asking" && <><LoaderCircle className="animate-spin" /><p>{t("正在请对方允许查看画面…")}</p><p className="screen-overlay-note">{t("对方的受信设备直接打开；别的设备要对方在弹窗里点允许")}</p></>}
            {(phase.kind === "error" || phase.kind === "ended") && (
              <>
                <Monitor />
                <p>{phase.kind === "ended" && !phase.message ? t("画面已结束") : phase.message}</p>
                {connId != null && <Button variant="outline" onPress={reconnect}><RefreshCw data-icon="inline-start" />{t("重新打开画面")}</Button>}
              </>
            )}
          </div>
        )}
        {live && paused && (
          <div className="screen-overlay screen-overlay-soft">
            <LoaderCircle className="animate-spin" />
            <p>{paused === "relay" ? t("连接现在走的是中继，画面暂停了") : t("正在找直连线路…")}</p>
            <p className="screen-overlay-note">{t("远程画面只走直连，中继只给终端用。终端照常能用，直连恢复后画面自动接着放")}</p>
          </div>
        )}
      </div>
    </>
  );
}
