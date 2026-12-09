import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import {
  applyReaderUpdate,
  conversationToMarkdown,
  createReaderController,
  sanitizeHtmlToFragment,
  sanitizeHtmlToString,
  ScrollbackLruCache,
} from "../crates/core/src/web_window_assets/reader_ui.js";

// Minimal zero-dependency HTML DOM implementation for testing reader_probe.js & sanitizeHtmlToFragment offline
const VOID_TAGS = new Set(["BR", "HR", "IMG", "INPUT", "META", "LINK", "SOURCE"]);

function decodeHtml(s) {
  return String(s || "")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&nbsp;/g, " ")
    .replace(/&amp;/g, "&");
}

function escapeHtml(s) {
  return String(s || "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

class MiniText {
  constructor(text, ownerDocument) {
    this.nodeType = 3;
    this.textContent = String(text || "");
    this.parentNode = null;
    this.ownerDocument = ownerDocument;
  }
  cloneNode() {
    return new MiniText(this.textContent, this.ownerDocument);
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
}

class MiniFragment {
  constructor(ownerDocument) {
    this.nodeType = 11;
    this.childNodes = [];
    this.ownerDocument = ownerDocument;
  }
  appendChild(node) {
    if (node.nodeType === 11) {
      for (const ch of [...node.childNodes]) this.appendChild(ch);
      return node;
    }
    if (node.parentNode) node.remove();
    node.parentNode = this;
    this.childNodes.push(node);
    return node;
  }
}

class MiniElement {
  constructor(tagName, ownerDocument) {
    this.nodeType = 1;
    this.tagName = String(tagName).toUpperCase();
    this.ownerDocument = ownerDocument;
    this.parentNode = null;
    this.childNodes = [];
    this._attrs = new Map();
    this.disabled = false;
    this.isContentEditable = false;
    this.style = {};
    this._listeners = new Map();
    this.scrollTop = 0;
    this.scrollHeight = 100;
    this.clientHeight = 100;
    this.value = "";
  }
  get parentElement() {
    return this.parentNode && this.parentNode.nodeType === 1 ? this.parentNode : null;
  }
  get attributes() {
    return [...this._attrs.entries()].map(([name, value]) => ({ name, value }));
  }
  getAttribute(name) {
    const k = String(name).toLowerCase();
    return this._attrs.has(k) ? this._attrs.get(k) : null;
  }
  setAttribute(name, val) {
    const k = String(name).toLowerCase();
    this._attrs.set(k, String(val));
    if (k === "contenteditable" && String(val) === "true") this.isContentEditable = true;
    if (k === "disabled") this.disabled = true;
  }
  get src() {
    return this.getAttribute("src") || "";
  }
  set src(v) {
    this.setAttribute("src", v);
  }
  get alt() {
    return this.getAttribute("alt") || "";
  }
  set alt(v) {
    this.setAttribute("alt", v);
  }
  get title() {
    return this.getAttribute("title") || "";
  }
  set title(v) {
    this.setAttribute("title", v);
  }
  removeAttribute(name) {
    this._attrs.delete(String(name).toLowerCase());
  }
  get className() {
    return this.getAttribute("class") || "";
  }
  set className(v) {
    this.setAttribute("class", v);
  }
  get classList() {
    const getList = () => this.className.split(/\s+/).filter(Boolean);
    const setList = (arr) => {
      const unique = [...new Set(arr.filter(Boolean))];
      if (unique.length > 0) this.setAttribute("class", unique.join(" "));
      else this.removeAttribute("class");
    };
    return {
      contains: (c) => getList().includes(c),
      add: (...cls) => setList([...getList(), ...cls]),
      remove: (...cls) => setList(getList().filter((x) => !cls.includes(x))),
      toggle: (c, force) => {
        const has = getList().includes(c);
        const want = force === undefined ? !has : Boolean(force);
        if (want && !has) setList([...getList(), c]);
        if (!want && has) setList(getList().filter((x) => x !== c));
        return want;
      },
    };
  }
  get dataset() {
    const el = this;
    const toAttr = (prop) => "data-" + String(prop).replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());
    return new Proxy({}, {
      get(_t, prop) {
        return el.getAttribute(toAttr(prop)) ?? undefined;
      },
      set(_t, prop, val) {
        el.setAttribute(toAttr(prop), String(val));
        return true;
      },
    });
  }
  addEventListener(type, fn) {
    if (!this._listeners.has(type)) this._listeners.set(type, []);
    this._listeners.get(type).push(fn);
  }
  append(...nodes) {
    for (const n of nodes) {
      if (typeof n === "string") this.appendChild(new MiniText(n, this.ownerDocument));
      else if (n) this.appendChild(n);
    }
  }
  appendChild(node) {
    if (node.nodeType === 11) {
      for (const ch of [...node.childNodes]) this.appendChild(ch);
      return node;
    }
    if (node.parentNode) node.remove();
    node.parentNode = this;
    this.childNodes.push(node);
    return node;
  }
  insertBefore(node, ref) {
    if (!ref) return this.appendChild(node);
    if (node.parentNode) node.remove();
    const idx = this.childNodes.indexOf(ref);
    if (idx < 0) return this.appendChild(node);
    node.parentNode = this;
    this.childNodes.splice(idx, 0, node);
    return node;
  }
  get firstChild() {
    return this.childNodes[0] || null;
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
  replaceWith(other) {
    if (!this.parentNode) return;
    const p = this.parentNode;
    const idx = p.childNodes.indexOf(this);
    if (idx < 0) return;
    if (other.parentNode) other.remove();
    other.parentNode = p;
    p.childNodes.splice(idx, 1, other);
    this.parentNode = null;
  }
  cloneNode(deep = false) {
    const c = new MiniElement(this.tagName, this.ownerDocument);
    for (const [k, v] of this._attrs) c._attrs.set(k, v);
    c.disabled = this.disabled;
    c.isContentEditable = this.isContentEditable;
    if (deep) {
      for (const ch of this.childNodes) c.appendChild(ch.cloneNode(true));
    }
    return c;
  }
  get textContent() {
    return this.childNodes.map((c) => c.textContent).join("");
  }
  set textContent(v) {
    this.childNodes = [];
    if (v !== "" && v != null) this.appendChild(new MiniText(String(v), this.ownerDocument));
  }
  get innerText() {
    return this.textContent;
  }
  get innerHTML() {
    return this.childNodes
      .map((c) => (c.nodeType === 3 ? escapeHtml(c.textContent) : c.nodeType === 8 ? "" : c.outerHTML))
      .join("");
  }
  set innerHTML(v) {
    this.childNodes = [];
    if (v && String(v).trim()) {
      const parsed = parseMiniHtml(String(v));
      for (const ch of [...parsed.body.childNodes]) {
        this.appendChild(ch);
      }
    }
  }
  get outerHTML() {
    const tag = this.tagName.toLowerCase();
    const attrs = [...this._attrs.entries()]
      .map(([k, v]) => ` ${k}="${escapeHtml(v)}"`)
      .join("");
    if (VOID_TAGS.has(this.tagName)) return `<${tag}${attrs}>`;
    return `<${tag}${attrs}>${this.innerHTML}</${tag}>`;
  }
  getBoundingClientRect() {
    const w = Number(this.getAttribute("data-mock-w") || 320);
    const h = Number(this.getAttribute("data-mock-h") || 200);
    return { left: 0, top: 0, width: w, height: h };
  }
  matches(simpleSel) {
    const s = simpleSel.trim();
    if (!s) return false;
    if (s.includes(":not(")) {
      const idx = s.indexOf(":not(");
      const base = s.slice(0, idx);
      const inner = s.slice(idx + 5, -1);
      return (!base || this.matches(base)) && !this.matches(inner);
    }
    // Descendant chain "A B" (support simple 2-part used in tests/probe)
    const parts = s.split(/\s+/);
    if (parts.length > 1) {
      const last = parts[parts.length - 1];
      if (!this.matches(last)) return false;
      let cur = this.parentElement;
      let pIdx = parts.length - 2;
      while (cur && pIdx >= 0) {
        if (cur.matches(parts[pIdx])) pIdx--;
        cur = cur.parentElement;
      }
      return pIdx < 0;
    }
    let rest = s;
    const tagMatch = rest.match(/^[a-zA-Z0-9_-]+/);
    if (tagMatch) {
      if (this.tagName !== tagMatch[0].toUpperCase()) return false;
      rest = rest.slice(tagMatch[0].length);
    }
    while (rest.length > 0) {
      if (rest.startsWith("#")) {
        const m = rest.match(/^#([a-zA-Z0-9_-]+)/);
        if (!m || this.getAttribute("id") !== m[1]) return false;
        rest = rest.slice(m[0].length);
      } else if (rest.startsWith(".")) {
        const m = rest.match(/^\.([a-zA-Z0-9_-]+)/);
        if (!m || !this.classList.contains(m[1])) return false;
        rest = rest.slice(m[0].length);
      } else if (rest.startsWith("[")) {
        const end = rest.indexOf("]");
        if (end < 0) return false;
        const expr = rest.slice(1, end).trim();
        rest = rest.slice(end + 1);
        const opMatch = expr.match(/^([a-zA-Z0-9_-]+)\s*([*^$]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\s]+))(?:\s+i)?$/);
        if (opMatch) {
          const [, attr, op, q1, q2, q3] = opMatch;
          const expected = q1 ?? q2 ?? q3 ?? "";
          const actual = this.getAttribute(attr);
          if (actual == null) return false;
          if (op === "=" && actual !== expected) return false;
          if (op === "*=" && !actual.toLowerCase().includes(expected.toLowerCase())) return false;
          if (op === "^=" && !actual.startsWith(expected)) return false;
          if (op === "$=" && !actual.endsWith(expected)) return false;
        } else if (this.getAttribute(expr) == null) {
          return false;
        }
      } else {
        return false;
      }
    }
    return true;
  }
  closest(selector) {
    let cur = this;
    while (cur && cur.nodeType === 1) {
      if (selector.split(",").some((s) => cur.matches(s))) return cur;
      cur = cur.parentElement;
    }
    return null;
  }
  contains(node) {
    let cur = node;
    while (cur) {
      if (cur === this) return true;
      cur = cur.parentNode;
    }
    return false;
  }
  querySelectorAll(selector) {
    const sels = selector.split(",").map((s) => s.trim()).filter(Boolean);
    const out = [];
    const visit = (node) => {
      for (const ch of node.childNodes) {
        if (ch.nodeType === 1) {
          if (sels.some((s) => ch.matches(s))) out.push(ch);
          visit(ch);
        }
      }
    };
    visit(this);
    return out;
  }
  querySelector(selector) {
    return this.querySelectorAll(selector)[0] || null;
  }
}

class MiniDocument {
  constructor(title = "") {
    this.title = title;
    this.documentElement = new MiniElement("html", this);
    this.body = new MiniElement("body", this);
    this.documentElement.appendChild(this.body);
  }
  createElement(tag) {
    return new MiniElement(tag, this);
  }
  createTextNode(txt) {
    return new MiniText(txt, this);
  }
  createDocumentFragment() {
    return new MiniFragment(this);
  }
  querySelectorAll(sel) {
    return this.documentElement.querySelectorAll(sel);
  }
  querySelector(sel) {
    return this.documentElement.querySelector(sel);
  }
  addEventListener() {}
}

function parseMiniHtml(html, title = "") {
  const doc = new MiniDocument(title);
  const stack = [doc.body];
  const tokenRe = /<!--[\s\S]*?-->|<\/([a-zA-Z0-9_-]+)\s*>|<([a-zA-Z0-9_-]+)((?:\s+[a-zA-Z0-9_:-]+(?:\s*=\s*(?:"[^"]*"|'[^']*'|[^\s"'=<>`]+))?)*)\s*(\/?)>|([^<]+)/g;
  let m;
  while ((m = tokenRe.exec(String(html || ""))) !== null) {
    if (m[1]) {
      const closeTag = m[1].toUpperCase();
      for (let i = stack.length - 1; i > 0; i--) {
        if (stack[i].tagName === closeTag) {
          stack.length = i;
          break;
        }
      }
    } else if (m[2]) {
      const tag = m[2].toUpperCase();
      const attrStr = m[3] || "";
      const selfClose = Boolean(m[4]) || VOID_TAGS.has(tag);
      const el = doc.createElement(tag);
      const attrRe = /([a-zA-Z0-9_:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+)))?/g;
      let am;
      while ((am = attrRe.exec(attrStr)) !== null) {
        const val = am[2] ?? am[3] ?? am[4] ?? "";
        el.setAttribute(am[1], decodeHtml(val));
      }
      stack[stack.length - 1].appendChild(el);
      if (!selfClose) stack.push(el);
    } else if (m[5]) {
      stack[stack.length - 1].appendChild(doc.createTextNode(decodeHtml(m[5])));
    }
  }
  return doc;
}

class MiniDOMParser {
  parseFromString(html) {
    return parseMiniHtml(html);
  }
}

function loadReaderProbeExports() {
  const src = readFileSync(new URL("../crates/core/src/web_window_assets/reader_probe.js", import.meta.url), "utf8");
  const sandbox = {
    __P2PCLI_READER_TEST_ONLY__: true,
    Event: class Event {},
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
  };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: "reader_probe.js" });
  return sandbox.__p2pcliReaderTestExports;
}

const probe = loadReaderProbeExports();

test("detectSite identifies Gemini, ChatGPT, Claude, Grok, and article fallback", () => {
  assert.equal(probe.detectSite("gemini.google.com", "/app/123"), "gemini");
  assert.equal(probe.detectSite("chatgpt.com", "/c/abc"), "chatgpt");
  assert.equal(probe.detectSite("chat.openai.com", "/"), "chatgpt");
  assert.equal(probe.detectSite("claude.ai", "/chat/xyz"), "claude");
  assert.equal(probe.detectSite("grok.com", "/"), "grok");
  assert.equal(probe.detectSite("x.com", "/i/grok"), "grok");
  assert.equal(probe.detectSite("docs.rs", "/tokio"), "article");
});

test("Gemini extraction strips cdk-visually-hidden, code-block buttons, KaTeX HTML, and external img src", () => {
  const html = `
    <nav>
      <a href="/app/aaa" class="is-active">當前對話標題</a>
      <a href="/app/bbb">歷史會話 B</a>
    </nav>
    <main>
      <user-query>
        <div class="query-text">
          <h5 class="cdk-visually-hidden">你说</h5>
          <p class="query-text-line">請總結並給程式碼與公式</p>
        </div>
      </user-query>
      <model-response>
        <model-thoughts>
          <div class="thoughts-content"><p>先思考一下步驟</p></div>
        </model-thoughts>
        <message-content>
          <div class="markdown markdown-main-panel">
            <p>結論如下：</p>
            <table><thead><tr><th>項目</th><th>數值</th></tr></thead><tbody><tr><td>壓縮率</td><td>99%</td></tr></tbody></table>
            <code-block>
              <div class="code-block-decoration"><span>rust</span><button data-test-id="copy-button">複製</button></div>
              <pre><code>fn main() { println!("ok"); }</code></pre>
            </code-block>
            <span class="katex">
              <span class="katex-mathml"><math><mrow><mi>E</mi><mo>=</mo><mi>m</mi><msup><mi>c</mi><mn>2</mn></msup></mrow></math></span>
              <span class="katex-html" aria-hidden="true">E=mc2</span>
            </span>
            <img src="https://encrypted-tbn.gstatic.com/images?q=tbn:xyz" alt="陶哲軒照片" data-mock-w="274" data-mock-h="364" />
            <img src="https://example.com/icon.png" data-mock-w="16" data-mock-h="16" />
          </div>
        </message-content>
      </model-response>
    </main>
    <button class="input-area-switch">Neon 高</button>
    <rich-textarea><div class="ql-editor" contenteditable="true" aria-label="为 Gemini 输入提示"></div></rich-textarea>
  `;
  const doc = parseMiniHtml(html, "最聰明的人 - Google Gemini");
  const snap = probe.extractPageSnapshot(doc, {
    hostname: "gemini.google.com",
    pathname: "/app/aaa",
    href: "https://gemini.google.com/app/aaa",
  });

  assert.equal(snap.site, "gemini");
  assert.equal(snap.isChatSite, true);
  assert.equal(snap.readable, true);
  assert.equal(snap.modelLabel, "Neon 高");
  assert.equal(snap.hasInput, true);
  assert.equal(snap.conversations.length, 2);
  assert.equal(snap.conversations[0].active, true);
  assert.equal(snap.turns.length, 2);

  // User query should NOT duplicate hidden "你说"
  assert.ok(!snap.turns[0].html.includes("你说"));
  assert.ok(snap.turns[0].html.includes("請總結並給程式碼與公式"));

  // Assistant turn checks
  const reply = snap.turns[1];
  assert.ok(reply.thoughtsHtml.includes("先思考一下步驟"));
  assert.ok(reply.html.includes("<table>"));
  assert.ok(reply.html.includes('data-lang="rust"'));
  assert.ok(!reply.html.includes("copy-button"));
  assert.ok(reply.html.includes("<math>"));
  assert.ok(!reply.html.includes("E=mc2"));
  // External img replaced with placeholder, tiny 16x16 icon dropped, zero <img or external src
  assert.ok(!reply.html.includes("<img"));
  assert.ok(!reply.html.includes("encrypted-tbn.gstatic.com"));
  assert.ok(reply.html.includes('class="p2p-img-ph"'));
  assert.ok(reply.html.includes("陶哲軒照片"));
});

test("ChatGPT, Claude, Grok, and article adapters + login guard work properly", () => {
  const gptDoc = parseMiniHtml(`
    <nav><a href="/c/1">Chat 1</a></nav>
    <div data-message-author-role="user"><div class="whitespace-pre-wrap">你好</div></div>
    <div data-message-author-role="assistant"><div class="markdown"><p>Hi there</p></div></div>
    <textarea id="prompt-textarea"></textarea>
  `);
  const gpt = probe.extractPageSnapshot(gptDoc, { hostname: "chatgpt.com", pathname: "/c/1", href: "https://chatgpt.com/c/1" });
  assert.equal(gpt.site, "chatgpt");
  assert.equal(gpt.turns.length, 2);
  assert.equal(gpt.conversations.length, 1);

  const claudeDoc = parseMiniHtml(`
    <a href="/chat/c1">Claude Thread</a>
    <div data-testid="user-message"><p>Question</p></div>
    <div class="font-claude-response"><p>Answer</p></div>
    <div class="ProseMirror" contenteditable="true"></div>
  `);
  const claude = probe.extractPageSnapshot(claudeDoc, { hostname: "claude.ai", pathname: "/chat/c1", href: "https://claude.ai/chat/c1" });
  assert.equal(claude.site, "claude");
  assert.equal(claude.turns.length, 2);

  const loginDoc = parseMiniHtml(`<form><input type="password" /></form><main><p>請登入帳號繼續操作</p></main>`);
  const login = probe.extractPageSnapshot(loginDoc, { hostname: "example.com", pathname: "/login", href: "https://example.com/login" });
  assert.equal(login.site, "article");
  assert.equal(login.readable, false);

  const articleDoc = parseMiniHtml(`<main><h1>技術文件</h1><p>${"這是一段足夠長的技術文章內容，用來驗證一般網頁閱讀兜底模式可以正常抽取。".repeat(6)}</p></main>`);
  const article = probe.extractPageSnapshot(articleDoc, { hostname: "example.com", pathname: "/post", href: "https://example.com/post" });
  assert.equal(article.readable, true);
  assert.equal(article.turns.length, 1);
});

test("sanitizeHtmlToFragment and sanitizeHtmlToString neutralize XSS and external requests", () => {
  const dirty = `
    <p onclick="alert(1)" style="background:url(https://evil.test/track.png)">安全文字</p>
    <script>fetch("https://evil.test/steal")</script>
    <style>body { background: url(https://evil.test/css); }</style>
    <iframe src="https://evil.test/frame"></iframe>
    <img src="https://lh3.googleusercontent.com/secret" alt="截圖" onerror="alert(2)">
    <a href="javascript:alert(3)" onclick="x()">惡意連結</a>
    <a href="https://gemini.google.com/app">安全連結</a>
    <span class="p2p-img-ph evil-class" data-img-id="img-1" data-alt="圖"></span>
  `;

  const hostDoc = new MiniDocument();
  const frag = sanitizeHtmlToFragment(dirty, hostDoc, MiniDOMParser);
  const wrap = hostDoc.createElement("div");
  wrap.appendChild(frag);
  const out = wrap.innerHTML;

  assert.ok(out.includes("安全文字"));
  assert.ok(!out.includes("<script"));
  assert.ok(!out.includes("<style"));
  assert.ok(!out.includes("<iframe"));
  assert.ok(!out.includes("<img"));
  assert.ok(!out.includes("evil.test"));
  assert.ok(!out.includes("googleusercontent.com"));
  assert.ok(!out.includes("onclick"));
  assert.ok(!out.includes("onerror"));
  assert.ok(!out.includes("javascript:"));
  assert.ok(out.includes('data-remote-href="https://gemini.google.com/app"'));
  assert.ok(out.includes('class="p2p-img-ph"'));
  assert.ok(!out.includes("evil-class"));

  const strClean = sanitizeHtmlToString(dirty, null);
  assert.ok(!strClean.includes("<script"));
  assert.ok(!strClean.includes("<img"));
  assert.ok(!strClean.includes("javascript:"));
});

test("buildDeltaOrSnapshot, applyReaderUpdate, conversationToMarkdown, and ScrollbackLruCache work", () => {
  const prev = {
    site: "gemini",
    isChatSite: true,
    readable: true,
    title: "Test",
    url: "https://gemini.google.com/app/1",
    modelLabel: "Neon",
    isGenerating: true,
    hasInput: true,
    turns: [
      { index: 0, id: "u-1", role: "user", html: "<p>Hi</p>", textLen: 2, thoughtsHtml: "" },
      { index: 1, id: "m-2", role: "assistant", html: "<p>Hello</p>", textLen: 5, thoughtsHtml: "" },
    ],
    conversations: [],
  };
  const next = {
    ...prev,
    isGenerating: false,
    turns: [
      prev.turns[0],
      { index: 1, id: "m-2", role: "assistant", html: "<p>Hello World</p>", textLen: 11, thoughtsHtml: "" },
    ],
  };

  const delta = probe.buildDeltaOrSnapshot(prev, next);
  assert.equal(delta.kind, "delta");
  assert.equal(delta.lastTurn.html, "<p>Hello World</p>");

  const merged = applyReaderUpdate(prev, delta);
  assert.equal(merged.isGenerating, false);
  assert.equal(merged.turns[1].html, "<p>Hello World</p>");

  // Switching to a different URL with the same turn count via snapshot must replace all turns
  const switchedSnap = {
    kind: "snapshot",
    site: "gemini",
    isChatSite: true,
    readable: true,
    title: "Other Chat",
    url: "https://gemini.google.com/app/2",
    modelLabel: "Neon",
    isGenerating: false,
    hasInput: true,
    turns: [
      { index: 0, id: "u-1", role: "user", html: "<p>New Q</p>", textLen: 5, thoughtsHtml: "" },
      { index: 1, id: "m-2", role: "assistant", html: "<p>New A</p>", textLen: 5, thoughtsHtml: "" },
    ],
    conversations: [],
  };
  const switched = applyReaderUpdate(merged, switchedSnap);
  assert.equal(switched.url, "https://gemini.google.com/app/2");
  assert.equal(switched.turns[0].html, "<p>New Q</p>");
  assert.equal(switched.turns[1].html, "<p>New A</p>");

  const md = conversationToMarkdown(merged);
  assert.ok(md.includes("# Test"));
  assert.ok(md.includes("## 使用者提問"));
  assert.ok(md.includes("Hello World"));

  // ScrollbackLruCache eviction & ownership
  let closed = [];
  const mkBmp = (id) => ({ id, close() { closed.push(id); } });
  const cache = new ScrollbackLruCache(2);
  const b1 = mkBmp(1);
  const b2 = mkBmp(2);
  const b3 = mkBmp(3);
  cache.set("k1", { bmp: b1 });
  cache.set("k2", { bmp: b2 });
  assert.equal(cache.get("k1").bmp, b1); // k1 refreshed -> k2 is oldest
  cache.set("k3", { bmp: b3 }, b2); // b2 protected as activeBitmap
  assert.deepEqual(closed, []);
  cache.set("k4", { bmp: mkBmp(4) });
  assert.ok(closed.includes(1));
  assert.ok(cache.owns(b3));
  cache.clear();
  assert.equal(cache.size, 0);
});

test("Gemini user-query file-preview-container images, dialog detection, attachments, and delta propagation work", () => {
  const html = `
    <div class="cdk-overlay-container">
      <div class="cdk-overlay-pane">
        <mat-dialog-container role="dialog">
          <p>你添加的照片：允许将上传图片用于此对话吗？</p>
        </mat-dialog-container>
      </div>
    </div>
    <user-query>
      <user-query-content>
        <div class="file-preview-container">
          <img src="https://lh3.googleusercontent.com/user-shot-1" alt="Claude 截圖" data-mock-w="800" data-mock-h="600" />
        </div>
        <div class="query-text">
          <h5 class="cdk-visually-hidden">你说</h5>
          <p class="query-text-line">請看這張圖</p>
        </div>
      </user-query-content>
    </user-query>
    <input-area-v2>
      <div class="text-input-field">
        <uploader-file-preview-container>
          <uploader-file-preview><span>clipboard.png</span></uploader-file-preview>
          <mat-progress-spinner></mat-progress-spinner>
        </uploader-file-preview-container>
        <rich-textarea><div class="ql-editor" contenteditable="true" aria-label="为 Gemini 输入提示"></div></rich-textarea>
      </div>
    </input-area-v2>
  `;
  const doc = parseMiniHtml(html, "Gemini 對話");
  const snap = probe.extractPageSnapshot(doc, {
    hostname: "gemini.google.com",
    pathname: "/app/test1",
    href: "https://gemini.google.com/app/test1",
  });

  assert.equal(snap.turns.length, 1);
  assert.equal(snap.turns[0].role, "user");
  assert.ok(snap.turns[0].html.includes('class="p2p-img-ph"'));
  assert.ok(snap.turns[0].html.includes("Claude 截圖"));
  assert.ok(!snap.turns[0].html.includes("<img"));
  assert.ok(snap.turns[0].html.includes("請看這張圖"));

  assert.ok(snap.activeDialog);
  assert.ok(snap.activeDialog.text.includes("你添加的照片"));
  assert.equal(snap.composerAttachments, 1);
  assert.equal(snap.composerUploading, true);

  // Delta propagation when dialog closes and upload finishes
  const nextDoc = parseMiniHtml(`
    <user-query>
      <user-query-content>
        <div class="file-preview-container">
          <img src="https://lh3.googleusercontent.com/user-shot-1" alt="Claude 截圖" data-mock-w="800" data-mock-h="600" />
        </div>
        <div class="query-text"><p class="query-text-line">請看這張圖</p></div>
      </user-query-content>
    </user-query>
    <input-area-v2>
      <uploader-file-preview><span>clipboard.png</span></uploader-file-preview>
      <rich-textarea><div class="ql-editor" contenteditable="true" aria-label="为 Gemini 输入提示"></div></rich-textarea>
    </input-area-v2>
  `, "Gemini 對話");
  const snap2 = probe.extractPageSnapshot(nextDoc, {
    hostname: "gemini.google.com",
    pathname: "/app/test1",
    href: "https://gemini.google.com/app/test1",
  });
  assert.equal(snap2.activeDialog, null);
  assert.equal(snap2.composerAttachments, 1);
  assert.equal(snap2.composerUploading, false);

  const delta = probe.buildDeltaOrSnapshot(snap, snap2);
  assert.equal(delta.kind, "delta");
  assert.equal(delta.activeDialog, null);
  assert.equal(delta.composerUploading, false);

  const merged = applyReaderUpdate(snap, delta);
  assert.equal(merged.activeDialog, null);
  assert.equal(merged.composerAttachments, 1);
  assert.equal(merged.composerUploading, false);

  // Hidden dialog must be ignored
  const hiddenDlgDoc = parseMiniHtml(`<mat-dialog-container role="dialog" style="display:none"><p>隱藏視窗</p></mat-dialog-container>`);
  assert.equal(probe.detectActiveDialog(hiddenDlgDoc), null);
});

test("findSendButton ignores sidebar submit buttons and disabled buttons, matching enabled composer send button", () => {
  const doc = parseMiniHtml(`
    <nav>
      <button type="submit" aria-label="搜索对话内容"><mat-icon fonticon="send"></mat-icon></button>
    </nav>
    <input-area-v2>
      <button class="send-button" disabled aria-label="发送"><mat-icon fonticon="send"></mat-icon></button>
      <button class="send-button" aria-disabled="true" aria-label="发送"><mat-icon fonticon="send"></mat-icon></button>
      <button class="send-button" aria-label="发送"><mat-icon fonticon="send"></mat-icon></button>
      <button type="submit" aria-label="语音输入"><mat-icon fonticon="mic"></mat-icon></button>
    </input-area-v2>
  `);
  const btn = probe.findSendButton("gemini", doc);
  assert.ok(btn);
  assert.equal(btn.getAttribute("aria-label"), "发送");
  assert.equal(btn.disabled, false);
  assert.equal(btn.getAttribute("aria-disabled"), null);

  const docOnlySidebarAndVoice = parseMiniHtml(`
    <aside><button type="submit" aria-label="更多选项">More</button></aside>
    <input-area-v2><button type="submit" aria-label="语音输入"><mat-icon fonticon="mic"></mat-icon></button></input-area-v2>
  `);
  assert.equal(probe.findSendButton("gemini", docOnlySidebarAndVoice), null);
});

test("index.html renders unambiguous 2-segment mode switcher, dialog banner, attachment strip, image auto-load toggle, and lightbox", () => {
  const html = readFileSync(new URL("../crates/core/src/web_window_assets/index.html", import.meta.url), "utf8");
  assert.ok(html.includes('id="mode-switch"'));
  assert.ok(html.includes('id="btn-mode-reader"'));
  assert.ok(html.includes('id="btn-mode-screen"'));
  assert.ok(html.includes('id="reader-dialog-banner"'));
  assert.ok(html.includes('id="reader-attachments"'));
  assert.ok(html.includes('id="chk-auto-load-images"'));
  assert.ok(html.includes('id="reader-lightbox"'));
  assert.ok(!html.includes('id="btn-mode-toggle"'));
});

test("Gemini generated-image wrapped inside button.image-button is preserved with controls and comments stripped", () => {
  const doc = parseMiniHtml(`
    <main>
      <user-query>
        <div class="query-text"><p class="query-text-line">为我生成一张极尽幻想与炫酷的图片</p></div>
      </user-query>
      <model-response>
        <message-content>
          <div class="markdown markdown-main-panel">
            <response-element>
              <generated-image>
                <div class="loader"></div>
                <single-image class="generated-image large">
                  <div class="image-container">
                    <div class="overlay-container">
                      <button class="image-button">
                        <img class="image loaded" alt="，AI 生成" src="blob:https://gemini.google.com/6778bb59" data-mock-w="708" data-mock-h="398" />
                      </button>
                      <div class="generated-image-controls">
                        <edit-button><button aria-label="编辑图片"><span>修改</span></button></edit-button>
                        <download-generated-image-button><button aria-label="下载"><span>下载</span></button></download-generated-image-button>
                      </div>
                    </div>
                  </div>
                </single-image>
              </generated-image>
            </response-element>
          </div>
        </message-content>
      </model-response>
    </main>
  `, "幻想炫酷图像 - Google Gemini");

  const imgEl = doc.querySelector("model-response img");
  imgEl.complete = true;
  imgEl.naturalWidth = 2720;
  imgEl.naturalHeight = 1530;

  // Inject an Angular-style comment node (nodeType=8) to verify comment stripping
  const mdPanel = doc.querySelector(".markdown-main-panel");
  const fakeComment = {
    nodeType: 8,
    textContent: "",
    cloneNode() {
      return { ...this, parentNode: null };
    },
    remove() {
      if (!this.parentNode) return;
      const idx = this.parentNode.childNodes.indexOf(this);
      if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
      this.parentNode = null;
    },
  };
  mdPanel.appendChild(fakeComment);

  const snap = probe.extractPageSnapshot(doc, {
    hostname: "gemini.google.com",
    pathname: "/app/720ceb4de515a312",
    href: "https://gemini.google.com/app/720ceb4de515a312",
  });

  assert.equal(snap.turns.length, 2);
  const aiTurn = snap.turns[1];
  assert.equal(aiTurn.role, "assistant");
  assert.ok(aiTurn.html.includes('class="p2p-img-ph"'));
  assert.ok(aiTurn.html.includes('data-img-kind="generated"'));
  assert.ok(aiTurn.html.includes('data-img-state="ready"'));
  assert.ok(aiTurn.html.includes('data-alt="AI 生成"'));
  assert.ok(aiTurn.html.includes('data-w="2720"'));
  assert.ok(aiTurn.html.includes('data-h="1530"'));
  assert.ok(!aiTurn.html.includes("<button"));
  assert.ok(!aiTurn.html.includes("<img"));
  assert.ok(!aiTurn.html.includes("修改"));
  assert.ok(!aiTurn.html.includes("下载"));

  const hostDoc = new MiniDocument();
  const frag = sanitizeHtmlToFragment(aiTurn.html, hostDoc, MiniDOMParser);
  const wrap = hostDoc.createElement("div");
  wrap.appendChild(frag);
  assert.ok(wrap.innerHTML.includes('class="p2p-img-ph"'));
  assert.ok(wrap.innerHTML.includes('data-img-kind="generated"'));
  assert.ok(wrap.innerHTML.includes('data-img-state="ready"'));
});

test("Gemini user-uploaded image wrapped in button.preview-image-button is preserved", () => {
  const doc = parseMiniHtml(`
    <user-query>
      <div class="file-preview-container">
        <button class="preview-image-button large-preview-image">
          <img src="blob:https://gemini.google.com/9ad5fff0" alt="所上传图片的预览图" data-mock-w="400" data-mock-h="270" />
        </button>
      </div>
      <div class="query-text"><p class="query-text-line">对这张图片作一个点评吧</p></div>
    </user-query>
  `);
  const imgEl = doc.querySelector("user-query img");
  imgEl.complete = true;
  imgEl.naturalWidth = 1522;
  imgEl.naturalHeight = 1033;

  const snap = probe.extractPageSnapshot(doc, {
    hostname: "gemini.google.com",
    pathname: "/app/2c244460db0bf0ee",
    href: "https://gemini.google.com/app/2c244460db0bf0ee",
  });

  assert.equal(snap.turns.length, 1);
  assert.ok(snap.turns[0].html.includes('class="p2p-img-ph"'));
  assert.ok(snap.turns[0].html.includes('data-w="1522"'));
  assert.ok(snap.turns[0].html.includes('data-h="1033"'));
  assert.ok(!snap.turns[0].html.includes("<button"));
});

test("Gemini in-progress image generation emits loading placeholder before img is ready", () => {
  // Case 1: <generated-image> exists with loader before <img> mounts
  const docLoading = parseMiniHtml(`
    <model-response>
      <message-content>
        <div class="markdown markdown-main-panel">
          <generated-image><div class="loader"></div></generated-image>
        </div>
      </message-content>
    </model-response>
  `);
  const snap1 = probe.extractPageSnapshot(docLoading, {
    hostname: "gemini.google.com",
    pathname: "/app/pending1",
    href: "https://gemini.google.com/app/pending1",
  });
  assert.ok(snap1.turns[0].html.includes('class="p2p-img-loading"'));
  assert.ok(snap1.turns[0].html.includes("AI 圖片生成中"));

  // Case 2: <img> mounted with src, but complete=false and naturalWidth=0
  const docDecoding = parseMiniHtml(`
    <model-response>
      <message-content>
        <div class="markdown markdown-main-panel">
          <generated-image><button><img src="blob:https://gemini.google.com/pending" alt="，AI 生成" /></button></generated-image>
        </div>
      </message-content>
    </model-response>
  `);
  const decodingImg = docDecoding.querySelector("img");
  decodingImg.complete = false;
  decodingImg.naturalWidth = 0;
  decodingImg.naturalHeight = 0;
  const snap2 = probe.extractPageSnapshot(docDecoding, {
    hostname: "gemini.google.com",
    pathname: "/app/pending2",
    href: "https://gemini.google.com/app/pending2",
  });
  assert.ok(snap2.turns[0].html.includes('class="p2p-img-ph"'));
  assert.ok(snap2.turns[0].html.includes('data-img-state="loading"'));
  assert.ok(snap2.turns[0].html.includes('data-img-kind="generated"'));
});

test("ChatGPT sibling image outside .markdown wrapped in button is preserved", () => {
  const doc = parseMiniHtml(`
    <div data-message-author-role="assistant">
      <div class="markdown"><p>Here is the generated artwork:</p></div>
      <div class="image-gen-container">
        <button type="button" aria-label="Open image">
          <img src="https://files.oaiusercontent.com/gen-1.png" alt="Cyberpunk city" data-mock-w="1024" data-mock-h="1024" />
        </button>
      </div>
    </div>
  `);
  const imgEl = doc.querySelector("img");
  imgEl.complete = true;
  imgEl.naturalWidth = 1024;
  imgEl.naturalHeight = 1024;

  const snap = probe.extractPageSnapshot(doc, {
    hostname: "chatgpt.com",
    pathname: "/c/test-img",
    href: "https://chatgpt.com/c/test-img",
  });
  assert.equal(snap.turns.length, 1);
  assert.ok(snap.turns[0].html.includes("Here is the generated artwork:"));
  assert.ok(snap.turns[0].html.includes('class="p2p-img-ph"'));
  assert.ok(snap.turns[0].html.includes("Cyberpunk city"));
  assert.ok(!snap.turns[0].html.includes("<button"));
});

test("createReaderController auto-loads chat images and survives delta replacement during fetch", () => {
  const indexHtml = readFileSync(new URL("../crates/core/src/web_window_assets/index.html", import.meta.url), "utf8");
  const doc = parseMiniHtml(indexHtml);
  const rootEl = doc.querySelector("#reader-root");

  const prevDoc = globalThis.document;
  const prevParser = globalThis.DOMParser;
  const prevRaf = globalThis.requestAnimationFrame;
  const prevWin = globalThis.window;
  const prevIo = globalThis.IntersectionObserver;

  const fetched = [];
  globalThis.document = doc;
  globalThis.DOMParser = MiniDOMParser;
  globalThis.requestAnimationFrame = (cb) => cb();
  globalThis.window = { innerWidth: 1440 };
  globalThis.IntersectionObserver = undefined;

  try {
    const ctrl = createReaderController({
      rootEl,
      autoLoadImages: true,
      onFetchImage: (imgId, opts) => {
        fetched.push({ imgId, opts });
      },
    });

    ctrl.handleMessage({
      kind: "snapshot",
      site: "gemini",
      isChatSite: true,
      readable: true,
      title: "幻想炫酷图像",
      url: "https://gemini.google.com/app/test-imggen",
      modelLabel: "Pro",
      isGenerating: true,
      hasInput: true,
      turns: [
        { index: 0, id: "u-1", role: "user", html: "<p>画一张图</p>", textLen: 4, thoughtsHtml: "" },
        {
          index: 1,
          id: "m-2",
          role: "assistant",
          html: '<span class="p2p-img-ph" data-img-id="img-ep1-1" data-alt="AI 生成" data-w="2720" data-h="1530" data-img-state="ready" data-img-kind="generated"></span>',
          textLen: 0,
          thoughtsHtml: "",
        },
      ],
      conversations: [],
    });

    assert.equal(fetched.length, 1);
    assert.equal(fetched[0].imgId, "img-ep1-1");

    // Simulate a delta replacing the last turn card BEFORE image result arrives
    ctrl.handleMessage({
      kind: "delta",
      site: "gemini",
      url: "https://gemini.google.com/app/test-imggen",
      title: "幻想炫酷图像",
      modelLabel: "Pro",
      isGenerating: false,
      hasInput: true,
      turnCount: 2,
      lastTurn: {
        index: 1,
        id: "m-2",
        role: "assistant",
        html: '<span class="p2p-img-ph" data-img-id="img-ep1-1" data-alt="AI 生成" data-w="2720" data-h="1530" data-img-state="ready" data-img-kind="generated"></span><p>已完成</p>',
        textLen: 3,
        thoughtsHtml: "",
      },
    });

    // Still only 1 fetch (deduplicated while in-flight)
    assert.equal(fetched.length, 1);

    // Deliver the fetched image; must update the newly replaced DOM box
    ctrl.handleImageResult({
      imgId: "img-ep1-1",
      dataUrl: "data:image/webp;base64,UklGRh4AAABXRUJQVlA4",
      bytes: 12345,
      width: 1024,
      height: 576,
      naturalWidth: 2720,
      naturalHeight: 1530,
      isFullRes: false,
    });

    const renderedImgs = rootEl.querySelectorAll(".reader-loaded-img");
    assert.equal(renderedImgs.length, 1);
    assert.equal(renderedImgs[0].getAttribute("src"), "data:image/webp;base64,UklGRh4AAABXRUJQVlA4");
    const footerText = rootEl.querySelector(".reader-img-meta")?.textContent || "";
    assert.ok(footerText.includes("12.1 KB WebP"));
    assert.ok(footerText.includes("2720×1530"));
  } finally {
    globalThis.document = prevDoc;
    globalThis.DOMParser = prevParser;
    globalThis.requestAnimationFrame = prevRaf;
    globalThis.window = prevWin;
    globalThis.IntersectionObserver = prevIo;
  }
});
