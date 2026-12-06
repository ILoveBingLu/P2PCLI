const ALLOWED_TAGS = new Set([
  'P', 'DIV', 'SPAN', 'BR', 'HR',
  'H1', 'H2', 'H3', 'H4', 'H5', 'H6',
  'BLOCKQUOTE', 'PRE', 'CODE',
  'UL', 'OL', 'LI', 'DL', 'DT', 'DD',
  'DETAILS', 'SUMMARY',
  'STRONG', 'B', 'EM', 'I', 'U', 'S', 'DEL', 'MARK', 'SUB', 'SUP', 'SMALL', 'KBD',
  'A', 'TABLE', 'THEAD', 'TBODY', 'TFOOT', 'TR', 'TH', 'TD', 'CAPTION',
  'MATH', 'MROW', 'MI', 'MO', 'MN', 'MSUP', 'MSUB', 'MSUBSUP',
  'MFRAC', 'MSQRT', 'MROOT', 'MTABLE', 'MTR', 'MTD', 'MTEXT', 'MSPACE',
  'MOVER', 'MUNDER', 'MUNDEROVER',
]);

const DROP_SUBTREE_TAGS = new Set([
  'SCRIPT', 'STYLE', 'LINK', 'IFRAME', 'OBJECT', 'EMBED', 'APPLET',
  'FORM', 'INPUT', 'TEXTAREA', 'SELECT', 'BUTTON', 'OPTION',
  'SVG', 'AUDIO', 'VIDEO', 'SOURCE', 'TRACK', 'CANVAS', 'NOSCRIPT',
  'META', 'BASE', 'HEAD', 'TITLE',
]);

const SAFE_ATTRS = new Set([
  'colspan', 'rowspan',
  'data-img-id', 'data-alt', 'data-w', 'data-h', 'data-lang',
  'mathvariant', 'display', 'xmlns', 'stretchy', 'fence', 'separator',
  'accent', 'lspace', 'rspace',
]);

function isSafeHttpUrl(raw) {
  try {
    const u = new URL(String(raw || '').trim());
    return u.protocol === 'http:' || u.protocol === 'https:';
  } catch {
    return false;
  }
}

function sanitizeClasses(rawClass) {
  return String(rawClass || '')
    .split(/\s+/)
    .filter(
      (c) =>
        c === 'p2p-img-ph' ||
        c === 'p2p-math-block' ||
        c === 'p2p-math-inline' ||
        c === 'p2p-math-fallback' ||
        /^language-[a-z0-9_+-]+$/i.test(c),
    )
    .join(' ');
}

function sanitizeNodeInto(srcNode, dstParent, doc) {
  if (!srcNode) return;
  if (srcNode.nodeType === 3) {
    dstParent.appendChild(doc.createTextNode(srcNode.textContent || ''));
    return;
  }
  if (srcNode.nodeType !== 1) return;

  const tag = String(srcNode.tagName || '').toUpperCase();
  if (DROP_SUBTREE_TAGS.has(tag)) {
    return;
  }
  if (tag === 'IMG') {
    const alt = (srcNode.getAttribute?.('alt') || '').trim();
    dstParent.appendChild(doc.createTextNode(alt ? `[圖片: ${alt}]` : '[圖片]'));
    return;
  }

  if (!ALLOWED_TAGS.has(tag)) {
    for (const child of srcNode.childNodes || []) {
      sanitizeNodeInto(child, dstParent, doc);
    }
    return;
  }

  const cleanEl = doc.createElement(tag.toLowerCase());
  const attrs = srcNode.attributes || [];
  for (let i = 0; i < attrs.length; i++) {
    const attr = attrs[i];
    const name = String(attr.name || '').toLowerCase();
    const val = String(attr.value || '');
    if (name.startsWith('on') || name === 'style' || name === 'src' || name === 'srcset') {
      continue;
    }
    if (name === 'class') {
      const safeCls = sanitizeClasses(val);
      if (safeCls) cleanEl.setAttribute('class', safeCls);
      continue;
    }
    if (tag === 'A' && name === 'href') {
      if (isSafeHttpUrl(val)) {
        cleanEl.setAttribute('href', val);
        cleanEl.setAttribute('data-remote-href', val);
        cleanEl.setAttribute('rel', 'noopener noreferrer');
      }
      continue;
    }
    if (SAFE_ATTRS.has(name)) {
      cleanEl.setAttribute(name, val);
    }
  }

  for (const child of srcNode.childNodes || []) {
    sanitizeNodeInto(child, cleanEl, doc);
  }
  dstParent.appendChild(cleanEl);
}

