import { createReaderController, ScrollbackLruCache } from '/reader_ui.js';

const PREFS_KEY = 'p2pcli_web_window_prefs_v1';

const DEFAULT_PREFS = {
  qualityPreset: 'balanced',
  format: 'jpeg',
  quality: 82,
  hidpi: false,
  resizeMode: 'emulate',
  antiOcclusion: true,
  autoClipboard: true,
  pinToolbar: false,
  geminiOnly: false,
  autoReaderForAi: true,
  autoLoadReaderImages: true,
  stillCrisp: true,
  weakNetThrottle: true,
  optimisticScroll: true,
  preferredTargetId: null,
};

function resolveQualityPreset(preset) {
  if (preset === 'turbo') return { format: 'jpeg', quality: 48 };
  if (preset === 'eco') return { format: 'jpeg', quality: 60 };
  if (preset === 'lossless') return { format: 'png', quality: 100 };
  return { format: 'jpeg', quality: 82 };
}

function isAiChatUrl(raw) {
  try {
    const u = new URL(String(raw || '').trim());
    if (u.protocol !== 'http:' && u.protocol !== 'https:') return false;
    const h = u.hostname.toLowerCase();
    const p = u.pathname.toLowerCase();
    return (
      h === 'gemini.google.com' ||
      h.endsWith('.gemini.google.com') ||
      h === 'chatgpt.com' ||
      h === 'chat.openai.com' ||
      h === 'claude.ai' ||
      h === 'grok.com' ||
      ((h === 'x.com' || h === 'twitter.com') && p.includes('/grok'))
    );
  } catch {
    return false;
  }
}

function loadPrefs() {
  try {
    const raw = localStorage.getItem(PREFS_KEY);
    if (!raw) return { ...DEFAULT_PREFS };
    const parsed = JSON.parse(raw);
    const merged = { ...DEFAULT_PREFS, ...parsed };
    if (!parsed.qualityPreset && parsed.format === 'png') {
      merged.qualityPreset = 'lossless';
    }
    return merged;
  } catch {
    return { ...DEFAULT_PREFS };
  }
}

function savePrefs(prefsObj) {
  try {
    localStorage.setItem(PREFS_KEY, JSON.stringify(prefsObj));
  } catch {}
}

const prefs = loadPrefs();

const canvas = document.getElementById('viewport');
const ctx = canvas.getContext('2d');
const readerRoot = document.getElementById('reader-root');
const imeSink = document.getElementById('ime-sink');
const topTrigger = document.getElementById('top-trigger');
const modePill = document.getElementById('mode-pill');
const toolbar = document.getElementById('toolbar');
const statusDot = document.getElementById('status-dot');
const targetSelect = document.getElementById('target-select');
const perfBadge = document.getElementById('perf-badge');
const btnModeReader = document.getElementById('btn-mode-reader');
const btnModeScreen = document.getElementById('btn-mode-screen');
const btnReload = document.getElementById('btn-reload');
const btnOpenUrl = document.getElementById('btn-open-url');
const btnNewChat = document.getElementById('btn-new-chat');
const btnSettings = document.getElementById('btn-settings');
const btnPin = document.getElementById('btn-pin');
const urlPopover = document.getElementById('url-popover');
const btnCloseUrl = document.getElementById('btn-close-url');
const urlForm = document.getElementById('url-form');
const urlInput = document.getElementById('url-input');
const btnUrlNew = document.getElementById('btn-url-new');
const chkUrlNewtab = document.getElementById('chk-url-newtab');
const settingsPopover = document.getElementById('settings-popover');
const btnCloseSettings = document.getElementById('btn-close-settings');
const chkAutoReader = document.getElementById('chk-auto-reader');
const chkAutoLoadImages = document.getElementById('chk-auto-load-images');
const chkStillCrisp = document.getElementById('chk-still-crisp');
const chkWeakThrottle = document.getElementById('chk-weak-throttle');
const chkOptimisticScroll = document.getElementById('chk-optimistic-scroll');
const chkAntiOcclusion = document.getElementById('chk-anti-occlusion');
const chkAutoClipboard = document.getElementById('chk-auto-clipboard');
const chkPinToolbar = document.getElementById('chk-pin-toolbar');
const chkGeminiOnly = document.getElementById('chk-gemini-only');
const btnPopCdp = document.getElementById('btn-pop-cdp');
const btnPopWake = document.getElementById('btn-pop-wake');
const btnPopCloseTab = document.getElementById('btn-pop-close-tab');
const overlay = document.getElementById('overlay');
const overlayTitle = document.getElementById('overlay-title');
const overlayDesc = document.getElementById('overlay-desc');
const btnWakeCdp = document.getElementById('btn-wake-cdp');
const btnRetry = document.getElementById('btn-retry');
const btnUseManaged = document.getElementById('btn-use-managed');
const toastEl = document.getElementById('toast');

let ws = null;
let ctrlWs = null;
let currentClientId = null;
let reconnectTimer = null;
let reconnectDelayMs = 800;
let cdpPollTimer = null;
let pingTimer = null;
let toolbarHideTimer = null;
let resizeTimer = null;
let toastTimer = null;

let remoteWidth = Math.max(320, Math.round(window.innerWidth));
let remoteHeight = Math.max(240, Math.round(window.innerHeight));
let drawnRect = { x: 0, y: 0, w: remoteWidth, h: remoteHeight };
let lastTargets = [];
let currentTargetUrl = '';
let activeViewMode = 'screen';
const manualTabMode = new Map();

let lastImePos = {
  x: Math.round(window.innerWidth / 2),
  y: Math.round(window.innerHeight * 0.8),
};
let isComposing = false;
let currentBitmap = null;
let pendingFrame = null;
let decodingFrame = false;
let readerDecodeChain = Promise.resolve();
let imgReqSeq = 1;
let screenPasteSeq = 1;
const pendingScreenPastes = new Set();

const scrollCache = new ScrollbackLruCache(24);
let virtualScrollY = 0;
let scrollPreviewOffsetY = 0;
let wheelAccum = null;
let wheelFlushTimer = null;

const perfStats = {
  rttMs: null,
  pingSentAt: 0,
  screenBytes: 0,
  frames: 0,
  readerWireBytes: 0,
  readerRawBytes: 0,
};

