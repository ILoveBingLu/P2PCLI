// 开发用的模拟主程序：浏览器里直接打开（外面没有 P2PCLI）时，给几台假设备和一份假的文件系统。
// 只在 import.meta.env.DEV 时由 main.tsx 动态加载，正式构建不打进去。

import { createMockHost } from "@p2pcli/plugin-sdk/mock";
import type { Device, DirEntry } from "@p2pcli/plugin-sdk";
import { P2PError } from "@p2pcli/plugin-sdk";

const now = Math.floor(Date.now() / 1000);
const iso = (secs: number) => new Date(secs * 1000).toISOString();

const DEVICES: Device[] = [
  { id: "mock-local", name: "这台 MacBook", platform: "macos", status: "online", local: true },
  { id: "mock-win", name: "办公室 Windows", platform: "windows", status: "online", code: "123456789", local: false },
  { id: "mock-linux", name: "实验室 Linux", platform: "linux", status: "offline", code: "987654321", local: false },
  { id: "mock-phone", name: "我的 iPhone", platform: "ios", status: "online", local: false },
];

const HOME: Record<string, string> = { "mock-local": "/Users/me", "mock-win": "C:\\Users\\me", "mock-linux": "/home/me" };

function claudeSnapshot(five: number, week: number, age: number): string {
  return JSON.stringify({
    rate_limits: {
      five_hour: { used_percentage: five, resets_at: now + 2 * 3600 + 600 },
      seven_day: { used_percentage: week, resets_at: now + 4 * 86400 },
    },
    at: now - age,
  });
}

function codexLine(primary: number, secondary: number, at: number): string {
  return JSON.stringify({
    timestamp: iso(at),
    type: "event_msg",
    payload: {
      type: "token_count",
      rate_limits: {
        primary: { used_percent: primary, window_minutes: 300, resets_at: now + 3 * 3600 },
        secondary: { used_percent: secondary, window_minutes: 10080, resets_at: now + 5 * 86400 },
      },
    },
  });
}

/** 每台设备的假文件：路径 → 内容 */
const FILES: Record<string, Map<string, string>> = {
  "mock-local": new Map([
    ["/Users/me/.claude/.statusline-ratelimits.json", claudeSnapshot(62.5, 81, 120)],
    ["/Users/me/.claude/settings.json", JSON.stringify({ model: "opus", statusLine: { type: "command", command: "~/.claude/my-statusline.sh" } }, null, 2)],
    ["/Users/me/.codex/sessions/2026/12/17/rollout-2026-12-17T09-12-00-aaaa.jsonl", `{"type":"session_meta"}\n${codexLine(18, 40, now - 900)}\n`],
    ["/Users/me/.codex/sessions/2026/12/16/rollout-2026-12-16T22-01-00-bbbb.jsonl", `${codexLine(91, 55, now - 50_000)}\n`],
  ]),
  "mock-win": new Map([
    ["C:\\Users\\me\\.claude\\settings.json", "{\n  \"theme\": \"dark\"\n}"],
    ["C:\\Users\\me\\.codex\\sessions\\2026\\12\\15\\rollout-2026-12-15T10-00-00-cccc.jsonl", `${codexLine(35, 12, now - 3 * 3600)}\n`],
  ]),
};

/** 6 MB 的大日志，只有 exec 读尾巴才读得到 */
const BIG_FILE = "C:\\Users\\me\\.codex\\sessions\\2026\\12\\17\\rollout-2026-12-17T08-00-00-dddd.jsonl";
const BIG_SIZE = 6 * 1024 * 1024;
FILES["mock-win"]!.set(BIG_FILE, `${codexLine(47.5, 20, now - 300)}\n`);

function resolve(device: string, path: string): string {
  const home = HOME[device] ?? "/";
  if (path === "~") return home;
  if (path.startsWith("~/") || path.startsWith("~\\")) return home + (device === "mock-win" ? "\\" : "/") + path.slice(2);
  return path;
}

function sep(device: string) {
  return device === "mock-win" ? "\\" : "/";
}

function fileSize(path: string, text: string) {
  return path === BIG_FILE ? BIG_SIZE : new TextEncoder().encode(text).length;
}

function notFound(path: string): never {
  throw new P2PError("failed", `找不到 ${path}`);
}

