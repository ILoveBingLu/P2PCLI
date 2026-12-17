// Tier-0：被动读一台设备上 AI 工具自己留下的状态文件，再拼上存着的 Tier-1 探针结果。
// 不跑官方 CLI、不联网；只有 Codex 日志超过 5 MB 且调用方允许时，才用 exec 读文件尾巴。

import type { Device, DirListing } from "@p2pcli/plugin-sdk";
import { io, listOptional, readOptional } from "./device-io.ts";
import { errorText, isDeviceLevelError } from "./errors.ts";
import { loadGuard } from "./store.ts";
import { tailCommand } from "./quota/commands.ts";
import { assembleSnapshots } from "./quota/guard.ts";
import {
  CODEX_TAIL_BYTES,
  isJsonl,
  parseCodexRolloutText,
  passiveToSnapshot,
  pickLatestCodexCandidate,
  readClaudeQuota,
  readCodexQuota,
  readGeminiQuota,
  tailText,
  type CodexCandidate,
} from "./quota/passive.ts";
import { isDesktopPlatform, join, paths } from "./quota/paths.ts";
import { assertSafePath } from "./quota/safety.ts";
import { nowSecs, type AgentQuotaSnapshot, type DeviceRef } from "./quota/types.ts";

/** fs.read 最多读 5 MB */
const FS_READ_LIMIT = 5 * 1024 * 1024;
/** Codex 最多看最近几个日志文件（每个都是一次跨设备读取，canary 在本机能看 200 个，这里收紧） */
const MAX_CODEX_FILES = 6;
/** 再从 archived_sessions 补看几个 */
const MAX_ARCHIVED_FILES = 2;

export interface CollectOptions {
  /** 允许用 exec 读超过 5 MB 的日志尾巴（每台设备第一次会弹窗）。侧栏总览不开，设备页开 */
  allowExec: boolean;
}

export interface DeviceQuota {
  device: Device;
  snapshots: AgentQuotaSnapshot[];
  /** 整台设备读不了的原因（离线、被拒） */
  error: string | null;
  /** 不影响结果的提醒，比如有大文件没读 */
  notes: string[];
  collectedAt: number;
}

export function deviceRef(d: Device): DeviceRef {
  return { id: d.id, name: d.name, platform: d.platform, local: d.local };
}

/** 这台设备上 exec 被拒过：这次打开插件期间不再用 exec 读大文件，免得反复弹窗 */
const execDenied = new Set<string>();

/** 读过的 Codex 日志：大小没变就不再读（日志只往后追加） */
const codexCache = new Map<string, { size: number; candidate: CodexCandidate | null }>();

/** 只读存着的探针结果，不碰设备（设备离线时用） */
export async function cachedOnly(device: Device): Promise<AgentQuotaSnapshot[]> {
  const guard = await loadGuard(device.id);
  return assembleSnapshots([], guard, deviceRef(device), nowSecs());
}

/** 收一台设备的全部卡片。整台设备的错误放在 error 里，不抛出 */
export async function collectDevice(device: Device, opts: CollectOptions): Promise<DeviceQuota> {
  const result: DeviceQuota = { device, snapshots: [], error: null, notes: [], collectedAt: nowSecs() };
  const ref = deviceRef(device);
  try {
    const guard = await loadGuard(device.id);
    if (!isDesktopPlatform(device.platform)) {
      result.error = "这台设备不是电脑，没有这些 AI 命令行工具。";
      return result;
    }
    if (device.status === "offline") {
      result.error = "设备离线，下面是以前用官方 CLI 查到的结果。";
      result.snapshots = assembleSnapshots([], guard, ref, nowSecs());
      return result;
    }
    const p = device.platform;
    // 三个工具互不影响，一起读
    const [claudeFile, geminiFile, codexBest] = await Promise.all([
      readOptional(device.id, paths.claudeRatelimits(p)),
      readOptional(device.id, paths.geminiRatelimits(p)),
      findCodexCandidate(device, opts, result.notes),
    ]);
    const now = nowSecs();
    const mtime = (f: { modified: number | null } | null) => (f?.modified ? Math.floor(f.modified / 1000) : 0);
    const passive = [
      readClaudeQuota(claudeFile?.text ?? null, mtime(claudeFile), now),
      readCodexQuota(codexBest, now),
      readGeminiQuota(geminiFile?.text ?? null, mtime(geminiFile), now),
    ].map((r) => passiveToSnapshot(r, ref));
    result.snapshots = assembleSnapshots(passive, guard, ref, now);
  } catch (e) {
    result.error = errorText(e);
    if (isDeviceLevelError(e)) {
      // 连不上也把以前的探针结果摆出来
      try {
        result.snapshots = await cachedOnly(device);
      } catch {
        // storage 也读不了就算了
      }
    }
  }
  return result;
}