function formatKB(bytes) {
  if (!bytes) return '0 KB';
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function updatePerfBadge() {
  const rttStr = perfStats.rttMs != null ? `${perfStats.rttMs}ms` : '…';
  if (activeViewMode === 'reader') {
    perfBadge.textContent = `⚡ ${rttStr} · ${formatKB(perfStats.readerWireBytes)}`;
  } else {
    perfBadge.textContent = `🖼️ ${rttStr} · ${formatKB(perfStats.screenBytes)}`;
  }
}

function effectiveDpr() {
  if (!prefs.hidpi) return 1;
  return Math.max(2, Math.min(2, window.devicePixelRatio || 2));
}

function viewportConfig(includeViewMode = false) {
  const q = resolveQualityPreset(prefs.qualityPreset);
  const cfg = {
    width: Math.max(320, Math.round(window.innerWidth)),
    height: Math.max(240, Math.round(window.innerHeight)),
    dpr: effectiveDpr(),
    format: q.format,
    quality: q.quality,
    qualityPreset: prefs.qualityPreset,
    resizeMode: prefs.resizeMode,
    antiOcclusion: prefs.antiOcclusion,
    autoClipboard: prefs.autoClipboard,
    stillCrisp: prefs.stillCrisp,
    weakNetThrottle: prefs.weakNetThrottle,
    autoReaderForAi: prefs.autoReaderForAi,
    preferredTargetId: prefs.preferredTargetId,
    frameAck: true,
  };
  if (includeViewMode) {
    cfg.viewMode = activeViewMode;
  }
  return cfg;
}

function showToast(msg, ms = 2200) {
  toastEl.textContent = msg;
  toastEl.classList.remove('hidden');
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    toastEl.classList.add('hidden');
  }, ms);
}

function syncModePillVisibility() {
  const show =
    activeViewMode === 'screen' &&
    overlay.classList.contains('hidden') &&
    !prefs.pinToolbar &&
    !toolbar.classList.contains('is-visible');
  modePill.classList.toggle('hidden', !show);
  modePill.classList.toggle('is-reader', false);
  modePill.textContent = '⚡ 切到极速阅读';
}

function setStatus(state, title, desc, showWakeBtn = false) {
  statusDot.classList.remove('is-ready', 'is-error');
  if (state === 'ready') {
    statusDot.classList.add('is-ready');
    overlay.classList.add('hidden');
    syncModePillVisibility();
    return;
  }
  if (state === 'error' || state === 'needCdp') {
    statusDot.classList.add('is-error');
  }
  if (state !== 'needCdp') btnUseManaged.classList.add('hidden');
  overlayTitle.textContent = title || '连接中…';
  overlayDesc.textContent = desc || '';
  btnWakeCdp.classList.toggle('hidden', !showWakeBtn);
  overlay.classList.remove('hidden');
  syncModePillVisibility();
}

function syncToolbarVisibility(visible) {
  if (prefs.pinToolbar) {
    toolbar.classList.add('is-pinned', 'is-visible');
  } else {
    toolbar.classList.remove('is-pinned');
    toolbar.classList.toggle('is-visible', Boolean(visible));
  }
  syncModePillVisibility();
}

function scheduleHideToolbar() {
  if (toolbarHideTimer) clearTimeout(toolbarHideTimer);
  toolbarHideTimer = setTimeout(() => {
    if (!settingsPopover.classList.contains('hidden') || !urlPopover.classList.contains('hidden')) return;
    if (!prefs.pinToolbar) {
      toolbar.classList.remove('is-visible');
      syncModePillVisibility();
    }
  }, 900);
}

function syncPrefsUi() {
  document.querySelectorAll('.seg-btn[data-pref]').forEach((btn) => {
    const key = btn.dataset.pref;
    const val = btn.dataset.val;
    const active = String(prefs[key]) === val;
    btn.classList.toggle('is-active', active);
  });
  chkAutoReader.checked = Boolean(prefs.autoReaderForAi);
  if (chkAutoLoadImages) {
    chkAutoLoadImages.checked = Boolean(prefs.autoLoadReaderImages);
  }
  chkStillCrisp.checked = Boolean(prefs.stillCrisp);
  chkWeakThrottle.checked = Boolean(prefs.weakNetThrottle);
  chkOptimisticScroll.checked = Boolean(prefs.optimisticScroll);
  chkAntiOcclusion.checked = Boolean(prefs.antiOcclusion);
  chkAutoClipboard.checked = Boolean(prefs.autoClipboard);
  chkPinToolbar.checked = Boolean(prefs.pinToolbar);
  chkGeminiOnly.checked = Boolean(prefs.geminiOnly);
  btnPin.classList.toggle('is-active', Boolean(prefs.pinToolbar));
  btnPin.setAttribute('aria-pressed', prefs.pinToolbar ? 'true' : 'false');
  syncToolbarVisibility(prefs.pinToolbar);
}

function sendWs(obj) {
  if (ws && ws.readyState === WebSocket.OPEN) {
    ws.send(JSON.stringify(obj));
    return true;
  }
  return false;
}

function sendCtrlWs(obj) {
  if (ctrlWs && ctrlWs.readyState === WebSocket.OPEN) {
    ctrlWs.send(JSON.stringify(obj));
    return true;
  }
  return sendWs(obj);
}

const readerCtrl = createReaderController({
  rootEl: readerRoot,
  autoLoadImages: prefs.autoLoadReaderImages,
  onSendText: ({ sendId, text, allowEmpty }) => {
    if (!sendWs({ type: 'readerSend', sendId, text, allowEmpty: Boolean(allowEmpty) })) {
      readerCtrl.handleSendAck({ sendId, ok: false, reason: 'ws_disconnected' });
    }
  },
  onStopGen: () => {
    sendCtrlWs({ type: 'readerStop' });
  },
  onSelectConv: (href) => {
    sendWs({ type: 'readerSelectConv', href });
  },
  onSync: () => {
    sendWs({ type: 'readerSync' });
  },
  onSwitchToScreen: () => {
    toggleViewMode('screen');
  },
  onFetchImage: (imgId, opts = {}) => {
    const reqId = `req-${imgReqSeq++}`;
    const payload = { type: 'readerFetchImage', reqId, imgId };
    if (typeof opts?.maxWidth === 'number') {
      payload.maxWidth = opts.maxWidth;
    }
    sendWs(payload);
  },
  onOpenRemoteUrl: (url) => {
    sendWs({ type: 'openUrl', url, newTab: true });
    showToast('已于远程浏览器新标签页打开连结');
  },
  onPasteImage: ({ pasteId, mimeType, fileName, dataBase64 }) => {
    if (!sendWs({ type: 'pasteImage', pasteId, mimeType, fileName, dataBase64 })) {
      readerCtrl.handlePasteImageResult({ pasteId, ok: false, status: 'error', reason: 'ws_disconnected' });
    }
  },
  onShowToast: (m) => showToast(m),
});

