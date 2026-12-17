// 各工具在设备上的文件位置。都从用户目录（~）算起，按设备的系统用 / 或 \ 分隔。
// canary 还认 CLAUDE_CONFIG_DIR、CODEX_HOME 这些环境变量；插件读不到对方的环境变量
// （要读就得多申请 exec 弹窗），所以只看默认位置。

export function isWindows(platform: string): boolean {
  return platform === "windows";
}

/** 只支持桌面系统；手机、鸿蒙上没有这些 CLI */
export function isDesktopPlatform(platform: string): boolean {
  return platform === "macos" || platform === "windows" || platform === "linux";
}

/** ~ 开头的设备路径：home("windows", ".claude", "settings.json") → ~\.claude\settings.json */
export function home(platform: string, ...parts: string[]): string {
  const sep = isWindows(platform) ? "\\" : "/";
  return ["~", ...parts].join(sep);
}

/** 在一个设备路径后面接一段 */
export function join(platform: string, base: string, name: string): string {
  const sep = isWindows(platform) ? "\\" : "/";
  return base.endsWith("/") || base.endsWith("\\") ? base + name : base + sep + name;
}

/** 完整路径的上一级目录（兼容 / 和 \） */
export function dirname(path: string): string {
  const idx = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  return idx > 0 ? path.slice(0, idx) : path;
}

export const paths = {
  claudeDir: (p: string) => home(p, ".claude"),
  claudeRatelimits: (p: string) => home(p, ".claude", ".statusline-ratelimits.json"),
  claudeSettings: (p: string) => home(p, ".claude", "settings.json"),
  geminiRatelimits: (p: string) => home(p, ".gemini", "statusline-ratelimits.json"),
  codexSessions: (p: string) => home(p, ".codex", "sessions"),
  codexArchived: (p: string) => home(p, ".codex", "archived_sessions"),
};
