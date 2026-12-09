// 远程网页窗口「阅读模式」的数据部分：对方抽出来的对话 HTML 怎么清洗、增量怎么合并、怎么导出 Markdown。
// 逻辑和对方服务自带网页里的 reader_ui.js 一致（那份给“系统默认浏览器”打开时用），这里只换成 TS 和软件的文案。
import { t } from "@/i18n";

export type ReaderSite = "gemini" | "chatgpt" | "claude" | "grok" | "article";

export interface ReaderTurn {
  id?: string;
  index?: number;
  role?: "user" | "assistant" | "article";
  html?: string;
  thoughtsHtml?: string;
}

export interface ReaderConversation {
  href: string;
  title?: string;
  active?: boolean;
}

export interface ReaderState {
  site: ReaderSite | string;
  isChatSite: boolean;
  readable: boolean;
  title: string;
  url: string;
  modelLabel: string;
  isGenerating: boolean;
  hasInput: boolean;
  activeDialog: { text?: string } | null;
  composerAttachments: number;
  composerUploading: boolean;
  turns: ReaderTurn[];
  conversations: ReaderConversation[];
}

// 对方发来的增量消息，字段都可能缺
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type ReaderMessage = Record<string, any>;

const ALLOWED_TAGS = new Set([
  "P", "DIV", "SPAN", "BR", "HR",
  "H1", "H2", "H3", "H4", "H5", "H6",
  "BLOCKQUOTE", "PRE", "CODE",
  "UL", "OL", "LI", "DL", "DT", "DD",
  "DETAILS", "SUMMARY",
  "STRONG", "B", "EM", "I", "U", "S", "DEL", "MARK", "SUB", "SUP", "SMALL", "KBD",
  "A", "TABLE", "THEAD", "TBODY", "TFOOT", "TR", "TH", "TD", "CAPTION",
  "MATH", "MROW", "MI", "MO", "MN", "MSUP", "MSUB", "MSUBSUP",
  "MFRAC", "MSQRT", "MROOT", "MTABLE", "MTR", "MTD", "MTEXT", "MSPACE",
  "MOVER", "MUNDER", "MUNDEROVER",
]);

const DROP_SUBTREE_TAGS = new Set([
  "SCRIPT", "STYLE", "LINK", "IFRAME", "OBJECT", "EMBED", "APPLET",
  "FORM", "INPUT", "TEXTAREA", "SELECT", "BUTTON", "OPTION",
  "SVG", "AUDIO", "VIDEO", "SOURCE", "TRACK", "CANVAS", "NOSCRIPT",
  "META", "BASE", "HEAD", "TITLE",
]);

const SAFE_ATTRS = new Set([
  "colspan", "rowspan",
  "data-img-id", "data-alt", "data-w", "data-h", "data-lang",
  "mathvariant", "display", "xmlns", "stretchy", "fence", "separator",
  "accent", "lspace", "rspace",
]);

export function isSafeHttpUrl(raw: unknown): boolean {
  try {
    const u = new URL(String(raw ?? "").trim());
    return u.protocol === "http:" || u.protocol === "https:";
  } catch {
    return false;
  }
}

/** Gemini、ChatGPT、Claude、Grok 的对话页：打开时默认进阅读模式 */
export function isAiChatUrl(raw: unknown): boolean {
  try {
    const u = new URL(String(raw ?? "").trim());
    if (u.protocol !== "http:" && u.protocol !== "https:") return false;
    const h = u.hostname.toLowerCase();
    const p = u.pathname.toLowerCase();
    return (
      h === "gemini.google.com" ||
      h.endsWith(".gemini.google.com") ||
      h === "chatgpt.com" ||
      h === "chat.openai.com" ||
      h === "claude.ai" ||
      h === "grok.com" ||
      ((h === "x.com" || h === "twitter.com") && p.includes("/grok"))
    );
  } catch {
    return false;
  }
}

