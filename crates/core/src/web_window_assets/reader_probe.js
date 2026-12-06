(function initP2pcliReaderProbe(globalScope) {
  'use strict';

  if (typeof globalScope.__p2pcliReaderStop === 'function') {
    try {
      globalScope.__p2pcliReaderStop();
    } catch {}
  }

  const MAX_TURNS = 120;
  const MAX_CONVS = 30;
  const THROTTLE_MS = 180;
  const URL_CHECK_MS = 900;

  let nextImgSeq = 1;
  const liveImgToId = new WeakMap();
  const idToLiveImg = new Map();

  function detectSite(hostname, pathname) {
    const h = String(hostname || '').toLowerCase();
    const p = String(pathname || '').toLowerCase();
    if (h === 'gemini.google.com' || h.endsWith('.gemini.google.com')) return 'gemini';
    if (h === 'chatgpt.com' || h === 'chat.openai.com' || h.endsWith('.chatgpt.com')) return 'chatgpt';
    if (h === 'claude.ai' || h.endsWith('.claude.ai')) return 'claude';
    if (h === 'grok.com' || h.endsWith('.grok.com')) return 'grok';
    if ((h === 'x.com' || h === 'twitter.com') && p.includes('/grok')) return 'grok';
    return 'article';
  }

  function isElementVisible(el) {
    if (!el) return false;
    if (typeof el.getBoundingClientRect === 'function') {
      const r = el.getBoundingClientRect();
      if (r && r.width === 0 && r.height === 0) return false;
    }
    if (typeof getComputedStyle === 'function') {
      try {
        const st = getComputedStyle(el);
        if (st && (st.display === 'none' || st.visibility === 'hidden')) return false;
      } catch {}
    }
    return true;
  }

  function getImgId(liveImg) {
    let id = liveImgToId.get(liveImg);
    if (!id) {
      id = `img-${nextImgSeq++}`;
      liveImgToId.set(liveImg, id);
    }
    idToLiveImg.set(id, liveImg);
    return id;
  }

  function safeAttrText(val, maxLen = 160) {
    return String(val || '').replace(/\s+/g, ' ').trim().slice(0, maxLen);
  }

  function isTinyIconImg(liveImg) {
    if (!liveImg) return false;
    const nw = Number(liveImg.naturalWidth || 0);
    const nh = Number(liveImg.naturalHeight || 0);
    if (nw > 0 && nh > 0 && nw <= 28 && nh <= 28) return true;
    if (typeof liveImg.getBoundingClientRect === 'function') {
      const r = liveImg.getBoundingClientRect();
      if (r && r.width > 0 && r.height > 0 && r.width <= 28 && r.height <= 28) return true;
    }
    const alt = String(liveImg.getAttribute?.('alt') || '');
    const cls = String(liveImg.className || '');
    if (/avatar|icon|emoji|favicon/i.test(cls) && nw <= 48 && nh <= 48) return true;
    if (!alt && !liveImg.getAttribute?.('src')) return true;
    return false;
  }

  function normalizeCodeBlocks(rootClone, doc) {
    const codeContainers = rootClone.querySelectorAll('code-block');
    for (const cb of codeContainers) {
      const pre = cb.querySelector('pre');
      const code = cb.querySelector('code') || pre;
      if (!code) continue;
      const langNode = cb.querySelector('.code-block-decoration span, [class*="language-"], .header span');
      let lang = '';
      if (langNode && langNode.textContent) {
        lang = safeAttrText(langNode.textContent, 32).toLowerCase();
      }
      if (!lang) {
        const clsMatch = String(code.className || '').match(/language-([a-z0-9_+-]+)/i);
        if (clsMatch) lang = clsMatch[1].toLowerCase();
      }
      const newPre = doc.createElement('pre');
      const newCode = doc.createElement('code');
      if (lang && lang !== 'code') {
        newCode.setAttribute('data-lang', lang);
        newCode.className = `language-${lang}`;
      }
      newCode.textContent = code.textContent || '';
      newPre.appendChild(newCode);
      cb.replaceWith(newPre);
    }

    const pres = rootClone.querySelectorAll('pre');
    for (const pre of pres) {
      const code = pre.querySelector('code');
      if (code && !code.getAttribute('data-lang')) {
        const clsMatch = String(code.className || pre.className || '').match(/language-([a-z0-9_+-]+)/i);
        if (clsMatch) {
          code.setAttribute('data-lang', clsMatch[1].toLowerCase());
        }
      }
    }
  }

  function normalizeMathBlocks(rootClone, doc) {
    const katexNodes = rootClone.querySelectorAll('.katex');
    for (const kx of katexNodes) {
      const math = kx.querySelector('.katex-mathml math, math');
      const htmlOnly = kx.querySelector('.katex-html');
      if (math) {
        const isDisplay = kx.classList?.contains('katex-display') || Boolean(kx.closest?.('.katex-display'));
        const span = doc.createElement(isDisplay ? 'div' : 'span');
        span.className = isDisplay ? 'p2p-math-block' : 'p2p-math-inline';
        span.appendChild(math.cloneNode(true));
        kx.replaceWith(span);
      } else if (htmlOnly) {
        const span = doc.createElement('span');
        span.className = 'p2p-math-fallback';
        span.textContent = htmlOnly.textContent || '';
        kx.replaceWith(span);
      }
    }
  }

  function stripNoiseAndSanitizeAttributes(rootClone) {
    const removeSelectors = [
      'script',
      'style',
      'link',
      'iframe',
      'object',
      'embed',
      'noscript',
      'video',
      'audio',
      'source',
      'canvas',
      'svg:not(math svg)',
      'mat-icon',
      'button',
      '.cdk-visually-hidden',
      '.katex-html',
      '.response-footer',
      '.actions-container',
      '[data-test-id="copy-button"]',
      '[data-testid="copy-button"]',
    ];
    for (const sel of removeSelectors) {
      let nodes;
      try {
        nodes = rootClone.querySelectorAll(sel);
      } catch {
        continue;
      }
      for (const n of nodes) {
        n.remove();
      }
    }

    const ALLOWED_ATTRS = new Set([
      'href',
      'colspan',
      'rowspan',
      'data-img-id',
      'data-alt',
      'data-w',
      'data-h',
      'data-lang',
      'mathvariant',
      'display',
      'xmlns',
      'stretchy',
      'fence',
      'separator',
      'accent',
      'lspace',
      'rspace',
    ]);

    const walk = [rootClone, ...rootClone.querySelectorAll('*')];
    for (const el of walk) {
      if (!el.attributes) continue;
      const attrs = [...el.attributes];
      for (const attr of attrs) {
        const name = attr.name.toLowerCase();
        if (name === 'class') {
          const kept = String(attr.value || '')
            .split(/\s+/)
            .filter(
              (c) =>
                c === 'p2p-img-ph' ||
                c === 'p2p-math-block' ||
                c === 'p2p-math-inline' ||
                c === 'p2p-math-fallback' ||
                /^language-[a-z0-9_+-]+$/i.test(c),
            );
          if (kept.length > 0) el.setAttribute('class', kept.join(' '));
          else el.removeAttribute('class');
          continue;
        }
        if (name === 'href') {
          const v = String(attr.value || '').trim();
          if (!/^https?:\/\//i.test(v)) {
            el.removeAttribute('href');
          }
          continue;
        }
        if (!ALLOWED_ATTRS.has(name)) {
          el.removeAttribute(attr.name);
        }
      }
    }
  }

  function cloneAndCleanElement(liveEl, doc, options = {}) {
    if (!liveEl) return '';
    const d = doc || liveEl.ownerDocument;
    const liveImgs = [...liveEl.querySelectorAll('img')];
    const clone = liveEl.cloneNode(true);
    const cloneImgs = [...clone.querySelectorAll('img')];

    for (let i = 0; i < cloneImgs.length; i++) {
      const cImg = cloneImgs[i];
      const lImg = liveImgs[i];
      if (!lImg || isTinyIconImg(lImg)) {
        cImg.remove();
        continue;
      }
      const imgId = getImgId(lImg);
      const rect = typeof lImg.getBoundingClientRect === 'function' ? lImg.getBoundingClientRect() : { width: 0, height: 0 };
      const ph = d.createElement('span');
      ph.className = 'p2p-img-ph';
      ph.setAttribute('data-img-id', imgId);
      ph.setAttribute('data-alt', safeAttrText(lImg.getAttribute('alt') || '圖片', 120));
      ph.setAttribute('data-w', String(Math.round(lImg.naturalWidth || rect.width || 0)));
      ph.setAttribute('data-h', String(Math.round(lImg.naturalHeight || rect.height || 0)));
      cImg.replaceWith(ph);
    }

    if (Array.isArray(options.extraRemoveSelectors)) {
      for (const sel of options.extraRemoveSelectors) {
        try {
          for (const n of clone.querySelectorAll(sel)) n.remove();
        } catch {}
      }
    }

    normalizeMathBlocks(clone, d);
    normalizeCodeBlocks(clone, d);
    stripNoiseAndSanitizeAttributes(clone);
    return clone.innerHTML || '';
  }

  function collectSideLinks(doc, selector, activeHrefMatch) {
    const items = [];
    const seen = new Set();
    let els;
    try {
      els = doc.querySelectorAll(selector);
    } catch {
      return items;
    }
    for (const el of els) {
      const href = el.getAttribute('href');
      if (!href || seen.has(href)) continue;
      if (href === '/app' || href === '/app/') continue;
      const title = safeAttrText(el.innerText || el.textContent || '', 80);
      if (!title) continue;
      seen.add(href);
      const cls = String(el.className || '');
      const active =
        Boolean(activeHrefMatch && activeHrefMatch(href)) ||
        cls.includes('is-active') ||
        cls.includes('activated') ||
        el.getAttribute('aria-current') === 'page';
      items.push({ id: href, title, href, active });
      if (items.length >= MAX_CONVS) break;
    }
    return items;
  }

  function extractGemini(doc, loc) {
    const turns = [];
    const nodes = doc.querySelectorAll('user-query, model-response');
    let idx = 0;
    for (const el of nodes) {
      const tag = String(el.tagName || '').toUpperCase();
      if (tag === 'USER-QUERY') {
        const qBox = el.querySelector('.query-text') || el;
        const html = cloneAndCleanElement(qBox, doc, { extraRemoveSelectors: ['.cdk-visually-hidden', 'h5'] });
        const textLines = [...el.querySelectorAll('.query-text-line')].map((p) => (p.innerText || p.textContent || '').trim()).filter(Boolean);
        const text = textLines.length > 0 ? textLines.join('\n') : (qBox.innerText || qBox.textContent || '').trim();
        turns.push({
          index: idx++,
          id: `u-${idx}`,
          role: 'user',
          html: html || `<p>${escapeHtml(text)}</p>`,
          textLen: text.length,
          thoughtsHtml: '',
        });
      } else if (tag === 'MODEL-RESPONSE') {
        const thoughtsEl = el.querySelector('model-thoughts .thoughts-content, model-thoughts .markdown, [data-test-id*="thought"] .markdown');
        const thoughtsHtml = thoughtsEl ? cloneAndCleanElement(thoughtsEl, doc) : '';
        const mdEl =
          el.querySelector('message-content .markdown-main-panel') ||
          el.querySelector('message-content .markdown') ||
          el.querySelector('message-content') ||
          el;
        const html = cloneAndCleanElement(mdEl, doc);
        const text = (mdEl.innerText || mdEl.textContent || '').trim();
        turns.push({
          index: idx++,
          id: `m-${idx}`,
          role: 'assistant',
          html,
          textLen: text.length,
          thoughtsHtml,
        });
      }
      if (turns.length >= MAX_TURNS) break;
    }

    const modelBtn = doc.querySelector('button.input-area-switch, [data-test-id="bard-mode-menu-button"]');
    const modelLabel = modelBtn ? safeAttrText(modelBtn.innerText || modelBtn.textContent || '', 40) : '';
    const stopBtn = findButtonByHints(doc, ['button.send-button.stop', 'button[aria-label*="停止"]', 'button[aria-label*="Stop" i]'], ['stop']);
    const isGenerating = Boolean(stopBtn) || Boolean(doc.querySelector('[aria-busy="true"], .stop-icon'));
    const curPath = (loc && loc.pathname) || '';
    const conversations = collectSideLinks(doc, 'a[href^="/app/"], a[href*="/app/"]', (h) => curPath && h.endsWith(curPath));
    const hasInput = Boolean(findInputElement('gemini', doc));

    return {
      site: 'gemini',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'Google Gemini', 120),
      url: loc ? loc.href : '',
      modelLabel,
      isGenerating,
      hasInput,
      turns,
      conversations,
    };
  }

  function extractChatGpt(doc, loc) {
    const turns = [];
    const nodes = doc.querySelectorAll('[data-message-author-role], article[data-testid^="conversation-turn"]');
    let idx = 0;
    for (const el of nodes) {
      let roleAttr = el.getAttribute('data-message-author-role');
      let target = el;
      if (!roleAttr) {
        const inner = el.querySelector('[data-message-author-role]');
        if (inner) {
          roleAttr = inner.getAttribute('data-message-author-role');
          target = inner;
        }
      }
      if (roleAttr !== 'user' && roleAttr !== 'assistant') continue;
      const contentEl = target.querySelector('.markdown, .whitespace-pre-wrap') || target;
      const html = cloneAndCleanElement(contentEl, doc);
      const text = (contentEl.innerText || contentEl.textContent || '').trim();
      turns.push({
        index: idx++,
        id: `${roleAttr[0]}-${idx}`,
        role: roleAttr === 'user' ? 'user' : 'assistant',
        html,
        textLen: text.length,
        thoughtsHtml: '',
      });
      if (turns.length >= MAX_TURNS) break;
    }

    const stopBtn = doc.querySelector('button[data-testid="stop-button"], button[aria-label*="Stop" i], button[aria-label*="停止"]');
    const isGenerating = Boolean(stopBtn && isElementVisible(stopBtn));
    const curPath = (loc && loc.pathname) || '';
    const conversations = collectSideLinks(doc, 'nav a[href^="/c/"]', (h) => curPath && h === curPath);
    const hasInput = Boolean(findInputElement('chatgpt', doc));

    return {
      site: 'chatgpt',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'ChatGPT', 120),
      url: loc ? loc.href : '',
      modelLabel: safeAttrText(doc.querySelector('[data-testid="model-switcher-dropdown-button"]')?.innerText || '', 40),
      isGenerating,
      hasInput,
      turns,
      conversations,
    };
  }

  function extractClaude(doc, loc) {
    const turns = [];
    const nodes = doc.querySelectorAll('[data-testid="user-message"], .font-claude-message, .font-claude-response');
    let idx = 0;
    for (const el of nodes) {
      const isUser = el.getAttribute('data-testid') === 'user-message';
      const html = cloneAndCleanElement(el, doc);
      const text = (el.innerText || el.textContent || '').trim();
      if (!text && !html) continue;
      turns.push({
        index: idx++,
        id: `${isUser ? 'u' : 'a'}-${idx}`,
        role: isUser ? 'user' : 'assistant',
        html,
        textLen: text.length,
        thoughtsHtml: '',
      });
      if (turns.length >= MAX_TURNS) break;
    }
    const stopBtn = findButtonByHints(doc, ['button[aria-label*="Stop" i]', 'button[aria-label*="停止"]'], ['stop']);
    const isGenerating = Boolean(stopBtn) || Boolean(doc.querySelector('[data-is-streaming="true"]'));
    const curPath = (loc && loc.pathname) || '';
    const conversations = collectSideLinks(doc, 'a[href^="/chat/"]', (h) => curPath && h === curPath);
    const hasInput = Boolean(findInputElement('claude', doc));

    return {
      site: 'claude',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'Claude', 120),
      url: loc ? loc.href : '',
      modelLabel: '',
      isGenerating,
      hasInput,
      turns,
      conversations,
    };
  }

  function extractGrok(doc, loc) {
    const turns = [];
    const nodes = doc.querySelectorAll('.message-bubble, [data-testid*="message"]');
    let idx = 0;
    for (const el of nodes) {
      const cls = String(el.className || '').toLowerCase();
      const tid = String(el.getAttribute('data-testid') || '').toLowerCase();
      const isUser = cls.includes('user') || tid.includes('user') || el.closest('[class*="user"]') !== null;
      const html = cloneAndCleanElement(el, doc);
      const text = (el.innerText || el.textContent || '').trim();
      if (!text && !html) continue;
      turns.push({
        index: idx++,
        id: `${isUser ? 'u' : 'a'}-${idx}`,
        role: isUser ? 'user' : 'assistant',
        html,
        textLen: text.length,
        thoughtsHtml: '',
      });
      if (turns.length >= MAX_TURNS) break;
    }
    const stopBtn = findButtonByHints(doc, ['button[aria-label*="Stop" i]', 'button[aria-label*="停止"]'], ['stop']);
    const hasInput = Boolean(findInputElement('grok', doc));
    return {
      site: 'grok',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'Grok', 120),
      url: loc ? loc.href : '',
      modelLabel: '',
      isGenerating: Boolean(stopBtn),
      hasInput,
      turns,
      conversations: [],
    };
  }

  function extractArticle(doc, loc) {
    const hasPasswordInput = Boolean(doc.querySelector('input[type="password"]'));
    const candidates = [
      doc.querySelector('article'),
      doc.querySelector('[role="main"]'),
      doc.querySelector('main'),
      doc.body,
    ].filter(Boolean);

    let bestEl = candidates[0] || doc.body;
    let bestScore = -1;
    for (const cand of candidates) {
      const len = (cand.innerText || cand.textContent || '').trim().length;
      if (len > bestScore) {
        bestScore = len;
        bestEl = cand;
      }
    }

    const html = bestEl
      ? cloneAndCleanElement(bestEl, doc, {
          extraRemoveSelectors: ['nav', 'header', 'footer', 'aside', 'form', '[role="navigation"]', '[role="banner"]', '[role="complementary"]'],
        })
      : '';
    const textLen = (bestEl?.innerText || bestEl?.textContent || '').trim().length;
    const readable = !hasPasswordInput && textLen >= 120;

    return {
      site: 'article',
      isChatSite: false,
      readable,
      title: safeAttrText(doc.title || '網頁閱讀模式', 120),
      url: loc ? loc.href : '',
      modelLabel: '',
      isGenerating: false,
      hasInput: false,
      turns: readable
        ? [
            {
              index: 0,
              id: 'article-0',
              role: 'article',
              html,
              textLen,
              thoughtsHtml: '',
            },
          ]
        : [],
      conversations: [],
    };
  }

  function escapeHtml(s) {
    return String(s || '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function findInputElement(site, doc) {
    const d = doc || document;
    const bySite = {
      gemini: ['rich-textarea .ql-editor', '[contenteditable="true"][aria-label]', 'textarea'],
      chatgpt: ['#prompt-textarea', 'textarea[data-id]', '[contenteditable="true"]'],
      claude: ['div.ProseMirror[contenteditable="true"]', '[contenteditable="true"]'],
      grok: ['textarea', '[contenteditable="true"]'],
    };
    const sels = bySite[site] || ['textarea', '[contenteditable="true"]'];
    for (const sel of sels) {
      const el = d.querySelector(sel);
      if (el && isElementVisible(el)) return el;
    }
    return null;
  }

  function findButtonByHints(doc, selectors, iconHints) {
    const d = doc || document;
    for (const sel of selectors) {
      let list;
      try {
        list = d.querySelectorAll(sel);
      } catch {
        continue;
      }
      for (const b of list) {
        if (!b.disabled && isElementVisible(b)) return b;
      }
    }
    if (Array.isArray(iconHints) && iconHints.length > 0) {
      for (const b of d.querySelectorAll('button')) {
        if (b.disabled || !isElementVisible(b)) continue;
        const icon = b.querySelector('mat-icon');
        const iconName = (icon?.getAttribute('fonticon') || icon?.textContent || '').trim().toLowerCase();
        if (iconHints.includes(iconName)) return b;
      }
    }
    return null;
  }

  function extractPageSnapshot(doc, loc) {
    const d = doc || document;
    const l = loc || (typeof location !== 'undefined' ? location : { hostname: '', pathname: '', href: '' });
    const site = detectSite(l.hostname, l.pathname);
    if (site === 'gemini') return extractGemini(d, l);
    if (site === 'chatgpt') return extractChatGpt(d, l);
    if (site === 'claude') return extractClaude(d, l);
    if (site === 'grok') return extractGrok(d, l);
    return extractArticle(d, l);
  }

  function buildDeltaOrSnapshot(prev, next) {
    if (!prev || prev.site !== next.site || prev.url !== next.url || prev.turns.length === 0 || next.turns.length === 0) {
      return { kind: 'snapshot', ...next };
    }
    if (prev.turns.length !== next.turns.length) {
      return { kind: 'snapshot', ...next };
    }
    const lastIdx = next.turns.length - 1;
    for (let i = 0; i < lastIdx; i++) {
      if (prev.turns[i].html !== next.turns[i].html || prev.turns[i].thoughtsHtml !== next.turns[i].thoughtsHtml) {
        return { kind: 'snapshot', ...next };
      }
    }
    const prevLast = prev.turns[lastIdx];
    const nextLast = next.turns[lastIdx];
    const convChanged = JSON.stringify(prev.conversations) !== JSON.stringify(next.conversations);
    const metaChanged =
      prev.isGenerating !== next.isGenerating ||
      prev.modelLabel !== next.modelLabel ||
      prev.title !== next.title ||
      prev.hasInput !== next.hasInput ||
      convChanged;
    const lastChanged = prevLast.html !== nextLast.html || prevLast.thoughtsHtml !== nextLast.thoughtsHtml;

    if (!lastChanged && !metaChanged) {
      return null;
    }

    const delta = {
      kind: 'delta',
      site: next.site,
      url: next.url,
      title: next.title,
      modelLabel: next.modelLabel,
      isGenerating: next.isGenerating,
      hasInput: next.hasInput,
      turnCount: next.turns.length,
    };
    if (lastChanged) {
      delta.lastTurn = nextLast;
    }
    if (convChanged) {
      delta.conversations = next.conversations;
    }
    return delta;
  }

  let lastSnapshot = null;
  let observer = null;
  let throttleTimer = null;
  let urlTimer = null;
  let lastUrl = '';

  function pushNow(forceFull = false) {
    if (typeof globalScope.__p2pcliReaderPush !== 'function') return;
    const snap = extractPageSnapshot(document, location);
    const msg = forceFull ? { kind: 'snapshot', ...snap } : buildDeltaOrSnapshot(lastSnapshot, snap);
    lastSnapshot = snap;
    if (msg) {
      try {
        globalScope.__p2pcliReaderPush(JSON.stringify(msg));
      } catch {}
    }
  }

  function schedulePush() {
    if (throttleTimer) return;
    throttleTimer = setTimeout(() => {
      throttleTimer = null;
      pushNow(false);
    }, THROTTLE_MS);
  }

  function startObserver() {
    if (typeof document === 'undefined') return;
    lastUrl = location.href;
    pushNow(true);

    if (typeof MutationObserver !== 'undefined') {
      observer = new MutationObserver(() => {
        schedulePush();
      });
      const root = document.body || document.documentElement;
      if (root) {
        observer.observe(root, { childList: true, subtree: true, characterData: true });
      }
    }

    urlTimer = setInterval(() => {
      if (location.href !== lastUrl) {
        lastUrl = location.href;
        lastSnapshot = null;
        pushNow(true);
      }
    }, URL_CHECK_MS);
  }

  globalScope.__p2pcliReaderSync = () => {
    lastSnapshot = null;
    pushNow(true);
    return true;
  };

  globalScope.__p2pcliReaderFocusInput = (clearExisting = true) => {
    const site = detectSite(location.hostname, location.pathname);
    const el = findInputElement(site, document);
    if (!el) return JSON.stringify({ ok: false, reason: 'input_not_found' });
    try {
      el.focus();
      if (clearExisting) {
        if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {
          el.value = '';
          el.dispatchEvent(new Event('input', { bubbles: true }));
        } else if (el.isContentEditable) {
          const sel = window.getSelection();
          if (sel) {
            const range = document.createRange();
            range.selectNodeContents(el);
            sel.removeAllRanges();
            sel.addRange(range);
            document.execCommand('delete', false);
          }
        }
      }
      return JSON.stringify({ ok: true, tag: el.tagName });
    } catch (err) {
      return JSON.stringify({ ok: false, reason: String(err) });
    }
  };

  globalScope.__p2pcliReaderClickSend = () => {
    const btn = findButtonByHints(
      document,
      [
        'button.send-button:not(.stop)',
        'button[data-testid="send-button"]',
        'button[aria-label*="发送"]',
        'button[aria-label*="傳送"]',
        'button[aria-label*="提交"]',
        'button[aria-label*="Send" i]',
        'button[type="submit"]',
      ],
      ['send', 'arrow_upward'],
    );
    if (btn) {
      btn.click();
      return JSON.stringify({ clicked: true });
    }
    return JSON.stringify({ clicked: false, fallbackEnter: true });
  };

  globalScope.__p2pcliReaderStopGen = () => {
    const btn = findButtonByHints(
      document,
      [
        'button.send-button.stop',
        'button[data-testid="stop-button"]',
        'button[aria-label*="停止"]',
        'button[aria-label*="Stop" i]',
      ],
      ['stop'],
    );
    if (btn) {
      btn.click();
      return JSON.stringify({ stopped: true });
    }
    return JSON.stringify({ stopped: false });
  };

  globalScope.__p2pcliReaderSelectConv = (href) => {
    const target = String(href || '').trim();
    if (!target) return JSON.stringify({ ok: false });
    for (const a of document.querySelectorAll('a[href]')) {
      if (a.getAttribute('href') === target) {
        a.click();
        return JSON.stringify({ ok: true, method: 'click' });
      }
    }
    try {
      location.assign(target);
      return JSON.stringify({ ok: true, method: 'assign' });
    } catch {
      return JSON.stringify({ ok: false });
    }
  };

  globalScope.__p2pcliReaderNewChatInPlace = () => {
    const btn = findButtonByHints(
      document,
      ['a[href="/app"]', 'button[data-test-id="new-chat-button"]', 'a[data-testid="create-new-chat-button"]'],
      [],
    );
    if (btn) {
      btn.click();
      return JSON.stringify({ ok: true });
    }
    return JSON.stringify({ ok: false });
  };

  globalScope.__p2pcliReaderPrepareImage = (imgId) => {
    const liveImg = idToLiveImg.get(imgId);
    if (!liveImg || !liveImg.isConnected) {
      return JSON.stringify({ error: '圖片元素已不在目前頁面中，請先同步或刷新' });
    }
    try {
      const nw = liveImg.naturalWidth || liveImg.width || 0;
      const nh = liveImg.naturalHeight || liveImg.height || 0;
      if (nw > 0 && nh > 0) {
        const scale = Math.min(1, 960 / nw);
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(nw * scale));
        canvas.height = Math.max(1, Math.round(nh * scale));
        const ctx = canvas.getContext('2d');
        ctx.drawImage(liveImg, 0, 0, canvas.width, canvas.height);
        const dataUrl = canvas.toDataURL('image/webp', 0.8);
        if (dataUrl && dataUrl.startsWith('data:image/')) {
          return JSON.stringify({ dataUrl });
        }
      }
    } catch {
      // Cross-origin tainted canvas falls back to CDP clip capture below
    }

    let scroller = liveImg.parentElement;
    while (scroller && scroller !== document.body) {
      const st = getComputedStyle(scroller);
      if ((st.overflowY === 'auto' || st.overflowY === 'scroll') && scroller.scrollHeight > scroller.clientHeight + 20) {
        break;
      }
      scroller = scroller.parentElement;
    }
    const prevScrollTop = scroller ? scroller.scrollTop : window.scrollY;
    liveImg.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
    const rect = liveImg.getBoundingClientRect();
    if (!rect || rect.width < 2 || rect.height < 2) {
      return JSON.stringify({ error: '目標圖片尺寸過小或不可見' });
    }
    const clipX = Math.max(0, Math.floor(rect.left + window.scrollX));
    const clipY = Math.max(0, Math.floor(rect.top + window.scrollY));
    const clipW = Math.max(2, Math.min(1920, Math.ceil(rect.width)));
    const clipH = Math.max(2, Math.min(1920, Math.ceil(rect.height)));
    if (scroller && !scroller.dataset.p2pScrollMark) {
      scroller.dataset.p2pScrollMark = '1';
    }
    return JSON.stringify({
      needClip: true,
      clip: { x: clipX, y: clipY, width: clipW, height: clipH, scale: 1 },
      prevScrollTop,
      isWindowScroll: !scroller || scroller === document.body,
    });
  };

  globalScope.__p2pcliReaderRestoreScroll = (prevTop, isWindowScroll) => {
    if (typeof prevTop !== 'number') return true;
    if (isWindowScroll) {
      window.scrollTo(window.scrollX, prevTop);
      return true;
    }
    const scroller = document.querySelector('[data-p2p-scroll-mark="1"]');
    if (scroller) {
      scroller.scrollTop = prevTop;
      delete scroller.dataset.p2pScrollMark;
    }
    return true;
  };

  globalScope.__p2pcliReaderStop = () => {
    if (observer) {
      try {
        observer.disconnect();
      } catch {}
      observer = null;
    }
    if (throttleTimer) {
      clearTimeout(throttleTimer);
      throttleTimer = null;
    }
    if (urlTimer) {
      clearInterval(urlTimer);
      urlTimer = null;
    }
    lastSnapshot = null;
  };

  globalScope.__p2pcliReaderTestExports = {
    detectSite,
    extractPageSnapshot,
    buildDeltaOrSnapshot,
    cloneAndCleanElement,
    normalizeCodeBlocks,
    normalizeMathBlocks,
  };

  if (!globalScope.__P2PCLI_READER_TEST_ONLY__ && typeof document !== 'undefined') {
    startObserver();
  }
})(typeof globalThis !== 'undefined' ? globalThis : window);
