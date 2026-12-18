import { useEffect, useState, type ReactNode } from "react";
import { ArrowUpRight, ChevronDown, Download as DownloadIcon } from "lucide-react";
import windows from "../assets/brands/windows.svg?raw";
import { RawSvg } from "./Ais";
import { siAndroid, siApple, siHarmonyos, siLinux } from "simple-icons";
import { BrandIcon } from "../components/BrandIcon";
import { BlurFade } from "@/components/ui/blur-fade";
import { BorderBeam } from "@/components/ui/border-beam";
import { cn } from "@/lib/utils";
import { T, useLang } from "../lib/lang";
import { RELEASES_URL, latestCanary } from "../lib/github";
import { ASSET_SPECS, LINK_SPECS, buildFromRelease, type Build, type Os, type Platform } from "./downloads";
import { Section, SectionHead } from "./Section";

const OS_ROWS: { os: Os; icon: ReactNode; name: [string, string]; small: [string, string]; note: [ReactNode, ReactNode] }[] = [
  { os: "mac", icon: <BrandIcon icon={siApple} mono />, name: ["macOS", "macOS"], small: ["15 及以上", "15+"], note: ["苹果菜单 → 关于本机 看芯片", "Apple menu → About This Mac"] },
  { os: "win", icon: <RawSvg svg={windows} className="size-5 [&_path]:fill-current" />, name: ["Windows", "Windows"], small: ["10 及以上", "10+"], note: ["大多数电脑选 x64", "Most PCs use x64"] },
  {
    os: "linux", icon: <BrandIcon icon={siLinux} mono />, name: ["Linux", "Linux"], small: ["x64 · ARM64", "x64 · ARM64"],
    note: [<>内置 tmux · <a className="underline underline-offset-4" href="/docs?doc=linux">说明</a></>, <>Bundled tmux · <a className="underline underline-offset-4" href="/docs?doc=linux">Notes</a></>],
  },
  {
    os: "mobile",
    // 手机三种系统并排：安卓、iPhone、鸿蒙
    icon: <><BrandIcon icon={siAndroid} mono /><BrandIcon icon={siApple} mono /><BrandIcon icon={siHarmonyos} mono /></>,
    name: ["手机", "Mobile"],
    small: ["预览版", "Preview"],
    note: [
      "安卓下载 APK（鸿蒙 4 及更早也装这个）；iPhone 通过 TestFlight 公开测试安装；鸿蒙 5.0 起需自己用电脑构建",
      "Android: download the APK (also for HarmonyOS 4 and earlier). iPhone: TestFlight public beta. HarmonyOS 5.0+: build it yourself",
    ],
  },
];

function BuildCards({ build, platform, only }: { build: Build; platform: Platform | null; only: boolean }) {
  return (
    <div className="mt-8 grid gap-4 md:grid-cols-2">
      {OS_ROWS.map((row, i) => {
        const specs = ASSET_SPECS.filter((s) => s.os === row.os && build.files.has(s.suffix));
        if (only && specs.length === 0) return null;
        const current = platform?.os === row.os;
        return (
          <BlurFade inView delay={i * 0.05} key={row.os}>
            <div className={cn("relative h-full overflow-hidden rounded-2xl border border-border bg-card p-6 shadow-xs", current && "border-brand/40")}>
              <div className="flex items-center gap-3">
                <span className={cn("flex h-10 items-center justify-center rounded-xl bg-muted", row.os === "mobile" ? "gap-1.5 px-2.5 [&_svg]:size-4" : "w-10 [&_svg]:size-5")}>{row.icon}</span>
                <div>
                  <div className="flex items-center gap-2 font-semibold">
                    <T zh={row.name[0]} en={row.name[1]} />
                    {current && (
                      <span className="rounded-full bg-brand/12 px-2 py-0.5 text-[11px] font-medium text-brand"><T zh="你的系统" en="Your system" /></span>
                    )}
                  </div>
                  <div className="text-xs text-muted-foreground"><T zh={row.small[0]} en={row.small[1]} /></div>
                </div>
              </div>
              <div className="mt-5 flex flex-wrap gap-2">
                {specs.map((s) => {
                  const rec = platform?.asset === s.suffix;
                  return (
                    <a
                      key={s.suffix}
                      href={build.files.get(s.suffix)}
                      // 去别的网站的（TestFlight、联想应用商店）在新标签页打开
                      {...(build.files.get(s.suffix)?.startsWith("http") && LINK_SPECS.has(s.suffix) ? { target: "_blank", rel: "noopener" } : {})}
                      className={cn(
                        "inline-flex items-center gap-1.5 rounded-full border border-border px-3.5 py-1.5 text-sm transition-colors hover:bg-accent",
                        rec && "border-transparent bg-foreground text-background hover:bg-foreground/85",
                      )}
                    >
                      {LINK_SPECS.has(s.suffix) ? <ArrowUpRight className="size-3.5" /> : <DownloadIcon className="size-3.5" />}
                      <T zh={s.zh} en={s.en} />
                      <span className={cn("font-mono text-xs text-muted-foreground", rec && "text-background/60")}>{s.ext}</span>
                    </a>
                  );
                })}
              </div>
              <p className="mt-4 text-xs text-muted-foreground"><T zh={row.note[0]} en={row.note[1]} /></p>
              {current && <BorderBeam duration={7} size={110} colorFrom="#34d399" colorTo="#60a5fa" />}
            </div>
          </BlurFade>
        );
      })}
    </div>
  );
}