function sanitizeClasses(rawClass: string): string {
  return rawClass
    .split(/\s+/)
    .filter((c) =>
      c === "p2p-img-ph" ||
      c === "p2p-math-block" ||
      c === "p2p-math-inline" ||
      c === "p2p-math-fallback" ||
      /^language-[a-z0-9_+-]+$/i.test(c))
    .join(" ");
}

function sanitizeNodeInto(src: Node, dst: Node, doc: Document) {
  if (src.nodeType === Node.TEXT_NODE) {
    dst.appendChild(doc.createTextNode(src.textContent ?? ""));
    return;
  }
  if (src.nodeType !== Node.ELEMENT_NODE) return;
  const el = src as Element;
  const tag = el.tagName.toUpperCase();
  if (DROP_SUBTREE_TAGS.has(tag)) return;
  if (tag === "IMG") {
    const alt = (el.getAttribute("alt") ?? "").trim();
    dst.appendChild(doc.createTextNode(alt ? `[${t("图片")}: ${alt}]` : `[${t("图片")}]`));
    return;
  }
  if (!ALLOWED_TAGS.has(tag)) {
    for (const child of Array.from(el.childNodes)) sanitizeNodeInto(child, dst, doc);
    return;
  }
  const clean = doc.createElement(tag.toLowerCase());
  for (const attr of Array.from(el.attributes)) {
    const name = attr.name.toLowerCase();
    const val = attr.value;
    if (name.startsWith("on") || name === "style" || name === "src" || name === "srcset") continue;
    if (name === "class") {
      const cls = sanitizeClasses(val);
      if (cls) clean.setAttribute("class", cls);
      continue;
    }
    if (tag === "A" && name === "href") {
      if (isSafeHttpUrl(val)) {
        clean.setAttribute("href", val);
        clean.setAttribute("data-remote-href", val);
        clean.setAttribute("rel", "noopener noreferrer");
      }
      continue;
    }
    if (SAFE_ATTRS.has(name)) clean.setAttribute(name, val);
  }
  for (const child of Array.from(el.childNodes)) sanitizeNodeInto(child, clean, doc);
  dst.appendChild(clean);
}

/** 对方网页的 HTML 只留排版用的标签和属性：脚本、样式、事件、外链图片都去掉 */
export function sanitizeHtmlToFragment(rawHtml: string | undefined, doc: Document = document): DocumentFragment {
  const frag = doc.createDocumentFragment();
  if (!rawHtml) return frag;
  const parsed = new DOMParser().parseFromString(String(rawHtml), "text/html");
  for (const child of Array.from(parsed.body?.childNodes ?? [])) sanitizeNodeInto(child, frag, doc);
  return frag;
}

export function emptyReaderState(): ReaderState {
  return {
    site: "article",
    isChatSite: false,
    readable: true,
    title: "",
    url: "",
    modelLabel: "",
    isGenerating: false,
    hasInput: false,
    activeDialog: null,
    composerAttachments: 0,
    composerUploading: false,
    turns: [],
    conversations: [],
  };
}

