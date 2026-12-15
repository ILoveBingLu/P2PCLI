import type { ReactNode } from "react";
import { ArrowLeftRight, Bot, Clipboard, Code2, Cpu, FileUp, Globe2, Monitor, Smartphone, Terminal as TerminalIcon, Wifi, WifiOff } from "lucide-react";
import { AnimatedList } from "@/components/ui/animated-list";
import { BlurFade } from "@/components/ui/blur-fade";
import { MagicCard } from "@/components/ui/magic-card";
import { cn } from "@/lib/utils";
import { T } from "../lib/lang";
import { Section, SectionHead } from "./Section";

/** 一张功能卡：上面一块示意图，下面标题和一句话；鼠标移上去边框跟着亮 */
function Card({
  icon,
  title,
  desc,
  visual,
  className,
  delay = 0,
}: {
  icon: ReactNode;
  title: ReactNode;
  desc: ReactNode;
  visual: ReactNode;
  className?: string;
  delay?: number;
}) {
  return (
    <BlurFade inView delay={delay} className={cn("h-full", className)}>
      <MagicCard
        className="h-full rounded-2xl shadow-xs"
        gradientFrom="var(--brand)"
        gradientTo="var(--brand-blue)"
        gradientColor="color-mix(in oklab, var(--brand) 10%, transparent)"
        gradientSize={260}
      >
        <div className="flex h-full flex-col">
          <div className="relative h-56 overflow-hidden [mask-image:linear-gradient(to_bottom,black_70%,transparent)]">{visual}</div>
          <div className="flex flex-col gap-2 p-6 pt-2">
            <div className="flex items-center gap-2 font-semibold">
              <span className="flex size-7 items-center justify-center rounded-lg bg-brand/12 text-brand [&_svg]:size-4">{icon}</span>
              {title}
            </div>
            <p className="text-sm leading-relaxed text-muted-foreground">{desc}</p>
          </div>
        </div>
      </MagicCard>
    </BlurFade>
  );
}

/** “AI 在干嘛”的提醒，一条条冒出来 */
const ALERTS: { name: string; hue: number; zh: string; en: string; time: [string, string] }[] = [
  { name: "Claude Code", hue: 40, zh: "在等你确认：运行 cargo test？", en: "Waiting for you: run cargo test?", time: ["刚刚", "now"] },
  { name: "Codex", hue: 163, zh: "干完了", en: "Done", time: ["1 分钟前", "1m"] },
  { name: "Gemini CLI", hue: 255, zh: "5 小时额度用了 92%", en: "92% of the 5-hour quota used", time: ["3 分钟前", "3m"] },
  { name: "OpenCode", hue: 290, zh: "正在干活…", en: "Working…", time: ["5 分钟前", "5m"] },
];

function AiAlerts() {
  // 放三遍，一直有新的冒出来
  const items = [...ALERTS, ...ALERTS, ...ALERTS];
  return (
    <AnimatedList delay={1600} className="absolute inset-x-6 top-6 gap-3">
      {items.map((a, i) => (
        <div key={i} className="flex w-full items-center gap-3 rounded-xl border border-border bg-card p-3 shadow-sm">
          <span className="flex size-9 shrink-0 items-center justify-center rounded-lg text-white" style={{ background: `oklch(0.65 0.15 ${a.hue})` }}>
            <Bot className="size-4.5" />
          </span>
          <div className="min-w-0 flex-1 text-left">
            <div className="flex items-center gap-2 text-sm font-medium">
              {a.name}
              <span className="text-xs font-normal text-muted-foreground"><T zh={a.time[0]} en={a.time[1]} /></span>
            </div>
            <div className="truncate text-sm text-muted-foreground"><T zh={a.zh} en={a.en} /></div>
          </div>
        </div>
      ))}
    </AnimatedList>
  );
}

function MiniTerm({ children, className }: { children: ReactNode; className?: string }) {
  return (
    <div className={cn("absolute rounded-xl border border-white/10 bg-[var(--term-bg)] p-4 font-mono text-xs leading-6 text-zinc-300 shadow-lg", className)}>
      <div className="mb-2 flex gap-1.5">
        <i className="size-2 rounded-full bg-red-500/80" /><i className="size-2 rounded-full bg-yellow-500/80" /><i className="size-2 rounded-full bg-green-500/80" />
      </div>
      {children}
    </div>
  );
}

function Sessions() {
  return (
    <MiniTerm className="inset-x-6 top-6">
      <div className="text-zinc-500">$ claude</div>
      <div>⏺ <T zh="改好了 auth.rs，正在跑测试…" en="Edited auth.rs, running tests…" /></div>
      <div className="my-1 flex items-center gap-2 text-amber-400"><WifiOff className="size-3.5" /><T zh="Wi-Fi 断了 3 分钟" en="Wi-Fi dropped for 3 min" /></div>
      <div className="flex items-center gap-2 text-emerald-400"><Wifi className="size-3.5" /><T zh="重新连上，会话还在跑" en="Back online, session still running" /></div>
      <div>✔ 142 passed</div>
    </MiniTerm>
  );
}

