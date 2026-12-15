import { useEffect, useMemo, useState } from "react";
import { ArrowUpRight, Wrench } from "lucide-react";
import { BlurFade } from "@/components/ui/blur-fade";
import { cn } from "@/lib/utils";
import { Footer, Nav } from "../components/Nav";
import { T, useLang } from "../lib/lang";
import { RELEASES_URL, cachedStarCount, recentReleases, starCount } from "../lib/github";
import { mergeReleases, parseRelease, type RawRelease, type Release } from "./parse";

/** 日期按页面语言写；没有日期（GitHub 拿不到时用的本地说明）就不写 */
function formatDate(iso: string | null, zh: boolean) {
  if (!iso) return null;
  return new Date(iso).toLocaleDateString(zh ? "zh-CN" : "en-US", { year: "numeric", month: zh ? "long" : "short", day: "numeric", timeZone: "Asia/Shanghai" });
}

/**
 * 更新日志页，版式照 Magic UI 的 changelog-template（MIT，github.com/magicuidesign/changelog-template）：
 * 左边一栏是日期和版本号，滚动时贴在顶上；右边一条时间线，每个版本一个点，标题、标签、条目
 */
export function Changelog({ initial }: { initial: RawRelease[] }) {
  const [raws, setRaws] = useState(initial);
  const [stars, setStars] = useState<string | null>(null);
  const zh = useLang() === "zh-CN";

  useEffect(() => {
    document.title = zh ? "更新日志 — P2PCLI" : "Changelog — P2PCLI";
  }, [zh]);
  useEffect(() => {
    setStars(cachedStarCount());
    starCount().then(setStars).catch(() => {});
    // 网站上次发布之后出的新版本：从 GitHub 拿最近的，合进来
    recentReleases()
      .then((fresh) => setRaws((cur) => mergeReleases(cur, fresh)))
      .catch(() => {});
  }, []);

  const releases = useMemo(() => raws.map(parseRelease), [raws]);

  return (
    <>
      <Nav page="changelog" stars={stars} />
      <main className="relative">
        <div aria-hidden="true" className="pointer-events-none absolute inset-x-0 top-0 -z-10 h-80 bg-[radial-gradient(ellipse_60%_100%_at_50%_0%,color-mix(in_oklab,var(--brand)_14%,transparent),transparent)]" />
        <header className="border-b border-border/60">
          <div className="mx-auto max-w-5xl px-6 pb-12 pt-16 lg:px-10 sm:pt-20">
            <BlurFade>
              <span className="inline-flex items-center gap-2 rounded-full border border-border bg-card px-3 py-1 text-xs font-medium text-muted-foreground shadow-xs">
                <span className="size-1.5 rounded-full bg-brand" />
                <T zh={`${releases.length} 个版本`} en={`${releases.length} releases`} />
              </span>
              <h1 className="mt-5 text-4xl font-semibold tracking-tight sm:text-5xl"><T zh="更新日志" en="Changelog" /></h1>
              <p className="mt-4 max-w-2xl text-pretty text-muted-foreground sm:text-lg">
                <T
                  zh="P2PCLI 每个版本改了什么。装好的软件会自己检查更新，有新版本点一下就能更新。"
                  en="What changed in each version of P2PCLI. The app checks for updates itself; a new version is one click away."
                />
              </p>
              <p className="mt-4 flex flex-wrap items-center gap-x-4 gap-y-1 text-sm text-muted-foreground">
                <a className="inline-flex items-center gap-1 text-foreground underline-offset-4 hover:underline" href={RELEASES_URL} target="_blank" rel="noopener">
                  GitHub Releases <ArrowUpRight className="size-3.5" />
                </a>
                <span className="en">Release notes are written in Chinese.</span>
              </p>
            </BlurFade>
          </div>
        </header>

        <div className="mx-auto max-w-5xl px-6 pt-12 lg:px-10">
          {releases.map((r, i) => (
            <Entry key={r.version} release={r} latest={i === 0} zh={zh} />
          ))}
        </div>
      </main>
      <Footer page="changelog" />
    </>
  );
}

