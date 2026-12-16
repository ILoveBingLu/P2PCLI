import { useEffect, useMemo, useRef, useState, type MouseEvent, type PointerEvent as ReactPointerEvent } from "react";
import type { GeoLoc, NearbyDevice, Overview } from "../api";
import { PlatformIcon } from "./PlatformIcon";
import { useRemarks } from "./Remarks";
import { deviceMenuBridge } from "./ConnectionSidebar";
import type { SessionTarget } from "./RemoteSessions";
import type { HomeDevice } from "./DeviceCards";
import dots from "./deviceMapDots.json";
import { t } from "@/i18n";

type Grid = typeof dots.land;
/** 全球一张 0.25 度一格的点阵，见 scripts/gen-map-dots.py */
const GRID: Grid = dots.land;
const GRID_ASPECT = GRID.cols / GRID.rows;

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

/** 自动框住设备时最少看 12 度经度那么宽（一格 0.25 度），免得只有一台设备时放得太大 */
const MIN_SPAN = 48;
/** 手动放大最多看到 12 度经度那么宽：点阵是 0.25 度一格，再放大一排就剩不了几个点 */
const MANUAL_MIN_SPAN = 48;
/** 点阵的点在屏幕上多大（像素），放大缩小都一样 */
const DOT_PX = 3.2;
/** 一行最多画多少个点 */
const MAX_DOTS_ACROSS = 120;
/** 自动时设备铺得比这还宽（半个地球）就直接看全球 */
const AUTO_WORLD_SPAN = 720;
/** 看的范围比这窄（40 度经度）算放大了：同城的几台散开摆；更宽时离得近的叠成一个 */
const ZOOMED_SPAN = 160;

/** 按容器真实宽高比铺满全球视图，圆点保持 1:1 正圆且容器尺寸始终不变 */
function worldFrame(grid: Grid, aspect: number): Frame {
  const safeAspect = Number.isFinite(aspect) && aspect > 0.2 ? aspect : GRID_ASPECT;
  let w: number;
  let h: number;
  let x0: number;
  let y0: number;
  if (safeAspect >= grid.cols / grid.rows) {
    h = grid.rows;
    w = h * safeAspect;
    x0 = (grid.cols - w) / 2;
    y0 = 0;
  } else {
    w = grid.cols;
    h = w / safeAspect;
    x0 = 0;
    y0 = (grid.rows - h) / 2;
  }
  return { grid, x0, y0, w, h, step: Math.max(1, Math.round(grid.cols / MAX_DOTS_ACROSS)) };
}

/** 手动缩放、拖动后的一块：宽度在 [最小, 全球] 之间，不拖出全球那块 */
function manualFrame(grid: Grid, aspect: number, x0: number, y0: number, w: number): Frame {
  const world = worldFrame(grid, aspect);
  const width = Math.min(Math.max(w, MANUAL_MIN_SPAN), world.w);
  const h = width / (world.w / world.h);
  const clamp = (v: number, lo: number, hi: number) => Math.min(Math.max(v, lo), Math.max(lo, hi));
  return {
    grid,
    x0: clamp(x0, world.x0, world.x0 + world.w - width),
    y0: clamp(y0, world.y0, world.y0 + world.h - h),
    w: width,
    h,
    step: Math.max(1, Math.round(width / MAX_DOTS_ACROSS)),
  };
}

