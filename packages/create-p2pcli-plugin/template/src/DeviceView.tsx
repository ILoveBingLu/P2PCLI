import { useState } from "react";
import { devices, type Device } from "@p2pcli/plugin-sdk";
import { useDevice } from "@p2pcli/plugin-sdk/react";
import {
  Alert,
  AlertDescription,
  Badge,
  Button,
  Card,
  CardContent,
  CardHeader,
  CardTitle,
} from "@p2pcli/plugin-ui";
import { errorText } from "./errors";
import { StatusBadge } from "./StatusBadge";

/** 设备详情页的标签：显示当前这台设备，可以重新查一次在线状态 */
export function DeviceView() {
  // 挂在设备详情页时就是那台设备
  const device = useDevice();
  const [fresh, setFresh] = useState<Device | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);

  if (!device) return <p className="p-3 text-muted-foreground">这里没有选中的设备。</p>;
  // 换了设备就不用之前查到的结果
  const shown = fresh && fresh.id === device.id ? fresh : device;

  async function recheck(id: string) {
    setLoading(true);
    setError(null);
    try {
      // 设备只认 id，不要按名字找
      const found = (await devices.list()).find((d) => d.id === id);
      if (found) setFresh(found);
      else setError("这台设备已经不在设备列表里了。");
    } catch (e) {
      setError(errorText(e));
    } finally {
      setLoading(false);
    }
  }

  return (
    <Card className="m-3">
      <CardHeader className="flex flex-row items-center justify-between gap-2">
        <CardTitle className="truncate">{shown.name}</CardTitle>
        <span className="flex shrink-0 gap-1">
          {shown.local && <Badge variant="outline">本机</Badge>}
          <StatusBadge status={shown.status} />
        </span>
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
          <dt className="text-muted-foreground">系统</dt>
          <dd>{shown.platform || "不知道"}</dd>
          <dt className="text-muted-foreground">设备码</dt>
          <dd>{shown.code ?? "没有"}</dd>
        </dl>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{error}</AlertDescription>
          </Alert>
        )}
        <Button variant="outline" size="sm" disabled={loading} onPress={() => void recheck(device.id)}>
          {loading ? "正在查…" : "重新查在线状态"}
        </Button>
      </CardContent>
    </Card>
  );
}
