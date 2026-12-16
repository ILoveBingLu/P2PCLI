import { useMemo, useState, type CSSProperties, type MouseEvent } from "react";
import { Switch } from "@heroui/react";
import { api, type GeoLoc, type NearbyDevice, type Overview } from "../api";
import { Button } from "@/components/ui/button";
import { PlatformIcon } from "./PlatformIcon";
import { useRemarks } from "./Remarks";
import { deviceMenuBridge } from "./ConnectionSidebar";
import type { SessionTarget } from "./RemoteSessions";
import type { HomeDevice } from "./DeviceCards";
import dots from "./deviceMapDots.json";
import { intlLocale, t } from "@/i18n";

type Grid = typeof dots.land;
/** 全球一张 0.25 度一格的点阵，见 scripts/gen-map-dots.py */
const GRID: Grid = dots.land;

/** 墨卡托投影的 y，和 scripts/gen-map-dots.py 里的一样 */
const merc = (lat: number) => Math.log(Math.tan(Math.PI / 4 + (lat * Math.PI) / 360));

/** 经纬度换成点阵里的位置，单位是格子（一列一格） */
function toGrid(grid: Grid, lat: number, lng: number) {
  const step = (grid.east - grid.west) / grid.cols;
  return { x: (lng - grid.west) / step, y: (merc(grid.north) - merc(lat)) / ((step * Math.PI) / 180) };
}

function inGrid(grid: Grid, loc: GeoLoc) {
  return loc.lng >= grid.west && loc.lng <= grid.east && loc.lat >= grid.south && loc.lat <= grid.north;
}

/** 每一格是不是陆地，第一次画的时候按游程展开 */
let landCache: Uint8Array | null = null;
function landOf(grid: Grid) {
  if (!landCache) {
    const land = new Uint8Array(grid.cols * grid.rows);
    grid.runs.forEach((row, r) => {
      for (let i = 0; i < row.length; i += 2) land.fill(1, r * grid.cols + row[i], r * grid.cols + row[i] + row[i + 1]);
    });
    landCache = land;
  }
  return landCache;
}

/** 地图上看的那一块：点阵里的左上角、宽高（格子），每隔几格画一个点 */
interface Frame {
  grid: Grid;
  x0: number;
  y0: number;
  w: number;
  h: number;
  step: number;
}

/** 放大看时的宽高比；最少看 12 度经度那么宽（一格 0.25 度），免得只有一台设备时放得太大 */
const ASPECT = 1.6;
const MIN_SPAN = 48;
/** 一行最多画多少个点 */
const MAX_DOTS_ACROSS = 120;
/** 自动时设备铺得比这还宽（半个地球）就直接看全球 */
const AUTO_WORLD_SPAN = 720;
/** 看的范围比这窄（40 度经度）算放大了：同城的几台散开摆；更宽时离得近的叠成一个 */
const ZOOMED_SPAN = 160;

function worldFrame(grid: Grid): Frame {
  return { grid, x0: 0, y0: 0, w: grid.cols, h: grid.rows, step: Math.max(1, Math.round(grid.cols / MAX_DOTS_ACROSS)) };
}

/** 刚好框住这些点的一块，四周留点边；一个点都没有就看全球 */
function fitFrame(grid: Grid, points: { x: number; y: number }[]): Frame {
  if (!points.length) return worldFrame(grid);
  const xs = points.map((p) => p.x);
  const ys = points.map((p) => p.y);
  const [minX, maxX, minY, maxY] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  let w = Math.max((maxX - minX) * 1.5, MIN_SPAN);
  let h = Math.max((maxY - minY) * 1.5, MIN_SPAN / ASPECT);
  if (w / h < ASPECT) w = h * ASPECT;
  else h = w / ASPECT;
  if (w > grid.cols) [w, h] = [grid.cols, grid.cols / ASPECT];
  if (h > grid.rows) [w, h] = [grid.rows * ASPECT, grid.rows];
  const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), hi);
  const x0 = clamp((minX + maxX) / 2 - w / 2, 0, grid.cols - w);
  const y0 = clamp((minY + maxY) / 2 - h / 2, 0, grid.rows - h);
  return { grid, x0, y0, w, h, step: Math.max(1, Math.round(w / MAX_DOTS_ACROSS)) };
}

/** 点阵画成一条路径：每个点是一段长度为 0、两头是圆的线，几千个点也只有一个元素。
 * 隔 step 格取一个点，取的格子跟着整张点阵对齐，换一块看时点不会乱跳 */
function dotPath({ grid, x0, y0, w, h, step }: Frame) {
  const land = landOf(grid);
  const parts: string[] = [];
  const half = Math.floor(step / 2);
  for (let r = Math.floor(y0 / step) * step; r < y0 + h; r += step) {
    for (let c = Math.floor(x0 / step) * step; c < x0 + w; c += step) {
      const rr = r + half;
      const cc = c + half;
      if (rr < grid.rows && cc < grid.cols && land[rr * grid.cols + cc]) parts.push(`M${c + step / 2} ${r + step / 2}h0`);
    }
  }
  return parts.join("");
}

