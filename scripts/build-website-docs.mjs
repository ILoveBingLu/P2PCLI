import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const REPO_BLOB = "https://github.com/ILoveBingLu/P2PCLI/blob/main/";

const DOC_SOURCES = [
  { id: "usage", group: "guide", zh: "docs/usage.md", en: "docs/usage.en.md", titleZh: "使用说明", titleEn: "User Guide" },
  { id: "cli", group: "guide", zh: "docs/cli.md", en: "docs/cli.en.md", titleZh: "命令行工具 p2pcli", titleEn: "p2pcli CLI" },
  { id: "linux", group: "guide", zh: "docs/linux-desktop.md", en: "docs/linux-desktop.md", titleZh: "Linux 桌面支持", titleEn: "Linux Desktop" },
  { id: "harmony", group: "guide", zh: "docs/harmony.md", en: "docs/harmony.en.md", titleZh: "鸿蒙版：自己构建安装", titleEn: "HarmonyOS: Build It Yourself" },
  { id: "self-hosting", group: "ops", zh: "docs/self-hosting.md", en: "docs/self-hosting.en.md", titleZh: "自建牵线与中继", titleEn: "Self-hosting" },
  { id: "cloudflare", group: "ops", zh: "cloudflare/README.md", en: "cloudflare/README.md", titleZh: "Cloudflare 牵线服务", titleEn: "Cloudflare Rendezvous" },
  { id: "development", group: "dev", zh: "docs/development.md", en: "docs/development.en.md", titleZh: "开发与原理", titleEn: "Development" },
  { id: "collaboration-manual", group: "dev", zh: "docs/collaboration-manual.md", en: "docs/collaboration-manual.md", titleZh: "协作手动闭环", titleEn: "Collaboration Manual" },
  { id: "cross-device-collaboration", group: "dev", zh: "docs/cross-device-collaboration.md", en: "docs/cross-device-collaboration.md", titleZh: "跨设备协作设计", titleEn: "Cross-device Collaboration" },
];

const FILE_TO_DOC = {
  "usage.md": ["usage", "zh"],
  "usage.en.md": ["usage", "en"],
  "cli.md": ["cli", "zh"],
  "cli.en.md": ["cli", "en"],
  "linux-desktop.md": ["linux", null],
  "harmony.md": ["harmony", "zh"],
  "harmony.en.md": ["harmony", "en"],
  "self-hosting.md": ["self-hosting", "zh"],
  "self-hosting.en.md": ["self-hosting", "en"],
  "cloudflare/README.md": ["cloudflare", null],
  "development.md": ["development", "zh"],
  "development.en.md": ["development", "en"],
  "collaboration-manual.md": ["collaboration-manual", null],
  "cross-device-collaboration.md": ["cross-device-collaboration", null],
};

