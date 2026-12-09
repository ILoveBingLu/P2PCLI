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
  'data-img-id', 'data-img-kind', 'data-img-state', 'data-alt', 'data-w', 'data-h', 'data-lang',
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
        c === 'p2p-img-loading' ||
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
    activeDialog: null,
    composerAttachments: 0,
    composerUploading: false,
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
      activeDialog: msg.activeDialog || null,
      composerAttachments: Number(msg.composerAttachments || 0),
      composerUploading: Boolean(msg.composerUploading),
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
      activeDialog: msg.activeDialog !== undefined ? msg.activeDialog : base.activeDialog,
      composerAttachments:
        typeof msg.composerAttachments === 'number' ? msg.composerAttachments : base.composerAttachments,
      composerUploading:
        typeof msg.composerUploading === 'boolean' ? msg.composerUploading : base.composerUploading,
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
  s = s.replace(/<span[^>]*class="p2p-img-loading"[^>]*>[\s\S]*?<\/span>/gi, '[圖片生成中…]');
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

function readBlobAsBase64(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const dataUrl = String(reader.result || '');
      const idx = dataUrl.indexOf(',');
      if (idx > 0) resolve(dataUrl.slice(idx + 1));
      else reject(new Error('invalid_data_url'));
    };
    reader.onerror = () => reject(reader.error || new Error('read_failed'));
    reader.readAsDataURL(blob);
  });
}

async function compressPastedImage(file) {
  const rawMime = file.type || 'image/png';
  const rawName = file.name || 'clipboard.png';
  const rawB64 = await readBlobAsBase64(file);
  if ((file.size || 0) <= 220 * 1024 || typeof createImageBitmap !== 'function' || typeof document === 'undefined') {
    return { mimeType: rawMime, fileName: rawName, dataBase64: rawB64 };
  }
  let bmp = null;
  try {
    bmp = await createImageBitmap(file);
    const maxDim = Math.max(bmp.width, bmp.height);
    const scale = maxDim > 1920 ? 1920 / maxDim : 1;
    const canvas = document.createElement('canvas');
    canvas.width = Math.max(1, Math.round(bmp.width * scale));
    canvas.height = Math.max(1, Math.round(bmp.height * scale));
    const ctx = canvas.getContext('2d');
    if (!ctx) return { mimeType: rawMime, fileName: rawName, dataBase64: rawB64 };
    ctx.drawImage(bmp, 0, 0, canvas.width, canvas.height);

    for (const [mime, ext] of [['image/webp', 'webp'], ['image/jpeg', 'jpg']]) {
      const blob = await new Promise((res) => canvas.toBlob(res, mime, 0.86));
      if (blob && blob.size > 0 && blob.size < file.size) {
        const b64 = await readBlobAsBase64(blob);
        const stem = rawName.replace(/\.[^.]+$/, '') || 'clipboard';
        return { mimeType: mime, fileName: `${stem}.${ext}`, dataBase64: b64 };
      }
    }
  } catch {
    // Fallback to raw bytes
  } finally {
    try { bmp?.close?.(); } catch {}
  }
  return { mimeType: rawMime, fileName: rawName, dataBase64: rawB64 };
}

