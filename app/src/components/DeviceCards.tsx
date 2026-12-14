import { useEffect, useRef, useState, type MouseEvent } from "react";
import { Monitor, SquareTerminal } from "lucide-react";
import { api, pathLabel, type DeviceStatus, type NearbyDevice, type Overview, type PathInfo } from "../api";
import { Button } from "@/components/ui/button";
import { PlatformIcon } from "./PlatformIcon";
import { useRemarks } from "./Remarks";
import { canBeControlled, openRemoteControl, type SessionTarget } from "./RemoteSessions";
import { deviceMenuBridge } from "./ConnectionSidebar";
import { dedupeNearby, disambiguateLabels } from "@/lib/deviceList";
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
  const selfId = ov?.endpoint_id ?? ov?.local?.info.endpoint_id ?? null;
  const seen = new Set<string>(selfId ? [selfId] : []);
  const list: HomeDevice[] = [];
  for (const d of ov?.recent ?? []) {
    if (seen.has(d.endpoint_id)) continue;
    seen.add(d.endpoint_id);
    list.push({ endpoint_id: d.endpoint_id, name: d.name, platform: d.platform, code: d.code || null, lanOnline: false });
  }
  for (const d of dedupeNearby(ov?.nearby ?? [], selfId)) {
    if (seen.has(d.endpoint_id) || !d.online) continue;
    seen.add(d.endpoint_id);
    list.push({ endpoint_id: d.endpoint_id, name: d.name, platform: d.platform, code: null, lanOnline: true });
  }
  return list;
}

/**
 * 各台设备记住的壁纸小图：标记变了才重新读，读成 blob 地址给卡片当背景；换掉、删掉时释放旧的
 */
function useWallpapers(statuses: DeviceStatus[]): Map<string, string> {
  const [urls, setUrls] = useState<Map<string, { tag: string; url: string }>>(new Map());
  const loading = useRef(new Map<string, string>());
  const tags = statuses.map((s) => `${s.endpoint_id}:${s.wallpaper ?? ""}`).join("|");
  useEffect(() => {
    const want = new Map(statuses.filter((s) => s.wallpaper).map((s) => [s.endpoint_id, s.wallpaper!]));
    // 对方不给了、从历史里删了：丢掉
    setUrls((cur) => {
      const gone = [...cur].filter(([id, w]) => want.get(id) !== w.tag);
      if (!gone.length) return cur;
      const next = new Map(cur);
      for (const [id, w] of gone) {
        if (!want.has(id)) {
          URL.revokeObjectURL(w.url);
          next.delete(id);
        }
      }
      return next;
    });
    for (const [id, tag] of want) {
      if (loading.current.get(id) === tag) continue;
      loading.current.set(id, tag);
      api.deviceWallpaper(id).then((buf) => {
        if (loading.current.get(id) !== tag) return;
        setUrls((cur) => {
          const next = new Map(cur);
          const old = next.get(id);
          if (old) URL.revokeObjectURL(old.url);
          if (buf.byteLength) next.set(id, { tag, url: URL.createObjectURL(new Blob([buf], { type: "image/jpeg" })) });
          else next.delete(id);
          return next;
        });
      }, () => loading.current.delete(id));
    }
    for (const id of [...loading.current.keys()]) if (!want.has(id)) loading.current.delete(id);
  }, [tags]);
  // 首页卸掉时释放还在用的
  const latest = useRef(urls);
  latest.current = urls;
  useEffect(() => () => {
    for (const w of latest.current.values()) URL.revokeObjectURL(w.url);
  }, []);
  return new Map([...urls].map(([id, w]) => [id, w.url]));
}

/**
 * 首页的设备卡片：上面是对方设备的样子（对方的壁纸；没有就按系统给一个渐变），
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
  const wallpapers = useWallpapers(ov?.devices ?? []);
  const lanOnline = new Set(dedupeNearby(ov?.nearby ?? []).filter((d) => d.online).map((d) => d.endpoint_id));
  const labels = disambiguateLabels(devices, (d) => remarks.device(d.endpoint_id) || d.name);

  return (
    <ul className="device-cards" aria-label={t("我的设备")}>
      {devices.map((device) => {
        const label = labels.get(device.endpoint_id) ?? (remarks.device(device.endpoint_id) || device.name);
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
              <span className="device-card-cover" data-platform={device.platform}
                data-wallpaper={wallpapers.has(device.endpoint_id) ? "" : undefined}
                style={wallpapers.has(device.endpoint_id) ? { backgroundImage: `url("${wallpapers.get(device.endpoint_id)}")` } : undefined}>
                {!wallpapers.has(device.endpoint_id) && (
                  <span className="device-card-cover-icon"><PlatformIcon platform={device.platform} decorative /></span>
                )}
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
