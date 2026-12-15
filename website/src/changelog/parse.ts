/** 一个版本的发布说明，原文（scripts/build-website-changelog.mjs 生成，页面打开时也从 GitHub 拿新的） */
export interface RawRelease {
  tag: string;
  date: string | null;
  url: string;
  body: string;
}

/** 拆好的一个版本：标题、条目、补充说明。条目和说明是转义过的 HTML（只有行内代码） */
export interface Release {
  version: string;
  date: string | null;
  url: string;
  title: string;
  items: { lead: string | null; html: string }[];
  notes: string[];
  /** 有“修复”开头的条目。title 为空是这一版没写更新说明 */
  fixes: boolean;
}

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

/** 转义后把 `代码` 换成 <code> */
function inline(s: string): string {
  return esc(s).replace(/`([^`]+)`/g, "<code>$1</code>");
}

function plain(html: string): string {
  return html.replace(/<[^>]+>/g, "").replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, '"').replace(/&amp;/g, "&");
}

/** 每版都一样的套话，删掉只留这一版特有的 */
const BOILERPLATE = [
  /手机端目前是预览版[^。]*。/g,
  /电脑端继续提供[^。]*。/g,
];

export function parseRelease(raw: RawRelease): Release {
  const version = raw.tag.replace(/^v/, "");
  // 下载说明之后都是安装包列表和装法，页面上不要
  const text = raw.body.replace(/\r/g, "").split(/^下载[：:]/m)[0];
  const lines = text.split("\n");
  let heading: string | null = null;
  const items: Release["items"] = [];
  const notes: string[] = [];
  let para: string[] = [];
  const flush = () => {
    let p = para.join(" ").trim();
    para = [];
    for (const re of BOILERPLATE) p = p.replace(re, "").trim();
    if (p) notes.push(inline(p));
  };
  for (const [i, line] of lines.entries()) {
    const t = line.trim();
    // 第一行是“P2PCLI 0.1.41”这样的标题；“P2PCLI 第一个版本”这种留着当标题
    if (i === 0 && /^(P2PCLI|chore:)/i.test(t)) {
      if (!/^chore:/i.test(t) && !/^P2PCLI\s+v?\d/.test(t)) heading = t.replace(/^P2PCLI\s*/, "");
      continue;
    }
    if (/^[-*]\s+/.test(t)) {
      flush();
      const body = t.replace(/^[-*]\s+/, "");
      // 只认全角冒号：“4:4:4”“IPv4:端口”里的半角冒号不算
      const m = /^([^：]{1,24})：\s*(.+)$/.exec(body);
      if (m && !/`/.test(m[1])) items.push({ lead: m[1], html: inline(m[2]) });
      else items.push({ lead: null, html: inline(body) });
    } else if (!t) {
      flush();
    } else {
      para.push(t);
    }
  }
  flush();
  const firstLead = items.find((it) => it.lead && it.lead !== "修复")?.lead;
  // 没有“标题：内容”的，拿第一条的第一句（到第一个逗号、分号、句号）
  const firstClause = items[0] && !items[0].lead ? plain(items[0].html).split(/[，；。,;（(]/)[0].slice(0, 28).trim() : null;
  return {
    version,
    date: raw.date,
    url: raw.url,
    title: heading ?? firstLead ?? (firstClause || null) ?? "",
    items,
    notes,
    fixes: items.some((it) => it.lead === "修复" || /^修复/.test(it.html)),
  };
}

/** 本地的和 GitHub 上新拿到的合起来，按版本从新到旧，同一个版本以新拿到的为准 */
export function mergeReleases(base: RawRelease[], fresh: RawRelease[]): RawRelease[] {
  const map = new Map(base.map((r) => [r.tag, r]));
  for (const r of fresh) map.set(r.tag, r);
  const ver = (t: string) => t.slice(1).split(".").map(Number);
  return [...map.values()].sort((a, b) => {
    const [pa, pb] = [ver(a.tag), ver(b.tag)];
    for (let k = 0; k < 3; k++) if (pa[k] !== pb[k]) return pb[k] - pa[k];
    return 0;
  });
}
