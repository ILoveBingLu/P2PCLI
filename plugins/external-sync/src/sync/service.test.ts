import assert from "node:assert/strict";
import test from "node:test";
import { DecryptError } from "./crypto.ts";
import { folderDeviceName, folderFile } from "./layout.ts";
import { planImport, readRemote, unlock, uploadSnapshot } from "./service.ts";
import type { BackupSnapshot } from "./snapshot.ts";
import { FolderMissingError, createFolderStore, type FolderFs } from "./store.ts";
import { tombstoneText } from "./vault.ts";

const FOLDER = "~/Sync";
const A = "a".repeat(64);
const B = "b".repeat(64);

/** 内存里的假文件夹，只有 FOLDER 这一个目录 */
function fakeFs(): FolderFs & { files: Map<string, string> } {
  const files = new Map<string, string>();
  const fail = (p: string) => Object.assign(new Error(`没有 ${p}`), { name: "P2PError", code: "failed" });
  return {
    files,
    async list(path) {
      if (path !== FOLDER) throw fail(path);
      const prefix = `${FOLDER}/`;
      return { entries: [...files.keys()].filter((k) => k.startsWith(prefix)).map((k) => ({ name: k.slice(prefix.length), dir: false })), truncated: false };
    },
    async read(path) {
      const t = files.get(path);
      if (t === undefined) throw fail(path);
      return t;
    },
    async write(path, text) {
      files.set(path, text);
    },
  };
}

function snap(id: string, at: number, recent: string[]): BackupSnapshot {
  return {
    format: "p2pcli-backup",
    version: 1,
    source: { id, name: id.slice(0, 1), platform: "linux" },
    exported_at: at,
    recent: recent.map((r) => ({ id: r })),
    remarks: {},
    trusted: [],
    paired: [],
    relays: { include_official: true, entries: [], device_preferred: {} },
  };
}

test("文件夹不存在时报“找不到文件夹”", async () => {
  const store = createFolderStore("~/没有这个", fakeFs());
  await assert.rejects(store.check(), FolderMissingError);
});

test("整套流程：新建、两台设备各写自己的文件、读回来合并，文件里没有明文", async () => {
  const fs = fakeFs();
  const store = createFolderStore(FOLDER, fs);

  // 远端是空的：不让新建时返回 empty，让新建时建好 meta
  assert.deepEqual(await unlock(store, "pass-12345", false), { state: "empty" });
  const first = await unlock(store, "pass-12345", true);
  assert.equal(first.state, "unlocked");
  // 第二台用同一口令解锁，拿到的是同一个 meta
  const second = await unlock(store, "pass-12345", true);
  assert.ok(second.state === "unlocked" && !second.created);
  await assert.rejects(unlock(store, "pass-wrong", false), DecryptError);
  if (first.state !== "unlocked" || second.state !== "unlocked") throw new Error("unreachable");

  await uploadSnapshot(store, first.key, snap(A, 100, ["x", "y"]));
  await uploadSnapshot(store, second.key, snap(B, 200, ["y", "z"]));
  for (const text of fs.files.values()) assert.doesNotMatch(text, /"recent"/);

  const remote = await readRemote(store, first.key);
  assert.equal(remote.devices.length, 2);
  assert.ok(remote.devices.every((d) => d.status === "ok"));

  // 站在 A 的角度：只合并 B 的，A 自己没有的是 z
  const plan = planImport(remote.devices, A, snap(A, 300, ["x", "y"]));
  assert.deepEqual(plan.sources.map((s) => s.id), [B]);
  assert.equal(plan.fresh.recent, 1);
  assert.equal(plan.merged!.source.id, B);
});

test("文件被调换到别的设备名下、或被删成墓碑时分别处理", async () => {
  const fs = fakeFs();
  const store = createFolderStore(FOLDER, fs);
  const r = await unlock(store, "pass-12345", true);
  if (r.state !== "unlocked") throw new Error("应该解锁");
  await uploadSnapshot(store, r.key, snap(A, 1, ["x"]));
  // 把 A 的密文复制成 B 的文件
  fs.files.set(folderFile(FOLDER, folderDeviceName(B)), fs.files.get(folderFile(FOLDER, folderDeviceName(A)))!);
  let remote = await readRemote(store, r.key);
  assert.equal(remote.devices.find((d) => d.id === B)!.status, "error");

  const removed = await store.removeDevice(A, tombstoneText());
  assert.equal(removed.result, "blanked");
  remote = await readRemote(store, r.key);
  assert.equal(remote.devices.find((d) => d.id === A)!.status, "deleted");
});
