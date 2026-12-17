// 客户端逻辑：按 id 分发、取消、错误、输出解码、参数改名。用假通道，不需要浏览器。
// 运行：node --test packages/plugin-sdk/src/*.test.ts（只在另外两台电脑上跑）

import assert from "node:assert/strict";
import test from "node:test";
import { CHANNEL, createClient, isP2PError, P2PError } from "./index.ts";
import type { CallMessage, Event, HostMessage, PluginContext, PluginMessage, Transport } from "./index.ts";

const CONTEXT: PluginContext = {
  apiVersion: 1,
  plugin: { id: "com.example.test", name: "测试", version: "1.0.0" },
  mount: "sidebar",
  device: null,
  theme: "dark",
  themeVars: {},
  lang: "zh-CN",
  appVersion: "9.9.9",
};

/** 假主程序：记下插件发的消息，收到 ready 自动回 context */
function fakeHost() {
  const sent: PluginMessage[] = [];
  let listener: ((m: HostMessage) => void) | null = null;
  const transport: Transport = {
    send(m) {
      sent.push(m);
      if (m.type === "ready") queueMicrotask(() => listener?.({ channel: CHANNEL, type: "context", context: CONTEXT }));
    },
    listen(h) {
      listener = h;
      return () => {
        listener = null;
      };
    },
  };
  return {
    transport,
    sent,
    calls: () => sent.filter((m): m is CallMessage => m.type === "call"),
    push: (m: HostMessage) => listener?.(m),
    event: (id: string, event: Event) => listener?.({ channel: CHANNEL, type: "event", id, event }),
    ok: (id: string, value: unknown) => listener?.({ channel: CHANNEL, type: "result", id, ok: true, value }),
  };
}

const tick = () => new Promise<void>((r) => setTimeout(r, 0));
const b64 = (bytes: number[]) => btoa(String.fromCharCode(...bytes));
const utf8 = (s: string) => [...new TextEncoder().encode(s)];

test("connect sends ready once and resolves with the context", async () => {
  const host = fakeHost();
  const c = createClient(host.transport);
  const [a, b] = await Promise.all([c.connect(), c.connect()]);
  assert.equal(a, b);
  assert.equal(a.plugin.id, "com.example.test");
  assert.equal(host.sent.filter((m) => m.type === "ready").length, 1);
  assert.equal(c.getContext(), a);
});

test("results and events are routed by id across concurrent calls", async () => {
  const host = fakeHost();
  const c = createClient(host.transport);
  const progressA: number[] = [];
  const progressB: number[] = [];
  const transfer = (done: number) => ({ id: "t", state: "running" as const, total: 10, done, files: 1, paths: [] });
  const pa = c.call({ method: "files.pull", device: "d1", paths: ["/a"] }, {
    onEvent: (e) => e.event === "progress" && progressA.push(e.transfer.done),
  });
  const pb = c.call({ method: "files.pull", device: "d2", paths: ["/b"] }, {
    onEvent: (e) => e.event === "progress" && progressB.push(e.transfer.done),
  });
  await tick();
  const [ca, cb] = host.calls();
  assert.ok(ca && cb);
  assert.notEqual(ca.id, cb.id);
  assert.equal(ca.call.method === "files.pull" && ca.call.device, "d1");

  host.event(cb.id, { event: "progress", transfer: transfer(3) });
  host.event(ca.id, { event: "progress", transfer: transfer(7) });
  host.ok(cb.id, transfer(10));
  host.ok(ca.id, { ...transfer(10), id: "first" });

  assert.equal((await pa).id, "first");
  assert.equal((await pb).id, "t");
  assert.deepEqual(progressA, [7]);
  assert.deepEqual(progressB, [3]);
});

test("aborting sends cancel and rejects with AbortError", async () => {
  const host = fakeHost();
  const c = createClient(host.transport);
  const ac = new AbortController();
  const p = c.call({ method: "exec", device: "d", command: "sleep 100" }, { signal: ac.signal });
  await tick();
  const [sentCall] = host.calls();
  assert.ok(sentCall);
  ac.abort();
  await assert.rejects(p, (e: unknown) => e instanceof DOMException && e.name === "AbortError");
  assert.deepEqual(host.sent.at(-1), { channel: CHANNEL, type: "cancel", id: sentCall.id });
  // 取消后再来的结果直接丢掉
  host.ok(sentCall.id, { code: 0, signal: null, timed_out: false });

  const already = new AbortController();
  already.abort();
  await assert.rejects(c.call({ method: "storage.keys" }, { signal: already.signal }), (e: unknown) => (e as Error).name === "AbortError");
});

test("an error result rejects with P2PError", async () => {
  const host = fakeHost();
  const c = createClient(host.transport);
  const p = c.fs.read("d", "/etc/hosts");
  await tick();
  const [sentCall] = host.calls();
  assert.ok(sentCall);
  host.push({ channel: CHANNEL, type: "result", id: sentCall.id, ok: false, error: { code: "denied", message: "用户拒绝了" } });
  await assert.rejects(p, (e: unknown) => isP2PError(e) && e.code === "denied" && e.message === "用户拒绝了" && e instanceof P2PError);
});

test("exec decodes UTF-8 split across chunks and aggregates output", async () => {
  const host = fakeHost();
  const c = createClient(host.transport);
  const chunks: string[] = [];
  const p = c.exec("d", "echo", { onStdout: (t) => chunks.push(t) });
  await tick();
  const [sentCall] = host.calls();
  assert.ok(sentCall);
  const bytes = utf8("a中b"); // 中 = E4 B8 AD
  host.event(sentCall.id, { event: "stdout", data: b64(bytes.slice(0, 3)) }); // a E4 B8
  host.event(sentCall.id, { event: "stdout", data: b64(bytes.slice(3)) }); // AD b
  host.event(sentCall.id, { event: "stderr", data: b64(utf8("错误")) });
  host.ok(sentCall.id, { code: 0, signal: null, timed_out: false });
  const out = await p;
  assert.deepEqual(chunks, ["a", "中b"]);
  assert.equal(out.stdout, "a中b");
  assert.equal(out.stderr, "错误");
  assert.equal(out.code, 0);
});

test("camelCase options become snake_case on the wire, unset ones are left out", async () => {
  const host = fakeHost();
  const c = createClient(host.transport);
  void c.exec("d", "ls", { timeoutSecs: 5 });
  void c.screen.capture("d", { maxWidth: 800 });
  void c.fs.edit("d", "/f", "a", "b", { all: true });
  void c.files.send("d", ["/x"], { to: "~/in" });
  void c.exec("d", "pwd");
  await tick();
  assert.deepEqual(host.calls().map((m) => m.call), [
    { method: "exec", device: "d", command: "ls", timeout_secs: 5 },
    { method: "screen.capture", device: "d", max_width: 800 },
    { method: "fs.edit", device: "d", path: "/f", old: "a", new: "b", all: true },
    { method: "files.send", device: "d", paths: ["/x"], to: "~/in" },
    { method: "exec", device: "d", command: "pwd" },
  ]);
});
