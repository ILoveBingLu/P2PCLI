import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync } from "node:fs";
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

function makeModule(id, overrides = {}) {
  return {
    id,
    name: id === "external_sync" ? "外置加密同步与二次验证" : "跨机 Agent 配额总览",
    summary: "summary",
    risk_notice: "risk notice",
    default_enabled: false,
    platforms: { desktop: true, mobile: true },
    capabilities: {
      background_tasks: id === "external_sync",
      network_access: true,
      local_file_read: true,
    },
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

test("optional module helpers hide entries completely when disabled and respect platform caps", () => {
  const disabledAll = [makeModule("external_sync"), makeModule("agent_quota")];
  assert.deepEqual(enabledOptionalModules(disabledAll, false), []);
  assert.deepEqual(enabledOptionalModules(disabledAll, true), []);
  assert.equal(shouldShowModuleSection(disabledAll, false), false);
  assert.equal(shouldShowModuleSection(disabledAll, true), false);
  assert.equal(resolveActiveModuleId("external_sync", disabledAll, false), null);

  const desktopOnly = [
    makeModule("external_sync", {
      enabled: true,
      platforms: { desktop: true, mobile: false },
    }),
    makeModule("agent_quota", { enabled: false }),
  ];
  assert.equal(modulePlatformSupported(desktopOnly[0], false), true);
  assert.equal(modulePlatformSupported(desktopOnly[0], true), false);
  assert.equal(shouldShowModuleSection(desktopOnly, false), true);
  assert.equal(shouldShowModuleSection(desktopOnly, true), false);
  assert.equal(resolveActiveModuleId("external_sync", desktopOnly, false), "external_sync");
  assert.equal(resolveActiveModuleId("external_sync", desktopOnly, true), null);
});

test("risk confirmation helper triggers only on first unacknowledged enable", () => {
  const fresh = makeModule("external_sync");
  assert.equal(needsRiskConfirmation(fresh, true), true);
  assert.equal(needsRiskConfirmation(fresh, false), false);

  const acked = makeModule("external_sync", { risk_acknowledged: true });
  assert.equal(needsRiskConfirmation(acked, true), false);

  const alreadyOn = makeModule("external_sync", { enabled: true });
  assert.equal(needsRiskConfirmation(alreadyOn, true), false);
});

test("frontend entrypoints isolate optional modules behind React.lazy and ErrorBoundary", () => {
  const mustNotImportPanels = [
    "app/src/App.tsx",
    "app/src/components/ConnectionSidebar.tsx",
    "app/src/mobile/MobileApp.tsx",
    "app/src/mobile/HomeScreen.tsx",
  ];
  for (const rel of mustNotImportPanels) {
    const src = readFileSync(path.join(root, rel), "utf8");
    assert.equal(
      /ExternalSyncPanel|AgentQuotaPanel/.test(src),
      false,
      `${rel} must not statically import optional module panels`,
    );
  }

  const registry = readFileSync(path.join(root, "app/src/modules/registry.ts"), "utf8");
  assert.match(registry, /external_sync:\s*\(\)\s*=>\s*import\("\.\/externalSync\/ExternalSyncPanel"\)/);
  assert.match(registry, /agent_quota:\s*\(\)\s*=>\s*import\("\.\/agentQuota\/AgentQuotaPanel"\)/);
  assert.match(registry, /lazy\(loaders\[id\]\)/);

  const hostPanel = readFileSync(path.join(root, "app/src/modules/ModuleHostPanel.tsx"), "utf8");
  assert.match(hostPanel, /<ModuleErrorBoundary\b/);
  assert.match(hostPanel, /<Suspense\b/);

  const settingsSection = readFileSync(
    path.join(root, "app/src/components/OptionalModulesSection.tsx"),
    "utf8",
  );
  // Switch 不得设 isDisabled（避免点击切换时焦点丢失），且弹窗需条件挂载
  assert.doesNotMatch(settingsSection, /<Switch[\s\S]*?isDisabled/);
  assert.match(settingsSection, /\{riskConfirm\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
  assert.match(settingsSection, /\{purgeConfirm\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);

  const overview = readFileSync(path.join(root, "app/src/modules/ModuleSlotOverview.tsx"), "utf8");
  assert.match(overview, /\{confirmPurge\s*&&\s*\([\s\S]*?<AlertDialog\s+open/);
});

test("rust host registry keeps all optional modules disabled by default and uses async tauri commands", () => {
  const modulesRs = readFileSync(path.join(root, "crates/core/src/modules.rs"), "utf8");
  const defaults = [...modulesRs.matchAll(/default_enabled:\s*(true|false)/g)].map((m) => m[1]);
  assert.ok(defaults.length >= 2, "expected descriptors in modules.rs");
  assert.ok(defaults.every((v) => v === "false"), "all optional modules must default_enabled: false");

  const tauriModules = readFileSync(path.join(root, "app/src-tauri/src/modules.rs"), "utf8");
  assert.match(tauriModules, /pub\(crate\)\s+async\s+fn\s+modules_set_enabled/);
  assert.match(tauriModules, /pub\(crate\)\s+async\s+fn\s+modules_purge_data/);
});

test("production Vite bundle splits optional module panels into lazy chunks absent from main entry", () => {
  const assetsDir = path.join(root, "app/dist/assets");
  if (!existsSync(assetsDir)) {
    const res = spawnSync("pnpm", ["run", "build:web"], {
      cwd: root,
      encoding: "utf8",
      shell: process.platform === "win32",
    });
    assert.equal(res.status, 0, res.stderr || res.stdout);
  }
  const files = readdirSync(assetsDir);
  const externalSyncChunk = files.find((f) => /^ExternalSyncPanel-.*\.js$/.test(f));
  const agentQuotaChunk = files.find((f) => /^AgentQuotaPanel-.*\.js$/.test(f));
  const mainEntry = files.find((f) => /^index-.*\.js$/.test(f));

  assert.ok(externalSyncChunk, `missing lazy ExternalSyncPanel chunk in ${files.join(", ")}`);
  assert.ok(agentQuotaChunk, `missing lazy AgentQuotaPanel chunk in ${files.join(", ")}`);
  assert.ok(mainEntry, "missing main index-*.js bundle");

  const mainCode = readFileSync(path.join(assetsDir, mainEntry), "utf8");
  assert.equal(
    mainCode.includes("宿主隔离插槽已就绪"),
    false,
    "main bundle must not inline optional module panel body",
  );
});

test("all HeroUI v3 Switch and Checkbox controls wrap interactive Control inside Content", () => {
  const walkTsx = (dir, out = []) => {
    for (const ent of readdirSync(dir, { withFileTypes: true })) {
      const p = path.join(dir, ent.name);
      if (ent.isDirectory()) walkTsx(p, out);
      else if (ent.name.endsWith(".tsx")) out.push(p);
    }
    return out;
  };
  const targets = [
    ...walkTsx(path.join(root, "app/src/modules")),
    path.join(root, "app/src/components/OptionalModulesSection.tsx"),
    path.join(root, "app/src/components/FleetVersionSection.tsx"),
  ];
  for (const filePath of targets) {
    const src = readFileSync(filePath, "utf8");
    const rel = path.relative(root, filePath);
    for (const kind of ["Switch", "Checkbox"]) {
      const re = new RegExp(`<${kind}\\b[\\s\\S]*?<\\/${kind}>`, "g");
      let m;
      while ((m = re.exec(src))) {
        const block = m[0];
        const contentStart = block.indexOf(`<${kind}.Content`);
        const contentEnd = block.indexOf(`</${kind}.Content>`);
        const controlStart = block.indexOf(`<${kind}.Control`);
        assert.ok(
          contentStart !== -1 && contentEnd !== -1,
          `${rel} ${kind} must render <${kind}.Content> (otherwise React Aria click handler is unbound)`,
        );
        assert.ok(
          controlStart > contentStart && controlStart < contentEnd,
          `${rel} ${kind}.Control must be nested inside <${kind}.Content>`,
        );
        if (kind === "Switch") {
          assert.equal(
            /\bisDisabled\b/.test(block),
            false,
            `${rel} Switch must not use isDisabled`,
          );
        }
      }
    }
  }
});
