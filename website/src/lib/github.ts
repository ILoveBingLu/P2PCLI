/** 下载跟着 GitHub Releases 走：正式版取 Latest，测试版取最新的 canary-v* 预发布版。结果在本标签页缓存半小时 */

export const REPO = "ILoveBingLu/P2PCLI";
export const RELEASES_URL = `https://github.com/${REPO}/releases`;
/** 构建时从仓库根目录的 package.json 取，GitHub 拿不到时用它 */
export const BAKED_VERSION: string = __P2PCLI_VERSION__;

export interface ReleaseAsset {
  name: string;
  browser_download_url: string;
}

export interface Release {
  tag_name: string;
  name?: string;
  html_url: string;
  published_at?: string;
  prerelease: boolean;
  assets: ReleaseAsset[];
}

interface Repo {
  stargazers_count?: number;
}

/** 同一个地址正在请求时，后来的直接等同一个结果：首页的 Star 数和数字滚动各要一次仓库信息，原来会请求两遍 */
const inflight = new Map<string, Promise<unknown>>();

function cachedJson<T>(url: string, key: string): Promise<T> {
  let p = inflight.get(url) as Promise<T> | undefined;
  if (!p) {
    p = fetchCachedJson<T>(url, key).finally(() => inflight.delete(url));
    inflight.set(url, p);
  }
  return p;
}

async function fetchCachedJson<T>(url: string, key: string): Promise<T> {
  try {
    const c = JSON.parse(sessionStorage.getItem(key) || "null");
    if (c && Date.now() - c.t < 30 * 60 * 1000) return c.d as T;
  } catch {
    /* 坏了就重新拿 */
  }
  const r = await fetch(url, { headers: { Accept: "application/vnd.github+json" } });
  if (!r.ok) throw new Error(String(r.status));
  const d = (await r.json()) as T;
  try {
    sessionStorage.setItem(key, JSON.stringify({ t: Date.now(), d }));
  } catch {
    /* 存不下就不缓存 */
  }
  return d;
}

export function latestRelease(): Promise<Release> {
  return cachedJson<Release>(`https://api.github.com/repos/${REPO}/releases/latest`, "p2pcli-release");
}

/** 最近的正式版和它们的发布说明（更新日志页拿来补上网站发布之后出的新版本） */
export async function recentReleases(): Promise<{ tag: string; date: string | null; url: string; body: string }[]> {
  const list = await cachedJson<(Release & { body?: string; draft?: boolean })[]>(`https://api.github.com/repos/${REPO}/releases?per_page=20`, "p2pcli-canary");
  return list
    .filter((r) => /^v\d+\.\d+\.\d+$/.test(r.tag_name) && !r.prerelease && !r.draft)
    .map((r) => ({ tag: r.tag_name, date: r.published_at ?? null, url: r.html_url, body: r.body ?? "" }));
}

/** 最新的测试版：tag 是 canary-v 开头的预发布版（固定的 canary 那条只放更新清单，不算） */
export async function latestCanary(): Promise<Release | null> {
  const list = await cachedJson<Release[]>(`https://api.github.com/repos/${REPO}/releases?per_page=20`, "p2pcli-canary");
  return list.find((r) => r.prerelease && r.tag_name.startsWith("canary-v")) ?? null;
}

/** GitHub 上的 Star 数，原样的数字（首页的数字滚动用） */
export async function starTotal(): Promise<number | null> {
  const repo = await cachedJson<Repo>(`https://api.github.com/repos/${REPO}`, "p2pcli-repo");
  return repo.stargazers_count || null;
}

export async function starCount(): Promise<string | null> {
  const repo = await cachedJson<Repo>(`https://api.github.com/repos/${REPO}`, "p2pcli-repo");
  const n = repo.stargazers_count;
  if (!n) return null;
  return n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, "") + "k" : String(n);
}

/** 文档页不再请求 GitHub：首页请求过就用缓存里的 */
export function cachedStarCount(): string | null {
  try {
    const c = JSON.parse(sessionStorage.getItem("p2pcli-repo") || "null");
    const n = c?.d?.stargazers_count;
    if (!n) return null;
    return n >= 1000 ? (n / 1000).toFixed(1).replace(/\.0$/, "") + "k" : String(n);
  } catch {
    return null;
  }
}
