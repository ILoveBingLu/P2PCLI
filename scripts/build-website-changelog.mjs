// 官网更新日志页（/changelog）的数据：从 GitHub Releases 拿每个正式版的发布说明，写到 website/public/changelog-data.json。
// 只存原文（版本、日期、链接、说明），怎么拆成标题和条目在 website/src/changelog/parse.ts 里做，页面打开时拿到的新版本也用同一套。
// 拿不到 GitHub 时：已经有上次生成的文件就留着，没有就用仓库里的 docs/releases（没有日期）。
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const REPO = "ILoveBingLu/P2PCLI";
const out = path.join(root, "website/public/changelog-data.json");
const STABLE = /^v\d+\.\d+\.\d+$/;

async function fromApi() {
  const headers = { Accept: "application/vnd.github+json", "User-Agent": "p2pcli-website-build" };
  const token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN;
  if (token) headers.Authorization = `Bearer ${token}`;
  const all = [];
  for (let page = 1; page <= 5; page++) {
    const r = await fetch(`https://api.github.com/repos/${REPO}/releases?per_page=100&page=${page}`, { headers, signal: AbortSignal.timeout(20000) });
    if (!r.ok) throw new Error(`GitHub ${r.status}`);
    const list = await r.json();
    all.push(...list);
    if (list.length < 100) break;
  }
  return all;
}

/** 没网或者被限流时试试本机登录过的 gh */
function fromGh() {
  const raw = execFileSync("gh", ["api", "--paginate", `repos/${REPO}/releases?per_page=100`], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 60000, maxBuffer: 64 * 1024 * 1024 });
  return JSON.parse(raw.replace(/\]\s*\[/g, ","));
}

function fromDocs() {
  const dir = path.join(root, "docs/releases");
  return readdirSync(dir)
    .filter((f) => /^v\d+\.\d+\.\d+\.md$/.test(f))
    .map((f) => ({ tag_name: f.slice(0, -3), published_at: null, html_url: `https://github.com/${REPO}/releases/tag/${f.slice(0, -3)}`, prerelease: false, body: readFileSync(path.join(dir, f), "utf8") }));
}

/** GitHub 上只有下载说明、没写更新内容的版本，仓库的 docs/releases 里有就用那里的 */
function withLocalNotes(tag, body) {
  const notes = body.split(/^下载：/m)[0];
  if (/^\s*-\s/m.test(notes)) return body;
  const local = path.join(root, "docs/releases", `${tag}.md`);
  return existsSync(local) ? readFileSync(local, "utf8") : body;
}

function version(tag) {
  return tag.slice(1).split(".").map(Number);
}

let releases = null;
for (const [name, get] of [["GitHub API", fromApi], ["gh", fromGh]]) {
  try {
    releases = await get();
    console.log(`更新日志：从 ${name} 拿到 ${releases.length} 个发布`);
    break;
  } catch (e) {
    console.warn(`更新日志：${name} 没拿到（${e.message ?? e}）`);
  }
}
if (!releases) {
  if (existsSync(out)) {
    console.warn("更新日志：沿用上次生成的 changelog-data.json");
    process.exit(0);
  }
  releases = fromDocs();
  console.warn(`更新日志：用 docs/releases 里的 ${releases.length} 篇（没有日期）`);
}

const data = releases
  .filter((r) => STABLE.test(r.tag_name) && !r.prerelease && !r.draft)
  .sort((a, b) => {
    const [pa, pb] = [version(a.tag_name), version(b.tag_name)];
    for (let k = 0; k < 3; k++) if (pa[k] !== pb[k]) return pb[k] - pa[k];
    return 0;
  })
  .map((r) => ({ tag: r.tag_name, date: r.published_at, url: r.html_url, body: withLocalNotes(r.tag_name, r.body ?? "") }));

writeFileSync(out, JSON.stringify(data));
console.log(`更新日志：写好 ${path.relative(root, out)}（${data.length} 个版本）`);
