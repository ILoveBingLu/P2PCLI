import { useEffect, useRef, useState, type MouseEvent } from "react";
import { Accordion } from "@heroui/react";
import { AppWindow, ArrowRightLeft, ArrowUpRight, Cable, ClipboardCopy, Code2, Copy, FileUp, FolderUp, Gauge, Globe, History, House, LoaderCircle, Monitor, Pencil, Plus, Puzzle, Radar, RefreshCw, Share2, ShieldCheck, Square, Star, Trash2 } from "lucide-react";
import { api, pathLabel, type Connected, type DeviceStatus, type ForwardView, type ModuleId, type ModuleView, type NearbyDevice, type Overview, type PathInfo, type ReverseView, type TerminalSession, type TerminalSessionSnapshot } from "../api";
import { lendProxy } from "../lib/lending";
import { isMobile } from "@/lib/platform";
import { HopConnectDialog } from "./HopConnectDialog";
import { PortForwardsDialog } from "./PortForwards";
import { OpenInEditorDialog } from "./OpenInEditorDialog";
import { OpenWebIdeDialog } from "./OpenWebIdeDialog";
import { OpenWebWindowDialog } from "./OpenWebWindowDialog";
import { writeClipboardText } from "../lib/clipboard";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { Tooltip, TooltipTrigger } from "@/components/ui/tooltip";
import { toast } from "@/components/ui/toast";
import { PlatformIcon } from "./PlatformIcon";
import { GithubMark, REPO_URL } from "./GithubMark";
import { DeviceSessions, type SidebarTab } from "./DeviceSessions";
import { RemarkDialog } from "./RemarkDialog";
import { useRemarks } from "./Remarks";
import { useContextMenu, type MenuAction } from "./ContextMenu";
import { canBeControlled, openRemoteControl, type SessionTarget } from "./RemoteSessions";
import { CollaborationAnchor, CollaborationSidebarStatus } from "./CollaborationPorts";
import { dedupeNearby, disambiguateLabels } from "@/lib/deviceList";
import { enabledOptionalModules } from "@/lib/optionalModules";
import { t, tr } from "@/i18n";

const EXPANDED_DEVICES_KEY = "p2pcli.sidebar.expanded-devices";
/** 本机那一行第一次出现时默认展开，之后听用户的 */
const LOCAL_SEEDED_KEY = "p2pcli.sidebar.local-seeded";

/** 侧边栏挂上时填好：别处（首页设备卡片）右键一台设备，弹出和侧边栏里一样的菜单 */
export const deviceMenuBridge: { open?: (e: MouseEvent, endpointId: string) => void } = {};