function esc(s) {
  return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

function resolveHref(raw, currentFile) {
  if (/^(https?:|mailto:|#)/i.test(raw)) return { href: raw, external: /^https?:/i.test(raw) };
  const dir = path.posix.dirname(currentFile);
  const norm = path.posix.normalize(path.posix.join(dir, raw));
  const clean = norm.replace(/^docs\//, "");
  const hit = FILE_TO_DOC[norm] || FILE_TO_DOC[clean];
  if (hit) {
    const [id, lang] = hit;
    return { href: `?doc=${id}${lang ? `&lang=${lang}` : ""}`, doc: id, external: false };
  }
  return { href: REPO_BLOB + norm.replace(/^\.\//, ""), external: true };
}

function renderInline(text, currentFile) {
  const tokens = [];
  let out = text.replace(/`([^`]+)`/g, (_, code) => {
    tokens.push(`<code>${esc(code)}</code>`);
    return `\x00T${tokens.length - 1}\x00`;
  });
  out = out.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_, label, rawHref) => {
    const { href, external, doc } = resolveHref(rawHref.trim(), currentFile);
    const attrs = external
      ? ` href="${esc(href)}" target="_blank" rel="noopener"`
      : ` href="${esc(href)}"${doc ? ` data-doc-jump="${esc(doc)}"` : ""}`;
    tokens.push(`<a${attrs}>${renderInline(label, currentFile)}</a>`);
    return `\x00T${tokens.length - 1}\x00`;
  });
  out = esc(out);
  out = out.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  out = out.replace(/(^|[^\*])\*([^*\n]+)\*(?!\*)/g, "$1<em>$2</em>");
  return out.replace(/\x00T(\d+)\x00/g, (_, i) => tokens[Number(i)]);
}

function slugify(text, seen) {
  const base = text
    .toLowerCase()
    .replace(/`([^`]+)`/g, "$1")
    .replace(/[^\p{L}\p{N}\s-]/gu, "")
    .trim()
    .replace(/\s+/g, "-") || "sec";
  let slug = base;
  let n = 2;
  while (seen.has(slug)) slug = `${base}-${n++}`;
  seen.add(slug);
  return slug;
}

function mdToHtml(raw, currentFile) {
  const lines = raw.replace(/\r\n/g, "\n").split("\n");
  // 去掉第一行冗余的 **简体中文** | [English](...) 切换条
  if (lines[0] && /^\*\*(简体中文|English)\*\*\s*\|/.test(lines[0])) {
    lines.shift();
    while (lines.length && !lines[0].trim()) lines.shift();
  }

  const toc = [];
  const seenSlugs = new Set();
  const out = [];
  let i = 0;

  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }

    // 代码块
    const fence = /^```([\w-]*)\s*$/.exec(line);
    if (fence) {
      const lang = fence[1] || "";
      const buf = [];
      i++;
      while (i < lines.length && !/^```\s*$/.test(lines[i])) {
        buf.push(lines[i++]);
      }
      i++;
      out.push(`<div class="doc-pre"><button class="doc-copy" type="button">Copy</button><pre${lang ? ` data-lang="${esc(lang)}"` : ""}><code>${esc(buf.join("\n"))}</code></pre></div>`);
      continue;
    }

    // 标题
    const h = /^(#{1,4})\s+(.+?)\s*$/.exec(line);
    if (h) {
      const level = h[1].length;
      const rawTitle = h[2].replace(/\s+#+$/, "");
      const id = slugify(rawTitle, seenSlugs);
      if (level === 2 || level === 3) {
        toc.push({ level, id, text: rawTitle.replace(/`([^`]+)`/g, "$1") });
      }
      out.push(`<h${level} id="${esc(id)}">${renderInline(rawTitle, currentFile)}</h${level}>`);
      i++;
      continue;
    }

    // 分割线
    if (/^---+\s*$/.test(line)) {
      out.push("<hr />");
      i++;
      continue;
    }

    // 引用
    if (/^>\s?/.test(line)) {
      const buf = [];
      while (i < lines.length && /^>\s?/.test(lines[i])) {
        buf.push(lines[i++].replace(/^>\s?/, ""));
      }
      out.push(`<blockquote><p>${renderInline(buf.join(" "), currentFile)}</p></blockquote>`);
      continue;
    }

    // 表格
    if (line.includes("|") && i + 1 < lines.length && /^\s*\|?[\s:-]+\|[\s|:-]*$/.test(lines[i + 1])) {
      const splitRow = (r) => r.trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim());
      const headers = splitRow(line);
      i += 2;
      const rows = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim()) {
        rows.push(splitRow(lines[i++]));
      }
      const thead = `<thead><tr>${headers.map((c) => `<th>${renderInline(c, currentFile)}</th>`).join("")}</tr></thead>`;
      const tbody = `<tbody>${rows.map((r) => `<tr>${r.map((c) => `<td>${renderInline(c, currentFile)}</td>`).join("")}</tr>`).join("")}</tbody>`;
      out.push(`<div class="doc-table-wrap"><table>${thead}${tbody}</table></div>`);
      continue;
    }

    // 列表（支持一层嵌套）
    const ulMatch = /^(\s*)[-*]\s+(.+)$/.exec(line);
    const olMatch = /^(\s*)\d+\.\s+(.+)$/.exec(line);
    if (ulMatch || olMatch) {
      const isOl = !!olMatch;
      const tag = isOl ? "ol" : "ul";
      const items = [];
      while (i < lines.length) {
        const cur = lines[i];
        const m = isOl ? /^(\s*)\d+\.\s+(.+)$/.exec(cur) : /^(\s*)[-*]\s+(.+)$/.exec(cur);
        if (m) {
          const indent = m[1].length;
          if (indent >= 2 && items.length > 0) {
            items[items.length - 1].sub.push(m[2]);
          } else {
            items.push({ text: m[2], sub: [] });
          }
          i++;
        } else if (/^\s{2,}\S/.test(cur) && items.length > 0 && !/^\s*```/.test(cur)) {
          items[items.length - 1].text += " " + cur.trim();
          i++;
        } else {
          break;
        }
      }
      const htmlItems = items.map((it) => {
        const sub = it.sub.length
          ? `<ul>${it.sub.map((s) => `<li>${renderInline(s, currentFile)}</li>`).join("")}</ul>`
          : "";
        return `<li>${renderInline(it.text, currentFile)}${sub}</li>`;
      }).join("");
      out.push(`<${tag}>${htmlItems}</${tag}>`);
      continue;
    }

    // 段落
    const p = [];
    while (
      i < lines.length &&
      lines[i].trim() &&
      !/^(#{1,4}\s|```|>\s?|[-*]\s|\d+\.\s|---+\s*$)/.test(lines[i]) &&
      !(lines[i].includes("|") && i + 1 < lines.length && /^\s*\|?[\s:-]+\|/.test(lines[i + 1]))
    ) {
      p.push(lines[i++].trim());
    }
    out.push(`<p>${renderInline(p.join(" "), currentFile)}</p>`);
  }

  return { html: out.join("\n"), toc };
}

function buildReleasesDoc() {
  const dir = path.join(root, "docs/releases");
  const files = readdirSync(dir)
    .filter((f) => /^v\d+\.\d+\.\d+\.md$/.test(f))
    .sort((a, b) => {
      const pa = a.slice(1, -3).split(".").map(Number);
      const pb = b.slice(1, -3).split(".").map(Number);
      for (let k = 0; k < 3; k++) if (pa[k] !== pb[k]) return pb[k] - pa[k];
      return 0;
    });
  const combined = ["# 更新日志\n", ...files.map((f) => {
    const ver = f.replace(/\.md$/, "");
    const body = readFileSync(path.join(dir, f), "utf8").trim().replace(/^P2PCLI\s+[\d.]+\s*\n+/, "");
    return `## ${ver}\n\n${body}\n`;
  })].join("\n");
  const parsed = mdToHtml(combined, "docs/releases/index.md");
  return {
    id: "releases",
    group: "releases",
    titleZh: "更新日志",
    titleEn: "Release Notes",
    zh: { ...parsed, source: "docs/releases" },
    en: { ...parsed, source: "docs/releases" },
  };
}

const docs = DOC_SOURCES.map((spec) => {
  const zhRaw = readFileSync(path.join(root, spec.zh), "utf8");
  const enRaw = readFileSync(path.join(root, spec.en), "utf8");
  return {
    id: spec.id,
    group: spec.group,
    titleZh: spec.titleZh,
    titleEn: spec.titleEn,
    zh: { ...mdToHtml(zhRaw, spec.zh), source: spec.zh },
    en: { ...mdToHtml(enRaw, spec.en), source: spec.en },
  };
});

docs.push(buildReleasesDoc());

// 文档页（website/src/docs）运行时从 /docs-data.json 读；构建官网时生成，不进仓库
const outPath = path.join(root, "website/public/docs-data.json");
writeFileSync(outPath, JSON.stringify(docs), "utf8");
console.log(`Generated ${docs.length} docs into ${path.relative(root, outPath)} (${Math.round(readFileSync(outPath).length / 1024)} KiB)`);
