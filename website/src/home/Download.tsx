import { useEffect, useState, type ReactNode } from "react";
import { ArrowUpRight, ChevronDown, Download as DownloadIcon } from "lucide-react";
import windows from "../assets/brands/windows.svg?raw";
import { RawSvg } from "./Ais";
import { siAndroid, siApple, siHarmonyos, siLinux } from "simple-icons";
import { AppStoreBadge } from "../components/AppStoreBadge";
import { BrandIcon } from "../components/BrandIcon";
import { QrHover } from "../components/QrCode";
import { BlurFade } from "@/components/ui/blur-fade";
import { BorderBeam } from "@/components/ui/border-beam";
import { cn } from "@/lib/utils";
import { T, useLang } from "../lib/lang";
import { RELEASES_URL, latestCanary } from "../lib/github";
import { APP_STORE, ASSET_SPECS, IOS_BETA, LINK_SPECS, TESTFLIGHT, TESTFLIGHT_URL, buildFromRelease, type Build, type Os, type Platform } from "./downloads";
import { Section, SectionHead } from "./Section";

const OS_ROWS: { os: Os; icon: ReactNode; name: [string, string]; small: [string, string]; note: [ReactNode, ReactNode]; betaNote?: [string, string] }[] = [
  { os: "mac", icon: <BrandIcon icon={siApple} mono />, name: ["macOS", "macOS"], small: ["15 及以上", "15+"], note: ["苹果菜单 → 关于本机 看芯片", "Apple menu → About This Mac"] },
  { os: "win", icon: <RawSvg svg={windows} className="size-5 [&_path]:fill-current" />, name: ["Windows", "Windows"], small: ["10 及以上", "10+"], note: ["大多数电脑选 x64", "Most PCs use x64"] },
  {
    os: "linux", icon: <BrandIcon icon={siLinux} mono />, name: ["Linux", "Linux"], small: ["x64 · ARM64", "x64 · ARM64"],
    note: [<>内置 tmux · <a className="underline underline-offset-4" href="/docs?doc=linux">说明</a></>, <>Bundled tmux · <a className="underline underline-offset-4" href="/docs?doc=linux">Notes</a></>],
  },
  {
    os: "ios", icon: <BrandIcon icon={siApple} mono />, name: ["iPhone / iPad", "iPhone / iPad"], small: ["iOS 17 及以上", "iOS 17+"],
    note: ["App Store 中国大陆区还没上架，先用 TestFlight 安装", "Not on the App Store in your region yet (such as mainland China)? Use TestFlight"],
    betaNote: ["和 App Store 版是同一个 App，装了会替换掉手机上的正式版", "Same app as on the App Store: installing the beta replaces it"],
  },
  {
    os: "android",
    icon: <><BrandIcon icon={siAndroid} mono /><BrandIcon icon={siHarmonyos} mono /></>,
    name: ["安卓 / 鸿蒙", "Android / HarmonyOS"],
    small: ["预览版", "Preview"],
    note: ["安卓、鸿蒙 4 及更早下载 APK；鸿蒙 5.0 起需自己用电脑构建", "Android and HarmonyOS 4 or earlier: download the APK. HarmonyOS 5.0+: build it yourself"],
  },
];

