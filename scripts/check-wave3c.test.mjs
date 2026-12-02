import assert from "node:assert/strict";
import { test } from "node:test";
import {
  buildConnectPasscode,
  parseConnectPasscode,
} from "../app/src/lib/passcode.ts";
import {
  clampPipOpacity,
  cycleScreenTab,
  removeScreenTab,
  reorderScreenTabs,
  shouldDetachFromDrag,
  upsertScreenTab,
} from "../app/src/lib/screenTabs.ts";

test("buildConnectPasscode and parseConnectPasscode roundtrip labeled Chinese and English formats", () => {
  const built = buildConnectPasscode("246813579", "ankab7");
  assert.equal(built, "P2PCLI 连接口令\n设备码: 246-813-579\n密码: ankab7");

  assert.deepEqual(parseConnectPasscode(built), {
    target: "246813579",
    password: "ankab7",
    kind: "labeled_text",
    label: "246-813-579",
  });

  assert.deepEqual(
    parseConnectPasscode("Device Code: 123 456 789\nPassword: My.Pass_1"),
    {
      target: "123456789",
      password: "My.Pass_1",
      kind: "labeled_text",
      label: "123-456-789",
    },
  );
});

test("parseConnectPasscode supports p2pcli://pair links and compact inline pairs", () => {
  assert.deepEqual(
    parseConnectPasscode("p2pcli://pair?code=987654321&pw=secret9&id=ab&name=StudioMac"),
    {
      target: "987654321",
      password: "secret9",
      kind: "pair_link",
      label: "StudioMac",
    },
  );

  assert.deepEqual(parseConnectPasscode("123-456-789/ankab7"), {
    target: "123456789",
    password: "ankab7",
    kind: "inline_pair",
    label: "123-456-789",
  });

  assert.deepEqual(parseConnectPasscode("123456789  xy9876"), {
    target: "123456789",
    password: "xy9876",
    kind: "inline_pair",
    label: "123-456-789",
  });
});

test("parseConnectPasscode rejects false positives and unrelated clipboard text", () => {
  assert.equal(parseConnectPasscode(""), null);
  assert.equal(parseConnectPasscode("123456789"), null);
  assert.equal(parseConnectPasscode("123-456-7890"), null);
  assert.equal(parseConnectPasscode("p2pcli://relay?url=https://relay.example.com"), null);
  assert.equal(parseConnectPasscode("p2pcli://connect?id=abc&hints=1.2.3.4:7788"), null);
  assert.equal(parseConnectPasscode("https://example.com/123456789/ankab7"), null);
  assert.equal(parseConnectPasscode("2026-12-02 14:30:00 info"), null);
  assert.equal(parseConnectPasscode("x".repeat(600)), null);
});

test("screenTabs manages tab insertion, removal fallback, reordering, cycling, drag detach, and PiP opacity", () => {
  const tabA = { endpoint_id: "ep-a", name: "Mac mini", platform: "macos" };
  const tabB = { endpoint_id: "ep-b", name: "Win PC", platform: "windows" };
  const tabC = { endpoint_id: "ep-c", name: "Linux Box", platform: "linux" };

  let tabs = upsertScreenTab([], tabA);
  tabs = upsertScreenTab(tabs, tabB);
  tabs = upsertScreenTab(tabs, tabC);
  tabs = upsertScreenTab(tabs, { ...tabB, name: "Office Win PC" });
  assert.equal(tabs.length, 3);
  assert.equal(tabs[1].name, "Office Win PC");

  const reordered = reorderScreenTabs(tabs, "ep-a", "ep-c");
  assert.deepEqual(reordered.map((t) => t.endpoint_id), ["ep-b", "ep-c", "ep-a"]);

  assert.equal(cycleScreenTab(reordered, "ep-a", 1), "ep-b");
  assert.equal(cycleScreenTab(reordered, "ep-b", -1), "ep-a");

  const closedMid = removeScreenTab(reordered, "ep-c", "ep-c");
  assert.deepEqual(closedMid.tabs.map((t) => t.endpoint_id), ["ep-b", "ep-a"]);
  assert.equal(closedMid.activeId, "ep-a");

  const closedLast = removeScreenTab([tabA], "ep-a", "ep-a");
  assert.equal(closedLast.tabs.length, 0);
  assert.equal(closedLast.activeId, null);

  assert.equal(shouldDetachFromDrag(100, 44, 78, 42), false);
  assert.equal(shouldDetachFromDrag(125, 44, 78, 42), true);
  assert.equal(shouldDetachFromDrag(0, 44, 78, 42), true);

  assert.equal(clampPipOpacity(0.1), 0.35);
  assert.equal(clampPipOpacity(1.4), 1.0);
  assert.equal(clampPipOpacity(0.75), 0.75);
  assert.equal(clampPipOpacity(Number.NaN), 1.0);
});
