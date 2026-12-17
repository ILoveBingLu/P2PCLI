// 插件宿主（从 canary 分支的可选子模块框架挑过来）的前端约定：
// 默认全关、只有桌面端显示、界面挂在出错隔离边界里、开关不禁用、确认弹窗按需挂载。
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  enabledOptionalModules,
  modulePlatformSupported,
  needsRiskConfirmation,
  resolveActiveModuleId,
  shouldShowModuleSection,
} from "../app/src/lib/optionalModules.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel) => readFileSync(path.join(root, rel), "utf8");

function makeModule(id, overrides = {}) {
  return {
    id,
    name: `插件 ${id}`,
    summary: "summary",
    risk_notice: "risk notice",
    default_enabled: false,
    platforms: { desktop: true, mobile: false },
    capabilities: { background_tasks: true, network_access: false, local_file_read: true },
    enabled: false,
    risk_acknowledged: false,
    state: "stopped",
    active_tasks: 0,
    started_at: null,
    updated_at: null,
    last_error: null,
    data_exists: false,
    data_bytes: 0,
    host_running: true,
    ...overrides,
  };
}

test("plugin helpers hide disabled plugins and plugins for other platforms", () => {
  const disabledAll = [makeModule("com.example.a"), makeModule("com.example.b")];
  assert.deepEqual(enabledOptionalModules(disabledAll, false), []);
  assert.equal(shouldShowModuleSection(disabledAll, false), false);
  assert.equal(resolveActiveModuleId("com.example.a", disabledAll, false), null);

  const desktopOnly = [makeModule("com.example.a", { enabled: true }), makeModule("com.example.b")];
  assert.equal(modulePlatformSupported(desktopOnly[0], false), true);
  assert.equal(modulePlatformSupported(desktopOnly[0], true), false);
  assert.equal(shouldShowModuleSection(desktopOnly, false), true);
  assert.equal(shouldShowModuleSection(desktopOnly, true), false);
  assert.equal(resolveActiveModuleId("com.example.a", desktopOnly, false), "com.example.a");
  assert.equal(resolveActiveModuleId("com.example.a", desktopOnly, true), null);
});

test("risk confirmation shows only on the first unacknowledged enable", () => {
  const fresh = makeModule("com.example.a");
  assert.equal(needsRiskConfirmation(fresh, true), true);
  assert.equal(needsRiskConfirmation(fresh, false), false);
  assert.equal(needsRiskConfirmation(makeModule("com.example.a", { risk_acknowledged: true }), true), false);
  assert.equal(needsRiskConfirmation(makeModule("com.example.a", { enabled: true }), true), false);
  assert.equal(needsRiskConfirmation(makeModule("com.example.a", { risk_notice: "  " }), true), false);
});

test("plugin panels render inside an error boundary and dialogs mount only when open", () => {
  const hostPanel = read("app/src/modules/ModuleHostPanel.tsx");
  assert.match(hostPanel, /<ModuleErrorBoundary\b/);
  assert.match(hostPanel, /<Suspense\b/);
  assert.match(read("app/src/modules/registry.ts"), /lazy\(load\)/);

  const settingsSection = read("app/src/components/OptionalModulesSection.tsx");
  assert.match(settingsSection, /\{riskConfirm\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
  assert.match(settingsSection, /\{purgeConfirm\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
  assert.match(read("app/src/modules/ModuleSlotOverview.tsx"), /\{confirmPurge\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
});

test("the plugins settings tab is desktop only", () => {
  const settings = read("app/src/components/SettingsPage.tsx");
  assert.match(settings, /id: "modules"/);
  const mobile = settings.match(/const MOBILE_SECTIONS = \[([^\]]*)\]/);
  assert.ok(mobile, "MOBILE_SECTIONS not found");
  assert.doesNotMatch(mobile[1], /"modules"/);
});

test("plugin toggles and purges are async tauri commands", () => {
  const tauriModules = read("app/src-tauri/src/modules.rs");
  assert.match(tauriModules, /pub\(crate\)\s+async\s+fn\s+modules_set_enabled/);
  assert.match(tauriModules, /pub\(crate\)\s+async\s+fn\s+modules_purge_data/);
});

test("HeroUI v3 Switch controls in plugin UI sit inside Content and are never disabled", () => {
  const walk = (dir, out = []) => {
    for (const ent of readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, ent.name);
      if (ent.isDirectory()) walk(p, out);
      else if (ent.name.endsWith(".tsx")) out.push(p);
    }
    return out;
  };
  const targets = [...walk(path.join(root, "app/src/modules")), path.join(root, "app/src/components/OptionalModulesSection.tsx")];
  for (const filePath of targets) {
    const src = readFileSync(filePath, "utf8");
    const rel = path.relative(root, filePath);
    const re = /<Switch\b[\s\S]*?<\/Switch>/g;
    let m;
    while ((m = re.exec(src))) {
      const block = m[0];
      const contentStart = block.indexOf("<Switch.Content");
      const contentEnd = block.indexOf("</Switch.Content>");
      const controlStart = block.indexOf("<Switch.Control");
      assert.ok(contentStart !== -1 && contentEnd !== -1, `${rel} Switch must render <Switch.Content>`);
      assert.ok(controlStart > contentStart && controlStart < contentEnd, `${rel} Switch.Control must sit inside Switch.Content`);
      assert.equal(/\bisDisabled\b/.test(block), false, `${rel} Switch must not use isDisabled`);
    }
  }
});

test("plugin iframes are sandboxed without allow-same-origin", () => {
  const frame = read("app/src/plugins/PluginFrame.tsx");
  const sandbox = frame.match(/const SANDBOX = "([^"]*)"/);
  assert.ok(sandbox, "SANDBOX constant not found");
  assert.equal(sandbox[1], "allow-scripts allow-forms allow-popups");
  assert.doesNotMatch(sandbox[1], /allow-same-origin/);
  const iframe = frame.match(/<iframe\b[\s\S]*?\/>/);
  assert.ok(iframe, "iframe not found");
  assert.match(iframe[0], /sandbox=\{SANDBOX\}/);
  assert.doesNotMatch(iframe[0], /allow-same-origin/);
});

test("the plugin bridge only accepts messages from its own iframe", () => {
  const frame = read("app/src/plugins/PluginFrame.tsx");
  assert.match(frame, /e\.source\s*!==\s*win\)\s*return/);
  assert.match(frame, /isChannelMessage\(e\.data\)/);
  // 卸下时取消还没结束的调用
  assert.match(frame, /pluginApi\.cancel\(callId\)/);
});

test("the plugin gate dialog is mounted once, desktop only", () => {
  const app = read("app/src/App.tsx");
  assert.equal(app.match(/<GateDialog\b/g)?.length, 1);
  assert.match(app, /!isMobile && <GateDialog \/>/);
});