function applyViewModeUi(mode) {
  activeViewMode = mode === 'reader' ? 'reader' : 'screen';
  const isReader = activeViewMode === 'reader';
  readerRoot.classList.toggle('hidden', !isReader);
  canvas.classList.toggle('hidden', isReader);
  btnModeReader.classList.toggle('is-active', isReader);
  btnModeReader.setAttribute('aria-pressed', isReader ? 'true' : 'false');
  btnModeScreen.classList.toggle('is-active', !isReader);
  btnModeScreen.setAttribute('aria-pressed', !isReader ? 'true' : 'false');
  syncModePillVisibility();
  updatePerfBadge();
  if (isReader) {
    readerCtrl.focusInput();
  } else {
    focusImeAt(lastImePos.x, lastImePos.y);
  }
}

function toggleViewMode(forcedMode = null) {
  const next = forcedMode || (activeViewMode === 'reader' ? 'screen' : 'reader');
  if (prefs.preferredTargetId) {
    manualTabMode.set(prefs.preferredTargetId, next);
  }
  if (next === 'reader') {
    readerCtrl.reset();
  } else {
    invalidateScrollCache();
  }
  applyViewModeUi(next);
  sendWs({ type: 'setMode', viewMode: next });
  showToast(next === 'reader' ? '已切至 ⚡ 极速阅读模式（0ms 滚动与打字）' : '已切至 🖼️ 完整画面模式');
}

function formatShortUrlPath(urlStr) {
  try {
    const u = new URL(urlStr);
    const p = (u.pathname + u.search).slice(0, 22);
    return p || '/';
  } catch {
    return '';
  }
}

function updateTargetsDropdown(targets, activeId) {
  if (!Array.isArray(targets)) return;
  lastTargets = targets;
  const visible = prefs.geminiOnly
    ? targets.filter((t) => t.isGemini || t.id === activeId)
    : targets;

  const titleCounts = new Map();
  for (const t of visible) {
    const base = (t.title || t.url || '标签页').slice(0, 32);
    titleCounts.set(base, (titleCounts.get(base) || 0) + 1);
  }
  const seenCounts = new Map();

  targetSelect.innerHTML = '';
  for (const t of visible) {
    const opt = document.createElement('option');
    opt.value = t.id;
    const prefix = t.isGemini ? '✦ ' : '';
    const base = (t.title || t.url || '标签页').slice(0, 32);
    const total = titleCounts.get(base) || 1;
    let label = `${prefix}${base}`;
    if (total > 1) {
      const n = (seenCounts.get(base) || 0) + 1;
      seenCounts.set(base, n);
      label += ` (#${n} · ${formatShortUrlPath(t.url)})`;
    }
    opt.textContent = label;
    if (t.id === activeId) {
      opt.selected = true;
      currentTargetUrl = t.url || '';
      if (t.title) {
        document.title = `${t.title} · P2PCLI`;
      }
    }
    targetSelect.appendChild(opt);
  }
}

function invalidateScrollCache() {
  scrollCache.clear(currentBitmap);
  virtualScrollY = 0;
  scrollPreviewOffsetY = 0;
}

function scrollBucketKey() {
  const bucket = Math.round(virtualScrollY / 60);
  return `${prefs.preferredTargetId || ''}|${currentTargetUrl}|${bucket}`;
}

function drawBitmapFrame(bmp, offsetY = 0) {
  if (!bmp) return;
  const rect = canvas.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return;
  const scale = effectiveDpr();
  const targetW = Math.max(1, Math.round(rect.width * scale));
  const targetH = Math.max(1, Math.round(rect.height * scale));
  if (canvas.width !== targetW || canvas.height !== targetH) {
    canvas.width = targetW;
    canvas.height = targetH;
  }
  const cw = canvas.width;
  const ch = canvas.height;
  ctx.fillStyle = '#0f1117';
  ctx.fillRect(0, 0, cw, ch);
  const bmpRatio = bmp.width / Math.max(1, bmp.height);
  const canvasRatio = cw / Math.max(1, ch);
  let drawW = cw;
  let drawH = ch;
  let drawX = 0;
  let drawY = 0;
  if (Math.abs(bmpRatio - canvasRatio) > 0.01) {
    if (bmpRatio > canvasRatio) {
      drawW = cw;
      drawH = Math.round(cw / bmpRatio);
      drawY = Math.round((ch - drawH) / 2);
    } else {
      drawH = ch;
      drawW = Math.round(ch * bmpRatio);
      drawX = Math.round((cw - drawW) / 2);
    }
  }
  const shiftPx = Math.round(offsetY * scale);
  ctx.drawImage(bmp, drawX, drawY + shiftPx, drawW, drawH);
  drawnRect = {
    x: (drawX / Math.max(1, cw)) * rect.width,
    y: (drawY / Math.max(1, ch)) * rect.height,
    w: (drawW / Math.max(1, cw)) * rect.width,
    h: (drawH / Math.max(1, ch)) * rect.height,
  };
}

async function decodeAndDrawLoop() {
  if (decodingFrame) return;
  decodingFrame = true;
  try {
    while (pendingFrame) {
      const next = pendingFrame;
      pendingFrame = null;
      try {
        const mime = next.format === 2 ? 'image/png' : next.format === 3 ? 'image/webp' : 'image/jpeg';
        const blob = new Blob([next.bytes], { type: mime });
        const bmp = await createImageBitmap(blob);
        scrollPreviewOffsetY = 0;
        drawBitmapFrame(bmp, 0);

        const prev = currentBitmap;
        currentBitmap = bmp;
        if (prefs.optimisticScroll && (next.flags === 2 || next.format === 3 || next.format === 2)) {
          scrollCache.set(scrollBucketKey(), {
            bmp,
            deviceWidth: next.deviceWidth,
            deviceHeight: next.deviceHeight,
          }, currentBitmap);
        }
        if (prev && prev !== bmp && !scrollCache.owns(prev)) {
          try { prev.close(); } catch {}
        }
        if (next.deviceWidth > 0 && next.deviceHeight > 0) {
          remoteWidth = next.deviceWidth;
          remoteHeight = next.deviceHeight;
        }
      } catch {
        // ignore transient corrupt frame
      } finally {
        sendCtrlWs({ type: 'frameAck' });
      }
    }
  } finally {
    decodingFrame = false;
    if (pendingFrame) {
      void decodeAndDrawLoop();
    }
  }
}

async function decodeReaderPacket(flags, bytes) {
  let text;
  if (flags === 1 && typeof DecompressionStream === 'function') {
    const ds = new DecompressionStream('gzip');
    const stream = new Blob([bytes]).stream().pipeThrough(ds);
    text = await new Response(stream).text();
  } else {
    text = new TextDecoder().decode(bytes);
  }
  perfStats.readerRawBytes += text.length;
  updatePerfBadge();
  const msg = JSON.parse(text);
  readerCtrl.handleMessage(msg);
  if (activeViewMode === 'reader') {
    readerCtrl.setConnectionBanner(false);
  }
}