export function sanitizeHtmlToFragment(rawHtml, doc = globalThis.document, ParserCtor = globalThis.DOMParser) {
  const frag = doc.createDocumentFragment();
  if (!rawHtml) return frag;
  if (typeof ParserCtor !== 'function') {
    const fallback = doc.createElement('p');
    fallback.textContent = String(rawHtml).replace(/<[^>]*>/g, '');
    frag.appendChild(fallback);
    return frag;
  }
  const parser = new ParserCtor();
  const parsed = parser.parseFromString(String(rawHtml), 'text/html');
  const body = parsed?.body;
  if (!body) return frag;
  for (const child of body.childNodes || []) {
    sanitizeNodeInto(child, frag, doc);
  }
  return frag;
}

export function sanitizeHtmlToString(rawHtml, ParserCtor = globalThis.DOMParser) {
  if (typeof ParserCtor === 'function' && typeof globalThis.document !== 'undefined') {
    const host = globalThis.document.createElement('div');
    host.appendChild(sanitizeHtmlToFragment(rawHtml, globalThis.document, ParserCtor));
    return host.innerHTML;
  }
  let s = String(rawHtml || '');
  for (const tag of DROP_SUBTREE_TAGS) {
    const re = new RegExp(`<${tag}\\b[^>]*>[\\s\\S]*?<\\/${tag}>`, 'gi');
    s = s.replace(re, '');
    const selfRe = new RegExp(`<${tag}\\b[^>]*\\/?>`, 'gi');
    s = s.replace(selfRe, '');
  }
  s = s.replace(/<img\b[^>]*>/gi, '[圖片]');
  s = s.replace(/\son[a-z]+\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '');
  s = s.replace(/\sstyle\s*=\s*(?:"[^"]*"|'[^']*'|[^\s>]+)/gi, '');
  s = s.replace(/\shref\s*=\s*("javascript:[^"]*"|'javascript:[^']*'|javascript:[^\s>]+)/gi, '');
  return s;
}

export function applyReaderUpdate(prevState, msg) {
  const base = prevState || {
    site: 'article',
    isChatSite: false,
    readable: true,
    title: '',
    url: '',
    modelLabel: '',
    isGenerating: false,
    hasInput: false,
    turns: [],
    conversations: [],
  };
  if (!msg || typeof msg !== 'object') return base;
  if (msg.kind === 'snapshot') {
    return {
      site: msg.site || 'article',
      isChatSite: Boolean(msg.isChatSite),
      readable: msg.readable !== false,
      title: msg.title || '',
      url: msg.url || '',
      modelLabel: msg.modelLabel || '',
      isGenerating: Boolean(msg.isGenerating),
      hasInput: Boolean(msg.hasInput),
      turns: Array.isArray(msg.turns) ? msg.turns.slice() : [],
      conversations: Array.isArray(msg.conversations) ? msg.conversations.slice() : base.conversations,
    };
  }
  if (msg.kind === 'delta') {
    const nextTurns = base.turns.slice();
    if (msg.lastTurn) {
      if (nextTurns.length > 0 && msg.lastTurn.index < nextTurns.length) {
        nextTurns[msg.lastTurn.index] = msg.lastTurn;
      } else if (nextTurns.length > 0 && msg.turnCount === nextTurns.length) {
        nextTurns[nextTurns.length - 1] = msg.lastTurn;
      } else {
        nextTurns.push(msg.lastTurn);
      }
    }
    return {
      ...base,
      site: msg.site || base.site,
      url: msg.url || base.url,
      title: msg.title ?? base.title,
      modelLabel: msg.modelLabel ?? base.modelLabel,
      isGenerating: typeof msg.isGenerating === 'boolean' ? msg.isGenerating : base.isGenerating,
      hasInput: typeof msg.hasInput === 'boolean' ? msg.hasInput : base.hasInput,
      turns: nextTurns,
      conversations: Array.isArray(msg.conversations) ? msg.conversations.slice() : base.conversations,
    };
  }
  return base;
}

function htmlToMarkdownText(html) {
  if (!html) return '';
  let s = String(html);
  s = s.replace(/<pre[^>]*>\s*<code(?:[^>]*data-lang="([^"]*)")?[^>]*>([\s\S]*?)<\/code>\s*<\/pre>/gi, (_m, lang, code) => {
    const decoded = decodeEntities(code);
    return `\n\n\`\`\`${lang || ''}\n${decoded.trimEnd()}\n\`\`\`\n\n`;
  });
  s = s.replace(/<h([1-6])[^>]*>([\s\S]*?)<\/h\1>/gi, (_m, lvl, inner) => `\n\n${'#'.repeat(Number(lvl))} ${stripTags(inner).trim()}\n\n`);
  s = s.replace(/<li[^>]*>([\s\S]*?)<\/li>/gi, (_m, inner) => `\n- ${stripTags(inner).trim()}`);
  s = s.replace(/<br\s*\/?>/gi, '\n');
  s = s.replace(/<\/(p|div|blockquote|tr|table|ul|ol)>/gi, '\n\n');
  s = s.replace(/<t[hd][^>]*>([\s\S]*?)<\/t[hd]>/gi, (_m, inner) => `| ${stripTags(inner).replace(/\s+/g, ' ').trim()} `);
  s = s.replace(/<span[^>]*class="p2p-img-ph"[^>]*data-alt="([^"]*)"[^>]*>[\s\S]*?<\/span>/gi, (_m, alt) => `[圖片: ${decodeEntities(alt || '圖片')}]`);
  return decodeEntities(stripTags(s))
    .replace(/\n{3,}/g, '\n\n')
    .trim();
}

