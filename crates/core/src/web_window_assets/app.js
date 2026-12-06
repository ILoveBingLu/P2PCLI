const PREFS_KEY = 'p2pcli_web_window_prefs_v1';

const DEFAULT_PREFS = {
  qualityPreset: 'balanced',
  format: 'jpeg',
  quality: 86,
  hidpi: false,
  resizeMode: 'emulate',
  antiOcclusion: true,
  autoClipboard: true,
  pinToolbar: false,
  geminiOnly: false,
  preferredTargetId: null,
};

function resolveQualityPreset(preset) {
  if (preset === 'eco') return { format: 'jpeg', quality: 60 };
  if (preset === 'lossless') return { format: 'png', quality: 100 };
  return { format: 'jpeg', quality: 86 };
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

function savePrefs(prefs) {
  try {
    localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));
  } catch {}
}

const prefs = loadPrefs();

const canvas = document.getElementById('viewport');
const ctx = canvas.getContext('2d');
const imeSink = document.getElementById('ime-sink');
const topTrigger = document.getElementById('top-trigger');
const toolbar = document.getElementById('toolbar');
const statusDot = document.getElementById('status-dot');
const targetSelect = document.getElementById('target-select');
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
const toastEl = document.getElementById('toast');

let ws = null;
let reconnectTimer = null;
let reconnectDelayMs = 800;
let cdpPollTimer = null;
let toolbarHideTimer = null;
let resizeTimer = null;
let toastTimer = null;

let remoteWidth = Math.max(320, Math.round(window.innerWidth));
let remoteHeight = Math.max(240, Math.round(window.innerHeight));
let drawnRect = { x: 0, y: 0, w: remoteWidth, h: remoteHeight };
let lastTargets = [];
let lastImePos = {
  x: Math.round(window.innerWidth / 2),
  y: Math.round(window.innerHeight * 0.8),
};
let isComposing = false;
let currentBitmap = null;
let pendingFrame = null;
let decodingFrame = false;

function effectiveDpr() {
  if (!prefs.hidpi) return 1;
  return Math.max(2, Math.min(2, window.devicePixelRatio || 2));
}

function viewportConfig() {
  const q = resolveQualityPreset(prefs.qualityPreset);
  return {
    width: Math.max(320, Math.round(window.innerWidth)),
    height: Math.max(240, Math.round(window.innerHeight)),
    dpr: effectiveDpr(),
    format: q.format,
    quality: q.quality,
    resizeMode: prefs.resizeMode,
    antiOcclusion: prefs.antiOcclusion,
    autoClipboard: prefs.autoClipboard,
    preferredTargetId: prefs.preferredTargetId,
    frameAck: true,
  };
}

function showToast(msg, ms = 2200) {
  toastEl.textContent = msg;
  toastEl.classList.remove('hidden');
  if (toastTimer) clearTimeout(toastTimer);
  toastTimer = setTimeout(() => {
    toastEl.classList.add('hidden');
  }, ms);
}

function setStatus(state, title, desc, showWakeBtn = false) {
  statusDot.classList.remove('is-ready', 'is-error');
  if (state === 'ready') {
    statusDot.classList.add('is-ready');
    overlay.classList.add('hidden');
    return;
  }
  if (state === 'error' || state === 'needCdp') {
    statusDot.classList.add('is-error');
  }
  overlayTitle.textContent = title || '連線中…';
  overlayDesc.textContent = desc || '';
  btnWakeCdp.classList.toggle('hidden', !showWakeBtn);
  overlay.classList.remove('hidden');
}

function syncToolbarVisibility(visible) {
  if (prefs.pinToolbar) {
    toolbar.classList.add('is-pinned', 'is-visible');
    return;
  }
  toolbar.classList.remove('is-pinned');
  toolbar.classList.toggle('is-visible', Boolean(visible));
}

function scheduleHideToolbar() {
  if (toolbarHideTimer) clearTimeout(toolbarHideTimer);
  toolbarHideTimer = setTimeout(() => {
    if (!settingsPopover.classList.contains('hidden') || !urlPopover.classList.contains('hidden')) return;
    if (!prefs.pinToolbar) toolbar.classList.remove('is-visible');
  }, 900);
}

