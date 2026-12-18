import { useEffect, useMemo, useRef, useState } from "react";
import type { SimpleIcon } from "simple-icons";
import { siAndroid, siApple, siLinux } from "simple-icons";
// 和软件首页地图同一份点阵：全球 0.25 度一格，按行游程编码（scripts/gen-map-dots.py 生成）
import dots from "../../../app/src/components/deviceMapDots.json";
import windows from "../assets/brands/windows.svg?raw";
import { BrandIcon } from "../components/BrandIcon";
import { cn } from "@/lib/utils";
import { useLang } from "../lib/lang";
import { RawSvg } from "./Ais";

const GRID = dots.land;
const STEP_DEG = (GRID.east - GRID.west) / GRID.cols;
/** 点和点隔多少像素 */
const DOT_GAP_PX = 11;

const merc = (lat: number) => Math.log(Math.tan(Math.PI / 4 + (lat * Math.PI) / 360));
const toGrid = (lat: number, lng: number) => ({
  x: (lng - GRID.west) / STEP_DEG,
  y: (merc(GRID.north) - merc(lat)) / ((STEP_DEG * Math.PI) / 180),
});

let landCache: Uint8Array | null = null;
function land() {
  if (!landCache) {
    landCache = new Uint8Array(GRID.cols * GRID.rows);
    GRID.runs.forEach((row, r) => {
      for (let i = 0; i < row.length; i += 2) landCache!.fill(1, r * GRID.cols + row[i], r * GRID.cols + row[i] + row[i + 1]);
    });
  }
  return landCache;
}

type Os = "mac" | "windows" | "linux" | "android";
interface Device {
  id: string;
  name: [string, string];
  os: Os;
  lat: number;
  lng: number;
  kind: "self" | "online" | "offline";
  /** 名字放在点的哪一边；不写就只画点和线：在大标题后面的那些，写了名字会压字 */
  side?: "left" | "right";
}

/** 演示用的设备：本机在上海。大标题两边的（东亚、东南亚、澳洲、北美西岸）带名字；
    欧洲、中东、非洲、南美在文字后面，只画点和线。离线的不连线 */
const DEVICES: Device[] = [
  { id: "self", name: ["这台电脑", "This computer"], os: "mac", lat: 31.2, lng: 121.5, kind: "self", side: "right" },
  { id: "mini", name: ["工作室 Mac mini", "Studio Mac mini"], os: "mac", lat: 39.9, lng: 116.4, kind: "online", side: "right" },
  { id: "pc", name: ["办公室 PC", "Office PC"], os: "windows", lat: 22.5, lng: 114.1, kind: "online", side: "right" },
  { id: "sg", name: ["新加坡服务器", "Singapore server"], os: "linux", lat: 1.35, lng: 103.8, kind: "online", side: "right" },
  { id: "sydney", name: ["安卓手机", "Android phone"], os: "android", lat: -33.9, lng: 151.2, kind: "online", side: "left" },
  { id: "sf", name: ["出差的 MacBook", "Travel MacBook"], os: "mac", lat: 37.8, lng: -122.4, kind: "online", side: "left" },
  { id: "seattle", name: ["家里的 Linux", "Home Linux box"], os: "linux", lat: 47.6, lng: -122.3, kind: "offline", side: "left" },
  { id: "london", name: ["伦敦", "London"], os: "mac", lat: 51.5, lng: -0.1, kind: "online" },
  { id: "berlin", name: ["柏林", "Berlin"], os: "linux", lat: 52.5, lng: 13.4, kind: "online" },
  { id: "madrid", name: ["马德里", "Madrid"], os: "windows", lat: 40.4, lng: -3.7, kind: "offline" },
  { id: "dubai", name: ["迪拜", "Dubai"], os: "windows", lat: 25.2, lng: 55.3, kind: "online" },
  { id: "nairobi", name: ["内罗毕", "Nairobi"], os: "android", lat: -1.3, lng: 36.8, kind: "online" },
  { id: "lagos", name: ["拉各斯", "Lagos"], os: "linux", lat: 6.5, lng: 3.4, kind: "offline" },
  { id: "capetown", name: ["开普敦", "Cape Town"], os: "mac", lat: -33.9, lng: 18.4, kind: "online" },
  { id: "saopaulo", name: ["圣保罗", "São Paulo"], os: "linux", lat: -23.5, lng: -46.6, kind: "online" },
];

/** 设备之间怎么连：是一张网，不是一台连所有。近的互相连，再加几条跨洋、跨洲的线 */
const EDGES: [string, string][] = [
  // 东亚、东南亚、澳洲
  ["self", "mini"], ["self", "pc"], ["mini", "pc"], ["pc", "sg"], ["sg", "sydney"], ["self", "sydney"],
  // 欧洲、中东、非洲
  ["london", "berlin"], ["berlin", "dubai"], ["london", "nairobi"], ["dubai", "nairobi"], ["nairobi", "capetown"],
  // 南美
  ["saopaulo", "capetown"], ["saopaulo", "london"],
  // 跨洲：亚欧、中东到东南亚、太平洋、大西洋
  ["mini", "berlin"], ["dubai", "sg"], ["self", "sf"], ["sf", "london"], ["sf", "saopaulo"],
];

const ICONS: Record<Exclude<Os, "windows">, SimpleIcon> = { mac: siApple, linux: siLinux, android: siAndroid };

