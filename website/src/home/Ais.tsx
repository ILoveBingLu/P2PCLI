import { Marquee } from "@/components/ui/marquee";
import { T } from "../lib/lang";

/** 软件认得的命令行 AI，照 crates/core/src/agents.rs 里的 KNOWN */
export const AIS = [
  "Claude Code", "Codex", "Antigravity CLI", "Gemini CLI", "OpenCode", "Cursor Agent", "Copilot CLI",
  "Qwen Code", "Kimi CLI", "CodeBuddy", "Qoder CLI", "iFlow CLI", "Kiro CLI", "Trae CLI",
  "Amp", "Aider", "Crush", "Droid", "Goose", "Auggie", "ZCode",
];

const HUES = [163, 200, 255, 290, 25, 85, 135];

function Chip({ name, i }: { name: string; i: number }) {
  const hue = HUES[i % HUES.length];
  return (
    <div className="flex items-center gap-2.5 rounded-full border border-border bg-card px-4 py-2 shadow-xs">
      <span
        className="flex size-6 items-center justify-center rounded-full font-mono text-[11px] font-semibold text-white"
        style={{ background: `oklch(0.62 0.14 ${hue})` }}
      >
        {name[0]}
      </span>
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
          {AIS.slice(0, half).map((n, i) => <Chip key={n} name={n} i={i} />)}
        </Marquee>
        <Marquee reverse pauseOnHover className="[--duration:45s]">
          {AIS.slice(half).map((n, i) => <Chip key={n} name={n} i={i + 3} />)}
        </Marquee>
        <div className="pointer-events-none absolute inset-y-0 left-0 w-1/5 bg-gradient-to-r from-background" />
        <div className="pointer-events-none absolute inset-y-0 right-0 w-1/5 bg-gradient-to-l from-background" />
      </div>
    </section>
  );
}
