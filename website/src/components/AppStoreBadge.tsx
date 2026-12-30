import blackEn from "../assets/appstore/black-en-us.svg";
import blackZh from "../assets/appstore/black-zh-cn.svg";
import whiteEn from "../assets/appstore/white-en-us.svg";
import whiteZh from "../assets/appstore/white-zh-cn.svg";
import { cn } from "@/lib/utils";
import { T } from "../lib/lang";

const ALT_ZH = "在 App Store 下载";
const ALT_EN = "Download on the App Store";

/**
 * 苹果官方的 App Store 下载徽章（原图来自 toolbox.marketingtools.apple.com，放在自己站上）。
 * 按苹果的规定不能改颜色、文字、比例，高度不小于 40px，四周留出高度四分之一的空。浅色主题用白的，深色主题用黑的
 */
export function AppStoreBadge({ href, className }: { href: string; className?: string }) {
  const img = (src: string, alt: string, theme: string) => <img src={src} alt={alt} loading="lazy" className={cn("h-full w-auto max-w-none", theme)} />;
  return (
    <a href={href} target="_blank" rel="noopener" className={cn("inline-flex h-12 shrink-0 transition-opacity hover:opacity-85 [&>span]:h-full", className)}>
      <T
        zh={<>{img(whiteZh, ALT_ZH, "dark:hidden")}{img(blackZh, ALT_ZH, "hidden dark:block")}</>}
        en={<>{img(whiteEn, ALT_EN, "dark:hidden")}{img(blackEn, ALT_EN, "hidden dark:block")}</>}
      />
    </a>
  );
}