function handleBinaryMessage(arrayBuffer) {
  if (!(arrayBuffer instanceof ArrayBuffer) || arrayBuffer.byteLength < 2) return;
  const view = new DataView(arrayBuffer);
  const pktType = view.getUint8(0);
  if (pktType === 1) {
    if (arrayBuffer.byteLength <= 8) return;
    const format = view.getUint8(1);
    const deviceWidth = view.getUint16(2, false);
    const deviceHeight = view.getUint16(4, false);
    const flags = view.getUint16(6, false);
    const bytes = new Uint8Array(arrayBuffer, 8);
    perfStats.screenBytes += arrayBuffer.byteLength;
    perfStats.frames += 1;
    updatePerfBadge();
    pendingFrame = { format, deviceWidth, deviceHeight, flags, bytes };
    void decodeAndDrawLoop();
    return;
  }
  if (pktType === 2) {
    const flags = view.getUint8(1);
    const bytes = new Uint8Array(arrayBuffer, 2);
    perfStats.readerWireBytes += arrayBuffer.byteLength;
    readerDecodeChain = readerDecodeChain
      .then(() => decodeReaderPacket(flags, bytes))
      .catch(() => {});
  }
}

function stopCdpPolling() {
  if (cdpPollTimer) {
    clearInterval(cdpPollTimer);
    cdpPollTimer = null;
  }
}

function startCdpPolling() {
  stopCdpPolling();
  cdpPollTimer = setInterval(async () => {
    try {
      const res = await fetch('/api/health', { cache: 'no-store' });
      const data = await res.json();
      if (data?.cdpShare?.running && data?.cdpShare?.upstreamConnected) {
        stopCdpPolling();
        btnWakeCdp.disabled = false;
        btnWakeCdp.textContent = '⚡ 一键唤起远程 CDP 连接';
        showToast('远程浏览器已就绪，正在加载画面…');
        sendWs({ type: 'reconnect', ...viewportConfig(true) });
      } else if (data?.relayTrigger?.message) {
        overlayDesc.textContent = data.relayTrigger.message;
      }
    } catch {}
  }, 900);
}

async function triggerWakeCdp() {
  btnWakeCdp.disabled = true;
  btnWakeCdp.textContent = '正在唤起中继…';
  try {
    const res = await fetch('/api/cdp/start', { method: 'POST' });
    const data = await res.json();
    if (data?.started) {
      btnWakeCdp.disabled = false;
      btnWakeCdp.textContent = '⚡ 一键唤起远程 CDP 连接';
      stopCdpPolling();
      sendWs({ type: 'reconnect', ...viewportConfig(true) });
      return;
    }
    overlayTitle.textContent = '等待远程浏览器授权或就绪';
    overlayDesc.textContent = data?.message || '请查看远程浏览器弹窗并点击「允许 / Allow」…';
    startCdpPolling();
  } catch (err) {
    btnWakeCdp.disabled = false;
    btnWakeCdp.textContent = '⚡ 一键唤起远程 CDP 连接';
    overlayDesc.textContent = err?.message || '呼叫唤起介面失败';
  }
}

function closeCtrlWs() {
  if (pingTimer) {
    clearInterval(pingTimer);
    pingTimer = null;
  }
  if (ctrlWs) {
    try { ctrlWs.close(); } catch {}
    ctrlWs = null;
  }
}

function sendPingNow() {
  perfStats.pingSentAt = performance.now();
  sendCtrlWs({ type: 'ping', ts: Date.now() });
}

function connectCtrlWs(clientId) {
  if (!clientId) return;
  closeCtrlWs();
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${proto}//${window.location.host}/ws-ctrl?clientId=${encodeURIComponent(clientId)}`;
  const sock = new WebSocket(url);
  ctrlWs = sock;
  sock.onopen = () => {
    if (ctrlWs !== sock) return;
    sendPingNow();
    pingTimer = setInterval(sendPingNow, 6000);
  };
  sock.onmessage = (event) => {
    try {
      const msg = JSON.parse(event.data);
      if (msg.type === 'pong' && perfStats.pingSentAt > 0) {
        perfStats.rttMs = Math.max(1, Math.round(performance.now() - perfStats.pingSentAt));
        updatePerfBadge();
      }
    } catch {}
  };
  sock.onclose = () => {
    if (ctrlWs === sock) {
      ctrlWs = null;
    }
  };
}

