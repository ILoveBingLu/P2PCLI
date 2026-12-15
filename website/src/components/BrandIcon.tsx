import type { SimpleIcon } from "simple-icons";
import { cn } from "@/lib/utils";

/** 品牌色太暗（黑色、深灰）时用文字颜色，深色模式下才看得见 */
function fillFor(hex: string): string {
  const n = parseInt(hex, 16);
  const [r, g, b] = [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  const lum = (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255;
  return lum < 0.25 ? "currentColor" : `#${hex}`;
}

/** Simple Icons（simpleicons.org，CC0）的品牌图标；mono 时不用品牌色，跟着文字颜色 */
export function BrandIcon({ icon, className, mono = false }: { icon: SimpleIcon; className?: string; mono?: boolean }) {
  return (
    <svg className={cn("size-4 shrink-0", className)} viewBox="0 0 24 24" role="img" aria-label={icon.title} fill={mono ? "currentColor" : fillFor(icon.hex)}>
      <path d={icon.path} />
    </svg>
  );
}