/** 合并对方发来的整页快照或最后一轮的增量 */
export function applyReaderUpdate(prev: ReaderState | null, msg: ReaderMessage): ReaderState {
  const base = prev ?? emptyReaderState();
  if (!msg || typeof msg !== "object") return base;
  if (msg.kind === "snapshot") {
    return {
      site: msg.site || "article",
      isChatSite: Boolean(msg.isChatSite),
      readable: msg.readable !== false,
      title: msg.title || "",
      url: msg.url || "",
      modelLabel: msg.modelLabel || "",
      isGenerating: Boolean(msg.isGenerating),
      hasInput: Boolean(msg.hasInput),
      activeDialog: msg.activeDialog || null,
      composerAttachments: Number(msg.composerAttachments || 0),
      composerUploading: Boolean(msg.composerUploading),
      turns: Array.isArray(msg.turns) ? msg.turns.slice() : [],
      conversations: Array.isArray(msg.conversations) ? msg.conversations.slice() : base.conversations,
    };
  }
  if (msg.kind === "delta") {
    const turns = base.turns.slice();
    const last = msg.lastTurn as ReaderTurn | undefined;
    if (last) {
      if (turns.length > 0 && (last.index ?? Infinity) < turns.length) turns[last.index!] = last;
      else if (turns.length > 0 && msg.turnCount === turns.length) turns[turns.length - 1] = last;
      else turns.push(last);
    }
    return {
      ...base,
      site: msg.site || base.site,
      url: msg.url || base.url,
      title: msg.title ?? base.title,
      modelLabel: msg.modelLabel ?? base.modelLabel,
      isGenerating: typeof msg.isGenerating === "boolean" ? msg.isGenerating : base.isGenerating,
      hasInput: typeof msg.hasInput === "boolean" ? msg.hasInput : base.hasInput,
      activeDialog: msg.activeDialog !== undefined ? msg.activeDialog : base.activeDialog,
      composerAttachments: typeof msg.composerAttachments === "number" ? msg.composerAttachments : base.composerAttachments,
      composerUploading: typeof msg.composerUploading === "boolean" ? msg.composerUploading : base.composerUploading,
      turns,
      conversations: Array.isArray(msg.conversations) ? msg.conversations.slice() : base.conversations,
    };
  }
  return base;
}

function stripTags(s: string): string {
  return s.replace(/<[^>]+>/g, "");
}

function decodeEntities(s: string): string {
  return s
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, "\"")
    .replace(/&#39;/g, "'")
    .replace(/&nbsp;/g, " ")
    .replace(/&amp;/g, "&");
}

function htmlToMarkdownText(html: string | undefined): string {
  if (!html) return "";
  let s = html;
  s = s.replace(/<pre[^>]*>\s*<code(?:[^>]*data-lang="([^"]*)")?[^>]*>([\s\S]*?)<\/code>\s*<\/pre>/gi,
    (_m, lang: string | undefined, code: string) => `\n\n\`\`\`${lang || ""}\n${decodeEntities(code).trimEnd()}\n\`\`\`\n\n`);
  s = s.replace(/<h([1-6])[^>]*>([\s\S]*?)<\/h\1>/gi, (_m, lvl: string, inner: string) => `\n\n${"#".repeat(Number(lvl))} ${stripTags(inner).trim()}\n\n`);
  s = s.replace(/<li[^>]*>([\s\S]*?)<\/li>/gi, (_m, inner: string) => `\n- ${stripTags(inner).trim()}`);
  s = s.replace(/<br\s*\/?>/gi, "\n");
  s = s.replace(/<\/(p|div|blockquote|tr|table|ul|ol)>/gi, "\n\n");
  s = s.replace(/<t[hd][^>]*>([\s\S]*?)<\/t[hd]>/gi, (_m, inner: string) => `| ${stripTags(inner).replace(/\s+/g, " ").trim()} `);
  s = s.replace(/<span[^>]*class="p2p-img-ph"[^>]*data-alt="([^"]*)"[^>]*>[\s\S]*?<\/span>/gi,
    (_m, alt: string) => `[${t("图片")}: ${decodeEntities(alt || t("图片"))}]`);
  return decodeEntities(stripTags(s)).replace(/\n{3,}/g, "\n\n").trim();
}

/** 整段对话导出成 Markdown */
export function conversationToMarkdown(state: ReaderState | null): string {
  if (!state) return "";
  const lines: string[] = [];
  if (state.title) lines.push(`# ${state.title}`, "");
  if (state.url) lines.push(`> ${t("来源")}: ${state.url}`, "");
  for (const turn of state.turns) {
    if (turn.role === "user") lines.push(`## ${t("我的提问")}`, "", htmlToMarkdownText(turn.html), "");
    else if (turn.role === "assistant") lines.push(`## ${t("AI 回复")}`, "", htmlToMarkdownText(turn.html), "");
    else lines.push(htmlToMarkdownText(turn.html), "");
  }
  return lines.join("\n").replace(/\n{3,}/g, "\n\n").trim();
}

