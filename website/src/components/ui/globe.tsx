"use client"

/**
 * Magic UI 的 Globe（magicui.design/docs/components/globe）改到 cobe 2 上：cobe 2 能画两点之间的弧线，
 * 但不再自己转圈，每一帧要自己调 globe.update()。拖动转地球照 Magic UI 的写法。
 * 官网加的：arcs 的弧线一遍遍画出来；看不见（滚走了、切到别的标签页）时停下；跟着浅色深色换颜色。
 */
import { useEffect, useRef } from "react"
import createGlobe, { type Arc, type COBEOptions, type Marker } from "cobe"
import { useMotionValue, useSpring } from "motion/react"

import { cn } from "@/lib/utils"

const MOVEMENT_DAMPING = 1400

/** 让某个经纬度正对着看的 phi、theta（cobe 的写法） */
export function anglesFor(lat: number, lng: number): [number, number] {
  return [Math.PI - ((lng * Math.PI) / 180 - Math.PI / 2), (lat * Math.PI) / 180]
}

type Colors = Pick<COBEOptions, "dark" | "baseColor" | "markerColor" | "glowColor" | "arcColor" | "mapBrightness" | "diffuse">

const LIGHT: Colors = {
  dark: 0,
  diffuse: 0.4,
  mapBrightness: 1.2,
  baseColor: [1, 1, 1],
  glowColor: [1, 1, 1],
  markerColor: [0.2, 0.75, 0.55],
  arcColor: [0.2, 0.75, 0.55],
}

const DARK: Colors = {
  dark: 1,
  diffuse: 1.2,
  mapBrightness: 5,
  baseColor: [0.35, 0.37, 0.42],
  glowColor: [0.15, 0.2, 0.25],
  markerColor: [0.2, 0.83, 0.6],
  arcColor: [0.2, 0.83, 0.6],
}

export function Globe({
  className,
  markers = [],
  arcs = [],
  focus = [30, 180],
  sway = 0.35,
  arcSeconds = 2.4,
}: {
  className?: string
  markers?: Marker[]
  arcs?: Arc[]
  /** 正对着看的经纬度，地球在它左右慢慢来回转 */
  focus?: [number, number]
  /** 来回转多大角度（弧度） */
  sway?: number
  /** 弧线画一遍用几秒 */
  arcSeconds?: number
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

    const globe = createGlobe(canvas, {
      width: width * 2,
      height: width * 2,
      devicePixelRatio: 2,
      phi: phi0,
      theta,
      mapSamples: 16000,
      markers,
      arcs,
      arcWidth: 0.8,
      arcHeight: 0.35,
      markerElevation: 0.01,
      ...(isDark() ? DARK : LIGHT),
    })

    // 换主题时换颜色
    const themeObserver = new MutationObserver(() => globe.update(isDark() ? DARK : LIGHT))
    themeObserver.observe(document.documentElement, { attributes: true, attributeFilter: ["class"] })
    const onResize = () => {
      width = canvas.offsetWidth
      globe.update({ width: width * 2, height: width * 2 })
    }
    window.addEventListener("resize", onResize)

    // 只在看得见时转
    let visible = true
    const io = new IntersectionObserver(([e]) => (visible = e.isIntersecting))
    io.observe(canvas)

    let frame = 0
    const start = performance.now()
    const tick = (now: number) => {
      frame = requestAnimationFrame(tick)
      if (!visible || document.hidden) return
      const t = (now - start) / 1000
      const phi = phi0 + (reduce ? 0 : Math.sin(t * 0.25) * sway) + rs.get()
      // 弧线从起点画到终点，停一会儿，再从头画
      const cycle = (t % (arcSeconds + 1.6)) / arcSeconds
      const progress = reduce ? 1 : Math.min(cycle, 1)
      globe.update({ phi, arcs: arcs.map((a) => ({ ...a, progress })) })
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
    // 标记和弧线只在建的时候读一次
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
