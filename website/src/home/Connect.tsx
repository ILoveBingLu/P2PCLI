import { forwardRef, useRef, type ReactNode } from "react";
import { Laptop, Monitor, Route, Server, Wifi, Zap } from "lucide-react";
import { Globe } from "@/components/ui/globe";
import { AnimatedBeam } from "@/components/ui/animated-beam";
import { BlurFade } from "@/components/ui/blur-fade";
import { cn } from "@/lib/utils";
import { T } from "../lib/lang";
import { Section, SectionHead } from "./Section";

const Node = forwardRef<HTMLDivElement, { children: ReactNode; className?: string; label: ReactNode; active?: boolean }>(
  ({ children, className, label, active }, ref) => (
    <div className="z-10 flex flex-col items-center gap-2">
      <div
        ref={ref}
        className={cn(
          "flex size-14 items-center justify-center rounded-2xl border border-border bg-card shadow-sm [&_svg]:size-6",
          active && "border-brand/60 text-brand shadow-[0_0_24px_-4px_var(--brand)]",
          className,
        )}
      >
        {children}
      </div>
      <span className="whitespace-nowrap text-xs font-medium text-muted-foreground">{label}</span>
    </div>
  ),
);
Node.displayName = "Node";

const ROUTES = [
  { icon: <Wifi />, zh: "局域网", en: "LAN", dzh: "同一个 Wi-Fi，自动发现，不用设备码，也不出门。", den: "Same Wi-Fi: found automatically, no code, never leaves the building." },
  { icon: <Zap />, zh: "IPv6 直连", en: "IPv6 direct", dzh: "两边都有公网 IPv6 时，直接对上，最快。", den: "When both ends have public IPv6, they simply connect. Fastest." },
  { icon: <Route />, zh: "IPv4 打洞", en: "IPv4 hole punching", dzh: "在两边的路由器上同时开一条缝。", den: "Both routers open a gap at the same moment." },
  { icon: <Server />, zh: "中继", en: "Relay", dzh: "实在没路才绕一下，中继只看得到密文。", den: "Only when nothing else works, and the relay sees ciphertext only." },
];

/** 两台电脑中间四条路，亮着的那条是这次走通的 */
function Diagram() {
  const box = useRef<HTMLDivElement>(null);
  const left = useRef<HTMLDivElement>(null);
  const right = useRef<HTMLDivElement>(null);
  const mids = [useRef<HTMLDivElement>(null), useRef<HTMLDivElement>(null), useRef<HTMLDivElement>(null), useRef<HTMLDivElement>(null)];
  const curve = [-60, -20, 20, 60];
  return (
    <div ref={box} className="relative flex h-[26rem] w-full items-center justify-between overflow-hidden rounded-3xl border border-border bg-card/50 px-6 sm:px-14">
      <div className="pointer-events-none absolute inset-0 bg-[radial-gradient(circle_at_center,color-mix(in_oklab,var(--brand)_10%,transparent),transparent_65%)]" />
      <Node ref={left} label={<T zh="这台 · MacBook" en="This one · MacBook" />} className="size-16"><Laptop /></Node>
      <div className="flex flex-col gap-5">
        {ROUTES.map((r, i) => (
          <Node key={r.en} ref={mids[i]} active={i === 1} label={<T zh={r.zh} en={r.en} />} className="size-11 [&_svg]:size-5">{r.icon}</Node>
        ))}
      </div>
      <Node ref={right} label={<T zh="那台 · Mac mini" en="That one · Mac mini" />} className="size-16"><Monitor /></Node>
      {mids.map((m, i) => (
        <AnimatedBeam
          key={`l${i}`}
          containerRef={box}
          fromRef={left}
          toRef={m}
          curvature={curve[i]}
          duration={i === 1 ? 3 : 5}
          delay={i * 0.4}
          pathOpacity={0.15}
          gradientStartColor={i === 1 ? "#34d399" : "#94a3b8"}
          gradientStopColor={i === 1 ? "#60a5fa" : "#cbd5e1"}
        />
      ))}
      {mids.map((m, i) => (
        <AnimatedBeam
          key={`r${i}`}
          containerRef={box}
          fromRef={m}
          toRef={right}
          curvature={-curve[i]}
          duration={i === 1 ? 3 : 5}
          delay={i * 0.4 + 0.3}
          pathOpacity={0.15}
          gradientStartColor={i === 1 ? "#34d399" : "#94a3b8"}
          gradientStopColor={i === 1 ? "#60a5fa" : "#cbd5e1"}
        />
      ))}
    </div>
  );
}

