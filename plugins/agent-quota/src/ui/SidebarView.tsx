import { useCallback, useEffect, useRef, useState } from "react";
import { devices, type Device } from "@p2pcli/plugin-sdk";
import {
  Alert,
  AlertDescription,
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
  Separator,
} from "@p2pcli/plugin-ui";
import { RefreshCw } from "lucide-react";
import { collectDevice, type DeviceQuota } from "../collect.ts";
import { errorText } from "../errors.ts";
import { isDesktopPlatform } from "../quota/paths.ts";
import { DeviceSection, useNow } from "./DeviceSection.tsx";

/**
 * 侧栏：所有电脑（本机 + 别的设备）上各个 AI 工具的额度。
 * 只被动读文件、拼上存着的探针结果，不跑官方 CLI，也不弹运行命令的确认框。
 */
export function SidebarView() {
  const [list, setList] = useState<Device[] | null>(null);
  const [quotas, setQuotas] = useState<Record<string, DeviceQuota>>({});
  const [loadingIds, setLoadingIds] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const run = useRef(0);
  const now = useNow();

  const refresh = useCallback(async () => {
    const id = ++run.current;
    setRefreshing(true);
    setError(null);
    try {
      const all = (await devices.list()).filter((d) => isDesktopPlatform(d.platform));
      if (id !== run.current) return;
      setList(all);
      setLoadingIds(new Set(all.map((d) => d.id)));
      // 每台设备各读各的，一台慢或者离线不拖别的
      await Promise.all(all.map(async (d) => {
        const q = await collectDevice(d, { allowExec: false });
        if (id !== run.current) return;
        setQuotas((prev) => ({ ...prev, [d.id]: q }));
        setLoadingIds((prev) => {
          const next = new Set(prev);
          next.delete(d.id);
          return next;
        });
      }));
    } catch (e) {
      if (id === run.current) setError(errorText(e));
    } finally {
      if (id === run.current) setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  return (
    <Card className="m-3">
      <CardHeader className="flex flex-row items-center justify-between gap-2">
        <CardTitle>AI 额度总览</CardTitle>
        <Button variant="ghost" size="icon-sm" title="重新读取" aria-label="重新读取" disabled={refreshing} onPress={() => void refresh()}>
          <RefreshCw className={refreshing ? "animate-spin" : undefined} />
        </Button>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <p className="text-xs text-muted-foreground">
          只读各工具自己留在电脑上的状态文件，不联网、不读登录凭据。要用官方 CLI 查最新额度、配置 Claude 钩子，到设备页的“AI 额度总览”标签。
        </p>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        {list?.length === 0 && (
          <Empty>
            <EmptyHeader>
              <EmptyTitle>没有电脑</EmptyTitle>
              <EmptyDescription>在 P2PCLI 里连上一台电脑，这里就会列出它上面的 AI 工具额度。</EmptyDescription>
            </EmptyHeader>
          </Empty>
        )}
        {list?.map((d, i) => (
          <div key={d.id} className="flex flex-col gap-4">
            {i > 0 && <Separator />}
            <DeviceSection
              quota={quotas[d.id] ?? { device: d, snapshots: [], error: null, notes: [], collectedAt: 0 }}
              now={now}
              loading={loadingIds.has(d.id)}
            />
          </div>
        ))}
      </CardContent>
    </Card>
  );
}
