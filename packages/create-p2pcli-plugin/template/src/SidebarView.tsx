import { useCallback, useEffect, useState } from "react";
import { devices, storage, type Device } from "@p2pcli/plugin-sdk";
import {
  Alert,
  AlertDescription,
  Badge,
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@p2pcli/plugin-ui";
import { RefreshCw } from "lucide-react";
import { errorText } from "./errors";
import { StatusBadge } from "./StatusBadge";

/** storage 里的键：上次打开侧栏的时间（毫秒） */
const LAST_OPENED = "lastOpened";

/** 侧栏：列出所有设备和在线状态，顺便记住上次打开的时间 */
export function SidebarView() {
  const [list, setList] = useState<Device[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [lastOpened, setLastOpened] = useState<number | null>(null);

  const refresh = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      setList(await devices.list());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    // 先读上次的时间，再记下这次的；读到 null 表示第一次打开
    void (async () => {
      try {
        setLastOpened(await storage.get<number>(LAST_OPENED));
        await storage.set(LAST_OPENED, Date.now());
      } catch (e) {
        setError(errorText(e));
      }
    })();
  }, [refresh]);

  return (
    <Card className="m-3">
      <CardHeader className="flex flex-row items-center justify-between gap-2">
        <CardTitle>设备</CardTitle>
        <Button variant="ghost" size="icon-sm" aria-label="刷新" disabled={loading} onPress={() => void refresh()}>
          <RefreshCw className={loading ? "animate-spin" : undefined} />
        </Button>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        {list?.length === 0 && (
          <Empty>
            <EmptyHeader>
              <EmptyTitle>还没有设备</EmptyTitle>
              <EmptyDescription>在 P2PCLI 里连上一台设备，这里就会列出来。</EmptyDescription>
            </EmptyHeader>
          </Empty>
        )}
        {list && list.length > 0 && (
          <ul className="flex flex-col gap-2">
            {list.map((d) => (
              <li key={d.id} className="flex items-center justify-between gap-2">
                <span className="truncate">{d.name}</span>
                <span className="flex shrink-0 gap-1">
                  {d.local && <Badge variant="outline">本机</Badge>}
                  <StatusBadge status={d.status} />
                </span>
              </li>
            ))}
          </ul>
        )}
        <p className="text-xs text-muted-foreground">
          {lastOpened === null ? "第一次打开" : `上次打开：${new Date(lastOpened).toLocaleString("zh-CN")}`}
        </p>
      </CardContent>
    </Card>
  );
}
