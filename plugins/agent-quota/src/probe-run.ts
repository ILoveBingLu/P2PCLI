// Tier-1：用户点“查一次”时，在设备上跑一次官方 CLI。先过护栏（quota/guard.ts），从不自动重试。

import { isP2PError, type Device } from "@p2pcli/plugin-sdk";
import { io } from "./device-io.ts";
import { isAbort } from "./errors.ts";
import { loadGuard, saveGuard, updateGuard } from "./store.ts";
import {
  isRpcReplyLine,
  macosProxyCommand,
  NOT_FOUND_MARKER,
  PROXY_ENV_MARKER,
  tier1ProbeCommand,
} from "./quota/commands.ts";
import {
  applyProbeOutcome,
  evaluateTier1Gate,
  recordAttemptStart,
  resetProviderBreaker,
  type Tier1GateDecision,
  type Tier1ProviderState,
} from "./quota/guard.ts";
import { isDesktopPlatform, isWindows } from "./quota/paths.ts";
import {
  cliOutput,
  parseAgyUsageOutput,
  parseCodexRateLimitsOutput,
  parseMacosScutilProxy,
  TIER1_PROBE_TIMEOUT_SECS,
  type CliExecOutput,
  type ProbeParseOutcome,
} from "./quota/probe.ts";
import { nowSecs, type Tier1Provider } from "./quota/types.ts";

export type ProbeRunResult =
  | { kind: "skipped"; gate: Tier1GateDecision }
  | { kind: "busy" }
  | { kind: "done"; outcome: ProbeParseOutcome };

/** 第一次用之前要用户授权（默认关）。也可以撤销 */
export async function setProviderEnabled(deviceId: string, provider: Tier1Provider, enabled: boolean): Promise<void> {
  await updateGuard(deviceId, (s) => {
    s.providers[provider].enabled = enabled;
  });
}

/** 用户手动解除熔断 */
export async function resetBreaker(deviceId: string, provider: Tier1Provider): Promise<void> {
  await updateGuard(deviceId, (s) => resetProviderBreaker(s.providers[provider], nowSecs()));
}

/**
 * 跑一次探针。顺序：
 * 1. 过护栏（没授权、熔断、冷却中都不跑）
 * 2. macOS 先查系统代理（不碰厂商服务器，顺便触发 exec 的确认弹窗；被拒就不记冷却）
 * 3. 先记下冷却再跑命令：不管成功、超时还是界面被关，15 分钟内都不会再跑
 * 4. 解析结果，按 403 / 429 / 未登录 / 没装分别记状态
 */
export async function runTier1Probe(device: Device, provider: Tier1Provider): Promise<ProbeRunResult> {
  if (!isDesktopPlatform(device.platform)) {
    return { kind: "done", outcome: { kind: "unsupported_platform" } };
  }
  const before = await loadGuard(device.id);
  const gate = evaluateTier1Gate(before.providers[provider], nowSecs());
  if (gate.kind !== "allowed") return { kind: "skipped", gate };

  // 第 2 步：被拒、离线会直接抛出去，这时还没记冷却
  const proxy = device.platform === "macos" ? await macosProxy(device.id) : [];

  // 第 3 步：记冷却，再读回来确认是自己抢到的（侧栏和设备页可能同时点）
  const attemptId = Math.random().toString(36).slice(2) + Date.now().toString(36);
  const startedAt = nowSecs();
  const previous: Tier1ProviderState = structuredClone(before.providers[provider]);
  await updateGuard(device.id, (s) => recordAttemptStart(s.providers[provider], startedAt, attemptId));
  const check = await loadGuard(device.id);
  if (check.providers[provider].attempt_id !== attemptId) return { kind: "busy" };

  let out: CliExecOutput;
  try {
    out = await execProbe(device, provider, proxy);
  } catch (e) {
    // 命令根本没跑起来（用户拒绝、设备离线）：撤回刚记的冷却，别让用户白等 15 分钟
    if (isP2PError(e) && ["denied", "unreachable", "no_such_device", "not_declared"].includes(e.code)) {
      const cur = await loadGuard(device.id);
      if (cur.providers[provider].attempt_id === attemptId) {
        cur.providers[provider] = { ...previous, enabled: cur.providers[provider].enabled };
        await saveGuard(device.id, cur);
      }
      throw e;
    }
    out = cliOutput({ stderr: e instanceof Error ? e.message : String(e) });
  }

  const now = nowSecs();
  const outcome = provider === "antigravity" ? parseAgyUsageOutput(out, now) : parseCodexRateLimitsOutput(out, now);
  await updateGuard(device.id, (s) => applyProbeOutcome(s.providers[provider], outcome, now));
  return { kind: "done", outcome };
}

/** macOS 后台进程不一定带代理环境变量，按系统代理补上（照 canary） */
async function macosProxy(deviceId: string): Promise<[string, string][]> {
  const r = await io.exec(deviceId, macosProxyCommand(), { timeoutSecs: 5 });
  if (r.code !== 0 || r.stdout.includes(PROXY_ENV_MARKER)) return [];
  return parseMacosScutilProxy(r.stdout);
}

async function execProbe(device: Device, provider: Tier1Provider, proxy: [string, string][]): Promise<CliExecOutput> {
  const command = tier1ProbeCommand(provider, device.platform, proxy);
  // Codex 在 macOS / Linux 上：看到 id 2 的回复就取消调用，结束 app-server
  const watchReply = provider === "codex" && !isWindows(device.platform);
  const ctrl = new AbortController();
  let stdout = "";
  let stderr = "";
  let pending = "";
  let gotReply = false;
  try {
    const r = await io.exec(device.id, command, {
      timeoutSecs: TIER1_PROBE_TIMEOUT_SECS,
      signal: ctrl.signal,
      onStdout(chunk) {
        stdout += chunk;
        if (!watchReply || gotReply) return;
        pending += chunk;
        const lines = pending.split("\n");
        pending = lines.pop() ?? "";
        if (lines.some(isRpcReplyLine)) {
          gotReply = true;
          ctrl.abort();
        }
      },
      onStderr(chunk) {
        stderr += chunk;
      },
    });
    const notFound = r.code === 127 && r.stdout.includes(NOT_FOUND_MARKER);
    return cliOutput({ not_found: notFound, timed_out: r.timed_out, exit_code: r.code, stdout: r.stdout, stderr: r.stderr });
  } catch (e) {
    if (gotReply && isAbort(e)) return cliOutput({ exit_code: 0, stdout, stderr });
    throw e;
  }
}
