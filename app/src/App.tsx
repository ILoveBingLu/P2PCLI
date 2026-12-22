import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ComponentProps,
  type ReactNode,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  FileCode2,
  FileUp,
  History,
  House,
  KeyRound,
  LayoutGrid,
  LoaderCircle,
  Monitor,
  Network,
  Plus,
  Share2,
  ShieldCheck,
  X,
} from "lucide-react";
import { Tabs } from "@heroui/react";
import { toast, Toaster } from "@/components/ui/toast";
import {
  api,
  shellQuote,
  type FileRequest,
  type HopRequest,
  type RelayEntry,
  type RelayOfferRequest,
  type RescueApprovalRequest,
  type ScreenRequest,
  type ScreenSettings,
  type ForwardView,
  type ReverseView,
  type HostEvent,
  type IncomingRequest,
  type InstalledAgent,
  type NearbyDevice,
  type Overview,
  type PathInfo,
  type RemoteInfo,
  type AgentInfo,
  type AgentSettings,
  type TerminalSession,
  type TerminalSessionSnapshot,
  type TermStatus,
  type Transfer,
  type ModuleView,
} from "./api";
import { usePlugins, pluginsAt } from "./plugins/usePlugins";
import { GateDialog } from "./plugins/GateDialog";
import { PluginIcon } from "./plugins/PluginIcon";
import { ModuleHostPanel } from "./modules/ModuleHostPanel";
import { TerminalView, type TerminalHandle } from "./TerminalView";
import type { FoundUrl, TerminalPathLink } from "./terminalLinks";
import { PortForwards } from "./components/PortForwards";
import { dirName, resolvePath } from "./components/editor/paths";
import { pollConnections } from "./lib/pollConnections";
import { withoutClearedSessions } from "./lib/sessionCleanup";
import { TerminalStatusbar } from "./components/TerminalStatusbar";
import { selftestSawOverview } from "./selftest";
import { ConnectionPopover } from "./components/ConnectionPopover";
import { ConnectionSidebar } from "./components/ConnectionSidebar";
import { useConnection } from "./components/useConnection";
import { useSidebar } from "./components/useSidebar";
import { useUpdater } from "./components/useUpdater";
import { DynamicIsland } from "./components/DynamicIsland";
import { useAgentAlerts } from "./components/useAgentAlerts";
import { AgentTabTitle } from "./components/Agent";
import { GlobalContextMenu } from "./components/GlobalContextMenu";
import { AgentComposer, isMac } from "./components/AgentComposer";
import { AgentLauncher } from "./components/AgentLauncher";
import { AgentSettingsBar, CLAUDE_MODELS, choiceLabel, claudeEfforts, modeChoices, type AgentSetting } from "./components/AgentSettingsBar";
import {
  ApproveDialog,
  DiagDialog,
  FileApproveDialog,
  HopApproveDialog,
  RelayOfferDialog,
  RescueApproveDialog,
  ScreenApproveDialog,
} from "./components/AppDialogs";
import { RemoteSessions, type SessionTarget } from "./components/RemoteSessions";
import { ScreenPermissionGuide } from "./components/ScreenPermissions";
import { SessionShareDialog, type ShareTarget } from "./components/SessionShareDialog";
import { SettingsPage } from "./components/SettingsPage";
import { Welcome } from "./components/Welcome";
import { DeviceCards, homeDevices } from "./components/DeviceCards";
import { DeviceMap } from "./components/DeviceMap";
import { beginTabDrag } from "./lib/tabDrag";
import {
  MAX_GROUPS, activate, dividers, groupOf, groups, moveTo, normalize, rects, setRatio, singleGroup, splitWith, zoneAt, zoneRect,
  type Divider, type PaneNode, type PaneZone, type Rect,
} from "./lib/paneLayout";

