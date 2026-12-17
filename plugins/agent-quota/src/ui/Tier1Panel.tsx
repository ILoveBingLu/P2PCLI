import { useState } from "react";
import type { Device } from "@p2pcli/plugin-sdk";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  Badge,
  Button,
} from "@p2pcli/plugin-ui";
import { errorText } from "../errors.ts";
import { resetBreaker, runTier1Probe, setProviderEnabled, type ProbeRunResult } from "../probe-run.ts";
import { evaluateTier1Gate, MIN_TIER1_COOLDOWN_SECS, type DeviceGuardState, type Tier1GateDecision } from "../quota/guard.ts";
import { displayNameForKind, nowSecs, type Tier1Provider, TIER1_PROVIDERS } from "../quota/types.ts";
import { formatDuration } from "../quota/view.ts";

const COMMAND: Record<Tier1Provider, string> = {
  antigravity: "agy usage --json",
  codex: "codex app-server（只发一条 account/rateLimits/read）",
};

function gateText(g: Tier1GateDecision, now: number): string {
  switch (g.kind) {
    case "allowed":
      return "可以查";
    case "not_authorized":
      return "还没授权";
    case "breaker_403":
      return "403 熔断中，要手动解除";
    case "breaker_429":
      return `限流退避中，${formatDuration(g.retry_after - now)}后可查`;
    case "cooldown":
      return `冷却中，${formatDuration(g.cooldown_until - now)}后可查`;
  }
}

function resultText(r: ProbeRunResult, now: number): string {
  if (r.kind === "busy") return "另一个窗口刚刚开始查了，这次没跑。";
  if (r.kind === "skipped") return `没有跑：${gateText(r.gate, now)}。`;
  const o = r.outcome;
  switch (o.kind) {
    case "ok":
      return `查到了 ${o.windows.length} 个额度窗口。`;
    case "tripped403":
      return "官方服务返回了 403 / 违反条款，已经停止这个工具的一切查询。确认账号没问题后可以手动解除。";
    case "rate_limited429":
      return "被官方服务限流（429），按 1 小时 → 6 小时 → 24 小时退避，期间不会再查。";
    case "login_required":
      return "官方 CLI 没登录。先在那台电脑的终端里登录，然后可以马上再查。";
    case "not_found":
      return "那台电脑上没找到这个命令。装好后可以马上再查。";
    case "unsupported_platform":
      return "这台设备的系统不支持。";
    case "timed_out":
      return "30 秒内没返回结果，1 分钟后可以再试。";
    case "error":
      return `没查到（${o.reason_code}），1 分钟后可以再试。`;
  }
}

/** 设备页：用官方 CLI 手动查额度（Tier-1），带授权、冷却和熔断 */
export function Tier1Panel({ device, guard, now, onChanged }: {
  device: Device;
  guard: DeviceGuardState | null;
  now: number;
  onChanged: () => void;
}) {
  const [busy, setBusy] = useState<Tier1Provider | null>(null);
  const [message, setMessage] = useState<Record<string, string>>({});
  const [confirm, setConfirm] = useState<Tier1Provider | null>(null);

  async function act(provider: Tier1Provider, fn: () => Promise<string | null>) {
    setBusy(provider);
    setMessage((m) => ({ ...m, [provider]: "" }));
    try {
      const text = await fn();
      if (text) setMessage((m) => ({ ...m, [provider]: text }));
    } catch (e) {
      setMessage((m) => ({ ...m, [provider]: errorText(e) }));
    } finally {
      setBusy(null);
      onChanged();
    }
  }

  const probe = (provider: Tier1Provider) =>
    act(provider, async () => resultText(await runTier1Probe(device, provider), nowSecs()));

  return (
    <section className="flex flex-col gap-3">
      <div className="flex flex-col gap-1">
        <h3 className="font-medium">用官方 CLI 查最新额度</h3>
        <p className="text-xs text-muted-foreground">
          只在你点按钮时跑一次官方命令，每个工具至少隔 {MIN_TIER1_COOLDOWN_SECS / 60} 分钟；遇到 429 自动退避，遇到 403 立刻停下，从不自动重试。
          第一次会弹窗问你是否允许插件在这台设备上运行命令。
        </p>
      </div>
      {TIER1_PROVIDERS.map((provider) => {
        const st = guard?.providers[provider];
        const gate = st ? evaluateTier1Gate(st, now) : null;
        const running = busy === provider;
        return (
          <div key={provider} className="flex flex-col gap-2 rounded-lg border border-border p-3">
            <div className="flex items-center justify-between gap-2">
              <span className="font-medium">{displayNameForKind(provider)}</span>
              {gate && (
                <Badge variant={gate.kind === "allowed" ? "success" : gate.kind === "breaker_403" ? "destructive" : "secondary"}>
                  {gateText(gate, now)}
                </Badge>
              )}
            </div>
            <p className="text-xs text-muted-foreground">命令：{COMMAND[provider]}</p>
            <div className="flex flex-wrap gap-2">
              {gate?.kind === "not_authorized" && (
                <Button size="sm" disabled={running || busy !== null} onPress={() => setConfirm(provider)}>
                  授权并查一次
                </Button>
              )}
              {gate && gate.kind !== "not_authorized" && gate.kind !== "breaker_403" && (
                <Button size="sm" disabled={gate.kind !== "allowed" || busy !== null} onPress={() => void probe(provider)}>
                  {running ? "正在查…" : "查一次"}
                </Button>
              )}
              {gate?.kind === "breaker_403" && (
                <Button size="sm" variant="destructive" disabled={busy !== null} onPress={() => void act(provider, async () => {
                  await resetBreaker(device.id, provider);
                  return "已解除熔断。";
                })}>
                  解除熔断
                </Button>
              )}
              {st?.enabled && (
                <Button size="sm" variant="ghost" disabled={busy !== null} onPress={() => void act(provider, async () => {
                  await setProviderEnabled(device.id, provider, false);
                  return "已撤销授权，之后不会再跑这个命令。";
                })}>
                  撤销授权
                </Button>
              )}
            </div>
            {message[provider] && <p className="text-xs">{message[provider]}</p>}
          </div>
        );
      })}

      <AlertDialog open={confirm !== null}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>授权用官方 CLI 查 {confirm ? displayNameForKind(confirm) : ""} 的额度？</AlertDialogTitle>
          </AlertDialogHeader>
          <AlertDialogDescription>
            插件会在「{device.name}」上运行 {confirm ? COMMAND[confirm] : ""}，由官方 CLI 自己去查你的订阅额度。
            插件不读登录凭据，也不直接请求厂商的接口。为了不被判成异常访问，每次查完至少冷却 15 分钟，被限流或拒绝时会自动停下。
            这个授权只对这台设备、这个工具有效，随时可以撤销。
          </AlertDialogDescription>
          <AlertDialogFooter>
            <Button variant="ghost" onPress={() => setConfirm(null)}>取消</Button>
            <Button onPress={() => {
              const provider = confirm;
              setConfirm(null);
              if (!provider) return;
              void act(provider, async () => {
                await setProviderEnabled(device.id, provider, true);
                return resultText(await runTier1Probe(device, provider), nowSecs());
              });
            }}>
              授权并查一次
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  );
}
