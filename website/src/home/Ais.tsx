import type { SimpleIcon } from "simple-icons";
import { siClaudecode, siCodebuddy, siCursor, siGithubcopilot, siGooglegemini, siKimi, siOpencode, siQwen, siTrae } from "simple-icons";
import { Marquee } from "@/components/ui/marquee";
import { BrandIcon } from "../components/BrandIcon";
import { T } from "../lib/lang";

/** 软件认得的命令行 AI，照 crates/core/src/agents.rs 里的 KNOWN。
 * 图标来自 Simple Icons；那里没有的（比如 OpenAI 的 Codex）用首字母 */
export const AIS: { name: string; icon?: SimpleIcon }[] = [
  { name: "Claude Code", icon: siClaudecode },
  { name: "Codex" },
  { name: "Antigravity CLI" },
  { name: "Gemini CLI", icon: siGooglegemini },
  { name: "OpenCode", icon: siOpencode },
  { name: "Cursor Agent", icon: siCursor },
  { name: "Copilot CLI", icon: siGithubcopilot },
  { name: "Qwen Code", icon: siQwen },
  { name: "Kimi CLI", icon: siKimi },
  { name: "CodeBuddy", icon: siCodebuddy },
  { name: "Qoder CLI" },
  { name: "iFlow CLI" },
  { name: "Kiro CLI" },
  { name: "Trae CLI", icon: siTrae },
  { name: "Amp" },
  { name: "Aider" },
  { name: "Crush" },
  { name: "Droid" },
  { name: "Goose" },
  { name: "Auggie" },
  { name: "ZCode" },
];

const HUES = [163, 200, 255, 290, 25, 85, 135];

/** 一个 AI 的图标：有品牌图标用品牌图标，没有就是带颜色的首字母 */
export function AiIcon({ name, className }: { name: string; className?: string }) {
  const i = AIS.findIndex((a) => a.name === name);
  const icon = AIS[i]?.icon;
  if (icon) {
    return (
      <span className={`flex size-6 items-center justify-center rounded-md bg-muted ${className ?? ""}`}>
        <BrandIcon icon={icon} className="size-3.5" />
      </span>
    );
  }
  return (
    <span
      className={`flex size-6 items-center justify-center rounded-md font-mono text-[11px] font-semibold text-white ${className ?? ""}`}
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
