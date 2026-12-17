// Claude Code statusLine 钩子：照 canary passive.rs 的 install_claude_statusline_hook 搬过来。
// Claude Code 每次刷新状态栏都会把 rate_limits 经标准输入交给 statusLine 命令；
// 钩子脚本把它写进 ~/.claude/.statusline-ratelimits.json，插件再被动读这个文件。
// 原来已经配了别的 statusLine 命令的，会存进 .p2pcli-statusline-prev.cmd，钩子跑完照样调用它（串联，不覆盖）。
// 这里只算“要改什么”，真正写文件在 src/hookInstall.ts 里，改之前先给用户看。

import { isWindows, join } from "./paths.ts";
import { shQuote } from "./commands.ts";
import { isObject } from "./types.ts";

export const HOOK_FILES = {
  settings: "settings.json",
  output: ".statusline-ratelimits.json",
  prevCmd: ".p2pcli-statusline-prev.cmd",
  backup: "settings.json.p2pcli.bak",
  unixScript: "p2pcli-statusline.sh",
  windowsScript: "p2pcli-statusline.ps1",
} as const;

export const WINDOWS_HOOK_SCRIPT = `$ErrorActionPreference = 'SilentlyContinue'
$raw = [Console]::In.ReadToEnd()
if (-not [string]::IsNullOrWhiteSpace($raw)) {
  try {
    $data = $raw | ConvertFrom-Json
    if ($null -ne $data -and $null -ne $data.rate_limits) {
      $outPath = Join-Path $PSScriptRoot '.statusline-ratelimits.json'
      $tmpPath = "$outPath.tmp.$PID"
      $payload = @{
        rate_limits = $data.rate_limits
        at = [DateTimeOffset]::UtcNow.ToUnixTimeSeconds()
      } | ConvertTo-Json -Depth 12 -Compress
      [System.IO.File]::WriteAllText($tmpPath, $payload, [System.Text.UTF8Encoding]::new($false))
      Move-Item -Force -Path $tmpPath -Destination $outPath
    }
  } catch {}
}
$prevFile = Join-Path $PSScriptRoot '.p2pcli-statusline-prev.cmd'
if (Test-Path -LiteralPath $prevFile) {
  $prevCmd = (Get-Content -LiteralPath $prevFile -Raw -Encoding UTF8).Trim()
  if (-not [string]::IsNullOrWhiteSpace($prevCmd)) {
    $raw | & cmd.exe /D /C $prevCmd
  }
}
`;

export const UNIX_HOOK_SCRIPT = `#!/bin/sh
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd)
[ -z "$SCRIPT_DIR" ] && SCRIPT_DIR="\${CLAUDE_CONFIG_DIR:-$HOME/.claude}"
OUT_FILE="$SCRIPT_DIR/.statusline-ratelimits.json"
PREV_FILE="$SCRIPT_DIR/.p2pcli-statusline-prev.cmd"
TMP_IN=$(mktemp "\${TMPDIR:-/tmp}/p2pcli-claudeline.XXXXXX" 2>/dev/null) || exit 0
trap 'rm -f "$TMP_IN"' EXIT INT TERM
cat > "$TMP_IN" 2>/dev/null || :
PY_BIN=""
if [ -x /usr/bin/python3 ]; then
  PY_BIN=/usr/bin/python3
elif command -v python3 >/dev/null 2>&1; then
  PY_BIN=$(command -v python3)
fi
if [ -n "$PY_BIN" ]; then
  P2PCLI_CLAUDE_IN="$TMP_IN" P2PCLI_CLAUDE_OUT="$OUT_FILE" "$PY_BIN" -c '
import json, os, time
try:
    with open(os.environ["P2PCLI_CLAUDE_IN"], "r", encoding="utf-8", errors="ignore") as f:
        data = json.load(f)
    rl = data.get("rate_limits") if isinstance(data, dict) else None
    if isinstance(rl, dict):
        out = os.environ["P2PCLI_CLAUDE_OUT"]
        tmp = out + ".tmp." + str(os.getpid())
        with open(tmp, "w", encoding="utf-8") as w:
            json.dump({"rate_limits": rl, "at": int(time.time())}, w)
        os.replace(tmp, out)
except Exception:
    pass
' >/dev/null 2>&1 || :
elif command -v node >/dev/null 2>&1; then
  P2PCLI_CLAUDE_IN="$TMP_IN" P2PCLI_CLAUDE_OUT="$OUT_FILE" node -e '
const fs = require("fs");
try {
  const data = JSON.parse(fs.readFileSync(process.env.P2PCLI_CLAUDE_IN, "utf8"));
  const rl = data && data.rate_limits;
  if (rl && typeof rl === "object") {
    const out = process.env.P2PCLI_CLAUDE_OUT;
    const tmp = out + ".tmp." + process.pid;
    fs.writeFileSync(tmp, JSON.stringify({ rate_limits: rl, at: Math.floor(Date.now() / 1000) }));
    fs.renameSync(tmp, out);
  }
} catch {}
' >/dev/null 2>&1 || :
fi
if [ -s "$PREV_FILE" ]; then
  PREV_CMD=$(cat "$PREV_FILE" 2>/dev/null)
  if [ -n "$PREV_CMD" ]; then
    /bin/sh -c "$PREV_CMD" < "$TMP_IN"
  fi
fi
`;