/** 下载：正式版跟着 GitHub 的 Latest，测试版跟着最新的 canary-v* 预发布版 */
export function Download({ stable, platform }: { stable: Build; platform: Platform | null }) {
  const [channel, setChannel] = useState<"stable" | "canary">("stable");
  // undefined：还没拿；null：拿到了但没有测试版
  const [canary, setCanary] = useState<Build | null | undefined>(undefined);
  const [canaryError, setCanaryError] = useState(false);
  const lang = useLang();
  useEffect(() => {
    if (channel !== "canary" || canary !== undefined) return;
    latestCanary()
      .then((rel) => setCanary(rel ? buildFromRelease(rel) : null))
      .catch(() => setCanaryError(true));
  }, [channel, canary]);
  const date = (iso?: string) =>
    iso ? new Date(iso).toLocaleDateString(lang === "zh-CN" ? "zh-CN" : "en-US", { year: "numeric", month: "short", day: "numeric" }) : "";
  const meta = "mt-6 text-center text-sm text-muted-foreground [&_a]:underline [&_a]:underline-offset-4";

  return (
    <Section id="download" className="bg-muted/30">
      <SectionHead
        kicker={<T zh="下载" en="Download" />}
        title={<T zh="两台都装上，就通了。" en="Install on both. That's it." />}
      />
      <div className="mt-10 flex justify-center">
        <div className="inline-flex rounded-full border border-border bg-card p-1 shadow-xs" role="tablist" aria-label="Channel">
          {(["stable", "canary"] as const).map((c) => (
            <button
              key={c}
              type="button"
              role="tab"
              aria-selected={channel === c}
              onClick={() => setChannel(c)}
              className={cn(
                "rounded-full px-5 py-1.5 text-sm font-medium text-muted-foreground transition-colors hover:text-foreground",
                channel === c && "bg-foreground text-background hover:text-background",
              )}
            >
              {c === "stable" ? <T zh="正式版" en="Stable" /> : <T zh="测试版" en="Canary" />}
            </button>
          ))}
        </div>
      </div>

      {channel === "stable" ? (
        <>
          <p className={meta}>
            <T
              zh={<>当前版本 <b className="font-mono text-foreground">v{stable.version}</b>，装好以后软件自己检查更新。</>}
              en={<>Latest <b className="font-mono text-foreground">v{stable.version}</b>. The app keeps itself up to date.</>}
            />
          </p>
          <BuildCards build={stable} platform={platform} only={false} />
        </>
      ) : (
        <>
          <p className={cn(meta, "mx-auto max-w-2xl")}>
            <T
              zh="测试版先拿到新功能，可能不稳定。它和正式版分开安装（名字是 P2PCLI Canary），数据也分开，互不影响；装好后自己更新到新的测试版。"
              en="Canary gets new features first and may be unstable. It installs separately from Stable (as P2PCLI Canary) with its own data, and updates itself to newer Canary builds."
            />
          </p>
          {canary ? (
            <>
              <p className={meta}>
                <a href={canary.url} target="_blank" rel="noopener"><b className="font-mono">v{canary.version}</b></a>
                {canary.publishedAt && <span> · {date(canary.publishedAt)}</span>}
              </p>
              <BuildCards build={canary} platform={platform} only />
            </>
          ) : canaryError ? (
            <p className={meta}>
              <T zh="没拿到测试版信息，" en="Couldn't load Canary builds. " />
              <a href={`${RELEASES_URL}?q=canary&expanded=true`} target="_blank" rel="noopener"><T zh="去 GitHub 看" en="See them on GitHub" /></a>
            </p>
          ) : canary === null ? (
            <p className={meta}><T zh="现在没有测试版。" en="No Canary build right now." /></p>
          ) : (
            <p className={meta}><T zh="正在读取…" en="Loading…" /></p>
          )}
          <p className={meta}>
            <a href={`${RELEASES_URL}?q=canary&expanded=true`} target="_blank" rel="noopener"><T zh="全部测试版" en="All Canary builds" /> →</a>
          </p>
        </>
      )}

      <details className="group mx-auto mt-10 max-w-3xl rounded-2xl border border-border bg-card px-5 py-4 text-sm shadow-xs">
        <summary className="flex cursor-pointer list-none items-center justify-between font-medium [&::-webkit-details-marker]:hidden">
          <T zh="第一次打开被 macOS 或 Windows 拦住了？" en="Blocked on first launch?" />
          <ChevronDown className="size-4 text-muted-foreground transition-transform group-open:rotate-180" />
        </summary>
        <ul className="mt-3 grid list-disc gap-2 pl-5 text-muted-foreground">
          <li><b className="text-foreground">macOS</b> — <T zh="弹窗说 Apple 无法验证时点「完成」，再到 系统设置 → 隐私与安全性 → 安全性 点「仍要打开」，输开机密码后再点一次「仍要打开」。" en="Click Done, then System Settings → Privacy & Security → Open Anyway, and confirm." /></li>
          <li><b className="text-foreground">Windows</b> — <T zh="提示「Windows 已保护你的电脑」时，点 更多信息 → 仍要运行。" en="Click More info → Run anyway when SmartScreen appears." /></li>
          <li>
            <T zh={<>所有版本和 <code>SHA256SUMS</code> 在</>} en={<>All builds and <code>SHA256SUMS</code> are on</>} />{" "}
            <a className="text-foreground underline underline-offset-4" href={RELEASES_URL} target="_blank" rel="noopener">GitHub Releases</a>.
          </li>
        </ul>
      </details>
    </Section>
  );
}
