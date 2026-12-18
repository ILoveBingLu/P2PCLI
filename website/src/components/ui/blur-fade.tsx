import type { CSSProperties, ReactNode } from "react"

import { cn } from "@/lib/utils"

/**
 * 淡入：从上面一点、带一点模糊落到原位。
 *
 * 官网改过：原来用 motion 在脚本里做，服务端渲染出来的 HTML 里这些块一开始都是透明的，
 * 要等脚本下载、跑完才淡入；国内访问脚本来得慢，首屏会空白好几秒。现在全用样式动画（site.css 的 .blur-fade）：
 * - 不带 inView：HTML 和样式一到就开始淡入，不等脚本；
 * - 带 inView：滚到眼前时淡入（浏览器支持滚动驱动动画时），不支持的浏览器直接显示，不会一直透明。
 */
export function BlurFade({
  children,
  className,
  delay = 0,
  duration = 0.4,
  inView = false,
}: {
  children: ReactNode
  className?: string
  delay?: number
  duration?: number
  inView?: boolean
}) {
  return (
    <div
      className={cn(inView ? "blur-fade-view" : "blur-fade", className)}
      style={{ "--bf-delay": `${0.04 + delay}s`, "--bf-duration": `${duration}s` } as CSSProperties}
    >
      {children}
    </div>
  )
}