/** 算计划要的输入：都是只读调用拿到的 */
export interface HookPlanInput {
  platform: string;
  /** ~/.claude 的完整路径（fs.list 返回的 path） */
  claudeDir: string;
  /** ~/.claude 下已有的文件名 */
  existingNames: string[];
  /** settings.json 的内容；文件不存在是 null */
  settingsText: string | null;
}

export interface HookPlan {
  settingsPath: string;
  scriptPath: string;
  outputPath: string;
  prevCmdPath: string;
  backupPath: string;
  scriptText: string;
  /** settings.json 原来的内容；不存在是 null（新建） */
  settingsOldText: string | null;
  settingsNewText: string;
  /** 要不要写备份（第一次装时备份一份原文件，已有备份不覆盖） */
  writeBackup: boolean;
  /** 要写进 .p2pcli-statusline-prev.cmd 的原命令；不用写是 null */
  prevCmdText: string | null;
  existingCommand: string | null;
  newCommand: string;
  /** 已经装过（原命令就是本插件的钩子） */
  alreadyConfigured: boolean;
  /** 会串联调用原来的 statusLine 命令 */
  chainedExisting: boolean;
  /** settings.json 不用改（已经是这条命令） */
  settingsUnchanged: boolean;
}

export type HookPlanResult = { ok: true; plan: HookPlan } | { ok: false; error: string };

/** 钩子命令：Windows 用 PowerShell 跑 .ps1，其他用 /bin/sh 跑 .sh */
export function hookCommand(platform: string, scriptPath: string): string {
  return isWindows(platform)
    ? `powershell -NoProfile -ExecutionPolicy Bypass -File "${scriptPath}"`
    : `/bin/sh ${shQuote(scriptPath)}`;
}

export function isOurHookCommand(cmd: string): boolean {
  return cmd.includes(HOOK_FILES.unixScript) || cmd.includes(HOOK_FILES.windowsScript);
}

/** 算出装钩子要改的全部内容。settings.json 不是合法 JSON 对象时不动它，直接报错 */
export function planClaudeHook(input: HookPlanInput): HookPlanResult {
  const { platform, claudeDir } = input;
  const at = (name: string) => join(platform, claudeDir, name);
  const scriptName = isWindows(platform) ? HOOK_FILES.windowsScript : HOOK_FILES.unixScript;
  const scriptPath = at(scriptName);

  let cfg: Record<string, unknown> = {};
  if (input.settingsText !== null && input.settingsText.trim() !== "") {
    let parsed: unknown;
    try {
      parsed = JSON.parse(stripBom(input.settingsText));
    } catch (e) {
      return { ok: false, error: `settings.json 不是合法的 JSON，没有改它（${e instanceof Error ? e.message : String(e)}）` };
    }
    if (!isObject(parsed)) return { ok: false, error: "settings.json 最外层不是 JSON 对象，没有改它" };
    cfg = parsed;
  }

  const statusLine = cfg["statusLine"];
  const rawCmd = isObject(statusLine) && typeof statusLine["command"] === "string" ? statusLine["command"].trim() : "";
  const existingCommand = rawCmd || null;
  const alreadyConfigured = existingCommand !== null && isOurHookCommand(existingCommand);
  const names = new Set(input.existingNames);

  let prevCmdText: string | null = null;
  let chainedExisting = false;
  if (alreadyConfigured) {
    chainedExisting = names.has(HOOK_FILES.prevCmd);
  } else if (existingCommand !== null) {
    prevCmdText = existingCommand;
    chainedExisting = true;
  }

  const newCommand = hookCommand(platform, scriptPath);
  // 保留原来的键顺序，只换 statusLine
  const next: Record<string, unknown> = { ...cfg, statusLine: { type: "command", command: newCommand } };
  const settingsNewText = JSON.stringify(next, null, 2);
  const settingsUnchanged = isObject(statusLine)
    && statusLine["type"] === "command"
    && statusLine["command"] === newCommand
    && Object.keys(statusLine).length === 2;

  return {
    ok: true,
    plan: {
      settingsPath: at(HOOK_FILES.settings),
      scriptPath,
      outputPath: at(HOOK_FILES.output),
      prevCmdPath: at(HOOK_FILES.prevCmd),
      backupPath: at(HOOK_FILES.backup),
      scriptText: isWindows(platform) ? WINDOWS_HOOK_SCRIPT : UNIX_HOOK_SCRIPT,
      settingsOldText: input.settingsText,
      settingsNewText,
      writeBackup: input.settingsText !== null && !names.has(HOOK_FILES.backup),
      prevCmdText,
      existingCommand,
      newCommand,
      alreadyConfigured,
      chainedExisting,
      settingsUnchanged,
    },
  };
}

function stripBom(s: string): string {
  return s.charCodeAt(0) === 0xfeff ? s.slice(1) : s;
}
