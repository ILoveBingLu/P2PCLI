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

  const probeEpoch = Math.random().toString(36).slice(2, 8);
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
    if (el.hidden || el.getAttribute?.('hidden') !== null) return false;
    const inlineStyle = String(el.getAttribute?.('style') || '');
    if (/display\s*:\s*none|visibility\s*:\s*hidden/i.test(inlineStyle)) return false;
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

  function detectActiveDialog(doc) {
    const d = doc || document;
    const sels = [
      '[role="dialog"]',
      '[role="alertdialog"]',
      'mat-dialog-container',
      '.cdk-overlay-pane [role="dialog"]',
    ];
    let nodes = [];
    try {
      nodes = d.querySelectorAll(sels.join(', '));
    } catch {
      return null;
    }
    for (const el of nodes) {
      if (!isElementVisible(el)) continue;
      if (el.getAttribute?.('aria-hidden') === 'true') continue;
      const text = safeAttrText(el.innerText || el.textContent || '', 160);
      if (text.length >= 4) {
        return { text };
      }
    }
    return null;
  }

  function findComposerRoot(site, doc) {
    const d = doc || document;
    if (site === 'gemini') {
      return d.querySelector('input-area-v2') || d.querySelector('input-container') || null;
    }
    const inp = findInputElement(site, d);
    if (inp) {
      return inp.closest?.('form') || d.querySelector('form') || inp.parentElement || null;
    }
    return d.querySelector('form');
  }

  function detectComposerAttachmentState(site, doc) {
    const d = doc || document;
    const composer = findComposerRoot(site, d);
    if (!composer) return { count: 0, uploading: false };

    let count = 0;
    if (site === 'gemini') {
      const previews = [...composer.querySelectorAll('uploader-file-preview')].filter((el) => isElementVisible(el));
      if (previews.length > 0) {
        count = previews.length;
      } else {
        const altPreviews = [
          ...composer.querySelectorAll(
            'uploader-file-preview-container [class*="preview"], .file-preview-container img, [data-test-id*="file-preview"]',
          ),
        ].filter((el) => isElementVisible(el));
        if (altPreviews.length > 0) {
          count = altPreviews.length;
        } else {
          const removeBtns = [
            ...composer.querySelectorAll('button[aria-label*="移除"], button[aria-label*="Remove" i]'),
          ].filter((el) => isElementVisible(el));
          count = removeBtns.length;
        }
      }
    } else {
      const chips = [
        ...composer.querySelectorAll('[data-testid*="attachment"], [data-testid*="file-thumbnail"]'),
      ].filter((el) => isElementVisible(el));
      if (chips.length > 0) {
        count = chips.length;
      } else {
        const imgs = [...composer.querySelectorAll('img[src]')].filter((im) => {
          const src = String(im.getAttribute?.('src') || '');
          return (src.startsWith('blob:') || src.startsWith('data:')) && isElementVisible(im);
        });
        count = imgs.length;
      }
    }

    let uploading = false;
    try {
      const spinners = composer.querySelectorAll(
        'mat-progress-spinner, mat-progress-bar, [role="progressbar"], [aria-busy="true"], .uploading, .upload-spinner',
      );
      for (const sp of spinners) {
        if (isElementVisible(sp)) {
          uploading = true;
          break;
        }
      }
    } catch {}

    return { count, uploading };
  }

  function getImgId(liveImg) {
    let id = liveImgToId.get(liveImg);
    if (!id) {
      id = `img-${probeEpoch}-${nextImgSeq++}`;
      liveImgToId.set(liveImg, id);
    }
    if (idToLiveImg.size > 200) {
      for (const [k, el] of idToLiveImg) {
        if (!el?.isConnected) {
          idToLiveImg.delete(k);
        }
      }
    }
    idToLiveImg.set(id, liveImg);
    return id;
  }

  function safeAttrText(val, maxLen = 160) {
    return String(val || '').replace(/\s+/g, ' ').trim().slice(0, maxLen);
  }

  function cleanImgAlt(rawAlt, isGenerated = false) {
    const cleaned = safeAttrText(rawAlt, 120).replace(/^[\s，,、:：;；\-–—]+/, '').trim();
    if (cleaned) return cleaned;
    return isGenerated ? 'AI 生成圖片' : '圖片';
  }

  function isGeneratedImageEl(liveImg) {
    return Boolean(
      liveImg?.closest?.('generated-image, single-image, [class*="generated-image"], [class*="imagegen"]'),
    );
  }

  function createImgPlaceholder(lImg, doc) {
    if (!lImg) return null;
    const isGenerated = isGeneratedImageEl(lImg);
    if (!isGenerated && isTinyIconImg(lImg)) return null;

    const hasNativeImgProps = typeof lImg.complete === 'boolean' || typeof lImg.naturalWidth === 'number';
    const nw = Number(lImg.naturalWidth || 0);
    const nh = Number(lImg.naturalHeight || 0);
    const src = String(lImg.getAttribute?.('src') || lImg.currentSrc || '').trim();
    const isReady = hasNativeImgProps ? Boolean(lImg.complete && nw > 0 && nh > 0) : Boolean(src);

    if (!isReady) {
      if (!src) {
        if (isGenerated) {
          const loadingPh = doc.createElement('span');
          loadingPh.className = 'p2p-img-loading';
          loadingPh.setAttribute('data-alt', 'AI 圖片生成中…');
          return loadingPh;
        }
        return null;
      }
      const imgId = getImgId(lImg);
      const ph = doc.createElement('span');
      ph.className = 'p2p-img-ph';
      ph.setAttribute('data-img-id', imgId);
      ph.setAttribute('data-alt', cleanImgAlt(lImg.getAttribute?.('alt'), isGenerated));
      ph.setAttribute('data-w', '0');
      ph.setAttribute('data-h', '0');
      ph.setAttribute('data-img-state', 'loading');
      if (isGenerated) ph.setAttribute('data-img-kind', 'generated');
      return ph;
    }

    const imgId = getImgId(lImg);
    const rect = typeof lImg.getBoundingClientRect === 'function' ? lImg.getBoundingClientRect() : { width: 0, height: 0 };
    const ph = doc.createElement('span');
    ph.className = 'p2p-img-ph';
    ph.setAttribute('data-img-id', imgId);
    ph.setAttribute('data-alt', cleanImgAlt(lImg.getAttribute?.('alt'), isGenerated));
    ph.setAttribute('data-w', String(Math.round(nw || rect.width || 0)));
    ph.setAttribute('data-h', String(Math.round(nh || rect.height || 0)));
    ph.setAttribute('data-img-state', 'ready');
    if (isGenerated) ph.setAttribute('data-img-kind', 'generated');
    return ph;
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

  function removeComments(node) {
    if (!node?.childNodes) return;
    for (const ch of [...node.childNodes]) {
      if (ch.nodeType === 8) {
        if (typeof ch.remove === 'function') ch.remove();
        else node.removeChild?.(ch);
      } else if (ch.nodeType === 1) {
        removeComments(ch);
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
      '.generated-image-controls',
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

    for (const btn of [...rootClone.querySelectorAll('button')]) {
      const preserved = [...btn.querySelectorAll('.p2p-img-ph, .p2p-img-loading')];
      if (preserved.length > 0 && btn.parentNode) {
        for (const ph of preserved) {
          btn.parentNode.insertBefore(ph, btn);
        }
      }
      btn.remove();
    }

    removeComments(rootClone);

    const ALLOWED_ATTRS = new Set([
      'href',
      'colspan',
      'rowspan',
      'data-img-id',
      'data-img-kind',
      'data-img-state',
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
                c === 'p2p-img-loading' ||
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
      const ph = createImgPlaceholder(lImg, d);
      if (!ph) {
        cImg.remove();
        continue;
      }
      cImg.replaceWith(ph);
    }

    for (const gi of clone.querySelectorAll('generated-image')) {
      if (!gi.querySelector('.p2p-img-ph, .p2p-img-loading')) {
        const loadingPh = d.createElement('span');
        loadingPh.className = 'p2p-img-loading';
        loadingPh.setAttribute('data-alt', 'AI 圖片生成中…');
        gi.appendChild(loadingPh);
      }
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

  function collectSiblingImagesHtml(containerEl, primaryEl, doc, excludeSel = '') {
    if (!containerEl || !primaryEl || primaryEl === containerEl) return '';
    const d = doc || containerEl.ownerDocument;
    const fragWrap = d.createElement('div');
    const seenGenEls = new Set();

    for (const lImg of containerEl.querySelectorAll('img')) {
      if (primaryEl.contains?.(lImg)) continue;
      if (excludeSel && lImg.closest?.(excludeSel)) continue;
      const ph = createImgPlaceholder(lImg, d);
      if (ph) {
        const genHost = lImg.closest?.('generated-image');
        if (genHost) seenGenEls.add(genHost);
        fragWrap.appendChild(ph);
      }
    }

    for (const gi of containerEl.querySelectorAll('generated-image')) {
      if (seenGenEls.has(gi)) continue;
      if (primaryEl.contains?.(gi)) continue;
      if (excludeSel && gi.closest?.(excludeSel)) continue;
      if (gi.querySelector('img')) continue;
      const loadingPh = d.createElement('span');
      loadingPh.className = 'p2p-img-loading';
      loadingPh.setAttribute('data-alt', 'AI 圖片生成中…');
      fragWrap.appendChild(loadingPh);
    }

    return fragWrap.childNodes.length > 0 ? fragWrap.outerHTML : '';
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
        const filePrev = el.querySelector('.file-preview-container');
        const rawFileHtml =
          filePrev && qBox !== el && !qBox.contains?.(filePrev)
            ? cloneAndCleanElement(filePrev, doc, { extraRemoveSelectors: ['.cdk-visually-hidden'] })
            : '';
        const hasFileContent =
          Boolean(rawFileHtml) &&
          (rawFileHtml.includes('p2p-img-ph') ||
            rawFileHtml.replace(/<!--[\s\S]*?-->|<[^>]+>/g, '').trim().length > 0);
        const qHtml = cloneAndCleanElement(qBox, doc, { extraRemoveSelectors: ['.cdk-visually-hidden', 'h5'] });
        const textLines = [...el.querySelectorAll('.query-text-line')].map((p) => (p.innerText || p.textContent || '').trim()).filter(Boolean);
        const text = textLines.length > 0 ? textLines.join('\n') : (qBox.innerText || qBox.textContent || '').trim();
        const html = `${hasFileContent ? rawFileHtml : ''}${qHtml || `<p>${escapeHtml(text)}</p>`}`;
        turns.push({
          index: idx++,
          id: `u-${idx}`,
          role: 'user',
          html,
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
        const mainHtml = cloneAndCleanElement(mdEl, doc);
        const siblingImgHtml = collectSiblingImagesHtml(
          el,
          mdEl,
          doc,
          'model-thoughts, .response-footer, message-actions, sources-list, .generated-image-controls',
        );
        const html = `${mainHtml}${siblingImgHtml}`;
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
    const isGenerating = Boolean(stopBtn) || Boolean(doc.querySelector('.stop-icon, model-response [aria-busy="true"]'));
    const curPath = (loc && loc.pathname) || '';
    const conversations = collectSideLinks(doc, 'a[href^="/app/"], a[href*="/app/"]', (h) => curPath && h.endsWith(curPath));
    const hasInput = Boolean(findInputElement('gemini', doc));
    const activeDialog = detectActiveDialog(doc);
    const attState = detectComposerAttachmentState('gemini', doc);

    return {
      site: 'gemini',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'Google Gemini', 120),
      url: loc ? loc.href : '',
      modelLabel,
      isGenerating,
      hasInput,
      activeDialog,
      composerAttachments: attState.count,
      composerUploading: attState.uploading,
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
      const mainHtml = cloneAndCleanElement(contentEl, doc);
      const siblingImgHtml = collectSiblingImagesHtml(
        target,
        contentEl,
        doc,
        'nav, aside, [data-testid*="action"], [data-testid*="copy"]',
      );
      const html = roleAttr === 'user' ? `${siblingImgHtml}${mainHtml}` : `${mainHtml}${siblingImgHtml}`;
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
    const activeDialog = detectActiveDialog(doc);
    const attState = detectComposerAttachmentState('chatgpt', doc);

    return {
      site: 'chatgpt',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'ChatGPT', 120),
      url: loc ? loc.href : '',
      modelLabel: safeAttrText(doc.querySelector('[data-testid="model-switcher-dropdown-button"]')?.innerText || '', 40),
      isGenerating,
      hasInput,
      activeDialog,
      composerAttachments: attState.count,
      composerUploading: attState.uploading,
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
    const activeDialog = detectActiveDialog(doc);
    const attState = detectComposerAttachmentState('claude', doc);

    return {
      site: 'claude',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'Claude', 120),
      url: loc ? loc.href : '',
      modelLabel: '',
      isGenerating,
      hasInput,
      activeDialog,
      composerAttachments: attState.count,
      composerUploading: attState.uploading,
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
    const activeDialog = detectActiveDialog(doc);
    const attState = detectComposerAttachmentState('grok', doc);
    return {
      site: 'grok',
      isChatSite: true,
      readable: true,
      title: safeAttrText(doc.title || 'Grok', 120),
      url: loc ? loc.href : '',
      modelLabel: '',
      isGenerating: Boolean(stopBtn),
      hasInput,
      activeDialog,
      composerAttachments: attState.count,
      composerUploading: attState.uploading,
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
      activeDialog: detectActiveDialog(doc),
      composerAttachments: 0,
      composerUploading: false,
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
      let list;
      try {
        list = d.querySelectorAll(sel);
      } catch {
        continue;
      }
      for (const el of list) {
        if (!el || !isElementVisible(el)) continue;
        if (el.classList?.contains('ql-clipboard')) continue;
        if (el.closest?.('user-query, model-response')) continue;
        if (el.disabled || el.getAttribute?.('disabled') !== null || el.getAttribute?.('aria-disabled') === 'true') {
          continue;
        }
        return el;
      }
    }
    return null;
  }

  function findButtonByHints(root, selectors, iconHints) {
    const d = root || document;
    for (const sel of selectors) {
      let list;
      try {
        list = d.querySelectorAll(sel);
      } catch {
        continue;
      }
      for (const b of list) {
        if (!b || b.disabled || b.getAttribute?.('disabled') !== null || b.getAttribute?.('aria-disabled') === 'true') {
          continue;
        }
        if (b.closest?.('nav, aside, user-query, model-response')) continue;
        if (isElementVisible(b)) return b;
      }
    }
    if (Array.isArray(iconHints) && iconHints.length > 0) {
      for (const b of d.querySelectorAll('button')) {
        if (!b || b.disabled || b.getAttribute?.('disabled') !== null || b.getAttribute?.('aria-disabled') === 'true') {
          continue;
        }
        if (b.closest?.('nav, aside, user-query, model-response')) continue;
        if (!isElementVisible(b)) continue;
        const icon = b.querySelector('mat-icon');
        const iconName = (icon?.getAttribute('fonticon') || icon?.textContent || '').trim().toLowerCase();
        if (iconHints.includes(iconName)) return b;
      }
    }
    return null;
  }

  const SEND_BUTTON_SELECTORS = [
    'button.send-button:not(.stop)',
    'button[data-testid="send-button"]',
    'button[aria-label*="发送"]',
    'button[aria-label*="傳送"]',
    'button[aria-label*="提交"]',
    'button[aria-label*="Send" i]',
  ];

  function findSendButton(site, doc) {
    const d = doc || document;
    const composer = findComposerRoot(site, d);
    if (composer) {
      const btn = findButtonByHints(composer, SEND_BUTTON_SELECTORS, ['send', 'arrow_upward']);
      if (btn) return btn;
    }
    return findButtonByHints(d, SEND_BUTTON_SELECTORS, composer ? [] : ['send', 'arrow_upward']);
  }

  function countUserTurns(site, doc) {
    const d = doc || document;
    if (site === 'gemini') return d.querySelectorAll('user-query').length;
    if (site === 'chatgpt') return d.querySelectorAll('[data-message-author-role="user"]').length;
    if (site === 'claude') return d.querySelectorAll('[data-testid="user-message"]').length;
    if (site === 'grok') {
      let n = 0;
      for (const el of d.querySelectorAll('.message-bubble, [data-testid*="message"]')) {
        const cls = String(el.className || '').toLowerCase();
        const tid = String(el.getAttribute?.('data-testid') || '').toLowerCase();
        if (cls.includes('user') || tid.includes('user') || el.closest?.('[class*="user"]') !== null) n++;
      }
      return n;
    }
    return 0;
  }

  function getInputTextLen(el) {
    if (!el) return 0;
    if (el.tagName === 'TEXTAREA' || el.tagName === 'INPUT') {
      return String(el.value || '').trim().length;
    }
    return String(el.textContent || el.innerText || '')
      .replace(/\u200b/g, '')
      .trim().length;
  }

  function isGeneratingNow(site, doc) {
    const d = doc || document;
    if (site === 'gemini') {
      const stopBtn = findButtonByHints(
        d,
        ['button.send-button.stop', 'button[aria-label*="停止"]', 'button[aria-label*="Stop" i]'],
        ['stop'],
      );
      return Boolean(stopBtn) || Boolean(d.querySelector('.stop-icon, model-response [aria-busy="true"]'));
    }
    if (site === 'chatgpt') {
      const stopBtn = d.querySelector('button[data-testid="stop-button"], button[aria-label*="Stop" i], button[aria-label*="停止"]');
      return Boolean(stopBtn && isElementVisible(stopBtn));
    }
    if (site === 'claude') {
      const stopBtn = findButtonByHints(d, ['button[aria-label*="Stop" i]', 'button[aria-label*="停止"]'], ['stop']);
      return Boolean(stopBtn) || Boolean(d.querySelector('[data-is-streaming="true"]'));
    }
    if (site === 'grok') {
      return Boolean(findButtonByHints(d, ['button[aria-label*="Stop" i]', 'button[aria-label*="停止"]'], ['stop']));
    }
    return false;
  }

  function sleepMs(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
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
    const prevDialogText = prev.activeDialog?.text || '';
    const nextDialogText = next.activeDialog?.text || '';
    const dialogChanged = prevDialogText !== nextDialogText;
    const attChanged =
      (prev.composerAttachments || 0) !== (next.composerAttachments || 0) ||
      Boolean(prev.composerUploading) !== Boolean(next.composerUploading);
    const metaChanged =
      prev.isGenerating !== next.isGenerating ||
      prev.modelLabel !== next.modelLabel ||
      prev.title !== next.title ||
      prev.hasInput !== next.hasInput ||
      dialogChanged ||
      attChanged ||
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
      activeDialog: next.activeDialog || null,
      composerAttachments: next.composerAttachments || 0,
      composerUploading: Boolean(next.composerUploading),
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
  let imgLoadHandler = null;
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
        observer.observe(root, {
          childList: true,
          subtree: true,
          characterData: true,
          attributes: true,
          attributeFilter: ['src', 'srcset', 'aria-busy'],
        });
      }
    }

    if (typeof document.addEventListener === 'function') {
      imgLoadHandler = (ev) => {
        if (ev?.target?.tagName === 'IMG') {
          schedulePush();
        }
      };
      document.addEventListener('load', imgLoadHandler, true);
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

  let lastBeforeAttCount = 0;

  globalScope.__p2pcliReaderFocusInput = (clearExisting = true) => {
    const dlg = detectActiveDialog(document);
    if (dlg) {
      return JSON.stringify({ ok: false, reason: 'dialog_open', dialogText: dlg.text });
    }
    const site = detectSite(location.hostname, location.pathname);
    const el = findInputElement(site, document);
    if (!el) return JSON.stringify({ ok: false, reason: 'input_not_found' });
    lastBeforeAttCount = detectComposerAttachmentState(site, document).count;
    try {
      el.focus();
      if (document.activeElement !== el && !el.contains(document.activeElement)) {
        if (typeof el.click === 'function') el.click();
        el.focus();
      }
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
      return JSON.stringify({
        ok: true,
        tag: el.tagName,
        beforeTurns: countUserTurns(site, document),
      });
    } catch (err) {
      return JSON.stringify({ ok: false, reason: String(err) });
    }
  };

  globalScope.__p2pcliReaderPasteImage = async (b64, mimeType, fileName) => {
    const dlg0 = detectActiveDialog(document);
    if (dlg0) {
      return JSON.stringify({ ok: false, status: 'dialog_required', dialogText: dlg0.text });
    }
    const site = detectSite(location.hostname, location.pathname);
    let dt;
    try {
      const bin = atob(String(b64 || ''));
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
      const file = new File([bytes], fileName || 'clipboard.png', { type: mimeType || 'image/png' });
      dt = new DataTransfer();
      dt.items.add(file);
    } catch (err) {
      return JSON.stringify({ ok: false, status: 'error', reason: String(err) });
    }

    const inputEl = findInputElement(site, document);
    const pasteTarget =
      site === 'gemini'
        ? document.querySelector('.text-input-field[xapfileselectordropzone]') ||
          document.querySelector('.text-input-field') ||
          document.querySelector('rich-textarea .ql-editor') ||
          inputEl ||
          document.activeElement ||
          document.body
        : inputEl || document.activeElement || document.body;

    const before = detectComposerAttachmentState(site, document);

    async function pollOutcome(maxWaitMs) {
      const started = Date.now();
      while (Date.now() - started < maxWaitMs) {
        const dlg = detectActiveDialog(document);
        if (dlg) {
          pushNow(false);
          return { kind: 'dialog', dialogText: dlg.text };
        }
        const cur = detectComposerAttachmentState(site, document);
        if (cur.count > before.count || cur.uploading) {
          const uploadStart = Date.now();
          let latest = cur;
          while (latest.uploading && Date.now() - uploadStart < 2400) {
            const dlg2 = detectActiveDialog(document);
            if (dlg2) {
              pushNow(false);
              return { kind: 'dialog', dialogText: dlg2.text };
            }
            await sleepMs(150);
            latest = detectComposerAttachmentState(site, document);
          }
          pushNow(false);
          return {
            kind: 'attached',
            uploading: latest.uploading,
            count: latest.count,
          };
        }
        await sleepMs(150);
      }
      return null;
    }

    try {
      const ev = new ClipboardEvent('paste', {
        clipboardData: dt,
        bubbles: true,
        cancelable: true,
      });
      pasteTarget.dispatchEvent(ev);
    } catch (err) {
      return JSON.stringify({ ok: false, status: 'error', reason: String(err) });
    }

    let outcome = await pollOutcome(1600);
    if (outcome?.kind === 'dialog') {
      return JSON.stringify({ ok: false, status: 'dialog_required', dialogText: outcome.dialogText });
    }
    if (outcome?.kind === 'attached') {
      return JSON.stringify({
        ok: true,
        status: outcome.uploading ? 'uploading' : 'attached',
        count: outcome.count,
      });
    }

    // Drop fallback if synthetic paste wasn't picked up
    const dropTarget =
      document.querySelector('.text-input-field[xapfileselectordropzone], .xap-uploader-dropzone') || pasteTarget;
    if (dropTarget && typeof DragEvent === 'function') {
      try {
        const dragEv = new DragEvent('drop', {
          dataTransfer: dt,
          bubbles: true,
          cancelable: true,
        });
        dropTarget.dispatchEvent(dragEv);
      } catch {}
      outcome = await pollOutcome(1400);
      if (outcome?.kind === 'dialog') {
        return JSON.stringify({ ok: false, status: 'dialog_required', dialogText: outcome.dialogText });
      }
      if (outcome?.kind === 'attached') {
        return JSON.stringify({
          ok: true,
          status: outcome.uploading ? 'uploading' : 'attached',
          count: outcome.count,
        });
      }
    }

    pushNow(false);
    return JSON.stringify({ ok: false, status: 'rejected', reason: 'no_preview_detected' });
  };

  globalScope.__p2pcliReaderClickSend = async (beforeTurns = -1, allowEmpty = false) => {
    const dlg0 = detectActiveDialog(document);
    if (dlg0) {
      pushNow(false);
      return JSON.stringify({
        ok: false,
        clicked: false,
        fallbackEnter: false,
        reason: 'dialog_open',
        dialogText: dlg0.text,
      });
    }
    const site = detectSite(location.hostname, location.pathname);
    const el = findInputElement(site, document);
    const beforeAttCount = detectComposerAttachmentState(site, document).count;
    let kicked = false;
    const startAt = Date.now();

    while (true) {
      const dlg = detectActiveDialog(document);
      if (dlg) {
        pushNow(false);
        return JSON.stringify({
          ok: false,
          clicked: false,
          fallbackEnter: false,
          reason: 'dialog_open',
          dialogText: dlg.text,
        });
      }
      const btn = findSendButton(site, document);
      if (btn) {
        btn.click();
        let confirmed = false;
        const confStart = Date.now();
        while (Date.now() - confStart < 900) {
          const dlg2 = detectActiveDialog(document);
          if (dlg2) {
            pushNow(false);
            return JSON.stringify({
              ok: false,
              clicked: true,
              fallbackEnter: false,
              reason: 'dialog_open',
              dialogText: dlg2.text,
            });
          }
          const curTurns = countUserTurns(site, document);
          const curEl = findInputElement(site, document) || el;
          const emptyNow = !allowEmpty && getInputTextLen(curEl) === 0;
          const attCleared = allowEmpty && beforeAttCount > 0 && detectComposerAttachmentState(site, document).count < beforeAttCount;
          if ((beforeTurns >= 0 && curTurns > beforeTurns) || isGeneratingNow(site, document) || emptyNow || attCleared) {
            confirmed = true;
            break;
          }
          await sleepMs(100);
        }
        pushNow(false);
        return JSON.stringify({ ok: true, clicked: true, confirmed });
      }

      if (!kicked && el && getInputTextLen(el) > 0) {
        kicked = true;
        try {
          el.dispatchEvent(new Event('input', { bubbles: true }));
        } catch {}
      }

      const att = detectComposerAttachmentState(site, document);
      const maxWait = att.uploading ? 5500 : 2200;
      if (Date.now() - startAt >= maxWait) {
        if (att.uploading) {
          pushNow(false);
          return JSON.stringify({
            ok: false,
            clicked: false,
            fallbackEnter: false,
            reason: 'still_uploading',
          });
        }
        return JSON.stringify({
          ok: false,
          clicked: false,
          fallbackEnter: true,
          reason: 'send_btn_not_ready',
        });
      }
      await sleepMs(120);
    }
  };

  globalScope.__p2pcliReaderVerifySend = async (beforeTurns = -1, allowEmpty = false) => {
    const site = detectSite(location.hostname, location.pathname);
    const refAttCount = Math.max(lastBeforeAttCount, detectComposerAttachmentState(site, document).count);
    const startAt = Date.now();
    while (Date.now() - startAt < 700) {
      const dlg = detectActiveDialog(document);
      if (dlg) {
        pushNow(false);
        return JSON.stringify({ ok: false, reason: 'dialog_open', dialogText: dlg.text });
      }
      const curTurns = countUserTurns(site, document);
      const curEl = findInputElement(site, document);
      const emptyNow = !allowEmpty && getInputTextLen(curEl) === 0;
      const attCleared = allowEmpty && refAttCount > 0 && detectComposerAttachmentState(site, document).count < refAttCount;
      if ((beforeTurns >= 0 && curTurns > beforeTurns) || isGeneratingNow(site, document) || emptyNow || attCleared) {
        pushNow(false);
        return JSON.stringify({ ok: true, reason: 'ok' });
      }
      await sleepMs(100);
    }
    pushNow(false);
    return JSON.stringify({ ok: false, reason: 'send_not_confirmed' });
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

  globalScope.__p2pcliReaderPrepareImage = (imgId, maxWidth = 1024) => {
    const liveImg = idToLiveImg.get(imgId);
    if (!liveImg || !liveImg.isConnected) {
      return JSON.stringify({ error: '圖片元素已不在目前頁面中，請先同步或刷新' });
    }
    if (typeof liveImg.complete === 'boolean' && (!liveImg.complete || (liveImg.naturalWidth === 0 && liveImg.naturalHeight === 0))) {
      return JSON.stringify({ error: '圖片仍在載入中，請稍候重試', retryable: true });
    }
    const parsedMaxWidth = Number(maxWidth);
    const isFullReq = parsedMaxWidth === 0;
    const targetMaxDim = isFullReq
      ? 2400
      : Math.max(256, Math.min(2400, Number.isFinite(parsedMaxWidth) && parsedMaxWidth > 0 ? parsedMaxWidth : 1024));
    const quality = isFullReq ? 0.9 : 0.82;
    try {
      const nw = liveImg.naturalWidth || liveImg.width || 0;
      const nh = liveImg.naturalHeight || liveImg.height || 0;
      if (nw > 0 && nh > 0) {
        const maxDim = Math.max(nw, nh);
        const scale = maxDim > targetMaxDim ? targetMaxDim / maxDim : 1;
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(nw * scale));
        canvas.height = Math.max(1, Math.round(nh * scale));
        const ctx = canvas.getContext('2d');
        ctx.drawImage(liveImg, 0, 0, canvas.width, canvas.height);
        const dataUrl = canvas.toDataURL('image/webp', quality);
        if (dataUrl && dataUrl.startsWith('data:image/')) {
          return JSON.stringify({
            dataUrl,
            naturalWidth: nw,
            naturalHeight: nh,
            width: canvas.width,
            height: canvas.height,
            isFullRes: isFullReq || (canvas.width >= nw && canvas.height >= nh),
          });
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
    const vw = Math.max(2, window.innerWidth || 1920);
    const vh = Math.max(2, window.innerHeight || 1080);
    const left = Math.max(0, Math.min(vw - 2, Math.floor(rect.left)));
    const top = Math.max(0, Math.min(vh - 2, Math.floor(rect.top)));
    const right = Math.max(left + 2, Math.min(vw, Math.ceil(rect.right)));
    const bottom = Math.max(top + 2, Math.min(vh, Math.ceil(rect.bottom)));
    const clipX = Math.max(0, left + Math.round(window.scrollX || 0));
    const clipY = Math.max(0, top + Math.round(window.scrollY || 0));
    const clipW = Math.max(2, Math.min(vw, right - left));
    const clipH = Math.max(2, Math.min(vh, bottom - top));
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
    if (imgLoadHandler && typeof document !== 'undefined' && typeof document.removeEventListener === 'function') {
      try {
        document.removeEventListener('load', imgLoadHandler, true);
      } catch {}
      imgLoadHandler = null;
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
    detectActiveDialog,
    detectComposerAttachmentState,
    findSendButton,
    countUserTurns,
    cleanImgAlt,
    createImgPlaceholder,
  };

  if (typeof module !== 'undefined' && module && module.exports) {
    module.exports = globalScope.__p2pcliReaderTestExports;
  }

  if (!globalScope.__P2PCLI_READER_TEST_ONLY__ && typeof document !== 'undefined') {
    startObserver();
  }
})(typeof globalThis !== 'undefined' ? globalThis : window);
