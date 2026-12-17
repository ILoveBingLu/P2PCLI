import { Button, Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@p2pcli/plugin-ui";
import type { ImportPlan } from "../sync/service.ts";
import { countsText, fmtExported, platformLabel } from "./format";

interface Props {
  plan: ImportPlan | null;
  busy: boolean;
  onImport(plan: ImportPlan): void;
  onClose(): void;
}

/** 从其他设备同步之前，先给用户看看每台设备带来多少新东西 */
export function PreviewDialog({ plan, busy, onImport, onClose }: Props) {
  const nothing = !plan || plan.freshTotal === 0;
  return (
    <Dialog open={plan !== null} onOpenChange={(open) => !open && !busy && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>从其他设备同步</DialogTitle>
        </DialogHeader>
        <DialogDescription>
          {!plan || plan.sources.length === 0
            ? "远端还没有其他设备的备份。先在别的电脑上点“上传本机”。"
            : nothing
              ? "其他设备上的内容本机都有了，不用导入。"
              : "下面是本机还没有的内容（估计数）。导入只加不改，本机已有的不会动。点“导入”后 P2PCLI 会再弹窗确认一次。"}
        </DialogDescription>
        {plan && plan.sources.length > 0 && (
          <ul className="flex flex-col gap-2 text-sm">
            {plan.sources.map((s) => (
              <li key={s.id} className="rounded-lg border border-border px-3 py-2">
                <div className="flex items-baseline justify-between gap-2">
                  <span className="truncate font-medium">{s.name || "未命名设备"}</span>
                  <span className="shrink-0 text-xs text-muted-foreground">{platformLabel(s.platform)}</span>
                </div>
                <div className="text-xs text-muted-foreground">上传于 {fmtExported(s.exportedAt)}</div>
                <div className="text-xs">新的：{countsText(s.fresh, "没有")}</div>
              </li>
            ))}
          </ul>
        )}
        {plan && !nothing && <p className="text-sm font-medium">合计新的：{countsText(plan.fresh)}</p>}
        <DialogFooter>
          <Button variant="ghost" onPress={onClose} disabled={busy}>
            {nothing ? "关闭" : "取消"}
          </Button>
          {plan && !nothing && (
            <Button onPress={() => onImport(plan)} disabled={busy}>
              {busy ? "等你确认…" : "导入"}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