export function createReaderController({
  rootEl,
  autoLoadImages = true,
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
  const dialogBannerEl = rootEl.querySelector('#reader-dialog-banner');
  const dialogTextEl = rootEl.querySelector('#reader-dialog-text');
  const btnDialogScreen = rootEl.querySelector('#btn-reader-dialog-screen');
  const attachmentsEl = rootEl.querySelector('#reader-attachments');
  const composerEl = rootEl.querySelector('#reader-composer');
  const inputEl = rootEl.querySelector('#reader-input');
  const btnSend = rootEl.querySelector('#reader-send');
  const btnStop = rootEl.querySelector('#reader-stop');
  const lightboxEl = rootEl.querySelector('#reader-lightbox');
  const lightboxImg = rootEl.querySelector('#reader-lightbox-img');
  const lightboxMeta = rootEl.querySelector('#reader-lightbox-meta');
  const btnLightboxHires = rootEl.querySelector('#btn-lightbox-hires');
  const btnLightboxCopy = rootEl.querySelector('#btn-lightbox-copy');
  const btnLightboxDownload = rootEl.querySelector('#btn-lightbox-download');
  const btnLightboxClose = rootEl.querySelector('#btn-lightbox-close');

  let state = null;
  let sidebarOpen = false;
  let pendingStickyBottom = false;
  let pasteSeq = 1;
  let sendSeq = 1;
  let dialogOverrideText = '';
  let attChips = [];
  let queuedSend = false;
  let pendingSend = null;
  let autoLoadEnabled = Boolean(autoLoadImages);
  let activeFetchCount = 0;
  let activeLightboxImgId = null;
  const MAX_CONCURRENT_IMG_FETCH = 1;
  const imageCache = new Map();
  const loadingImages = new Set();
  const failedImages = new Map();
  const retryCounts = new Map();
  const autoLoadQueue = [];
  const handledPasteEvents = typeof WeakSet === 'function' ? new WeakSet() : null;

  const imgObserver =
    typeof IntersectionObserver === 'function'
      ? new IntersectionObserver(
          (entries) => {
            for (const entry of entries) {
              if (!entry.target?.isConnected) {
                imgObserver.unobserve(entry.target);
                continue;
              }
              if (entry.isIntersecting) {
                imgObserver.unobserve(entry.target);
                const id = entry.target.dataset?.imgId;
                if (id) enqueueImageFetch(id);
              }
            }
          },
          { root: scrollEl, rootMargin: '320px 0px' },
        )
      : null;

  function renderDialogBanner() {
    if (!dialogBannerEl || !dialogTextEl) return;
    const text = state?.activeDialog?.text || dialogOverrideText || '';
    dialogBannerEl.classList.toggle('hidden', !text);
    if (text) {
      dialogTextEl.textContent = `⚠️ 遠端彈出確認視窗：「${text}」— 請切到完整畫面點擊允許`;
    }
  }

  function renderAttachments() {
    if (!attachmentsEl) return;
    const remoteCount = Number(state?.composerAttachments || 0);
    attachmentsEl.innerHTML = '';

    if (attChips.length === 0 && remoteCount <= 0) {
      attachmentsEl.classList.add('hidden');
      return;
    }
    attachmentsEl.classList.remove('hidden');

    if (attChips.length === 0 && remoteCount > 0) {
      const chip = document.createElement('div');
      chip.className = `reader-att-chip ${state?.composerUploading ? 'is-uploading' : 'is-ready'}`;
      const meta = document.createElement('div');
      meta.className = 'reader-att-meta';
      const nameEl = document.createElement('span');
      nameEl.className = 'reader-att-name';
      nameEl.textContent = `遠端對話框已有 ${remoteCount} 個附件`;
      const stEl = document.createElement('span');
      stEl.className = 'reader-att-status';
      stEl.textContent = state?.composerUploading ? '⏳ 遠端上傳中…' : '✅ 已附加，可連同文字或直接發送';
      meta.append(nameEl, stEl);
      chip.appendChild(meta);
      attachmentsEl.appendChild(chip);
      return;
    }

    for (const c of attChips) {
      const chip = document.createElement('div');
      const cls =
        c.phase === 'ready'
          ? 'is-ready'
          : c.phase === 'warn'
            ? 'is-warn'
            : c.phase === 'error'
              ? 'is-error'
              : 'is-uploading';
      chip.className = `reader-att-chip ${cls}`;

      if (c.thumbUrl) {
        const img = document.createElement('img');
        img.src = c.thumbUrl;
        img.alt = c.name;
        img.className = 'reader-att-thumb';
        chip.appendChild(img);
      }

      const meta = document.createElement('div');
      meta.className = 'reader-att-meta';
      const nameEl = document.createElement('span');
      nameEl.className = 'reader-att-name';
      nameEl.textContent = c.name;
      const stEl = document.createElement('span');
      stEl.className = 'reader-att-status';
      stEl.textContent = c.statusText;
      meta.append(nameEl, stEl);

      const closeBtn = document.createElement('button');
      closeBtn.type = 'button';
      closeBtn.className = 'reader-att-close';
      closeBtn.textContent = '✕';
      closeBtn.title = '移除此貼圖狀態條';
      closeBtn.addEventListener('click', () => {
        if (c.thumbUrl) {
          try { URL.revokeObjectURL(c.thumbUrl); } catch {}
        }
        attChips = attChips.filter((x) => x.pasteId !== c.pasteId);
        renderAttachments();
      });

      chip.append(meta, closeBtn);
      attachmentsEl.appendChild(chip);
    }
  }

  function clearAttachments() {
    for (const c of attChips) {
      if (c.thumbUrl) {
        try { URL.revokeObjectURL(c.thumbUrl); } catch {}
      }
    }
    attChips = [];
    renderAttachments();
  }

  function isAnyImageUploading() {
    if (attChips.some((c) => c.phase === 'preparing' || c.phase === 'sending' || c.phase === 'uploading')) {
      return true;
    }
    return Boolean(state?.composerUploading);
  }

  function hasReadyAttachment() {
    if (attChips.some((c) => c.phase === 'ready')) return true;
    return Number(state?.composerAttachments || 0) > 0;
  }

  function setComposerBusy(busy, label = '發送 ↵') {
    btnSend.disabled = Boolean(busy);
    btnSend.textContent = busy ? label : '發送 ↵';
  }

  function isNearBottom() {
    return scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight < 120;
  }

  function formatSize(bytes) {
    if (!bytes) return '';
    return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
  }

  function updateImageBoxesById(imgId) {
    for (const box of contentEl.querySelectorAll('.reader-img-box')) {
      if (box.dataset?.imgId === imgId) {
        populateImageBox(box);
      }
    }
  }

  function pumpImageQueue() {
    while (activeFetchCount < MAX_CONCURRENT_IMG_FETCH && autoLoadQueue.length > 0) {
      const item = autoLoadQueue.shift();
      if (!item || !item.imgId) continue;
      if (!item.force && (imageCache.has(item.imgId) || loadingImages.has(item.imgId))) continue;
      if (item.force && loadingImages.has(item.imgId)) continue;
      loadingImages.add(item.imgId);
      failedImages.delete(item.imgId);
      activeFetchCount += 1;
      updateImageBoxesById(item.imgId);
      onFetchImage?.(item.imgId, item.opts || {});
    }
  }

  function enqueueImageFetch(imgId, opts = {}) {
    if (!imgId) return;
    const force = Boolean(opts.force);
    if (!force && (imageCache.has(imgId) || loadingImages.has(imgId))) return;
    if (force && loadingImages.has(imgId)) return;
    if (!force && autoLoadQueue.some((q) => q.imgId === imgId)) return;
    if (force) {
      const idx = autoLoadQueue.findIndex((q) => q.imgId === imgId);
      if (idx >= 0) autoLoadQueue.splice(idx, 1);
      autoLoadQueue.unshift({ imgId, opts, force: true });
    } else {
      autoLoadQueue.push({ imgId, opts, force: false });
    }
    pumpImageQueue();
  }

  async function copyImageToClipboard(dataUrl) {
    if (!dataUrl || typeof navigator?.clipboard?.write !== 'function' || typeof ClipboardItem !== 'function') {
      onShowToast?.('目前環境不支援直接複製圖片，請點擊下載');
      return;
    }
    try {
      const img = new Image();
      await new Promise((resolve, reject) => {
        img.onload = resolve;
        img.onerror = reject;
        img.src = dataUrl;
      });
      const c = document.createElement('canvas');
      c.width = img.naturalWidth || img.width || 1;
      c.height = img.naturalHeight || img.height || 1;
      const ctx = c.getContext('2d');
      ctx.drawImage(img, 0, 0);
      const pngBlob = await new Promise((res) => c.toBlob(res, 'image/png'));
      if (!pngBlob) throw new Error('toBlob_failed');
      await navigator.clipboard.write([new ClipboardItem({ 'image/png': pngBlob })]);
      onShowToast?.('已複製圖片至剪貼簿');
    } catch {
      onShowToast?.('複製圖片失敗，請點擊下載或切到完整畫面');
    }
  }

  function downloadImageDataUrl(dataUrl, alt = 'gemini-image') {
    if (!dataUrl) return;
    const safeStem = String(alt || 'image')
      .replace(/[^\w\u4e00-\u9fff-]+/g, '_')
      .replace(/^_+|_+$/g, '')
      .slice(0, 32) || 'image';
    const ext = dataUrl.startsWith('data:image/png') ? 'png' : dataUrl.startsWith('data:image/jpeg') ? 'jpg' : 'webp';
    const a = document.createElement('a');
    a.href = dataUrl;
    a.download = `${safeStem}.${ext}`;
    document.body.appendChild(a);
    a.click();
    a.remove();
    onShowToast?.('已開始下載圖片');
  }

  function closeLightbox() {
    activeLightboxImgId = null;
    if (lightboxEl) lightboxEl.classList.add('hidden');
    if (lightboxImg) lightboxImg.src = '';
  }

  function refreshLightbox(imgId) {
    if (!lightboxEl || !lightboxImg) return;
    const cached = imageCache.get(imgId);
    if (!cached) return;
    activeLightboxImgId = imgId;
    lightboxImg.src = cached.dataUrl;
    lightboxImg.alt = cached.alt || '遠端圖片';
    const origDim = cached.naturalWidth && cached.naturalHeight
      ? `${cached.naturalWidth}×${cached.naturalHeight}`
      : cached.width && cached.height
        ? `${cached.width}×${cached.height}`
        : '';
    const parts = [];
    if (cached.bytes) parts.push(`${formatSize(cached.bytes)} WebP`);
    if (origDim) parts.push(origDim);
    if (lightboxMeta) {
      lightboxMeta.textContent = parts.length > 0 ? `${cached.alt || '遠端圖片'} · ${parts.join(' · ')}` : cached.alt || '遠端圖片';
    }
    const origW = Number(cached.naturalWidth || cached.width || 0);
    if (btnLightboxHires) {
      btnLightboxHires.classList.toggle('hidden', Boolean(cached.isFullRes) || origW <= 1100);
    }
    lightboxEl.classList.remove('hidden');
  }

  function openLightbox(imgId) {
    if (!lightboxEl) return;
    refreshLightbox(imgId);
  }

  function makeLoadingCard(text, w = 0, h = 0) {
    const box = document.createElement('div');
    box.className = 'reader-img-loading';
    if (w > 0 && h > 0) {
      box.style.aspectRatio = `${w} / ${h}`;
    }
    const spin = document.createElement('span');
    spin.className = 'reader-img-spinner';
    const label = document.createElement('span');
    label.textContent = text;
    box.append(spin, label);
    return box;
  }

  function populateImageBox(wrap) {
    if (!wrap) return;
    const imgId = wrap.dataset.imgId || '';
    const alt = wrap.dataset.alt || '圖片';
    const w = Number(wrap.dataset.w || 0);
    const h = Number(wrap.dataset.h || 0);
    const imgState = wrap.dataset.imgState || 'ready';
    const imgKind = wrap.dataset.imgKind || '';
    const cached = imageCache.get(imgId);
    wrap.innerHTML = '';

    if (cached) {
      const img = document.createElement('img');
      img.src = cached.dataUrl;
      img.alt = alt;
      img.className = 'reader-loaded-img';
      img.title = '點擊放大檢視';
      img.addEventListener('click', () => openLightbox(imgId));
      wrap.appendChild(img);

      const footer = document.createElement('div');
      footer.className = 'reader-img-footer';

      const cap = document.createElement('span');
      cap.className = 'reader-img-meta';
      const origW = Number(cached.naturalWidth || w || 0);
      const origH = Number(cached.naturalHeight || h || 0);
      const dim = origW > 0 && origH > 0 ? ` · ${origW}×${origH}` : '';
      cap.textContent = cached.bytes
        ? `遠端壓縮傳回（${formatSize(cached.bytes)} WebP${dim}）`
        : `遠端圖片${dim}`;
      footer.appendChild(cap);

      const actions = document.createElement('div');
      actions.className = 'reader-img-actions';

      const zoomBtn = document.createElement('button');
      zoomBtn.type = 'button';
      zoomBtn.className = 'reader-img-action-btn';
      zoomBtn.textContent = '🔍 放大';
      zoomBtn.addEventListener('click', () => openLightbox(imgId));

      const copyBtn = document.createElement('button');
      copyBtn.type = 'button';
      copyBtn.className = 'reader-img-action-btn';
      copyBtn.textContent = '📋 複製';
      copyBtn.addEventListener('click', () => void copyImageToClipboard(cached.dataUrl));

      const dlBtn = document.createElement('button');
      dlBtn.type = 'button';
      dlBtn.className = 'reader-img-action-btn';
      dlBtn.textContent = '💾 下載';
      dlBtn.addEventListener('click', () => downloadImageDataUrl(cached.dataUrl, alt));

      actions.append(zoomBtn, copyBtn, dlBtn);

      if (!cached.isFullRes && origW > 1100) {
        const hiresBtn = document.createElement('button');
        hiresBtn.type = 'button';
        hiresBtn.className = 'reader-img-action-btn';
        hiresBtn.textContent = '✨ 高清';
        hiresBtn.title = '以更高解析度重新抓取';
        hiresBtn.addEventListener('click', () => {
          enqueueImageFetch(imgId, { force: true, maxWidth: 0 });
        });
        actions.appendChild(hiresBtn);
      }

      footer.appendChild(actions);
      wrap.appendChild(footer);
      return;
    }

    if (imgState === 'loading') {
      wrap.appendChild(makeLoadingCard(imgKind === 'generated' ? '⏳ AI 圖片生成／載入中…' : '⏳ 遠端圖片載入中…', w, h));
      return;
    }

    if (loadingImages.has(imgId)) {
      const dim = w > 0 && h > 0 ? ` (${w}×${h})` : '';
      wrap.appendChild(makeLoadingCard(`⏳ 正在載入圖片：${alt}${dim}…`, w, h));
      return;
    }

    const err = failedImages.get(imgId);
    const shouldAutoLoad = Boolean(state?.isChatSite && autoLoadEnabled && !err);
    if (shouldAutoLoad) {
      const dim = w > 0 && h > 0 ? ` (${w}×${h})` : '';
      wrap.appendChild(makeLoadingCard(`⏳ 準備載入圖片：${alt}${dim}…`, w, h));
      if (imgObserver) {
        imgObserver.observe(wrap);
      } else {
        enqueueImageFetch(imgId);
      }
      return;
    }

    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'reader-img-btn';
    const dim = w > 0 && h > 0 ? ` (${w}×${h})` : '';
    btn.textContent = err ? `🖼️ 重試載入圖片（${err}）` : `🖼️ 載入圖片：${alt}${dim}`;
    btn.addEventListener('click', () => {
      enqueueImageFetch(imgId, { force: true });
    });
    wrap.appendChild(btn);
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

    for (const loadingPh of container.querySelectorAll('span.p2p-img-loading')) {
      const alt = loadingPh.getAttribute('data-alt') || 'AI 圖片生成中…';
      loadingPh.replaceWith(makeLoadingCard(`⏳ ${alt}`));
    }

    for (const ph of container.querySelectorAll('span.p2p-img-ph')) {
      const wrap = document.createElement('div');
      wrap.className = 'reader-img-box';
      wrap.dataset.imgId = ph.getAttribute('data-img-id') || '';
      wrap.dataset.alt = ph.getAttribute('data-alt') || '圖片';
      wrap.dataset.w = ph.getAttribute('data-w') || '0';
      wrap.dataset.h = ph.getAttribute('data-h') || '0';
      wrap.dataset.imgState = ph.getAttribute('data-img-state') || 'ready';
      wrap.dataset.imgKind = ph.getAttribute('data-img-kind') || '';
      populateImageBox(wrap);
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

  function renderTurnNode(t, isLastTurn = false) {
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
    if (
      t.role === 'assistant' &&
      isLastTurn &&
      state?.isGenerating &&
      !(body.textContent || '').trim() &&
      !body.querySelector('.reader-img-box, .reader-img-loading, pre, table, math')
    ) {
      body.appendChild(makeLoadingCard('⏳ AI 正在思考或生成內容…'));
    }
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
    renderDialogBanner();
    renderAttachments();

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

    if (prevUrl && prevUrl !== state.url) {
      autoLoadQueue.length = 0;
      loadingImages.clear();
      failedImages.clear();
      retryCounts.clear();
      activeFetchCount = 0;
      closeLightbox();
      while (imageCache.size > 60) {
        imageCache.delete(imageCache.keys().next().value);
      }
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
      const newCard = renderTurnNode(state.turns[lastIdx], true);
      const newDetails = newCard.querySelector('.reader-thoughts');
      if (newDetails && prevDetailsOpen) {
        newDetails.open = true;
      }
      existingCards[lastIdx].replaceWith(newCard);
    } else {
      contentEl.innerHTML = '';
      const frag = document.createDocumentFragment();
      for (let i = 0; i < state.turns.length; i++) {
        frag.appendChild(renderTurnNode(state.turns[i], i === state.turns.length - 1));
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
    const hadRemoteDialog = Boolean(state?.activeDialog);
    const next = applyReaderUpdate(state, msg);
    if (next.activeDialog) {
      dialogOverrideText = next.activeDialog.text || dialogOverrideText;
    } else if (hadRemoteDialog && !next.activeDialog) {
      dialogOverrideText = '';
    }

    if (!next.composerUploading) {
      let changed = false;
      for (const c of attChips) {
        if (c.phase === 'uploading') {
          c.phase = 'ready';
          c.statusText = '✅ 已附加';
          changed = true;
        }
      }
      if (changed) {
        onShowToast?.('圖片已成功上傳至遠端對話框');
      }
    }

    renderState(next, true, msg?.kind === 'delta');
    if (next.url && next.turns.length > 0) {
      saveConvCache(next.url, next);
    }

    if (queuedSend && !isAnyImageUploading() && !pendingSend) {
      if (attChips.some((c) => c.phase === 'warn' || c.phase === 'error')) {
        queuedSend = false;
        setComposerBusy(false);
      } else {
        const curText = inputEl.value.trim();
        const allowEmpty = !curText && hasReadyAttachment();
        if (curText || allowEmpty) {
          queuedSend = false;
          dispatchVerifiedSend(curText, allowEmpty);
        } else {
          queuedSend = false;
          setComposerBusy(false);
        }
      }
    }
  }

  function handleImageResult({
    imgId,
    dataUrl,
    error,
    bytes,
    width,
    height,
    naturalWidth,
    naturalHeight,
    isFullRes,
    retryable,
  }) {
    if (loadingImages.delete(imgId)) {
      activeFetchCount = Math.max(0, activeFetchCount - 1);
    }
    const wasBottom = isNearBottom();
    if (error || !dataUrl) {
      const count = retryCounts.get(imgId) || 0;
      if (retryable && count < 3) {
        retryCounts.set(imgId, count + 1);
        setTimeout(() => {
          enqueueImageFetch(imgId, { force: true });
        }, 450);
      } else {
        failedImages.set(imgId, error || '失敗');
        updateImageBoxesById(imgId);
      }
      pumpImageQueue();
      return;
    }

    const firstMatch = [...contentEl.querySelectorAll('.reader-img-box')].find((b) => b.dataset?.imgId === imgId);
    const prevEntry = imageCache.get(imgId);
    imageCache.set(imgId, {
      dataUrl,
      bytes: bytes || 0,
      width: width || prevEntry?.width || 0,
      height: height || prevEntry?.height || 0,
      naturalWidth: naturalWidth || Number(firstMatch?.dataset?.w || 0) || prevEntry?.naturalWidth || 0,
      naturalHeight: naturalHeight || Number(firstMatch?.dataset?.h || 0) || prevEntry?.naturalHeight || 0,
      isFullRes: Boolean(isFullRes),
      alt: firstMatch?.dataset?.alt || prevEntry?.alt || '遠端圖片',
    });
    failedImages.delete(imgId);
    retryCounts.delete(imgId);
    updateImageBoxesById(imgId);
    if (activeLightboxImgId === imgId) {
      refreshLightbox(imgId);
    }
    if (wasBottom) {
      requestAnimationFrame(() => {
        scrollEl.scrollTop = scrollEl.scrollHeight;
      });
    }
    pumpImageQueue();
  }

  function dispatchVerifiedSend(text, allowEmpty) {
    const sendId = `send-${sendSeq++}`;
    if (pendingSend?.timer) clearTimeout(pendingSend.timer);
    const timer = setTimeout(() => {
      if (pendingSend?.sendId === sendId) {
        handleSendAck({ sendId, ok: false, reason: 'timeout' });
      }
    }, 12000);
    pendingSend = { sendId, text, allowEmpty, timer };
    inputEl.value = '';
    inputEl.style.height = 'auto';
    setComposerBusy(true, '發送中…');
    onSendText?.({ sendId, text, allowEmpty });
  }

  function submitCurrentInput() {
    if (pendingSend) {
      onShowToast?.('上一則訊息仍在等待遠端確認，請稍候…');
      return;
    }
    const text = inputEl.value.trim();
    if (isAnyImageUploading()) {
      queuedSend = true;
      setComposerBusy(true, '等待圖片上傳…');
      onShowToast?.('圖片仍在傳送／上傳，完成後將自動發送…');
      return;
    }
    const allowEmpty = !text && hasReadyAttachment();
    if (!text && !allowEmpty) return;
    dispatchVerifiedSend(text, allowEmpty);
  }

  function handlePasteImageResult({ pasteId, ok, status, count, dialogText, reason }) {
    const chip = attChips.find((c) => c.pasteId === pasteId);
    if (ok && (status === 'attached' || status === 'uploading' || status === 'dispatched')) {
      if (status === 'uploading') {
        if (chip) {
          chip.phase = 'uploading';
          chip.statusText = '⏳ 遠端上傳中…';
        }
        onShowToast?.('圖片已送達，正在等待遠端完成上傳…');
      } else {
        if (chip) {
          chip.phase = 'ready';
          chip.statusText = '✅ 已附加';
        }
        dialogOverrideText = '';
        onShowToast?.(count > 1 ? `已附加 ${count} 張圖片至遠端對話框` : '圖片已成功附加至遠端對話框');
      }
    } else if (status === 'dialog_required') {
      if (chip) {
        chip.phase = 'warn';
        chip.statusText = '⚠️ 需遠端確認';
      }
      dialogOverrideText = dialogText || '遠端網頁彈出圖片上傳隱私確認視窗';
      renderDialogBanner();
      onShowToast?.('遠端彈出隱私／權限確認框，請切到完整畫面點擊允許', 3800);
      if (queuedSend) {
        queuedSend = false;
        setComposerBusy(false);
      }
    } else {
      if (chip) {
        chip.phase = 'error';
        chip.statusText = '❌ 附加失敗';
      }
      const errDetail = reason && reason !== 'no_preview_detected' ? `（${reason}）` : '';
      onShowToast?.(`遠端未接收圖片${errDetail}，請切到完整畫面貼上或重試`, 3600);
      if (queuedSend) {
        queuedSend = false;
        setComposerBusy(false);
      }
    }
    renderAttachments();

    if (queuedSend && !isAnyImageUploading() && !pendingSend) {
      if (attChips.some((c) => c.phase === 'warn' || c.phase === 'error')) {
        queuedSend = false;
        setComposerBusy(false);
      } else {
        const curText = inputEl.value.trim();
        const allowEmpty = !curText && hasReadyAttachment();
        queuedSend = false;
        if (curText || allowEmpty) {
          dispatchVerifiedSend(curText, allowEmpty);
        } else {
          setComposerBusy(false);
        }
      }
    }
  }

  function handleSendAck({ sendId, ok, reason, dialogText }) {
    if (!pendingSend || (sendId && pendingSend.sendId !== sendId)) {
      return;
    }
    const saved = pendingSend;
    if (saved.timer) clearTimeout(saved.timer);
    pendingSend = null;
    setComposerBusy(false);

    if (ok) {
      dialogOverrideText = '';
      renderDialogBanner();
      clearAttachments();
      pendingStickyBottom = true;
      requestAnimationFrame(() => {
        scrollEl.scrollTop = scrollEl.scrollHeight;
      });
      return;
    }

    if (saved.text && !inputEl.value.trim()) {
      inputEl.value = saved.text;
      inputEl.style.height = 'auto';
      inputEl.style.height = `${Math.min(180, Math.max(42, inputEl.scrollHeight))}px`;
    }
    inputEl.focus();

    if (reason === 'dialog_open') {
      dialogOverrideText = dialogText || '遠端網頁彈出確認視窗';
      renderDialogBanner();
      onShowToast?.('⚠️ 遠端有確認彈窗未處理，文字已為您保留，請切到完整畫面確認', 4200);
    } else if (reason === 'still_uploading') {
      onShowToast?.('⏳ 遠端圖片仍在處理中，文字已為您保留，請稍候重按發送', 3600);
    } else {
      onShowToast?.('❌ 遠端未確認送出，已為您保留輸入文字，請重試或切到完整畫面', 3800);
    }
  }

  btnSidebar.addEventListener('click', () => {
    sidebarOpen = !sidebarOpen;
    sidebarEl.classList.toggle('hidden', !sidebarOpen);
  });

  btnDialogScreen?.addEventListener('click', () => {
    onSwitchToScreen?.();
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

  async function handleImagePasteEvent(e) {
    if (handledPasteEvents) {
      if (handledPasteEvents.has(e)) return;
      handledPasteEvents.add(e);
    }
    if (rootEl.classList.contains('hidden')) return;
    const t = e.target;
    if (t instanceof Element && t !== inputEl && t.closest('#url-popover, #settings-popover, #toolbar')) {
      return;
    }
    const items = e.clipboardData?.items;
    if (!items) return;
    for (const item of items) {
      if (item.type && item.type.startsWith('image/')) {
        e.preventDefault();
        const file = item.getAsFile();
        if (!file) return;
        const pasteId = `paste-${pasteSeq++}`;
        let thumbUrl = '';
        try {
          if (typeof URL?.createObjectURL === 'function') {
            thumbUrl = URL.createObjectURL(file);
          }
        } catch {}
        const chip = {
          pasteId,
          name: file.name || '剪貼簿截圖',
          thumbUrl,
          phase: 'preparing',
          statusText: '壓縮傳送中…',
        };
        attChips.push(chip);
        renderAttachments();
        try {
          const payload = await compressPastedImage(file);
          const cur = attChips.find((x) => x.pasteId === pasteId);
          if (cur) {
            cur.phase = 'sending';
            cur.statusText = '等待遠端確認…';
            renderAttachments();
          }
          onPasteImage?.({ pasteId, ...payload });
        } catch (err) {
          handlePasteImageResult({ pasteId, ok: false, status: 'error', reason: String(err) });
        }
        return;
      }
    }
  }

  btnLightboxClose?.addEventListener('click', closeLightbox);
  lightboxEl?.addEventListener('click', (e) => {
    if (e.target === lightboxEl) closeLightbox();
  });
  btnLightboxHires?.addEventListener('click', () => {
    if (activeLightboxImgId) {
      onShowToast?.('正在抓取更高解析度圖片…');
      enqueueImageFetch(activeLightboxImgId, { force: true, maxWidth: 0 });
    }
  });
  btnLightboxCopy?.addEventListener('click', () => {
    const cached = activeLightboxImgId ? imageCache.get(activeLightboxImgId) : null;
    if (cached?.dataUrl) void copyImageToClipboard(cached.dataUrl);
  });
  btnLightboxDownload?.addEventListener('click', () => {
    const cached = activeLightboxImgId ? imageCache.get(activeLightboxImgId) : null;
    if (cached?.dataUrl) downloadImageDataUrl(cached.dataUrl, cached.alt);
  });
  rootEl.ownerDocument?.addEventListener?.('keydown', (e) => {
    if (e.key === 'Escape' && lightboxEl && !lightboxEl.classList.contains('hidden')) {
      e.preventDefault();
      closeLightbox();
    }
  });

  rootEl.addEventListener?.('paste', handleImagePasteEvent);
  if (rootEl.ownerDocument && rootEl.ownerDocument !== rootEl) {
    rootEl.ownerDocument.addEventListener?.('paste', handleImagePasteEvent);
  }

  return {
    handleMessage,
    handleImageResult,
    handlePasteImageResult,
    handleSendAck,
    setAutoLoadImages(enabled) {
      autoLoadEnabled = Boolean(enabled);
      if (autoLoadEnabled) {
        for (const box of contentEl.querySelectorAll('.reader-img-box')) {
          if (!imageCache.has(box.dataset?.imgId)) {
            populateImageBox(box);
          }
        }
      }
    },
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
      queuedSend = false;
      dialogOverrideText = '';
      if (pendingSend?.timer) clearTimeout(pendingSend.timer);
      pendingSend = null;
      setComposerBusy(false);
      renderDialogBanner();
      clearAttachments();
      autoLoadQueue.length = 0;
      loadingImages.clear();
      failedImages.clear();
      retryCounts.clear();
      activeFetchCount = 0;
      closeLightbox();
      imageCache.clear();
      contentEl.innerHTML = '<div class="reader-empty"><p>正在從遠端頁面抽取語義內容…</p></div>';
    },
  };
}