function syncPrefsUi() {
  document.querySelectorAll('.seg-btn[data-pref]').forEach((btn) => {
    const key = btn.dataset.pref;
    const val = btn.dataset.val;
    const active = String(prefs[key]) === val;
    btn.classList.toggle('is-active', active);
  });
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
    const base = (t.title || t.url || '分頁').slice(0, 32);
    titleCounts.set(base, (titleCounts.get(base) || 0) + 1);
  }
  const seenCounts = new Map();

  targetSelect.innerHTML = '';
  for (const t of visible) {
    const opt = document.createElement('option');
    opt.value = t.id;
    const prefix = t.isGemini ? '✦ ' : '';
    const base = (t.title || t.url || '分頁').slice(0, 32);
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
      if (t.title) {
        document.title = `${t.title} · P2PCLI`;
      }
    }
    targetSelect.appendChild(opt);
  }
}

async function decodeAndDrawLoop() {
  if (decodingFrame) return;
  decodingFrame = true;
  try {
    while (pendingFrame) {
      const next = pendingFrame;
      pendingFrame = null;
      try {
        const mime = next.format === 2 ? 'image/png' : 'image/jpeg';
        const blob = new Blob([next.bytes], { type: mime });
        const bmp = await createImageBitmap(blob);
        const rect = canvas.getBoundingClientRect();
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
        ctx.drawImage(bmp, drawX, drawY, drawW, drawH);
        drawnRect = {
          x: (drawX / Math.max(1, cw)) * rect.width,
          y: (drawY / Math.max(1, ch)) * rect.height,
          w: (drawW / Math.max(1, cw)) * rect.width,
          h: (drawH / Math.max(1, ch)) * rect.height,
        };
        if (currentBitmap) {
          currentBitmap.close();
        }
        currentBitmap = bmp;
        if (next.deviceWidth > 0 && next.deviceHeight > 0) {
          remoteWidth = next.deviceWidth;
          remoteHeight = next.deviceHeight;
        }
      } catch {
        // ignore transient corrupt frame
      } finally {
        sendWs({ type: 'frameAck' });
      }
    }
  } finally {
    decodingFrame = false;
    if (pendingFrame) {
      void decodeAndDrawLoop();
    }
  }
}

function handleBinaryFrame(arrayBuffer) {
  if (!(arrayBuffer instanceof ArrayBuffer) || arrayBuffer.byteLength <= 8) return;
  const view = new DataView(arrayBuffer);
  const frameType = view.getUint8(0);
  if (frameType !== 1) return;
  const format = view.getUint8(1);
  const deviceWidth = view.getUint16(2, false);
  const deviceHeight = view.getUint16(4, false);
  const bytes = new Uint8Array(arrayBuffer, 8);
  pendingFrame = { format, deviceWidth, deviceHeight, bytes };
  void decodeAndDrawLoop();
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
        btnWakeCdp.textContent = '⚡ 一鍵喚起遠端 CDP 連線';
        showToast('遠端瀏覽器已就緒，正在載入畫面…');
        sendWs({ type: 'reconnect', ...viewportConfig() });
      } else if (data?.relayTrigger?.message) {
        overlayDesc.textContent = data.relayTrigger.message;
      }
    } catch {}
  }, 900);
}

async function triggerWakeCdp() {
  btnWakeCdp.disabled = true;
  btnWakeCdp.textContent = '正在喚起中繼…';
  try {
    const res = await fetch('/api/cdp/start', { method: 'POST' });
    const data = await res.json();
    if (data?.started) {
      btnWakeCdp.disabled = false;
      btnWakeCdp.textContent = '⚡ 一鍵喚起遠端 CDP 連線';
      stopCdpPolling();
      sendWs({ type: 'reconnect', ...viewportConfig() });
      return;
    }
    overlayTitle.textContent = '等待遠端瀏覽器授權或就緒';
    overlayDesc.textContent = data?.message || '請查看遠端瀏覽器彈窗並點擊「允許 / Allow」…';
    startCdpPolling();
  } catch (err) {
    btnWakeCdp.disabled = false;
    btnWakeCdp.textContent = '⚡ 一鍵喚起遠端 CDP 連線';
    overlayDesc.textContent = err?.message || '呼叫喚起介面失敗';
  }
}