function stripTags(s) {
  return String(s || '').replace(/<[^>]+>/g, '');
}

function decodeEntities(s) {
  return String(s || '')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&nbsp;/g, ' ')
    .replace(/&amp;/g, '&');
}

export function conversationToMarkdown(state) {
  if (!state) return '';
  const lines = [];
  if (state.title) {
    lines.push(`# ${state.title}`, '');
  }
  if (state.url) {
    lines.push(`> 來源：${state.url}`, '');
  }
  for (const t of state.turns || []) {
    if (t.role === 'user') {
      lines.push('## 使用者提問', '', htmlToMarkdownText(t.html), '');
    } else if (t.role === 'assistant') {
      lines.push('## AI 回覆', '', htmlToMarkdownText(t.html), '');
    } else {
      lines.push(htmlToMarkdownText(t.html), '');
    }
  }
  return lines.join('\n').replace(/\n{3,}/g, '\n\n').trim();
}

export class ScrollbackLruCache {
  constructor(maxEntries = 24) {
    this.maxEntries = Math.max(1, maxEntries);
    this.map = new Map();
  }

  get(key) {
    if (!this.map.has(key)) return null;
    const val = this.map.get(key);
    this.map.delete(key);
    this.map.set(key, val);
    return val;
  }

  set(key, entry, activeBitmap = null) {
    if (this.map.has(key)) {
      const old = this.map.get(key);
      if (old?.bmp && old.bmp !== entry?.bmp && old.bmp !== activeBitmap) {
        try { old.bmp.close?.(); } catch {}
      }
      this.map.delete(key);
    }
    while (this.map.size >= this.maxEntries) {
      const oldestKey = this.map.keys().next().value;
      const evicted = this.map.get(oldestKey);
      this.map.delete(oldestKey);
      if (evicted?.bmp && evicted.bmp !== entry?.bmp && evicted.bmp !== activeBitmap) {
        try { evicted.bmp.close?.(); } catch {}
      }
    }
    this.map.set(key, entry);
  }

