"use client"

/**
 * Magic UI 的 Globe（magicui.design/docs/components/globe）改到 cobe 2 上：cobe 2 能画两点之间的弧线，
 * 但不再自己转圈，每一帧要自己调 globe.update()。拖动转地球照 Magic UI 的写法。
 * 官网加的：一组连线，每条先画一道淡的轨迹，上面有一小段亮光沿着跑，各条错开；地球一直慢慢转；
 * 看不见（滚走了、切到别的标签页）时停下；跟着浅色深色换颜色；减少动态效果时不动、线画满。
 */
import { useEffect, useRef } from "react"
import createGlobe, { type Arc, type COBEOptions, type Marker } from "cobe"
import { useMotionValue, useSpring } from "motion/react"

import { cn } from "@/lib/utils"

const MOVEMENT_DAMPING = 1400

type Rgb = [number, number, number]

/** 一条连线：从哪到哪、什么颜色；phase 是亮光错开多少（0 到 1） */
export interface GlobeRoute {
  from: [number, number]
  to: [number, number]
  color: Rgb
  phase?: number
}

/** 让某个经纬度正对着看的 phi、theta（cobe 的写法） */
export function anglesFor(lat: number, lng: number): [number, number] {
  return [Math.PI - ((lng * Math.PI) / 180 - Math.PI / 2), (lat * Math.PI) / 180]
}

type Colors = Pick<COBEOptions, "dark" | "baseColor" | "markerColor" | "glowColor" | "mapBrightness" | "diffuse">

const LIGHT: Colors = {
  dark: 0,
  diffuse: 0.4,
  mapBrightness: 1.2,
  baseColor: [1, 1, 1],
  glowColor: [1, 1, 1],
  markerColor: [0.2, 0.75, 0.55],
}

const DARK: Colors = {
  dark: 1,
  diffuse: 1.2,
  mapBrightness: 5,
  baseColor: [0.35, 0.37, 0.42],
  glowColor: [0.15, 0.2, 0.25],
  markerColor: [0.2, 0.83, 0.6],
}

/** 淡的轨迹：深色下把颜色压暗，浅色下往白里调 */
function faint([r, g, b]: Rgb, dark: boolean): Rgb {
  return dark ? [r * 0.38, g * 0.38, b * 0.38] : [r * 0.35 + 0.65, g * 0.35 + 0.65, b * 0.35 + 0.65]
}

export function Globe({
  className,
  markers = [],
  routes = [],
  focus = [25, 140],
  speed = 0.06,
  pulseSeconds = 3.2,
}: {
  className?: string
  markers?: Marker[]
  routes?: GlobeRoute[]
  /** 一开始正对着看的经纬度 */
  focus?: [number, number]
  /** 每秒转多少（弧度） */
  speed?: number
  /** 亮光跑完一条线用几秒 */
  pulseSeconds?: number
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const pointerInteracting = useRef<number | null>(null)
  const r = useMotionValue(0)
  const rs = useSpring(r, { mass: 1, damping: 30, stiffness: 100 })

  useEffect(() => {
    const canvas = canvasRef.current
    if (!canvas) return
    const [phi0, theta] = anglesFor(focus[0], focus[1])
    const isDark = () => document.documentElement.classList.contains("dark")
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches
    let width = canvas.offsetWidth
    let dark = isDark()

    // 每条线两道：淡的完整轨迹，和沿着跑的亮光
    const arcsAt = (t: number): Arc[] =>
      routes.flatMap((route, i) => {
        const trail: Arc = { from: route.from, to: route.to, color: faint(route.color, dark), id: `t${i}` }
        if (reduce) return [{ ...trail, color: route.color }]
        const head = ((t / pulseSeconds + (route.phase ?? i / routes.length)) % 1) * 1.4
        const pulse: Arc = {
          from: route.from,
          to: route.to,
          color: route.color,
          id: `p${i}`,
          progress: [Math.max(0, head - 0.4), Math.min(1, head)],
        }
        return head > 0 && head - 0.4 < 1 ? [trail, pulse] : [trail]
      })

    const globe = createGlobe(canvas, {
      width: width * 2,
      height: width * 2,
      devicePixelRatio: 2,
      phi: phi0,
      theta,
      mapSamples: 16000,
      markers,
      arcs: arcsAt(0),
      arcWidth: 0.7,
      arcHeight: 0.3,
      markerElevation: 0.01,
      ...(dark ? DARK : LIGHT),
    })

    // 换主题时换颜色
    const themeObserver = new MutationObserver(() => {
      dark = isDark()
      globe.update(dark ? DARK : LIGHT)
    })
    themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] })
    const onResize = () => {
      width = canvas.offsetWidth
      globe.update({ width: width * 2, height: width * 2 })
    }
    window.addEventListener("resize", onResize)

    // 只在看得见时动
    let visible = true
    const io = new IntersectionObserver(([e]) => (visible = e.isIntersecting))
    io.observe(canvas)

    let frame = 0
    let last = performance.now()
    let t = 0
    const tick = (now: number) => {
      frame = requestAnimationFrame(tick)
      const dt = Math.min((now - last) / 1000, 0.1)
      last = now
      if (!visible || document.hidden) return
      if (!reduce) t += dt
      globe.update({ phi: phi0 + t * speed + rs.get(), arcs: arcsAt(t) })
    }
    frame = requestAnimationFrame(tick)
    requestAnimationFrame(() => (canvas.style.opacity = "1"))

    return () => {
      cancelAnimationFrame(frame)
      io.disconnect()
      themeObserver.disconnect()
      window.removeEventListener("resize", onResize)
      globe.destroy()
    }
    // 标记和连线只在建的时候读一次
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [rs])

  return (
    <div className={cn("relative mx-auto aspect-square w-full max-w-150", className)}>
      <canvas
        className="size-full cursor-grab opacity-0 transition-opacity duration-700 contain-[layout_paint_size]"
        ref={canvasRef}
        onPointerDown={(e) => {
          pointerInteracting.current = e.clientX
          e.currentTarget.style.cursor = "grabbing"
        }}
        onPointerUp={(e) => {
          pointerInteracting.current = null
          e.currentTarget.style.cursor = "grab"
        }}
        onPointerOut={() => (pointerInteracting.current = null)}
        onMouseMove={(e) => {
          if (pointerInteracting.current === null) return
          r.set(r.get() + (e.clientX - pointerInteracting.current) / MOVEMENT_DAMPING)
          pointerInteracting.current = e.clientX
        }}
        onTouchMove={(e) => {
          if (pointerInteracting.current === null || !e.touches[0]) return
          r.set(r.get() + (e.touches[0].clientX - pointerInteracting.current) / MOVEMENT_DAMPING)
          pointerInteracting.current = e.touches[0].clientX
        }}
      />
    </div>
  )
}