function connectWsClient() {
  if (reconnectTimer) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  stopCdpPolling();
  closeCtrlWs();
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
    ws.close();
  }

  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${proto}//${window.location.host}/ws`;
  if (!(activeViewMode === 'reader' && readerCtrl.hasContent())) {
    setStatus('connecting', '正在连接至 P2PCLI 网页桥接服务…', '正在建立低延迟窗口通道，请稍候。', false);
  }

  const socket = new WebSocket(url);
  socket.binaryType = 'arraybuffer';
  ws = socket;

  socket.onopen = () => {
    reconnectDelayMs = 800;
    const manual = prefs.preferredTargetId ? manualTabMode.get(prefs.preferredTargetId) : null;
    const helloCfg = viewportConfig(false);
    if (manual) helloCfg.viewMode = manual;
    sendWs({ type: 'hello', ...helloCfg });
  };

  socket.onmessage = async (event) => {
    if (event.data instanceof ArrayBuffer) {
      handleBinaryMessage(event.data);
      return;
    }
    let msg;
    try {
      msg = JSON.parse(event.data);
    } catch {
      return;
    }

    switch (msg.type) {
      case 'sessionInit': {
        if (msg.clientId && msg.clientId !== currentClientId) {
          currentClientId = msg.clientId;
          connectCtrlWs(currentClientId);
        }
        break;
      }
      case 'ready': {
        stopCdpPolling();
        if (msg.clientId && (!ctrlWs || msg.clientId !== currentClientId)) {
          currentClientId = msg.clientId;
          connectCtrlWs(currentClientId);
        }
        if (msg.target?.id) {
          prefs.preferredTargetId = msg.target.id;
          savePrefs(prefs);
        }
        if (msg.target?.title) {
          document.title = `${msg.target.title} · P2PCLI`;
        }
        invalidateScrollCache();
        updateTargetsDropdown(msg.targets, msg.target?.id);
        setStatus('ready');
        const mode = msg.config?.viewMode === 'reader' ? 'reader' : 'screen';
        applyViewModeUi(mode);
        readerCtrl.setConnectionBanner(false);
        break;
      }
      case 'modeAck': {
        const mode = msg.viewMode === 'reader' ? 'reader' : 'screen';
        applyViewModeUi(mode);
        break;
      }
      case 'readerImage': {
        readerCtrl.handleImageResult(msg);
        break;
      }
      case 'pasteImageResult': {
        if (pendingScreenPastes.delete(msg.pasteId)) {
          if (msg.ok) {
            showToast('截图已粘贴到远程网页');
          } else if (msg.status === 'dialog_required') {
            showToast('远程网页弹出确认窗口，请在画面中点击允许', 3600);
          } else {
            showToast(msg.reason ? `远程贴图未成功（${msg.reason}）` : '远程贴图未成功，请点击输入框后重试', 3200);
          }
        } else {
          readerCtrl.handlePasteImageResult(msg);
        }
        break;
      }
      case 'readerSendAck': {
        readerCtrl.handleSendAck(msg);
        break;
      }
      case 'needCdp': {
        const canWake = msg.canTriggerRelay !== false;
        const msgText =
          msg?.message ||
          msg?.relayTrigger?.message ||
          '远程电脑上未找到可用的浏览器（需要 Chrome 或 Edge）。';
        // 对方日常 Chrome 已开启远程调试：等对方点「允许」，同时给改用独立浏览器的退路
        const waitingDaily = msg?.status?.backend === 'chrome-daily';
        if (waitingDaily) {
          setStatus('needCdp', '等待对方在 Chrome 上点「允许」', msgText, false);
          startCdpPolling();
        } else {
          setStatus('needCdp', '需要启动或授权远程浏览器 CDP 连接', msgText, canWake);
        }
        btnUseManaged.classList.toggle('hidden', !waitingDaily);
        break;
      }
      case 'targets': {
        updateTargetsDropdown(msg.targets, prefs.preferredTargetId);
        break;
      }
      case 'switchFailed': {
        if (Array.isArray(msg.targets)) {
          updateTargetsDropdown(msg.targets, msg.activeTargetId || prefs.preferredTargetId);
        }
        if (msg.activeTargetId) {
          prefs.preferredTargetId = msg.activeTargetId;
          savePrefs(prefs);
          targetSelect.value = msg.activeTargetId;
        }
        showToast(msg.message || '切换标签页失败', 3400);
        break;
      }
      case 'pageMeta': {
        if (msg.url) currentTargetUrl = msg.url;
        invalidateScrollCache();
        sendWs({ type: 'listTargets' });
        break;
      }
      case 'cursor': {
        canvas.style.cursor = msg.cursor || 'default';
        break;
      }
      case 'clipboard': {
        if (typeof msg.text === 'string' && msg.text.length > 0) {
          try {
            await navigator.clipboard.writeText(msg.text);
            showToast(`已同步到本机剪贴板（${msg.text.length} 字）`, 1800);
          } catch {
            showToast('已选中内容（请在网页右键或再按一次 Ctrl+C 同步）', 2200);
          }
        }
        break;
      }
      case 'targetClosed': {
        showToast('远程标签页已关闭，正在重新连接…');
        prefs.preferredTargetId = null;
        savePrefs(prefs);
        invalidateScrollCache();
        sendWs({ type: 'reconnect', ...viewportConfig(true) });
        break;
      }
      case 'pong': {
        if (perfStats.pingSentAt > 0) {
          perfStats.rttMs = Math.max(1, Math.round(performance.now() - perfStats.pingSentAt));
          updatePerfBadge();
        }
        break;
      }
      case 'error': {
        showToast(msg.message || '远程操作发生错误', 2600);
        break;
      }
      default:
        break;
    }
  };

  socket.onclose = () => {
    if (ws !== socket) return;
    closeCtrlWs();
    if (activeViewMode === 'reader' && readerCtrl.hasContent()) {
      statusDot.classList.remove('is-ready');
      statusDot.classList.add('is-error');
      readerCtrl.setConnectionBanner(
        true,
        `🔄 网络波动自动重连中（${(reconnectDelayMs / 1000).toFixed(1)}s），已加载内容仍可继续阅读与复制`,
      );
    } else {
      setStatus('connecting', '连接已中断，正在自动重连…', `将在 ${(reconnectDelayMs / 1000).toFixed(1)} 秒后重试。`, false);
    }
    reconnectTimer = setTimeout(() => {
      reconnectDelayMs = Math.min(8000, Math.round(reconnectDelayMs * 1.5));
      connectWsClient();
    }, reconnectDelayMs);
  };
}

function mapMousePoint(e) {
  const rect = canvas.getBoundingClientRect();
  const localX = e.clientX - rect.left - drawnRect.x;
  const localY = e.clientY - rect.top - drawnRect.y;
  const dw = Math.max(1, drawnRect.w || rect.width);
  const dh = Math.max(1, drawnRect.h || rect.height);
  const rx = Math.max(0, Math.min(1, localX / dw));
  const ry = Math.max(0, Math.min(1, localY / dh));
  return {
    x: Math.round(rx * remoteWidth),
    y: Math.round(ry * remoteHeight),
  };
}

function cdpButtonName(btn) {
  if (btn === 0) return 'left';
  if (btn === 1) return 'middle';
  if (btn === 2) return 'right';
  return 'none';
}

function eventModifiers(e) {
  return (e.altKey ? 1 : 0) | (e.ctrlKey ? 2 : 0) | (e.metaKey ? 4 : 0) | (e.shiftKey ? 8 : 0);
}

function focusImeAt(clientX, clientY) {
  if (activeViewMode === 'reader') return;
  const maxX = Math.max(8, window.innerWidth - 230);
  const maxY = Math.max(8, window.innerHeight - 36);
  const x = Math.max(8, Math.min(maxX, Math.round(clientX)));
  const y = Math.max(8, Math.min(maxY, Math.round(clientY)));
  lastImePos = { x, y };
  imeSink.style.left = `${x}px`;
  imeSink.style.top = `${y}px`;
  if (document.activeElement !== imeSink) {
    imeSink.focus({ preventScroll: true });
  }
}

function ensureImeFocus() {
  if (activeViewMode === 'reader') return;
  if (!document.hasFocus()) return;
  if (!overlay.classList.contains('hidden')) return;
  if (!settingsPopover.classList.contains('hidden') || !urlPopover.classList.contains('hidden')) return;
  const active = document.activeElement;
  if (active === imeSink || active === targetSelect) return;
  if (active instanceof Element && (active.closest('#settings-popover') || active.closest('#url-popover'))) return;
  focusImeAt(lastImePos.x, lastImePos.y);
}

