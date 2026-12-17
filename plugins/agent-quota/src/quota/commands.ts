// exec 要跑的命令，按设备系统分开写：macOS / Linux 用 /bin/sh，Windows 用 PowerShell。
// 只跑官方 CLI（agy usage --json、codex app-server）和读文件尾巴，不跑别的。
// 找 CLI 的位置照 canary probe.rs 的 find_cli_binary：先看 PATH，再看常见安装目录。

import { isWindows } from "./paths.ts";
import { TIER1_PROBE_TIMEOUT_SECS } from "./probe.ts";
import { CODEX_TAIL_BYTES } from "./passive.ts";
import type { Tier1Provider } from "./types.ts";

/** 找不到 CLI 时命令打印这一行，退出码 127 */
export const NOT_FOUND_MARKER = "__P2PCLI_CLI_NOT_FOUND__";
/** 已经有代理环境变量时打印这一行，不用再查系统代理 */
export const PROXY_ENV_MARKER = "__P2PCLI_PROXY_ENV__";

/** POSIX shell 的单引号转义 */
export function shQuote(s: string): string {
  return `'${s.replace(/'/g, `'"'"'`)}'`;
}

/** PowerShell 的单引号转义：PowerShell 把弯单引号 ‘ ’ ‚ ‛（U+2018–U+201B）也当单引号，一起双写 */
export function psQuote(s: string): string {
  return `'${s.replace(/['\u2018\u2019\u201A\u201B]/g, (q) => q + q)}'`;
}

/** 对方的登录 shell 不一定是 sh（可能是 fish），统一交给 /bin/sh 跑 */
function viaSh(script: string): string {
  return `/bin/sh -c ${shQuote(script)}`;
}

/** codex app-server 的三条 JSON-RPC：初始化，再读额度（id 2） */
export const CODEX_RPC_LINES = [
  '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"p2pcli","version":"0.1.0"}}}',
  '{"jsonrpc":"2.0","method":"initialized","params":{}}',
  '{"jsonrpc":"2.0","id":2,"method":"account/rateLimits/read","params":{}}',
];

/** 输出的这一行是不是 id 为 2 的回复 */
export function isRpcReplyLine(line: string): boolean {
  try {
    const v = JSON.parse(line.trim()) as { id?: unknown };
    return v.id === 2;
  } catch {
    return false;
  }
}

const TOOL: Record<Tier1Provider, string> = { antigravity: "agy", codex: "codex" };

// ── macOS / Linux ───────────────────────────────────────────

function unixFinder(tool: string): string {
  const cands = [
    `"$(command -v ${tool} 2>/dev/null)"`,
    `"$HOME/.local/bin/${tool}"`,
    ...(tool === "agy"
      ? [
        `"$HOME/.gemini/antigravity-cli/bin/agy"`,
        `"$HOME/.antigravity/antigravity/bin/agy"`,
        `"$HOME/.antigravity/bin/agy"`,
        `"$HOME/Applications/Antigravity.app/Contents/Resources/app/bin/agy"`,
      ]
      : []),
    `"$HOME/.bun/bin/${tool}"`,
    `"$HOME/.npm-global/bin/${tool}"`,
    // 桌面后台进程不加载 fnm / nvm，按装好的 Node 版本目录找全局 npm 装的 CLI
    `"$HOME"/.local/share/fnm/node-versions/*/installation/bin/${tool}`,
    `"$HOME/Library/Application Support/fnm/node-versions"/*/installation/bin/${tool}`,
    `"$HOME"/.fnm/node-versions/*/installation/bin/${tool}`,
    `"$HOME"/.nvm/versions/node/*/bin/${tool}`,
    ...(tool === "agy" ? [`/Applications/Antigravity.app/Contents/Resources/app/bin/agy`] : []),
    `/opt/homebrew/bin/${tool}`,
    `/usr/local/bin/${tool}`,
  ];
  return [
    `B=""`,
    `for c in ${cands.join(" ")}; do`,
    `  if [ -n "$c" ] && [ -f "$c" ] && [ -x "$c" ]; then B="$c"; break; fi`,
    `done`,
    `if [ -z "$B" ]; then echo ${NOT_FOUND_MARKER}; exit 127; fi`,
    `cd "\${TMPDIR:-/tmp}" 2>/dev/null`,
    // 从桌面安装包启动时 PATH 很短，补上常见目录，CLI 的包装脚本才找得到 node
    `PATH="$(dirname "$B"):$PATH:$HOME/.local/bin:/opt/homebrew/bin:/usr/local/bin"`,
    `export PATH`,
    // 不弹浏览器登录
    `NO_BROWSER=1; BROWSER=false; export NO_BROWSER BROWSER`,
  ].join("\n");
}

