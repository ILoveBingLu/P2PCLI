import { useEffect, useState } from "react";
import { Alert, AlertDescription, Badge, Button } from "@p2pcli/plugin-ui";
import type { DeviceQuota } from "../collect.ts";
import { nowSecs } from "../quota/types.ts";
import { compareSnapshots, isMeaningful, snapshotKey } from "../quota/view.ts";
import { QuotaCard } from "./QuotaCard.tsx";

/** 每 30 秒换一次“现在”，倒计时和新鲜度跟着走（只在界面开着时） */
export function useNow(intervalMs = 30_000): number {
  const [now, setNow] = useState(nowSecs);
  useEffect(() => {
    const t = setInterval(() => setNow(nowSecs()), intervalMs);
    return () => clearInterval(t);
  }, [intervalMs]);
  return now;
}

const PLATFORM: Record<string, string> = { macos: "macOS", windows: "Windows", linux: "Linux" };

/** 一台设备的全部卡片：有数据的在前，没数据的收起来 */
export function DeviceSection({ quota, now, loading, header = true }: { quota: DeviceQuota; now: number; loading?: boolean; header?: boolean }) {
  const [showAll, setShowAll] = useState(false);
  const sorted = [...quota.snapshots].sort((a, b) => compareSnapshots(a, b, now));
  const main = sorted.filter((s) => isMeaningful(s, now));
  const rest = sorted.filter((s) => !isMeaningful(s, now));
  const d = quota.device;

  return (
    <section className="flex flex-col gap-2">
      {header && (
        <div className="flex items-center justify-between gap-2">
          <span className="truncate font-medium">{d.name}</span>
          <span className="flex shrink-0 gap-1">
            {d.local && <Badge variant="outline">本机</Badge>}
            {PLATFORM[d.platform] && <Badge variant="outline">{PLATFORM[d.platform]}</Badge>}
            {d.status === "offline" && <Badge variant="secondary">离线</Badge>}
            {loading && <Badge variant="secondary">读取中…</Badge>}
          </span>
        </div>
      )}
      {quota.error && (
        <Alert variant={d.status === "offline" ? "default" : "warning"}>
          <AlertDescription>{quota.error}</AlertDescription>
        </Alert>
      )}
      {quota.notes.map((n) => (
        <p key={n} className="text-xs text-muted-foreground">{n}</p>
      ))}
      {main.length === 0 && !quota.error && !loading && (
        <p className="text-xs text-muted-foreground">这台设备上还没有读到任何 AI 工具的额度。</p>
      )}
      <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
        {main.map((s) => <QuotaCard key={snapshotKey(s)} snapshot={s} now={now} />)}
        {showAll && rest.map((s) => <QuotaCard key={snapshotKey(s)} snapshot={s} now={now} />)}
      </div>
      {rest.length > 0 && (
        <Button variant="ghost" size="sm" className="self-start" onPress={() => setShowAll((v) => !v)}>
          {showAll ? "收起没数据的工具" : `还有 ${rest.length} 个工具没数据（${rest.map((s) => s.agent_name).join("、")}）`}
        </Button>
      )}
    </section>
  );
}