  owns(bmp) {
    if (!bmp) return false;
    for (const v of this.map.values()) {
      if (v?.bmp === bmp) return true;
    }
    return false;
  }

  clear(activeBitmap = null) {
    for (const v of this.map.values()) {
      if (v?.bmp && v.bmp !== activeBitmap) {
        try { v.bmp.close?.(); } catch {}
      }
    }
    this.map.clear();
  }

  get size() {
    return this.map.size;
  }
}

const SITE_LABELS = {
  gemini: '✦ Gemini',
  chatgpt: 'ChatGPT',
  claude: 'Claude',
  grok: 'Grok',
  article: '📖 極速閱讀',
};

const READER_CACHE_KEY = 'p2pcli_web_window_reader_cache_v1';

function loadConvCache() {
  try {
    const raw = sessionStorage.getItem(READER_CACHE_KEY);
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

function saveConvCache(url, state) {
  if (!url || !state || !Array.isArray(state.turns) || state.turns.length === 0) return;
  try {
    const cache = loadConvCache();
    cache[url] = { state, savedAt: Date.now() };
    const entries = Object.entries(cache).sort((a, b) => (b[1]?.savedAt || 0) - (a[1]?.savedAt || 0)).slice(0, 8);
    sessionStorage.setItem(READER_CACHE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch {}
}

export function createReaderController({
  rootEl,
  onSendText,
  onStopGen,
  onSelectConv,
  onSync,
  onSwitchToScreen,
  onFetchImage,
  onOpenRemoteUrl,
  onPasteImage,
  onShowToast,
}) {
  const siteBadge = rootEl.querySelector('#reader-site-badge');
  const modelBadge = rootEl.querySelector('#reader-model-badge');
  const btnSidebar = rootEl.querySelector('#btn-reader-sidebar');
  const btnCopyMd = rootEl.querySelector('#btn-reader-copy-md');
  const btnSync = rootEl.querySelector('#btn-reader-sync');
  const btnToScreen = rootEl.querySelector('#btn-reader-to-screen');
  const bannerEl = rootEl.querySelector('#reader-offline-banner');
  const sidebarEl = rootEl.querySelector('#reader-sidebar');
  const convListEl = rootEl.querySelector('#reader-conv-list');
  const scrollEl = rootEl.querySelector('#reader-scroll');
  const contentEl = rootEl.querySelector('#reader-content');
  const composerEl = rootEl.querySelector('#reader-composer');
  const inputEl = rootEl.querySelector('#reader-input');
  const btnSend = rootEl.querySelector('#reader-send');
  const btnStop = rootEl.querySelector('#reader-stop');

  let state = null;
  let sidebarOpen = false;
  let pendingStickyBottom = false;
  const imageCache = new Map();
  const pendingImageEls = new Map();

  function isNearBottom() {
    return scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight < 120;
  }

  function formatSize(bytes) {
    if (!bytes) return '';
    return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
  }

  function enhanceRenderedDom(container) {
    for (const pre of container.querySelectorAll('pre')) {
      const code = pre.querySelector('code');
      const lang = code?.getAttribute('data-lang') || '';
      const bar = document.createElement('div');
      bar.className = 'reader-code-bar';
      const label = document.createElement('span');
      label.textContent = lang || 'code';
      const copyBtn = document.createElement('button');
      copyBtn.type = 'button';
      copyBtn.className = 'reader-code-copy';
      copyBtn.textContent = '複製';
      copyBtn.addEventListener('click', async () => {
        try {
          await navigator.clipboard.writeText(code?.textContent || pre.textContent || '');
          onShowToast?.('已複製程式碼');
        } catch {
          onShowToast?.('複製失敗，請手動選取');
        }
      });
      bar.append(label, copyBtn);
      pre.insertBefore(bar, pre.firstChild);
    }

    for (const ph of container.querySelectorAll('span.p2p-img-ph')) {
      const imgId = ph.getAttribute('data-img-id') || '';
      const alt = ph.getAttribute('data-alt') || '圖片';
      const w = ph.getAttribute('data-w') || '0';
      const h = ph.getAttribute('data-h') || '0';
      const wrap = document.createElement('div');
      wrap.className = 'reader-img-box';
      const cached = imageCache.get(imgId);
      if (cached) {
        const img = document.createElement('img');
        img.src = cached;
        img.alt = alt;
        img.className = 'reader-loaded-img';
        wrap.appendChild(img);
      } else {
        const btn = document.createElement('button');
        btn.type = 'button';
        btn.className = 'reader-img-btn';
        const dim = Number(w) > 0 && Number(h) > 0 ? ` (${w}×${h})` : '';
        btn.textContent = `🖼️ 載入圖片：${alt}${dim}`;
        btn.addEventListener('click', () => {
          btn.disabled = true;
          btn.textContent = '正在透過 Mac 2 壓縮抓取圖片…';
          pendingImageEls.set(imgId, wrap);
          onFetchImage?.(imgId);
        });
        wrap.appendChild(btn);
      }
      ph.replaceWith(wrap);
    }

    for (const a of container.querySelectorAll('a[data-remote-href]')) {
      const url = a.getAttribute('data-remote-href');
      const handleLink = (e) => {
        e.preventDefault();
        if (url) onOpenRemoteUrl?.(url);
      };
      a.addEventListener('click', handleLink);
      a.addEventListener('auxclick', handleLink);
    }
  }

  function renderTurnNode(t) {
    const card = document.createElement('article');
    card.className = `reader-turn is-${t.role || 'assistant'}`;
    card.dataset.turnId = t.id || String(t.index || 0);

    const roleTag = document.createElement('div');
    roleTag.className = 'reader-turn-role';
    roleTag.textContent = t.role === 'user' ? '你' : t.role === 'article' ? '正文' : 'AI';
    card.appendChild(roleTag);

    if (t.thoughtsHtml) {
      const det = document.createElement('details');
      det.className = 'reader-thoughts';
      const sum = document.createElement('summary');
      sum.textContent = '思考過程（點擊展開）';
      const thBody = document.createElement('div');
      thBody.className = 'reader-thoughts-body';
      thBody.appendChild(sanitizeHtmlToFragment(t.thoughtsHtml, document, DOMParser));
      enhanceRenderedDom(thBody);
      det.append(sum, thBody);
      card.appendChild(det);
    }

    const body = document.createElement('div');
    body.className = 'reader-turn-body';
    body.appendChild(sanitizeHtmlToFragment(t.html, document, DOMParser));
    enhanceRenderedDom(body);
    card.appendChild(body);
    return card;
  }

  function renderConversations() {
    const convs = state?.conversations || [];
    btnSidebar.classList.toggle('hidden', convs.length === 0);
    if (convs.length === 0) {
      sidebarEl.classList.add('hidden');
      return;
    }
    sidebarEl.classList.toggle('hidden', !sidebarOpen);
    convListEl.innerHTML = '';
    for (const c of convs) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = `reader-conv-item${c.active ? ' is-active' : ''}`;
      btn.textContent = c.title || c.href;
      btn.title = c.title || c.href;
      btn.addEventListener('click', () => {
        const cached = loadConvCache();
        let hitCache = false;
        for (const [k, v] of Object.entries(cached)) {
          if (k.includes(c.href) && v?.state) {
            renderState(v.state, false, false);
            hitCache = true;
            break;
          }
        }
        if (!hitCache) {
          onShowToast?.('正在切換歷史對話…');
        }
        onSelectConv?.(c.href);
        if (window.innerWidth < 860) {
          sidebarOpen = false;
          sidebarEl.classList.add('hidden');
        }
      });
      convListEl.appendChild(btn);
    }
  }

  function renderState(nextState, preserveScroll = true, isDelta = false) {
    const wasBottom = preserveScroll && isNearBottom();
    const prevCount = state?.turns?.length || 0;
    const prevUrl = state?.url || '';
    state = nextState;

    siteBadge.textContent = SITE_LABELS[state.site] || '📖 極速閱讀';
    modelBadge.textContent = state.modelLabel || '';
    modelBadge.classList.toggle('hidden', !state.modelLabel);

    composerEl.classList.toggle('hidden', !state.isChatSite && !state.hasInput);
    btnStop.classList.toggle('hidden', !state.isGenerating);
    btnSend.classList.toggle('is-streaming', Boolean(state.isGenerating));

    renderConversations();

    if (!state.readable) {
      contentEl.innerHTML = '';
      const empty = document.createElement('div');
      empty.className = 'reader-empty';
      empty.innerHTML = `
        <h3>此頁面較適合「完整畫面」操作</h3>
        <p>目前頁面沒有偵測到足夠的對話或長文結構（可能是登入框、控制台或互動畫布）。</p>
      `;
      const swBtn = document.createElement('button');
      swBtn.type = 'button';
      swBtn.className = 'cta-btn primary';
      swBtn.textContent = '🖼️ 切回完整畫面模式';
      swBtn.addEventListener('click', () => onSwitchToScreen?.());
      empty.appendChild(swBtn);
      contentEl.appendChild(empty);
      return;
    }

    if (state.turns.length === 0) {
      contentEl.innerHTML = '';
      const welcome = document.createElement('div');
      welcome.className = 'reader-empty';
      welcome.innerHTML = `
        <h3>${SITE_LABELS[state.site] || 'AI 對話'} · ⚡ 極速閱讀已就緒</h3>
        <p>目前為新對話空白頁。直接在下方原生輸入框打字或貼上問題，全程 0ms 本地響應、省流 99%。</p>
      `;
      contentEl.appendChild(welcome);
      return;
    }

    // Incremental update of last turn only on delta for the same URL
    const existingCards = contentEl.querySelectorAll('.reader-turn');
    if (
      isDelta &&
      prevUrl === state.url &&
      existingCards.length === state.turns.length &&
      prevCount === state.turns.length &&
      state.turns.length > 0
    ) {
      const lastIdx = state.turns.length - 1;
      const prevDetailsOpen = existingCards[lastIdx].querySelector('.reader-thoughts')?.open ?? false;
      const newCard = renderTurnNode(state.turns[lastIdx]);
      const newDetails = newCard.querySelector('.reader-thoughts');
      if (newDetails && prevDetailsOpen) {
        newDetails.open = true;
      }
      existingCards[lastIdx].replaceWith(newCard);
    } else {
      contentEl.innerHTML = '';
      const frag = document.createDocumentFragment();
      for (const t of state.turns) {
        frag.appendChild(renderTurnNode(t));
      }
      contentEl.appendChild(frag);
    }

    if (wasBottom || pendingStickyBottom) {
      pendingStickyBottom = false;
      requestAnimationFrame(() => {
        scrollEl.scrollTop = scrollEl.scrollHeight;
      });
    }
  }

  function handleMessage(msg) {
    const next = applyReaderUpdate(state, msg);
    renderState(next, true, msg?.kind === 'delta');
    if (next.url && next.turns.length > 0) {
      saveConvCache(next.url, next);
    }
  }

  function handleImageResult({ imgId, dataUrl, error, bytes }) {
    const wrap = pendingImageEls.get(imgId);
    pendingImageEls.delete(imgId);
    if (error || !dataUrl) {
      if (wrap) {
        const btn = wrap.querySelector('.reader-img-btn');
        if (btn) {
          btn.disabled = false;
          btn.textContent = `🖼️ 重試載入圖片（${error || '失敗'}）`;
        }
      }
      return;
    }
    imageCache.set(imgId, dataUrl);
    if (wrap) {
      wrap.innerHTML = '';
      const img = document.createElement('img');
      img.src = dataUrl;
      img.className = 'reader-loaded-img';
      img.alt = '遠端圖片';
      wrap.appendChild(img);
      if (bytes) {
        const cap = document.createElement('div');
        cap.className = 'reader-img-meta';
        cap.textContent = `已由 Mac 2 壓縮傳回（${formatSize(bytes)} WebP）`;
        wrap.appendChild(cap);
      }
    }
  }

  function submitCurrentInput() {
    const text = inputEl.value.trim();
    if (!text) return;
    inputEl.value = '';
    inputEl.style.height = 'auto';
    pendingStickyBottom = true;
    onSendText?.(text);
  }

  btnSidebar.addEventListener('click', () => {
    sidebarOpen = !sidebarOpen;
    sidebarEl.classList.toggle('hidden', !sidebarOpen);
  });

  btnCopyMd.addEventListener('click', async () => {
    const md = conversationToMarkdown(state);
    if (!md) {
      onShowToast?.('目前沒有可複製的內容');
      return;
    }
    try {
      await navigator.clipboard.writeText(md);
      onShowToast?.(`已複製 Markdown（${md.length} 字）`);
    } catch {
      onShowToast?.('複製失敗，請確認剪貼簿權限');
    }
  });

  btnSync.addEventListener('click', () => {
    onSync?.();
    onShowToast?.('正在重新同步頁面內容…');
  });

  btnToScreen.addEventListener('click', () => {
    onSwitchToScreen?.();
  });

  btnSend.addEventListener('click', submitCurrentInput);
  btnStop.addEventListener('click', () => {
    onStopGen?.();
  });

  inputEl.addEventListener('input', () => {
    inputEl.style.height = 'auto';
    inputEl.style.height = `${Math.min(180, Math.max(42, inputEl.scrollHeight))}px`;
  });

  inputEl.addEventListener('keydown', (e) => {
    if (e.isComposing || e.keyCode === 229 || e.key === 'Process') return;
    if (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      submitCurrentInput();
    }
  });

  inputEl.addEventListener('paste', (e) => {
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of items) {
      if (item.type && item.type.startsWith('image/')) {
        e.preventDefault();
        const file = item.getAsFile();
        if (file) {
          const reader = new FileReader();
          reader.onload = () => {
            const dataUrl = String(reader.result || '');
            const idx = dataUrl.indexOf(',');
            if (idx > 0) {
              onPasteImage?.({
                mimeType: item.type,
                fileName: file.name || 'clipboard.png',
                dataBase64: dataUrl.slice(idx + 1),
              });
              onShowToast?.('已貼上圖片至遠端對話');
            }
          };
          reader.readAsDataURL(file);
        }
        return;
      }
    }
  });

  return {
    handleMessage,
    handleImageResult,
    setConnectionBanner(offline, text) {
      bannerEl.classList.toggle('hidden', !offline);
      if (text) bannerEl.textContent = text;
    },
    hasContent() {
      return Boolean(state && state.turns && state.turns.length > 0);
    },
    focusInput() {
      if (!composerEl.classList.contains('hidden')) {
        inputEl.focus();
      }
    },
    reset() {
      state = null;
      imageCache.clear();
      pendingImageEls.clear();
      contentEl.innerHTML = '<div class="reader-empty"><p>正在從遠端頁面抽取語義內容…</p></div>';
    },
  };
}
