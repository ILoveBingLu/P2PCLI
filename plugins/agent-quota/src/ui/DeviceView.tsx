import { useCallback, useEffect, useRef, useState } from "react";
import { useDevice } from "@p2pcli/plugin-sdk/react";
import { Button, Card, CardContent, CardHeader, CardTitle, Separator } from "@p2pcli/plugin-ui";
import { RefreshCw } from "lucide-react";
import { collectDevice, type DeviceQuota } from "../collect.ts";
import { errorText } from "../errors.ts";
import { loadGuard } from "../store.ts";
import type { DeviceGuardState } from "../quota/guard.ts";
import { isDesktopPlatform } from "../quota/paths.ts";
import { DeviceSection, useNow } from "./DeviceSection.tsx";
import { HookPanel } from "./HookPanel.tsx";
import { Tier1Panel } from "./Tier1Panel.tsx";

/** 设备页标签：这台设备的额度，加上手动查、配钩子这些操作 */
export function DeviceView() {
  const device = useDevice();
  const [quota, setQuota] = useState<DeviceQuota | null>(null);
  const [guard, setGuard] = useState<DeviceGuardState | null>(null);
  const [loading, setLoading] = useState(false);
  const run = useRef(0);
  const now = useNow(15_000);

  const refresh = useCallback(async () => {
    if (!device) return;
    const id = ++run.current;
    setLoading(true);
    try {
      // 设备页可以用 exec 读超过 5 MB 的日志尾巴（每台设备第一次弹窗）
      const [q, g] = await Promise.all([collectDevice(device, { allowExec: true }), loadGuard(device.id)]);
      if (id !== run.current) return;
      setQuota(q);
      setGuard(g);
    } catch (e) {
      if (id === run.current) setQuota({ device, snapshots: [], error: errorText(e), notes: [], collectedAt: 0 });
    } finally {
      if (id === run.current) setLoading(false);
    }
    // 只在换设备时重建：context 每次推送都是新对象，按 id 比
  }, [device?.id]);

  useEffect(() => {
    // 换了设备就清掉上一台的结果
    setQuota(null);
    setGuard(null);
    void refresh();
  }, [refresh]);

  if (!device) return <p className="p-3 text-muted-foreground">这里没有选中的设备。</p>;
  if (!isDesktopPlatform(device.platform)) {
    return <p className="p-3 text-muted-foreground">这台设备不是电脑，没有 Claude Code、Codex 这些命令行工具。</p>;
  }
  const online = device.status !== "offline";

  return (
    <Card className="m-3">
      <CardHeader className="flex flex-row items-center justify-between gap-2">
        <CardTitle className="truncate">{device.name} 的 AI 额度</CardTitle>
        <Button variant="ghost" size="icon-sm" title="重新读取" aria-label="重新读取" disabled={loading} onPress={() => void refresh()}>
          <RefreshCw className={loading ? "animate-spin" : undefined} />
        </Button>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <DeviceSection
          quota={quota ?? { device, snapshots: [], error: null, notes: [], collectedAt: 0 }}
          now={now}
          loading={loading}
          header={false}
        />
        {online && (
          <>
            <Separator />
            <Tier1Panel device={device} guard={guard} now={now} onChanged={() => void refresh()} />
            <Separator />
            <HookPanel device={device} onDone={() => void refresh()} />
          </>
        )}
      </CardContent>
    </Card>
  );
}