interface CodexFile {
  path: string;
  name: string;
  size: number;
}

/** 目录里的 .jsonl，按文件名倒序（rollout-年-月-日T时-分-秒 开头，名字越大越新） */
function jsonlFiles(device: Device, dir: DirListing): CodexFile[] {
  return dir.entries
    .filter((e) => !e.dir && isJsonl(e.name))
    .map((e) => ({ path: join(device.platform, dir.path, e.name), name: e.name, size: e.size }))
    .sort((a, b) => (a.name < b.name ? 1 : a.name > b.name ? -1 : 0));
}

function subdirsDesc(dir: DirListing): string[] {
  return dir.entries.filter((e) => e.dir).map((e) => e.name).sort().reverse();
}

/**
 * 找最近的 Codex 日志：sessions 根目录、sessions/年/月/日（从新到旧），再补几个 archived_sessions。
 * 每个文件只看尾部，按日志里的事件时间挑最新的一条（Windows 上文件修改时间会延迟）。
 */
async function findCodexCandidate(device: Device, opts: CollectOptions, notes: string[]): Promise<CodexCandidate | null> {
  const p = device.platform;
  const files: CodexFile[] = [];
  const sessions = await listOptional(device.id, paths.codexSessions(p));
  if (sessions) {
    files.push(...jsonlFiles(device, sessions).slice(0, MAX_CODEX_FILES));
    outer: for (const year of subdirsDesc(sessions)) {
      const y = await listOptional(device.id, join(p, sessions.path, year));
      if (!y) continue;
      for (const month of subdirsDesc(y)) {
        const m = await listOptional(device.id, join(p, y.path, month));
        if (!m) continue;
        for (const day of subdirsDesc(m)) {
          if (files.length >= MAX_CODEX_FILES) break outer;
          const d = await listOptional(device.id, join(p, m.path, day));
          if (d) files.push(...jsonlFiles(device, d).slice(0, MAX_CODEX_FILES - files.length));
        }
      }
    }
  }
  const archived = await listOptional(device.id, paths.codexArchived(p));
  if (archived) files.push(...jsonlFiles(device, archived).slice(0, MAX_ARCHIVED_FILES));
  if (files.length === 0) return null;

  const candidates: CodexCandidate[] = [];
  let skippedBig = 0;
  for (const f of files) {
    const cacheKey = `${device.id}\n${f.path}`;
    const hit = codexCache.get(cacheKey);
    if (hit && hit.size === f.size) {
      if (hit.candidate) candidates.push(hit.candidate);
      continue;
    }
    let candidate: CodexCandidate | null = null;
    if (f.size < FS_READ_LIMIT) {
      const file = await readOptional(device.id, f.path);
      if (!file) continue;
      candidate = parseCodexRolloutText(tailText(file.text), f.name, file.modified ? Math.floor(file.modified / 1000) : 0);
    } else if (opts.allowExec && !execDenied.has(device.id)) {
      const text = await tailViaExec(device, f.path);
      if (text === null) {
        skippedBig++;
        continue;
      }
      candidate = parseCodexRolloutText(text, f.name, 0);
    } else {
      skippedBig++;
      continue;
    }
    codexCache.set(cacheKey, { size: f.size, candidate });
    if (candidate) candidates.push(candidate);
  }
  if (skippedBig > 0) {
    notes.push(
      opts.allowExec
        ? `有 ${skippedBig} 个超过 5 MB 的 Codex 日志没读到（需要同意插件在这台设备上运行命令）。`
        : `有 ${skippedBig} 个超过 5 MB 的 Codex 日志没读；到这台设备的“AI 额度”页刷新，会用命令只读文件尾巴。`,
    );
  }
  return pickLatestCodexCandidate(candidates);
}

/** 用 tail（Windows 用 .NET 读末尾字节）只取最后 512 KiB。被拒返回 null，并记住不再弹窗 */
async function tailViaExec(device: Device, path: string): Promise<string | null> {
  assertSafePath(path);
  try {
    const r = await io.exec(device.id, tailCommand(device.platform, path, CODEX_TAIL_BYTES), { timeoutSecs: 20 });
    return r.code === 0 ? r.stdout : null;
  } catch (e) {
    if (isDeviceLevelError(e)) {
      execDenied.add(device.id);
      return null;
    }
    throw e;
  }
}