/** 地图上的地名：国内写城市（没有就写省），国外写“城市, 国家” */
export function placeName(loc: GeoLoc) {
  if (loc.country === "中国") return loc.city ?? loc.region ?? loc.country;
  return [loc.city ?? loc.region, loc.country].filter(Boolean).join(", ");
}

interface Pin {
  id: string;
  name: string;
  platform: string;
  loc: GeoLoc;
  /** online：连着或者在线；offline：离线；self：本机 */
  kind: "self" | "online" | "offline";
  device?: HomeDevice;
}

/**
 * 首页的设备地图：每台设备按对方告诉本机的城市画一个点。位置是牵线服务器按外网 IP 查的，只到城市，
 * 开着代理的设备显示的是代理出口的位置。点一下和点卡片一样：连上了看会话，没连上就去连
 */
export function DeviceMap({ ov, devices, targets, busy, onConnect, onConnectLan, onShowSessions }: {
  ov: Overview | null;
  devices: HomeDevice[];
  targets: Map<string, SessionTarget>;
  busy: boolean;
  onConnect: (code: string) => void;
  onConnectLan: (device: NearbyDevice) => void;
  onShowSessions: (target: SessionTarget) => void;
}) {
  const remarks = useRemarks();
  // auto：设备挤在一片就放大到那一片，分散在各大洲就看全球；world：看全球；focus：点了叠在一起的那几台，放大看它们
  const [view, setView] = useState<"auto" | "world" | { focus: string[] }>("auto");
  const [sharing, setSharing] = useState<boolean | null>(null);
  const statuses = new Map((ov?.devices ?? []).map((d) => [d.endpoint_id, d]));
  const lanOnline = new Set((ov?.nearby ?? []).filter((d) => d.online).map((d) => d.endpoint_id));

  const pins: Pin[] = [];
  if (ov?.location) pins.push({ id: ov.endpoint_id, name: ov.name, platform: ov.platform, loc: ov.location, kind: "self" });
  const missing: HomeDevice[] = [];
  for (const device of devices) {
    const loc = statuses.get(device.endpoint_id)?.location;
    if (!loc) {
      missing.push(device);
      continue;
    }
    const online = targets.has(device.endpoint_id) || lanOnline.has(device.endpoint_id) || statuses.get(device.endpoint_id)?.state === "online";
    pins.push({
      id: device.endpoint_id,
      name: remarks.device(device.endpoint_id) || device.name,
      platform: device.platform,
      loc,
      kind: online ? "online" : "offline",
      device,
    });
  }

  const pinKey = pins.map((p) => `${p.id}:${p.loc.lat},${p.loc.lng}:${p.kind}:${p.name}`).join("|");
  const viewKey = typeof view === "string" ? view : view.focus.join(",");
  const frame = useMemo<Frame>(() => {
    const points = (list: Pin[]) => list.filter((p) => inGrid(GRID, p.loc)).map((p) => toGrid(GRID, p.loc.lat, p.loc.lng));
    if (view === "world") return worldFrame(GRID);
    if (typeof view === "object") {
      const focused = pins.filter((p) => view.focus.includes(p.id));
      if (focused.length) return fitFrame(GRID, points(focused));
    }
    const fit = fitFrame(GRID, points(pins));
    return fit.w >= AUTO_WORLD_SPAN ? worldFrame(GRID) : fit;
  }, [viewKey, pinKey]);
  const path = useMemo(() => dotPath(frame), [frame]);
  const zoomed = frame.w <= ZOOMED_SPAN;

  // 放大看时，同一个城市的几台设备围成一小圈，不叠在一起
  const placed = useMemo(() => {
    const groups = new Map<string, Pin[]>();
    for (const p of pins) {
      if (!inGrid(GRID, p.loc)) continue;
      const key = `${p.loc.lat.toFixed(1)},${p.loc.lng.toFixed(1)}`;
      groups.set(key, [...(groups.get(key) ?? []), p]);
    }
    return [...groups.values()].flatMap((group) => group.map((pin, i) => {
      const { x, y } = toGrid(GRID, pin.loc.lat, pin.loc.lng);
      const spread = group.length > 1 && zoomed ? frame.w * 0.02 : 0;
      const angle = (i / group.length) * Math.PI * 2 - Math.PI / 2;
      return { pin, left: (x + Math.cos(angle) * spread - frame.x0) / frame.w, top: (y + Math.sin(angle) * spread - frame.y0) / frame.h };
    })).filter((p) => p.left >= 0 && p.left <= 1 && p.top >= 0 && p.top <= 1);
  }, [frame, pinKey, zoomed]);

  // 看得比较远时，挨得近的几台叠成一个“几台设备”，点一下放大到它们那一片
  const clusters = useMemo(() => {
    if (zoomed) return placed.map((p) => ({ ...p, pins: [p.pin] }));
    const out: { pin: Pin; left: number; top: number; pins: Pin[] }[] = [];
    for (const p of placed) {
      const near = out.find((c) => Math.hypot(c.left - p.left, (c.top - p.top) * (frame.h / frame.w)) < 0.04);
      if (near) near.pins.push(p.pin);
      else out.push({ ...p, pins: [p.pin] });
    }
    return out;
  }, [placed, zoomed]);

  const open = (device: HomeDevice) => {
    const target = targets.get(device.endpoint_id);
    if (target) return onShowSessions(target);
    if (busy) return;
    if (lanOnline.has(device.endpoint_id) || !device.code) {
      onConnectLan({ endpoint_id: device.endpoint_id, name: device.name, platform: device.platform, online: true });
    } else {
      onConnect(device.code);
    }
  };

  const shareOn = sharing ?? ov?.location_share ?? true;
  const setShare = (on: boolean) => {
    setSharing(on);
    api.setLocationShare(on).catch(() => setSharing(null));
  };

  return (
    <div className="device-map-wrap">
      <div className="device-map" style={{ aspectRatio: `${frame.w} / ${frame.h}`, "--map-ratio": frame.w / frame.h } as CSSProperties}>
        <svg viewBox={`${frame.x0} ${frame.y0} ${frame.w} ${frame.h}`} preserveAspectRatio="none" aria-hidden="true">
          <path d={path} className="device-map-dots" style={{ strokeWidth: 0.46 * frame.step }} />
        </svg>
        {clusters.filter((c) => c.pins.length > 1).map(({ pin, left, top, pins: group }) => {
          const style = { left: `${left * 100}%`, top: `${top * 100}%` };
          const kind = group.some((p) => p.kind === "self") ? "self" : group.some((p) => p.kind === "online") ? "online" : "offline";
          const title = group.map((p) => `${p.name} · ${placeName(p.loc)}`).join("\n");
          return (
            <button key={`cluster-${pin.id}`} type="button" className="device-map-pin" data-side={left > 0.72 ? "left" : undefined} data-kind={kind} style={style}
              title={title} aria-label={t("{{count}} 台设备", { count: group.length })}
              onClick={() => setView({ focus: group.map((p) => p.id) })}>
              <span className="device-map-dot" />
              <span className="device-map-label">{t("{{count}} 台设备", { count: group.length })}</span>
            </button>
          );
        })}
        {clusters.filter((c) => c.pins.length === 1).map(({ pin, left, top }) => {
          const place = placeName(pin.loc);
          const state = pin.kind === "self" ? t("本机") : pin.kind === "online" ? t("在线") : t("离线");
          const style = { left: `${left * 100}%`, top: `${top * 100}%` };
          const body = (
            <>
              <span className="device-map-dot" />
              <span className="device-map-label">
                <PlatformIcon platform={pin.platform} decorative />
                <span className="device-map-name">{pin.name}</span>
              </span>
            </>
          );
          const title = `${pin.name} · ${place} · ${state}`;
          return pin.device ? (
            <button key={pin.id} type="button" className="device-map-pin" data-side={left > 0.72 ? "left" : undefined} data-kind={pin.kind} style={style}
              title={title} aria-label={title} disabled={busy && !targets.has(pin.id)}
              onClick={() => open(pin.device!)}
              onContextMenu={(e: MouseEvent) => deviceMenuBridge.open?.(e, pin.id)}>
              {body}
            </button>
          ) : (
            <span key={pin.id} className="device-map-pin" data-side={left > 0.72 ? "left" : undefined} data-kind={pin.kind} style={style} title={title}>{body}</span>
          );
        })}
        <div className="device-map-views" role="group" aria-label={t("地图范围")}>
          {(["auto", "world"] as const).map((name) => (
            <Button key={name} size="sm" variant={view === name ? "secondary" : "ghost"} aria-pressed={view === name}
              title={name === "auto" ? t("设备挤在一片时放大到那一片，分散在各大洲时看全球") : t("看整个世界")}
              onPress={() => setView(name)}>
              {name === "auto" ? t("自动") : t("全球")}
            </Button>
          ))}
        </div>
      </div>
      <div className="device-map-foot">
        <p className="device-map-note">
          {ov?.location
            ? t("位置按外网 IP 估算，只到城市；开着代理的设备显示的是代理出口的位置。")
            : t("还没查到本机的位置：要连上牵线服务器，而且服务器装了 IP 归属地库。")}
          {missing.length > 0 && (
            <> {t("没有位置的设备：{{names}}。对方要更新到新版、开着位置分享，而且和本机配对过。", {
              names: new Intl.ListFormat(intlLocale(), { type: "unit" }).format(missing.map((d) => remarks.device(d.endpoint_id) || d.name)),
            })}</>
          )}
        </p>
        <Switch isSelected={shareOn} onChange={setShare}>
          <Switch.Content>
            <Switch.Control><Switch.Thumb /></Switch.Control>
            <span className="text-sm">{t("让配对过的设备看到本机所在城市")}</span>
          </Switch.Content>
        </Switch>
      </div>
    </div>
  );
}