function Transfer() {
  const widths = [92, 78, 100, 64, 86, 71, 95, 82];
  return (
    <div className="absolute inset-x-6 top-6 rounded-xl border border-border bg-card p-4 shadow-sm">
      <div className="mb-3 flex items-center justify-between text-sm">
        <span className="flex items-center gap-2 font-medium"><FileUp className="size-4 text-brand" />release.tar.gz</span>
        <span className="font-mono text-xs text-muted-foreground">1.2 GiB</span>
      </div>
      <div className="grid gap-1.5">
        {widths.map((w, i) => (
          <div key={i} className="h-1.5 overflow-hidden rounded-full bg-muted">
            <div
              className="h-full rounded-full bg-gradient-to-r from-brand to-brand-blue origin-left motion-safe:animate-[fill_2.4s_ease-out_infinite]"
              style={{ width: `${w}%`, animationDelay: `${i * 0.12}s` }}
            />
          </div>
        ))}
      </div>
      <div className="mt-3 flex justify-between font-mono text-[11px] text-muted-foreground">
        <span><T zh="8 路并发" en="8 streams" /></span>
        <span className="text-brand">BLAKE3 ✓</span>
      </div>
    </div>
  );
}

function Screen() {
  return (
    <div className="absolute inset-x-6 top-6 overflow-hidden rounded-xl border border-border shadow-lg">
      <div className="flex h-8 items-center gap-1.5 border-b border-border bg-card px-3">
        <i className="size-2 rounded-full bg-red-500/80" /><i className="size-2 rounded-full bg-yellow-500/80" /><i className="size-2 rounded-full bg-green-500/80" />
        <span className="ml-2 text-xs text-muted-foreground"><T zh="远程画面 · 工作室 Mac mini" en="Remote screen · Studio Mac mini" /></span>
        <span className="ml-auto flex gap-1.5">
          {["H.265", "GPU", "144 fps"].map((b) => (
            <span key={b} className="rounded-md bg-brand/12 px-1.5 py-0.5 font-mono text-[10px] text-brand">{b}</span>
          ))}
        </span>
      </div>
      <div className="relative h-56 bg-[radial-gradient(120%_90%_at_85%_110%,#38bdf8_0%,transparent_55%),linear-gradient(135deg,#4c2fb8,#2563eb_60%,#0ea5e9)]">
        <div className="absolute left-6 top-6 w-56 rounded-lg border border-white/15 bg-black/55 p-3 font-mono text-[11px] leading-5 text-zinc-200 backdrop-blur">
          <div className="text-zinc-400">~/Projects/api</div>
          <div>$ npm run dev</div>
          <div className="text-emerald-300">ready on :5173</div>
        </div>
        <div className="absolute right-6 top-24 flex items-center gap-2 rounded-lg border border-white/15 bg-white/85 px-3 py-2 text-xs font-medium text-zinc-800 shadow-lg">
          <Clipboard className="size-3.5" /><T zh="剪贴板已同步：截图.png" en="Clipboard synced: screenshot.png" />
        </div>
      </div>
    </div>
  );
}

function Editor() {
  return (
    <MiniTerm className="inset-x-6 top-6">
      <div className="text-zinc-500">src/auth.rs</div>
      <div><span className="text-zinc-600">41 </span>let token = parse(header)</div>
      <div className="-mx-4 bg-red-500/15 px-4 text-red-300"><span className="text-zinc-600">42 </span>-    .unwrap();</div>
      <div className="-mx-4 bg-emerald-500/15 px-4 text-emerald-300"><span className="text-zinc-600">42 </span>+    .unwrap_or_default();</div>
      <div><span className="text-zinc-600">43 </span>verify(&amp;token)?;</div>
    </MiniTerm>
  );
}

function Ports() {
  return (
    <div className="absolute inset-x-6 top-8 flex flex-col gap-3">
      {[
        ["localhost:5173", "mini:5173"],
        ["localhost:5432", "office-pc:5432"],
      ].map(([a, b]) => (
        <div key={a} className="flex items-center gap-2 rounded-xl border border-border bg-card p-3 font-mono text-xs shadow-xs">
          <span className="rounded-md bg-muted px-2 py-1">{a}</span>
          <ArrowLeftRight className="size-4 shrink-0 text-brand" />
          <span className="rounded-md bg-muted px-2 py-1">{b}</span>
        </div>
      ))}
      <div className="flex items-center gap-2 rounded-xl border border-dashed border-brand/50 bg-brand/5 p-3 text-xs">
        <Globe2 className="size-4 text-brand" />
        <T zh="把本机代理借给那台的终端用" en="Lend your proxy to the remote shell" />
      </div>
    </div>
  );
}

