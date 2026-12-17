// Claude statusLine 钩子计划、命令拼写、展示函数的单元测试。
// 钩子部分照 canary 的 claude_statusline_installer_chains_existing_hook_idempotently。
// 运行：node --test plugins/agent-quota/src/quota/*.test.ts（只在另外两台电脑上跑）

import assert from "node:assert/strict";
import test from "node:test";
import { HOOK_FILES, planClaudeHook, UNIX_HOOK_SCRIPT, WINDOWS_HOOK_SCRIPT } from "./hook.ts";
import { CODEX_RPC_LINES, isRpcReplyLine, shQuote, psQuote, tailCommand, tier1ProbeCommand, NOT_FOUND_MARKER } from "./commands.ts";
import { clampPercent, groupWindowsByModelGroup, quotaBarSeverity, remainingPercent, resetText, windowGroupIsUntouched } from "./view.ts";

test("钩子：串联原有 statusLine，保留其他设置，备份原文件", () => {
  const settings = JSON.stringify({ model: "fable", statusLine: { type: "command", command: 'cat > "/tmp/prev-called.txt"' } }, null, 2);
  const r = planClaudeHook({ platform: "macos", claudeDir: "/Users/me/.claude", existingNames: ["settings.json"], settingsText: settings });
  assert.equal(r.ok, true);
  if (!r.ok) return;
  const p = r.plan;
  assert.equal(p.chainedExisting, true);
  assert.equal(p.alreadyConfigured, false);
  assert.equal(p.writeBackup, true);
  assert.equal(p.prevCmdText, 'cat > "/tmp/prev-called.txt"');
  assert.equal(p.prevCmdPath, "/Users/me/.claude/.p2pcli-statusline-prev.cmd");
  assert.equal(p.scriptPath, "/Users/me/.claude/p2pcli-statusline.sh");
  assert.equal(p.newCommand, "/bin/sh '/Users/me/.claude/p2pcli-statusline.sh'");
  const next = JSON.parse(p.settingsNewText) as { model: string; statusLine: { type: string; command: string } };
  assert.equal(next.model, "fable");
  assert.deepEqual(next.statusLine, { type: "command", command: p.newCommand });
  assert.equal(p.scriptText, UNIX_HOOK_SCRIPT);
});

test("钩子：第二次装是幂等的，不覆盖记下的原命令、不再备份", () => {
  const first = planClaudeHook({
    platform: "macos",
    claudeDir: "/Users/me/.claude",
    existingNames: ["settings.json"],
    settingsText: JSON.stringify({ statusLine: { type: "command", command: "echo hi" } }),
  });
  assert.ok(first.ok);
  if (!first.ok) return;
  const second = planClaudeHook({
    platform: "macos",
    claudeDir: "/Users/me/.claude",
    existingNames: ["settings.json", HOOK_FILES.backup, HOOK_FILES.prevCmd, HOOK_FILES.unixScript],
    settingsText: first.plan.settingsNewText,
  });
  assert.ok(second.ok);
  if (!second.ok) return;
  assert.equal(second.plan.alreadyConfigured, true);
  assert.equal(second.plan.chainedExisting, true);
  assert.equal(second.plan.prevCmdText, null);
  assert.equal(second.plan.writeBackup, false);
  assert.equal(second.plan.settingsUnchanged, true);
});

test("钩子：没有 settings.json 就新建；坏 JSON、不是对象就不动", () => {
  const fresh = planClaudeHook({ platform: "linux", claudeDir: "/home/me/.claude", existingNames: [], settingsText: null });
  assert.ok(fresh.ok);
  if (fresh.ok) {
    assert.equal(fresh.plan.settingsOldText, null);
    assert.equal(fresh.plan.writeBackup, false);
    assert.equal(fresh.plan.chainedExisting, false);
  }
  assert.equal(planClaudeHook({ platform: "macos", claudeDir: "/x", existingNames: ["settings.json"], settingsText: "{bad" }).ok, false);
  assert.equal(planClaudeHook({ platform: "macos", claudeDir: "/x", existingNames: ["settings.json"], settingsText: "[1,2]" }).ok, false);
});