/** 首屏背景：整张点阵世界地图铺满宽度，各地的设备连成一张网，线上数据来回走 */
export function HeroMap({ className }: { className?: string }) {
  const zh = useLang() === "zh-CN";
  const ref = useRef<HTMLDivElement>(null);
  // 服务端渲染时按一块常见的屏幕宽度先画出来
  const [width, setWidth] = useState(1440);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(([e]) => {
      if (e.contentRect.width > 0) setWidth(Math.round(e.contentRect.width));
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const step = Math.max(4, Math.round((DOT_GAP_PX * GRID.cols) / width));
  const path = useMemo(() => {
    const l = land();
    const parts: string[] = [];
    const half = Math.floor(step / 2);
    for (let r = 0; r + half < GRID.rows; r += step)
      for (let c = 0; c + half < GRID.cols; c += step)
        if (l[(r + half) * GRID.cols + c + half]) parts.push(`M${c + step / 2} ${r + step / 2}h0`);
    return parts.join("");
  }, [step]);

  const pins = DEVICES.map((d) => {
    const { x, y } = toGrid(d.lat, d.lng);
    return { ...d, x, y, left: x / GRID.cols, top: y / GRID.rows };
  });
  const byId = new Map(pins.map((p) => [p.id, p]));
  const arc = (x1: number, y1: number, x2: number, y2: number) => {
    const len = Math.hypot(x2 - x1, y2 - y1) || 1;
    // 往上拱的弧线，远的拱得高一点
    const bend = Math.min(len * 0.2, 120);
    const [mx, my] = [(x1 + x2) / 2, (y1 + y2) / 2];
    const sign = x2 < x1 ? 1 : -1;
    return { d: `M${x1} ${y1}Q${mx + sign * ((y2 - y1) / len) * bend} ${my - sign * ((x2 - x1) / len) * bend} ${x2} ${y2}`, dur: 1.6 + len / 300 };
  };
  const links = EDGES.flatMap(([from, to], i) => {
    const [a, b] = [byId.get(from)!, byId.get(to)!];
    // 两头有一台在文字后面（不写名字）的线淡一点
    const faint = !a.side || !b.side;
    // 隔了大半个地球的走另一边：从一边出去、另一边进来，不横穿大标题
    if (Math.abs(a.x - b.x) > GRID.cols / 2) {
      const shift = a.x > b.x ? GRID.cols : -GRID.cols;
      return [
        { id: `${i}-a`, faint, ...arc(a.x, a.y, b.x + shift, b.y) },
        { id: `${i}-b`, faint, ...arc(a.x - shift, a.y, b.x, b.y) },
      ];
    }
    return [{ id: String(i), faint, ...arc(a.x, a.y, b.x, b.y) }];
  });

  return (
    <div ref={ref} aria-hidden="true" style={{ aspectRatio: `${GRID.cols} / ${GRID.rows}` }}
      className={cn("pointer-events-none absolute inset-x-0 top-0 overflow-hidden", className)}>
      <svg className="absolute inset-0 size-full" viewBox={`0 0 ${GRID.cols} ${GRID.rows}`} preserveAspectRatio="none">
        <path d={path} fill="none" stroke="currentColor" strokeLinecap="round" strokeWidth={step * 0.42}
          className="text-foreground/[0.13]" />
        {links.map((l) => (
          <g key={l.id}>
            <path d={l.d} fill="none" stroke="var(--brand)" strokeOpacity={l.faint ? 0.3 : 0.55} strokeWidth={l.faint ? 1 : 1.4} strokeLinecap="round"
              strokeDasharray="4 5" vectorEffect="non-scaling-stroke" className="hero-map-flow" />
            {/* 每条线上两个亮点，一来一回：两头互相在传 */}
            {(["0;1", "1;0"] as const).map((dir, k) => (
              <circle key={dir} r={step * (l.faint ? 0.25 : 0.35)} fill={k ? "var(--brand-blue)" : "var(--brand)"}
                fillOpacity={l.faint ? 0.7 : 1} className="hero-map-packet">
                <animateMotion dur={`${l.dur}s`} begin={`${-(l.dur * k) / 2}s`} repeatCount="indefinite" path={l.d}
                  keyPoints={dir} keyTimes="0;1" calcMode="linear" />
              </circle>
            ))}
          </g>
        ))}
      </svg>
      {pins.map((p) => (
        <span
          key={p.id}
          className={cn("absolute flex items-center gap-1.5", p.side === "left" ? "flex-row-reverse -translate-x-[calc(100%-6px)]" : "-translate-x-1.5", "-translate-y-1/2")}
          style={{ left: `${p.left * 100}%`, top: `${p.top * 100}%` }}
        >
          <span
            className={cn(
              "flex-none rounded-full border-background",
              // 文字后面那些（不写名字的）点小一号、淡一点，不抢字
              p.side || p.kind === "self" ? "size-3 border-2" : "size-2.5 border opacity-90",
              p.kind === "self" && "bg-brand shadow-[0_0_0_4px_color-mix(in_oklab,var(--brand)_30%,transparent)]",
              p.kind === "online" && "bg-emerald-400 shadow-[0_0_10px_var(--color-emerald-400)]",
              p.kind === "offline" && "bg-slate-400",
            )}
          />
          {p.side && <span
            className={cn(
              "hidden items-center gap-1.5 whitespace-nowrap rounded-full border border-border bg-card/75 px-2 py-0.5 text-xs backdrop-blur xl:inline-flex",
              p.kind === "offline" ? "text-muted-foreground" : "text-foreground/85",
            )}
          >
            {p.os === "windows"
              ? <RawSvg svg={windows} className="size-3 [&_path]:fill-current" />
              : <BrandIcon icon={ICONS[p.os]} mono className="size-3" />}
            {zh ? p.name[0] : p.name[1]}
          </span>}
        </span>
      ))}
    </div>
  );
}
