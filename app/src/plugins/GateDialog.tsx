import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ShieldAlert } from "lucide-react";
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";
import { toast } from "@/components/ui/toast";
import { t } from "@/i18n";
import { permissionLabel, pluginApi, type GateRequest } from "./api";

/** 后端两分钟没等到回答就当拒绝，这边到点也把弹窗收掉 */
const GATE_TIMEOUT_MS = 120_000;

/**
 * 插件要做要确认的事（跑命令、写文件、截屏、第一次读本机文件、导入备份）时弹的确认框。
 * 后端发 plugin-gate 事件，这里排队一个一个问，回答走 plugin_gate_answer。整个窗口挂一个
 */
export function GateDialog() {
  const [queue, setQueue] = useState<GateRequest[]>([]);

  useEffect(() => {
    const unsub = listen<GateRequest>("plugin-gate", (e) => {
      const req = e.payload;
      setQueue((q) => (q.some((r) => r.requestId === req.requestId) ? q : [...q, req]));
      window.setTimeout(() => {
        setQueue((q) => q.filter((r) => r.requestId !== req.requestId));
      }, GATE_TIMEOUT_MS);
    });
    // 后端不再等这个回答了（超时、调用被取消）：收掉对应的窗
    const unsubClosed = listen<{ requestId: string }>("plugin-gate-closed", (e) => {
      setQueue((q) => q.filter((r) => r.requestId !== e.payload.requestId));
    });
    return () => {
      void unsub.then((fn) => fn());
      void unsubClosed.then((fn) => fn());
    };
  }, []);

  const current = queue[0] ?? null;
  if (!current) return null;

  const answer = (allow: boolean) => {
    setQueue((q) => q.filter((r) => r.requestId !== current.requestId));
    void pluginApi.gateAnswer(current.requestId, allow).catch((e) => toast.error(String(e)));
  };

  return (
    <AlertDialog open>
      <AlertDialogContent key={current.requestId}>
        <AlertDialogHeader>
          <AlertDialogTitle className="flex items-center gap-2">
            <ShieldAlert className="size-4 shrink-0 text-amber-500" aria-hidden="true" />
            {t("插件「{{name}}」请求{{action}}", { name: current.plugin.name, action: permissionLabel(current.permission) })}
          </AlertDialogTitle>
          {/* 名字是插件自己写的，可能冒充别的插件或主程序；标识装的时候查过、不会重复，一直显示 */}
          <p className="text-xs text-muted-foreground">
            {t("插件标识")} <code className="break-all font-mono text-[11px]">{current.plugin.id}</code>
          </p>
          <AlertDialogDescription>
            {current.device
              ? t("设备：{{device}}", { device: current.device.name })
              : t("请确认是否允许这次操作。")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <pre className="max-h-48 overflow-auto whitespace-pre-wrap break-all rounded-md border border-border bg-muted-surface/50 p-3 font-mono text-xs">
          {current.detail}
        </pre>
        {queue.length > 1 && (
          <p className="text-xs text-muted-foreground">{t("后面还有 {{count}} 个请求", { count: queue.length - 1 })}</p>
        )}
        {current.policy === "first_use_per_device" && (
          <p className="text-xs leading-relaxed text-muted-foreground">
            {t("允许后，这个插件以后对这台设备做同类操作不再问你")}
          </p>
        )}
        <AlertDialogFooter>
          <Button type="button" variant="outline" onPress={() => answer(false)}>
            {t("拒绝")}
          </Button>
          <Button type="button" onPress={() => answer(true)}>
            {t("允许")}
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