export function ConnectionSidebar({ ov, liveSessions, busy, open, scanning, nearbyReveal, onScanNearby, tabs, paths, activeKey, sessionTarget, optionalModules = [], activeModuleId = null, onSelectModule, forwards, reverses, clipSyncEndpoints = [], onToggleClipSync, onForwardsChanged, onConnect, onConnectLan, onHopConnected, onRefresh, onOpenSession, onShowSessions, onSelectTab, onSessionEnded, onSessionsChanged, onSessionsLocalChange, onPendingOpen, onPendingClear }: {
  ov: Overview | null;
  liveSessions: Record<number, TerminalSessionSnapshot>;
  busy: boolean;
  open: boolean;
  scanning: boolean;
  nearbyReveal: number;
  onScanNearby: () => void;
  tabs: SidebarTab[];
  paths: Record<number, PathInfo>;
  activeKey: number | null;
  sessionTarget: SessionTarget | null;
  optionalModules?: ModuleView[];
  activeModuleId?: ModuleId | null;
  onSelectModule?: (id: ModuleId) => void;
  /** 端口转发、反向转发（借网）：设备的右键菜单里也能开、能停 */
  forwards: ForwardView[];
  reverses: ReverseView[];
  clipSyncEndpoints?: string[];
  onToggleClipSync?: (endpointId: string, connId?: number, deviceName?: string) => void;
  onForwardsChanged: () => void;
  onConnect: (code: string) => void;
  /** 局域网里的设备按公钥连，不经过牵线服务器 */
  onConnectLan: (device: NearbyDevice) => void;
  /** 通过好友加密跳板直连成功 */
  onHopConnected?: (res: Connected) => void;
  onRefresh: () => void;
  onOpenSession: (target: SessionTarget, sessionId?: string) => void;
  onShowSessions: (target: SessionTarget) => void;
  onSelectTab: (key: number) => void;
  /** 侧边栏里结束了某台设备的会话 */
  onSessionEnded: (endpointId: string, sessionId: string) => void;
  /** 要所有会话列表重读一遍 */
  onSessionsChanged: () => void;
  onSessionsLocalChange: (connId: number, sessions: TerminalSession[]) => void;
  /** 没连上的设备上点了会话：连上以后直接打开它（null 是新建） */
  onPendingOpen: (endpointId: string, sessionId: string | null) => void;
  onPendingClear: (endpointId: string, sessionId: string) => void;
}) {
  const menu = useContextMenu();
  const [expanded, setExpanded] = useState<Set<string>>(() => {
    try {
      const saved: unknown = JSON.parse(localStorage.getItem(EXPANDED_DEVICES_KEY) ?? "[]");
      return new Set(Array.isArray(saved) ? saved.filter((id): id is string => typeof id === "string") : []);
    } catch {
      return new Set();
    }
  });
  useEffect(() => {
    try {
      // Use stable device IDs, so renaming a device or changing its code keeps its state.
      localStorage.setItem(EXPANDED_DEVICES_KEY, JSON.stringify([...expanded]));
    } catch {
      // If storage is unavailable, expansion still works for this session.
    }
  }, [expanded]);
  const [expandedSections, setExpandedSections] = useState<Set<string>>(new Set(["local", "nearby", "history", "modules"]));
  const enabledModules = enabledOptionalModules(optionalModules, isMobile);
  // 本机自己：常驻的一条连接，会话和终端都和远程设备一样用
  const local = ov?.local ?? null;
  const localId = local?.info.endpoint_id ?? null;
  const localTarget: SessionTarget | null = local ? { connId: local.conn_id, info: local.info, code: null } : null;
  useEffect(() => {
    if (!localId) return;
    try {
      if (localStorage.getItem(LOCAL_SEEDED_KEY)) return;
      localStorage.setItem(LOCAL_SEEDED_KEY, "1");
    } catch {
      // 读不了存储就每次都展开，也不碍事
    }
    setExpanded((keys) => new Set([...keys, localId]));
  }, [localId]);
  const remarks = useRemarks();
  const [remarkTarget, setRemarkTarget] = useState<{ endpointId: string; name: string; remark: string } | null>(null);
  useEffect(() => {
    if (nearbyReveal > 0) {
      setExpandedSections((keys) => new Set([...keys, "nearby"]));
      document.getElementById("nearby-title")?.scrollIntoView({ block: "nearest" });
    }
  }, [nearbyReveal]);
  const activeDevice = sessionTarget?.info.endpoint_id ?? tabs.find((tab) => tab.key === activeKey)?.info.endpoint_id;
  useEffect(() => {
    if (activeDevice) {
      setExpandedSections((keys) => new Set([...keys, activeDevice === localId ? "local" : "history"]));
    }
  }, [activeDevice, localId]);
  useEffect(() => {
    if (activeModuleId) {
      setExpandedSections((keys) => new Set([...keys, "modules"]));
    }
  }, [activeModuleId]);
  // The store preserves device order; duplicate codes use the most recently used entry.
  const selfId = ov?.endpoint_id ?? localId;
  const seen = new Set<string>(selfId ? [selfId] : []);
  const devices = (ov?.recent ?? []).filter((device) => {
    if (seen.has(device.endpoint_id)) return false;
    seen.add(device.endpoint_id);
    return true;
  });
  const nearby = dedupeNearby(ov?.nearby ?? [], selfId);
  const deviceRemark = (device: { endpoint_id: string }) => remarks.device(device.endpoint_id);
  const rawDeviceLabel = (device: { endpoint_id: string; name: string }) => deviceRemark(device) || device.name;
  const deviceLabels = disambiguateLabels(devices, rawDeviceLabel);
  const nearbyLabels = disambiguateLabels(nearby, rawDeviceLabel);
  const deviceLabel = (device: { endpoint_id: string; name: string }) =>
    deviceLabels.get(device.endpoint_id) ?? nearbyLabels.get(device.endpoint_id) ?? rawDeviceLabel(device);
  // 正连着的设备：开着的标签，或者正在看它的会话页
  const connected = new Set(tabs.filter((t) => t.state === "open" || t.state === "opening").map((t) => t.info.endpoint_id));
  if (sessionTarget) connected.add(sessionTarget.info.endpoint_id);
  const deviceIcon = (endpointId: string, platform: string) => (
    <span className="device-icon">
      <PlatformIcon platform={platform} decorative />
      {connected.has(endpointId) && <><span className="connected-dot" /><span className="sr-only">{t("（已连接）")}</span></>}
    </span>
  );
  const lanOnline = new Set(nearby.filter((d) => d.online).map((d) => d.endpoint_id));
  const statuses = new Map((ov?.devices ?? []).map((d) => [d.endpoint_id, d]));

  // 正连着就拿到连接，没连着就按局域网或设备码去连；没有设备码的（如互相信任来访设备）按公钥直连
  const targetFor = (endpointId: string) =>
    sessionTarget?.info.endpoint_id === endpointId
      ? sessionTarget
      : tabs.find((tab) => tab.info.endpoint_id === endpointId && tab.state !== "closed");
  const connectDevice = (device: { endpoint_id: string; name: string; platform: string; code: string }) =>
    lanOnline.has(device.endpoint_id) || !device.code
      ? onConnectLan({ endpoint_id: device.endpoint_id, name: device.name, platform: device.platform, online: true })
      : onConnect(device.code);
  const connectOpen = (device: { endpoint_id: string; name: string; platform: string; code: string }, sessionId: string | null) => {
    onPendingOpen(device.endpoint_id, sessionId);
    connectDevice(device);
  };
  const forget = async (endpointId: string) => {
    try {
      const matching = ov?.recent.filter((item) => item.endpoint_id === endpointId) ?? [];
      for (const entry of matching) await api.forgetRecent(entry.code || entry.endpoint_id);
      if (!matching.length) await api.forgetRecent(endpointId);
      setExpanded((keys) => new Set([...keys].filter((id) => id !== endpointId)));
      onRefresh();
    } catch (error) { toast.error(String(error)); }
  };
  const copyCode = (code: string) =>
    void writeClipboardText(code).then(() => toast.success(t("设备码已复制")), () => toast.error(t("复制失败")));
  /** 选好文件就在后台发，进度在左下角 */
  const sendTo = async (endpointId: string, folders: boolean) => {
    try {
      const picked = await api.pickPaths(folders);
      if (picked.length) await api.sendFiles(endpointId, picked);
    } catch (error) { toast.error(t("发不了：{{error}}", { error: String(error) })); }
  };
  /** 远程控制：没连上就先连，画面窗口等连上了自己打开 */
  const controlAction = (device: { endpoint_id: string; name: string; platform: string }, target: SessionTarget | undefined, connect: () => void, disabled: boolean): MenuAction[] =>
    canBeControlled(device.platform)
      ? [{ id: "screen", label: t("远程控制"), icon: <Monitor className="size-4" />, disabled, onAction: () => {
          if (!target) connect();
          openRemoteControl({ endpoint_id: device.endpoint_id, name: deviceLabel(device), platform: device.platform });
        } }]
      : [];
  // 借网、端口转发、独立剪贴板同步：要一条连上的连接。没连上就先连，连上以后接着做
  type DeviceAction = "lend" | "lendRelay" | "ports" | "editor" | "webide" | "webwindow" | "clipSync";
  const pendingAction = useRef<{ endpointId: string; name: string; kind: DeviceAction; at: number } | null>(null);
  const [portsTarget, setPortsTarget] = useState<{ connId: number; endpointId: string; name: string } | null>(null);
  const [editorTarget, setEditorTarget] = useState<{ connId: number; endpointId: string; name: string } | null>(null);
  const [webIdeTarget, setWebIdeTarget] = useState<{ connId: number; endpointId: string; name: string } | null>(null);
  const [webWindowTarget, setWebWindowTarget] = useState<{ connId: number; endpointId: string; name: string } | null>(null);
  const [hopTarget, setHopTarget] = useState<{ endpointId: string; name: string } | null>(null);
  /** 这台设备已经连上的连接（正在看它的会话页，或者开着的终端标签） */
  const openTarget = (endpointId: string): SessionTarget | undefined =>
    sessionTarget?.info.endpoint_id === endpointId ? sessionTarget : tabs.find((tab) => tab.info.endpoint_id === endpointId && tab.state === "open");
  /** 正在把本机代理借给这台设备的那个反向转发（关了标签也还在借的也算） */
  const lendingFor = (endpointId: string) => reverses.find((r) => r.proxy && r.endpoint_id === endpointId);
  /** 这台设备上正在转发的端口（关了标签也不停） */
  const forwardsFor = (endpointId: string) => forwards.filter((f) => f.endpoint_id === endpointId);
  const runAction = (kind: DeviceAction, target: SessionTarget, name: string) => {
    if (kind === "ports") return setPortsTarget({ connId: target.connId, endpointId: target.info.endpoint_id, name });
    if (kind === "editor") return setEditorTarget({ connId: target.connId, endpointId: target.info.endpoint_id, name });
    if (kind === "webide") return setWebIdeTarget({ connId: target.connId, endpointId: target.info.endpoint_id, name });
    if (kind === "webwindow") return setWebWindowTarget({ connId: target.connId, endpointId: target.info.endpoint_id, name });
    if (kind === "clipSync") {
      onToggleClipSync?.(target.info.endpoint_id, target.connId, name);
      return;
    }
    if (kind === "lendRelay") {
      void api.friendRelayLendToPeer(target.connId, name, 86_400)
        .then((res) => {
          if (res.accepted) {
            toast.success(t("「{{name}}」已采用你的好友中继名片，现可经由你的节点互连", { name }));
          } else {
            toast.notice(res.message || t("「{{name}}」暂未采用你借出的中继", { name }));
          }
        })
        .catch((e) => toast.error(String(e)));
      return;
    }
    void lendProxy(target.connId, name).then(onForwardsChanged);
  };
  useEffect(() => {
    const pending = pendingAction.current;
    if (!pending) return;
    // 那次没连上：过了一分钟就不再等，免得以后手动连上时突然借网
    if (Date.now() - pending.at > 60_000) {
      pendingAction.current = null;
      return;
    }
    const target = openTarget(pending.endpointId);
    if (!target) return;
    pendingAction.current = null;
    runAction(pending.kind, target, pending.name);
  });
  const networkActions = (endpointId: string, name: string, platform: string, connect: () => void, disabled: boolean): MenuAction[] => {
    const lending = lendingFor(endpointId);
    const clipSyncActive = clipSyncEndpoints.includes(endpointId);
    const target = openTarget(endpointId);
    const act = (kind: DeviceAction) => {
      if (target) return runAction(kind, target, name);
      pendingAction.current = { endpointId, name, kind, at: Date.now() };
      connect();
    };
    return [
      lending
        ? { id: "lend-stop", label: t("停止借网"), icon: <Square className="size-4" />, separated: true,
          onAction: () => void api.stopReverse(lending.id).then(() => { onForwardsChanged(); toast.success(t("已停止借网")); }) }
        : { id: "lend", label: t("把本机代理借给这台设备"), icon: <Globe className="size-4" />, separated: true, disabled, onAction: () => act("lend") },
      ...(!isMobile
        ? [{ id: "lend-relay", label: t("把我的中继借给这台设备"), icon: <Share2 className="size-4" />, disabled, onAction: () => act("lendRelay") }]
        : []),
      ...(!isMobile && onToggleClipSync
        ? [
            clipSyncActive
              ? {
                  id: "clip-sync-stop",
                  label: t("停止同步剪贴板"),
                  icon: <Square className="size-4" />,
                  onAction: () => onToggleClipSync(endpointId, target?.connId, name),
                }
              : {
                  id: "clip-sync-start",
                  label: t("同步剪贴板（零画面流量）"),
                  icon: <ClipboardCopy className="size-4" />,
                  disabled,
                  onAction: () => act("clipSync"),
                },
          ]
        : []),
      { id: "hop-connect", label: t("通过此好友跳板连接…"), icon: <ArrowRightLeft className="size-4" />, disabled: busy, onAction: () => setHopTarget({ endpointId, name }) },
      { id: "ports", label: t("端口转发…"), icon: <Cable className="size-4" />, disabled, onAction: () => act("ports") },
      // 用本机 VS Code / Cursor 经 SSH 打开、或网页版 VS Code：受控机需是电脑端
      ...(["macos", "windows", "linux"].includes(platform)
        ? [
            { id: "editor", label: t("用本机 VS Code 打开…"), icon: <Code2 className="size-4" />, disabled, onAction: () => act("editor") },
            { id: "webide", label: t("用网页版 VS Code 打开…"), icon: <Globe className="size-4" />, disabled, onAction: () => act("webide") },
            { id: "webwindow", label: t("打开远程网页窗口…"), icon: <AppWindow className="size-4" />, disabled, onAction: () => act("webwindow") },
          ]
        : []),
    ];
  };
  const sendActions = (endpointId: string, disabled: boolean): MenuAction[] => [
    { id: "send-files", label: t("发送文件…"), icon: <FileUp className="size-4" />, disabled, separated: true, onAction: () => void sendTo(endpointId, false) },
    { id: "send-folder", label: t("发送文件夹…"), icon: <FolderUp className="size-4" />, disabled, onAction: () => void sendTo(endpointId, true) },
  ];

  // 设备和附近设备的右键菜单；会话行的菜单在 DeviceSessions 里，先接到就不会冒泡到这里
  const onContextMenu = (e: MouseEvent) => {
    const el = (e.target as HTMLElement).closest<HTMLElement>("[data-menu]");
    if (!el) return;
    const [kind, endpointId] = (el.dataset.menu ?? "").split(":");
    const actions = menuActions(kind, endpointId);
    if (actions.length) menu.open(e, actions);
  };
  // 首页的设备卡片右键时也弹这份菜单，两边一模一样
  useEffect(() => {
    deviceMenuBridge.open = (e, endpointId) => {
      const kind = devices.some((d) => d.endpoint_id === endpointId) ? "device" : "nearby";
      const actions = menuActions(kind, endpointId);
      if (actions.length) menu.open(e, actions);
    };
    return () => { deviceMenuBridge.open = undefined; };
  });
  function menuActions(kind: string, endpointId: string): MenuAction[] {
    let actions: MenuAction[] = [];
    if (kind === "device") {
      const device = devices.find((d) => d.endpoint_id === endpointId);
      if (!device) return [];
      const target = targetFor(endpointId);
      const offline = statuses.get(endpointId)?.state === "offline";
      actions = target
        ? [
          { id: "new", label: t("新建会话"), icon: <Plus className="size-4" />, onAction: () => onOpenSession(target) },
          { id: "refresh", label: t("刷新会话"), icon: <RefreshCw className="size-4" />, onAction: onSessionsChanged },
        ]
        : [
          { id: "new", label: t("新建会话"), icon: <Plus className="size-4" />, disabled: busy || offline, onAction: () => connectOpen(device, null) },
          { id: "connect", label: t("连接"), icon: <ArrowUpRight className="size-4" />, disabled: busy || offline, onAction: () => connectDevice(device) },
          { id: "refresh", label: t("刷新状态"), icon: <RefreshCw className="size-4" />, onAction: () => void api.refreshDevices() },
        ];
      actions = [
        ...actions,
        ...controlAction(device, target, () => connectDevice(device), !target && (busy || offline)),
        ...networkActions(endpointId, deviceLabel(device), device.platform, () => connectDevice(device), !target && (busy || offline)),
        { id: "remark", label: deviceRemark(device).trim() ? t("修改备注") : t("添加备注"), icon: <Pencil className="size-4" />, onAction: () => setRemarkTarget({ endpointId, name: device.name, remark: deviceRemark(device) }) },
        ...sendActions(endpointId, !target && offline),
        ...(device.code ? [{ id: "copy", label: t("复制设备码"), icon: <Copy className="size-4" />, onAction: () => void copyCode(device.code) }] : []),
        { id: "forget", label: t("从连接历史移除"), icon: <Trash2 className="size-4" />, danger: true, separated: true, onAction: () => void forget(endpointId) },
      ];
    } else if (kind === "local") {
      if (!localTarget) return [];
      actions = [
        { id: "new", label: t("新建会话"), icon: <Plus className="size-4" />, onAction: () => onOpenSession(localTarget) },
        { id: "refresh", label: t("刷新会话"), icon: <RefreshCw className="size-4" />, onAction: onSessionsChanged },
      ];
    } else if (kind === "nearby") {
      const device = nearby.find((d) => d.endpoint_id === endpointId);
      if (!device) return [];
      const target = targetFor(endpointId);
      actions = target
        ? [{ id: "new", label: t("新建会话"), icon: <Plus className="size-4" />, onAction: () => onOpenSession(target) }]
        : [{ id: "connect", label: t("连接"), icon: <ArrowUpRight className="size-4" />, disabled: busy || !device.online, onAction: () => onConnectLan(device) }];
      actions.push(...controlAction(device, target, () => onConnectLan(device), !target && (busy || !device.online)));
      actions.push(...networkActions(endpointId, deviceLabel(device), device.platform, () => onConnectLan(device), !target && (busy || !device.online)));
      actions.push({
          id: "remark",
          label: deviceRemark(device) ? t("修改备注") : t("添加备注"),
          icon: <Pencil className="size-4" />,
          onAction: () => setRemarkTarget({ endpointId, name: device.name, remark: deviceRemark(device) }),
      });
      actions = [...actions, ...sendActions(endpointId, !target && !device.online)];
    }
    return actions;
  }

  return (
    <aside id="connection-sidebar" className="connection-sidebar" data-collapsed={open ? undefined : ""} aria-label={t("连接历史")} onContextMenu={onContextMenu}>
      {menu.element}
      {remarkTarget && (
        <RemarkDialog
          open
          title={t("设备备注")}
          description={remarkTarget.name}
          initialValue={remarkTarget.remark}
          onOpenChange={(next) => !next && setRemarkTarget(null)}
          onSave={async (remark) => {
            const target = remarkTarget;
            await remarks.saveDevice(target.endpointId, remark);
            onRefresh();
            toast.success(t("设备备注已保存"));
          }}
        />
      )}
      {portsTarget && (
        <PortForwardsDialog open onOpenChange={(next) => !next && setPortsTarget(null)}
          connId={portsTarget.connId} deviceName={portsTarget.name}
          forwards={forwardsFor(portsTarget.endpointId)}
          reverses={reverses.filter((f) => f.endpoint_id === portsTarget.endpointId)}
          onChanged={onForwardsChanged} />
      )}
      {editorTarget && (
        <OpenInEditorDialog open onOpenChange={(next) => !next && setEditorTarget(null)}
          connId={editorTarget.connId} endpointId={editorTarget.endpointId} deviceName={editorTarget.name} />
      )}
      {webIdeTarget && (
        <OpenWebIdeDialog open onOpenChange={(next) => !next && setWebIdeTarget(null)}
          connId={webIdeTarget.connId} endpointId={webIdeTarget.endpointId} deviceName={webIdeTarget.name}
          onStateChanged={onForwardsChanged} />
      )}
      {webWindowTarget && (
        <OpenWebWindowDialog open onOpenChange={(next) => !next && setWebWindowTarget(null)}
          connId={webWindowTarget.connId} endpointId={webWindowTarget.endpointId} deviceName={webWindowTarget.name}
          onStateChanged={onForwardsChanged} />
      )}
      {hopTarget && (
        <HopConnectDialog
          open
          onOpenChange={(next) => !next && setHopTarget(null)}
          helperEndpointId={hopTarget.endpointId}
          helperName={hopTarget.name}
          ov={ov}
          onConnected={(res) => onHopConnected?.(res)}
        />
      )}
      <div className="connection-sidebar-inner">
        <CollaborationSidebarStatus />
        <Accordion allowsMultipleExpanded expandedKeys={expandedSections}
          onExpandedChange={(keys) => setExpandedSections(new Set([...keys].map(String)))}>
        {local && localTarget && localId && (
          <Accordion.Item id="local" className="recent-section">
            <Accordion.Heading level={2} id="local-title">
              <Accordion.Trigger className="min-w-0 gap-2 rounded-lg px-2 py-2 text-[13px] text-left">
                <Monitor className="size-3.5 text-muted-foreground" />
                <span className="flex-1">{t("本机")}</span>
                <Accordion.Indicator className="size-3.5" />
              </Accordion.Trigger>
            </Accordion.Heading>
            <Accordion.Panel>
              <Accordion allowsMultipleExpanded expandedKeys={expanded}
                onExpandedChange={(keys) => setExpanded(new Set([...keys].map(String)))}>
                <Accordion.Item id={localId} className="py-1">
                  <Accordion.Heading className="flex items-stretch" data-menu={`local:${localId}`}>
                    <CollaborationAnchor endpoint={{ deviceId: localId, deviceName: local.info.name }}>
                    <Button slot={null} variant="ghost"
                      className="h-auto min-w-0 flex-1 justify-start gap-2 rounded-lg px-2 py-2 text-xs"
                      aria-label={t("查看本机的会话 {{name}}", { name: local.info.name })}
                      title={t("在本机开终端、查看后台会话")}
                      onPress={() => onShowSessions(localTarget)}>
                      {deviceIcon(localId, local.info.platform)}
                      <span className="min-w-0 flex-1 truncate text-left">{local.info.name}</span>
                      <span className="presence-label" data-kind="local">{t("本机")}</span>
                    </Button>
                    <Accordion.Trigger className="w-8 min-w-0 flex-none justify-center rounded-lg p-2"
                      aria-label={t("{{value}}本机的会话", { value: expanded.has(localId) ? t("收起") : t("展开") })}>
                      <Accordion.Indicator className="size-3.5" />
                    </Accordion.Trigger>
                    </CollaborationAnchor>
                  </Accordion.Heading>
                  <Accordion.Panel>
                    <div className="pb-2">
                      <div className="ml-4 min-w-0 border-l border-border pl-2">
                        {open && expandedSections.has("local") && expanded.has(localId) && <DeviceSessions
                          key="local" target={localTarget}
                          deviceName={local.info.name}
                          tabs={tabs.filter((tab) => tab.info.endpoint_id === localId)}
                          endpointId={localId}
                          snapshot={liveSessions[local.conn_id]}
                          activeKey={sessionTarget ? null : activeKey} busy={busy}
                          onChangeSessions={(sessions) => onSessionsLocalChange(local.conn_id, sessions)}
                          onConnectOpen={() => onOpenSession(localTarget)}
                          onConnectClear={() => {}}
                          onOpen={onOpenSession} onSelect={onSelectTab}
                          onEnded={(id) => onSessionEnded(localId, id)}
                          openMenu={menu.open} />}
                      </div>
                    </div>
                  </Accordion.Panel>
                </Accordion.Item>
              </Accordion>
            </Accordion.Panel>
          </Accordion.Item>
        )}
        <Accordion.Item id="nearby" className="recent-section">
          <Accordion.Heading level={2} id="nearby-title" className="grid grid-cols-[max-content_1.5rem_minmax(0,1fr)] items-center gap-2">
            <Accordion.Trigger className="col-span-3 col-start-1 row-start-1 grid grid-cols-subgrid min-w-0 gap-2 rounded-lg px-2 py-2 text-[13px] text-left">
              <span className="flex items-center gap-2"><Radar className="size-3.5 text-muted-foreground" />{t("附近设备")}</span>
              <span aria-hidden="true" />
              <span className="flex items-center justify-end gap-2">
                <Badge variant="secondary">{nearby.length}</Badge>
                <Accordion.Indicator className="size-3.5" />
              </span>
            </Accordion.Trigger>
            <Button slot={null} variant="ghost" size="icon-sm"
              className="col-start-2 row-start-1 z-10 size-6 min-w-0 text-muted-foreground"
              title={t("刷新附近设备")} aria-label={t("刷新附近设备")} disabled={scanning}
              onPress={onScanNearby}>
              <RefreshCw className={scanning ? "size-3 animate-spin" : "size-3"} />
            </Button>
          </Accordion.Heading>
          <Accordion.Panel aria-busy={scanning}>
          {nearby.length ? (
            <div className="flex flex-col">
              {nearby.map((device) => (
                <div key={device.endpoint_id} data-menu={`nearby:${device.endpoint_id}`}>
                <CollaborationAnchor endpoint={{ deviceId: device.endpoint_id, deviceName: deviceLabel(device) }} disabled={!device.online}>
                <Button variant="ghost" disabled={busy || !device.online}
                  className="h-auto w-full min-w-0 justify-start gap-2 rounded-lg px-2 py-2 text-xs font-normal"
                  aria-label={`${deviceLabel(device)}${connected.has(device.endpoint_id) ? t("（已连接）") : device.online ? "" : t("（离线）")}`}
                  title={device.online ? t("连接 {{value}}", { value: deviceLabel(device) }) : t("{{value}} · 离线", { value: deviceLabel(device) })} onClick={() => onConnectLan(device)}>
                  {deviceIcon(device.endpoint_id, device.platform)}
                  <span className="min-w-0 flex-1 truncate text-left">{deviceLabel(device)}</span>
                  {clipSyncEndpoints.includes(device.endpoint_id) && (
                    <span className="lan-mark lend-mark" title={t("正在与这台设备双向同步剪贴板（零画面流量），右键可以停止")}>
                      <ClipboardCopy aria-hidden="true" /><span className="sr-only">{t("剪贴板同步中")}</span>
                    </span>
                  )}
                </Button>
                </CollaborationAnchor>
                </div>
              ))}
            </div>
          ) : (
            <p className="recent-placeholder">
              {t("暂无附近设备")}
            </p>
          )}
          </Accordion.Panel>
        </Accordion.Item>
        <Accordion.Item id="history" className="recent-section">
          <Accordion.Heading level={2} id="recent-title">
            <Accordion.Trigger className="min-w-0 gap-2 rounded-lg px-2 py-2 text-[13px] text-left">
              <History className="size-3.5 text-muted-foreground" />
              <span className="flex-1">{t("连接历史")}</span>
              <Badge variant="secondary">{devices.length}</Badge>
              <Accordion.Indicator className="size-3.5" />
            </Accordion.Trigger>
          </Accordion.Heading>
          <Accordion.Panel>
          {devices.length ? (
            <Accordion allowsMultipleExpanded expandedKeys={expanded}
              onExpandedChange={(keys) => setExpanded(new Set([...keys].map(String)))}>
              {devices.map((device) => {
                const label = deviceLabel(device);
                const deviceTabs = tabs.filter((tab) => tab.info.endpoint_id === device.endpoint_id);
                const target = sessionTarget?.info.endpoint_id === device.endpoint_id ? sessionTarget : deviceTabs.find((tab) => tab.state !== "closed");
                // A device can have multiple connections: match the visible terminal first.
                const pathTarget = deviceTabs.find((tab) => tab.key === activeKey && tab.state !== "closed") ?? target;
                const status = statuses.get(device.endpoint_id);
                return (
                  <Accordion.Item id={device.endpoint_id} key={device.endpoint_id} className="py-1">
                    <Accordion.Heading className="flex items-stretch" data-menu={`device:${device.endpoint_id}`}>
                      <CollaborationAnchor endpoint={{ deviceId: device.endpoint_id, deviceName: label }}
                        disabled={!target && status?.state === "offline"}>
                      <Button slot={null} variant="ghost"
                        className="h-auto min-w-0 flex-1 justify-start gap-2 rounded-lg px-2 py-2 text-xs"
                        aria-label={`${target ? t("查看会话") : t("连接")} ${label}`}
                        disabled={!target && busy}
                        onPress={() => target ? onShowSessions(target) : connectDevice(device)}
                        data-offline={!target && status?.state === "offline" ? "" : undefined}>
                        {deviceIcon(device.endpoint_id, device.platform)}
                        <span className="min-w-0 flex-1 truncate text-left" title={deviceRemark(device).trim() ? `${label} · ${device.name}` : undefined}>{label}</span>
                        {lanOnline.has(device.endpoint_id) && (
                          <span className="lan-mark" title={t("在同一个局域网里，连接不经过牵线服务器")}>
                            <House aria-hidden="true" /><span className="sr-only">{t("局域网")}</span>
                          </span>
                        )}
                        {forwardsFor(device.endpoint_id).length > 0 && (
                          <span className="lan-mark lend-mark" title={t("正在转发这台设备上的 {{count}} 个端口，关了终端标签也不停，右键「端口转发…」可以管理", { count: forwardsFor(device.endpoint_id).length })}>
                            <Cable aria-hidden="true" /><span className="sr-only">{t("端口转发中")}</span>
                          </span>
                        )}
                        {lendingFor(device.endpoint_id) && (
                          <span className="lan-mark lend-mark" title={t("正在把本机代理借给这台设备，右键可以停止")}>
                            <Globe aria-hidden="true" /><span className="sr-only">{t("借网中")}</span>
                          </span>
                        )}
                        {clipSyncEndpoints.includes(device.endpoint_id) && (
                          <span className="lan-mark lend-mark" title={t("正在与这台设备双向同步剪贴板（零画面流量），右键可以停止")}>
                            <ClipboardCopy aria-hidden="true" /><span className="sr-only">{t("剪贴板同步中")}</span>
                          </span>
                        )}
                        <PresenceLabel status={status} connected={!!pathTarget} path={pathTarget ? paths[pathTarget.connId] : undefined} />
                      </Button>
                      <Accordion.Trigger className="w-8 min-w-0 flex-none justify-center rounded-lg p-2"
                        aria-label={t("{{value}} {{label}}的会话", { value: expanded.has(device.endpoint_id) ? t("收起") : t("展开"), label })}>
                        <Accordion.Indicator className="size-3.5" />
                      </Accordion.Trigger>
                      </CollaborationAnchor>
                    </Accordion.Heading>
                    <Accordion.Panel>
                      {/* Padding participates in the panel's measured height; bottom margins can be clipped. */}
                      <div className="pb-2">
                        <div className="ml-4 min-w-0 border-l border-border pl-2">
                          {open && expandedSections.has("history") && expanded.has(device.endpoint_id) && <DeviceSessions
                            key={target?.connId ?? "disconnected"} target={target} status={status} tabs={deviceTabs}
                            deviceName={label}
                            endpointId={device.endpoint_id}
                            snapshot={target ? liveSessions[target.connId] : undefined}
                            activeKey={sessionTarget ? null : activeKey} busy={busy}
                            onChangeSessions={(sessions) => target && onSessionsLocalChange(target.connId, sessions)}
                            onConnectOpen={(id) => connectOpen(device, id)}
                            onConnectClear={(id) => {
                              onPendingClear(device.endpoint_id, id);
                              connectDevice(device);
                            }}
                            onOpen={onOpenSession} onSelect={onSelectTab}
                            onEnded={(id) => onSessionEnded(device.endpoint_id, id)}
                            openMenu={menu.open} />}
                        </div>
                      </div>
                    </Accordion.Panel>
                  </Accordion.Item>
                );
              })}
            </Accordion>
          ) : <p className="recent-placeholder">{t("暂无连接历史")}</p>}
          </Accordion.Panel>
        </Accordion.Item>
        {enabledModules.length > 0 && (
          <Accordion.Item id="modules" className="recent-section">
            <Accordion.Heading level={2} id="modules-title">
              <Accordion.Trigger className="min-w-0 gap-2 rounded-lg px-2 py-2 text-[13px] text-left">
                <Puzzle className="size-3.5 text-muted-foreground" />
                <span className="flex-1">{t("可选子模块")}</span>
                <Badge variant="secondary">{enabledModules.length}</Badge>
                <Accordion.Indicator className="size-3.5" />
              </Accordion.Trigger>
            </Accordion.Heading>
            <Accordion.Panel>
              <div className="flex flex-col">
                {enabledModules.map((mod) => {
                  const active = activeModuleId === mod.id;
                  return (
                    <Button
                      key={mod.id}
                      variant={active ? "secondary" : "ghost"}
                      className="h-auto w-full min-w-0 justify-start gap-2 rounded-lg px-2 py-2 text-xs font-normal"
                      aria-current={active ? "page" : undefined}
                      onPress={() => onSelectModule?.(mod.id)}
                    >
                      {mod.id === "external_sync" ? (
                        <ShieldCheck className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                      ) : mod.id === "agent_quota" ? (
                        <Gauge className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                      ) : (
                        <Puzzle className="size-3.5 shrink-0 text-muted-foreground" aria-hidden="true" />
                      )}
                      <span className="min-w-0 flex-1 truncate text-left">{tr(mod.name)}</span>
                      {mod.state === "running" && (
                        <span className="status-dot" data-kind="local" aria-hidden="true" />
                      )}
                      {mod.state === "failed" && (
                        <span className="status-dot" data-kind="off" aria-hidden="true" />
                      )}
                    </Button>
                  );
                })}
              </div>
            </Accordion.Panel>
          </Accordion.Item>
        )}
        </Accordion>
      </div>
      {/* 固定在侧边栏底部，不跟着列表滚：去 GitHub 点个 Star */}
      <div className="sidebar-footer">
        <Button variant="outline" size="sm" className="sidebar-star-button"
          title={t("打开 GitHub 仓库，觉得好用欢迎点个 Star")}
          onClick={() => { api.openUrl(REPO_URL).catch((e) => toast.error(String(e))); }}>
          <GithubMark className="size-3.5" />
          <span className="min-w-0 flex-1 truncate text-left">{t("在 GitHub 上点个 Star")}</span>
          <Star className="sidebar-star-icon" aria-hidden="true" />
        </Button>
      </div>
    </aside>
  );
}

