import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { planTabClose } from "../app/src/lib/closeTabTarget.ts";
import { dedupeNearby, disambiguateLabels } from "../app/src/lib/deviceList.ts";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const read = (rel) => fs.readFileSync(path.join(root, rel), "utf8");

const remoteA = { name: "Office-Win", platform: "windows" };
const localInfo = { name: "My-Mac", platform: "macos" };

test("Bug 4: closing the last live terminal tab returns to that device's session list", () => {
  const closedTab = { key: 7, connId: 3, info: remoteA, code: "123456789", state: "open" };
  const plan = planTabClose({
    closedTab,
    remainingTabs: [],
    currentSessionTarget: null,
    localConnId: 1,
  });
  assert.deepEqual(plan, {
    shouldDisconnect: false,
    nextSessionTarget: { connId: 3, info: remoteA, code: "123456789" },
    refreshSessions: true,
  });
});

test("Bug 4: closing the last local tab returns to local session list even when exited/closed", () => {
  const closedTab = { key: 1, connId: 1, info: localInfo, code: null, state: "closed" };
  const plan = planTabClose({
    closedTab,
    remainingTabs: [],
    currentSessionTarget: null,
    localConnId: 1,
  });
  assert.deepEqual(plan, {
    shouldDisconnect: false,
    nextSessionTarget: { connId: 1, info: localInfo, code: null },
    refreshSessions: true,
  });
});

test("Bug 4: closing a dead remote tab disconnects and does not leave a stale session target", () => {
  const closedTab = { key: 9, connId: 4, info: remoteA, code: null, state: "closed" };
  const plan = planTabClose({
    closedTab,
    remainingTabs: [],
    currentSessionTarget: null,
    localConnId: 1,
  });
  assert.deepEqual(plan, {
    shouldDisconnect: true,
    nextSessionTarget: null,
    refreshSessions: false,
  });
});

test("Bug 4: closing one tab with siblings or an existing session target preserves workspace state", () => {
  const tab1 = { key: 1, connId: 3, info: remoteA, code: "123456789", state: "open" };
  const tab2 = { key: 2, connId: 4, info: remoteA, code: null, state: "open" };

  assert.deepEqual(
    planTabClose({
      closedTab: tab2,
      remainingTabs: [tab1],
      currentSessionTarget: null,
      localConnId: 1,
    }),
    {
      shouldDisconnect: true,
      nextSessionTarget: null,
      refreshSessions: false,
    },
  );

  const existingTarget = { connId: 3, info: remoteA, code: "123456789" };
  assert.deepEqual(
    planTabClose({
      closedTab: tab1,
      remainingTabs: [],
      currentSessionTarget: existingTarget,
      localConnId: 1,
    }),
    {
      shouldDisconnect: false,
      nextSessionTarget: existingTarget,
      refreshSessions: false,
    },
  );
});

test("Bug 2: dedupeNearby collapses duplicate endpoint_id and hides offline same-name ghosts", () => {
  const input = [
    { endpoint_id: "self0000", name: "My-Mac", platform: "macos", online: true, addrs: ["192.168.1.5:7788"] },
    { endpoint_id: "aaaa1111", name: "Work-PC", platform: "windows", online: false, addrs: [] },
    { endpoint_id: "aaaa1111", name: "Work-PC", platform: "windows", online: true, addrs: ["192.168.1.10:7788"] },
    { endpoint_id: "bbbb2222", name: "Work-PC", platform: "windows", online: false, addrs: [] },
    { endpoint_id: "cccc3333", name: "Work-PC", platform: "macos", online: false, addrs: [] },
    { endpoint_id: "dddd4444", name: "Spare-Linux", platform: "linux", online: false, addrs: [] },
  ];
  const deduped = dedupeNearby(input, "self0000");
  assert.deepEqual(
    deduped.map((d) => [d.endpoint_id, d.online]),
    [
      ["aaaa1111", true],
      ["cccc3333", false],
      ["dddd4444", false],
    ],
  );
});

test("Bug 2: disambiguateLabels appends short endpoint_id suffix only on collisions", () => {
  const labels = disambiguateLabels(
    [
      { endpoint_id: "abcdef123456", label: "Mac Studio" },
      { endpoint_id: "998877665544", label: "Mac Studio" },
      { endpoint_id: "112233445566", label: "Windows Dev" },
    ],
    (item) => item.label,
  );
  assert.equal(labels.get("abcdef123456"), "Mac Studio · abcdef");
  assert.equal(labels.get("998877665544"), "Mac Studio · 998877");
  assert.equal(labels.get("112233445566"), "Windows Dev");
});

test("Bug 1: HeroUI modal & ContextMenu contracts prevent stuck backdrop overlay", () => {
  const contextMenu = read("app/src/components/ContextMenu.tsx");
  assert.match(contextMenu, /window\.setTimeout\(/);
  assert.doesNotMatch(contextMenu, /if\s*\(!item\)\s*return;\s*close\(\);\s*item\.onAction\(\)/);

  const dialog = read("app/src/components/ui/dialog.tsx");
  assert.match(dialog, /if\s*\(!open\)\s*return\s+null;/);
  assert.match(dialog, /onContextMenu=\{/);

  const alertDialog = read("app/src/components/ui/alert-dialog.tsx");
  assert.match(alertDialog, /if\s*\(!open\)\s*return\s+null;/);
  assert.match(alertDialog, /onContextMenu=\{/);

  const remarkDialog = read("app/src/components/RemarkDialog.tsx");
  assert.match(remarkDialog, /if \(mounted\.current\) setSaving\(false\)/);
  assert.match(remarkDialog, /event\.stopPropagation\(\)/);
  assert.match(remarkDialog, /onPress=\{/);

  for (const rel of [
    "app/src/components/ConnectionSidebar.tsx",
    "app/src/components/DeviceSessions.tsx",
    "app/src/components/RemoteSessions.tsx",
  ]) {
    const src = read(rel);
    assert.match(src, /remarkTarget\s*&&\s*\(/, `${rel} should conditionally mount RemarkDialog`);
  }

  const appTsx = read("app/src/App.tsx");
  assert.match(appTsx, /\{pasteRelayImport\s*&&\s*\(/);
  assert.match(appTsx, /\{pastePasscode\s*&&\s*\(/);
});

test("Bug 3 & Bug 4 UI contracts: endpoint-only devices and mobile terminal close", () => {
  const sidebar = read("app/src/components/ConnectionSidebar.tsx");
  assert.match(sidebar, /entry\.code\s*\|\|\s*entry\.endpoint_id/);
  assert.match(sidebar, /lanOnline\.has\(device\.endpoint_id\)\s*\|\|\s*!device\.code/);
  assert.match(sidebar, /\.\.\.\(device\.code\s*\?\s*\[\{\s*id:\s*"copy"/);

  const cards = read("app/src/components/DeviceCards.tsx");
  assert.match(cards, /lanOnline\.has\(device\.endpoint_id\)\s*\|\|\s*!device\.code/);
  assert.match(cards, /dedupeNearby\(ov\?\.nearby \?\? \[\], selfId\)/);

  const mobileApp = read("app/src/mobile/MobileApp.tsx");
  assert.match(mobileApp, /const closeTerminal = \(key: number\) =>[\s\S]*?prev\?\.name !== "device"/);
  assert.match(mobileApp, /nav\.replace\(\{\s*name:\s*"device",\s*endpointId:\s*closed\.endpointId\s*\}\)/);
  assert.match(mobileApp, /if \(!recent\.code\)/);
});