function Entry({ release: r, latest, zh }: { release: Release; latest: boolean; zh: boolean }) {
  const date = formatDate(r.date, zh);
  return (
    <section id={`v${r.version}`} className="relative scroll-mt-24">
      <div className="flex flex-col gap-y-4 md:flex-row">
        {/* 左边：日期、版本号，滚动时贴在顶上 */}
        <div className="shrink-0 md:w-48">
          <div className="pb-2 md:sticky md:top-24 md:pb-12">
            {date && <time dateTime={r.date ?? undefined} className="mb-3 block text-sm font-medium text-muted-foreground">{date}</time>}
            <div className="flex flex-wrap items-center gap-2">
              <a
                href={`#v${r.version}`}
                className="relative z-10 inline-flex h-8 items-center rounded-lg border border-border bg-card px-2.5 font-mono text-sm font-semibold shadow-xs transition-colors hover:border-brand/50"
              >
                v{r.version}
              </a>
              {latest && (
                <span className="rounded-full bg-brand/12 px-2 py-0.5 text-xs font-medium text-brand"><T zh="最新" en="Latest" /></span>
              )}
            </div>
          </div>
        </div>

        {/* 右边：时间线和内容 */}
        <div className="relative flex-1 pb-14 md:pl-10">
          <div className="absolute left-0 top-2 hidden h-full w-px bg-border md:block">
            <div className={cn("absolute size-3 -translate-x-1/2 rounded-full bg-brand ring-4 ring-background", latest && "shadow-[0_0_14px_var(--brand)]")} />
          </div>
          <BlurFade inView className="space-y-5">
            <div className="flex flex-col gap-2.5">
              <h2 className="text-balance text-2xl font-semibold tracking-tight">
                {r.title || <span className="text-muted-foreground"><T zh="小改进和修复" en="Small improvements and fixes" /></span>}
              </h2>
              <div className="flex flex-wrap gap-2">
                {r.items.length > 0 && (
                  <span className="flex h-6 items-center rounded-full border border-border bg-muted px-2 text-xs font-medium text-muted-foreground">
                    <T zh={`${r.items.length} 项改动`} en={`${r.items.length} changes`} />
                  </span>
                )}
                {r.fixes && (
                  <span className="flex h-6 items-center gap-1 rounded-full border border-border bg-muted px-2 text-xs font-medium text-muted-foreground">
                    <Wrench className="size-3" /><T zh="含修复" en="Fixes" />
                  </span>
                )}
              </div>
            </div>
            {r.items.length > 0 ? (
              <ul className="space-y-3 text-[15px] leading-relaxed text-foreground/85">
                {r.items.map((it, k) => (
                  <li key={k} className="relative pl-5 before:absolute before:left-0 before:top-[0.7em] before:size-1.5 before:rounded-full before:bg-muted-foreground/40">
                    {/* 标题就是第一条的开头时，条目里不再重复 */}
                    {it.lead && !(k === 0 && it.lead === r.title) && <b className="font-semibold text-foreground">{it.lead}：</b>}
                    <span dangerouslySetInnerHTML={{ __html: it.html }} />
                  </li>
                ))}
              </ul>
            ) : (
              <p className="text-sm text-muted-foreground">
                <T zh="这一版没写单独的更新说明。" en="No separate notes for this version." />
              </p>
            )}
            {r.notes.map((n, k) => (
              <p key={k} className="rounded-xl border border-border bg-card px-4 py-3 text-sm text-muted-foreground" dangerouslySetInnerHTML={{ __html: n }} />
            ))}
            <a className="inline-flex items-center gap-1 text-sm text-muted-foreground transition-colors hover:text-foreground" href={r.url} target="_blank" rel="noopener">
              <T zh="下载这一版" en="Download this version" /> <ArrowUpRight className="size-3.5" />
            </a>
          </BlurFade>
        </div>
      </div>
    </section>
  );
}