function listDir(device: string, raw: string) {
  const dir = resolve(device, raw);
  const s = sep(device);
  const files = FILES[device] ?? new Map<string, string>();
  const prefix = dir.endsWith(s) ? dir : dir + s;
  const dirs = new Set<string>();
  const entries: DirEntry[] = [];
  for (const [p, text] of files) {
    if (!p.startsWith(prefix)) continue;
    const rest = p.slice(prefix.length).split(s);
    if (rest.length > 1) dirs.add(rest[0]!);
    else entries.push({ name: rest[0]!, dir: false, size: fileSize(p, text) });
  }
  if (dirs.size === 0 && entries.length === 0) notFound(dir);
  return {
    path: dir,
    parent: null,
    entries: [...[...dirs].sort().map((name) => ({ name, dir: true, size: 0 })), ...entries.sort((a, b) => a.name.localeCompare(b.name))],
    truncated: false,
  };
}

const AGY_JSON = JSON.stringify({
  status: "SUCCESS",
  command: {
    name: "usage",
    data: {
      groups: [
        {
          name: "Gemini Models",
          description: "Models: gemini-3-pro, gemini-3-flash",
          buckets: [
            { id: "gemini-weekly", window: "weekly", remaining_fraction: 0.71, reset_time: iso(now + 3 * 86400) },
            { id: "gemini-5h", window: "5h", remaining_fraction: 0.38, reset_time: iso(now + 4000) },
          ],
        },
        {
          name: "Claude and GPT models",
          buckets: [
            { id: "3p-weekly", window: "weekly", remaining_fraction: 1.0 },
            { id: "3p-5h", window: "5h", remaining_fraction: 1.0 },
          ],
        },
      ],
    },
  },
});

export function installDevMock(manifest: { id: string; name: string; version: string; permissions: string[] }): void {
  const mount = new URLSearchParams(location.search).get("mount") === "deviceTab" ? "deviceTab" : "sidebar";
  const deviceParam = new URLSearchParams(location.search).get("device");
  createMockHost({
    permissions: manifest.permissions,
    context: {
      mount,
      plugin: { id: manifest.id, name: manifest.name, version: manifest.version },
      device: mount === "deviceTab" ? (DEVICES.find((d) => d.id === deviceParam) ?? DEVICES[0]!) : null,
    },
    devices: DEVICES,
    handlers: {
      "fs.read": (call) => {
        const path = resolve(call.device, call.path);
        const text = FILES[call.device]?.get(path);
        if (text === undefined) notFound(path);
        const size = fileSize(path, text);
        if (size > 5 * 1024 * 1024) throw new P2PError("failed", "文件超过 5 MB，fs.read 读不了");
        return { path, text, size, modified: Date.now() - 60_000, readonly: false };
      },
      "fs.list": (call) => listDir(call.device, call.path),
      "fs.write": (call) => {
        const path = resolve(call.device, call.path);
        FILES[call.device] ??= new Map();
        FILES[call.device]!.set(path, call.text);
        console.info(`[模拟] 写入 ${path}`);
        return { path, size: call.text.length, replaced: 0 };
      },
      "fs.edit": (call) => {
        const path = resolve(call.device, call.path);
        const text = FILES[call.device]?.get(path);
        if (text === undefined) notFound(path);
        const count = text.split(call.old).length - 1;
        if (count !== 1) throw new P2PError("invalid_argument", `原文出现了 ${count} 次，要正好一次`);
        FILES[call.device]!.set(path, text.replace(call.old, call.new));
        console.info(`[模拟] 修改 ${path}`);
        return { path, size: call.new.length, replaced: 1 };
      },
      exec: async (call, { emit, signal }) => {
        const out = (s: string) => emit({ event: "stdout", data: btoa(String.fromCharCode(...new TextEncoder().encode(s))) });
        await new Promise((r) => setTimeout(r, 400));
        const cmd = call.command;
        if (cmd.includes("scutil")) {
          out("<dictionary> {\n  HTTPEnable : 0\n}\n");
        } else if (cmd.includes("usage --json")) {
          out(AGY_JSON);
        } else if (cmd.includes("app-server")) {
          out('{"id":1,"result":{}}\n');
          out(`{"id":2,"result":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":22.0,"windowDurationMins":300,"resetsAt":${now + 7200}},"secondary":{"usedPercent":9.5,"windowDurationMins":10080,"resetsAt":${now + 86400 * 3}}}}}\n`);
          // macOS / Linux 上插件看到回复会取消调用；这里等着被取消
          if (call.device !== "mock-win") await new Promise((r) => signal.addEventListener("abort", r, { once: true }));
        } else if (cmd.includes("tail -c") || cmd.includes("IO.File")) {
          out(FILES["mock-win"]!.get(BIG_FILE)!);
        } else {
          return { code: 1, signal: null, timed_out: false };
        }
        return { code: 0, signal: null, timed_out: false };
      },
    },
  });
}
