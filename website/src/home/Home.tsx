import { useEffect, useRef, useState, type ReactNode } from "react";
import { Button, Disclosure, Tabs } from "@heroui/react";
import { buttonVariants } from "@heroui/styles";
import { Icon, IconSprite } from "../components/Icons";
import { Footer, Nav } from "../components/Nav";
import { T, useLang } from "../lib/lang";
import { RELEASES_URL, REPO, latestCanary, latestRelease, starCount } from "../lib/github";
import { GlassLogo } from "./GlassLogo";
import { createHeroDemo } from "./heroDemo";
import { CLI } from "./cli";
import { ASSET_SPECS, bakedStable, buildFromRelease, detectPlatform, type Build, type Os, type Platform } from "./downloads";

export function Home() {
  const [stars, setStars] = useState<string | null>(null);
  const [stable, setStable] = useState<Build>(bakedStable);
  const [platform, setPlatform] = useState<Platform | null>(null);
  const lang = useLang();

  useEffect(() => {
    document.title = lang === "zh-CN" ? "P2PCLI — 两台电脑，一根线" : "P2PCLI — Two computers. One wire.";
  }, [lang]);
  useEffect(() => {
    starCount().then(setStars).catch(() => {});
    latestRelease()
      .then((rel) => {
        if (/^v\d+\.\d+\.\d+$/.test(rel.tag_name)) setStable(buildFromRelease(rel));
      })
      .catch(() => {});
    detectPlatform().then(setPlatform).catch(() => {});
  }, []);

  return (
    <>
      <IconSprite />
      <Nav page="home" stars={stars} />
      <main id="top">
        <Hero stable={stable} platform={platform} />
        <LogSection />
        <RouteSection />
        <CliSection />
        <DownloadSection stable={stable} platform={platform} />
        <section className="oss">
          <div className="wrap oss-inner">
            <p>
              <T
                zh={<>开源，MIT 协议。Rust + Tauri + iroh。<br />觉得好用，去 GitHub 点个 Star，是对我们最大的支持。</>}
                en={<>Open source under MIT. Rust + Tauri + iroh.<br />If it's useful to you, a Star on GitHub helps more than you'd think.</>}
              />
            </p>
            <a className="btn btn-star" href={`https://github.com/${REPO}`} target="_blank" rel="noopener">
              <Icon name="i-star" className="i i-star" />
              <span>Star on GitHub</span>
              {stars && <span className="star-n">{stars}</span>}
            </a>
          </div>
        </section>
      </main>
      <Footer page="home" />
    </>
  );
}

