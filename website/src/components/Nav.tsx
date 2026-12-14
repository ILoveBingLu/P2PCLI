import { useEffect, useState } from "react";
import { Button } from "@heroui/react";
import { buttonVariants } from "@heroui/styles";
import { Icon } from "./Icons";
import { T, toggleLang } from "../lib/lang";
import { REPO } from "../lib/github";

/** 顶栏：首页和文档页共用。首页里的锚点直接跳，文档页里跳回首页对应位置 */
export function Nav({ page, stars }: { page: "home" | "docs"; stars: string | null }) {
  const [scrolled, setScrolled] = useState(false);
  useEffect(() => {
    const onScroll = () => setScrolled(window.scrollY > 8);
    window.addEventListener("scroll", onScroll, { passive: true });
    onScroll();
    return () => window.removeEventListener("scroll", onScroll);
  }, []);
  const home = page === "home" ? "" : "/";
  return (
    <header className={"nav" + (scrolled ? " is-scrolled" : "")}>
      <div className="wrap nav-inner">
        <a className="brand" href={page === "home" ? "#top" : "/"} aria-label="P2PCLI">
          <svg className="logo" width="22" height="22" aria-hidden="true"><use href="#logo" /></svg>
          <span>P2PCLI</span>
        </a>
        <nav className="nav-links" aria-label="Main">
          <a href={`${home}#log`}><T zh="能做什么" en="What it does" /></a>
          <a href={`${home}#route`}><T zh="怎么连" en="How it connects" /></a>
          <a href={`${home}#cli`}><T zh="命令行" en="CLI" /></a>
          <a className={page === "docs" ? "is-cur" : undefined} href="/docs?doc=usage"><T zh="文档" en="Docs" /></a>
        </nav>
        <div className="nav-right">
          <Button variant="ghost" size="sm" className="text-xs text-[var(--text-2)]" onPress={toggleLang}>
            <T zh="EN" en="中文" />
          </Button>
          <a className="gh-btn" href={`https://github.com/${REPO}`} target="_blank" rel="noopener" aria-label="GitHub">
            <Icon name="i-github" />
            {stars && <span className="gh-stars">{stars}</span>}
          </a>
          <a className={buttonVariants({ variant: "secondary", size: "sm" })} href={`${home}#download`}>
            <T zh="下载" en="Download" />
          </a>
        </div>
      </div>
    </header>
  );
}

export function Footer({ page }: { page: "home" | "docs" }) {
  return (
    <footer className="footer">
      <div className="wrap footer-inner">
        <div className="brand">
          <svg className="logo" width="18" height="18" aria-hidden="true"><use href="#logo" /></svg>
          <span>P2PCLI</span>
        </div>
        <p>© 2026 ILoveBingLu · MIT</p>
        <nav>
          {page === "home" ? (
            <a href={`https://github.com/${REPO}`} target="_blank" rel="noopener">GitHub</a>
          ) : (
            <a href="/"><T zh="首页" en="Home" /></a>
          )}
          <a href="/docs?doc=releases"><T zh="更新日志" en="Releases" /></a>
          <a href="/docs?doc=development"><T zh="开发" en="Development" /></a>
          <a href={`https://github.com/${REPO}/issues`} target="_blank" rel="noopener"><T zh="反馈" en="Issues" /></a>
          <a href="/privacy/"><T zh="隐私政策" en="Privacy" /></a>
        </nav>
      </div>
    </footer>
  );
}
