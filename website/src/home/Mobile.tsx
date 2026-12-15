import { Bell, ChevronLeft, Monitor, QrCode, SendHorizontal, Wifi } from "lucide-react";
import { siAndroid, siApple, siHarmonyos } from "simple-icons";
import { Android } from "@/components/ui/android";
import { BlurFade } from "@/components/ui/blur-fade";
import { Iphone } from "@/components/ui/iphone";
import { BrandIcon } from "../components/BrandIcon";
import { T } from "../lib/lang";
import { AiIcon } from "./Ais";
import { Section, SectionHead } from "./Section";

/** 手机屏幕最上面一行：时间、信号、电量 */
function StatusBar({ dark }: { dark?: boolean }) {
  return (
    <div className={`flex h-11 items-end justify-between px-7 pb-1 text-[13px] font-semibold ${dark ? "text-white" : "text-foreground"}`}>
      <span>9:41</span>
      <span className="flex items-center gap-1">
        <Wifi className="size-3.5" />
        <span className="inline-block h-2.5 w-5 rounded-[3px] border border-current p-px"><span className="block h-full w-3/4 rounded-[1px] bg-current" /></span>
      </span>
    </div>
  );
}

/** iPhone 上开着的终端：Claude Code 在等你确认，底下就能点 */
function IphoneScreen() {
  return (
    <div className="flex size-full flex-col bg-[#0c0d10] font-sans text-zinc-200">
      <StatusBar dark />
      <div className="flex items-center gap-2 border-b border-white/10 px-4 pb-3 pt-2">
        <ChevronLeft className="size-5 text-zinc-400" />
        <div className="min-w-0 flex-1">
          <div className="truncate text-[15px] font-semibold text-white"><T zh="工作室 Mac mini" en="Studio Mac mini" /></div>
          <div className="flex items-center gap-1.5 truncate whitespace-nowrap text-[11px] text-amber-300">
            <span className="size-1.5 shrink-0 rounded-full bg-amber-300" />#1 Claude Code · <T zh="等待确认" en="waiting" />
          </div>
        </div>
        <span className="rounded-md bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[10px] text-emerald-300">12 ms</span>
      </div>
      <div className="flex-1 space-y-1.5 overflow-hidden px-4 py-3 font-mono text-[11.5px] leading-5">
        <div className="text-zinc-500">~/Projects/api</div>
        <div><span className="text-emerald-400">⏺</span> <T zh="我来修一下登录过期的问题" en="Let me fix the session expiry bug" /></div>
        <div className="text-zinc-400">  Read src/auth.rs (212 lines)</div>
        <div><span className="text-emerald-400">⏺</span> Update(src/auth.rs)</div>
        <div className="rounded bg-red-500/10 px-1 text-red-300">- .unwrap();</div>
        <div className="rounded bg-emerald-500/10 px-1 text-emerald-300">+ .unwrap_or_default();</div>
        <div className="pt-1"><span className="text-emerald-400">⏺</span> Bash(cargo test)</div>
      </div>
      {/* 软件里的确认面板，照 mobile/ios 的 ApprovalPanel：名字、要做什么、AI 自己的选项，点哪个就替你在终端里选哪个 */}
      <div className="mx-2 mb-2 space-y-1 rounded-[18px] border border-white/10 bg-white/[0.06] p-2.5 backdrop-blur">
        <div className="flex items-center gap-1.5 px-1 text-[11px] text-zinc-400">
          <AiIcon name="Claude Code" className="size-4 rounded bg-white/10" />
          Claude Code · <T zh="等待确认" en="waiting for approval" />
        </div>
        <div className="px-2 py-1 font-mono text-[11.5px] text-zinc-200">Bash(cargo test --quiet)</div>
        {["Yes", "Yes, and don't ask again", "No"].map((o, i) => (
          <div key={o} className="flex items-center gap-2 rounded-lg px-1.5 py-1.5 text-[12px] text-zinc-100">
            <span className={`flex size-5 items-center justify-center rounded-md text-[10px] ${i === 0 ? "bg-emerald-500 text-white" : "bg-white/10"}`}>{i + 1}</span>
            {o}
          </div>
        ))}
      </div>
      <div className="mx-3 mb-8 flex items-center gap-2 rounded-full border border-white/10 bg-white/5 px-4 py-2.5 text-[12px] text-zinc-500">
        <span className="flex-1"><T zh="输入命令，发送后自动回车" en="Type a command; Enter is sent for you" /></span>
        <SendHorizontal className="size-4 text-zinc-400" />
      </div>
    </div>
  );
}

const DEVICES = [
  { name: ["工作室 Mac mini", "Studio Mac mini"], os: "mac", ms: 12, path: ["IPv6 直连", "IPv6 direct"], sessions: 3, online: true },
  { name: ["办公室 PC", "Office PC"], os: "win", ms: 24, path: ["打洞", "Hole punched"], sessions: 1, online: true },
  { name: ["家里的 Linux", "Home Linux box"], os: "linux", ms: 0, path: ["离线", "Offline"], sessions: 2, online: false },
];