canvas.addEventListener('mousedown', (e) => {
  e.preventDefault();
  settingsPopover.classList.add('hidden');
  urlPopover.classList.add('hidden');
  invalidateScrollCache();
  focusImeAt(e.clientX, e.clientY);
  const pt = mapMousePoint(e);
  sendCtrlWs({
    type: 'mouse',
    action: 'mousePressed',
    x: pt.x,
    y: pt.y,
    button: cdpButtonName(e.button),
    buttons: e.buttons,
    clickCount: Math.max(1, e.detail || 1),
    modifiers: eventModifiers(e),
  });
});

window.addEventListener('mouseup', (e) => {
  if (e.target !== canvas) return;
  const pt = mapMousePoint(e);
  sendCtrlWs({
    type: 'mouse',
    action: 'mouseReleased',
    x: pt.x,
    y: pt.y,
    button: cdpButtonName(e.button),
    buttons: e.buttons,
    clickCount: Math.max(1, e.detail || 1),
    modifiers: eventModifiers(e),
  });
  if (activeViewMode === 'screen' && settingsPopover.classList.contains('hidden') && urlPopover.classList.contains('hidden') && document.activeElement !== imeSink) {
    focusImeAt(e.clientX, e.clientY);
  }
});

let lastMoveSent = 0;
canvas.addEventListener('mousemove', (e) => {
  if (prefs.weakNetThrottle && e.buttons === 0) return;
  const now = performance.now();
  if (now - lastMoveSent < 24 && e.buttons === 0) return;
  lastMoveSent = now;
  const pt = mapMousePoint(e);
  sendCtrlWs({
    type: 'mouse',
    action: 'mouseMoved',
    x: pt.x,
    y: pt.y,
    button: e.buttons & 1 ? 'left' : e.buttons & 2 ? 'right' : 'none',
    buttons: e.buttons,
    modifiers: eventModifiers(e),
  });
});

function flushWheelAccum() {
  wheelFlushTimer = null;
  if (!wheelAccum) return;
  const ev = wheelAccum;
  wheelAccum = null;
  sendCtrlWs({
    type: 'mouse',
    action: 'mouseWheel',
    x: ev.x,
    y: ev.y,
    deltaX: ev.dx,
    deltaY: ev.dy,
    modifiers: ev.modifiers,
  });
}

canvas.addEventListener('wheel', (e) => {
  e.preventDefault();
  const pt = mapMousePoint(e);
  const mods = eventModifiers(e);
  if (!wheelAccum) {
    wheelAccum = { x: pt.x, y: pt.y, dx: e.deltaX, dy: e.deltaY, modifiers: mods };
  } else {
    wheelAccum.x = pt.x;
    wheelAccum.y = pt.y;
    wheelAccum.dx += e.deltaX;
    wheelAccum.dy += e.deltaY;
    wheelAccum.modifiers = mods;
  }

  if (prefs.optimisticScroll && !e.ctrlKey && !e.altKey && !e.metaKey && currentBitmap) {
    virtualScrollY += e.deltaY;
    const hit = scrollCache.get(scrollBucketKey());
    if (hit && hit.bmp) {
      scrollPreviewOffsetY = 0;
      drawBitmapFrame(hit.bmp, 0);
    } else {
      const maxShift = Math.round(canvas.clientHeight * 0.65);
      scrollPreviewOffsetY = Math.max(-maxShift, Math.min(maxShift, scrollPreviewOffsetY - e.deltaY * 0.75));
      drawBitmapFrame(currentBitmap, scrollPreviewOffsetY);
    }
  }

  if (!wheelFlushTimer) {
    wheelFlushTimer = setTimeout(flushWheelAccum, 35);
  }
}, { passive: false });

canvas.addEventListener('contextmenu', (e) => e.preventDefault());

// IME and keyboard bridge
imeSink.addEventListener('compositionstart', () => {
  isComposing = true;
});

imeSink.addEventListener('compositionend', () => {
  isComposing = false;
  const text = imeSink.value;
  imeSink.value = '';
  if (text && activeViewMode === 'screen') {
    invalidateScrollCache();
    sendCtrlWs({ type: 'insertText', text });
  }
});

imeSink.addEventListener('input', (e) => {
  if (isComposing || e.isComposing || e.inputType === 'insertCompositionText' || e.inputType === 'insertFromPaste') return;
  const text = imeSink.value;
  imeSink.value = '';
  if (text && activeViewMode === 'screen') {
    invalidateScrollCache();
    sendCtrlWs({ type: 'insertText', text });
  }
});

imeSink.addEventListener('blur', () => {
  setTimeout(() => {
    if (!imeSink.value) isComposing = false;
    if (activeViewMode === 'reader') return;
    if (!document.hasFocus()) return;
    if (!overlay.classList.contains('hidden') || !settingsPopover.classList.contains('hidden') || !urlPopover.classList.contains('hidden')) return;
    const active = document.activeElement;
    if (!active || active === document.body || active === document.documentElement || active === canvas) {
      focusImeAt(lastImePos.x, lastImePos.y);
    }
  }, 0);
});

window.addEventListener('focus', () => {
  setTimeout(ensureImeFocus, 0);
});

document.addEventListener('visibilitychange', () => {
  if (document.visibilityState === 'visible') {
    setTimeout(ensureImeFocus, 0);
  }
});

targetSelect.addEventListener('blur', () => {
  setTimeout(ensureImeFocus, 0);
});

imeSink.addEventListener('paste', (e) => {
  if (activeViewMode === 'reader') return;
  e.preventDefault();
  invalidateScrollCache();
  const items = e.clipboardData?.items;
  if (items) {
    for (const item of items) {
      if (item.type && item.type.startsWith('image/')) {
        const file = item.getAsFile();
        if (file) {
          const reader = new FileReader();
          reader.onload = () => {
            const dataUrl = String(reader.result || '');
            const idx = dataUrl.indexOf(',');
            if (idx > 0) {
              const pasteId = `screen-paste-${screenPasteSeq++}`;
              pendingScreenPastes.add(pasteId);
              if (
                sendWs({
                  type: 'pasteImage',
                  pasteId,
                  mimeType: item.type,
                  fileName: file.name || 'clipboard.png',
                  dataBase64: dataUrl.slice(idx + 1),
                })
              ) {
                showToast('正在发送截图至远程…');
              } else {
                pendingScreenPastes.delete(pasteId);
                showToast('连接尚未就绪，无法粘贴截图');
              }
            }
          };
          reader.readAsDataURL(file);
          return;
        }
      }
    }
  }
  const text = e.clipboardData?.getData('text/plain');
  if (text) {
    sendCtrlWs({ type: 'insertText', text });
  }
});

