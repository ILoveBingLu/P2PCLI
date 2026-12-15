import { Star } from "lucide-react";
import { BlurFade } from "@/components/ui/blur-fade";
import { NumberTicker } from "@/components/ui/number-ticker";
import { FlickeringGrid } from "@/components/ui/flickering-grid";
import { siGithub, siRust, siTauri } from "simple-icons";
import { BrandIcon } from "../components/BrandIcon";
import { Logo } from "../components/Nav";
import { T } from "../lib/lang";
import { REPO } from "../lib/github";
import { AIS } from "./Ais";

function Stat({ value, label, suffix }: { value: number; label: React.ReactNode; suffix?: string }) {
  return (
    <div className="flex flex-col items-center gap-1">
      <div className="text-3xl font-semibold tracking-tight tabular-nums sm:text-4xl">
        <NumberTicker value={value} className="text-foreground" />
        {suffix}
      </div>
      <div className="text-sm text-muted-foreground">{label}</div>
    </div>
  );
}

/** 页尾的一大块：开源、几个数字、去 GitHub 点 Star */
export function OpenSource({ stars }: { stars: number | null }) {
  return (
    <section className="py-24 sm:py-32">
      <div className="wrap">
        <BlurFade inView>
          <div className="relative isolate overflow-hidden rounded-3xl border border-border bg-card px-6 py-16 text-center shadow-xs sm:py-20">
            <FlickeringGrid
              className="pointer-events-none absolute inset-0 -z-10 [mask-image:radial-gradient(ellipse_60%_55%_at_50%_45%,black,transparent)]"
              squareSize={4}
              gridGap={6}
              color="rgb(52, 211, 153)"
              maxOpacity={0.18}
              flickerChance={0.08}
            />
            <div className="flex flex-col items-center">
            <Logo className="size-14" />
            <h2 className="mt-6 text-balance text-3xl font-semibold tracking-tight sm:text-5xl">
              <T zh="开源，MIT 协议。" en="Open source. MIT." />
            </h2>
            <p className="mx-auto mt-4 max-w-xl text-balance text-muted-foreground sm:text-lg">
              <T
                zh="觉得好用，去 GitHub 点个 Star，是对我们最大的支持。"
                en="If it's useful to you, a Star on GitHub helps more than you'd think."
              />
            </p>
            <p className="mt-5 flex items-center gap-4 text-sm text-muted-foreground">
              <span className="inline-flex items-center gap-1.5"><BrandIcon icon={siRust} mono />Rust</span>
              <span className="inline-flex items-center gap-1.5"><BrandIcon icon={siTauri} />Tauri</span>
              <span>iroh</span>
            </p>
            <div className="mt-10 grid w-full max-w-2xl grid-cols-2 gap-8 sm:grid-cols-4">
              <Stat value={AIS.length} label={<T zh="种命令行 AI" en="CLI AIs" />} />
              <Stat value={6} label={<T zh="个平台" en="platforms" />} />
              <Stat value={8} label={<T zh="路并发传输" en="parallel streams" />} />
              <Stat value={144} label={<T zh="帧远程画面" en="fps remote screen" />} />
            </div>
            <a
              href={`https://github.com/${REPO}`}
              target="_blank"
              rel="noopener"
              className="mt-12 inline-flex h-12 items-center gap-2.5 rounded-full bg-foreground px-6 text-base font-medium text-background transition-opacity hover:opacity-85"
            >
              <BrandIcon icon={siGithub} mono className="size-5" />
              Star on GitHub
              {stars !== null && (
                <span className="ml-1 inline-flex items-center gap-1 rounded-full bg-background/15 px-2.5 py-0.5 text-sm tabular-nums">
                  <Star className="size-3.5 fill-current" />
                  <NumberTicker value={stars} className="text-background dark:text-background" />
                </span>
              )}
            </a>
            </div>
          </div>
        </BlurFade>
      </div>
    </section>
  );
}
