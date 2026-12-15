import { useState } from "react";
import { Check, Copy, FileSearch, FolderSync, SquareTerminal } from "lucide-react";
import { BlurFade } from "@/components/ui/blur-fade";
import { BorderBeam } from "@/components/ui/border-beam";
import { cn } from "@/lib/utils";
import { T, useLang } from "../lib/lang";
import { CLI } from "./cli";
import { Section, SectionHead } from "./Section";

const TABS: { key: keyof typeof CLI; label: string }[] = [
  { key: "exec", label: "exec" },
  { key: "edit", label: "cat · edit" },
  { key: "files", label: "send · pull" },
];

export function Cli() {
  const [key, setKey] = useState<keyof typeof CLI>("exec");
  const [copied, setCopied] = useState(false);
  const zh = useLang() === "zh-CN";
  const copy = () => {
    navigator.clipboard?.writeText(CLI[key].raw).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    }).catch(() => {});
  };
  const points = [
    { icon: <SquareTerminal />, zh: "在那台电脑上跑命令，输出和退出码原样回来", en: "Run commands over there; output and exit codes come back as-is" },
    { icon: <FileSearch />, zh: "直接读、改、搜那边的代码，不用来回拷文件", en: "Read, edit and search remote code without copying files around" },
    { icon: <FolderSync />, zh: "发文件、拉文件，输出 JSON 给脚本和 AI 读", en: "Send and pull files, with JSON output for scripts and AIs" },
  ];
  return (
    <Section id="cli">
      <div className="grid grid-cols-[minmax(0,1fr)] items-center gap-14 lg:grid-cols-[1fr_1.2fr]">
        <div>
          <SectionHead
            center={false}
            kicker={<T zh="命令行" en="CLI" />}
            title={<T zh="你的 AI，也能顺着这根线过去。" en="Your AI can walk down the wire too." />}
            sub={
              <T
                zh={<>装好就带 <code>p2pcli</code> 命令。本机的 Claude Code、Codex 直接在那台电脑上读写代码、跑测试。</>}
                en={<>The app ships a <code>p2pcli</code> command. The Claude Code or Codex on this machine can work on code over there and run its tests.</>}
              />
            }
          />
          <ul className="mt-8 grid gap-3">
            {points.map((p) => (
              <li key={p.en} className="flex items-start gap-3 text-sm">
                <span className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-lg bg-brand/12 text-brand [&_svg]:size-4">{p.icon}</span>
                <span className="pt-1 text-muted-foreground"><T zh={p.zh} en={p.en} /></span>
              </li>
            ))}
          </ul>
        </div>
        <BlurFade inView delay={0.1}>
          <div className="relative overflow-hidden rounded-2xl border border-white/10 bg-[var(--term-bg)] shadow-2xl shadow-black/20">
            <div className="flex items-center gap-2 border-b border-white/10 px-3 py-2.5">
              <div className="flex gap-1.5 pl-1 pr-2">
                <i className="size-2.5 rounded-full bg-red-500/80" /><i className="size-2.5 rounded-full bg-yellow-500/80" /><i className="size-2.5 rounded-full bg-green-500/80" />
              </div>
              <div className="flex gap-1 rounded-lg bg-white/5 p-1" role="tablist" aria-label="CLI">
                {TABS.map((t) => (
                  <button
                    key={t.key}
                    type="button"
                    role="tab"
                    aria-selected={key === t.key}
                    onClick={() => setKey(t.key)}
                    className={cn(
                      "rounded-md px-3 py-1 font-mono text-xs text-zinc-400 transition-colors hover:text-zinc-100",
                      key === t.key && "bg-white/10 text-zinc-50",
                    )}
                  >
                    {t.label}
                  </button>
                ))}
              </div>
              <button
                type="button"
                onClick={copy}
                className="ml-auto inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-zinc-400 transition-colors hover:bg-white/5 hover:text-zinc-100"
              >
                {copied ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
                {copied ? <T zh="已复制" en="Copied" /> : <T zh="复制" en="Copy" />}
              </button>
            </div>
            <pre
              className="cli-code min-h-72 overflow-x-auto p-5 font-mono text-[13px] leading-7 text-zinc-300"
              dangerouslySetInnerHTML={{ __html: zh ? CLI[key].zh : CLI[key].en }}
            />
            <BorderBeam duration={10} size={120} colorFrom="#34d399" colorTo="#60a5fa" />
          </div>
        </BlurFade>
      </div>
    </Section>
  );
}
