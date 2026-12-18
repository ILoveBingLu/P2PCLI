import { useEffect, useId, useRef } from "react";
import { cn } from "@/lib/utils";

/** 两句之间变形用多久、每句停多久（秒） */
const MORPH = 1.2;
const HOLD = 2.5;

/**
 * 首屏大标题：几句话之间像液体一样化开再凝成下一句。
 *
 * 原理和 Magic UI 的 MorphingText 一样：两句叠在一起，一句越来越糊、越来越淡，另一句反过来，
 * 再用 SVG 滤镜把透明度卡成硬边，糊开的笔画就粘成一团。区别是滤镜只在变形的那一会儿挂上，
 * 停住的时候整行没有任何滤镜，是浏览器原样画的字，不会发虚。
 */
export function LiquidTitle({ texts, className }: { texts: string[]; className?: string }) {
  const filterId = `liquid-${useId().replace(/:/g, "")}`;
  const boxRef = useRef<HTMLDivElement>(null);
  const aRef = useRef<HTMLSpanElement>(null);
  const bRef = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    const [box, a, b] = [boxRef.current, aRef.current, bRef.current];
    if (!box || !a || !b || texts.length < 2) return;
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    let index = 0;
    let phase: "hold" | "morph" = "hold";
    let elapsed = 0;
    let last = performance.now();
    let frame = 0;

    // 停住：只显示当前这句，去掉所有滤镜
    const rest = () => {
      box.style.filter = "";
      a.textContent = texts[index % texts.length];
      a.style.filter = "";
      a.style.opacity = "1";
      b.style.filter = "";
      b.style.opacity = "0";
    };
    // 变形到 t（0 到 1）：a 是要走的这句，b 是要来的下一句
    const morph = (t: number) => {
      const blur = (x: number) => (x <= 0 ? 100 : Math.min(8 / x - 8, 100));
      if (reduce) {
        a.style.opacity = String(1 - t);
        b.style.opacity = String(t);
        return;
      }
      b.style.filter = `blur(${blur(t)}px)`;
      b.style.opacity = String(Math.pow(t, 0.4));
      a.style.filter = `blur(${blur(1 - t)}px)`;
      a.style.opacity = String(Math.pow(1 - t, 0.4));
    };
    const startMorph = () => {
      a.textContent = texts[index % texts.length];
      b.textContent = texts[(index + 1) % texts.length];
      // 只在变形时挂上：卡透明度的硬边滤镜，加一点点模糊让粘连处圆一些
      if (!reduce) box.style.filter = `url(#${filterId}) blur(0.6px)`;
    };

    rest();
    const tick = (now: number) => {
      frame = requestAnimationFrame(tick);
      // 切到后台再回来时 dt 会很大：最多算一帧多一点，不跳句
      const dt = Math.min((now - last) / 1000, 0.1);
      last = now;
      elapsed += dt;
      if (phase === "hold") {
        if (elapsed < HOLD) return;
        phase = "morph";
        elapsed = 0;
        startMorph();
      }
      const t = Math.min(elapsed / MORPH, 1);
      morph(t);
      if (t >= 1) {
        index += 1;
        phase = "hold";
        elapsed = 0;
        rest();
      }
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [texts, filterId]);

  return (
    <div ref={boxRef} className={cn("relative mx-auto w-full text-center font-sans leading-none font-bold", className)}>
      {/* 第一句直接写在页面里：服务端渲染、脚本没跑起来时也有字 */}
      <span ref={aRef} className="absolute inset-x-0 top-0 m-auto inline-block w-full">{texts[0]}</span>
      <span ref={bRef} className="absolute inset-x-0 top-0 m-auto inline-block w-full" style={{ opacity: 0 }} />
      <svg className="absolute size-0" aria-hidden="true">
        <defs>
          <filter id={filterId}>
            <feColorMatrix in="SourceGraphic" type="matrix" values="1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 255 -140" />
          </filter>
        </defs>
      </svg>
    </div>
  );
}