/* ---------- 首屏：两台电脑，一根线 ---------- */
function Hero({ stable, platform }: { stable: Build; platform: Platform | null }) {
  const stage = useRef<HTMLDivElement>(null);
  const lang = useLang();
  const demo = useRef<ReturnType<typeof createHeroDemo> | null>(null);
  useEffect(() => {
    if (!stage.current) return;
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    demo.current = createHeroDemo(stage.current, reduce);
    return () => demo.current?.stop();
  }, []);
  // 换语言时从头放，打出来的字跟着换
  useEffect(() => {
    demo.current?.restart();
  }, [lang]);

  const heroHref = platform?.asset ? stable.files.get(platform.asset) ?? "#download" : "#download";
  return (
    <section className="hero" id="hero">
      <div className="wrap hero-top">
        <div className="hero-copy">
          <p className="eyebrow">
            <a className="ver" href="/docs?doc=releases">v{stable.version}</a>
            <span className="sep">/</span><span>MIT</span>
            <span className="sep">/</span><span>macOS · Windows · Linux · Android · iOS</span>
          </p>
          <h1 className="hero-title">
            <T zh={<>两台电脑，<br />一根线。</>} en={<>Two computers.<br />One wire.</>} />
          </h1>
          <p className="hero-sub">
            <T
              zh="不经过谁的服务器。输入设备码和配对密码，那台电脑的终端、文件和屏幕，就在你这一个窗口里。"
              en="No one's server in the middle. Enter a device code and pairing password, and that computer's terminal, files and screen are right here in your window."
            />
          </p>
          <div className="hero-actions">
            <a className={buttonVariants({ variant: "primary", size: "lg" }) + " hero-primary"} href={heroHref}>
              <Icon name="i-download" />
              {platform ? <T zh={platform.label[0]} en={platform.label[1]} /> : <T zh="下载 P2PCLI" en="Download P2PCLI" />}
            </a>
            <a className={buttonVariants({ variant: "outline", size: "lg" })} href="#download">
              {platform ? (
                <T zh={`全部平台 · ${platform.sub[0]}`} en={`All platforms · ${platform.sub[1]}`} />
              ) : (
                <T zh="全部平台" en="All platforms" />
              )}
            </a>
          </div>
        </div>
        {/* 和软件 设置 → 关于 里同一个玻璃图标 */}
        <div className="hero-logo" aria-hidden="true">
          <GlassLogo heroId="hero" />
        </div>
      </div>

      {/* 两台机器和中间那根线：动画在 heroDemo.ts 里直接改这里的元素 */}
      <div className="stage wrap" id="stage" ref={stage} aria-label="P2PCLI 连接演示">
        <div className="node node-local">
          <div className="node-bar">
            <span className="lights"><i /><i /><i /></span>
            <span className="node-name"><T zh="这台" en="This one" /> · MacBook Pro</span>
          </div>
          <div className="node-body">
            <div className="layer layer-form is-on" id="layer-form">
              <div className="f-label"><T zh="设备码" en="Device code" /></div>
              <div className="slots" id="slots">
                <i /><i /><i /><b /><i /><i /><i /><b /><i /><i /><i />
              </div>
              <div className="f-label"><T zh="配对密码" en="Pairing password" /></div>
              <div className="pw" id="pw" />
              <div className="f-btn" id="f-btn"><T zh="连接设备" en="Connect" /></div>
            </div>
            <div className="layer layer-term" id="layer-term">
              <div className="term-head"><i className="dot" /><span>工作室 Mac mini · #1 Claude Code</span></div>
              <div className="term" id="term" />
            </div>
          </div>
        </div>

        <div className="wire" aria-hidden="true">
          <svg className="wire-svg" id="wire-svg" viewBox="0 0 400 240" preserveAspectRatio="none">
            <path id="p-relay" className="path path-relay" d="M0 120 C 90 120, 130 34, 200 34 S 310 120, 400 120" />
            <path id="p-punch" className="path path-punch" d="M0 120 C 90 120, 130 206, 200 206 S 310 120, 400 120" />
            <path id="p-direct" className="path path-direct" d="M0 120 L 400 120" />
          </svg>
          <div className="relay-node" id="relay-node"><T zh="中继" en="relay" /></div>
          <div className="punch-node" id="punch-node"><T zh="打洞" en="hole punch" /></div>
          <div className="packets" id="packets" />
          <div className="wire-status" id="wire-status">
            <span className="ws-text" id="ws-text"><T zh="等你输入" en="waiting" /></span>
            <span className="ws-lock" id="ws-lock"><Icon name="i-lock" /><T zh="端到端加密" en="end-to-end encrypted" /></span>
          </div>
        </div>

        <div className="node node-remote" id="node-remote">
          <div className="node-bar">
            <span className="lights"><i /><i /><i /></span>
            <span className="node-name"><T zh="那台" en="That one" /> · <T zh="工作室" en="Studio" /> Mac mini</span>
          </div>
          <div className="node-body">
            <div className="remote-idle" id="remote-idle"><T zh="在另一个房间，或者另一座城市" en="In another room, or another city" /></div>
            <ul className="proc" id="proc" />
          </div>
        </div>
      </div>
    </section>
  );
}