function Phone() {
  return (
    <div className="absolute left-1/2 top-6 h-72 w-40 -translate-x-1/2 rounded-[2rem] border-[6px] border-zinc-800 bg-[var(--term-bg)] p-3 shadow-xl dark:border-zinc-700">
      <div className="mx-auto mb-3 h-4 w-14 rounded-full bg-black" />
      <div className="font-mono text-[10px] leading-5 text-zinc-300">
        <div className="text-zinc-500">#1 Claude Code</div>
        <div>⏺ <T zh="要改 3 个文件" en="3 files to edit" /></div>
        <div className="text-amber-300"><T zh="允许吗？" en="Allow?" /></div>
        <div className="mt-2 flex gap-1">
          <span className="rounded bg-emerald-500/80 px-2 py-0.5 text-white"><T zh="允许" en="Yes" /></span>
          <span className="rounded bg-zinc-700 px-2 py-0.5"><T zh="拒绝" en="No" /></span>
        </div>
      </div>
    </div>
  );
}

export function Features() {
  return (
    <Section id="features">
      <SectionHead
        kicker={<T zh="能做什么" en="What it does" />}
        title={<T zh="一根线，不止终端。" en="One wire. Not just a terminal." />}
        sub={<T zh="终端、文件、屏幕、代码、端口，连上以后都在一个窗口里。" en="Terminal, files, screen, code and ports: once connected, it's all in one window." />}
      />
      <div className="mt-16 grid auto-rows-fr gap-4 md:grid-cols-2 lg:grid-cols-3">
        <Card
          className="lg:col-span-2"
          icon={<Bot />}
          title={<T zh="盯着你的 AI" en="Keeps an eye on your AI" />}
          desc={<T zh="认得 Claude Code、Codex 等 21 种命令行 AI。等你确认、干完了、额度快用完，马上提醒；底部输入框能整句发中文。" en="Recognizes Claude Code, Codex and 19 more CLI AIs. Waiting for approval, done, low on quota: you're told right away." />}
          visual={<AiAlerts />}
        />
        <Card
          delay={0.05}
          icon={<TerminalIcon />}
          title={<T zh="会话不会断" en="Sessions that don't die" />}
          desc={<T zh="tmux 托底，断网、关软件照跑；手机和电脑能同时看同一个终端。" en="Backed by tmux, so work keeps running through disconnects. Phone and desktop can share one terminal." />}
          visual={<Sessions />}
        />
        <Card
          icon={<FileUp />}
          title={<T zh="拖进终端就传" en="Drop a file, it's there" />}
          desc={<T zh="8 路并发、BLAKE3 校验、断了接着传，传完自动把路径填进终端。" en="8 parallel streams, BLAKE3-verified, resumable, and the path lands in your prompt." />}
          visual={<Transfer />}
        />
        <Card
          className="lg:col-span-2"
          delay={0.05}
          icon={<Monitor />}
          title={<T zh="远程画面，显卡编解码" en="Remote screen on the GPU" />}
          desc={<T zh="H.264 / H.265 硬件编码，最高 144 帧；剪贴板里的文字、图片、文件两边互通。" en="Hardware H.264 / H.265 up to 144 fps, with text, image and file clipboard both ways." />}
          visual={<Screen />}
        />
        <Card
          icon={<Code2 />}
          title={<T zh="原地改代码" en="Edit in place" />}
          desc={<T zh="内置 Monaco 编辑器，直接改那台电脑上的文件，保存前查冲突。" en="A built-in Monaco editor works on remote files directly and checks for conflicts before saving." />}
          visual={<Editor />}
        />
        <Card
          delay={0.05}
          icon={<Cpu />}
          title={<T zh="端口转发，借网" en="Ports and proxy lending" />}
          desc={<T zh="正反向端口转发，把那台电脑上的服务接到本机；一键把本机代理借给对方。" en="Forward ports either way, or lend your local proxy to the other machine in one click." />}
          visual={<Ports />}
        />
        <Card
          delay={0.1}
          icon={<Smartphone />}
          title={<T zh="手机也是一端" en="Your phone is an end too" />}
          desc={<T zh="iOS、Android、鸿蒙原生客户端，扫码就连；AI 等你确认时，在 iPhone、Android 上就能点允许。" en="Native iOS, Android and HarmonyOS apps with QR pairing. When an AI waits for approval, tap Allow on iPhone or Android." />}
          visual={<Phone />}
        />
      </div>
    </Section>
  );
}