/** 设备行右边的在线状态：在线显示延迟（直连绿色、中继黄色），离线、旧版本各有提示 */
function PresenceLabel({ status, connected, path }: { status?: DeviceStatus; connected: boolean; path?: PathInfo }) {
  if (!connected && status && (status.probing || status.state === "checking")) {
    return (
      <Tooltip content={t("正在与设备握手并探测延迟")}>
        <TooltipTrigger<"span"> render={(props) => <span {...props} />}
          role="status" aria-label={t("正在探测")} className="presence-label" data-kind="checking">
          <LoaderCircle className="presence-spinner animate-spin" aria-hidden="true" />
          <span>{t("探测中…")}</span>
        </TooltipTrigger>
      </Tooltip>
    );
  }
  if (connected || status?.state === "online") {
    const p = connected ? path : status?.path;
    const label = connected ? t("已连接") : t("在线");
    const tip = `${label} · ${connected ? t("终端连接") : t("后台探测")} · ${pathLabel(p)}${p?.remote ? ` · ${p.remote}` : ""}`;
    return (
      <Tooltip content={tip}>
        <TooltipTrigger<"span"> render={(props) => <span {...props} />}
          role="presentation" tabIndex={-1} className="presence-label" data-kind={p?.kind ?? "unknown"}>
          {p?.rtt_ms != null && p.kind !== "unknown" ? `${p.rtt_ms} ms` : label}
        </TooltipTrigger>
      </Tooltip>
    );
  }
  if (!status) return null;
  if (status.state === "offline") return <span className="presence-label" data-kind="off">{t("离线")}</span>;
  if (status.state === "old_version") return (
    <Tooltip content={t("对方的 P2PCLI 版本旧，升级后能显示延迟和会话")}>
      <TooltipTrigger<"span"> render={(props) => <span {...props} />}
        role="presentation" tabIndex={-1} className="presence-label">{t("需更新")}</TooltipTrigger>
    </Tooltip>
  );
  return null;
}