/** Android 上的首页：连过的电脑，在不在线、走哪条路、几个会话；有 AI 在等就顶上提醒 */
function AndroidScreen() {
  return (
    <div className="flex size-full flex-col bg-background font-sans text-foreground">
      <StatusBar />
      <div className="flex items-center justify-between px-5 pb-2 pt-3">
        <span className="text-[22px] font-bold tracking-tight">P2PCLI</span>
        <span className="flex size-9 items-center justify-center rounded-full bg-muted"><QrCode className="size-4.5" /></span>
      </div>
      <div className="mx-4 mb-3 flex items-center gap-2.5 rounded-2xl bg-amber-400/15 px-3.5 py-3 text-[13px]">
        <Bell className="size-4 text-amber-500" />
        <span className="font-medium"><T zh="1 个 AI 在等你确认" en="1 AI is waiting for you" /></span>
      </div>
      <div className="px-5 pb-2 text-[12px] font-medium text-muted-foreground"><T zh="电脑" en="Computers" /></div>
      <div className="mx-4 space-y-2">
        {DEVICES.map((d) => (
          <div key={d.os} className="flex items-center gap-3 rounded-2xl border border-border bg-card p-3.5 shadow-xs">
            <span className="flex size-10 items-center justify-center rounded-xl bg-muted">
              <Monitor className="size-5" />
            </span>
            <div className="min-w-0 flex-1">
              <div className={`truncate text-[14px] font-semibold ${d.online ? "" : "text-muted-foreground"}`}><T zh={d.name[0]} en={d.name[1]} /></div>
              <div className="flex items-center gap-1.5 text-[11.5px] text-muted-foreground">
                <span className={`size-1.5 rounded-full ${d.online ? "bg-emerald-500" : "bg-zinc-400"}`} />
                {d.online && <span className="font-mono">{d.ms} ms ·</span>}
                <T zh={d.path[0]} en={d.path[1]} />
              </div>
            </div>
            <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] text-muted-foreground">
              <T zh={`${d.sessions} 个会话`} en={`${d.sessions} sessions`} />
            </span>
          </div>
        ))}
      </div>
      <div className="mx-4 mt-auto mb-10 rounded-2xl bg-foreground py-3 text-center text-[14px] font-semibold text-background">
        <T zh="连接新设备" en="Connect a device" />
      </div>
    </div>
  );
}

/** 手机也是一端：iPhone 和 Android 外壳里画上客户端的样子 */
export function Mobile() {
  const points = [
    { zh: "扫电脑上的二维码就连上，不用输设备码", en: "Scan the QR code on your computer to pair; no code to type" },
    { zh: "AI 等你确认时，在手机上点一下就行", en: "When an AI waits for approval, tap Allow on your phone" },
    { zh: "和电脑同时看同一个终端，会话在那台电脑上一直跑", en: "Share a terminal with your desktop; the session keeps running over there" },
    { zh: "远程画面用手指操作鼠标和键盘", en: "Drive the remote screen's mouse and keyboard with your fingers" },
  ];
  return (
    <Section id="mobile">
      <div className="grid grid-cols-[minmax(0,1fr)] items-center gap-14 lg:grid-cols-[1fr_1.1fr]">
        <div>
          <SectionHead
            center={false}
            kicker={<T zh="手机" en="Mobile" />}
            title={<T zh="手机也是一端。" en="Your phone is an end too." />}
            sub={<T zh="iOS、Android、鸿蒙都有原生客户端。出门在外，电脑上的 AI 照样在你手里。" en="Native apps for iOS, Android and HarmonyOS. Away from your desk, the AI on your computer is still in your hand." />}
          />
          <ul className="mt-8 grid gap-3">
            {points.map((p) => (
              <li key={p.en} className="flex items-start gap-3 text-sm">
                <span className="mt-1.5 size-1.5 shrink-0 rounded-full bg-brand" />
                <span className="text-muted-foreground"><T zh={p.zh} en={p.en} /></span>
              </li>
            ))}
          </ul>
          <div className="mt-8 flex flex-wrap gap-2 text-sm">
            {[
              { icon: siApple, label: "iOS" },
              { icon: siAndroid, label: "Android" },
              { icon: siHarmonyos, label: <T zh="鸿蒙" en="HarmonyOS" /> },
            ].map((o, i) => (
              <span key={i} className="inline-flex items-center gap-1.5 rounded-full border border-border bg-card px-3 py-1.5 shadow-xs">
                <BrandIcon icon={o.icon} mono className="size-3.5" />
                {o.label}
              </span>
            ))}
          </div>
        </div>
        <BlurFade inView delay={0.1} className="w-full">
          <div className="relative mx-auto h-[520px] w-full max-w-[600px] sm:h-[620px]">
            <div aria-hidden="true" className="absolute inset-10 rounded-full bg-[radial-gradient(closest-side,color-mix(in_oklab,var(--brand)_22%,transparent),transparent)] blur-2xl" />
            {/* 两部手机各自放在一个定位框里（iPhone 外壳自己写死了 relative，直接给它 absolute 不管用） */}
            <div className="absolute left-0 top-12 w-[200px] -rotate-6 drop-shadow-2xl sm:left-2 sm:w-[240px]">
              <Android width={380} height={830} className="h-auto w-full">
                <AndroidScreen />
              </Android>
            </div>
            <div className="absolute right-0 top-0 w-[220px] rotate-3 drop-shadow-2xl sm:right-2 sm:w-[270px]">
              <Iphone>
                <IphoneScreen />
              </Iphone>
            </div>
          </div>
        </BlurFade>
      </div>
    </Section>
  );
}
