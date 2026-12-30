import { ArrowRight, ChevronRight, Download, Lock } from "lucide-react";
import { AnimatedShinyText } from "@/components/ui/animated-shiny-text";
import { BlurFade } from "@/components/ui/blur-fade";
import { BorderBeam } from "@/components/ui/border-beam";
import { ShimmerButton } from "@/components/ui/shimmer-button";
import { AnimatedSpan, Terminal, TypingAnimation } from "@/components/ui/terminal";
import type { SimpleIcon } from "simple-icons";
import { siAndroid, siApple, siHarmonyos, siLinux } from "simple-icons";
import { AppStoreBadge } from "../components/AppStoreBadge";
import { BrandIcon } from "../components/BrandIcon";
import windows from "../assets/brands/windows.svg?raw";
import { RawSvg } from "./Ais";
import { HeroMap } from "./HeroMap";
import { LiquidTitle } from "./LiquidTitle";
import { T, useLang } from "../lib/lang";
import { APP_STORE, type Build, type Platform } from "./downloads";

/** 首屏大标题轮着说的几句 */
const TITLES = {
  zh: ["两台电脑，一根线", "那台的终端，在这里", "直连优先，全程加密", "你的 AI，也能过去"],
  en: ["Two computers. One wire.", "Their terminal, right here.", "Direct first. Encrypted.", "Your AI goes there too."],
};

function HeroTitle() {
  const zh = useLang() === "zh-CN";
  return (
    // 不能用渐变字（bg-clip-text）：渐变会裁到两句话的字形上，不管哪句正在淡出，两句会一直叠着
    <div aria-hidden="true" className="text-foreground">
      <LiquidTitle
        key={zh ? "zh" : "en"}
        texts={zh ? TITLES.zh : TITLES.en}
        className={
          zh
            ? "h-12 max-w-5xl whitespace-nowrap text-[2rem] tracking-tight sm:h-20 sm:text-6xl lg:h-28 lg:text-[5.5rem]"
            : "h-10 max-w-5xl whitespace-nowrap text-[1.4rem] tracking-tight sm:h-16 sm:text-5xl lg:h-24 lg:text-7xl"
        }
      />
    </div>
  );
}

/** 首屏：一句话说清楚是什么、一个下载按钮、一个终端在演示 */
export function Hero({ stable, platform }: { stable: Build; platform: Platform | null }) {
  const heroHref = platform?.asset ? stable.files.get(platform.asset) ?? "#download" : "#download";
  return (
    <section id="top" className="relative isolate overflow-hidden pt-16 pb-24 sm:pt-24 sm:pb-32">
      {/* 点阵世界地图：本机连着几台设备，线上有数据在走；越往下越淡，不抢终端 */}
      <HeroMap className="-z-10 [mask-image:linear-gradient(to_bottom,transparent,black_10%,black_70%,transparent)]" />
      {/* 顶上两团品牌色的光 */}
      <div aria-hidden="true" className="pointer-events-none absolute inset-x-0 -top-40 -z-10 flex justify-center blur-3xl">
        <div className="h-72 w-[36rem] rounded-full bg-[radial-gradient(closest-side,color-mix(in_oklab,var(--brand)_45%,transparent),transparent)] opacity-60" />
        <div className="-ml-40 mt-10 h-72 w-[30rem] rounded-full bg-[radial-gradient(closest-side,color-mix(in_oklab,var(--brand-blue)_45%,transparent),transparent)] opacity-50" />
      </div>

      <div className="wrap flex flex-col items-center text-center">
        <BlurFade delay={0.05}>
          <a
            href={`/changelog#v${stable.version}`}
            className="group inline-flex items-center rounded-full border border-border bg-card/70 text-sm shadow-xs backdrop-blur transition-colors hover:bg-accent"
          >
            <AnimatedShinyText className="inline-flex items-center gap-1.5 px-4 py-1.5 transition ease-out">
              <span className="font-mono text-xs text-brand">v{stable.version}</span>
              <span className="text-muted-foreground/60">·</span>
              <T zh="看看新版本有什么" en="See what's new" />
              <ChevronRight className="size-3.5 transition-transform duration-300 group-hover:translate-x-0.5" />
            </AnimatedShinyText>
          </a>
        </BlurFade>

        <BlurFade delay={0.12} className="mt-8 w-full">
          {/* 搜索引擎和读屏读这一句；看得见的大标题在几句话之间变形切换 */}
          <h1 className="sr-only">
            <T zh="P2PCLI：两台电脑，一根线。开源点对点远程终端" en="P2PCLI: Two computers. One wire. Open-source peer-to-peer remote terminal" />
          </h1>
          <HeroTitle />
        </BlurFade>

        <BlurFade delay={0.2}>
          <p className="mx-auto mt-6 max-w-2xl text-pretty text-lg text-muted-foreground sm:text-xl">
            <T
              zh="不经过谁的服务器。输入设备码和配对密码，那台电脑的终端、文件和屏幕，就在你这一个窗口里。"
              en="No one's server in the middle. Enter a device code and pairing password, and that computer's terminal, files and screen are right here in your window."
            />
          </p>
        </BlurFade>

        <BlurFade delay={0.28} className="mt-10 flex flex-col items-center gap-3 sm:flex-row">
          {platform?.asset === APP_STORE ? (
            <AppStoreBadge href={heroHref} />
          ) : (
            <ShimmerButton
              href={heroHref}
              background="linear-gradient(135deg, oklch(0.55 0.13 163), oklch(0.5 0.15 230))"
              className="h-12 gap-2 px-7 text-base font-medium shadow-lg shadow-emerald-500/20"
            >
              <Download className="size-4" />
              {platform ? <T zh={platform.label[0]} en={platform.label[1]} /> : <T zh="下载 P2PCLI" en="Download P2PCLI" />}
            </ShimmerButton>
          )}
          <a
            href="#download"
            className="group inline-flex h-12 items-center gap-2 rounded-full border border-border bg-card/60 px-6 text-base font-medium backdrop-blur transition-colors hover:bg-accent"
          >
            {platform ? (
              <T zh={`全部平台 · ${platform.sub[0]}`} en={`All platforms · ${platform.sub[1]}`} />
            ) : (
              <T zh="全部平台" en="All platforms" />
            )}
            <ArrowRight className="size-4 transition-transform group-hover:translate-x-0.5" />
          </a>
        </BlurFade>

        <BlurFade delay={0.34}>
          <p className="mt-6 flex flex-wrap items-center justify-center gap-x-3 gap-y-1 text-sm text-muted-foreground">
            <Os icon={siApple}>macOS</Os><Dot /><span className="inline-flex items-center gap-1.5"><RawSvg svg={windows} className="size-3.5 [&_path]:fill-current" />Windows</span><Dot /><Os icon={siLinux}>Linux</Os><Dot />
            <Os icon={siAndroid}>Android</Os><Dot /><Os icon={siApple}>iOS</Os><Dot /><Os icon={siHarmonyos}><T zh="鸿蒙" en="HarmonyOS" /></Os><Dot />
            <span className="inline-flex items-center gap-1"><Lock className="size-3.5" /><T zh="端到端加密" en="End-to-end encrypted" /></span>
          </p>
        </BlurFade>

        {/* 终端往下放到地图南半球那几台设备下面，不挡地图；宽屏地图更高，跟着多往下一点，但不出首屏 */}
        <BlurFade delay={0.45} className="mt-[max(4rem,calc(46vw-33rem))] w-full max-w-3xl">
          <HeroTerminal />
        </BlurFade>
      </div>
    </section>
  );
}

