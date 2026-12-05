import type { MouseEvent } from "react";
import { Monitor, SquareTerminal } from "lucide-react";
import { pathLabel, type DeviceStatus, type NearbyDevice, type Overview, type PathInfo } from "../api";
import { Button } from "@/components/ui/button";
import { PlatformIcon } from "./PlatformIcon";
import { useRemarks } from "./Remarks";
import { canBeControlled, openRemoteControl, type SessionTarget } from "./RemoteSessions";
import { deviceMenuBridge } from "./ConnectionSidebar";
import { t } from "@/i18n";

/** 首页卡片上的一台设备：连接历史里的（有设备码），或者只在局域网里看到的 */
export interface HomeDevice {
  endpoint_id: string;
  name: string;
  platform: string;
  /** 连接历史里的才有；局域网里看到的按公钥连 */
  code: string | null;
  /** 只在局域网里看到、局域网里在线 */
  lanOnline: boolean;
}

/**
 * 首页要显示的设备：连接历史（和侧边栏一样，同一台只留最近的一条），再加上连接历史里没有、
 * 局域网里在线的附近设备。顺序照侧边栏，不按在线重排，免得探测状态一变卡片跳来跳去
 */
export function homeDevices(ov: Overview | null): HomeDevice[] {
  const seen = new Set<string>();
  const list: HomeDevice[] = [];
  for (const d of ov?.recent ?? []) {
    if (seen.has(d.endpoint_id)) continue;
    seen.add(d.endpoint_id);
    list.push({ endpoint_id: d.endpoint_id, name: d.name, platform: d.platform, code: d.code, lanOnline: false });
  }
  for (const d of ov?.nearby ?? []) {
    if (seen.has(d.endpoint_id) || !d.online) continue;
    seen.add(d.endpoint_id);
    list.push({ endpoint_id: d.endpoint_id, name: d.name, platform: d.platform, code: null, lanOnline: true });
  }
  return list;
}

/**
 * 首页的设备卡片：上面是对方设备的样子（先用按系统区分的渐变，以后换成对方的壁纸），
 * 下面是名字和「终端」「远程」两个按钮。点卡片本身和点侧边栏里的设备一样：连上了看会话，没连上就去连。
 * 右键弹出和侧边栏一样的菜单
 */
export function DeviceCards({ ov, devices, targets, paths, busy, onConnect, onConnectLan, onOpenSession, onShowSessions, onPendingOpen }: {
  ov: Overview | null;
  devices: HomeDevice[];
  /** 每台设备正连着的那条连接（开着的终端标签，或者正在看它的会话页） */
  targets: Map<string, SessionTarget>;
  paths: Record<number, PathInfo>;
  busy: boolean;
  onConnect: (code: string) => void;
  onConnectLan: (device: NearbyDevice) => void;
  onOpenSession: (target: SessionTarget) => void;
  onShowSessions: (target: SessionTarget) => void;
  /** 没连上的设备点了「终端」：连上以后直接开一个新终端 */
  onPendingOpen: (endpointId: string, sessionId: string | null) => void;
}) {
  const remarks = useRemarks();
  const statuses = new Map((ov?.devices ?? []).map((d) => [d.endpoint_id, d]));
  const lanOnline = new Set((ov?.nearby ?? []).filter((d) => d.online).map((d) => d.endpoint_id));

  return (
    <ul className="device-cards" aria-label={t("我的设备")}>
      {devices.map((device) => {
        const label = remarks.device(device.endpoint_id) || device.name;
        const target = targets.get(device.endpoint_id);
        const status = statuses.get(device.endpoint_id);
        // 局域网里看得到的不算离线：照样能按公钥连
        const offline = !target && !lanOnline.has(device.endpoint_id) && status?.state === "offline";
        const connect = () => {
          if (lanOnline.has(device.endpoint_id) || !device.code) {
            onConnectLan({ endpoint_id: device.endpoint_id, name: device.name, platform: device.platform, online: true });
          } else {
            onConnect(device.code);
          }
        };
        const openTerminal = () => {
          if (target) return onOpenSession(target);
          onPendingOpen(device.endpoint_id, null);
          connect();
        };
        const openScreen = () => {
          if (!target) connect();
          openRemoteControl({ endpoint_id: device.endpoint_id, name: label, platform: device.platform });
        };
        const controllable = canBeControlled(device.platform);
        const cantReach = !target && (busy || offline);
        return (
          <li key={device.endpoint_id} className="device-card" data-offline={offline ? "" : undefined}
            onContextMenu={(e: MouseEvent) => deviceMenuBridge.open?.(e, device.endpoint_id)}>
            <button type="button" className="device-card-main" disabled={!target && busy}
              aria-label={`${target ? t("查看会话") : t("连接")} ${label}`}
              onClick={() => target ? onShowSessions(target) : connect()}>
              <span className="device-card-cover" data-platform={device.platform}>
                <span className="device-card-cover-icon"><PlatformIcon platform={device.platform} decorative /></span>
                <CardStatus status={status} connected={!!target} path={target ? paths[target.connId] : undefined} lan={lanOnline.has(device.endpoint_id)} />
              </span>
              <span className="device-card-info">
                <PlatformIcon platform={device.platform} decorative />
                <span className="device-card-name" title={label !== device.name ? `${label} · ${device.name}` : label}>{label}</span>
                {!!status?.sessions.length && (
                  <span className="device-card-sessions">{t("{{count}} 个会话", { count: status.sessions.length })}</span>
                )}
              </span>
            </button>
            <div className="device-card-actions">
              <Button size="sm" variant="secondary" className="flex-1" isDisabled={cantReach}
                aria-label={`${t("新建终端")} · ${label}`} onPress={openTerminal}>
                <SquareTerminal data-icon="inline-start" />{t("终端")}
              </Button>
              <Button size="sm" variant="secondary" className="flex-1" isDisabled={!controllable || cantReach}
                aria-label={`${t("远程控制")} · ${label}`} onPress={openScreen}>
                <Monitor data-icon="inline-start" />{t("远程")}
              </Button>
            </div>
          </li>
        );
      })}
    </ul>
  );
}

/** 卡片左上角的状态：已连接、在线显示线路和延迟，离线、旧版本、探测中各有提示 */
function CardStatus({ status, connected, path, lan }: { status?: DeviceStatus; connected: boolean; path?: PathInfo; lan: boolean }) {
  if (connected || status?.state === "online") {
    const p = connected ? path : status?.path;
    return <span className="device-card-status" data-kind={p?.kind ?? "unknown"}><i />{connected ? `${t("已连接")} · ${pathLabel(p)}` : pathLabel(p)}</span>;
  }
  if (lan) return <span className="device-card-status" data-kind="ipv4"><i />{t("局域网")}</span>;
  if (!status) return null;
  if (status.probing || status.state === "checking") return <span className="device-card-status" data-kind="checking"><i />{t("探测中…")}</span>;
  if (status.state === "offline") return <span className="device-card-status" data-kind="off"><i />{t("离线")}</span>;
  if (status.state === "old_version") return <span className="device-card-status" data-kind="off"><i />{t("需更新")}</span>;
  return null;
}
