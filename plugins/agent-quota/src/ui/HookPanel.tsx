import { useState } from "react";
import type { Device } from "@p2pcli/plugin-sdk";
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@p2pcli/plugin-ui";
import { errorText } from "../errors.ts";
import { applyHook, prepareHook } from "../hook-install.ts";
import type { HookPlan } from "../quota/hook.ts";

function Code({ children }: { children: string }) {
  return <pre className="max-h-40 overflow-auto whitespace-pre-wrap break-all rounded-md bg-muted p-2 font-mono text-[11px]">{children}</pre>;
}

/** 要改的东西逐条列出来，确认前给用户看 */
function PlanDetails({ plan }: { plan: HookPlan }) {
  return (
    <div className="flex flex-col gap-3 text-xs">
      <div>
        <div className="font-medium">1. 写钩子脚本（新建或覆盖插件自己的脚本）</div>
        <div className="text-muted-foreground break-all">{plan.scriptPath}</div>
      </div>
      {plan.prevCmdText !== null && (
        <div>
          <div className="font-medium">2. 记下你原来的 statusLine 命令，钩子跑完会照样调用它（串联，不丢）</div>
          <div className="text-muted-foreground break-all">{plan.prevCmdPath}</div>
          <Code>{plan.prevCmdText}</Code>
        </div>
      )}
      {plan.writeBackup && (
        <div>
          <div className="font-medium">备份原来的 settings.json（已有备份就不再备份）</div>
          <div className="text-muted-foreground break-all">{plan.backupPath}</div>
        </div>
      )}
      <div>
        <div className="font-medium">
          {plan.settingsUnchanged
            ? "settings.json 已经是这条命令，不用改"
            : plan.settingsOldText === null
              ? "新建 settings.json"
              : "改 settings.json 里的 statusLine（其他设置原样保留）"}
        </div>
        <div className="text-muted-foreground break-all">{plan.settingsPath}</div>
        {!plan.settingsUnchanged && (
          <>
            <div className="mt-1 text-muted-foreground">原来：</div>
            <Code>{plan.existingCommand ?? "（没有 statusLine）"}</Code>
            <div className="mt-1 text-muted-foreground">改成：</div>
            <Code>{plan.newCommand}</Code>
          </>
        )}
      </div>
      <p className="text-muted-foreground">
        之后 Claude Code 每次刷新状态栏，钩子会把额度信息写进 {plan.outputPath}，插件只读这个文件。不联网，不碰登录凭据。
        第一次写文件时 P2PCLI 会弹窗问你是否允许。
      </p>
    </div>
  );
}

/** 设备页：一键配置 Claude Code 的 statusLine 钩子（照 canary 的 p2pcli quota setup claude） */
export function HookPanel({ device, onDone }: { device: Device; onDone: () => void }) {
  const [plan, setPlan] = useState<HookPlan | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);

  async function prepare() {
    setBusy(true);
    setError(null);
    setDone(null);
    try {
      const r = await prepareHook(device);
      if (r.ok) setPlan(r.plan);
      else setError(r.error);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  async function apply(approved: HookPlan) {
    setBusy(true);
    setError(null);
    try {
      const r = await applyHook(device, approved);
      if (r.ok) {
        setPlan(null);
        setDone(r.plan.chainedExisting
          ? "配好了，原来的状态栏命令也照样会跑。用一次 Claude Code 后刷新这里就能看到额度。"
          : "配好了。用一次 Claude Code 后刷新这里就能看到额度。");
        onDone();
      } else if (r.changed) {
        // 文件刚被改过：换成新计划让用户重看
        setPlan(r.changed);
        setError(r.error);
      } else {
        setPlan(null);
        setError(r.error);
      }
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="flex flex-col gap-2">
      <h3 className="font-medium">Claude Code 额度</h3>
      <p className="text-xs text-muted-foreground">
        Claude Code 只把额度交给状态栏（statusLine）命令。配一个钩子把它记到本机文件，插件就能读到。改之前会先给你看要改哪些文件。
      </p>
      <Button size="sm" variant="outline" className="self-start" disabled={busy} onPress={() => void prepare()}>
        {busy && !plan ? "正在检查…" : "配置 Claude 状态栏钩子"}
      </Button>
      {done && <p className="text-xs">{done}</p>}
      {error && !plan && (
        <Alert variant="destructive">
          <AlertDescription>{error}</AlertDescription>
        </Alert>
      )}

      <Dialog open={plan !== null} onOpenChange={(open) => { if (!open && !busy) setPlan(null); }}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{plan?.alreadyConfigured ? "钩子已经装过，再装一遍" : "配置 Claude 状态栏钩子"}</DialogTitle>
          </DialogHeader>
          <DialogDescription>在「{device.name}」上会做下面这些修改：</DialogDescription>
          {plan && <PlanDetails plan={plan} />}
          {error && plan && (
            <Alert variant="warning">
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          <DialogFooter>
            <Button variant="ghost" disabled={busy} onPress={() => setPlan(null)}>取消</Button>
            <Button disabled={busy || !plan} onPress={() => plan && void apply(plan)}>
              {busy ? "正在写…" : "确认修改"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </section>
  );
}
