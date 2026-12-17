// GitHub 私有仓库后端：用 REST 的 contents 接口读写文件。
// 只访问 api.github.com（清单里声明了 network:api.github.com），GitHub 的接口支持跨域，iframe 里能直接调。
// 令牌建议用 Fine-grained token，只授权这一个仓库的 Contents: Read and write。

import { fromBase64, fromUtf8, toBase64, utf8 } from "./bytes.ts";

export const GITHUB_API = "https://api.github.com";

export interface GithubTarget {
  owner: string;
  repo: string;
  /** 不写用仓库的默认分支 */
  branch?: string;
}

export type GithubErrorKind = "auth" | "forbidden" | "rate_limit" | "not_found" | "conflict" | "network" | "bad_response" | "other";

export class GithubError extends Error {
  readonly kind: GithubErrorKind;
  readonly status: number;

  constructor(kind: GithubErrorKind, status: number, message: string) {
    super(message);
    this.name = "GithubError";
    this.kind = kind;
    this.status = status;
  }
}

const NAME = /^[A-Za-z0-9._-]{1,100}$/;

/** 认 “owner/repo”、“https://github.com/owner/repo(.git)”、“git@github.com:owner/repo.git”；认不出返回 null */
export function parseRepo(input: string): { owner: string; repo: string } | null {
  let s = input.trim();
  s = s.replace(/^git@github\.com:/i, "").replace(/^(https?:\/\/)?(www\.)?github\.com\//i, "");
  s = s.replace(/\.git$/i, "").replace(/\/+$/, "");
  const parts = s.split("/");
  if (parts.length !== 2) return null;
  const [owner, repo] = parts;
  if (!NAME.test(owner) || !NAME.test(repo) || repo === "." || repo === "..") return null;
  return { owner, repo };
}

/** 仓库里的路径：每一段单独编码，斜杠保留 */
export function encodePath(path: string): string {
  return path.split("/").filter(Boolean).map(encodeURIComponent).join("/");
}

export interface BuiltRequest {
  url: string;
  init: RequestInit;
}

function headers(token: string, json: boolean): Record<string, string> {
  const h: Record<string, string> = {
    Accept: "application/vnd.github+json",
    Authorization: `Bearer ${token}`,
  };
  if (json) h["Content-Type"] = "application/json";
  return h;
}

const repoBase = (t: GithubTarget) => `${GITHUB_API}/repos/${encodeURIComponent(t.owner)}/${encodeURIComponent(t.repo)}`;
const refQuery = (t: GithubTarget) => (t.branch ? `?ref=${encodeURIComponent(t.branch)}` : "");

// 下面几个只拼请求、不发，单元测试直接查它们。cache: "no-store"：GitHub 的读接口带 60 秒缓存，刚写完马上读会读到旧的

export function repoInfoRequest(t: GithubTarget, token: string): BuiltRequest {
  return { url: repoBase(t), init: { method: "GET", headers: headers(token, false), cache: "no-store" } };
}

export function getContentRequest(t: GithubTarget, token: string, path: string): BuiltRequest {
  return {
    url: `${repoBase(t)}/contents/${encodePath(path)}${refQuery(t)}`,
    init: { method: "GET", headers: headers(token, false), cache: "no-store" },
  };
}

export function putContentRequest(t: GithubTarget, token: string, path: string, text: string, message: string, sha?: string): BuiltRequest {
  const body: Record<string, string> = { message, content: toBase64(utf8(text)) };
  if (sha) body.sha = sha;
  if (t.branch) body.branch = t.branch;
  return {
    url: `${repoBase(t)}/contents/${encodePath(path)}`,
    init: { method: "PUT", headers: headers(token, true), body: JSON.stringify(body), cache: "no-store" },
  };
}

export function deleteContentRequest(t: GithubTarget, token: string, path: string, sha: string, message: string): BuiltRequest {
  const body: Record<string, string> = { message, sha };
  if (t.branch) body.branch = t.branch;
  return {
    url: `${repoBase(t)}/contents/${encodePath(path)}`,
    init: { method: "DELETE", headers: headers(token, true), body: JSON.stringify(body), cache: "no-store" },
  };
}

/** 按状态码把失败换成给人看的中文 */
export function errorFromResponse(status: number, headersOf: { get(name: string): string | null }, repoName: string, bodyMessage = ""): GithubError {
  if (status === 401) return new GithubError("auth", status, "GitHub 令牌无效或已过期，请在设置里换一个新的令牌");
  if (status === 403 || status === 429) {
    if (headersOf.get("x-ratelimit-remaining") === "0" || status === 429 || /rate limit/i.test(bodyMessage)) {
      return new GithubError("rate_limit", status, "GitHub 接口请求太频繁，被限流了，过几分钟再试");
    }
    return new GithubError("forbidden", status, `令牌没有仓库 ${repoName} 的写入权限：请给令牌勾上这个仓库的 Contents: Read and write`);
  }
  if (status === 404) {
    return new GithubError("not_found", status, `找不到仓库 ${repoName}，或者令牌没有访问它的权限（Fine-grained token 要选中这个仓库）`);
  }
  if (status === 409 || status === 422) {
    return new GithubError("conflict", status, `文件在 GitHub 上刚被改过，没写进去，再试一次${bodyMessage ? `（${bodyMessage}）` : ""}`);
  }
  return new GithubError("other", status, `GitHub 返回了错误 ${status}${bodyMessage ? `：${bodyMessage}` : ""}`);
}

export type FetchLike = (url: string, init: RequestInit) => Promise<Response>;

export interface RepoInfo {
  private: boolean;
  /** 令牌能不能写；GitHub 没给这个字段时是 null */
  canPush: boolean | null;
  defaultBranch: string;
}

export interface RemoteFile {
  text: string;
  sha: string;
}

export interface DirItem {
  name: string;
  sha: string;
  size: number;
}

export interface GithubClient {
  readonly label: string;
  repoInfo(): Promise<RepoInfo>;
  /** 文件不存在返回 null */
  readFile(path: string): Promise<RemoteFile | null>;
  /** 目录不存在（或仓库是空的）返回 [] */
  listDir(path: string): Promise<DirItem[]>;
  /** 新建或覆盖。sha 是旧文件的，没有旧文件不传 */
  writeFile(path: string, text: string, message: string, sha?: string): Promise<void>;
  deleteFile(path: string, sha: string, message: string): Promise<void>;
}

export function createGithubClient(target: GithubTarget, token: string, fetchImpl: FetchLike = (u, i) => fetch(u, i)): GithubClient {
  const label = `${target.owner}/${target.repo}`;

  async function send(req: BuiltRequest): Promise<Response> {
    try {
      return await fetchImpl(req.url, req.init);
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") throw e;
      throw new GithubError("network", 0, "连不上 api.github.com：检查网络，或者是否需要代理");
    }
  }

  async function fail(res: Response): Promise<never> {
    let msg = "";
    try {
      const body = (await res.json()) as { message?: unknown };
      if (typeof body?.message === "string") msg = body.message;
    } catch {
      // 没有 JSON 正文就算了
    }
    throw errorFromResponse(res.status, res.headers, label, msg);
  }

  async function json<T>(res: Response): Promise<T> {
    try {
      return (await res.json()) as T;
    } catch {
      throw new GithubError("bad_response", res.status, "GitHub 返回的内容看不懂");
    }
  }

  /** 仓库是空的时，读内容会是 404 且正文说 This repository is empty；这时按“没有文件”处理 */
  async function isMissing(res: Response): Promise<boolean> {
    if (res.status !== 404) return false;
    // 404 也可能是仓库找不到或者没权限：再问一次仓库本身，问得到才算“文件不存在”
    const repo = await send(repoInfoRequest(target, token));
    if (!repo.ok) await fail(repo);
    return true;
  }

  return {
    label,

    async repoInfo() {
      const res = await send(repoInfoRequest(target, token));
      if (!res.ok) await fail(res);
      const body = await json<{ private?: boolean; permissions?: { push?: boolean }; default_branch?: string }>(res);
      return {
        private: body.private === true,
        canPush: typeof body.permissions?.push === "boolean" ? body.permissions.push : null,
        defaultBranch: body.default_branch ?? "",
      };
    },

    async readFile(path) {
      const res = await send(getContentRequest(target, token, path));
      if (await isMissing(res)) return null;
      if (!res.ok) await fail(res);
      const body = await json<{ type?: string; content?: string; encoding?: string; sha?: string }>(res);
      if (Array.isArray(body) || body.type !== "file") throw new GithubError("bad_response", res.status, `${path} 在仓库里不是文件`);
      if (body.encoding !== "base64" || typeof body.content !== "string" || typeof body.sha !== "string") {
        // 超过 1 MB 的文件 contents 接口不给内容；快照远小于这个
        throw new GithubError("bad_response", res.status, `${path} 太大，GitHub 没有返回内容`);
      }
      let text: string;
      try {
        text = fromUtf8(fromBase64(body.content));
      } catch {
        throw new GithubError("bad_response", res.status, `${path} 的内容不是文字`);
      }
      return { text, sha: body.sha };
    },

    async listDir(path) {
      const res = await send(getContentRequest(target, token, path));
      if (await isMissing(res)) return [];
      if (!res.ok) await fail(res);
      const body = await json<unknown>(res);
      if (!Array.isArray(body)) throw new GithubError("bad_response", res.status, `${path} 在仓库里不是文件夹`);
      return body
        .filter((x): x is { type: string; name: string; sha: string; size?: number } =>
          !!x && typeof x === "object" && (x as { type?: unknown }).type === "file" && typeof (x as { name?: unknown }).name === "string")
        .map((x) => ({ name: x.name, sha: x.sha, size: typeof x.size === "number" ? x.size : 0 }));
    },

    async writeFile(path, text, message, sha) {
      const res = await send(putContentRequest(target, token, path, text, message, sha));
      if (!res.ok) await fail(res);
    },

    async deleteFile(path, sha, message) {
      const res = await send(deleteContentRequest(target, token, path, sha, message));
      if (res.status === 404) return; // 已经没了
      if (!res.ok) await fail(res);
    },
  };
}