/** 地球上的城市和连线，只是示意，不是谁的真实位置 */
const CITY = {
  shanghai: [31.23, 121.47], sanFrancisco: [37.77, -122.42], beijing: [39.9, 116.4], london: [51.51, -0.13],
  shenzhen: [22.54, 114.06], singapore: [1.35, 103.82], tokyo: [35.68, 139.69], sydney: [-33.87, 151.21],
  hongKong: [22.32, 114.17], newYork: [40.71, -74.01], chengdu: [30.57, 104.07], frankfurt: [50.11, 8.68],
  seoul: [37.57, 126.98], losAngeles: [34.05, -118.24], hangzhou: [30.27, 120.16], seattle: [47.61, -122.33],
  dubai: [25.2, 55.27], toronto: [43.65, -79.38],
} satisfies Record<string, [number, number]>;

type Kind = "direct" | "punch" | "relay";
const KIND_COLOR: Record<Kind, [number, number, number]> = {
  direct: [0.2, 0.83, 0.6],
  punch: [0.38, 0.65, 0.98],
  relay: [0.98, 0.75, 0.25],
};

/** 直连、打洞各几条；中继拆成两段，中间经过中继所在的城市 */
const GLOBE_LINES: { kind: Kind; from: keyof typeof CITY; to: keyof typeof CITY }[] = [
  { kind: "direct", from: "shanghai", to: "sanFrancisco" },
  { kind: "direct", from: "beijing", to: "london" },
  { kind: "direct", from: "shenzhen", to: "singapore" },
  { kind: "direct", from: "tokyo", to: "sydney" },
  { kind: "punch", from: "hongKong", to: "newYork" },
  { kind: "punch", from: "chengdu", to: "frankfurt" },
  { kind: "punch", from: "seoul", to: "losAngeles" },
  { kind: "relay", from: "hangzhou", to: "tokyo" },
  { kind: "relay", from: "tokyo", to: "seattle" },
  { kind: "relay", from: "dubai", to: "frankfurt" },
  { kind: "relay", from: "frankfurt", to: "toronto" },
];
const RELAY_CITIES = new Set<keyof typeof CITY>(["tokyo", "frankfurt"]);

const GLOBE_ROUTES = GLOBE_LINES.map((r, i) => ({
  from: CITY[r.from],
  to: CITY[r.to],
  color: KIND_COLOR[r.kind],
  // 中继的两段接着跑：第二段比第一段晚一点
  phase: r.kind === "relay" ? (i % 2 === 0 ? 0.62 : 0.32) : (i * 0.37) % 1,
}));
const GLOBE_MARKERS = (Object.keys(CITY) as (keyof typeof CITY)[]).map((c) => ({
  location: CITY[c],
  size: RELAY_CITIES.has(c) ? 0.07 : 0.04,
  color: RELAY_CITIES.has(c) ? KIND_COLOR.relay : undefined,
}));

const LEGEND: { kind: Kind; dot: string; zh: [string, string]; en: [string, string] }[] = [
  { kind: "direct", dot: "bg-emerald-400", zh: ["直连", "两边都能直接对上，最快"], en: ["Direct", "The two ends reach each other directly. Fastest."] },
  { kind: "punch", dot: "bg-sky-400", zh: ["打洞", "在两边的路由器上同时开一条缝"], en: ["Hole punching", "Both routers open a gap at the same moment."] },
  { kind: "relay", dot: "bg-amber-400", zh: ["中继", "实在没路才绕一下，中继只看得到密文"], en: ["Relay", "Only when nothing else works; the relay sees ciphertext only."] },
];