function unixProxyExports(proxy: [string, string][]): string {
  return proxy
    .filter(([k]) => /^[A-Za-z_]+$/.test(k))
    .map(([k, v]) => `${k}=${shQuote(v)}; export ${k}`)
    .join("\n");
}

// ── Windows ─────────────────────────────────────────────────

function windowsFinder(tool: string): string {
  const names = [`${tool}.exe`, `${tool}.cmd`, `${tool}.bat`];
  const dirs = [
    `"$h\\.local\\bin"`,
    ...(tool === "agy"
      ? [`"$h\\.gemini\\antigravity-cli\\bin"`, `"$h\\.antigravity\\antigravity\\bin"`, `"$h\\.antigravity\\bin"`]
      : []),
    `"$h\\.bun\\bin"`,
    `"$h\\scoop\\shims"`,
    ...(tool === "agy"
      ? [
        `"$la\\Programs\\Antigravity\\bin"`,
        `"$la\\Programs\\Antigravity\\resources\\app\\bin"`,
        `"$la\\Programs\\antigravity-cli"`,
        `"$la\\Programs\\agy"`,
        `"$la\\Antigravity\\bin"`,
        `"$env:ProgramFiles\\Antigravity\\bin"`,
        `"$env:ProgramFiles\\Antigravity\\resources\\app\\bin"`,
      ]
      : [`"$la\\Programs\\${tool}"`, `"$la\\Programs\\${tool}\\bin"`]),
    `"$ra\\npm"`,
  ];
  return [
    `$ErrorActionPreference = 'SilentlyContinue'`,
    `[Console]::OutputEncoding = [System.Text.Encoding]::UTF8`,
    `$names = @(${names.map(psQuote).join(", ")})`,
    `$b = $null`,
    `foreach ($n in $names) { $c = Get-Command $n -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1; if ($c) { $b = $c.Source; break } }`,
    `if (-not $b) {`,
    `  $h = $env:USERPROFILE; $la = $env:LOCALAPPDATA; $ra = $env:APPDATA`,
    `  $dirs = @(${dirs.join(", ")})`,
    ...(tool === "codex"
      ? [`  Get-ChildItem -LiteralPath "$ra\\fnm\\node-versions" -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending | ForEach-Object { $dirs += (Join-Path $_.FullName 'installation') }`]
      : []),
    `  foreach ($d in $dirs) { foreach ($n in $names) { $p = Join-Path $d $n; if (Test-Path -LiteralPath $p -PathType Leaf) { $b = $p; break } }; if ($b) { break } }`,
    `}`,
    `if (-not $b) { Write-Output ${psQuote(NOT_FOUND_MARKER)}; exit 127 }`,
    `$env:PATH = (Split-Path -Parent $b) + ';' + $env:PATH + ';' + "$env:USERPROFILE\\.local\\bin;$env:APPDATA\\npm"`,
    `$env:NO_BROWSER = '1'; $env:BROWSER = 'false'`,
    `if ($env:TEMP) { Set-Location -LiteralPath $env:TEMP }`,
  ].join("\n");
}

// ── 对外 ────────────────────────────────────────────────────

/**
 * 跑官方 CLI 查额度的命令。
 * Codex 要经 app-server 的标准输入说三句话：macOS / Linux 上靠 exec 的 onStdout 看到 id 2 的回复后取消调用
 * （取消会结束命令）；Windows 上脚本自己读到回复就结束进程树。
 */
