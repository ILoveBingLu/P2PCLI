import type { ReactNode } from "react";
import { encode } from "uqr";
import { cn } from "@/lib/utils";

/**
 * 二维码：样式照苹果 App Store 营销工具里的生成器，白底黑码、中间放图标。
 * 深色主题也不反色，反过来很多扫码软件认不出；中间挡住了一块，纠错用最高档
 */
function QrCode({ text }: { text: string }) {
  const { data, size } = encode(text, { ecc: "H", border: 0 });
  const d = data.flatMap((row, y) => row.map((on, x) => (on ? `M${x} ${y}h1v1h-1z` : ""))).join("");
  return (
    <span className="relative block size-40">
      <svg viewBox={`0 0 ${size} ${size}`} aria-hidden="true" shapeRendering="crispEdges" className="size-full">
        <path d={d} fill="#000" />
      </svg>
      <span className="absolute top-1/2 left-1/2 flex size-9 -translate-1/2 items-center justify-center rounded-lg bg-white">
        <img src="/assets/logo.svg" alt="" loading="lazy" className="size-7" />
      </span>
    </span>
  );
}

/** 电脑上鼠标移到（或键盘选中）里面的按钮时，在上方弹出二维码给手机扫；按钮照样能点。触屏没有悬停，不会弹 */
export function QrHover({ text, caption, children }: { text: string; caption: ReactNode; children: ReactNode }) {
  return (
    <span className="group/qr relative inline-flex">
      {children}
      <span
        data-qr={text}
        className={cn(
          // 用内边距当间隔，鼠标从按钮移到二维码上时不会断开
          "pointer-events-none invisible absolute bottom-full left-0 z-20 translate-y-1 pb-2.5 opacity-0 transition-all duration-150",
          "group-hover/qr:pointer-events-auto group-hover/qr:visible group-hover/qr:translate-y-0 group-hover/qr:opacity-100",
          "group-has-[a:focus-visible]/qr:visible group-has-[a:focus-visible]/qr:translate-y-0 group-has-[a:focus-visible]/qr:opacity-100",
        )}
      >
        <span className="flex w-max flex-col items-center gap-2.5 rounded-2xl border border-border bg-white p-4 text-center text-xs text-neutral-600 shadow-xl">
          <QrCode text={text} />
          <span className="max-w-40">{caption}</span>
        </span>
      </span>
    </span>
  );
}