/** 地球那一块：满世界都是这么连的 */
function FarAway() {
  return (
    <BlurFade inView className="mt-16">
      <div id="globe" className="relative grid scroll-mt-24 grid-cols-[minmax(0,1fr)] items-center overflow-hidden rounded-3xl border border-border bg-card md:grid-cols-[1fr_1fr]">
        <div className="relative z-10 p-8 sm:p-12">
          <h3 className="text-balance text-2xl font-semibold tracking-tight sm:text-4xl">
            <T zh="隔着半个地球，也连得上。" en="Half a world apart, still connected." />
          </h3>
          <p className="mt-4 text-pretty text-muted-foreground">
            <T
              zh="能直连就直连，打不通就打洞，实在没路才走中继。不管走哪条，都是端到端加密。"
              en="Direct when possible, hole punching when not, and a relay only as a last resort. Every path is end-to-end encrypted."
            />
          </p>
          <ul className="mt-8 grid gap-4">
            {LEGEND.map((l) => (
              <li key={l.kind} className="flex items-start gap-3 text-sm">
                <span className={`mt-1.5 h-1 w-6 shrink-0 rounded-full ${l.dot}`} />
                <span>
                  <b className="font-semibold"><T zh={l.zh[0]} en={l.en[0]} /></b>
                  <span className="text-muted-foreground"> · <T zh={l.zh[1]} en={l.en[1]} /></span>
                </span>
              </li>
            ))}
          </ul>
          <p className="mt-6 text-xs text-muted-foreground/70"><T zh="地球上的城市和连线只是示意。" en="The cities and lines on the globe are only an illustration." /></p>
        </div>
        <div className="relative h-[340px] sm:h-[440px] md:h-full md:min-h-[460px]">
          <div aria-hidden="true" className="absolute inset-0 bg-[radial-gradient(circle_at_center,color-mix(in_oklab,var(--brand)_12%,transparent),transparent_65%)]" />
          <Globe
            className="absolute inset-x-0 top-6 max-w-[440px] md:top-1/2 md:-translate-y-1/2"
            focus={[28, 135]}
            markers={GLOBE_MARKERS}
            routes={GLOBE_ROUTES}
          />
        </div>
      </div>
    </BlurFade>
  );
}

export function Connect() {
  return (
    <Section id="connect" className="bg-muted/30">
      <div className="grid grid-cols-[minmax(0,1fr)] items-center gap-14 lg:grid-cols-[1fr_1.15fr]">
        <div>
          <SectionHead
            center={false}
            kicker={<T zh="怎么连" en="How it connects" />}
            title={<T zh="先找最近的那条路。" en="It takes the shortest road first." />}
            sub={
              <T
                zh="四条路同时试，哪条先通走哪条。牵线服务器只负责介绍你们认识，不碰内容；你也可以自建，或者用连接票据完全不用它。"
                en="Four roads are tried at once and the first to answer wins. The rendezvous server only introduces the two machines and never touches the content; host your own, or skip it with a connect ticket."
              />
            }
          />
          <ol className="mt-10 grid gap-3 sm:grid-cols-2">
            {ROUTES.map((r, i) => (
              <BlurFade inView delay={i * 0.06} key={r.en}>
                <li className="h-full rounded-2xl border border-border bg-card p-4 shadow-xs">
                  <div className="flex items-center gap-2 text-sm font-semibold">
                    <span className="font-mono text-xs text-brand">{String(i + 1).padStart(2, "0")}</span>
                    <T zh={r.zh} en={r.en} />
                  </div>
                  <p className="mt-1.5 text-sm text-muted-foreground"><T zh={r.dzh} en={r.den} /></p>
                </li>
              </BlurFade>
            ))}
          </ol>
        </div>
        <BlurFade inView delay={0.1}>
          <Diagram />
        </BlurFade>
      </div>
      <FarAway />
    </Section>
  );
}
