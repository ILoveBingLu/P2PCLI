// 在一台设备上装 Claude statusLine 钩子：先只读算出要改什么给用户看，用户点确认后再写。
// settings.json 用 fs.edit（拿整份原文当 old）改，期间文件被别人改过会报 conflict，不会盖掉别人的修改。

import { isP2PError, type Device } from "@p2pcli/plugin-sdk";
import { io, listOptional } from "./device-io.ts";
import { HOOK_FILES, planClaudeHook, type HookPlan } from "./quota/hook.ts";
import { join, paths } from "./quota/paths.ts";

export type PrepareResult = { ok: true; plan: HookPlan } | { ok: false; error: string };

/** 只读：列 ~/.claude、读 settings.json，算出计划 */
export async function prepareHook(device: Device): Promise<PrepareResult> {
  const dir = await listOptional(device.id, paths.claudeDir(device.platform));
  if (!dir) {
    return { ok: false, error: "这台电脑上没有 ~/.claude 目录。先在那台电脑上运行一次 Claude Code，再来配置。" };
  }
  const names = dir.entries.filter((e) => !e.dir).map((e) => e.name);
  let settingsText: string | null = null;
  if (names.includes(HOOK_FILES.settings)) {
    // 文件在却读不了（不是文本、太大）就不动它
    try {
      settingsText = (await io.read(device.id, join(device.platform, dir.path, HOOK_FILES.settings))).text;
    } catch (e) {
      if (isP2PError(e) && e.code !== "failed" && e.code !== "invalid_argument") throw e;
      return { ok: false, error: `读不了 settings.json，没有改它：${e instanceof Error ? e.message : String(e)}` };
    }
  }
  return planClaudeHook({ platform: device.platform, claudeDir: dir.path, existingNames: names, settingsText });
}

export type ApplyResult =
  | { ok: true; plan: HookPlan }
  /** settings.json 在确认以后被改过，statusLine 也变了：要用户重新看一遍 */
  | { ok: false; changed: HookPlan | null; error: string };

/**
 * 按用户确认过的计划写：备份 → 原命令 → 钩子脚本 → 最后改 settings.json。
 * settings.json 冲突时重新读、重新算，statusLine 没变就接着改（最多试 3 次）；变了就停下让用户重看。
 */
export async function applyHook(device: Device, approved: HookPlan): Promise<ApplyResult> {
  let plan = approved;
  if (plan.writeBackup && plan.settingsOldText !== null) await io.write(device.id, plan.backupPath, plan.settingsOldText);
  if (plan.prevCmdText !== null) await io.write(device.id, plan.prevCmdPath, plan.prevCmdText);
  await io.write(device.id, plan.scriptPath, plan.scriptText);

  for (let attempt = 0; attempt < 3; attempt++) {
    if (plan.settingsUnchanged) return { ok: true, plan };
    try {
      if (plan.settingsOldText === null || plan.settingsOldText === "") {
        // 原来没有（或是空文件）：整个写一份新的
        await io.write(device.id, plan.settingsPath, plan.settingsNewText);
      } else {
        await io.edit(device.id, plan.settingsPath, plan.settingsOldText, plan.settingsNewText);
      }
      return { ok: true, plan };
    } catch (e) {
      // conflict：写的时候被改了；invalid_argument：读完到写之间被改了，原文对不上
      if (!isP2PError(e) || (e.code !== "conflict" && e.code !== "invalid_argument")) throw e;
      const again = await prepareHook(device);
      if (!again.ok) return { ok: false, changed: null, error: again.error };
      if (again.plan.existingCommand !== approved.existingCommand) {
        return { ok: false, changed: again.plan, error: "settings.json 里的 statusLine 刚被别的程序改了，请重新确认要改的内容。" };
      }
      plan = again.plan;
    }
  }
  return { ok: false, changed: null, error: "settings.json 一直在被别的程序改，试了 3 次都没改成，稍后再试。" };
}