/** 完整画面模式滚动时的画面缓存：滚回看过的位置先拿缓存的画面顶上 */
export class ScrollbackLruCache {
  private map = new Map<string, { bmp: ImageBitmap }>();
  constructor(private maxEntries = 24) {}

  get(key: string) {
    const val = this.map.get(key);
    if (!val) return null;
    this.map.delete(key);
    this.map.set(key, val);
    return val;
  }

  set(key: string, entry: { bmp: ImageBitmap }, active: ImageBitmap | null = null) {
    const old = this.map.get(key);
    if (old) {
      if (old.bmp !== entry.bmp && old.bmp !== active) old.bmp.close();
      this.map.delete(key);
    }
    while (this.map.size >= this.maxEntries) {
      const oldestKey = this.map.keys().next().value as string;
      const evicted = this.map.get(oldestKey);
      this.map.delete(oldestKey);
      if (evicted && evicted.bmp !== entry.bmp && evicted.bmp !== active) evicted.bmp.close();
    }
    this.map.set(key, entry);
  }

  owns(bmp: ImageBitmap | null): boolean {
    if (!bmp) return false;
    for (const v of this.map.values()) if (v.bmp === bmp) return true;
    return false;
  }

  clear(active: ImageBitmap | null = null) {
    for (const v of this.map.values()) if (v.bmp !== active) v.bmp.close();
    this.map.clear();
  }
}

function readBlobAsBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = String(reader.result ?? "");
      const idx = dataUrl.indexOf(",");
      if (idx > 0) resolve(dataUrl.slice(idx + 1));
      else reject(new Error("invalid_data_url"));
    };
    reader.onerror = () => reject(reader.error ?? new Error("read_failed"));
    reader.readAsDataURL(blob);
  });
}

export interface PastedImage { mimeType: string; fileName: string; dataBase64: string }

/** 粘贴的图片：大于 220 KB 时缩到 1920 以内、转成 WebP/JPEG 再发，省流量 */
export async function compressPastedImage(file: File): Promise<PastedImage> {
  const rawMime = file.type || "image/png";
  const rawName = file.name || "clipboard.png";
  const rawB64 = await readBlobAsBase64(file);
  if (file.size <= 220 * 1024) return { mimeType: rawMime, fileName: rawName, dataBase64: rawB64 };
  let bmp: ImageBitmap | null = null;
  try {
    bmp = await createImageBitmap(file);
    const maxDim = Math.max(bmp.width, bmp.height);
    const scale = maxDim > 1920 ? 1920 / maxDim : 1;
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(bmp.width * scale));
    canvas.height = Math.max(1, Math.round(bmp.height * scale));
    const ctx = canvas.getContext("2d");
    if (!ctx) return { mimeType: rawMime, fileName: rawName, dataBase64: rawB64 };
    ctx.drawImage(bmp, 0, 0, canvas.width, canvas.height);
    for (const [mime, ext] of [["image/webp", "webp"], ["image/jpeg", "jpg"]] as const) {
      const blob = await new Promise<Blob | null>((res) => canvas.toBlob(res, mime, 0.86));
      if (blob && blob.size > 0 && blob.size < file.size) {
        const stem = rawName.replace(/\.[^.]+$/, "") || "clipboard";
        return { mimeType: mime, fileName: `${stem}.${ext}`, dataBase64: await readBlobAsBase64(blob) };
      }
    }
  } catch {
    // 压不了就发原图
  } finally {
    bmp?.close();
  }
  return { mimeType: rawMime, fileName: rawName, dataBase64: rawB64 };
}

export function readFileAsBase64(file: Blob): Promise<string> {
  return readBlobAsBase64(file);
}