function Os({ icon, children }: { icon: SimpleIcon; children: React.ReactNode }) {
  return (
    <span className="inline-flex items-center gap-1.5">
      <BrandIcon icon={icon} mono className="size-3.5" />
      {children}
    </span>
  );
}

function Dot() {
  return <span aria-hidden="true" className="size-1 rounded-full bg-muted-foreground/40" />;
}

/** 首屏的终端：本机的 AI 顺着这根线去那台电脑上干活。命令和输出都照 p2pcli 真实的样子 */
function HeroTerminal() {
  const zh = useLang() === "zh-CN";
  return (
    <div className="relative rounded-2xl text-left">
      {/* 换语言时从头再放一遍 */}
      <Terminal
        key={zh ? "zh" : "en"}
        className="max-h-none max-w-none border-white/10 bg-[var(--term-bg)] font-mono text-[11px] leading-relaxed text-zinc-200 shadow-2xl shadow-black/20 sm:text-sm [&>div:first-child]:border-white/10"
      >
        <TypingAnimation className="text-zinc-100">{"❯ p2pcli devices"}</TypingAnimation>
        <AnimatedSpan className="text-zinc-400">
          <span>
            {zh ? "工作室 Mac mini  " : "studio-mac       "}
            <span className="text-emerald-400">● 12 ms</span>
            {zh ? "  IPv6 直连" : "  IPv6 direct"}
          </span>
        </AnimatedSpan>
        <AnimatedSpan className="text-zinc-400">
          <span>
            {zh ? "办公室 PC        " : "office-pc        "}
            <span className="text-emerald-400">● 24 ms</span>
            {zh ? "  打洞" : "  hole punched"}
          </span>
        </AnimatedSpan>
        <TypingAnimation className="mt-2 text-zinc-100">{"❯ p2pcli exec mini -- cargo test --quiet"}</TypingAnimation>
        <AnimatedSpan className="text-zinc-400">{"running 142 tests"}</AnimatedSpan>
        <AnimatedSpan>
          <span>
            <span className="text-zinc-400">test result: </span>
            <span className="text-emerald-400">ok</span>
            <span className="text-zinc-400">. 142 passed; 0 failed</span>
          </span>
        </AnimatedSpan>
        <TypingAnimation className="mt-2 text-zinc-100">{"❯ p2pcli send mini report.pdf --to ~/inbox"}</TypingAnimation>
        <AnimatedSpan className="text-sky-400">{"sent 42.6 MiB in 1.4s (8 streams, BLAKE3 verified)"}</AnimatedSpan>
        <AnimatedSpan className="text-zinc-500">
          {zh ? "# 端到端加密 · 牵线服务器只介绍你们认识，不碰内容" : "# end-to-end encrypted · the rendezvous server only introduces, never reads"}
        </AnimatedSpan>
      </Terminal>
      <BorderBeam duration={8} size={140} colorFrom="#34d399" colorTo="#60a5fa" className="rounded-xl" />
    </div>
  );
}