function BuildCards({ build, platform, only }: { build: Build; platform: Platform | null; only: boolean }) {
  const specsOf = (os: Os) => ASSET_SPECS.filter((s) => s.os === os && build.files.has(s.suffix));
  const rows = OS_ROWS.filter((row) => !only || specsOf(row.os).length > 0);
  const phones = rows.filter((row) => row.os === "ios" || row.os === "android").length;
  return (
    // 宽屏：上面一排三种电脑，下面一排 iPhone、安卓/鸿蒙；只有一张卡片时居中
    <div className={cn("mt-8 grid gap-4", rows.length > 1 ? "md:grid-cols-2 lg:grid-cols-6" : "mx-auto max-w-xl")}>
      {rows.map((row, i) => {
        const specs = specsOf(row.os);
        const phone = row.os === "ios" || row.os === "android";
        const note = (only && row.betaNote) || row.note;
        const current = platform?.os === row.os;
        // 二维码给电脑前的人用手机扫，手机和平板自己扫不了自己
        const qr = row.os === "ios" && platform?.os !== "ios" && platform?.os !== "android";
        const appStore = row.os === "ios" ? build.files.get(APP_STORE) : undefined;
        return (
          <BlurFade
            inView
            delay={i * 0.05}
            key={row.os}
            className={cn(rows.length > 1 && (!phone ? "lg:col-span-2" : phones > 1 ? "lg:col-span-3" : "lg:col-span-6"), rows.length > 1 && rows.length % 2 === 1 && i === rows.length - 1 && "md:col-span-2")}
          >
            <div className={cn("relative h-full rounded-2xl border border-border bg-card p-6 shadow-xs", current && "border-brand/40", !qr && "overflow-hidden")}>
              <div className="flex items-center gap-3">
                <span className={cn("flex h-10 items-center justify-center rounded-xl bg-muted", row.os === "android" ? "gap-1.5 px-2.5 [&_svg]:size-4" : "w-10 [&_svg]:size-5")}>{row.icon}</span>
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
              <div className={cn("mt-5 flex flex-wrap", row.os === "ios" ? "gap-3" : "gap-2")}>
                {appStore &&
                  (qr ? (
                    <QrHover text={appStore} caption={<T zh="手机扫码去 App Store；中国大陆区还没上架，请扫 TestFlight 的码" en="Scan to open the App Store. In mainland China, use the TestFlight code" />}>
                      <AppStoreBadge href={appStore} />
                    </QrHover>
                  ) : (
                    <AppStoreBadge href={appStore} />
                  ))}
                {specs.filter((s) => s.suffix !== APP_STORE).map((s) => {
                  const rec = platform?.asset === s.suffix;
                  const link = (
                    <a
                      key={s.suffix}
                      href={build.files.get(s.suffix)}
                      // 去别的网站的（TestFlight、联想应用商店）在新标签页打开
                      {...(build.files.get(s.suffix)?.startsWith("http") && LINK_SPECS.has(s.suffix) ? { target: "_blank", rel: "noopener" } : {})}
                      className={cn(
                        "inline-flex items-center gap-1.5 rounded-full border border-border px-3.5 py-1.5 text-sm transition-colors hover:bg-accent",
                        // 和旁边的 App Store 徽章一样高、一样的圆角
                        s.suffix === TESTFLIGHT && "h-12 rounded-lg px-4 font-medium",
                        rec && "border-transparent bg-foreground text-background hover:bg-foreground/85",
                      )}
                    >
                      {LINK_SPECS.has(s.suffix) ? <ArrowUpRight className="size-3.5" /> : <DownloadIcon className="size-3.5" />}
                      <T zh={s.zh} en={s.en} />
                      <span className={cn("font-mono text-xs text-muted-foreground", rec && "text-background/60")}>{s.ext}</span>
                    </a>
                  );
                  return qr ? (
                    <QrHover key={s.suffix} text={TESTFLIGHT_URL} caption={<T zh="手机扫码装 TestFlight 测试版" en="Scan for the TestFlight beta" />}>{link}</QrHover>
                  ) : (
                    link
                  );
                })}
              </div>
              <p className="mt-4 text-xs text-muted-foreground"><T zh={note[0]} en={note[1]} />{qr && <span className="mt-1 hidden [@media(hover:hover)]:block"><T zh="鼠标移到按钮上，可以用手机扫码安装" en="Hover a button to get a QR code for your phone" /></span>}</p>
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
              zh="测试版先拿到新功能，可能不稳定。电脑的测试版和正式版分开安装（名字是 P2PCLI Canary），数据也分开，互不影响；装好后自己更新到新的测试版。"
              en="Canary gets new features first and may be unstable. On desktop it installs separately from Stable (as P2PCLI Canary) with its own data, and updates itself to newer Canary builds."
            />
          </p>
          {canary ? (
            <p className={meta}>
              <a href={canary.url} target="_blank" rel="noopener"><b className="font-mono">v{canary.version}</b></a>
              {canary.publishedAt && <span> · {date(canary.publishedAt)}</span>}
            </p>
          ) : canaryError ? (
            <p className={meta}>
              <T zh="没拿到测试版信息，" en="Couldn't load Canary builds. " />
              <a href={`${RELEASES_URL}?q=canary&expanded=true`} target="_blank" rel="noopener"><T zh="去 GitHub 看" en="See them on GitHub" /></a>
            </p>
          ) : canary === null ? (
            <p className={meta}><T zh="电脑现在没有测试版，iPhone 可以用 TestFlight。" en="No desktop Canary build right now. iPhone has a TestFlight beta." /></p>
          ) : (
            <p className={meta}><T zh="正在读取…" en="Loading…" /></p>
          )}
          <BuildCards build={canary ?? IOS_BETA} platform={platform} only />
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
