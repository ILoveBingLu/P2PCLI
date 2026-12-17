// 红线（canary 的 Tier-2）：绝不读写登录凭据、Cookie、钥匙串、浏览器本地存储。
// 插件里每个 fs 调用和 exec 里带的路径都先过 assertSafePath，碰到下面这些直接报错，不发出调用。

/** 文件名一模一样就拒绝（不分大小写） */
const DENY_FILE_NAMES = new Set([
  "oauth_creds.json", // Gemini CLI
  ".credentials.json", // Claude Code（Linux / Windows）
  "credentials.json",
  "auth.json", // Codex CLI、OpenCode
  "google_accounts.json",
  "cookies",
  "cookies.sqlite",
  "cookies.binarycookies",
  "login data",
  "login.keychain",
  "login.keychain-db",
  ".netrc",
  ".git-credentials",
]);

/** 文件名按这些结尾就拒绝 */
const DENY_SUFFIXES = [".keychain", ".keychain-db", ".pem", ".key", ".p8", ".p12", ".pfx"];

/** 路径里有这一级目录就拒绝 */
const DENY_DIRS = new Set([
  "keychains", // ~/Library/Keychains
  "local storage", // 浏览器 / Electron 的 LocalStorage
  "localstorage",
  "session storage",
  "indexeddb",
  ".ssh",
  ".gnupg",
  "credentials", // Windows 凭据管理器的文件
  "protect", // Windows DPAPI 主密钥
]);

/** 路径能不能碰：能碰返回 null，不能返回原因 */
export function checkSafePath(path: string): string | null {
  const parts = path.split(/[\\/]+/).filter((p) => p.length > 0).map((p) => p.toLowerCase());
  if (parts.length === 0) return null;
  const name = parts[parts.length - 1]!;
  if (DENY_FILE_NAMES.has(name)) return `这是登录凭据文件（${name}），插件不读也不写`;
  if (DENY_SUFFIXES.some((s) => name.endsWith(s))) return `这是密钥或钥匙串文件（${name}），插件不读也不写`;
  // 文件名里带 token、secret、cookie 的也不碰
  if (/token|secret|cookie|password/.test(name)) return `文件名像是凭据（${name}），插件不读也不写`;
  for (const dir of parts.slice(0, -1)) {
    if (DENY_DIRS.has(dir)) return `这个目录放的是凭据或浏览器数据（${dir}），插件不碰`;
  }
  return null;
}

export class UnsafePathError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "UnsafePathError";
  }
}

/** 不能碰的路径直接抛错 */
export function assertSafePath(path: string): void {
  const reason = checkSafePath(path);
  if (reason) throw new UnsafePathError(reason);
}
