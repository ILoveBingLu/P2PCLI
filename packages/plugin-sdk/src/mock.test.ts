// 模拟主程序：和真主程序一样查权限，存储放在内存里。
// 运行：node --test packages/plugin-sdk/src/*.test.ts（只在另外两台电脑上跑）

import assert from "node:assert/strict";
import test from "node:test";
import { connect, devices, exec, fs, getContext, isP2PError, storage } from "./index.ts";
import { createMockHost } from "./mock.ts";

test("mock host answers connect and devices.list", async () => {
  createMockHost({ permissions: ["devices.read"], context: { mount: "deviceTab", theme: "dark" } });
  const ctx = await connect();
  assert.equal(ctx.mount, "deviceTab");
  assert.equal(ctx.device?.local, false);
  assert.equal(getContext(), ctx);
  const list = await devices.list();
  assert.equal(list[0]?.local, true);
});

test("mock host rejects undeclared permissions with not_declared", async () => {
  createMockHost({ permissions: ["devices.read"] });
  await assert.rejects(storage.set("k", 1), (e: unknown) => isP2PError(e) && e.code === "not_declared");
  const [remote] = (await devices.list()).filter((d) => !d.local);
  assert.ok(remote);
  await assert.rejects(exec(remote.id, "ls"), (e: unknown) => isP2PError(e) && e.code === "not_declared");
});

test("mock host keeps storage in memory", async () => {
  const host = createMockHost({ permissions: ["storage"], storage: { seeded: true } });
  assert.equal(await storage.get("missing"), null);
  await storage.set("b", { n: 1 });
  await storage.set("a", [1, 2]);
  assert.deepEqual(await storage.get<{ n: number }>("b"), { n: 1 });
  assert.deepEqual(await storage.keys(), ["a", "b", "seeded"]);
  assert.equal(await storage.delete("a"), true);
  assert.equal(await storage.delete("a"), false);
  assert.deepEqual([...host.storage.keys()].sort(), ["b", "seeded"]);
});

test("mock host uses handlers for other calls and fails the rest", async () => {
  createMockHost({
    permissions: ["devices.read", "exec", "fs.read"],
    handlers: {
      exec: (_call, { emit }) => {
        emit({ event: "stdout", data: btoa("hi") });
        return { code: 0, signal: null, timed_out: false };
      },
    },
  });
  const out = await exec("mock-windows", "echo hi");
  assert.equal(out.stdout, "hi");
  await assert.rejects(exec("nope", "ls"), (e: unknown) => isP2PError(e) && e.code === "no_such_device");
  await assert.rejects(fs.read("mock-windows", "/x"), (e: unknown) => isP2PError(e) && e.code === "failed");
});
