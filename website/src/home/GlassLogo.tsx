import { useEffect, useRef } from "react";

/** 首屏右边的玻璃图标（照 app/src/components/GlassLogo.tsx）：鼠标在首屏里移动时朝鼠标倾斜、各层错开浮起 */

// 从下往上：尖括号、下划线、光芒、指针。depth 是倾斜到底时错开多少（占边长的百分比）
const LAYERS = [
  {
    name: "chevron", top: "#86efc4", base: "#34d399", depth: 2.5,
    shape: '<g fill="none" stroke-width="84" stroke-linecap="round"><line x1="196" y1="420" x2="356" y2="565"/><line x1="356" y1="565" x2="196" y2="710"/></g>',
  },
  {
    name: "cursor", top: "#ffffff", base: "#c9ced6", depth: 4,
    shape: '<rect x="424" y="668" width="316" height="84" rx="42" stroke="none"/>',
  },
  {
    name: "rays", top: "#a9cdfd", base: "#60a5fa", depth: 6,
    shape: '<g fill="none" stroke-width="60" stroke-linecap="round"><path d="M698 290.4 650 336"/><path d="M484.4 384 414.8 364.8"/><path d="M506 480 460.4 528"/><path d="M534.8 244.8 554 314.4"/></g>',
  },
  {
    name: "pointer", top: "#a9cdfd", base: "#60a5fa", depth: 7.5,
    shape: '<path stroke-width="60" stroke-linejoin="round" d="M578.89 424.56A11.95 11.95 0 0 1 594.56 408.89L858.56 516.89A12 12 0 0 1 856.78 539.66L752.41 564.65A24 24 0 0 0 734.65 582.38L709.69 686.78A12 12 0 0 1 686.89 688.56Z"/>',
  },
];

/** 每层一张 SVG：投影、渐变主体、左上高光、右下暗边（用 mask 错开同一个形状做出来） */
function layersHtml() {
  const box = 'maskUnits="userSpaceOnUse" x="0" y="0" width="1024" height="1024"';
  let html = '<div class="glass-logo-stack">';
  for (const l of LAYERS) {
    const id = "gl-" + l.name;
    const use = (attrs: string) => `<use href="#${id}" ${attrs}/>`;
    html +=
      `<svg viewBox="141 103 760 760" class="glass-logo-layer" style="--d:${l.depth}">` +
      "<defs>" +
      `<g id="${id}">${l.shape}</g>` +
      `<linearGradient id="${id}-fill" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="${l.top}"/><stop offset="1" stop-color="${l.base}"/></linearGradient>` +
      `<filter id="${id}-blur" filterUnits="userSpaceOnUse" x="0" y="0" width="1024" height="1024"><feGaussianBlur stdDeviation="16"/></filter>` +
      `<mask id="${id}-hi" ${box}>` + use('fill="#fff" stroke="#fff"') + use('fill="#000" stroke="#000" transform="translate(10 13)"') + "</mask>" +
      `<mask id="${id}-lo" ${box}>` + use('fill="#fff" stroke="#fff"') + use('fill="#000" stroke="#000" transform="translate(-7 -9)"') + "</mask>" +
      "</defs>" +
      '<g class="glass-logo-shadow">' + use(`fill="#000" stroke="#000" filter="url(#${id}-blur)"`) + "</g>" +
      use(`fill="url(#${id}-fill)" stroke="url(#${id}-fill)" class="glass-logo-body"`) +
      use(`fill="#fff" stroke="#fff" mask="url(#${id}-hi)" class="glass-logo-hi"`) +
      use(`fill="#fff" stroke="#fff" mask="url(#${id}-lo)" class="glass-logo-lo"`) +
      "</svg>";
  }
  return html + "</div>";
}

export function GlassLogo({ heroId }: { heroId: string }) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const host = ref.current;
    const hero = document.getElementById(heroId);
    if (!host || !hero || window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;

    // 跟随鼠标的弹簧：临界阻尼不回弹，0.35 秒左右跟上
    const OMEGA = (2 * Math.PI) / 0.35;
    const S = { x: { p: 0, v: 0, to: 0 }, y: { p: 0, v: 0, to: 0 }, lift: { p: 0, v: 0, to: 0 } };
    let frame = 0;
    let last = 0;
    const tick = (now: number) => {
      const dt = Math.min((now - last) / 1000, 1 / 30);
      last = now;
      let moving = false;
      for (const s of [S.x, S.y, S.lift]) {
        s.v += (OMEGA * OMEGA * (s.to - s.p) - 2 * OMEGA * s.v) * dt;
        s.p += s.v * dt;
        if (Math.abs(s.to - s.p) < 1e-3 && Math.abs(s.v) < 1e-3) {
          s.p = s.to;
          s.v = 0;
        } else moving = true;
      }
      host.style.setProperty("--gx", S.x.p.toFixed(4));
      host.style.setProperty("--gy", S.y.p.toFixed(4));
      host.style.setProperty("--gl", S.lift.p.toFixed(4));
      frame = moving ? requestAnimationFrame(tick) : 0;
    };
    const aim = (x: number, y: number, lift: number) => {
      S.x.to = x;
      S.y.to = y;
      S.lift.to = lift;
      if (!frame) {
        last = performance.now();
        frame = requestAnimationFrame(tick);
      }
    };
    const clamp = (v: number) => Math.max(-1, Math.min(1, v));

    // 图标很大，跟着整个首屏里的鼠标走：鼠标在图标上时完全浮起，在首屏别处时浮起一半
    const onMove = (e: PointerEvent) => {
      if (e.pointerType !== "mouse") return;
      const r = host.getBoundingClientRect();
      const cx = r.left + r.width / 2;
      const cy = r.top + r.height / 2;
      const inside = e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom;
      aim(clamp((e.clientX - cx) / (r.width * 0.6)), clamp((e.clientY - cy) / (r.height * 0.6)), inside ? 1 : 0.4);
    };
    const onLeave = () => aim(0, 0, 0);
    hero.addEventListener("pointermove", onMove);
    hero.addEventListener("pointerleave", onLeave);

    // 没有鼠标的设备（触屏）：慢慢自己晃
    let wobble: ReturnType<typeof setInterval> | null = null;
    if (window.matchMedia("(hover: none)").matches) {
      let t = 0;
      wobble = setInterval(() => {
        t += 1;
        aim(Math.sin(t * 0.9) * 0.45, Math.cos(t * 0.7) * 0.35, 0.5);
      }, 1800);
    }
    return () => {
      hero.removeEventListener("pointermove", onMove);
      hero.removeEventListener("pointerleave", onLeave);
      if (wobble) clearInterval(wobble);
      if (frame) cancelAnimationFrame(frame);
    };
  }, [heroId]);
  return <div className="glass-logo" id="glass-logo" ref={ref} dangerouslySetInnerHTML={{ __html: layersHtml() }} />;
}