const CONTROL_KEYS = new Set([
  'Enter', 'Backspace', 'Delete', 'Tab', 'Escape',
  'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight',
  'Home', 'End', 'PageUp', 'PageDown',
]);

const MODIFIER_ONLY_KEYS = new Set([
  'Control', 'Shift', 'Alt', 'Meta',
  'CapsLock', 'NumLock', 'ScrollLock',
]);

window.addEventListener('keydown', (e) => {
  if (!overlay.classList.contains('hidden')) return;

  if (e.ctrlKey && e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'f') {
    e.preventDefault();
    toggleViewMode();
    return;
  }

  if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'm') {
    e.preventDefault();
    prefs.pinToolbar = !prefs.pinToolbar;
    savePrefs(prefs);
    syncPrefsUi();
    return;
  }

  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'l') {
    e.preventDefault();
    openUrlPopover();
    return;
  }

  if (activeViewMode === 'reader') {
    return;
  }

  if (e.target instanceof Element && (e.target === targetSelect || e.target.closest('#settings-popover') || e.target.closest('#url-popover') || e.target.closest('#toolbar'))) return;

  // Never intercept bare modifiers or Ctrl+Space so Win 10 IME toggle (Shift / Ctrl+Space / Alt+Shift) works natively
  if (MODIFIER_ONLY_KEYS.has(e.key)) {
    return;
  }
  if (e.ctrlKey && !e.altKey && !e.metaKey && (e.code === 'Space' || e.key === ' ')) {
    return;
  }

  if (document.activeElement !== imeSink) {
    focusImeAt(lastImePos.x, lastImePos.y);
  }

  // Let active IME composition proceed untouched inside #ime-sink
  if (isComposing || e.isComposing || e.keyCode === 229 || e.key === 'Process') {
    return;
  }

  // Let browser fire native paste event so both text and screenshots work seamlessly
  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'v') {
    if (document.activeElement !== imeSink) {
      focusImeAt(window.innerWidth / 2, window.innerHeight * 0.8);
    }
    return;
  }

  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'r') {
    e.preventDefault();
    invalidateScrollCache();
    sendWs({ type: 'reload' });
    return;
  }

  const shouldForward =
    e.ctrlKey ||
    e.altKey ||
    e.metaKey ||
    CONTROL_KEYS.has(e.key) ||
    e.key.length === 1;

  if (!shouldForward) return;

  e.preventDefault();
  invalidateScrollCache();
  sendCtrlWs({
    type: 'key',
    action: 'keyDown',
    key: e.key,
    code: e.code,
    keyCode: e.keyCode,
    ctrlKey: e.ctrlKey,
    shiftKey: e.shiftKey,
    altKey: e.altKey,
    metaKey: e.metaKey,
  });
});

window.addEventListener('keyup', (e) => {
  if (!overlay.classList.contains('hidden')) return;
  if (activeViewMode === 'reader') return;
  if (e.target instanceof Element && (e.target === targetSelect || e.target.closest('#settings-popover') || e.target.closest('#url-popover') || e.target.closest('#toolbar'))) return;
  if (MODIFIER_ONLY_KEYS.has(e.key)) return;
  if (e.ctrlKey && !e.altKey && !e.metaKey && (e.code === 'Space' || e.key === ' ')) return;
  if (isComposing || e.isComposing || e.keyCode === 229 || e.key === 'Process') return;
  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'v') return;

  sendCtrlWs({
    type: 'key',
    action: 'keyUp',
    key: e.key,
    code: e.code,
    keyCode: e.keyCode,
    ctrlKey: e.ctrlKey,
    shiftKey: e.shiftKey,
    altKey: e.altKey,
    metaKey: e.metaKey,
  });
});

// Auto-resize viewport with 180ms debounce
window.addEventListener('resize', () => {
  if (resizeTimer) clearTimeout(resizeTimer);
  resizeTimer = setTimeout(() => {
    invalidateScrollCache();
    const cfg = viewportConfig(false);
    sendWs({
      type: 'resize',
      width: cfg.width,
      height: cfg.height,
      dpr: cfg.dpr,
    });
  }, 180);
});

// Top hover reveal for toolbar
topTrigger.addEventListener('mouseenter', () => {
  if (toolbarHideTimer) clearTimeout(toolbarHideTimer);
  syncToolbarVisibility(true);
});
toolbar.addEventListener('mouseenter', () => {
  if (toolbarHideTimer) clearTimeout(toolbarHideTimer);
  syncToolbarVisibility(true);
});
toolbar.addEventListener('mouseleave', () => {
  scheduleHideToolbar();
});

// Mode switchers & perf badge
btnModeReader.addEventListener('click', () => {
  if (activeViewMode !== 'reader') toggleViewMode('reader');
});
btnModeScreen.addEventListener('click', () => {
  if (activeViewMode !== 'screen') toggleViewMode('screen');
});
modePill.addEventListener('click', () => toggleViewMode());
perfBadge.addEventListener('click', () => {
  const rtt = perfStats.rttMs != null ? `${perfStats.rttMs} ms` : '测速中';
  showToast(
    `延迟 ${rtt} · 极速流量 ${formatKB(perfStats.readerWireBytes)} (原文本 ${formatKB(perfStats.readerRawBytes)}) · 画面流量 ${formatKB(perfStats.screenBytes)} (${perfStats.frames} 帧)`,
    3600,
  );
  sendPingNow();
});

// Toolbar and settings actions
targetSelect.addEventListener('change', () => {
  const id = targetSelect.value;
  if (id) {
    prefs.preferredTargetId = id;
    savePrefs(prefs);
    invalidateScrollCache();
    const targetObj = lastTargets.find((t) => t.id === id);
    const desired =
      manualTabMode.get(id) ??
      (prefs.autoReaderForAi && targetObj && isAiChatUrl(targetObj.url) ? 'reader' : 'screen');
    sendWs({ type: 'switchTarget', targetId: id, viewMode: desired });
    if (activeViewMode === 'screen') {
      focusImeAt(lastImePos.x, lastImePos.y);
    }
  }
});

btnReload.addEventListener('click', () => {
  invalidateScrollCache();
  sendWs({ type: 'reload' });
  ensureImeFocus();
});

function openUrlPopover() {
  settingsPopover.classList.add('hidden');
  urlPopover.classList.remove('hidden');
  const active = lastTargets.find((t) => t.id === prefs.preferredTargetId);
  if (active?.url && !urlInput.value) {
    urlInput.value = active.url;
  }
  setTimeout(() => {
    urlInput.focus();
    urlInput.select();
  }, 0);
}