/** 刚好框住这些点的一块，四周留点边，宽高比始终贴合地图容器；铺太开或无点时看全球 */
function fitFrame(grid: Grid, points: { x: number; y: number }[], aspect: number): Frame {
  const safeAspect = Number.isFinite(aspect) && aspect > 0.2 ? aspect : GRID_ASPECT;
  if (!points.length) return worldFrame(grid, safeAspect);
  const xs = points.map((p) => p.x);
  const ys = points.map((p) => p.y);
  const [minX, maxX, minY, maxY] = [Math.min(...xs), Math.max(...xs), Math.min(...ys), Math.max(...ys)];
  let w = Math.max((maxX - minX) * 1.5, MIN_SPAN);
  let h = Math.max((maxY - minY) * 1.5, MIN_SPAN / safeAspect);
  if (w / h < safeAspect) w = h * safeAspect;
  else h = w / safeAspect;
  if (w >= grid.cols || h >= grid.rows) return worldFrame(grid, safeAspect);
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
  const rStart = Math.max(0, Math.floor(y0 / step) * step);
  const rEnd = Math.min(grid.rows, y0 + h);
  const cStart = Math.max(0, Math.floor(x0 / step) * step);
  const cEnd = Math.min(grid.cols, x0 + w);
  for (let r = rStart; r < rEnd; r += step) {
    const rr = r + half;
    if (rr < 0 || rr >= grid.rows) continue;
    for (let c = cStart; c < cEnd; c += step) {
      const cc = c + half;
      if (cc >= 0 && cc < grid.cols && land[rr * grid.cols + cc]) parts.push(`M${c + step / 2} ${r + step / 2}h0`);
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
 * 首页的设备地图（仅用于桌面端人工查看，不向 CLI / MCP / Agent 暴露位置能力）：
 * 地图区域固定铺满首页剩余空间，默认按设备分布自动框住（分散到各大洲时看全球）；
 * 滚轮、触控板双指缩放，按住空白处拖动，双击空白处回到自动。本机和正连着的设备之间画线。
 * 点一下设备即可连接或查看会话。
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
  const mapRef = useRef<HTMLDivElement | null>(null);
  const [boxAspect, setBoxAspect] = useState(GRID_ASPECT);
  const [boxWidth, setBoxWidth] = useState(0);
  // 手动缩放、拖动过的那一块（左上角和宽度，格子）；null 是自动：设备挤在一片就放大到那一片，分散在各大洲就看全球
  const [manual, setManual] = useState<{ x0: number; y0: number; w: number } | null>(null);
  const statuses = new Map((ov?.devices ?? []).map((d) => [d.endpoint_id, d]));
  const lanOnline = new Set((ov?.nearby ?? []).filter((d) => d.online).map((d) => d.endpoint_id));

  useEffect(() => {
    const el = mapRef.current;
    if (!el) return;
    const update = () => {
      const { width, height } = el.getBoundingClientRect();
      if (width > 10 && height > 10) {
        const next = Math.round((width / height) * 1000) / 1000;
        setBoxAspect((prev) => (Math.abs(prev - next) > 0.002 ? next : prev));
        setBoxWidth(Math.round(width));
      }
    };
    update();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const pins: Pin[] = [];
  if (ov?.location) pins.push({ id: ov.endpoint_id, name: ov.name, platform: ov.platform, loc: ov.location, kind: "self" });
  for (const device of devices) {
    const loc = statuses.get(device.endpoint_id)?.location;
    if (!loc) continue;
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
  const points = (list: Pin[]) => list.filter((p) => inGrid(GRID, p.loc)).map((p) => toGrid(GRID, p.loc.lat, p.loc.lng));
  const frame = useMemo<Frame>(() => {
    if (manual) return manualFrame(GRID, boxAspect, manual.x0, manual.y0, manual.w);
    const fit = fitFrame(GRID, points(pins), boxAspect);
    return fit.w >= AUTO_WORLD_SPAN ? worldFrame(GRID, boxAspect) : fit;
  }, [manual, pinKey, boxAspect]);
  // 事件里要读最新的一块
  const frameRef = useRef(frame);
  frameRef.current = frame;

  // 滚轮、触控板双指（带 ctrlKey 的滚轮）缩放，以鼠标所在的点为中心
  useEffect(() => {
    const el = mapRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const f = frameRef.current;
      const rect = el.getBoundingClientRect();
      const fx = (e.clientX - rect.left) / rect.width;
      const fy = (e.clientY - rect.top) / rect.height;
      const factor = Math.exp(e.deltaY * (e.ctrlKey ? 0.01 : 0.001));
      const w = f.w * factor;
      const h = w * (f.h / f.w);
      setManual({ x0: f.x0 + fx * f.w - fx * w, y0: f.y0 + fy * f.h - fy * h, w });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  // 按住空白处拖动；动了几个像素才算拖，免得点设备变成拖
  const drag = useRef<{ x: number; y: number; x0: number; y0: number; w: number; moved: boolean } | null>(null);
  const [dragging, setDragging] = useState(false);
  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest(".device-map-pin")) return;
    const f = frameRef.current;
    drag.current = { x: e.clientX, y: e.clientY, x0: f.x0, y0: f.y0, w: f.w, moved: false };
    e.currentTarget.setPointerCapture(e.pointerId);
  };
  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (!d.moved && Math.hypot(dx, dy) < 4) return;
    if (!d.moved) setDragging(true);
    d.moved = true;
    const rect = e.currentTarget.getBoundingClientRect();
    const f = frameRef.current;
    setManual({ x0: d.x0 - (dx / rect.width) * f.w, y0: d.y0 - (dy / rect.height) * f.h, w: d.w });
  };
  const onPointerUp = () => {
    drag.current = null;
    setDragging(false);
  };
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
  }, [placed, zoomed, frame.h, frame.w]);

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

  // 正连着的设备：本机连出去的（targets），和连进本机的（会话列表里对方公钥的开头几位）
  const inbound = (ov?.sessions ?? []).map((s) => s.remote).filter(Boolean);
  const linked = (id: string) => targets.has(id) || inbound.some((r) => id.startsWith(r));
  const self = clusters.find((c) => c.pins.some((p) => p.kind === "self"));
  const links = self
    ? clusters.filter((c) => c !== self && c.pins.some((p) => linked(p.id))).map((c) => {
      // 稍微弯一点的弧线，两台挨得近的也看得出是一条线
      const [x1, y1, x2, y2] = [self.left * 100, self.top * 100, c.left * 100, c.top * 100];
      const [mx, my] = [(x1 + x2) / 2, (y1 + y2) / 2];
      const len = Math.hypot(x2 - x1, y2 - y1) || 1;
      const bend = Math.min(len * 0.18, 12);
      const [cx, cy] = [mx - ((y2 - y1) / len) * bend, my + ((x2 - x1) / len) * bend];
      return { id: c.pin.id, d: `M${x1} ${y1}Q${cx} ${cy} ${x2} ${y2}` };
    })
    : [];

  return (
    <div className="device-map-wrap">
      <div ref={mapRef} className="device-map" data-dragging={dragging || undefined}
        onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp} onPointerCancel={onPointerUp}
        onDoubleClick={(e) => { if (!(e.target as HTMLElement).closest(".device-map-pin")) setManual(null); }}
        title={t("滚轮缩放，拖动平移，双击回到自动范围")}>
        <svg viewBox={`${frame.x0} ${frame.y0} ${frame.w} ${frame.h}`} preserveAspectRatio="none" aria-hidden="true">
          <path d={path} className="device-map-dots"
            style={{ strokeWidth: boxWidth > 0 ? Math.min(0.46 * frame.step, (DOT_PX * frame.w) / boxWidth) : 0.46 * frame.step }} />
        </svg>
        {links.length > 0 && (
          <svg className="device-map-links" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
            {links.map((l) => <path key={l.id} d={l.d} />)}
          </svg>
        )}
        {clusters.filter((c) => c.pins.length > 1).map(({ pin, left, top, pins: group }) => {
          const style = { left: `${left * 100}%`, top: `${top * 100}%` };
          const kind = group.some((p) => p.kind === "self") ? "self" : group.some((p) => p.kind === "online") ? "online" : "offline";
          const title = group.map((p) => `${p.name} · ${placeName(p.loc)}`).join("\n");
          return (
            <button key={`cluster-${pin.id}`} type="button" className="device-map-pin" data-side={left > 0.72 ? "left" : undefined} data-kind={kind} style={style}
              title={title} aria-label={t("{{count}} 台设备", { count: group.length })}
              onClick={() => {
                const fit = fitFrame(GRID, points(group), boxAspect);
                setManual({ x0: fit.x0, y0: fit.y0, w: fit.w });
              }}>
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
      </div>
    </div>
  );
}