/** 分屏时每一块上面那排标签的高度 */
const PANE_BAR = 34;
import { Titlebar } from "./components/Titlebar";
import { SplashScreen } from "./components/SplashScreen";
import { AppBackdrop } from "./components/AppBackdrop";
import { CollaborationProvider, useCollaboration, type CollaborationLaunchRequest } from "./components/CollaborationContext";
import { CollaborationPorts } from "./components/CollaborationPorts";
import { CollaborationDrawer } from "./components/CollaborationDrawer";
import { sessionTitles } from "./components/sessionText";
import {
  connectCollaborationSession, endpointKey, registrationDrafts, shortWorkdir,
  type CollaborationDraft, type CollaborationEndpoint,
} from "./lib/collaborationLinks";
import { expectCollaboration, type CollaborationSession } from "./lib/collaboration";
import { rememberRelation } from "./lib/collaborationWires";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { isMobile } from "./lib/platform";
import { parseRelayLink, relayEntryFromShare, upsertRelayEntry } from "./lib/pairLink";
import { checkImportedRelay } from "./lib/relayImportCheck";
import { type ParsedConnectPasscode } from "./lib/passcode";
import { parseConnectText } from "./lib/connectText";
import { extractShareLink, isForeignSession } from "./lib/sessionShare";
import {
  Card,
  CardContent,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { cn } from "@/lib/utils";
import { RemarksProvider, useRemarks } from "./components/Remarks";
import { t, tr } from "@/i18n";

interface Tab {
  key: number;
  connId: number;
  info: RemoteInfo;
  code: string | null;
  state: "opening" | "open" | "exited" | "closed";
  note: string | null;
  sessionId?: string;
  /** 终端打开以后才有；拖进来的文件发完把路径填进这个终端 */
  termId?: number;
}



/** 拖文件进窗口时的提示：发给谁，或者为什么发不了 */
type DropHint = { name: string } | { blocked: string };

export default function App() {
  const [showSplash, setShowSplash] = useState(true);
  const handleSplashFadeStart = useCallback(() => {
    if (isTauri()) void invoke("set_window_controls_visible", { visible: true }).catch(() => {});
  }, []);
  const handleSplashDone = useCallback(() => setShowSplash(false), []);
  useEffect(() => {
    if (!isTauri()) return;
    void invoke("set_window_controls_visible", { visible: false }).catch(() => {});
    const fallback = window.setTimeout(() => {
      void invoke("set_window_controls_visible", { visible: true }).catch(() => {});
    }, 5000);
    return () => {
      window.clearTimeout(fallback);
      void invoke("set_window_controls_visible", { visible: true }).catch(() => {});
    };
  }, []);

  const tabSeq = useRef(1);
  const clearedSessions = useRef(new Map<string, Set<string>>());
  const [ov, setOv] = useState<Overview | null>(null);
  const [tabs, setTabs] = useState<Tab[]>([]);
  const [activeKey, setActiveKey] = useState<number | null>(null);
  /** 正在拖的标签，和插入位置竖线的横坐标 */
  const [draggingTab, setDraggingTab] = useState<number | null>(null);
  const [tabDropX, setTabDropX] = useState<number | null>(null);
  const tabListRef = useRef<HTMLDivElement>(null);
  /** 插入位置竖线在哪排标签上：0 是顶上那排，别的是分屏那一块的编号 */
  const [tabDropGroup, setTabDropGroup] = useState<number | null>(null);
  /** 分屏布局（见 lib/paneLayout）：只记标签编号，终端都在同一个容器里，按布局摆位置，挪来挪去不会重新连接 */
  const [paneLayout, setPaneLayout] = useState<PaneNode>(() => singleGroup());
  const paneSeq = useRef(2);
  /** 新开的标签放进哪一块：最近操作的那一块 */
  const focusGroup = useRef<number | null>(null);
  /** 从首页回到分屏时显示哪个标签 */
  const lastActive = useRef<number | null>(null);
  /** 拖标签时的落点提示：拖到哪一块的哪一边 */
  const [paneDrop, setPaneDrop] = useState<{ group: number; zone: PaneZone } | null>(null);
  const terminalsRef = useRef<HTMLDivElement>(null);
  const paneBars = useRef(new Map<number, HTMLDivElement>());
  const [paths, setPaths] = useState<Record<number, PathInfo>>({});
  const [requests, setRequests] = useState<IncomingRequest[]>([]);
  const [fileRequests, setFileRequests] = useState<FileRequest[]>([]);
  const [screenRequests, setScreenRequests] = useState<ScreenRequest[]>([]);
  const [relayOffers, setRelayOffers] = useState<RelayOfferRequest[]>([]);
  const [hopRequests, setHopRequests] = useState<HopRequest[]>([]);
  const [rescueRequests, setRescueRequests] = useState<RescueApprovalRequest[]>([]);
  // Mac 第一次打开：远程控制要的录屏、辅助功能权限还没给时，引导一次（等启动屏播完再查，不抢动画主线程）
  const [permGuide, setPermGuide] = useState<ScreenSettings | null>(null);
  useEffect(() => {
    if (!isMac || showSplash) return;
    void api.screenSettings().then((s) => {
      if (s.supported && s.enabled && !s.guide_done && (!s.capture_permission || !s.control_permission)) setPermGuide(s);
    }).catch(() => {});
  }, [showSplash]);
  const [transfers, setTransfers] = useState<Transfer[]>([]);
  const [dropHint, setDropHint] = useState<DropHint | null>(null);
  // 认出命令行 AI 时终端下面的输入框：收没收起来记在本机，每个标签的草稿分开存
  const [composerHidden, setComposerHidden] = useState(() => {
    try { return localStorage.getItem("p2pcli.composer.hidden") === "1"; } catch { return false; }
  });
  const [drafts, setDrafts] = useState<Record<number, string>>({});
  const composerRef = useRef<HTMLTextAreaElement | null>(null);
  const pendingCollaborationDrafts = useRef(new Map<string, CollaborationDraft>());
  const onboardingInFlight = useRef(new Map<string, Promise<void>>());
  const onboardingController = useRef(new AbortController());
  const collabConnections = useRef(new Map<string, { connId: number; info: RemoteInfo; code: string | null }>());
  const collabConnecting = useRef(new Map<string, Promise<{ connId: number; info: RemoteInfo; code: string | null }>>());
  const installedAgentsCache = useRef(new Map<string, InstalledAgent[]>());
  const pendingTabReady = useRef(new Map<number, { resolve: (sessionId: string) => void; reject: (err: Error) => void }>());
  useEffect(() => {
    const controller = new AbortController();
    onboardingController.current = controller;
    return () => {
      controller.abort();
      for (const [, conn] of collabConnections.current) {
        void api.disconnect(conn.connId).catch(() => {});
      }
      collabConnections.current.clear();
    };
  }, []);
  const termHandles = useRef(new Map<number, TerminalHandle>());
  const [sessionTarget, setSessionTarget] = useState<SessionTarget | null>(null);
  /** 正开着分享面板的会话 */
  const [shareTarget, setShareTarget] = useState<ShareTarget | null>(null);
  // ?view=settings 直接打开设置（开发预览截图用，和 view=collab 一样）
  const [showSettings, setShowSettings] = useState(() => new URLSearchParams(location.search).get("view") === "settings");
  // 侧栏打开的插件：首页旁边临时多一个标签，关掉就没了
  const { plugins, refresh: refreshPlugins } = usePlugins();
  const sidebarPlugins = pluginsAt(plugins, "sidebar");
  const devicePlugins = pluginsAt(plugins, "deviceTab");
  const [activePluginId, setActivePluginId] = useState<string | null>(null);
  /** 没开终端时看的是插件页还是首页 */
  const [pluginView, setPluginView] = useState(false);
  const activePlugin = sidebarPlugins.find((p) => p.module.id === activePluginId) ?? null;
  // 插件被停用或卸载了：标签收掉，正看着的话回到首页
  useEffect(() => {
    if (activePluginId && !activePlugin) {
      setActivePluginId(null);
      setPluginView(false);
    }
  }, [activePluginId, activePlugin]);
  const clearSessionTarget = () => {
    if (sessionTarget && sessionTarget.connId !== ov?.local?.conn_id && !tabs.some((tab) => tab.connId === sessionTarget.connId))
      void api.disconnect(sessionTarget.connId).catch((e) => toast.error(String(e)));
    setSessionTarget(null);
  };
  const openPlugin = (id: string) => {
    clearSessionTarget();
    setShowSettings(false);
    setActiveKey(null);
    setActivePluginId(id);
    setPluginView(true);
  };
  const closePlugin = () => {
    setActivePluginId(null);
    setPluginView(false);
  };
  /** 插件页标题栏和出错兜底里的按钮 */
  const pluginActions = (mod: ModuleView) => ({
    busy: false,
    onDisable: () => {
      void api.modulesSetEnabled(mod.id, false)
        .then(() => toast.success(t("已停用「{{name}}」", { name: mod.name })))
        .catch((e) => toast.error(String(e)))
        .finally(() => void refreshPlugins());
    },
    onPurge: () => {
      void api.modulesPurgeData(mod.id)
        .then(() => toast.success(t("已停用并清除「{{name}}」的本机数据", { name: mod.name })))
        .catch((e) => toast.error(String(e)))
        .finally(() => void refreshPlugins());
    },
    onOpenSettings: () => setShowSettings(true),
  });
  const [showCollaboration, setShowCollaboration] = useState(() => {
    const params = new URLSearchParams(location.search);
    return params.get("view") === "collab" || (import.meta.env.DEV && (params.get("s") ?? "").startsWith("collab"));
  });
  const [showDiag, setShowDiag] = useState(false);
  /** 会话页里结束了会话就加一，各处共享的会话快照跟着在后台刷新 */
  const [sessionsRev, setSessionsRev] = useState(0);
  const [liveSessions, setLiveSessions] = useState<Record<number, TerminalSessionSnapshot>>({});
  const [promptReady, setPromptReady] = useState<Record<number, boolean>>({});
  const [showConnect, setShowConnect] = useState(false);
  const [showLocalDevice, setShowLocalDevice] = useState(false);
  const [scanningNearby, setScanningNearby] = useState(false);
  const [nearbyReveal, setNearbyReveal] = useState(0);
  const scanPending = useRef(false);
  const [overviewError, setOverviewError] = useState<string | null>(null);

  const refresh = useCallback(() => {
    api
      .overview()
      .then((o) => {
        // 已确认结束的会话不能被晚到的探测缓存重新放回侧边栏。
        setOv(withoutClearedSessions(o, clearedSessions.current));
        setOverviewError(null);
        selftestSawOverview(o);
      })
      .catch((e) => setOverviewError(String(e)));
  }, []);

  useEffect(() => {
    refresh();
    const timer = window.setInterval(refresh, 5000);
    const unsubs = [
      listen<IncomingRequest>("host-request", (e) => {
        setRequests((r) =>
          r.some((request) => request.id === e.payload.id)
            ? r
            : [...r, e.payload],
        );
        window.__ptTest?.onRequest?.(e.payload);
      }),
      listen<HostEvent>("host-event", (e) => {
        const ev = e.payload;
        if (ev.type === "request_cancelled") {
          setRequests((r) => r.filter((x) => x.id !== ev.id));
          setFileRequests((r) => r.filter((x) => x.id !== ev.id));
          setScreenRequests((r) => r.filter((x) => x.id !== ev.id));
          setRelayOffers((r) => r.filter((x) => x.id !== ev.id));
          setHopRequests((r) => r.filter((x) => x.id !== ev.id));
        }
        if (ev.type === "files_received") toast.success(t("收到 {{from_name}} 发来的 {{files}} 个文件", { from_name: ev.from_name, files: ev.files }));
        refresh();
      }),
      listen<ScreenRequest>("screen-request", (e) => {
        setScreenRequests((r) => r.some((x) => x.id === e.payload.id) ? r : [...r, e.payload]);
      }),
      listen<FileRequest>("file-request", (e) => {
        setFileRequests((r) => r.some((x) => x.id === e.payload.id) ? r : [...r, e.payload]);
      }),
      listen<RelayOfferRequest>("relay-offer-request", (e) => {
        setRelayOffers((r) => r.some((x) => x.id === e.payload.id) ? r : [...r, e.payload]);
      }),
      listen<HopRequest>("hop-request", (e) => {
        setHopRequests((r) => r.some((x) => x.id === e.payload.id) ? r : [...r, e.payload]);
      }),
      listen<RescueApprovalRequest>("rescue-request", (e) => {
        setRescueRequests((r) => r.some((x) => x.id === e.payload.id) ? r : [...r, e.payload]);
      }),
      listen<number>("rescue-request-cancelled", (e) => {
        setRescueRequests((r) => r.filter((x) => x.id !== e.payload));
      }),
      listen("settings-changed", refresh),
      listen<Transfer[]>("transfers", (e) => setTransfers(e.payload)),
      listen("server-status", refresh),
      listen<{ conn_id: number; reason: string }>("remote-closed", (e) => {
        const { conn_id, reason } = e.payload;
        for (const [deviceId, conn] of collabConnections.current) {
          if (conn.connId === conn_id) collabConnections.current.delete(deviceId);
        }
        setSessionTarget((target) => target?.connId === conn_id ? null : target);
        setShareTarget((target) => target?.connId === conn_id ? null : target);
        setTabs((ts) =>
          ts.map((tab) =>
            tab.connId === conn_id ? { ...tab, state: "closed", note: reason } : tab,
          ),
        );
      }),
    ];
    void api.transfers().then(setTransfers).catch(() => {});
    return () => {
      window.clearInterval(timer);
      unsubs.forEach((p) => p.then((u) => u()));
    };
  }, [refresh]);

  const [pasteRelayImport, setPasteRelayImport] = useState<RelayEntry | null>(null);
  const [importingPasteRelay, setImportingPasteRelay] = useState(false);
  const [pastePasscode, setPastePasscode] = useState<ParsedConnectPasscode | null>(null);
  /** 粘贴了别人分享的会话：直接打开。监听只挂一次，里面取最新的函数 */
  const openShareLinkRef = useRef<(link: string) => void>(() => {});
  const [clipSyncEndpoints, setClipSyncEndpoints] = useState<string[]>([]);

  useEffect(() => {
    if (isMobile) return;
    void api.clipSyncList().then(setClipSyncEndpoints).catch(() => {});
    const unsub = listen<string[]>("clip-sync-changed", (e) => setClipSyncEndpoints(e.payload));
    return () => {
      void unsub.then((fn) => fn());
    };
  }, []);

  const toggleClipSync = useCallback(async (endpointId: string, connId?: number, deviceName?: string) => {
    try {
      if (clipSyncEndpoints.includes(endpointId)) {
        const next = await api.clipSyncStop(endpointId);
        setClipSyncEndpoints(next);
        toast.success(deviceName ? t("已停止与「{{name}}」同步剪贴板", { name: deviceName }) : t("已停止同步剪贴板"));
      } else {
        const next = await api.clipSyncStart(endpointId, connId);
        setClipSyncEndpoints(next);
        toast.success(deviceName ? t("已开启与「{{name}}」同步剪贴板（零画面流量）", { name: deviceName }) : t("已开启独立剪贴板同步（零画面流量）"));
      }
    } catch (e) {
      toast.error(String(e));
    }
  }, [clipSyncEndpoints]);

  useEffect(() => {
    if (isMobile) return;
    const isEditable = (el: EventTarget | null) => {
      if (el instanceof Element && el.closest(".xterm")) return true;
      if (!(el instanceof HTMLElement)) return false;
      if (el.isContentEditable) return true;
      const tag = el.tagName;
      return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
    };
    const onPaste = async (e: ClipboardEvent) => {
      if (isEditable(e.target)) return;
      const files = [...(e.clipboardData?.files ?? [])];
      const img = files.find((f) => f.type.startsWith("image/"));
      if (img) {
        try {
          const buf = await img.arrayBuffer();
          const decoded = await api.relayDecodeQrBytes(Array.from(new Uint8Array(buf)));
          const parsed = parseRelayLink(decoded);
          if (parsed) {
            e.preventDefault();
            setPasteRelayImport(relayEntryFromShare(parsed));
            return;
          }
          const share = extractShareLink(decoded);
          if (share) {
            e.preventDefault();
            openShareLinkRef.current(share);
            return;
          }
        } catch {
          // 非分享二维码图片，放行给终端/编辑器正常处理
        }
      }
      const text = e.clipboardData?.getData("text/plain") ?? "";
      const share = extractShareLink(text);
      if (share) {
        e.preventDefault();
        openShareLinkRef.current(share);
        return;
      }
      const parsed = parseRelayLink(text);
      if (parsed) {
        e.preventDefault();
        setPasteRelayImport(relayEntryFromShare(parsed));
        return;
      }
      const passcode = parseConnectText(text);
      if (passcode) {
        e.preventDefault();
        setPastePasscode(passcode);
      }
    };
    window.addEventListener("paste", onPaste);
    return () => window.removeEventListener("paste", onPaste);
  }, []);

  const confirmPasteRelayImport = async () => {
    if (!pasteRelayImport || importingPasteRelay) return;
    setImportingPasteRelay(true);
    try {
      const s = await api.getSettings();
      const basePool = s.relay_pool ?? { include_official: true, entries: [], device_preferred: {} };
      const nextPool = { ...basePool, entries: upsertRelayEntry(basePool.entries, pasteRelayImport) };
      const enabledUrls = nextPool.entries.filter((x) => x.enabled).map((x) => x.url.trim()).filter(Boolean);
      await api.saveSettings(
        s.server,
        s.device_name,
        enabledUrls.length ? enabledUrls.join(", ") : null,
        s.proxy,
        s.lan_visible,
        s.agent_commands,
        nextPool,
        s.dual_rendezvous,
        s.proxy_mode,
      );
      void checkImportedRelay(pasteRelayImport);
      setPasteRelayImport(null);
      refresh();
    } catch (e) {
      toast.error(String(e));
    } finally {
      setImportingPasteRelay(false);
    }
  };

  const activeTab = tabs.find((tab) => tab.key === activeKey) ?? null;
  /** 终端现在所在的目录（对方 tmux 会话报上来的） */
  const cwdOf = (tab: Tab) => tab.sessionId
    ? liveSessions[tab.connId]?.sessions?.find((s) => s.id === tab.sessionId)?.details?.current_path
    : undefined;
  /** 只靠分享连上的设备只能用分享来的会话：别的功能点了说一声，返回 true */
  const blockedByShare = (info: RemoteInfo) => {
    if (info.limited) toast.error(t("对方只分享了会话给你，不能用别的功能"));
    return !!info.limited;
  };
  /** 代码编辑器在单独的窗口里，每台设备一个；已经开着就叫到前面。root 写了就让它换到这个目录 */
  const openEditor = (tab: Tab, root?: string) => {
    if (blockedByShare(tab.info)) return;
    void api.openEditorWindow(tab.info.endpoint_id, tab.info.name, root ?? cwdOf(tab) ?? "", root !== undefined ? { root } : undefined)
      .catch((e) => toast.error(tr(String(e))));
  };
  /** 终端里 ⌘/Ctrl+点击了文件路径：相对路径按终端当前目录算，对方电脑上有这个文件才打开编辑器跳过去 */
  const openFromTerminal = async (tab: Tab, link: TerminalPathLink) => {
    if (blockedByShare(tab.info)) return;
    const cwd = cwdOf(tab);
    const path = resolvePath(link.path, cwd);
    if (!path) return void toast.error(t("不知道终端现在在哪个目录，没法打开 {{path}}", { path: link.path }));
    const [stat] = await api.statFiles(tab.connId, [path]).catch(() => [null]);
    if (!stat || stat.dir) return void toast.error(t("对方电脑上没有这个文件：{{path}}", { path }));
    await api.openEditorWindow(tab.info.endpoint_id, tab.info.name, cwd || dirName(path), { path, line: link.line ?? 1, col: link.col ?? 1 })
      .catch((e) => toast.error(tr(String(e))));
  };
  // 端口转发：后端按设备记（关标签、断网都不停），这里只拿来显示；有转发时隔几秒刷新一下连接数
  const [forwards, setForwards] = useState<ForwardView[]>([]);
  // 反向转发（本机的端口接到对方电脑上，借网也是它）
  const [reverses, setReverses] = useState<ReverseView[]>([]);
  const refreshForwards = useCallback(() => {
    void api.portForwards().then((list) => setForwards((old) => JSON.stringify(old) === JSON.stringify(list) ? old : list)).catch(() => {});
    void api.reverseForwards().then((list) => setReverses((old) => JSON.stringify(old) === JSON.stringify(list) ? old : list)).catch(() => {});
  }, []);
  // 等启动屏结束再读端口转发状态，避免动画高潮期触发无意义整树重渲染
  useEffect(() => {
    if (showSplash) return;
    refreshForwards();
  }, [showSplash, refreshForwards]);
  useEffect(() => {
    if (!forwards.length && !reverses.length) return;
    const timer = window.setInterval(refreshForwards, 3000);
    return () => window.clearInterval(timer);
  }, [forwards.length, reverses.length, refreshForwards]);
  const isLocalTab = (tab: Tab) => tab.connId === ov?.local?.conn_id;
  /** 终端里 ⌘/Ctrl+点击了 http://localhost:5173/ 这种：对方电脑上的端口先转发到本机，再用浏览器打开 */
  const openUrlFromTerminal = async (tab: Tab, url: FoundUrl) => {
    if (blockedByShare(tab.info)) return;
    try {
      if (isLocalTab(tab)) return await api.openLocalhost(url.port, url.path, url.https);
      const forward = await api.forwardPort(tab.connId, url.port);
      refreshForwards();
      if (forward.local_port !== url.port) toast.notice(t("本机的 {{port}} 端口被占用了，改用 {{local}}", { port: url.port, local: forward.local_port }));
      await api.openForward(forward.id, url.path, url.https);
    } catch (e) {
      toast.error(tr(String(e)));
    }
  };
  // 目录选择用了 memo，传稳定的函数进去，里面再取最新的标签
  const openEditorRef = useRef<(path: string) => void>(() => {});
  openEditorRef.current = (path) => { if (activeTab) openEditor(activeTab, path); };
  const openEditorAt = useCallback((path: string) => openEditorRef.current(path), []);
  useEffect(() => {
    setActiveKey((key) => key !== null && !tabs.some((tab) => tab.key === key) ? tabs.at(-1)?.key ?? null : key);
  }, [tabs]);
  // 远程会话里的 AI 等你确认、干完活时提醒；正看着的那个会话不打扰
  useAgentAlerts(
    ov,
    (endpointId, sessionId) => !showSettings && !sessionTarget &&
      activeTab?.info.endpoint_id === endpointId && activeTab.sessionId === sessionId,
    (endpointId, sessionId) => {
      const tab = tabs.find((tab) => tab.info.endpoint_id === endpointId && tab.sessionId === sessionId && tab.state !== "closed");
      return tab ? () => { setShowSettings(false); setShowCollaboration(false); setSessionTarget(null); setActiveKey(tab.key); } : null;
    },
  );
  /** 标签、底部栏和侧边栏使用同一份实时快照，不再各自猜测当前状态。 */
  const tabAgent = (tab: Tab) => {
    const snapshot = liveSessions[tab.connId];
    if (!tab.sessionId || tab.state === "closed" || !snapshot?.sessions || snapshot.error) return null;
    return snapshot.sessions.find((s) => s.id === tab.sessionId)?.agent ?? null;
  };
  const activeAgent = activeTab?.state === "open" && !showSettings && !sessionTarget ? tabAgent(activeTab) : null;
  const hideComposer = (hidden: boolean) => {
    setComposerHidden(hidden);
    try { localStorage.setItem("p2pcli.composer.hidden", hidden ? "1" : "0"); } catch { /* 记不住也能用 */ }
  };
  /** 输入框发消息：当成粘贴整段发给终端里的 AI，等它收完再补回车 */
  const sendToAgent = (tabKey: number, text: string) => {
    const handle = termHandles.current.get(tabKey);
    if (!handle) return;
    handle.paste(text);
    window.setTimeout(() => handle.enter(), 80);
  };
  /** 正在切 AI 设置的标签和哪一项；切的时候按钮转圈，不让再点 */
  const [switching, setSwitching] = useState<{ tabKey: number; what: AgentSetting } | null>(null);
  /** 切模型、强度、权限模式，照用户自己在终端里的做法：/model、/effort 命令；权限模式按 Shift+Tab 轮换
   *  （Claude Code 只能这样切，ZCode 也支持，而且干活的时候也能切）。
   *  切完马上重新拉一次会话列表核对，不等下一轮刷新；到点没变就说一声，让用户看终端里的提示 */
  const switchAgent = async (tab: Tab, what: AgentSetting, id: string) => {
    const handle = termHandles.current.get(tab.key);
    const kind = tabAgent(tab)?.kind ?? "";
    if (!handle || !tab.sessionId || switching) return;
    const read = async () => {
      const sessions = await api.listTerminals(tab.connId);
      updateLiveSessions(tab.connId, sessions);
      return sessions.find((s) => s.id === tab.sessionId)?.agent?.settings ?? null;
    };
    /** 隔一会儿读一次，直到 ok 或者超时 */
    const until = async (ok: (s: AgentSettings | null) => boolean, ms: number) => {
      for (const started = Date.now(); Date.now() - started < ms;) {
        await new Promise((r) => window.setTimeout(r, 250));
        const s = await read().catch(() => null);
        if (ok(s)) return s;
      }
      return null;
    };
    setSwitching({ tabKey: tab.key, what });
    try {
      if (what === "mode") {
        const label = choiceLabel(modeChoices(kind), id);
        let mode = tabAgent(tab)?.settings?.mode ?? null;
        const start = mode;
        // 轮一圈最多五档；每按一下等它真变了再按下一下，回到起点说明这一档这次启动没开
        for (let i = 0; mode && mode !== id && i < 6; i++) {
          handle.keys("\x1b[Z");
          const before = mode;
          mode = (await until((s) => !!s?.mode && s.mode !== before, 2000))?.mode ?? null;
          if (mode === start) break;
        }
        if (mode !== id)
          toast.notice(t("切不到{{label}}", { label }), {
            warning: true,
            description: kind === "claude" && id === "bypassPermissions" ? t("启动 Claude Code 时没加 --dangerously-skip-permissions，这一档不在轮换里") : t("终端里看看现在是什么情况"),
          });
      } else {
        handle.paste(`/${what} ${id}`);
        window.setTimeout(() => handle.enter(), 80);
        // Claude Code 切完显示“Opus 5.5”，按别名开头对；ZCode 显示的就是“提供方/模型”
        const model = (m: string | null | undefined) => (kind === "claude" ? !!m?.toLowerCase().startsWith(id) : m?.toLowerCase() === id.toLowerCase());
        const done = (s: AgentSettings | null) => (what === "model" ? model(s?.model) : s?.effort === id);
        if (!(await until(done, 4000))) {
          const name = tabAgent(tab)?.name ?? "AI";
          toast.notice(what === "model" ? t("没切到 {{value}}", { value: choiceLabel(CLAUDE_MODELS, id)?.split("/").pop() }) : t("思考强度没切到{{value}}", { value: choiceLabel(claudeEfforts(), id) }), {
            warning: true,
            description: t("终端里看看 {{name}} 的提示，可能这个账号或模型不支持", { name }),
          });
          handle.focus();
        }
      }
    } finally {
      setSwitching(null);
    }
  };
  // ⌘L（Windows 是 Ctrl+Shift+L）在终端和输入框之间切换；收起来时按它重新打开。
  // 在捕获阶段处理，终端拿不到这个按键
  const composerKeyRef = useRef<(e: KeyboardEvent) => void>(() => {});
  composerKeyRef.current = (e: KeyboardEvent) => {
    const hit = e.key.toLowerCase() === "l" && !e.altKey && (isMac ? e.metaKey && !e.ctrlKey && !e.shiftKey : e.ctrlKey && e.shiftKey && !e.metaKey);
    if (!hit || !activeAgent || !activeTab) return;
    e.preventDefault();
    e.stopPropagation();
    if (composerHidden) {
      hideComposer(false);
      window.requestAnimationFrame(() => composerRef.current?.focus());
    } else if (document.activeElement === composerRef.current) {
      termHandles.current.get(activeTab.key)?.focus();
    } else {
      composerRef.current?.focus();
    }
  };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => composerKeyRef.current(e);
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, []);
  // One path snapshot per live connection, shared by the sidebar and status bar.
  const liveConnectionKey = [...new Set([
    ...tabs.filter((tab) => tab.state !== "closed").map((tab) => tab.connId),
    ...(sessionTarget ? [sessionTarget.connId] : []),
    // 本机那条是常驻的：侧边栏的“本机”随时要显示它的会话
    ...(ov?.local ? [ov.local.conn_id] : []),
  ])].sort((a, b) => a - b).join(",");
  const updateLiveSessions = useCallback((connId: number, sessions: TerminalSession[]) => {
    setLiveSessions((current) => ({
      ...current,
      [connId]: { sessions, error: current[connId]?.error ?? null },
    }));
  }, []);
  // 一条连接只轮询一次，底部栏、侧边栏和标签共同消费同一个快照。
  useEffect(() => {
    if (!liveConnectionKey) return;
    return pollConnections(
      liveConnectionKey.split(",").map(Number),
      (connId) => api.listTerminals(connId),
      (connId, sessions) => setLiveSessions((current) => ({ ...current, [connId]: { sessions, error: null } })),
      (connId, error) => setLiveSessions((current) => ({
        ...current,
        [connId]: { sessions: current[connId]?.sessions ?? null, error: String(error) },
      })),
    );
  }, [liveConnectionKey, sessionsRev]);
  useEffect(() => {
    if (!liveConnectionKey) return;
    return pollConnections(
      liveConnectionKey.split(",").map(Number),
      (connId) => api.pathInfo(connId),
      (connId, path) => setPaths((current) => ({ ...current, [connId]: path })),
      () => { /* Keep the last sample until a refresh or disconnect. */ },
    );
  }, [liveConnectionKey]);

  const addTab = (connId: number, info: RemoteInfo, code: string | null, sessionId?: string, keepConnection = false): number => {
    if (sessionTarget && sessionTarget.connId !== connId && !tabs.some((tab) => tab.connId === sessionTarget.connId))
      void api.disconnect(sessionTarget.connId).catch((e) => toast.error(String(e)));
    const existing = sessionId ? tabs.find((tab) => tab.info.endpoint_id === info.endpoint_id && tab.sessionId === sessionId && (tab.state === "open" || tab.state === "opening")) : null;
    if (existing) {
      if (!keepConnection && existing.connId !== connId && !tabs.some((tab) => tab.connId === connId))
        void api.disconnect(connId).catch((e) => toast.error(String(e)));
      setActiveKey(existing.key); setSessionTarget(null); setShowSettings(false); return existing.key;
    }
    // A restored session gets a fresh view; remove the stale disconnected view of that same session.
    setSessionTarget(null);
    setShowSettings(false);
    const key = tabSeq.current++;
    setTabs((ts) => [
      ...ts.filter((tab) => !sessionId || tab.info.endpoint_id !== info.endpoint_id || tab.sessionId !== sessionId),
      { key, connId, info, code, state: "opening", note: null, sessionId },
    ]);
    setActiveKey(key);
    return key;
  };
  const runCollaborationOnboarding = (connId: number, drafts: CollaborationDraft[], disconnectAfter = false) => {
    setShowCollaboration(false);
    for (const draft of drafts) pendingCollaborationDrafts.current.delete(endpointKey(draft.endpoint));
    const signal = onboardingController.current.signal;
    toast.notice(t("正在接入 {{length}} 个会话", { length: drafts.length }), { description: t("等待会话登记确认；需要授权时会在目标会话中提示。") });
    const requests = drafts.map((draft) => {
      const key = `${draft.endpoint.deviceId}:${draft.requestId}`;
      const record = () => {
        if (!draft.source || signal.aborted) return;
        try {
          rememberRelation({ ownerId: draft.ownerId, coordinatorId: draft.coordinatorId, projectId: draft.projectId },
            { source: draft.source, destination: draft.endpoint });
        } catch { toast.error(t("会话已接入，但连线记录未能保存")); }
      };
      const existing = onboardingInFlight.current.get(key);
      if (existing) return existing.then(record);
      const request = (async () => {
        // 优先走免打扰直绑（由目标设备自动登记、保活并在空闲时唤醒执行任务）
        if (draft.endpoint.terminalId) {
          const coord = draft.coordinatorId === draft.endpoint.deviceId ? null : draft.coordinatorId;
          try {
            await api.collabBindTerminal(
              connId,
              coord,
              draft.projectId,
              draft.endpoint.terminalId,
              draft.endpoint.sessionName ?? draft.endpoint.deviceName,
              draft.endpoint.agentKind ?? "",
            );
            return;
          } catch (bindError) {
            if (!String(bindError).includes("unsupported_capability")) throw bindError;
          }
        }
        await connectCollaborationSession(draft, {
          signal,
          read: async () => {
            const target = draft.coordinatorId === draft.ownerId ? null : draft.coordinatorId;
            const [sessions, members] = await Promise.all([
              api.collabRequest(target, draft.projectId, { type: "sessions_list" }),
              api.collabRequest(target, draft.projectId, { type: "members_list" }),
            ]);
            return {
              sessions: expectCollaboration(sessions, "sessions").sessions,
              members: expectCollaboration(members, "members").members,
            };
          },
          send: () => {
            if (!draft.endpoint.agentKind) throw new Error(t("未识别目标 AI，未发送接入请求"));
            return api.sendAgentMessage(connId, draft.endpoint.terminalId!, draft.endpoint.agentKind, draft.requestId, draft.prompt);
          },
          wait: () => new Promise<void>((resolve) => window.setTimeout(resolve, 2000)),
        });
      })().then(record).finally(() => onboardingInFlight.current.delete(key));
      onboardingInFlight.current.set(key, request);
      return request;
    });
    void Promise.allSettled(requests).then((results) => {
      if (signal.aborted) return;
      const failed = results.flatMap((result, index) => result.status === "rejected" ?
        [`${drafts[index].endpoint.sessionName ?? t("会话")}：${String(result.reason)}`] : []);
      if (!failed.length) toast.success(t("{{length}} 个会话已接入协作", { length: results.length }));
      else toast.notice(t("已确认接入 {{value}}/{{length}} 个会话", { value: results.length - failed.length, length: results.length }), {
        warning: true, description: failed.join("\n"),
        action: { label: t("查看协作"), onPress: () => setShowCollaboration(true) },
      });
      refresh();
    }).finally(() => {
      if (disconnectAfter) void api.disconnect(connId).catch((e) => toast.error(String(e)));
    });
  };
  const openCollaborationDrafts = (connId: number, info: RemoteInfo, code: string | null, drafts: CollaborationDraft[]) => {
    const needsConnection = tabs.some((tab) => tab.connId === connId) || drafts.some(({ endpoint }) =>
      !tabs.some((tab) => tab.info.endpoint_id === endpoint.deviceId && tab.sessionId === endpoint.terminalId &&
        (tab.state === "open" || tab.state === "opening")));
    // Reusing one tab must not disconnect a connection needed by another tab in this batch.
    for (const draft of drafts) addTab(connId, info, code, draft.endpoint.terminalId, true);
    runCollaborationOnboarding(connId, drafts, !needsConnection);
  };

  /** 连接后执行用户指定的会话操作；清除操作已在会话菜单中确认。 */
  const pendingOpen = useRef<{
    endpointId: string;
    sessionId: string | null;
    clear?: boolean;
    /** 连上后打开这个会话的分享面板，值是会话显示的名字 */
    share?: string;
  } | null>(null);

  const onConnected = (
    connId: number,
    info: RemoteInfo,
    code: string | null,
    path: PathInfo,
  ) => {
    setPaths((m) => ({ ...m, [connId]: path }));
    const pending = pendingOpen.current;
    pendingOpen.current = null;
    // 连上才知道对方只分享了会话，新建不了：改成看分享来的会话
    const cantCreate = !!info.limited && !!pending && pending.sessionId === null;
    if (window.__ptTest) addTab(connId, info, code);
    // 用分享链接连上的：直接打开那个会话
    else if (info.shared_session) addTab(connId, info, code, info.shared_session);
    else if (pending && !pending.clear && pending.share === undefined && !cantCreate && pending.endpointId === info.endpoint_id) {
      const drafts = [...pendingCollaborationDrafts.current.values()].filter((draft) => draft.endpoint.deviceId === info.endpoint_id);
      if (drafts.length) openCollaborationDrafts(connId, info, code, drafts);
      else addTab(connId, info, code, pending.sessionId ?? undefined);
    } else {
      if (sessionTarget && sessionTarget.connId !== connId && sessionTarget.connId !== ov?.local?.conn_id && !tabs.some((tab) => tab.connId === sessionTarget.connId))
        void api.disconnect(sessionTarget.connId).catch((e) => toast.error(String(e)));
      setSessionTarget({ connId, info, code });
      if (cantCreate) toast.notice(t("对方只分享了会话给你，不能新建会话"));
      if (pending?.share !== undefined) {
        if (pending.endpointId !== info.endpoint_id || !pending.sessionId) toast.error(t("连接的设备和要分享的会话对不上，没有分享"));
        else setShareTarget({ connId, sessionId: pending.sessionId, label: pending.share });
      }
      if (pending?.clear) {
        if (pending.endpointId !== info.endpoint_id || !pending.sessionId) {
          toast.error(t("连接的设备与待清除会话不一致，未执行清除"));
        } else {
          const sessionId = pending.sessionId;
          void api.endTerminal(connId, sessionId).then(() => {
            sessionEnded(info.endpoint_id, sessionId);
            refresh();
            toast.success(t("会话已清除"));
          }).catch((error) => toast.error(t("清除会话失败：{{error}}", { error: String(error) })));
        }
      }
    }
    setShowSettings(false);
    refresh();
    toast.success(t("已连接 {{name}}", { name: info.name }));
  };

  const connection = useConnection({
    onConnected,
    onOpenChange: (open, fail) => {
      setShowConnect(open);
      // 分享的会话打不开，面板没弹出来：之前点的会话不再自动打开
      if (!open && fail) { pendingOpen.current = null; pendingCollaborationDrafts.current.clear(); }
    },
  });
  openShareLinkRef.current = (link) => void connection.doConnect(link, "");
  /** 断开的标签重新连上。分享来的会话连上后直接接回同一个，自己的照旧回到会话列表 */
  const reconnectTab = (tab: Tab) => {
    if (tab.sessionId && isForeignSession(tab.sessionId)) setPendingOpen(tab.info.endpoint_id, tab.sessionId);
    void connection.doConnect(tab.code ?? ov?.recent.find((device) => device.endpoint_id === tab.info.endpoint_id)?.code ?? tab.info.endpoint_id, "");
  };
  const sidebar = useSidebar();
  const updater = useUpdater();
  const scanNearby = async (reveal = false) => {
    if (reveal) {
      sidebar.show();
      setNearbyReveal((value) => value + 1);
    }
    if (scanPending.current) return;
    scanPending.current = true;
    setScanningNearby(true);
    try {
      const nearby = await api.scanNearby();
      setOv((current) => current ? { ...current, nearby } : current);
    } catch (error) {
      toast.error(t("扫描失败：{{error}}", { error: String(error) }));
    } finally {
      scanPending.current = false;
      setScanningNearby(false);
    }
  };

  /** 某台设备的会话被结束了：关掉对应的标签，各处会话列表重读 */
  const sessionEnded = (endpointId: string, id: string) => {
    const cleared = clearedSessions.current.get(endpointId) ?? new Set<string>();
    cleared.add(id);
    clearedSessions.current.set(endpointId, cleared);
    setOv((current) => current && withoutClearedSessions(current, clearedSessions.current));
    setSessionsRev((v) => v + 1);
    setTabs((current) => current.filter((tab) => tab.info.endpoint_id !== endpointId || tab.sessionId !== id));
    void api.refreshDevices().catch(() => { /* 下轮常规探测会继续同步缓存。 */ });
  };

  const closeTab = (key: number) => {
    const tab = tabs.find((tab) => tab.key === key);
    const rest = tabs.filter((tab) => tab.key !== key);
    // 这条连接上没有别的标签了就断开；会话页还开着时留给它，返回时它自己会断
    if (tab && !rest.some((other) => other.connId === tab.connId) && sessionTarget?.connId !== tab.connId)
      api.disconnect(tab.connId).catch((e) => toast.error(String(e)));
    setTabs(rest);
    if (activeKey === key) {
      // 先换到同一块里旁边的标签；这一块没别的了，换到别的块正在显示的那个
      const group = groupOf(paneView, key);
      const siblings = group?.tabs.filter((k) => k !== key) ?? [];
      const at = group ? group.tabs.indexOf(key) : -1;
      const other = groups(paneView).find((g) => g.id !== group?.id && g.active !== null)?.active ?? null;
      setActiveKey(siblings.length ? siblings[Math.max(0, at - 1)] : other ?? (rest.length ? rest[rest.length - 1].key : null));
    }
  };

  const setTabState = (key: number, status: TermStatus) => {
    const waiting = pendingTabReady.current.get(key);
    if (waiting) {
      pendingTabReady.current.delete(key);
      waiting.reject(new Error(status.type === "exited" ? t("终端视图已结束") : (status.reason ?? t("已脱离会话"))));
    }
    setTabs((ts) =>
      ts.map((tab) => {
        if (tab.key !== key || tab.state === "closed") return tab;
        if (status.type === "exited")
          return {
            ...tab,
            state: "exited",
            note: status.code != null
              ? t("终端视图已结束（退出码 {{code}}）", { code: status.code })
              : t("终端视图已结束"),
          };
        return { ...tab, state: "closed", note: status.reason ?? t("已脱离会话") };
      }),
    );
  };

  /** 拖进来的文件发给哪台设备：正在看的终端，或者正在看的会话页；终端里的还要在发完后把路径填进去，
   *  拖到 AI 输入框上的填进输入框 */
  const dropTarget = (at?: { x: number; y: number }): { info: RemoteInfo; termId?: number; draftKey?: number } | { blocked: string } => {
    if (showSettings) return { blocked: t("先回到终端，再把文件拖进来") };
    if (at && document.elementFromPoint(at.x, at.y)?.closest(".collab-panel, .collab-link-dialog"))
      return { blocked: t("请把文件拖到目标终端") };
    if ((sessionTarget ?? activeTab)?.info.limited) return { blocked: t("对方只分享了会话给你，不能传文件") };
    if (sessionTarget) return { info: sessionTarget.info };
    if (activeTab && (activeTab.state === "open" || activeTab.state === "opening")) {
      const box = composerRef.current?.closest(".agent-composer")?.getBoundingClientRect();
      // 拖放事件给的是物理像素，换成网页的坐标再比
      const x = (at?.x ?? -1) / window.devicePixelRatio, y = (at?.y ?? -1) / window.devicePixelRatio;
      if (!composerHidden && box && x >= box.left && x <= box.right && y >= box.top && y <= box.bottom) return { info: activeTab.info, draftKey: activeTab.key };
      return { info: activeTab.info, termId: activeTab.termId };
    }
    return { blocked: t("先打开一台设备的终端，再把文件拖进来") };
  };
  const dropTargetRef = useRef(dropTarget);
  dropTargetRef.current = dropTarget;
  /** 拖进终端或输入框的文件：传输编号 → 发完要填路径的终端或输入框 */
  const pendingInsert = useRef(new Map<string, { termId?: number; draftKey?: number; platform: string }>());

  const uploadToComposer = async () => {
    const target = activeTab;
    if (!target || target.state !== "open") return;
    try {
      const paths = await api.pickPaths(false);
      if (!paths.length) return;
      const id = await api.sendFiles(target.info.endpoint_id, paths);
      pendingInsert.current.set(id, { draftKey: target.key, platform: target.info.platform });
      // 小文件可能在登记回填目标前就传完，主动读一次确保路径能进入草稿。
      void api.transfers().then(setTransfers).catch(() => {});
    } catch (error) {
      toast.error(t("上传失败：{{error}}", { error: String(error) }));
    }
  };

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    void getCurrentWebview().onDragDropEvent(async (event) => {
      const e = event.payload;
      if (e.type === "leave") return setDropHint(null);
      const target = dropTargetRef.current("position" in e ? e.position : undefined);
      if (e.type === "enter" || e.type === "over") {
        return setDropHint("blocked" in target ? { blocked: target.blocked } : { name: target.info.name });
      }
      setDropHint(null);
      if ("blocked" in target) return toast.error(target.blocked);
      if (!e.paths.length) return;
      try {
        const id = await api.sendFiles(target.info.endpoint_id, e.paths);
        if (target.termId != null || target.draftKey != null)
          pendingInsert.current.set(id, { termId: target.termId, draftKey: target.draftKey, platform: target.info.platform });
      } catch (error) {
        toast.error(t("发不了：{{error}}", { error: String(error) }));
      }
    }).then((u) => { if (disposed) u(); else unlisten = u; }).catch(() => {});
    return () => { disposed = true; unlisten?.(); };
  }, []);

  // 拖进终端的文件发完了：把对方电脑上的路径填进那个终端，像本机拖文件进终端一样
  useEffect(() => {
    for (const [id, target] of pendingInsert.current) {
      const tab = transfers.find((x) => x.id === id);
      if (!tab || tab.finished_at == null) continue;
      pendingInsert.current.delete(id);
      if (tab.state !== "done" || !tab.paths.length) continue;
      const quoted = tab.paths.map((p) => shellQuote(p, target.platform)).join(" ") + " ";
      if (target.draftKey != null) {
        const key = target.draftKey;
        setDrafts((d) => ({ ...d, [key]: (d[key] ? d[key].replace(/\s*$/, " ") : "") + quoted }));
        // 传的时候切去别的标签了就不抢焦点，路径照样留在原来那个标签的草稿里
        if (activeTab?.key === key && !composerHidden && activeAgent) composerRef.current?.focus();
      } else if (target.termId != null) {
        void api.termInput(target.termId, quoted).catch(() => {});
      }
    }
  }, [transfers]);

  const respond = useCallback(
    async (req: IncomingRequest, allow: boolean, trust: boolean) => {
      await api.respond(req.id, allow, trust);
      setRequests((r) => r.filter((x) => x.id !== req.id));
      refresh();
    },
    [refresh],
  );
  if (window.__ptTest) window.__ptTest.respond = respond;

  const collaborationTerminals: CollaborationEndpoint[] = [];
  const deviceIds = new Set([
    ...(ov?.devices.map((device) => device.endpoint_id) ?? []), ...(ov?.endpoint_id ? [ov.endpoint_id] : []),
    ...tabs.map((tab) => tab.info.endpoint_id), ...(sessionTarget ? [sessionTarget.info.endpoint_id] : []),
  ]);
  for (const deviceId of deviceIds) {
    const target = deviceId === ov?.endpoint_id && ov.local ? { connId: ov.local.conn_id } :
      sessionTarget?.info.endpoint_id === deviceId ? sessionTarget :
      tabs.find((tab) => tab.info.endpoint_id === deviceId && tab.state !== "closed");
    const snapshot = target ? liveSessions[target.connId] : undefined;
    const device = ov?.devices.find((device) => device.endpoint_id === deviceId);
    const sessions = snapshot?.sessions && !snapshot.error ? snapshot.sessions :
      !target && device?.sessions_live && device.state === "online" ? device.sessions : [];
    const titles = sessionTitles(sessions);
    for (const session of sessions) {
      // 别人分享来的会话归开它的设备，不能接进协作
      if (!session.agent || (session.owner && deviceId !== ov?.endpoint_id)) continue;
      collaborationTerminals.push({
        deviceId, deviceName: ov?.remarks[deviceId]?.device || (deviceId === ov?.endpoint_id ? ov.name : ov?.recent.find((device) => device.endpoint_id === deviceId)?.name ?? deviceId.slice(0, 8)),
        terminalId: session.id, sessionName: ov?.remarks[deviceId]?.sessions[session.id] || titles.get(session.id) || session.agent.name,
        agentKind: session.agent.kind,
        cwd: session.details?.current_path ?? null,
        agentState: session.agent.state,
      });
    }
  }
  useEffect(() => {
    if (showCollaboration) return;
    for (const [deviceId, conn] of collabConnections.current) {
      const used = conn.connId === ov?.local?.conn_id
        || sessionTarget?.connId === conn.connId
        || tabs.some((tab) => tab.connId === conn.connId && tab.state !== "closed");
      if (!used) void api.disconnect(conn.connId).catch(() => {});
      collabConnections.current.delete(deviceId);
    }
  }, [showCollaboration, ov?.local?.conn_id, sessionTarget, tabs]);

  const canReachDevice = (deviceId: string) => {
    if (deviceId === ov?.endpoint_id && ov.local) return true;
    // 只靠分享连上的设备不能协作
    if ([...(sessionTarget ? [sessionTarget] : []), ...tabs.filter((tab) => tab.state !== "closed")]
      .some((target) => target.info.endpoint_id === deviceId && target.info.limited)) return false;
    if (sessionTarget?.info.endpoint_id === deviceId) return true;
    if (tabs.some((tab) => tab.info.endpoint_id === deviceId && tab.state !== "closed")) return true;
    if (collabConnections.current.has(deviceId)) return true;
    if (ov?.nearby.some((device) => device.endpoint_id === deviceId && device.online)) return true;
    if (ov?.devices.some((device) => device.endpoint_id === deviceId && device.state === "online")) return true;
    return false;
  };

  const resolveDeviceConnection = async (deviceId: string): Promise<{ connId: number; info: RemoteInfo; code: string | null }> => {
    if (deviceId === ov?.endpoint_id && ov.local) return { connId: ov.local.conn_id, info: ov.local.info, code: null };
    if (sessionTarget?.info.endpoint_id === deviceId) return sessionTarget;
    const openTab = tabs.find((tab) => tab.info.endpoint_id === deviceId && tab.state !== "closed");
    if (openTab) return { connId: openTab.connId, info: openTab.info, code: openTab.code };
    const cached = collabConnections.current.get(deviceId);
    if (cached) return cached;
    const inflight = collabConnecting.current.get(deviceId);
    if (inflight) return inflight;
    const nearby = ov?.nearby.find((device) => device.endpoint_id === deviceId && device.online);
    const recent = ov?.recent.find((device) => device.endpoint_id === deviceId);
    const target = nearby?.endpoint_id ?? recent?.code;
    if (!target) throw new Error(t("此设备还未连接，请先连接设备"));
    const pending = api.connect(target, null).then((c) => {
      const conn = { connId: c.conn_id, info: c.info, code: c.code };
      collabConnections.current.set(deviceId, conn);
      setPaths((m) => ({ ...m, [c.conn_id]: c.path }));
      return conn;
    }).catch((e) => {
      const f = e as { message?: string };
      throw new Error(f?.message ?? String(e));
    }).finally(() => { collabConnecting.current.delete(deviceId); });
    collabConnecting.current.set(deviceId, pending);
    return pending;
  };

  const listInstalledAgents = async (deviceId: string, refreshList = false): Promise<InstalledAgent[]> => {
    if (!refreshList && installedAgentsCache.current.has(deviceId)) {
      return installedAgentsCache.current.get(deviceId)!;
    }
    const conn = await resolveDeviceConnection(deviceId);
    const agents = await api.installedAgents(conn.connId, refreshList);
    installedAgentsCache.current.set(deviceId, agents);
    return agents;
  };

  const listDeviceDir = async (deviceId: string, path: string) => {
    const conn = await resolveDeviceConnection(deviceId);
    return api.listDir(conn.connId, path);
  };

  const inspectDeviceGit = async (deviceId: string, path: string) => {
    if (!path.trim()) return null;
    try {
      const conn = await resolveDeviceConnection(deviceId);
      const status = await api.gitStatus(conn.connId, path);
      if (!status?.top) return null;
      return {
        repo: shortWorkdir(status.top) ?? status.top,
        branch: status.branch ?? null,
        top: status.top,
      };
    } catch {
      return null;
    }
  };

  const launchAgentOnDevice = async ({ deviceId, agent, cwd, onboard }: CollaborationLaunchRequest) => {
    const conn = await resolveDeviceConnection(deviceId);
    // 移交临时连接到新终端标签，避免关抽屉时误断
    if (collabConnections.current.get(deviceId)?.connId === conn.connId) {
      collabConnections.current.delete(deviceId);
    }
    const tabKey = addTab(conn.connId, conn.info, conn.code, undefined, true);
    setShowCollaboration(false);
    toast.notice(t("正在 {{device}} 上启动 {{name}}…", { device: ov?.remarks[deviceId]?.device || conn.info.name, name: agent.name }));
    const signal = onboardingController.current.signal;
    const sleep = (ms: number) => new Promise<void>((resolve, reject) => {
      if (signal.aborted) return reject(signal.reason ?? new Error("aborted"));
      const id = window.setTimeout(() => { signal.removeEventListener("abort", onAbort); resolve(); }, ms);
      const onAbort = () => { window.clearTimeout(id); reject(signal.reason ?? new Error("aborted")); };
      signal.addEventListener("abort", onAbort, { once: true });
    });
    try {
      const sessionId = await new Promise<string>((resolve, reject) => {
        const timer = window.setTimeout(() => {
          pendingTabReady.current.delete(tabKey);
          reject(new Error(t("打开终端超时")));
        }, 20_000);
        pendingTabReady.current.set(tabKey, {
          resolve: (id) => { window.clearTimeout(timer); resolve(id); },
          reject: (err) => { window.clearTimeout(timer); reject(err); },
        });
      });
      const waitFor = async (predicate: (session: TerminalSession) => boolean, timeoutMs: number, intervalMs = 400) => {
        const deadline = Date.now() + timeoutMs;
        while (Date.now() < deadline) {
          signal.throwIfAborted();
          const list = await api.listTerminals(conn.connId);
          const found = list.find((item) => item.id === sessionId);
          if (found && predicate(found)) return found;
          await sleep(intervalMs);
        }
        return null;
      };
      const readyShell = await waitFor((item) => item.details?.shell_ready === true, 15_000, 350);
      if (!readyShell) throw new Error(t("终端准备超时，请在终端里手动启动 {{name}}", { name: agent.name }));
      if (cwd) {
        await api.changeDir(conn.connId, sessionId, cwd);
        await sleep(300);
        const afterCd = await waitFor((item) => item.details?.shell_ready === true, 6_000, 350);
        if (!afterCd) throw new Error(t("切换目录超时，请检查终端状态"));
      }
      await api.launchAgent(conn.connId, sessionId, agent.kind, false);
      setSessionsRev((rev) => rev + 1);
      if (!onboard) {
        toast.success(t("已在 {{device}} 上启动 {{name}}", { device: ov?.remarks[deviceId]?.device || conn.info.name, name: agent.name }));
        return;
      }
      const startedAgent = await waitFor((item) => item.agent?.kind === agent.kind, 30_000, 500);
      if (!startedAgent) {
        toast.notice(t("{{name}} 已启动，尚未检测到进程就绪", { name: agent.name }), {
          warning: true,
          description: t("等终端里的 AI 完全启动后，可在协作面板的「设备」页点「接入」。"),
          action: { label: t("查看协作"), onPress: () => setShowCollaboration(true) },
        });
        return;
      }
      const dirTag = shortWorkdir(cwd ?? startedAgent.details?.current_path);
      const label = dirTag ? `${agent.name} · ${dirTag}` : agent.name;
      const coord = onboard.coordinatorId === deviceId ? null : onboard.coordinatorId;
      try {
        await api.collabBindTerminal(conn.connId, coord, onboard.projectId, sessionId, label, agent.kind);
        refresh();
        toast.notice(t("{{name}} 已启动并接入协作", { name: agent.name }), {
          description: t("已自动保活；有新任务且 AI 空闲时会自动唤醒执行。"),
          action: { label: t("查看协作"), onPress: () => setShowCollaboration(true) },
        });
        return;
      } catch (bindError) {
        if (!String(bindError).includes("unsupported_capability")) throw bindError;
      }
      // 旧版对端没有 collab_bridge_v1 时，回退到等空闲后向终端发送接入指令
      const readyAgent = await waitFor((item) => item.agent?.kind === agent.kind && item.agent.state === "idle", 90_000, 700);
      if (!readyAgent) {
        toast.notice(t("{{name}} 已启动，尚未完成自动接入", { name: agent.name }), {
          warning: true,
          description: t("如果终端正在等待登录或授权，处理完后可在协作面板的「设备」页点「接入」。"),
          action: { label: t("查看协作"), onPress: () => setShowCollaboration(true) },
        });
        return;
      }
      await sleep(900);
      const endpoint: CollaborationEndpoint = {
        deviceId,
        deviceName: ov?.remarks[deviceId]?.device || conn.info.name,
        terminalId: sessionId,
        sessionName: label,
        agentKind: agent.kind,
        cwd: cwd ?? readyAgent.details?.current_path ?? null,
        agentState: "idle",
      };
      const drafts = registrationDrafts(onboard.projectId, onboard.coordinatorId, onboard.ownerId, [endpoint]);
      runCollaborationOnboarding(conn.connId, drafts, false);
    } catch (e) {
      if (signal.aborted) return;
      toast.error(t("启动 {{name}} 失败：{{error}}", { name: agent.name, error: String(e) }));
    }
  };

  const bindCollaborationEndpoint = async (draft: CollaborationDraft): Promise<CollaborationSession | null> => {
    const { endpoint } = draft;
    if (!endpoint.terminalId) throw new Error(t("请先选择目标 AI 会话"));
    const conn = await resolveDeviceConnection(endpoint.deviceId);
    const coord = draft.coordinatorId === endpoint.deviceId ? null : draft.coordinatorId;
    try {
      const session = await api.collabBindTerminal(
        conn.connId,
        coord,
        draft.projectId,
        endpoint.terminalId,
        endpoint.sessionName ?? endpoint.deviceName,
        endpoint.agentKind ?? "",
      );
      if (draft.source) {
        try {
          rememberRelation({ ownerId: draft.ownerId, coordinatorId: draft.coordinatorId, projectId: draft.projectId },
            { source: draft.source, destination: endpoint });
        } catch { /* ignore relation persistence failure */ }
      }
      toast.success(t("{{name}} 已接入协作（将自动保活并接收任务）", { name: session.name }));
      refresh();
      return session;
    } catch (e) {
      if (String(e).includes("unsupported_capability")) return null;
      throw e;
    }
  };

  const wakeCollaborationSession = async (session: CollaborationSession) => {
    try {
      const conn = await resolveDeviceConnection(session.device_id);
      await api.collabWakeTerminal(conn.connId, session.project_id, session.terminal?.terminal_id ?? "");
    } catch {
      // 远端后台桥接每 3 秒也会自行拉取唤醒，这里静默容错
    }
  };

  const openCollaborationSessionTerminal = async (session: CollaborationSession) => {
    const conn = await resolveDeviceConnection(session.device_id);
    if (collabConnections.current.get(session.device_id)?.connId === conn.connId) {
      collabConnections.current.delete(session.device_id);
    }
    addTab(conn.connId, conn.info, conn.code, session.terminal?.terminal_id, true);
    setShowCollaboration(false);
  };

  const prepareCollaboration = (drafts: CollaborationDraft[]) => {
    const endpoint = drafts[0]?.endpoint;
    if (!endpoint || drafts.some((draft) => !draft.endpoint.terminalId)) throw new Error(t("请先选择目标 AI 会话"));
    if (drafts.some((draft) => draft.endpoint.deviceId !== endpoint.deviceId)) throw new Error(t("接入会话必须属于同一台设备"));
    if (connection.busy) throw new Error(t("设备正在连接，请稍后重试"));
    const local = ov?.local;
    const target = endpoint.deviceId === ov?.endpoint_id && local ? { connId: local.conn_id, info: local.info, code: null } :
      sessionTarget?.info.endpoint_id === endpoint.deviceId ? sessionTarget :
      tabs.find((tab) => tab.info.endpoint_id === endpoint.deviceId && tab.state !== "closed");
    const nearby = ov?.nearby.find((device) => device.endpoint_id === endpoint.deviceId && device.online);
    const recent = ov?.recent.find((device) => device.endpoint_id === endpoint.deviceId);
    if (!target && !nearby && !recent) throw new Error(t("此设备还未连接，请先连接设备"));
    pendingCollaborationDrafts.current = new Map(drafts.map((draft) => [endpointKey(draft.endpoint), draft]));
    pendingOpen.current = null;
    if (target) {
      openCollaborationDrafts(target.connId, target.info, target.code, drafts);
    }
    else {
      pendingOpen.current = { endpointId: endpoint.deviceId, sessionId: endpoint.terminalId! };
      if (nearby) void connection.connectLan(nearby);
      else if (recent) void connection.doConnect(recent.code, "");
    }
  };

  // 侧边栏和首页设备卡片共用：连接、看会话、连上后要打开的会话
  const connectByCode = (code: string) => void connection.doConnect(code, connection.password);
  const connectLan = (device: NearbyDevice) => void connection.connectLan(device);
  const setPendingOpen = (endpointId: string, sessionId: string | null) => {
    pendingCollaborationDrafts.current.clear();
    pendingOpen.current = { endpointId, sessionId };
  };
  const showSessions = (target: SessionTarget) => {
    if (sessionTarget && sessionTarget.connId !== target.connId && sessionTarget.connId !== ov?.local?.conn_id && !tabs.some((tab) => tab.connId === sessionTarget.connId))
      void api.disconnect(sessionTarget.connId).catch((e) => toast.error(String(e)));
    setSessionTarget(target);
    setShowSettings(false);
  };
  // ---- 分屏 ----
  const paneBase = normalize(paneLayout, tabs.map((tab) => tab.key), focusGroup.current);
  const paneView = activeKey !== null && tabs.some((tab) => tab.key === activeKey) ? activate(paneBase, activeKey) : paneBase;
  const paneList = groups(paneView);
  const split = paneList.length > 1;
  const focusedGroup = activeKey !== null ? groupOf(paneView, activeKey) : null;
  if (focusedGroup) focusGroup.current = focusedGroup.id;
  if (activeKey !== null) lastActive.current = activeKey;
  const paneRects = rects(paneView);
  const tabByKey = new Map(tabs.map((tab) => [tab.key, tab]));
  const groupTabs = (ids: number[]) => ids.map((k) => tabByKey.get(k)).filter((tab): tab is Tab => !!tab);
  // 没分屏时顶上那排就是唯一一块的标签，顺序跟着拖动走
  const topTabs = split ? [] : groupTabs(paneList[0]?.tabs ?? []);
  // 开、关标签以后布局跟着对一遍，存回去
  useEffect(() => {
    if (JSON.stringify(paneView) !== JSON.stringify(paneLayout)) setPaneLayout(paneView);
  });
  /** 终端在分屏里的位置：比例换成百分比，分屏时空出上面那排标签 */
  const paneStyle = (r: Rect): CSSProperties => ({
    left: `${r.x * 100}%`,
    top: `calc(${r.y * 100}% + ${PANE_BAR}px)`,
    width: `${r.w * 100}%`,
    height: `calc(${r.h * 100}% - ${PANE_BAR}px)`,
    right: "auto",
    bottom: "auto",
  });
  /** 指针在终端区的哪一块、哪一边；拖到自己这块的中间（等于没动）是 null */
  const paneDropAt = (x: number, y: number, key: number): { group: number; zone: PaneZone } | null => {
    const box = terminalsRef.current?.getBoundingClientRect();
    if (!box) return null;
    const bar = split ? PANE_BAR : 0;
    for (const g of paneList) {
      const r = paneRects.get(g.id);
      if (!r) continue;
      const left = box.left + r.x * box.width;
      const top = box.top + r.y * box.height;
      const width = r.w * box.width;
      const height = r.h * box.height;
      if (x < left || x > left + width || y < top || y > top + height) continue;
      // 拖到别的块的标签栏上：挪进那一块
      if (y < top + bar) return g.tabs.includes(key) ? null : { group: g.id, zone: "center" };
      const only = g.tabs.length === 1 && g.tabs[0] === key;
      const zone = zoneAt({ left, top: top + bar, width, height: height - bar }, x, y, paneList.length < MAX_GROUPS && !only);
      if (zone === "center" && g.tabs.includes(key)) return null;
      return { group: g.id, zone };
    }
    return null;
  };
  const dropTab = (key: number, p: { x: number; y: number }) => {
    const d = paneDropAt(p.x, p.y, key);
    if (!d) return;
    setPaneLayout(d.zone === "center" ? moveTo(paneView, key, d.group) : splitWith(paneView, d.group, d.zone, key, paneSeq.current++));
    setActiveKey(key);
  };
  /** 按住标签拖：在这排标签里换位置，拖出去分屏或挪到别的块。group 是这排标签属于哪一块，顶上那排是 0 */
  const dragTab = (e: ReactPointerEvent, tab: Tab, group: number, list: HTMLElement | null | undefined) => {
    if (!list) return;
    beginTabDrag(e, {
      key: tab.key,
      list,
      onStart: () => setDraggingTab(tab.key),
      onIndicator: (x) => {
        setTabDropX(x);
        setTabDropGroup(x === null ? null : group);
      },
      onOutside: (p) => setPaneDrop(p ? paneDropAt(p.x, p.y, tab.key) : null),
      onReorder: (index) => {
        const target = group === 0 ? paneList[0]?.id : group;
        if (target !== undefined) setPaneLayout(moveTo(paneView, tab.key, target, index));
        setActiveKey(tab.key);
      },
      onDropOutside: (p) => dropTab(tab.key, p),
      onEnd: () => {
        setDraggingTab(null);
        setPaneDrop(null);
      },
    });
  };
  /** 拖分隔线改两边的大小 */
  const dragDivider = (e: ReactPointerEvent, d: Divider) => {
    const box = terminalsRef.current?.getBoundingClientRect();
    if (!box || e.button !== 0) return;
    e.preventDefault();
    const cls = d.dir === "row" ? "pane-resizing-x" : "pane-resizing-y";
    document.body.classList.add(cls);
    const move = (ev: PointerEvent) => {
      const ratio = d.dir === "row"
        ? (ev.clientX - box.left - d.area.x * box.width) / (d.area.w * box.width)
        : (ev.clientY - box.top - d.area.y * box.height) / (d.area.h * box.height);
      setPaneLayout((l) => setRatio(l, d.path, ratio));
    };
    const up = () => {
      window.removeEventListener("pointermove", move, true);
      window.removeEventListener("pointerup", up, true);
      document.body.classList.remove(cls);
    };
    window.addEventListener("pointermove", move, true);
    window.addEventListener("pointerup", up, true);
  };
  const tabDot = (tab: Tab) => (
    <span
      className="status-dot"
      data-kind={tab.state === "open" || tab.state === "opening" ? (paths[tab.connId]?.kind ?? "unknown") : "off"}
    />
  );

  // 标签的名字（读屏用；看得见的标题由 TabTitle 读实时的备注）：和侧边栏一样，会话备注 > 设备备注 > 设备名
  const tabLabel = (tab: { info: RemoteInfo; sessionId?: string }) => {
    const r = ov?.remarks[tab.info.endpoint_id];
    return (tab.sessionId && r?.sessions[tab.sessionId]?.trim()) || r?.device?.trim() || tab.info.name;
  };
  // 只靠分享连上的设备不能新建终端，加号改成新建连接
  const canNewTerminal = !!activeTab && activeTab.state !== "closed" && !activeTab.info.limited;
  /** 能不能分享这个标签里的会话：本机的都行，远程的只有自己开的 */
  const canShareTab = (tab: Tab) => !!tab.sessionId && (isLocalTab(tab) || (!tab.info.limited && !isForeignSession(tab.sessionId)));
  /** 会话在分享面板里显示的名字，和侧边栏一样 */
  const sessionLabel = (tab: Tab) => (tab.sessionId && (ov?.remarks[tab.info.endpoint_id]?.sessions[tab.sessionId]?.trim()
    || sessionTitles(liveSessions[tab.connId]?.sessions ?? []).get(tab.sessionId))) || t("会话");
  const homeList = homeDevices(ov);
  // 每台设备正连着的连接：正在看它的会话页优先，其次开着的终端标签
  const homeTargets = new Map<string, SessionTarget>();
  for (const tab of tabs) {
    if (tab.state !== "closed" && !homeTargets.has(tab.info.endpoint_id)) homeTargets.set(tab.info.endpoint_id, tab);
  }
  if (sessionTarget) homeTargets.set(sessionTarget.info.endpoint_id, sessionTarget);

  return (
    <RemarksProvider snapshot={ov?.remarks}>
    <CollaborationProvider overview={ov} terminals={collaborationTerminals} transfers={transfers} open={showCollaboration}
      paused={showSplash && !showCollaboration}
      onOpenChange={setShowCollaboration} onPrepare={prepareCollaboration} onBindEndpoint={bindCollaborationEndpoint}
      wakeSession={wakeCollaborationSession} openSessionTerminal={openCollaborationSessionTerminal}
      canReachDevice={canReachDevice} listInstalledAgents={listInstalledAgents}
      listDeviceDir={listDeviceDir} inspectDeviceGit={inspectDeviceGit} launchAgent={launchAgentOnDevice}>
    <CollaborationPorts>
    <div className="app-shell">
      <AppBackdrop />
      {showSplash && (
        <SplashScreen
          onFadeStart={handleSplashFadeStart}
          onDone={handleSplashDone}
        />
      )}
      <DynamicIsland updater={updater} transfers={transfers} />
      <Titlebar
        ov={ov}
        onKick={(session) => void api.kick(session.session).then(refresh).catch((e) => toast.error(String(e)))}
        onRefresh={refresh}
        localDeviceOpen={showLocalDevice}
        onLocalDeviceOpenChange={setShowLocalDevice}
        onDiag={() => setShowDiag(true)}
        onSettings={() => { setShowCollaboration(false); setShowSettings(true); }}
        settingsEnabled={!!ov}
        sidebarOpen={sidebar.open}
        onBack={showSettings ? () => setShowSettings(false) : undefined}
        onToggleSidebar={sidebar.toggle}
        connectionAction={
          <>
            <CollaborationTitlebarButton
              active={showCollaboration}
              onPress={() => { setShowSettings(false); setShowCollaboration((value) => !value); }}
            />
            <ConnectionPopover
              connection={connection}
              ownCode={ov?.code ?? null}
              open={showConnect}
              onOpenChange={(open) => {
                setShowConnect(open);
                // 关掉面板就回到输设备码，下次从加号打开不会还停在局域网设备上
                if (!open) {
                  connection.setLanTarget(null);
                  // 没连上就关了面板：之前点的会话不再自动打开
                  if (!connection.busy) { pendingOpen.current = null; pendingCollaborationDrafts.current.clear(); }
                }
              }}
            />
          </>
        }
      />
      {!showSettings && <ConnectionSidebar
        ov={ov}
        liveSessions={liveSessions}
        onSessionEnded={sessionEnded}
        onSessionsChanged={() => setSessionsRev((v) => v + 1)}
        onSessionsLocalChange={updateLiveSessions}
        onPendingOpen={setPendingOpen}
        onPendingClear={(endpointId, sessionId) => {
          pendingCollaborationDrafts.current.clear();
          pendingOpen.current = { endpointId, sessionId, clear: true };
        }}
        onPendingShare={(endpointId, sessionId, label) => {
          pendingCollaborationDrafts.current.clear();
          pendingOpen.current = { endpointId, sessionId, share: label };
        }}
        onShareSession={setShareTarget}
        busy={connection.busy}
        open={sidebar.open}
        scanning={scanningNearby}
        nearbyReveal={nearbyReveal}
        onScanNearby={() => void scanNearby()}
        tabs={tabs}
        paths={paths}
        activeKey={activeKey}
        sessionTarget={sessionTarget}
        forwards={forwards}
        reverses={reverses}
        clipSyncEndpoints={clipSyncEndpoints}
        onToggleClipSync={(endpointId, connId, deviceName) => void toggleClipSync(endpointId, connId, deviceName)}
        onForwardsChanged={refreshForwards}
        onOpenSession={(target, id) => addTab(target.connId, target.info, target.code, id)}
        onShowSessions={showSessions}
        onSelectTab={(key) => {
          clearSessionTarget();
          setActiveKey(key); setShowSettings(false);
        }}
        onConnect={connectByCode}
        onConnectLan={connectLan}
        onHopConnected={(res) => onConnected(res.conn_id, res.info, res.code, res.path)}
        onRefresh={refresh}
        plugins={sidebarPlugins}
        activePluginId={activeKey === null && pluginView ? activePluginId : null}
        onOpenPlugin={openPlugin}
      />}
      <main className={cn("workspace", showSettings && "workspace-full-width")}>
        {overviewError && (
          <div className="workspace-notice">
            <Alert variant="destructive">
              <AlertTitle>{t("无法读取设备信息")}</AlertTitle>
              <AlertDescription>
                {overviewError}
                <Button variant="outline" size="sm" onClick={refresh}>
                  {t("重试")}
                </Button>
              </AlertDescription>
            </Alert>
          </div>
        )}
        {showSettings && ov && (
          <SettingsPage ov={ov} onChanged={refresh} updater={updater} onOpenDiag={() => setShowDiag(true)} onOpenPlugin={openPlugin} />
        )}
        {!showSettings && <CollaborationDrawer />}
        {!showSettings && sessionTarget && (
          <RemoteSessions
            key={sessionTarget.connId}
            target={sessionTarget}
            local={sessionTarget.connId === ov?.local?.conn_id}
            snapshot={liveSessions[sessionTarget.connId]}
            onRefresh={() => setSessionsRev((rev) => rev + 1)}
            onChangeSessions={(sessions) => updateLiveSessions(sessionTarget.connId, sessions)}
            openSessions={new Set(tabs
              .filter((tab) => tab.info.endpoint_id === sessionTarget.info.endpoint_id && (tab.state === "open" || tab.state === "opening") && tab.sessionId)
              .map((tab) => tab.sessionId!))}
            onOpen={(id) => addTab(sessionTarget.connId, sessionTarget.info, sessionTarget.code, id)}
            onShare={setShareTarget}
            onBack={clearSessionTarget}
            onEnded={(id) => sessionEnded(sessionTarget.info.endpoint_id, id)}
            plugins={devicePlugins}
            renderPlugin={(plugin, device) => (
              <ModuleHostPanel
                module={plugin.module}
                plugin={plugin}
                mount="deviceTab"
                device={device}
                {...pluginActions(plugin.module)}
              />
            )}
          />
        )}
        <div className="workspace-content" hidden={showSettings || !!sessionTarget}>
          <Tabs
            selectedKey={activeKey !== null ? (split ? "panes" : String(activeKey)) : pluginView && activePlugin ? "plugin" : "home"}
            onSelectionChange={(key) => {
              if (key === "home" || key === "plugin") {
                setActiveKey(null);
                setPluginView(key === "plugin");
              } else if (key === "panes") {
                // 从首页回到分屏：显示上次看的那个
                if (activeKey === null) setActiveKey(lastActive.current !== null && tabByKey.has(lastActive.current) ? lastActive.current : (tabs[0]?.key ?? null));
              } else setActiveKey(Number(key));
            }}
            className="terminal-workspace"
          >
            <div className="terminal-toolbar">
              <Tabs.ListContainer className="terminal-list-container">
                {tabDropX !== null && tabDropGroup === 0 && <span className="tab-drop-indicator" style={{ left: tabDropX }} aria-hidden="true" />}
                <Tabs.List
                  ref={tabListRef}
                  aria-label={t("工作区标签")}
                  className="terminal-tab-list"
                >
                  <Tabs.Tab id="home" aria-label={t("首页")} className="terminal-home-tab">
                    <House aria-hidden="true" />
                  </Tabs.Tab>
                  {activePlugin && (
                    <Tabs.Tab
                      id="plugin"
                      aria-label={activePlugin.module.name}
                      className="terminal-nav-tab"
                      render={(domProps) => (
                        <div className="plugin-nav-tab">
                          <div {...(domProps as ComponentProps<"div">)} />
                          <Button
                            variant="ghost"
                            size="icon-xs"
                            className="plugin-nav-tab-close"
                            aria-label={t("关闭插件 {{name}}", { name: activePlugin.module.name })}
                            title={t("关闭插件页")}
                            onPress={closePlugin}
                          >
                            <X />
                          </Button>
                        </div>
                      )}
                    >
                      <PluginIcon url={activePlugin.iconUrl} />
                      <span className="truncate">{activePlugin.module.name}</span>
                    </Tabs.Tab>
                  )}
                  {split && (
                    // 分屏时每一块有自己的标签，顶上只留一个回到分屏的入口
                    <Tabs.Tab id="panes" className={cn("terminal-tab terminal-panes-tab", activeKey !== null && "is-active dark terminal-scope")}>
                      <LayoutGrid aria-hidden="true" className="size-3.5" />
                      {t("分屏")}
                      <span className="text-muted-foreground">{paneList.length}</span>
                    </Tabs.Tab>
                  )}
                  {topTabs.map((tab) => (
                    <Tabs.Tab
                      id={String(tab.key)}
                      aria-label={tabLabel(tab)}
                      className="terminal-tab-trigger"
                      key={tab.key}
                      render={(domProps) => (
                        <div
                          data-tab-key={tab.key}
                          className={cn(
                            "terminal-tab",
                            // 选中的标签和下面的终端连成一体，浅色外观下也是深色
                            tab.key === activeKey && "is-active dark terminal-scope",
                            tab.key === draggingTab && "is-dragging",
                          )}
                          // 按住左右拖换位置。里面的标签（react-aria）按下时会拦住事件不往外冒，所以在捕获阶段接
                          onPointerDownCapture={(e) => dragTab(e, tab, 0, tabListRef.current)}
                        >
                          <div {...(domProps as ComponentProps<"div">)} />
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-label={t("关闭终端 {{name}} #{{key}}", { name: tabLabel(tab), key: tab.key })}
                            title={t("关闭标签，保留后台会话")}
                            onPress={() => closeTab(tab.key)}
                          >
                            <X />
                          </Button>
                        </div>
                      )}
                    >
                      <span className="terminal-tab-label">
                        {tabDot(tab)}
                        <TabTitle tab={tab} agent={tabAgent(tab)} />
                      </span>
                    </Tabs.Tab>
                  ))}
                </Tabs.List>
              </Tabs.ListContainer>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className="terminal-new-tab"
                  aria-label={canNewTerminal ? t("新建终端") : t("新建连接")}
                  title={canNewTerminal ? t("在当前设备上新建终端") : t("新建连接")}
                  onClick={() => activeTab && canNewTerminal
                    ? addTab(activeTab.connId, activeTab.info, activeTab.code)
                    : setShowConnect(true)}
                >
                  <Plus />
                </Button>
              {activeTab && activeTab.state !== "closed" && (
                <Button variant="ghost" size="icon-sm" aria-label={t("远程会话")} title={t("查看和恢复远程会话")} onClick={() => setSessionTarget(activeTab)}>
                  <History />
                </Button>
              )}
            </div>
            {/* Tabs 会先把子元素在一棵看不见的树里渲染一遍来收集标签，普通 div 里的终端也会在那里挂上、多开一个会话；
                只在真正挂到页面上的那一份里渲染 */}
            <InDocument>
            <div className="terminals" ref={terminalsRef}>
              <Tabs.Panel id="home" className="terminal-panel terminal-home-panel">
                <Welcome
                  ov={ov}
                  onLocalDevice={() => setShowLocalDevice(true)}
                  onScanNearby={() => void scanNearby(true)}
                  scanning={scanningNearby}
                  onSettings={() => setShowSettings(true)}
                  onConnect={() => setShowConnect(true)}
                  onRefresh={() => void api.refreshDevices().catch((e) => toast.error(String(e)))}
                  cards={homeList.length ? (
                    <DeviceCards
                      ov={ov}
                      devices={homeList}
                      targets={homeTargets}
                      paths={paths}
                      busy={connection.busy}
                      onConnect={connectByCode}
                      onConnectLan={connectLan}
                      onOpenSession={(target) => addTab(target.connId, target.info, target.code)}
                      onShowSessions={showSessions}
                      onPendingOpen={setPendingOpen}
                    />
                  ) : undefined}
                  map={homeList.length ? (
                    <DeviceMap
                      ov={ov}
                      devices={homeList}
                      targets={homeTargets}
                      busy={connection.busy}
                      onConnect={connectByCode}
                      onConnectLan={connectLan}
                      onShowSessions={showSessions}
                    />
                  ) : undefined}
                />
              </Tabs.Panel>
              {activePlugin && (
                <Tabs.Panel id="plugin" className="terminal-panel terminal-home-panel">
                  <ModuleHostPanel
                    module={activePlugin.module}
                    plugin={activePlugin}
                    mount="sidebar"
                    {...pluginActions(activePlugin.module)}
                  />
                </Tabs.Panel>
              )}
              {split && activeKey !== null && paneList.map((g) => {
                const r = paneRects.get(g.id)!;
                return (
                  <div key={`bar-${g.id}`} className={cn("pane-tabbar", focusedGroup?.id === g.id && "is-focused")}
                    style={{ left: `${r.x * 100}%`, top: `${r.y * 100}%`, width: `${r.w * 100}%`, height: PANE_BAR }}>
                    {tabDropX !== null && tabDropGroup === g.id && <span className="tab-drop-indicator" style={{ left: tabDropX }} aria-hidden="true" />}
                    <div className="pane-tablist" role="tablist" aria-label={t("分屏标签")}
                      ref={(el) => { if (el) paneBars.current.set(g.id, el); else paneBars.current.delete(g.id); }}>
                      {groupTabs(g.tabs).map((tab) => (
                        <div key={tab.key} data-tab-key={tab.key} role="tab" aria-selected={g.active === tab.key}
                          aria-label={tabLabel(tab)} tabIndex={g.active === tab.key ? 0 : -1}
                          className={cn("terminal-tab", g.active === tab.key && "is-active dark terminal-scope", tab.key === draggingTab && "is-dragging")}
                          onPointerDownCapture={(e) => dragTab(e, tab, g.id, paneBars.current.get(g.id))}
                          onClick={(e) => { if (!(e.target as HTMLElement).closest("button")) setActiveKey(tab.key); }}
                          onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); setActiveKey(tab.key); } }}>
                          <span className="terminal-tab-label">
                            {tabDot(tab)}
                            <TabTitle tab={tab} agent={tabAgent(tab)} />
                          </span>
                          <Button variant="ghost" size="icon-sm"
                            aria-label={t("关闭终端 {{name}} #{{key}}", { name: tabLabel(tab), key: tab.key })}
                            title={t("关闭标签，保留后台会话")} onPress={() => closeTab(tab.key)}>
                            <X />
                          </Button>
                        </div>
                      ))}
                    </div>
                  </div>
                );
              })}
              {split && activeKey !== null && dividers(paneView).map((d) => (
                <div key={`divider-${d.path}`} className="pane-divider" data-dir={d.dir} role="separator"
                  aria-orientation={d.dir === "row" ? "vertical" : "horizontal"}
                  style={d.dir === "row"
                    ? { left: `${(d.area.x + d.area.w * d.ratio) * 100}%`, top: `${d.area.y * 100}%`, height: `${d.area.h * 100}%` }
                    : { top: `${(d.area.y + d.area.h * d.ratio) * 100}%`, left: `${d.area.x * 100}%`, width: `${d.area.w * 100}%` }}
                  onPointerDown={(e) => dragDivider(e, d)} />
              ))}
              {paneDrop && (() => {
                // 拖标签时的落点提示：放下去这一块会变成什么样
                const r = paneRects.get(paneDrop.group);
                if (!r) return null;
                const z = zoneRect(paneDrop.zone);
                const bar = split ? PANE_BAR : 0;
                return (
                  <div className="pane-drop-hint" aria-hidden="true" style={{
                    left: `${(r.x + r.w * z.x) * 100}%`,
                    width: `${r.w * z.w * 100}%`,
                    top: `calc(${r.y * 100}% + ${bar}px + (${r.h * 100}% - ${bar}px) * ${z.y})`,
                    height: `calc((${r.h * 100}% - ${bar}px) * ${z.h})`,
                  }} />
                );
              })()}
              {tabs.map((tab) => {
                const group = groupOf(paneView, tab.key);
                const shown = activeKey !== null && !!group && group.active === tab.key;
                return (
                <div
                  role="tabpanel"
                  key={tab.key}
                  aria-label={tabLabel(tab)}
                  className="terminal-panel dark terminal-scope"
                  hidden={!shown}
                  style={split && group ? paneStyle(paneRects.get(group.id)!) : undefined}
                  // 分屏时点哪一块，键盘就给哪一块
                  onPointerDownCapture={() => { if (tab.key !== activeKey) setActiveKey(tab.key); }}
                >
                  <TerminalView
                    connId={tab.connId}
                    sessionId={tab.sessionId}
                    tmuxWheel={tab.info.platform !== "windows"}
                    active={!showSettings && !sessionTarget && tab.key === activeKey}
                    visible={!showSettings && !sessionTarget && shown}
                    onReady={(termId, sessionId) => {
                      const waiting = pendingTabReady.current.get(tab.key);
                      if (waiting) {
                        pendingTabReady.current.delete(tab.key);
                        waiting.resolve(sessionId);
                      }
                      setTabs((ts) =>
                        ts.map((x) =>
                          x.key === tab.key && x.state === "opening"
                            ? { ...x, state: "open", sessionId, termId }
                            : x,
                        ),
                      );
                    }}
                    onStatus={(s) => setTabState(tab.key, s)}
                    onPromptReady={(ready) => setPromptReady((current) => current[tab.key] === ready ? current : { ...current, [tab.key]: ready })}
                    onOpenPath={(link) => void openFromTerminal(tab, link)}
                    onOpenUrl={(url) => void openUrlFromTerminal(tab, url)}
                    onHandle={(handle) => {
                      if (handle) termHandles.current.set(tab.key, handle);
                      else termHandles.current.delete(tab.key);
                    }}
                  />
                  {tab.state === "open" && tab.sessionId && !tab.info.limited && (
                    <AgentLauncher key={`${tab.connId}:${tab.sessionId}`} connId={tab.connId} sessionId={tab.sessionId}
                      active={!showSettings && !sessionTarget && tab.key === activeKey}
                      visible={!showSettings && !sessionTarget && tab.key === activeKey && !!promptReady[tab.key]
                        && !liveSessions[tab.connId]?.error && !tabAgent(tab)
                        && liveSessions[tab.connId]?.sessions?.find((s) => s.id === tab.sessionId)?.details?.shell_ready === true}
                      canLaunch={() => termHandles.current.get(tab.key)?.canLaunch() ?? false}
                      onFocus={() => termHandles.current.get(tab.key)?.focus()}
                      onLaunched={() => {
                        setPromptReady((current) => ({ ...current, [tab.key]: false }));
                        setSessionsRev((rev) => rev + 1);
                      }} />
                  )}
                  {tab.state === "opening" && (
                    <div className="terminal-loading" role="status">
                      <LoaderCircle className="animate-spin" />
                      {t("正在打开终端…")}
                    </div>
                  )}
                  {(tab.state === "closed" || tab.state === "exited") && (
                    <div className="term-overlay">
                      <Card className="max-w-md">
                        <CardHeader>
                          <CardTitle>
                            {tab.state === "exited" ? t("已脱离终端") : t("连接已断开")}
                          </CardTitle>
                        </CardHeader>
                        <CardContent>
                          <p className="text-muted-foreground wrap-break-word">
                            {tab.note}
                            <span className="mt-2 block text-xs">{t("关闭标签不会结束后台会话。会话列表中可恢复仍在运行的会话。")}</span>
                          </p>
                        </CardContent>
                        <CardFooter className="justify-center gap-2">
                          <Button
                            onClick={() => tab.state === "closed"
                              ? reconnectTab(tab)
                              : setSessionTarget(tab)}
                          >
                            {t("恢复会话")}
                          </Button>
                          {tab.state === "exited" && !tab.info.limited && (
                            <Button
                              onClick={() => addTab(tab.connId, tab.info, tab.code)}
                            >
                              <Plus data-icon="inline-start" />
                              {t("新建终端")}
                            </Button>
                          )}
                          <Button
                            variant="outline"
                            onClick={() => closeTab(tab.key)}
                          >
                            {t("关闭标签")}
                          </Button>
                        </CardFooter>
                      </Card>
                    </div>
                  )}
                </div>
                );
              })}
              {/* 右侧悬浮：分享会话、代码编辑器（单独的窗口）、端口转发。不占标签栏，也不挡终端的字。
                  只靠分享连上的设备这些都用不了，整条不显示 */}
              {activeTab && activeTab.state === "open" && !activeTab.info.limited && !showSettings && !sessionTarget && (
                <div className="terminal-dock dark terminal-scope" role="toolbar" aria-label={t("设备工具")}>
                  {canShareTab(activeTab) && (
                    <Button variant="ghost" size="icon-sm" className="terminal-dock-button" aria-label={t("分享会话")}
                      title={t("把这个会话分享给别的设备用")}
                      onClick={() => setShareTarget({ connId: activeTab.connId, sessionId: activeTab.sessionId!, label: sessionLabel(activeTab) })}>
                      <Share2 />
                    </Button>
                  )}
                  <Button variant="ghost" size="icon-sm" className="terminal-dock-button" aria-label={t("代码编辑器")}
                    title={t("在单独的窗口里打开代码编辑器，直接编辑这台设备上的文件")} onClick={() => openEditor(activeTab)}>
                    <FileCode2 />
                  </Button>
                  {!isLocalTab(activeTab) && (
                    <PortForwards connId={activeTab.connId} deviceName={activeTab.info.name}
                      forwards={forwards.filter((f) => f.endpoint_id === activeTab.info.endpoint_id)}
                      reverses={reverses.filter((f) => f.endpoint_id === activeTab.info.endpoint_id)} onChanged={refreshForwards} />
                  )}
                </div>
              )}
            </div>
            {activeTab && activeAgent && (
              // 输入框贴着终端，和终端一样一直是深色；contents 不影响布局
              <div className="dark terminal-scope contents">
              <AgentComposer
                key={`composer-${activeTab.key}`}
                agent={activeAgent}
                expanded={!composerHidden}
                draft={drafts[activeTab.key] ?? ""}
                onDraft={(text) => setDrafts((d) => ({ ...d, [activeTab.key]: text }))}
                onSend={(text) => sendToAgent(activeTab.key, text)}
                onTerminal={() => termHandles.current.get(activeTab.key)?.focus()}
                onToggle={() => {
                  hideComposer(!composerHidden);
                  if (composerHidden) window.requestAnimationFrame(() => composerRef.current?.focus());
                  else termHandles.current.get(activeTab.key)?.focus();
                }}
                onUpload={activeTab.info.limited ? undefined : uploadToComposer}
                onChoose={async (approvalId, optionId) => {
                  if (!activeTab.sessionId || activeTab.state !== "open") throw new Error(t("会话已断开"));
                  try { await api.chooseAgentOption(activeTab.connId, activeTab.sessionId, approvalId, optionId); }
                  finally { setSessionsRev((rev) => rev + 1); }
                }}
                inputRef={composerRef}
                tools={
                  <AgentSettingsBar
                    agent={activeAgent}
                    switching={switching?.tabKey === activeTab.key ? switching.what : null}
                    onSwitch={(what, id) => void switchAgent(activeTab, what, id)}
                    onPicker={(command) => {
                      sendToAgent(activeTab.key, command);
                      termHandles.current.get(activeTab.key)?.focus();
                    }}
                    onPalette={(query) => {
                      const key = activeTab.key;
                      const handle = termHandles.current.get(key);
                      if (!handle || tabAgent(activeTab)?.state !== "idle") return;
                      handle.keys("\x10"); // OpenCode 默认 Ctrl+P 打开命令面板
                      handle.focus();
                      window.setTimeout(() => {
                        if (termHandles.current.get(key) !== handle) return;
                        // 只过滤权限命令，不发送回车，避免直接开启自动批准。
                        handle.paste(query);
                      }, 120);
                    }}
                  />
                }
              />
              </div>
            )}
            {activeTab && <TerminalStatusbar
              key={activeTab.key}
              connId={activeTab.connId}
              info={activeTab.info}
              echoLatency={() => termHandles.current.get(activeTab.key)?.echoLatency() ?? null}
              sessionId={activeTab.sessionId}
              state={activeTab.state}
              path={paths[activeTab.connId]}
              snapshot={liveSessions[activeTab.connId]}
              onOpenEditor={openEditorAt}
            />}
            </InDocument>
          </Tabs>

        </div>
      </main>
      {shareTarget && (
        <SessionShareDialog key={`${shareTarget.connId}:${shareTarget.sessionId}`} target={shareTarget} onClose={() => setShareTarget(null)} />
      )}
      {showDiag && (
        <DiagDialog
          publicKey={ov?.endpoint_id ?? null}
          onClose={() => setShowDiag(false)}
          onOpenSettings={() => {
            setShowDiag(false);
            setShowSettings(true);
          }}
        />
      )}
      {requests.length > 0 && (
        <ApproveDialog
          key={requests[0].id}
          req={requests[0]}
          onRespond={respond}
        />
      )}
      {requests.length === 0 && screenRequests.length > 0 && (
        <ScreenApproveDialog
          key={screenRequests[0].id}
          req={screenRequests[0]}
          onRespond={async (req, allow, control) => {
            await api.respondScreen(req.id, allow, control);
            setScreenRequests((r) => r.filter((x) => x.id !== req.id));
          }}
        />
      )}
      {requests.length === 0 && screenRequests.length === 0 && rescueRequests.length > 0 && (
        <RescueApproveDialog
          key={rescueRequests[0].id}
          req={rescueRequests[0]}
          onRespond={async (req, allow, control) => {
            await api.rescueRespond(req.id, allow, control);
            setRescueRequests((r) => r.filter((x) => x.id !== req.id));
          }}
        />
      )}
      {permGuide && requests.length === 0 && screenRequests.length === 0 && rescueRequests.length === 0 && fileRequests.length === 0 && relayOffers.length === 0 && hopRequests.length === 0 && (
        <ScreenPermissionGuide initial={permGuide} onClose={() => setPermGuide(null)} />
      )}
      {requests.length === 0 && screenRequests.length === 0 && fileRequests.length > 0 && (
        <FileApproveDialog
          key={fileRequests[0].id}
          req={fileRequests[0]}
          inboxDir={ov?.inbox_dir ?? null}
          onRespond={async (req, accept) => {
            await api.respondFiles(req.id, accept);
            setFileRequests((r) => r.filter((x) => x.id !== req.id));
          }}
        />
      )}
      {requests.length === 0 && screenRequests.length === 0 && fileRequests.length === 0 && relayOffers.length > 0 && (
        <RelayOfferDialog
          key={relayOffers[0].id}
          req={relayOffers[0]}
          onRespond={async (req, accept) => {
            try {
              await api.respondRelayOffer(req.id, accept);
              setRelayOffers((r) => r.filter((x) => x.id !== req.id));
              if (accept) {
                toast.success(t("已采用「{{name}}」的中继「{{relay}}」，画面与连接已立即启用", { name: req.name, relay: req.offer.name }));
                refresh();
              }
            } catch (e) {
              setRelayOffers((r) => r.filter((x) => x.id !== req.id));
              toast.error(String(e));
            }
          }}
        />
      )}
      {requests.length === 0 && screenRequests.length === 0 && fileRequests.length === 0 && relayOffers.length === 0 && hopRequests.length > 0 && (
        <HopApproveDialog
          key={hopRequests[0].id}
          req={hopRequests[0]}
          onRespond={async (req, allow) => {
            await api.respondHopRequest(req.id, allow);
            setHopRequests((r) => r.filter((x) => x.id !== req.id));
            if (allow) {
              toast.success(t("已允许「{{requester}}」通过本机加密跳板连向「{{target}}」", {
                requester: req.requester_name,
                target: req.target_name,
              }));
            }
          }}
        />
      )}
      <Dialog open={!!pasteRelayImport} onOpenChange={(open) => !open && !importingPasteRelay && setPasteRelayImport(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("发现中继分享口令，是否导入？")}</DialogTitle>
            <DialogDescription>
              {t("确认后将把此中继加入你的节点池并立即生效，直连失败时会自动走它并按设置放行远程画面。")}
            </DialogDescription>
          </DialogHeader>
          {pasteRelayImport && (
            <div className="flex flex-col gap-2 rounded-lg border border-border bg-muted/30 p-3 text-xs">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="text-sm font-medium">{pasteRelayImport.name}</span>
                <Badge variant={pasteRelayImport.allow_screen ? "success" : "outline"}>
                  <Monitor className="mr-1 size-3" />
                  {pasteRelayImport.allow_screen ? t("允许画面") : t("仅终端")}
                </Badge>
                {pasteRelayImport.token && (
                  <Badge variant="outline">
                    <KeyRound className="mr-1 size-3" />
                    {t("带 Token")}
                  </Badge>
                )}
                {pasteRelayImport.tls_fingerprint && (
                  <Badge variant="outline">
                    <ShieldCheck className="mr-1 size-3" />
                    {t("TLS 指纹钉选")}
                  </Badge>
                )}
              </div>
              <div className="font-mono text-muted-foreground break-all">{pasteRelayImport.url}</div>
            </div>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" disabled={importingPasteRelay} onClick={() => setPasteRelayImport(null)}>
              {t("取消")}
            </Button>
            <Button type="button" disabled={importingPasteRelay} onClick={() => void confirmPasteRelayImport()}>
              {importingPasteRelay && <LoaderCircle data-icon="inline-start" className="animate-spin" />}
              {t("导入并立即生效")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      <Dialog open={!!pastePasscode} onOpenChange={(open) => !open && setPastePasscode(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t("发现连接口令，是否立即连接？")}</DialogTitle>
            <DialogDescription>
              {t("已从剪贴板识别出对端设备码和配对密码，确认后可直接发起加密连接。")}
            </DialogDescription>
          </DialogHeader>
          {pastePasscode && (
            <div className="flex flex-col gap-1.5 rounded-lg border border-border bg-muted/30 p-3 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="font-mono text-sm font-medium">{pastePasscode.label}</span>
                <Badge variant="outline">
                  <KeyRound className="mr-1 size-3" />
                  {t("含配对密码")}
                </Badge>
              </div>
            </div>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => setPastePasscode(null)}>
              {t("取消")}
            </Button>
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                if (!pastePasscode) return;
                connection.setLanTarget(null);
                connection.setTarget(pastePasscode.target);
                connection.setPassword(pastePasscode.password);
                setShowConnect(true);
                setPastePasscode(null);
              }}
            >
              {t("仅填入连接框")}
            </Button>
            <Button
              type="button"
              onClick={() => {
                if (!pastePasscode) return;
                const { target: tgt, password: pw } = pastePasscode;
                setPastePasscode(null);
                connection.setLanTarget(null);
                connection.setTarget(tgt);
                connection.setPassword(pw);
                void connection.doConnect(tgt, pw);
              }}
            >
              {t("立即连接")}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
      {dropHint && (
        <div className="drop-overlay" data-blocked={"blocked" in dropHint ? "" : undefined} aria-hidden="true">
          <div>
            <FileUp />
            {"blocked" in dropHint ? (
              <span className="text-sm">{dropHint.blocked}</span>
            ) : (
              <>
                <strong className="text-sm">{t("松开发给")} {dropHint.name}</strong>
                <span className="text-xs text-muted-foreground">{t("文件放在对方的下载文件夹里，拖进终端的会把路径填进去")}</span>
              </>
            )}
          </div>
        </div>
      )}
      <Toaster />
      {!isMobile && <GateDialog />}
      <GlobalContextMenu />
    </div>
    </CollaborationPorts>
    </CollaborationProvider>
    </RemarksProvider>
  );
}

/**
 * 只在挂到页面上的那一份里渲染子元素。React Aria 的 Tabs 会把子元素放进 <template> 里先渲染一遍收集标签，
 * 那一份不在页面上：里面的终端照样会开会话、ref 也会指过去，所以那里只放一个占位。
 */
function InDocument({ children }: { children: ReactNode }) {
  const probe = useRef<HTMLSpanElement>(null);
  const [live, setLive] = useState(false);
  useLayoutEffect(() => {
    if (probe.current?.isConnected) setLive(true);
  }, []);
  return live ? <>{children}</> : <span ref={probe} hidden />;
}

function CollaborationTitlebarButton({ active, onPress }: { active: boolean; onPress: () => void }) {
  const collab = useCollaboration();
  const count = collab.attentionCount;
  return (
    <Button
      className="collab-titlebar-btn"
      variant={active ? "secondary" : "ghost"}
      size="icon-sm"
      aria-label={t("协作")}
      title={count > 0 ? t("跨设备协作（{{n}} 项待处理）", { n: count }) : t("跨设备协作")}
      onPress={onPress}
    >
      <Network />
      {count > 0 && <span className="collab-titlebar-badge" aria-hidden="true">{count > 9 ? "9+" : count}</span>}
    </Button>
  );
}

/**
 * 终端标签上的名字，和侧边栏一样取：会话有备注就用会话备注，否则用设备备注，都没有才用设备名。
 * 在备注的 Provider 里面读，侧边栏里刚改的备注这里马上跟着变；用了会话备注时，鼠标停上去看得到是哪台设备
 */
function TabTitle({ tab, agent }: { tab: { info: RemoteInfo; sessionId?: string }; agent: AgentInfo | null }) {
  const remarks = useRemarks();
  const device = remarks.device(tab.info.endpoint_id).trim() || tab.info.name;
  const session = tab.sessionId ? remarks.session(tab.info.endpoint_id, tab.sessionId).trim() : "";
  return <AgentTabTitle name={session || device} agent={agent} tip={session ? `${device} · ${session}` : undefined} />;
}
