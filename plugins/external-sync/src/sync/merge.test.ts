import assert from "node:assert/strict";
import test from "node:test";
import { countNew, countSnapshot, mergeSnapshots, totalOf } from "./merge.ts";
import type { BackupSnapshot } from "./snapshot.ts";
import { snapshotProblem } from "./snapshot.ts";

function snap(id: string, at: number, extra: Partial<BackupSnapshot> = {}): BackupSnapshot {
  return {
    format: "p2pcli-backup",
    version: 1,
    source: { id, name: `设备${id}`, platform: "linux" },
    exported_at: at,
    recent: [],
    remarks: {},
    trusted: [],
    paired: [],
    relays: { include_official: true, entries: [], device_preferred: {} },
    ...extra,
  };
}

test("没有快照时合并结果是 null", () => {
  assert.equal(mergeSnapshots([]), null);
});

test("列表按 id 去重，同一个 id 以导出时间最新的为准", () => {
  const older = snap("A", 100, { recent: [{ id: "x", name: "旧名字" }, { id: "y", name: "Y" }] });
  const newer = snap("B", 200, { recent: [{ id: "x", name: "新名字" }, { id: "z", name: "Z" }] });
  // 传入顺序不影响结果
  for (const input of [[older, newer], [newer, older]]) {
    const m = mergeSnapshots(input)!;
    assert.deepEqual(m.recent.map((r) => r.id).sort(), ["x", "y", "z"]);
    assert.equal(m.recent.find((r) => r.id === "x")!.name, "新名字");
    assert.equal(m.source.id, "B");
    assert.equal(m.exported_at, 200);
  }
});

test("受信、配对、中继列表都去重", () => {
  const a = snap("A", 1, { trusted: [{ id: "t1" }], paired: [{ id: "p1" }], relays: { include_official: false, entries: [{ id: "r1", url: "https://a" }], device_preferred: { d1: "r1" } } });
  const b = snap("B", 2, { trusted: [{ id: "t1" }, { id: "t2" }], paired: [{ id: "p1" }], relays: { include_official: true, entries: [{ id: "r1", url: "https://a" }, { id: "r2", url: "https://b" }], device_preferred: { d2: "r2" } } });
  const m = mergeSnapshots([a, b])!;
  assert.equal(m.trusted.length, 2);
  assert.equal(m.paired.length, 1);
  assert.equal(m.relays.entries.length, 2);
  assert.deepEqual(m.relays.device_preferred, { d1: "r1", d2: "r2" });
  assert.equal(m.relays.include_official, true);
});

test("中继 id 为空时按地址去重，不会把不同中继合成一个", () => {
  const a = snap("A", 1, { relays: { include_official: true, entries: [{ id: "", url: "https://a" }, { id: "", url: "https://b" }], device_preferred: {} } });
  const b = snap("B", 2, { relays: { include_official: true, entries: [{ id: "", url: "https://a", name: "新" }], device_preferred: {} } });
  const m = mergeSnapshots([a, b])!;
  assert.equal(m.relays.entries.length, 2);
  assert.equal(m.relays.entries.find((e) => e.url === "https://a")!.name, "新");
});

test("映射按键合并：新的为准，但空值不盖掉旧的，会话备注合到一起", () => {
  const a = snap("A", 1, { remarks: { d1: { device: "书房", sessions: { s1: "编译" } }, d2: { device: "旧", sessions: {} } } });
  const b = snap("B", 2, { remarks: { d1: { device: "", sessions: { s2: "日志" } }, d2: { device: "新", sessions: {} }, d3: { device: "三", sessions: {} } } });
  const m = mergeSnapshots([a, b])!;
  assert.deepEqual(m.remarks.d1, { device: "书房", sessions: { s1: "编译", s2: "日志" } });
  assert.deepEqual(m.remarks.d2, { device: "新", sessions: {} });
  assert.deepEqual(m.remarks.d3, { device: "三", sessions: {} });
});

test("__proto__ 键不会污染原型", () => {
  const evil = JSON.parse('{"__proto__": {"polluted": true}, "ok": {"device": "x"}}') as Record<string, unknown>;
  const m = mergeSnapshots([snap("A", 1, { remarks: evil }), snap("B", 2, { remarks: evil })])!;
  assert.equal(({} as Record<string, unknown>).polluted, undefined);
  assert.deepEqual(Object.keys(m.remarks), ["ok"]);
});

test("缺字段的快照也能合并", () => {
  const partial = { format: "p2pcli-backup", version: 1, source: { id: "A", name: "", platform: "" }, exported_at: 5 } as BackupSnapshot;
  const m = mergeSnapshots([partial])!;
  assert.deepEqual(countSnapshot(m), { recent: 0, remarks: 0, trusted: 0, paired: 0, relays: 0 });
});

test("countNew 只算本机没有的", () => {
  const incoming = snap("B", 2, { recent: [{ id: "x" }, { id: "y" }], remarks: { x: { device: "a" }, y: { device: "b" } }, trusted: [{ id: "t" }] });
  const local = snap("L", 3, { recent: [{ id: "x" }], remarks: { x: { device: "a" } } });
  const c = countNew(incoming, local);
  assert.deepEqual(c, { recent: 1, remarks: 1, trusted: 1, paired: 0, relays: 0 });
  assert.equal(totalOf(c), 3);
  assert.equal(totalOf(countNew(incoming, incoming)), 0);
});

test("snapshotProblem 认出不是快照的东西", () => {
  assert.equal(snapshotProblem(snap("A", 1)), null);
  assert.match(snapshotProblem({ format: "other" })!, /不是/);
  assert.match(snapshotProblem({ ...snap("A", 1), version: 2 })!, /版本/);
  assert.match(snapshotProblem({ ...snap("A", 1), recent: [{ name: "没有 id" }] })!, /recent/);
});
