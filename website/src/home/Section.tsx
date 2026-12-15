import type { ReactNode } from "react";
import { BlurFade } from "@/components/ui/blur-fade";
import { cn } from "@/lib/utils";

/** 每一段的标题：小字标签、大标题、一段说明；滚到了淡入 */
export function SectionHead({
  kicker,
  title,
  sub,
  center = true,
  className,
}: {
  kicker: ReactNode;
  title: ReactNode;
  sub?: ReactNode;
  center?: boolean;
  className?: string;
}) {
  return (
    <BlurFade inView className={cn("flex flex-col items-start gap-4", center && "items-center text-center", className)}>
      <span className="inline-flex items-center gap-2 rounded-full border border-border bg-card px-3 py-1 text-xs font-medium text-muted-foreground shadow-xs">
        <span className="size-1.5 rounded-full bg-brand" />
        {kicker}
      </span>
      <h2 className="max-w-3xl text-balance text-3xl font-semibold tracking-tight sm:text-5xl">{title}</h2>
      {sub && <p className={cn("max-w-2xl text-pretty text-base text-muted-foreground sm:text-lg", center && "mx-auto")}>{sub}</p>}
    </BlurFade>
  );
}

export function Section({ id, children, className }: { id: string; children: ReactNode; className?: string }) {
  return (
    <section id={id} className={cn("relative py-24 sm:py-32", className)}>
      <div className="wrap">{children}</div>
    </section>
  );
}