export function tier1ProbeCommand(provider: Tier1Provider, platform: string, proxy: [string, string][] = []): string {
  const tool = TOOL[provider];
  if (isWindows(platform)) {
    const finder = windowsFinder(tool);
    if (provider === "antigravity") {
      return [finder, `$env:AGY_CLI_DISABLE_AUTO_UPDATE = 'true'`, `& $b usage --json`, `exit $LASTEXITCODE`].join("\n");
    }
    const wait = TIER1_PROBE_TIMEOUT_SECS - 3;
    return [
      finder,
      `$psi = New-Object System.Diagnostics.ProcessStartInfo`,
      `if ($b -match '\\.(cmd|bat)$') { $psi.FileName = $env:ComSpec; $psi.Arguments = '/d /c ""' + $b + '" app-server --stdio"' } else { $psi.FileName = $b; $psi.Arguments = 'app-server --stdio' }`,
      `$psi.UseShellExecute = $false; $psi.CreateNoWindow = $true`,
      `$psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true`,
      `$psi.StandardOutputEncoding = [System.Text.Encoding]::UTF8`,
      `$p = [System.Diagnostics.Process]::Start($psi)`,
      `if (-not $p) { exit 1 }`,
      `$errTask = $p.StandardError.ReadToEndAsync()`,
      ...CODEX_RPC_LINES.map((l) => `$p.StandardInput.WriteLine(${psQuote(l)})`),
      `$p.StandardInput.Flush()`,
      `$found = $false; $task = $null`,
      `$sw = [System.Diagnostics.Stopwatch]::StartNew()`,
      `while ($sw.Elapsed.TotalSeconds -lt ${wait}) {`,
      `  if ($null -eq $task) { $task = $p.StandardOutput.ReadLineAsync() }`,
      `  if (-not $task.Wait(500)) { continue }`,
      `  $line = $task.Result; $task = $null`,
      `  if ($null -eq $line) { break }`,
      `  [Console]::Out.WriteLine($line)`,
      `  if ($line -match '"id"\\s*:\\s*2\\s*[,}]') { $found = $true; break }`,
      `}`,
      `& taskkill.exe /T /F /PID $p.Id 2>$null | Out-Null`,
      `if ($errTask.Wait(300)) { [Console]::Error.Write($errTask.Result) }`,
      `if ($found) { exit 0 } else { exit 1 }`,
    ].join("\n");
  }

  const finder = unixFinder(tool);
  const env = unixProxyExports(proxy);
  if (provider === "antigravity") {
    return viaSh([finder, env, `AGY_CLI_DISABLE_AUTO_UPDATE=true "$B" usage --json </dev/null`].filter(Boolean).join("\n"));
  }
  // 标准输入多留一会儿：app-server 读到 EOF 可能还没回就退了。等到回复后插件会取消调用
  const keepOpen = TIER1_PROBE_TIMEOUT_SECS - 5;
  return viaSh([
    finder,
    env,
    `( printf '%s\\n' ${CODEX_RPC_LINES.map(shQuote).join(" ")}; sleep ${keepOpen} ) | "$B" app-server --stdio`,
  ].filter(Boolean).join("\n"));
}

/** macOS 上查系统代理：已经有代理环境变量就只打印标记 */
export function macosProxyCommand(): string {
  return viaSh(
    `if [ -n "$HTTP_PROXY$http_proxy$HTTPS_PROXY$https_proxy$ALL_PROXY$all_proxy" ]; then echo ${PROXY_ENV_MARKER}; `
      + `elif [ -x /usr/sbin/scutil ]; then /usr/sbin/scutil --proxy; fi`,
  );
}

/** 读文件最后 bytes 个字节（文件超过 fs.read 的 5 MB 上限时用）。path 要是完整路径 */
export function tailCommand(platform: string, path: string, bytes: number = CODEX_TAIL_BYTES): string {
  const n = Math.max(1, Math.floor(bytes));
  if (isWindows(platform)) {
    // 共享读写打开：Codex 可能正在写这个文件
    return [
      `$ErrorActionPreference = 'Stop'`,
      `[Console]::OutputEncoding = [System.Text.Encoding]::UTF8`,
      `$f = [System.IO.File]::Open(${psQuote(path)}, 'Open', 'Read', 'ReadWrite')`,
      `try { $n = [Math]::Min($f.Length, ${n}); [void]$f.Seek(-$n, 'End'); $buf = New-Object byte[] $n; $r = $f.Read($buf, 0, $n); [Console]::Out.Write([System.Text.Encoding]::UTF8.GetString($buf, 0, $r)) } finally { $f.Close() }`,
    ].join("\n");
  }
  return `tail -c ${n} ${shQuote(path)}`;
}