test("钩子：Windows 用 PowerShell 跑 .ps1", () => {
  const r = planClaudeHook({ platform: "windows", claudeDir: "C:\\Users\\me\\.claude", existingNames: [], settingsText: "{}" });
  assert.ok(r.ok);
  if (!r.ok) return;
  assert.equal(r.plan.scriptPath, "C:\\Users\\me\\.claude\\p2pcli-statusline.ps1");
  assert.equal(r.plan.newCommand, 'powershell -NoProfile -ExecutionPolicy Bypass -File "C:\\Users\\me\\.claude\\p2pcli-statusline.ps1"');
  assert.equal(r.plan.scriptText, WINDOWS_HOOK_SCRIPT);
});

test("命令：引号转义、找不到 CLI 的标记、读文件尾巴", () => {
  assert.equal(shQuote("it's"), `'it'"'"'s'`);
  assert.equal(psQuote("it's"), "'it''s'");
  // 弯单引号在 PowerShell 里也算单引号，不双写就能逃出引号
  assert.equal(psQuote("a\u2019; rm x"), "'a\u2019\u2019; rm x'");
  const agy = tier1ProbeCommand("antigravity", "macos", [["HTTPS_PROXY", "http://127.0.0.1:7890"]]);
  assert.ok(agy.startsWith("/bin/sh -c '"));
  assert.ok(agy.includes("usage --json"));
  assert.ok(agy.includes(NOT_FOUND_MARKER));
  assert.ok(agy.includes("HTTPS_PROXY="));
  const codexWin = tier1ProbeCommand("codex", "windows");
  assert.ok(codexWin.includes("app-server --stdio"));
  assert.ok(codexWin.includes("taskkill"));
  assert.ok(tier1ProbeCommand("codex", "linux").includes("account/rateLimits/read"));
  assert.equal(tailCommand("linux", "/home/me/a b.jsonl", 100), "tail -c 100 '/home/me/a b.jsonl'");
  assert.ok(tailCommand("windows", "C:\\x.jsonl").includes("'C:\\x.jsonl'"));
  assert.equal(isRpcReplyLine(CODEX_RPC_LINES[2]!), true);
  assert.equal(isRpcReplyLine('{"id":2,"result":{}}'), true);
  assert.equal(isRpcReplyLine('{"id":1,"result":{}}'), false);
  assert.equal(isRpcReplyLine("not json"), false);
});

test("展示：颜色档、百分比、分组排序、重置文字", () => {
  const NOW = 1_797_350_000;
  assert.equal(quotaBarSeverity(20), "normal");
  assert.equal(quotaBarSeverity(75), "warn");
  assert.equal(quotaBarSeverity(90), "high");
  assert.equal(clampPercent(120), 100);
  assert.equal(clampPercent(-5), 0);
  assert.equal(remainingPercent(21.4), 78.6);
  assert.equal(remainingPercent(120), 0);

  const grouped = groupWindowsByModelGroup([
    { group: "Claude and GPT models", minutes: 300, used_percent: 0, resets_at: null },
    { group: "Claude and GPT models", minutes: 10080, used_percent: 0, resets_at: null },
    { group: "Gemini Models", minutes: 300, used_percent: 5.1, resets_at: NOW + 3600 },
    { group: "Gemini Models", minutes: 10080, used_percent: 12.4, resets_at: NOW + 5 * 86400 },
  ]);
  assert.equal(grouped.length, 2);
  assert.equal(grouped[0]!.groupName, "Gemini Models");
  assert.equal(windowGroupIsUntouched(grouped[0]!.windows), false);
  assert.equal(windowGroupIsUntouched(grouped[1]!.windows), true);

  assert.equal(resetText({ minutes: 300, used_percent: 0, resets_at: null }, NOW), "未消耗");
  assert.equal(resetText({ minutes: 300, used_percent: 3, resets_at: NOW + 3 * 3600 + 20 * 60 }, NOW), "3 小时 20 分后重置");
});
