// 红线测试：凭据黑名单，以及源码里不出现联网、读凭据的写法（照 canary 的 static_source_audit_*）。
// 运行：node --test plugins/agent-quota/src/quota/*.test.ts（只在另外两台电脑上跑）

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import test from "node:test";
import { assertSafePath, checkSafePath } from "./safety.ts";
import { paths } from "./paths.ts";

test("凭据、钥匙串、浏览器数据一律拒绝", () => {
  const denied = [
    "~/.gemini/oauth_creds.json",
    "~/.claude/.credentials.json",
    "~\\.claude\\.credentials.json",
    "~/.codex/auth.json",
    "/Users/me/.local/share/opencode/auth.json",
    "~/.gemini/google_accounts.json",
    "/Users/me/Library/Keychains/login.keychain-db",
    "~/Library/Keychains/ABC/keychain-2.db",
    "C:\\Users\\me\\AppData\\Roaming\\Microsoft\\Credentials\\ABCDEF",
    "C:\\Users\\me\\AppData\\Roaming\\Microsoft\\Protect\\S-1-5\\key",
    "~/Library/Application Support/Google/Chrome/Default/Cookies",
    "~/Library/Application Support/Cursor/Local Storage/leveldb/000003.log",
    "~/.ssh/id_ed25519",
    "~/.netrc",
    "~/.config/app/access_token.txt",
    "~/.config/app/client_secret.json",
    "~/.appstoreconnect/private_keys/AuthKey_X.p8",
  ];
  for (const p of denied) {
    assert.notEqual(checkSafePath(p), null, `应该拒绝：${p}`);
    assert.throws(() => assertSafePath(p));
  }
});

test("插件真正要读写的路径都放行", () => {
  const allowed = [
    paths.claudeRatelimits("macos"),
    paths.claudeRatelimits("windows"),
    paths.claudeSettings("macos"),
    paths.geminiRatelimits("linux"),
    paths.codexSessions("windows"),
    paths.codexArchived("macos"),
    "/Users/me/.codex/sessions/2026/12/14/rollout-2026-12-14T15-09-50-0199a1b2-c3d4.jsonl",
    "C:\\Users\\me\\.claude\\p2pcli-statusline.ps1",
    "/Users/me/.claude/p2pcli-statusline.sh",
    "/Users/me/.claude/.p2pcli-statusline-prev.cmd",
    "/Users/me/.claude/settings.json.p2pcli.bak",
  ];
  for (const p of allowed) assert.equal(checkSafePath(p), null, `应该放行：${p}`);
});

/** 列出 src 下所有源码（不含测试、不含黑名单本身） */
function sourceFiles(dir: URL, prefix = ""): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    if (name.endsWith(".test.ts") || name === "safety.ts") continue;
    if (/\.(ts|tsx)$/.test(name)) out.push(prefix + name);
    else if (!name.includes(".")) out.push(...sourceFiles(new URL(`${name}/`, dir), `${prefix}${name}/`));
  }
  return out;
}

test("源码里没有联网、读凭据的写法", () => {
  const srcDir = new URL("../", import.meta.url);
  const files = sourceFiles(srcDir);
  assert.ok(files.length > 5, "应该扫到 src 下的源码");
  const banned = [
    "fetch(",
    "xmlhttprequest",
    "websocket",
    "eventsource",
    "sendbeacon",
    "oauth_creds",
    "access_token",
    "refresh_token",
    "localstorage",
    "keychain",
    "credentialmanager",
    "cookies.sqlite",
    ".credentials.json",
    "auth.json",
    "window.parent.postmessage",
  ];
  for (const file of files) {
    const code = readFileSync(new URL(file, srcDir), "utf8")
      .split("\n")
      .filter((line) => !line.trim().startsWith("//") && !line.trim().startsWith("*"))
      .join("\n")
      .toLowerCase();
    for (const b of banned) assert.equal(code.includes(b), false, `src/${file} 里不能出现 ${b}`);
  }
});