/* ---------- 线上跑着什么：抓包日志，滚到了一行一行出来 ---------- */
const LOG_ROWS: { t: string; ch: string; zh: [string, string]; en: [string, string] }[] = [
  { t: "00:00.012", ch: "term", zh: ["会话不会断", "tmux 托底，断网、关软件照跑；手机和电脑能同时看同一个终端，历史缓存在本机，翻页不走网络。"], en: ["Sessions that don't die", "Backed by tmux, so work keeps running through disconnects. Phone and desktop can share one terminal; scrollback is local and instant."] },
  { t: "00:00.031", ch: "ai", zh: ["认得 20 种命令行 AI", "Claude Code、Codex、Gemini CLI……干活、等你确认、额度快用完，都会提醒你；底部输入框能整句发中文。"], en: ["Knows 20 command-line AIs", "Claude Code, Codex, Gemini CLI and more: working, waiting for approval, running low on quota. You get told."] },
  { t: "00:00.044", ch: "fs", zh: ["拖进终端就传", "8 路并发、BLAKE3 校验、断了接着传，传完自动把路径填进终端。"], en: ["Drop a file, it's there", "8 parallel streams, BLAKE3-verified, resumable, and the path lands in your prompt."] },
  { t: "00:00.058", ch: "screen", zh: ["远程画面，显卡编解码", "H.264 / H.265 硬件编码，最高 144 帧；剪贴板文字、图片、文件两边互通；手机也能远程控制。"], en: ["Remote screen on the GPU", "Hardware H.264 / H.265 up to 144 fps, with text, image and file clipboard both ways. Phones can take control too."] },
  { t: "00:00.071", ch: "edit", zh: ["原地改代码", "内置 Monaco 编辑器，直接改那台电脑上的文件，保存前查冲突。"], en: ["Edit in place", "A built-in Monaco editor works on the remote files directly and checks for conflicts before saving."] },
  { t: "00:00.090", ch: "port", zh: ["端口转发，借网", "正反向端口转发；一键把本机代理借给对方的终端用。"], en: ["Ports and proxy lending", "Forward ports either way, or lend your local proxy to the remote shell in one click."] },
  { t: "00:00.113", ch: "mobile", zh: ["手机也是一端", "iOS、Android、鸿蒙原生客户端，扫码就连；适配 iPhone Duo 折叠屏的三种姿态。"], en: ["Your phone is an end too", "Native iOS, Android and HarmonyOS apps with QR pairing, and layouts for every iPhone Duo posture."] },
];
const CH_LABEL: Record<string, string> = { term: "term", ai: "ai", fs: "file", screen: "screen", edit: "edit", port: "port", mobile: "mobile" };