function closeUrlPopover() {
  urlPopover.classList.add('hidden');
  if (activeViewMode === 'reader') {
    readerCtrl.focusInput();
  } else {
    focusImeAt(lastImePos.x, lastImePos.y);
  }
}

function submitUrl(url, newTab) {
  const cleaned = String(url || '').trim();
  if (!cleaned) {
    showToast('请先输入网址');
    urlInput.focus();
    return;
  }
  invalidateScrollCache();
  sendWs({ type: 'openUrl', url: cleaned, newTab: Boolean(newTab) });
  showToast(newTab ? `正在远程新开窗口前往 ${cleaned}…` : `正在前往 ${cleaned}…`);
  closeUrlPopover();
}

btnOpenUrl.addEventListener('click', () => {
  if (urlPopover.classList.contains('hidden')) {
    openUrlPopover();
  } else {
    closeUrlPopover();
  }
});

btnCloseUrl.addEventListener('click', () => {
  closeUrlPopover();
});

urlForm.addEventListener('submit', (e) => {
  e.preventDefault();
  submitUrl(urlInput.value, false);
});

urlInput.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    e.preventDefault();
    closeUrlPopover();
  } else if (e.key === 'Enter' && (e.ctrlKey || e.shiftKey)) {
    e.preventDefault();
    submitUrl(urlInput.value, true);
  }
});

btnUrlNew.addEventListener('click', () => {
  submitUrl(urlInput.value, true);
});

document.querySelectorAll('.url-chip[data-url]').forEach((chip) => {
  chip.addEventListener('click', () => {
    const url = chip.dataset.url;
    if (url) submitUrl(url, chkUrlNewtab.checked);
  });
});

btnNewChat.addEventListener('click', () => {
  sendWs({ type: 'newChat' });
  showToast('正在远程开启新 Gemini 窗口…');
  ensureImeFocus();
});

btnSettings.addEventListener('click', () => {
  urlPopover.classList.add('hidden');
  settingsPopover.classList.toggle('hidden');
  if (settingsPopover.classList.contains('hidden')) {
    ensureImeFocus();
  }
});

btnCloseSettings.addEventListener('click', () => {
  settingsPopover.classList.add('hidden');
  ensureImeFocus();
});

btnPin.addEventListener('click', () => {
  prefs.pinToolbar = !prefs.pinToolbar;
  savePrefs(prefs);
  syncPrefsUi();
  ensureImeFocus();
});

document.querySelectorAll('.seg-btn[data-pref]').forEach((btn) => {
  btn.addEventListener('click', () => {
    const key = btn.dataset.pref;
    const rawVal = btn.dataset.val;
    prefs[key] = rawVal === 'true' ? true : rawVal === 'false' ? false : rawVal;
    savePrefs(prefs);
    syncPrefsUi();
    invalidateScrollCache();
    sendWs({ type: 'setConfig', ...viewportConfig(false) });
  });
});

chkAutoReader.addEventListener('change', () => {
  prefs.autoReaderForAi = chkAutoReader.checked;
  savePrefs(prefs);
  sendWs({ type: 'setConfig', autoReaderForAi: prefs.autoReaderForAi });
});

chkAutoLoadImages?.addEventListener('change', () => {
  prefs.autoLoadReaderImages = chkAutoLoadImages.checked;
  savePrefs(prefs);
  readerCtrl.setAutoLoadImages(prefs.autoLoadReaderImages);
});

chkStillCrisp.addEventListener('change', () => {
  prefs.stillCrisp = chkStillCrisp.checked;
  savePrefs(prefs);
  sendWs({ type: 'setConfig', stillCrisp: prefs.stillCrisp });
});

chkWeakThrottle.addEventListener('change', () => {
  prefs.weakNetThrottle = chkWeakThrottle.checked;
  savePrefs(prefs);
  sendWs({ type: 'setConfig', weakNetThrottle: prefs.weakNetThrottle });
});

chkOptimisticScroll.addEventListener('change', () => {
  prefs.optimisticScroll = chkOptimisticScroll.checked;
  savePrefs(prefs);
  if (!prefs.optimisticScroll) invalidateScrollCache();
});

chkAntiOcclusion.addEventListener('change', () => {
  prefs.antiOcclusion = chkAntiOcclusion.checked;
  savePrefs(prefs);
  sendWs({ type: 'setConfig', antiOcclusion: prefs.antiOcclusion });
});

chkAutoClipboard.addEventListener('change', () => {
  prefs.autoClipboard = chkAutoClipboard.checked;
  savePrefs(prefs);
  sendWs({ type: 'setConfig', autoClipboard: prefs.autoClipboard });
});

chkPinToolbar.addEventListener('change', () => {
  prefs.pinToolbar = chkPinToolbar.checked;
  savePrefs(prefs);
  syncPrefsUi();
});

chkGeminiOnly.addEventListener('change', () => {
  prefs.geminiOnly = chkGeminiOnly.checked;
  savePrefs(prefs);
  updateTargetsDropdown(lastTargets, prefs.preferredTargetId);
});

btnPopCloseTab.addEventListener('click', () => {
  if (!prefs.preferredTargetId) return;
  settingsPopover.classList.add('hidden');
  sendWs({ type: 'closeTarget', targetId: prefs.preferredTargetId });
  ensureImeFocus();
});

btnPopCdp.addEventListener('click', () => {
  settingsPopover.classList.add('hidden');
  setStatus('needCdp', '正在唤起远程浏览器 CDP 连接…', '若远程弹出授权确认框请点击「允许」。', true);
  void triggerWakeCdp();
});

btnPopWake.addEventListener('click', async () => {
  try {
    const res = await fetch('/api/window/wake', { method: 'POST' });
    const data = await res.json();
    showToast(data?.message || '已触发唤醒远程窗口');
  } catch {
    showToast('唤醒请求失败');
  }
});

btnWakeCdp.addEventListener('click', () => {
  void triggerWakeCdp();
});

btnRetry.addEventListener('click', () => {
  connectWsClient();
});

btnUseManaged.addEventListener('click', async () => {
  btnUseManaged.disabled = true;
  stopCdpPolling();
  overlayTitle.textContent = '正在启动独立浏览器…';
  try {
    const res = await fetch('/api/cdp/use-managed', { method: 'POST' });
    const data = await res.json();
    if (data?.started) {
      btnUseManaged.classList.add('hidden');
      sendWs({ type: 'reconnect', ...viewportConfig(true) });
    } else {
      overlayDesc.textContent = data?.message || '启动独立浏览器失败';
    }
  } catch (err) {
    overlayDesc.textContent = err?.message || '启动独立浏览器失败';
  } finally {
    btnUseManaged.disabled = false;
  }
});

syncPrefsUi();
updatePerfBadge();
connectWsClient();
