import { useEffect, useState } from "react";
import { Languages } from "lucide-react";
import { siGithub } from "simple-icons";
import { BrandIcon } from "./BrandIcon";
import { AnimatedThemeToggler } from "@/components/ui/animated-theme-toggler";
import { cn } from "@/lib/utils";
import { T, toggleLang } from "../lib/lang";
import { REPO } from "../lib/github";

/** 软件图标：尖括号（薄荷绿）、下划线、光芒和指针（蓝）。下划线跟着文字颜色，浅色深色都看得见 */
export function Logo({ className }: { className?: string }) {
  return (
    <svg className={className} viewBox="141 103 760 760" aria-hidden="true">
      <g fill="none" stroke="var(--brand)" strokeWidth="84" strokeLinecap="round">
        <line x1="196" y1="420" x2="356" y2="565" />
        <line x1="356" y1="565" x2="196" y2="710" />
      </g>
      <rect x="424" y="668" width="316" height="84" rx="42" fill="currentColor" />
      <g fill="none" stroke="var(--brand-blue)" strokeWidth="60" strokeLinecap="round">
        <path d="M698 290.4 650 336" />
        <path d="M484.4 384 414.8 364.8" />
        <path d="M506 480 460.4 528" />
        <path d="M534.8 244.8 554 314.4" />
      </g>
      <path
        d="M578.89 424.56A11.95 11.95 0 0 1 594.56 408.89L858.56 516.89A12 12 0 0 1 856.78 539.66L752.41 564.65A24 24 0 0 0 734.65 582.38L709.69 686.78A12 12 0 0 1 686.89 688.56Z"
        fill="var(--brand-blue)"
        stroke="var(--brand-blue)"
        strokeWidth="60"
        strokeLinejoin="round"
      />
    </svg>
  );
}

const iconBtn =
  "inline-flex size-9 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-accent hover:text-foreground [&_svg]:size-[18px]";

/** 顶栏：首页和文档页共用。首页里的锚点直接跳，文档页里跳回首页对应位置 */
export function Nav({ page, stars }: { page: "home" | "docs" | "changelog"; stars: string | null }) {
  const [scrolled, setScrolled] = useState(false);
  useEffect(() => {
    const onScroll = () => setScrolled(window.scrollY > 8);
    window.addEventListener("scroll", onScroll, { passive: true });
    onScroll();
    return () => window.removeEventListener("scroll", onScroll);
  }, []);
  const home = page === "home" ? "" : "/";
  const link = "rounded-full px-3 py-1.5 text-sm text-muted-foreground transition-colors hover:text-foreground";
  return (
    <header
      className={cn(
        "sticky top-0 z-50 border-b border-transparent transition-all duration-300",
        scrolled && "border-border bg-background/75 backdrop-blur-xl",
      )}
    >
      <div className="wrap flex h-16 items-center gap-6">
        <a className="flex items-center gap-2 font-semibold tracking-tight" href={page === "home" ? "#top" : "/"} aria-label="P2PCLI">
          <Logo className="size-6" />
          <span>P2PCLI</span>
        </a>
        <nav className="hidden items-center md:flex" aria-label="Main">
          <a className={link} href={`${home}#features`}><T zh="功能" en="Features" /></a>
          <a className={link} href={`${home}#connect`}><T zh="怎么连" en="How it connects" /></a>
          <a className={link} href={`${home}#cli`}><T zh="命令行" en="CLI" /></a>
          <a className={cn(link, page === "docs" && "text-foreground font-medium")} href="/docs?doc=usage"><T zh="文档" en="Docs" /></a>
          <a className={cn(link, page === "changelog" && "text-foreground font-medium")} href="/changelog"><T zh="更新日志" en="Changelog" /></a>
        </nav>
        <div className="ml-auto flex items-center gap-1">
          <button type="button" className={iconBtn} onClick={toggleLang} aria-label="Switch language" title="中文 / English">
            <Languages />
          </button>
          <AnimatedThemeToggler className={iconBtn} aria-label="Toggle theme" />
          <a
            className="hidden h-9 items-center gap-1.5 rounded-full px-3 text-sm text-muted-foreground transition-colors hover:bg-accent hover:text-foreground sm:inline-flex"
            href={`https://github.com/${REPO}`}
            target="_blank"
            rel="noopener"
            aria-label="GitHub"
          >
            <BrandIcon icon={siGithub} mono className="size-[18px]" />
            {stars && <span className="tabular-nums">{stars}</span>}
          </a>
          <a
            className="ml-1 inline-flex h-9 items-center rounded-full bg-foreground px-4 text-sm font-medium text-background transition-opacity hover:opacity-85"
            href={`${home}#download`}
          >
            <T zh="下载" en="Download" />
          </a>
        </div>
      </div>
    </header>
  );
}

export function Footer({ page }: { page: "home" | "docs" | "changelog" }) {
  const link = "text-sm text-muted-foreground transition-colors hover:text-foreground";
  return (
    <footer className="border-t border-border">
      <div className="wrap grid gap-10 py-14 md:grid-cols-[1.4fr_1fr_1fr_1fr]">
        <div className="space-y-3">
          <a className="flex items-center gap-2 font-semibold" href={page === "home" ? "#top" : "/"}>
            <Logo className="size-6" />
            P2PCLI
          </a>
          <p className="max-w-xs text-sm text-muted-foreground">
            <T zh="开源的点对点远程终端。两台电脑，一根线。" en="Open-source peer-to-peer remote terminal. Two computers, one wire." />
          </p>
          <p className="text-xs text-muted-foreground">© 2026 ILoveBingLu · MIT</p>
        </div>
        <FooterCol title={<T zh="产品" en="Product" />}>
          <a className={link} href={`${page === "home" ? "" : "/"}#download`}><T zh="下载" en="Download" /></a>
          <a className={link} href="/changelog"><T zh="更新日志" en="Changelog" /></a>
          <a className={link} href="/rescue/"><T zh="浏览器救援" en="Browser rescue" /></a>
        </FooterCol>
        <FooterCol title={<T zh="文档" en="Docs" />}>
          <a className={link} href="/docs?doc=usage"><T zh="使用说明" en="User guide" /></a>
          <a className={link} href="/docs?doc=cli"><T zh="命令行" en="CLI" /></a>
          <a className={link} href="/docs?doc=self-hosting"><T zh="自建服务器" en="Self-hosting" /></a>
          <a className={link} href="/docs?doc=development"><T zh="开发" en="Development" /></a>
        </FooterCol>
        <FooterCol title={<T zh="社区" en="Community" />}>
          <a className={link} href={`https://github.com/${REPO}`} target="_blank" rel="noopener">GitHub</a>
          <a className={link} href={`https://github.com/${REPO}/issues`} target="_blank" rel="noopener"><T zh="反馈" en="Issues" /></a>
          <a className={link} href="/privacy/"><T zh="隐私政策" en="Privacy" /></a>
        </FooterCol>
      </div>
    </footer>
  );
}

function FooterCol({ title, children }: { title: React.ReactNode; children: React.ReactNode }) {
  return (
    <div className="flex flex-col gap-2.5">
      <div className="mb-1 text-sm font-medium">{title}</div>
      {children}
    </div>
  );
}