function LogSection() {
  const table = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const rows = Array.from(table.current?.querySelectorAll<HTMLElement>(".log-row:not(.log-th)") ?? []);
    if (!("IntersectionObserver" in window) || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
    rows.forEach((r) => r.classList.add("is-pending"));
    const io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) {
          if (!e.isIntersecting) continue;
          io.unobserve(e.target);
          const idx = rows.indexOf(e.target as HTMLElement);
          setTimeout(() => e.target.classList.remove("is-pending"), (idx % 4) * 90);
        }
      },
      { rootMargin: "0px 0px -10% 0px" },
    );
    rows.forEach((r) => io.observe(r));
    return () => io.disconnect();
  }, []);
  return (
    <section className="sec" id="log">
      <div className="wrap">
        <div className="sec-head">
          <p className="kicker">01 · <T zh="线上跑着什么" en="What runs over the wire" /></p>
          <h2><T zh="一根线，不止终端。" en="One wire. Not just a terminal." /></h2>
        </div>
        <div className="log" id="log-table" role="table" ref={table}>
          <div className="log-row log-th" role="row">
            <span role="columnheader">#</span>
            <span role="columnheader"><T zh="时间" en="time" /></span>
            <span role="columnheader"><T zh="通道" en="channel" /></span>
            <span role="columnheader"><T zh="内容" en="payload" /></span>
          </div>
          {LOG_ROWS.map((r, i) => (
            <div className="log-row" role="row" key={r.ch}>
              <span>{String(i + 1).padStart(2, "0")}</span>
              <span>{r.t}</span>
              <span className={`ch ch-${r.ch}`}>{CH_LABEL[r.ch]}</span>
              <span>
                <b><T zh={r.zh[0]} en={r.en[0]} /></b>
                <em><T zh={r.zh[1]} en={r.en[1]} /></em>
              </span>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}

/* ---------- 怎么连：先找最近的路 ---------- */
function RouteSection() {
  const routes: [string, string, string, string][] = [
    ["局域网", "LAN", "同一个 Wi-Fi，自动发现，不用设备码，也不出门。", "Same Wi-Fi: found automatically, no code, never leaves the building."],
    ["IPv6 直连", "IPv6 direct", "两边都有公网 IPv6 时，直接对上，最快。", "When both ends have public IPv6, they simply connect. Fastest."],
    ["IPv4 打洞", "IPv4 hole punching", "在两边的路由器上同时开一条缝。", "Both routers open a gap at the same moment."],
    ["中继", "Relay", "实在没路才绕一下，中继只看得到密文。", "Only when nothing else works, and the relay sees ciphertext only."],
  ];
  return (
    <section className="sec" id="route">
      <div className="wrap">
        <div className="sec-head">
          <p className="kicker">02 · <T zh="怎么连" en="How it connects" /></p>
          <h2><T zh="先找最近的那条路。" en="It takes the shortest road first." /></h2>
          <p className="sec-sub">
            <T
              zh="四条路同时试，哪条先通走哪条。牵线服务器只负责介绍你们认识，不碰内容；你也可以自建，或者用连接票据完全不用它。"
              en="Four roads are tried at once and the first to answer wins. The rendezvous server only introduces the two machines and never touches the content; host your own, or skip it with a connect ticket."
            />
          </p>
        </div>
        <ol className="route" id="route-list">
          {routes.map(([zh, en, dzh, den], i) => (
            <li key={en}>
              <span className="r-n">{String(i + 1).padStart(2, "0")}</span>
              <b><T zh={zh} en={en} /></b>
              <em><T zh={dzh} en={den} /></em>
            </li>
          ))}
        </ol>
      </div>
    </section>
  );
}

/* ---------- 命令行 ---------- */
function CliSection() {
  const [key, setKey] = useState<keyof typeof CLI>("exec");
  const [copied, setCopied] = useState(false);
  const lang = useLang();
  const copy = () => {
    navigator.clipboard?.writeText(CLI[key].raw).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    }).catch(() => {});
  };
  return (
    <section className="sec" id="cli">
      <div className="wrap cli-grid">
        <div className="sec-head">
          <p className="kicker">03 · <T zh="命令行" en="CLI" /></p>
          <h2><T zh="你的 AI，也能顺着这根线过去。" en="Your AI can walk down the wire too." /></h2>
          <p className="sec-sub">
            <T
              zh={<>装好就带 <code>p2pcli</code> 命令。本机的 Claude Code、Codex 直接读写、搜索那台电脑上的代码，在那边跑测试，不用来回拷文件。</>}
              en={<>The app ships a <code>p2pcli</code> command. The Claude Code or Codex on this machine can read, edit and search code over there and run its tests, with no copying back and forth.</>}
            />
          </p>
        </div>
        <div className="cli-box">
          <Tabs selectedKey={key} onSelectionChange={(k) => setKey(String(k) as keyof typeof CLI)}>
            <div className="cli-bar">
              <Tabs.ListContainer className="w-fit">
                <Tabs.List aria-label="CLI">
                  <Tabs.Tab id="exec" className="whitespace-nowrap font-mono text-xs">exec<Tabs.Indicator /></Tabs.Tab>
                  <Tabs.Tab id="edit" className="whitespace-nowrap font-mono text-xs">cat · edit<Tabs.Indicator /></Tabs.Tab>
                  <Tabs.Tab id="files" className="whitespace-nowrap font-mono text-xs">send · pull<Tabs.Indicator /></Tabs.Tab>
                </Tabs.List>
              </Tabs.ListContainer>
              <Button variant="ghost" size="sm" onPress={copy}>
                <Icon name={copied ? "i-check" : "i-copy"} />
                {copied ? <T zh="已复制" en="Copied" /> : <T zh="复制" en="Copy" />}
              </Button>
            </div>
            {(Object.keys(CLI) as (keyof typeof CLI)[]).map((k) => (
              <Tabs.Panel id={k} key={k} className="p-0">
                <pre className="cli-code" dangerouslySetInnerHTML={{ __html: lang === "zh-CN" ? CLI[k].zh : CLI[k].en }} />
              </Tabs.Panel>
            ))}
          </Tabs>
        </div>
      </div>
    </section>
  );
}

/* ---------- 下载：正式版跟着 GitHub 的 Latest，测试版跟着最新的 canary-v* 预发布版 ---------- */
const OS_ROWS: { os: Os; name: [string, string]; small: [string, string]; note?: [ReactNode, ReactNode] }[] = [
  { os: "mac", name: ["macOS", "macOS"], small: ["15+", "15+"], note: ["苹果菜单 → 关于本机 看芯片", "Apple menu → About This Mac"] },
  { os: "win", name: ["Windows", "Windows"], small: ["10+", "10+"], note: ["大多数电脑选 x64", "Most PCs use x64"] },
  {
    os: "linux", name: ["Linux", "Linux"], small: ["x64 · ARM64", "x64 · ARM64"],
    note: [<>内置 tmux · <a href="/docs?doc=linux">说明</a></>, <>Bundled tmux · <a href="/docs?doc=linux">Notes</a></>],
  },
  { os: "mobile", name: ["手机", "Mobile"], small: ["预览版", "Preview"], note: ["iPhone 包未签名，需 AltStore / SideStore 自签", "Unsigned; sign with AltStore / SideStore"] },
];

function BuildRows({ build, platform, only }: { build: Build; platform: Platform | null; only: boolean }) {
  return (
    <div className="dl mt-8">
      {OS_ROWS.map((row) => {
        const specs = ASSET_SPECS.filter((s) => s.os === row.os && build.files.has(s.suffix));
        if (only && specs.length === 0) return null;
        return (
          <div className={"dl-row" + (platform?.os === row.os ? " current" : "")} data-os={row.os} key={row.os}>
            <div className="dl-os">
              <strong><T zh={row.name[0]} en={row.name[1]} /></strong>
              <small><T zh={row.small[0]} en={row.small[1]} /></small>
            </div>
            <div className="dl-builds">
              {specs.map((s) => (
                <a className={"chip" + (platform?.asset === s.suffix ? " rec" : "")} href={build.files.get(s.suffix)} key={s.suffix}>
                  <T zh={s.zh} en={s.en} /> <em>{s.ext}</em>
                </a>
              ))}
            </div>
            {row.note && <div className="dl-note"><T zh={row.note[0]} en={row.note[1]} /></div>}
          </div>
        );
      })}
    </div>
  );
}

function DownloadSection({ stable, platform }: { stable: Build; platform: Platform | null }) {
  const [channel, setChannel] = useState("stable");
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

  return (
    <section className="sec" id="download">
      <div className="wrap">
        <div className="sec-head">
          <p className="kicker">04 · <T zh="下载" en="Download" /></p>
          <h2><T zh="两台都装上，就通了。" en="Install on both. That's it." /></h2>
        </div>

        <Tabs selectedKey={channel} onSelectionChange={(k) => setChannel(String(k))} className="mt-10">
          <Tabs.ListContainer className="w-fit">
            <Tabs.List aria-label="Channel">
              <Tabs.Tab id="stable" className="whitespace-nowrap px-5"><T zh="正式版" en="Stable" /><Tabs.Indicator /></Tabs.Tab>
              <Tabs.Tab id="canary" className="whitespace-nowrap px-5"><T zh="测试版" en="Canary" /><Tabs.Indicator /></Tabs.Tab>
            </Tabs.List>
          </Tabs.ListContainer>

          <Tabs.Panel id="stable" className="px-0 pt-6">
            <p className="sec-sub">
              <T
                zh={<>当前版本 <b className="ver">v{stable.version}</b>，装好以后软件自己检查更新。</>}
                en={<>Latest <b className="ver">v{stable.version}</b>. The app keeps itself up to date.</>}
              />
            </p>
            <BuildRows build={stable} platform={platform} only={false} />
          </Tabs.Panel>

          <Tabs.Panel id="canary" className="px-0 pt-6">
            <p className="sec-sub">
              <T
                zh="测试版先拿到新功能，可能不稳定。它和正式版分开安装（名字是 P2PCLI Canary），数据也分开，互不影响；装好后自己更新到新的测试版。"
                en="Canary gets new features first and may be unstable. It installs separately from Stable (as P2PCLI Canary) with its own data, and updates itself to newer Canary builds."
              />
            </p>
            {canary ? (
              <>
                <p className="dl-canary-meta mt-4 text-sm text-[var(--text-2)] [&_a]:underline [&_a]:underline-offset-4">
                  <a href={canary.url} target="_blank" rel="noopener"><b className="ver">v{canary.version}</b></a>
                  {canary.publishedAt && <span> · {date(canary.publishedAt)}</span>}
                </p>
                <BuildRows build={canary} platform={platform} only />
              </>
            ) : canaryError ? (
              <p className="dl-canary-meta mt-4 text-sm text-[var(--text-2)] [&_a]:underline [&_a]:underline-offset-4">
                <T zh="没拿到测试版信息，" en="Couldn't load Canary builds. " />
                <a href={`${RELEASES_URL}?q=canary&expanded=true`} target="_blank" rel="noopener"><T zh="去 GitHub 看" en="See them on GitHub" /></a>
              </p>
            ) : canary === null ? (
              <p className="dl-canary-meta mt-4 text-sm text-[var(--text-2)] [&_a]:underline [&_a]:underline-offset-4"><T zh="现在没有测试版。" en="No Canary build right now." /></p>
            ) : (
              <p className="dl-canary-meta mt-4 text-sm text-[var(--text-2)] [&_a]:underline [&_a]:underline-offset-4"><T zh="正在读取…" en="Loading…" /></p>
            )}
            <p className="dl-canary-meta mt-4 text-sm text-[var(--text-2)] [&_a]:underline [&_a]:underline-offset-4">
              <a href={`${RELEASES_URL}?q=canary&expanded=true`} target="_blank" rel="noopener"><T zh="全部测试版" en="All Canary builds" /> →</a>
            </p>
          </Tabs.Panel>
        </Tabs>

        <Disclosure className="first-open mt-7">
          <Disclosure.Heading>
            <Disclosure.Trigger className="inline-flex w-auto items-center gap-2 p-0 text-sm text-[var(--text-2)] hover:text-[var(--text)]">
              <T zh="第一次打开被 macOS 或 Windows 拦住了？" en="Blocked on first launch?" />
              <Disclosure.Indicator className="size-3.5" />
            </Disclosure.Trigger>
          </Disclosure.Heading>
          <Disclosure.Content>
            <Disclosure.Body>
              <ul className="list-disc">
                <li><b>macOS</b> — <T zh="弹窗说 Apple 无法验证时点「完成」，再到 系统设置 → 隐私与安全性 → 安全性 点「仍要打开」，输开机密码后再点一次「仍要打开」。" en="Click Done, then System Settings → Privacy & Security → Open Anyway, and confirm." /></li>
                <li><b>Windows</b> — <T zh="提示「Windows 已保护你的电脑」时，点 更多信息 → 仍要运行。" en="Click More info → Run anyway when SmartScreen appears." /></li>
                <li>
                  <T zh={<>所有版本和 <code>SHA256SUMS</code> 在</>} en={<>All builds and <code>SHA256SUMS</code> are on</>} />{" "}
                  <a href={RELEASES_URL} target="_blank" rel="noopener">GitHub Releases</a>.
                </li>
              </ul>
            </Disclosure.Body>
          </Disclosure.Content>
        </Disclosure>
      </div>
    </section>
  );
}