function connectWsClient() {
  if (reconnectTimer) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  stopCdpPolling();
  if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
    ws.close();
  }

  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const url = `${proto}//${window.location.host}/ws`;
  setStatus('connecting', '正在連線至 P2PCLI 網頁橋接服務…', '正在建立低延遲視窗通道，請稍候。', false);

  const socket = new WebSocket(url);
  socket.binaryType = 'arraybuffer';
  ws = socket;

  socket.onopen = () => {
    reconnectDelayMs = 800;
    sendWs({ type: 'hello', ...viewportConfig() });
  };

  socket.onmessage = async (event) => {
    if (event.data instanceof ArrayBuffer) {
      handleBinaryFrame(event.data);
      return;
    }
    let msg;
    try {
      msg = JSON.parse(event.data);
    } catch {
      return;
    }

    switch (msg.type) {
      case 'ready': {
        stopCdpPolling();
        if (msg.target?.id) {
          prefs.preferredTargetId = msg.target.id;
          savePrefs(prefs);
        }
        if (msg.target?.title) {
          document.title = `${msg.target.title} · P2PCLI`;
        }
        updateTargetsDropdown(msg.targets, msg.target?.id);
        setStatus('ready');
        focusImeAt(window.innerWidth / 2, window.innerHeight * 0.8);
        break;
      }
      case 'needCdp': {
        const canWake = msg.canTriggerRelay !== false;
        const msgText =
          msg?.message ||
          msg?.relayTrigger?.message ||
          '遠端尚未偵測到可用的 CDP 服務（cdp-share 9333 或瀏覽器 9222）。';
        setStatus('needCdp', '需要啟動或授權遠端瀏覽器 CDP 連線', msgText, canWake);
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
        showToast(msg.message || '切換分頁失敗', 3400);
        break;
      }
      case 'pageMeta': {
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
            showToast(`已同步到本機剪貼簿（${msg.text.length} 字）`, 1800);
          } catch {
            showToast('已選取內容（請在網頁右鍵或再按一次 Ctrl+C 同步）', 2200);
          }
        }
        break;
      }
      case 'targetClosed': {
        showToast('遠端分頁已關閉，正在重新連接…');
        prefs.preferredTargetId = null;
        savePrefs(prefs);
        sendWs({ type: 'reconnect', ...viewportConfig() });
        break;
      }
      case 'error': {
        showToast(msg.message || '遠端操作發生錯誤', 2600);
        break;
      }
      default:
        break;
    }
  };

  socket.onclose = () => {
    if (ws !== socket) return;
    setStatus('connecting', '連線已中斷，正在自動重連…', `將在 ${(reconnectDelayMs / 1000).toFixed(1)} 秒後重試。`, false);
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
  focusImeAt(e.clientX, e.clientY);
  const pt = mapMousePoint(e);
  sendWs({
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
  sendWs({
    type: 'mouse',
    action: 'mouseReleased',
    x: pt.x,
    y: pt.y,
    button: cdpButtonName(e.button),
    buttons: e.buttons,
    clickCount: Math.max(1, e.detail || 1),
    modifiers: eventModifiers(e),
  });
  if (settingsPopover.classList.contains('hidden') && urlPopover.classList.contains('hidden') && document.activeElement !== imeSink) {
    focusImeAt(e.clientX, e.clientY);
  }
});

let lastMoveSent = 0;
canvas.addEventListener('mousemove', (e) => {
  const now = performance.now();
  if (now - lastMoveSent < 16 && e.buttons === 0) return;
  lastMoveSent = now;
  const pt = mapMousePoint(e);
  sendWs({
    type: 'mouse',
    action: 'mouseMoved',
    x: pt.x,
    y: pt.y,
    button: e.buttons & 1 ? 'left' : e.buttons & 2 ? 'right' : 'none',
    buttons: e.buttons,
    modifiers: eventModifiers(e),
  });
});

canvas.addEventListener('wheel', (e) => {
  e.preventDefault();
  const pt = mapMousePoint(e);
  sendWs({
    type: 'mouse',
    action: 'mouseWheel',
    x: pt.x,
    y: pt.y,
    deltaX: e.deltaX,
    deltaY: e.deltaY,
    modifiers: eventModifiers(e),
  });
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
  if (text) {
    sendWs({ type: 'insertText', text });
  }
});

imeSink.addEventListener('input', (e) => {
  if (isComposing || e.isComposing || e.inputType === 'insertCompositionText' || e.inputType === 'insertFromPaste') return;
  const text = imeSink.value;
  imeSink.value = '';
  if (text) {
    sendWs({ type: 'insertText', text });
  }
});

imeSink.addEventListener('blur', () => {
  setTimeout(() => {
    if (!imeSink.value) isComposing = false;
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
  e.preventDefault();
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
              sendWs({
                type: 'pasteImage',
                mimeType: item.type,
                fileName: file.name || 'clipboard.png',
                dataBase64: dataUrl.slice(idx + 1),
              });
              showToast('已貼上截圖至遠端網頁');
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
    sendWs({ type: 'insertText', text });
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
  if (e.target instanceof Element && (e.target === targetSelect || e.target.closest('#settings-popover') || e.target.closest('#url-popover') || e.target.closest('#toolbar'))) return;

  // Never intercept bare modifiers or Ctrl+Space so Win 10 IME toggle (Shift / Ctrl+Space / Alt+Shift) works natively
  if (MODIFIER_ONLY_KEYS.has(e.key)) {
    return;
  }
  if (e.ctrlKey && !e.altKey && !e.metaKey && (e.code === 'Space' || e.key === ' ')) {
    return;
  }

  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'l') {
    e.preventDefault();
    openUrlPopover();
    return;
  }

  if (e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'm') {
    e.preventDefault();
    prefs.pinToolbar = !prefs.pinToolbar;
    savePrefs(prefs);
    syncPrefsUi();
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
  sendWs({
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
  if (e.target instanceof Element && (e.target === targetSelect || e.target.closest('#settings-popover') || e.target.closest('#url-popover') || e.target.closest('#toolbar'))) return;
  if (MODIFIER_ONLY_KEYS.has(e.key)) return;
  if (e.ctrlKey && !e.altKey && !e.metaKey && (e.code === 'Space' || e.key === ' ')) return;
  if (isComposing || e.isComposing || e.keyCode === 229 || e.key === 'Process') return;
  if (e.ctrlKey && !e.shiftKey && !e.altKey && !e.metaKey && e.key.toLowerCase() === 'v') return;

  sendWs({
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
    const cfg = viewportConfig();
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

// Toolbar and settings actions
targetSelect.addEventListener('change', () => {
  const id = targetSelect.value;
  if (id) {
    prefs.preferredTargetId = id;
    savePrefs(prefs);
    sendWs({ type: 'switchTarget', targetId: id });
    focusImeAt(lastImePos.x, lastImePos.y);
  }
});

btnReload.addEventListener('click', () => {
  sendWs({ type: 'reload' });
  focusImeAt(lastImePos.x, lastImePos.y);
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
  focusImeAt(lastImePos.x, lastImePos.y);
}

function submitUrl(url, newTab) {
  const cleaned = String(url || '').trim();
  if (!cleaned) {
    showToast('請先輸入網址');
    urlInput.focus();
    return;
  }
  sendWs({ type: 'openUrl', url: cleaned, newTab: Boolean(newTab) });
  showToast(newTab ? `正在遠端新開視窗前往 ${cleaned}…` : `正在前往 ${cleaned}…`);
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
  showToast('正在遠端開啟新 Gemini 視窗…');
  focusImeAt(lastImePos.x, lastImePos.y);
});

btnSettings.addEventListener('click', () => {
  urlPopover.classList.add('hidden');
  settingsPopover.classList.toggle('hidden');
  if (settingsPopover.classList.contains('hidden')) {
    focusImeAt(lastImePos.x, lastImePos.y);
  }
});

btnCloseSettings.addEventListener('click', () => {
  settingsPopover.classList.add('hidden');
  focusImeAt(lastImePos.x, lastImePos.y);
});

btnPin.addEventListener('click', () => {
  prefs.pinToolbar = !prefs.pinToolbar;
  savePrefs(prefs);
  syncPrefsUi();
  focusImeAt(lastImePos.x, lastImePos.y);
});

document.querySelectorAll('.seg-btn[data-pref]').forEach((btn) => {
  btn.addEventListener('click', () => {
    const key = btn.dataset.pref;
    const rawVal = btn.dataset.val;
    prefs[key] = rawVal === 'true' ? true : rawVal === 'false' ? false : rawVal;
    savePrefs(prefs);
    syncPrefsUi();
    sendWs({ type: 'setConfig', ...viewportConfig() });
  });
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
  focusImeAt(lastImePos.x, lastImePos.y);
});

btnPopCdp.addEventListener('click', () => {
  settingsPopover.classList.add('hidden');
  setStatus('needCdp', '正在喚起遠端瀏覽器 CDP 連線…', '若遠端彈出授權確認框請點擊「允許」。', true);
  void triggerWakeCdp();
});

btnPopWake.addEventListener('click', async () => {
  try {
    const res = await fetch('/api/window/wake', { method: 'POST' });
    const data = await res.json();
    showToast(data?.message || '已觸發喚醒遠端視窗');
  } catch {
    showToast('喚醒請求失敗');
  }
});

btnWakeCdp.addEventListener('click', () => {
  void triggerWakeCdp();
});

btnRetry.addEventListener('click', () => {
  connectWsClient();
});

syncPrefsUi();
connectWsClient();
