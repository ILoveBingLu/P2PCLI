import assert from "node:assert/strict";
import test from "node:test";
import { fromBase64, fromUtf8 } from "./bytes.ts";
import {
  GithubError,
  createGithubClient,
  deleteContentRequest,
  getContentRequest,
  parseRepo,
  putContentRequest,
  repoInfoRequest,
} from "./github.ts";
import { createGithubStore } from "./store.ts";

const T = { owner: "me", repo: "sync", branch: "main" };

test("parseRepo 认几种写法", () => {
  assert.deepEqual(parseRepo("me/sync"), { owner: "me", repo: "sync" });
  assert.deepEqual(parseRepo("https://github.com/me/sync.git"), { owner: "me", repo: "sync" });
  assert.deepEqual(parseRepo("git@github.com:me/sync.git"), { owner: "me", repo: "sync" });
  assert.equal(parseRepo("me"), null);
  assert.equal(parseRepo("me/sync/extra"), null);
  assert.equal(parseRepo("me/../x"), null);
});

test("读请求：带令牌、分支、不走缓存，路径逐段编码", () => {
  const r = getContentRequest(T, "tok", "p2pcli-sync/v1/a b.json.enc");
  assert.equal(r.url, "https://api.github.com/repos/me/sync/contents/p2pcli-sync/v1/a%20b.json.enc?ref=main");
  assert.equal(r.init.method, "GET");
  assert.equal(r.init.cache, "no-store");
  const h = r.init.headers as Record<string, string>;
  assert.equal(h.Authorization, "Bearer tok");
  assert.equal(h.Accept, "application/vnd.github+json");
  assert.equal(repoInfoRequest(T, "tok").url, "https://api.github.com/repos/me/sync");
});

test("写请求：内容是 UTF-8 的 base64，带 sha 和分支", () => {
  const r = putContentRequest(T, "tok", "p2pcli-sync/v1/meta.json", "中文 ok", "msg", "abc");
  assert.equal(r.init.method, "PUT");
  const body = JSON.parse(String(r.init.body)) as Record<string, string>;
  assert.equal(fromUtf8(fromBase64(body.content)), "中文 ok");
  assert.equal(body.sha, "abc");
  assert.equal(body.branch, "main");
  assert.equal(body.message, "msg");
  const noSha = JSON.parse(String(putContentRequest({ owner: "me", repo: "sync" }, "tok", "x", "y", "m").init.body)) as Record<string, string>;
  assert.equal("sha" in noSha, false);
  assert.equal("branch" in noSha, false);
});

test("删除请求带 sha", () => {
  const r = deleteContentRequest(T, "tok", "p2pcli-sync/v1/x.json.enc", "s1", "m");
  assert.equal(r.init.method, "DELETE");
  assert.equal((JSON.parse(String(r.init.body)) as { sha: string }).sha, "s1");
});

/** 假的 GitHub：内存里的文件，记录收到的请求 */
function fakeGithub(opts: { status?: number; headers?: Record<string, string>; repoMissing?: boolean } = {}) {
  const files = new Map<string, { text: string; sha: string }>();
  const calls: { method: string; url: string }[] = [];
  let shaSeq = 0;
  const reply = (status: number, body: unknown, headers: Record<string, string> = {}) =>
    new Response(body === undefined ? null : JSON.stringify(body), { status, headers });
  const fetchImpl = async (url: string, init: RequestInit) => {
    const method = init.method ?? "GET";
    calls.push({ method, url });
    if (opts.status) return reply(opts.status, { message: "nope" }, opts.headers);
    const u = new URL(url);
    if (u.pathname === "/repos/me/sync") {
      return opts.repoMissing ? reply(404, { message: "Not Found" }) : reply(200, { private: true, permissions: { push: true }, default_branch: "main" });
    }
    const path = decodeURIComponent(u.pathname.replace("/repos/me/sync/contents/", ""));
    if (method === "GET") {
      const f = files.get(path);
      if (f) return reply(200, { type: "file", encoding: "base64", content: btoa(f.text), sha: f.sha });
      const children = [...files.entries()].filter(([p]) => p.startsWith(`${path}/`));
      if (children.length) return reply(200, children.map(([p, v]) => ({ type: "file", name: p.slice(path.length + 1), sha: v.sha, size: v.text.length })));
      return reply(404, { message: "Not Found" });
    }
    const body = JSON.parse(String(init.body)) as { content?: string; sha?: string };
    const current = files.get(path);
    if (method === "PUT") {
      if (current && body.sha !== current.sha) return reply(422, { message: "sha wasn't supplied" });
      files.set(path, { text: atob(body.content!), sha: `sha${++shaSeq}` });
      return reply(current ? 200 : 201, {});
    }
    if (method === "DELETE") {
      if (!current) return reply(404, {});
      files.delete(path);
      return reply(200, {});
    }
    return reply(405, {});
  };
  return { files, calls, fetchImpl };
}

test("GitHub 后端：写、读、列、删一台设备的文件；改同一个文件会带上旧 sha", async () => {
  const gh = fakeGithub();
  const store = createGithubStore(createGithubClient(T, "tok", gh.fetchImpl));
  await store.check();
  assert.equal(await store.readMeta(), null);
  assert.equal(await store.createMeta("meta-1"), "created");
  assert.equal(await store.createMeta("meta-2"), "exists"); // 不覆盖已有的
  assert.equal(await store.readMeta(), "meta-1");

  await store.writeDevice("dev1", "v1");
  await store.writeDevice("dev1", "v2");
  assert.equal(await store.readDevice("dev1"), "v2");
  assert.deepEqual((await store.listDevices()).ids, ["dev1"]);

  const r = await store.removeDevice("dev1", "");
  assert.equal(r.result, "deleted");
  assert.equal(await store.readDevice("dev1"), null);
  assert.ok(gh.calls.every((c) => c.url.startsWith("https://api.github.com/")));
});

test("GitHub 错误换成中文：401 令牌无效，403 没权限，403 限流，404 找不到仓库", async () => {
  const cases: [number, Record<string, string>, string, RegExp][] = [
    [401, {}, "auth", /令牌无效/],
    [403, {}, "forbidden", /Contents: Read and write/],
    [403, { "x-ratelimit-remaining": "0" }, "rate_limit", /限流/],
  ];
  for (const [status, headers, kind, text] of cases) {
    const gh = fakeGithub({ status, headers });
    const client = createGithubClient(T, "tok", gh.fetchImpl);
    await assert.rejects(client.repoInfo(), (e: unknown) => e instanceof GithubError && e.kind === kind && text.test(e.message));
  }
  const missing = createGithubClient(T, "tok", fakeGithub({ repoMissing: true }).fetchImpl);
  await assert.rejects(missing.readFile("p2pcli-sync/v1/meta.json"), (e: unknown) => e instanceof GithubError && e.kind === "not_found" && /找不到仓库/.test(e.message));
});

test("连不上网络时给出 network 错误", async () => {
  const client = createGithubClient(T, "tok", async () => {
    throw new TypeError("Failed to fetch");
  });
  await assert.rejects(client.repoInfo(), (e: unknown) => e instanceof GithubError && e.kind === "network");
});
