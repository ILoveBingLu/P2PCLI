import { Marquee } from "@/components/ui/marquee";
import { cn } from "@/lib/utils";
import { T } from "../lib/lang";
import amp from "../assets/brands/amp.svg?raw";
import antigravity from "../assets/brands/antigravity.svg?raw";
import claudecode from "../assets/brands/claudecode.svg?raw";
import codebuddy from "../assets/brands/codebuddy.svg?raw";
import codex from "../assets/brands/codex.svg?raw";
import cursor from "../assets/brands/cursor.svg?raw";
import geminicli from "../assets/brands/geminicli.svg?raw";
import githubcopilot from "../assets/brands/githubcopilot.svg?raw";
import goose from "../assets/brands/goose.svg?raw";
import kimi from "../assets/brands/kimi.svg?raw";
import kiro from "../assets/brands/kiro.svg?raw";
import opencode from "../assets/brands/opencode.svg?raw";
import qoder from "../assets/brands/qoder.svg?raw";
import qwen from "../assets/brands/qwen.svg?raw";
import trae from "../assets/brands/trae.svg?raw";
import zai from "../assets/brands/zai.svg?raw";
import aider from "../assets/brands/aider.svg?raw";
import augment from "../assets/brands/augment.svg?raw";
import factory from "../assets/brands/factory.svg?raw";
import charmPng from "../assets/brands/charm.png";
import iflowPng from "../assets/brands/iflow.png";

/** 软件认得的命令行 AI，照 crates/core/src/agents.rs 里的 KNOWN。
 * 图标来自 LobeHub Icons 和各家官网（见 assets/brands/README.md）；Crush 用的是 Charm 公司的图标 */
export const AIS: { name: string; svg?: string; img?: string }[] = [
  { name: "Claude Code", svg: claudecode },
  { name: "Codex", svg: codex },
  { name: "Antigravity CLI", svg: antigravity },
  { name: "Gemini CLI", svg: geminicli },
  { name: "OpenCode", svg: opencode },
  { name: "Cursor Agent", svg: cursor },
  { name: "Copilot CLI", svg: githubcopilot },
  { name: "Qwen Code", svg: qwen },
  { name: "Kimi CLI", svg: kimi },
  { name: "CodeBuddy", svg: codebuddy },
  { name: "Qoder CLI", svg: qoder },
  { name: "iFlow CLI", img: iflowPng },
  { name: "Kiro CLI", svg: kiro },
  { name: "Trae CLI", svg: trae },
  { name: "Amp", svg: amp },
  { name: "Aider", svg: aider },
  { name: "Crush", img: charmPng },
  { name: "Droid", svg: factory },
  { name: "Goose", svg: goose },
  { name: "Auggie", svg: augment },
  { name: "ZCode", svg: zai },
];

/** 内联一段 SVG（单色的 fill 是 currentColor，跟着文字颜色走），大小由外面的 class 定 */
export function RawSvg({ svg, className }: { svg: string; className?: string }) {
  return <span aria-hidden="true" className={cn("inline-flex [&>svg]:size-full", className)} dangerouslySetInnerHTML={{ __html: svg }} />;
}

const HUES = [163, 200, 255, 290, 25, 85, 135];

/** 一个 AI 的图标：有品牌图标用品牌图标，没有就是带颜色的首字母 */
export function AiIcon({ name, className }: { name: string; className?: string }) {
  const i = AIS.findIndex((a) => a.name === name);
  const svg = AIS[i]?.svg;
  const img = AIS[i]?.img;
  if (img) {
    return (
      <span className={cn("flex size-6 items-center justify-center overflow-hidden rounded-md bg-muted", className)}>
        <img src={img} alt="" className="size-full object-cover" loading="lazy" />
      </span>
    );
  }
  if (svg) {
    return (
      <span className={cn("flex size-6 items-center justify-center rounded-md bg-muted", className)}>
        <RawSvg svg={svg} className="size-[60%]" />
      </span>
    );
  }
  return (
    <span
      className={cn("flex size-6 items-center justify-center rounded-md font-mono text-[11px] font-semibold text-white", className)}
      style={{ background: `oklch(0.62 0.14 ${HUES[Math.max(i, 0) % HUES.length]})` }}
    >
      {name[0]}
    </span>
  );
}

function Chip({ name }: { name: string }) {
  return (
    <div className="flex items-center gap-2.5 rounded-full border border-border bg-card py-2 pl-2.5 pr-4 shadow-xs">
      <AiIcon name={name} />
      <span className="whitespace-nowrap text-sm font-medium">{name}</span>
    </div>
  );
}

/** 首屏下面一条：认得的 AI 两行对着滚 */
export function AiMarquee() {
  const half = Math.ceil(AIS.length / 2);
  return (
    <section className="relative border-y border-border py-10">
      <p className="wrap mb-6 text-center text-sm text-muted-foreground">
        <T
          zh={<>认得 <b className="text-foreground">{AIS.length}</b> 种命令行 AI：在干活、等你确认、额度快用完，都会提醒你</>}
          en={<>Knows <b className="text-foreground">{AIS.length}</b> command-line AIs: working, waiting for approval, running low on quota. You get told.</>}
        />
      </p>
      <div className="relative flex flex-col gap-3 overflow-hidden">
        <Marquee pauseOnHover className="[--duration:45s]">
          {AIS.slice(0, half).map((a) => <Chip key={a.name} name={a.name} />)}
        </Marquee>
        <Marquee reverse pauseOnHover className="[--duration:45s]">
          {AIS.slice(half).map((a) => <Chip key={a.name} name={a.name} />)}
        </Marquee>
        <div className="pointer-events-none absolute inset-y-0 left-0 w-1/5 bg-gradient-to-r from-background" />
        <div className="pointer-events-none absolute inset-y-0 right-0 w-1/5 bg-gradient-to-l from-background" />
      </div>
    </section>
  );
}
