import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  DEFAULT_SCREEN_PREFS,
  clampWheelSpeed,
  loadScreenPrefs,
  migrateScreenPrefs,
  normalizeScreenPrefs,
  saveScreenPrefs,
  transformWheelDelta,
} from "../app/src/lib/screenPrefs.ts";
import {
  MAX_AUTO_RECONNECT_ATTEMPTS,
  computeReconnectDelayMs,
  isTransientDisconnect,
  shouldFreezeLastFrame,
} from "../app/src/lib/screenReconnect.ts";
import {
  buildChordEvents,
  filterPaletteCommands,
  shortcutsForPlatform,
} from "../app/src/lib/screenShortcuts.ts";
import {
  INITIAL_VIEWPORT,
  SpacePanMachine,
  applyPinchZoom,
  clientToRemote,
  computeContentRect,
  computeEdgePanDelta,
  remoteToStage,
} from "../app/src/lib/screenViewport.ts";
import { ScreenImeController } from "../app/src/lib/screenIme.ts";
import {
  canRouteKeyToRemote,
  isPasteChord,
  reconcileModifiersOnKeyDown,
  releaseKeysOnKeyUp,
} from "../app/src/lib/screenKeySync.ts";

function withMockStorage(fn) {
  const store = new Map();
  const prev = globalThis.localStorage;
  globalThis.localStorage = {
    getItem: (k) => (store.has(k) ? store.get(k) : null),
    setItem: (k, v) => { store.set(k, String(v)); },
    removeItem: (k) => { store.delete(k); },
  };
  try {
    fn(store);
  } finally {
    if (prev === undefined) delete globalThis.localStorage;
    else globalThis.localStorage = prev;
  }
}

test("screenPrefs clamps speed, isolates per device, and transforms wheel deltas", () => {
  assert.equal(clampWheelSpeed(0.1), 0.5);
  assert.equal(clampWheelSpeed(9), 3);
  assert.equal(clampWheelSpeed(Number.NaN), 1);
  assert.equal(clampWheelSpeed(1.75), 1.75);

  withMockStorage(() => {
    assert.deepEqual(loadScreenPrefs("dev-a"), DEFAULT_SCREEN_PREFS);
    saveScreenPrefs("dev-a", { naturalScrollInvert: true, wheelSpeed: 2.5, keyProfile: "ide", altShortcuts: true });
    const a = loadScreenPrefs("dev-a");
    const b = loadScreenPrefs("dev-b");
    assert.equal(a.naturalScrollInvert, true);
    assert.equal(a.wheelSpeed, 2.5);
    assert.equal(a.keyProfile, "ide");
    assert.equal(a.altShortcuts, true);
    assert.deepEqual(b, DEFAULT_SCREEN_PREFS);
  });

  assert.deepEqual(normalizeScreenPrefs({ wheelSpeed: 10, keyProfile: "invalid" }), {
    ...DEFAULT_SCREEN_PREFS,
    wheelSpeed: 3,
    keyProfile: "auto",
  });

  assert.deepEqual(transformWheelDelta(10, -40, { naturalScrollInvert: false, wheelSpeed: 1.5 }), { dx: 15, dy: -60 });
  assert.deepEqual(transformWheelDelta(10, -40, { naturalScrollInvert: true, wheelSpeed: 2 }), { dx: -20, dy: 80 });
});

test("screenShortcuts sorts by platform, builds chord fallback, and filters palette", () => {
  const winList = shortcutsForPlatform("windows");
  assert.equal(winList[0].target, "windows");
  const macList = shortcutsForPlatform("macos");
  assert.equal(macList[0].target, "macos");

  const chord = buildChordEvents(["ControlLeft", "ShiftLeft", "Escape"]);
  assert.deepEqual(chord, [
    { k: "key", code: "ControlLeft", down: true },
    { k: "key", code: "ShiftLeft", down: true },
    { k: "key", code: "Escape", down: true },
    { k: "key", code: "Escape", down: false },
    { k: "key", code: "ShiftLeft", down: false },
    { k: "key", code: "ControlLeft", down: false },
  ]);

  const filtered = filterPaletteCommands(
    winList.map((s) => ({ id: s.id, label: s.label, shortcut: s.keys, keywords: s.keywords })),
    "task 进程",
  );
  assert.equal(filtered.length, 1);
  assert.equal(filtered[0].id, "win-ctrl-shift-esc");
});

test("screenViewport computes fit/1:1/pinch rects, round-trips coordinates, and edge pans", () => {
  const stage = { left: 0, top: 44, width: 1280, height: 756 };
  const frame = { width: 3840, height: 2160 };

  // fit 模式居中，不可平移
  const fit = computeContentRect(INITIAL_VIEWPORT, stage, frame, 2);
  assert.equal(fit.scrollable, false);
  assert.equal(Math.round(fit.width), 1280);
  assert.equal(Math.round(fit.height), 720);
  assert.equal(Math.round(fit.top), 18);

  // 坐标往返映射
  const centerRemote = clientToRemote(640, 44 + 378, stage, fit);
  assert.ok(centerRemote && centerRemote.inside);
  assert.ok(Math.abs(centerRemote.x - 0.5) < 1e-6);
  assert.ok(Math.abs(centerRemote.y - 0.5) < 1e-6);
  const back = remoteToStage(0.5, 0.5, fit);
  assert.ok(Math.abs(back.left - 640) < 1e-6);
  assert.ok(Math.abs(back.top - 378) < 1e-6);

  // 1:1 原始像素模式（dpr=2 下 3840×2160 占 1920×1080 CSS 像素，大于视口可平移）
  const native = computeContentRect({ mode: "native", zoom: 1, panX: 9999, panY: -9999 }, stage, frame, 2);
  assert.equal(native.scrollable, true);
  assert.equal(native.width, 1920);
  assert.equal(native.height, 1080);
  assert.equal(native.left, 0); // 右移最大即左缘贴 0
  assert.equal(native.top, 756 - 1080); // 上移最大即底缘贴视口底

  // 以 (960, 378) 为锚点捏合放大 2x，该点对应的远端比例保持不变
  const beforeAnchor = clientToRemote(960, 44 + 378, stage, fit);
  const zoomed = applyPinchZoom(INITIAL_VIEWPORT, stage, frame, 2, 2, 960, 378);
  const zoomedRect = computeContentRect(zoomed, stage, frame, 2);
  const afterAnchor = clientToRemote(960, 44 + 378, stage, zoomedRect);
  assert.ok(zoomed.zoom > 1.9);
  assert.ok(Math.abs(beforeAnchor.x - afterAnchor.x) < 1e-3);
  assert.ok(Math.abs(beforeAnchor.y - afterAnchor.y) < 1e-3);

  // 边缘平移方向：靠近右缘 panX 减小（画布向左移露出右边），靠近上缘 panY 增大
  const edgeRightTop = computeEdgePanDelta(stage.width - 5, 5, stage, 36, 18);
  assert.ok(edgeRightTop.dx < 0);
  assert.ok(edgeRightTop.dy > 0);
  assert.deepEqual(computeEdgePanDelta(500, 300, stage, 36, 18), { dx: 0, dy: 0 });
});

test("SpacePanMachine handles dragging, rapid typing overlap, and modifier chords without delay", () => {
  const m = new SpacePanMachine();

  // 不可平移或带修饰键（如 ⌘+Space）直接透传
  assert.deepEqual(m.onKeyDown("Space", { scrollable: false, repeat: false, hasModifiers: false }), { kind: "pass" });
  assert.deepEqual(m.onKeyDown("Space", { scrollable: true, repeat: false, hasModifiers: true }), { kind: "pass" });

  // 快速打字重叠（+Space → +KeyW → -Space）：不能吞掉空格
  assert.deepEqual(m.onKeyDown("Space", { scrollable: true, repeat: false, hasModifiers: false }), { kind: "consume" });
  assert.deepEqual(m.onKeyDown("KeyW", { scrollable: true, repeat: false, hasModifiers: false }), { kind: "flush_down_then_pass" });
  assert.deepEqual(m.onKeyUp("Space"), { kind: "pass" });

  // 单按 Space 无拖动：抬起时补发一次空格敲击
  assert.deepEqual(m.onKeyDown("Space", { scrollable: true, repeat: false, hasModifiers: false }), { kind: "consume" });
  assert.deepEqual(m.onKeyUp("Space"), { kind: "tap_space" });

  // 按住 Space 拖动：转为平移，抬起不发空格
  assert.deepEqual(m.onKeyDown("Space", { scrollable: true, repeat: false, hasModifiers: false }), { kind: "consume" });
  assert.equal(m.onPointerDragStart(), true);
  assert.equal(m.isPanning, true);
  assert.deepEqual(m.onKeyUp("Space"), { kind: "consume" });
  assert.equal(m.isHolding, false);
});

test("ScreenImeController normalizes Chromium/WebKit commit sequences and cancels cleanly", () => {
  const ime = new ScreenImeController();

  // 1. Chromium: compositionend 先于 insertFromComposition input，不重复发送
  assert.equal(ime.shouldLetImeHandleKeyDown({ key: "Process", code: "KeyN", keyCode: 229, ctrlKey: false, metaKey: false, altKey: false }, true), true);
  assert.equal(ime.onCompositionStart().composing, true);
  assert.equal(ime.onCompositionUpdate("你好").text, "你好");
  const end1 = ime.onCompositionEnd("你好", "你好");
  assert.equal(end1.commit, "你好");
  assert.equal(end1.clearInput, true);
  const trail1 = ime.onInput({ data: "你好", value: "", isComposing: false, inputType: "insertFromComposition" });
  assert.equal(trail1.commit, null);

  // 2. WebKit: input(isComposing=true) 先于 compositionend
  ime.onCompositionStart();
  const wkIn = ime.onInput({ data: "世界", value: "世界", isComposing: true, inputType: "insertCompositionText" });
  assert.equal(wkIn.composing, true);
  assert.equal(wkIn.commit, null);
  const end2 = ime.onCompositionEnd("世界", "世界");
  assert.equal(end2.commit, "世界");

  // 3. 取消组字（Esc）：不误发拼音
  ime.onCompositionStart();
  ime.onCompositionUpdate("niha");
  const cancelled = ime.onCompositionEnd("", "");
  assert.equal(cancelled.composing, false);
  assert.equal(cancelled.commit, null);

  // 4. 中文标点直出（无 compositionstart）
  assert.equal(ime.shouldLetImeHandleKeyDown({ key: "，", code: "Comma", ctrlKey: false, metaKey: false, altKey: false }, true), true);
  const punct = ime.onInput({ data: "，", value: "，", isComposing: false, inputType: "insertText" });
  assert.equal(punct.commit, "，");

  // 5. 关闭开关或带修饰键时不拦截给 IME（包括正在组字期间按 ⌘+V / Ctrl+C）
  assert.equal(ime.shouldLetImeHandleKeyDown({ key: "Process", code: "KeyC", keyCode: 229, ctrlKey: true, metaKey: false, altKey: false }, true), false);
  assert.equal(ime.shouldLetImeHandleKeyDown({ key: "Process", code: "KeyN", keyCode: 229, ctrlKey: false, metaKey: false, altKey: false }, false), false);
  ime.onCompositionStart();
  ime.onCompositionUpdate("\u200b");
  assert.equal(ime.shouldLetImeHandleKeyDown({ key: "Meta", code: "MetaLeft", keyCode: 91, isComposing: true, ctrlKey: false, metaKey: true, altKey: false }, true), false);
  assert.equal(ime.shouldLetImeHandleKeyDown({ key: "v", code: "KeyV", keyCode: 86, isComposing: true, ctrlKey: false, metaKey: true, altKey: false }, true), false);
  assert.equal(ime.onCompositionEnd("\u200b", "\u200b").commit, null);

  // 6. 未组字时，物理修饰键即使带 keyCode=229 也不应被 IME 吞掉
  assert.equal(ime.shouldLetImeHandleKeyDown({ key: "Shift", code: "ShiftLeft", keyCode: 229, ctrlKey: false, metaKey: false, altKey: false }, true), false);

  // 7. 隐藏 input 收到粘贴/拖入时不走 InputEvent::Text 提交，避免截断多行代码
  assert.deepEqual(ime.onInput({ data: "line1 line2", value: "line1 line2", isComposing: false, inputType: "insertFromPaste" }), {
    composing: false,
    text: "",
    commit: null,
    clearInput: true,
  });
});

test("screenKeySync reconciles held/stale modifiers, releases symmetric Cmd+V, and routes shortcuts past toolbar focus", () => {
  // 1. ⌘+Tab 切回窗口后仍按着右 ⌘ 直接按 V：补发 +MetaLeft，松开 MetaRight 时先松 -KeyV 再松 -MetaLeft
  const pressed = new Set();
  const modsDown = reconcileModifiersOnKeyDown(
    pressed,
    { shiftKey: false, ctrlKey: false, altKey: false, metaKey: true },
    "KeyV",
  );
  assert.deepEqual(modsDown, [{ code: "MetaLeft", down: true }]);
  pressed.add("KeyV");
  const released = releaseKeysOnKeyUp(
    pressed,
    { shiftKey: false, ctrlKey: false, altKey: false, metaKey: false },
    "MetaRight",
  );
  assert.deepEqual(released, [
    { code: "KeyV", down: false },
    { code: "MetaLeft", down: false },
  ]);
  assert.equal(pressed.size, 0);

  // 2. 失焦丢掉 keyup 后残留的 MetaLeft，下次普通按键自动松开
  pressed.add("MetaLeft");
  const cleared = reconcileModifiersOnKeyDown(
    pressed,
    { shiftKey: false, ctrlKey: false, altKey: false, metaKey: false },
    "KeyA",
  );
  assert.deepEqual(cleared, [{ code: "MetaLeft", down: false }]);
  assert.equal(pressed.size, 0);

  // 3. 旧端对调 Meta <-> Control 映射下，补发与释放保持对称
  const swap = (c) => ({ MetaLeft: "ControlLeft", MetaRight: "ControlRight", ControlLeft: "MetaLeft", ControlRight: "MetaRight" }[c] ?? c);
  const swapPressed = new Set();
  assert.deepEqual(
    reconcileModifiersOnKeyDown(swapPressed, { shiftKey: false, ctrlKey: false, altKey: false, metaKey: true }, "KeyV", swap),
    [{ code: "ControlLeft", down: true }],
  );
  swapPressed.add("KeyV");
  assert.deepEqual(
    releaseKeysOnKeyUp(swapPressed, { shiftKey: false, ctrlKey: false, altKey: false, metaKey: false }, "MetaRight", swap),
    [
      { code: "KeyV", down: false },
      { code: "ControlLeft", down: false },
    ],
  );

  // 4. Windows AltGr（右 Alt 按住且 ctrlKey+altKey 同时为真）不误补 ControlLeft
  const altGrPressed = new Set(["AltRight"]);
  assert.deepEqual(
    reconcileModifiersOnKeyDown(altGrPressed, { shiftKey: false, ctrlKey: true, altKey: true, metaKey: false, altGraph: true }, "KeyQ"),
    [],
  );

  // 5. 仅真正粘贴组合键触发剪贴板即时轮询，普通字母 v 不触发
  assert.equal(isPasteChord({ code: "KeyV", metaKey: true, ctrlKey: false, altKey: false, shiftKey: false }), true);
  assert.equal(isPasteChord({ code: "KeyV", metaKey: false, ctrlKey: true, altKey: false, shiftKey: true }), true);
  assert.equal(isPasteChord({ code: "KeyV", metaKey: true, ctrlKey: false, altKey: true, shiftKey: true }), true);
  assert.equal(isPasteChord({ code: "Insert", metaKey: false, ctrlKey: false, altKey: false, shiftKey: true }), true);
  assert.equal(isPasteChord({ code: "KeyV", metaKey: false, ctrlKey: false, altKey: false, shiftKey: false }), false);
  assert.equal(isPasteChord({ code: "KeyV", metaKey: false, ctrlKey: false, altKey: false, shiftKey: true }), false);

  // 6. 工具栏按钮或 body 获焦时，无弹窗则把快捷键/输入拉回远控，防止 ⌘+V 无反应或 ⌘+W 误关本地窗口
  assert.equal(
    canRouteKeyToRemote({
      control: true,
      modalOpen: false,
      toolbarPopoverOpen: false,
      isInputFocused: false,
      activeTag: "BUTTON",
      activeEditable: false,
      hasShortcutMod: true,
    }),
    true,
  );
  assert.equal(
    canRouteKeyToRemote({
      control: true,
      modalOpen: false,
      toolbarPopoverOpen: false,
      isInputFocused: false,
      activeTag: "BUTTON",
      activeEditable: false,
      hasShortcutMod: false,
    }),
    false,
  );
  assert.equal(
    canRouteKeyToRemote({
      control: true,
      modalOpen: false,
      toolbarPopoverOpen: false,
      isInputFocused: false,
      activeTag: "BODY",
      activeEditable: false,
      hasShortcutMod: false,
    }),
    true,
  );
  assert.equal(
    canRouteKeyToRemote({
      control: true,
      modalOpen: false,
      toolbarPopoverOpen: true,
      isInputFocused: false,
      activeTag: "BUTTON",
      activeEditable: false,
      hasShortcutMod: true,
    }),
    false,
  );
  assert.equal(
    canRouteKeyToRemote({
      control: true,
      modalOpen: false,
      toolbarPopoverOpen: false,
      isInputFocused: false,
      activeTag: "TEXTAREA",
      activeEditable: true,
      hasShortcutMod: true,
    }),
    false,
  );
});

test("screenPrefs v2 migrates legacy v1 prefs and persists per-device quality, display, viewport and toggles", () => {
  const migrated = migrateScreenPrefs({
    naturalScrollInvert: true,
    wheelSpeed: 2,
    keyProfile: "terminal",
    altShortcuts: true,
    inlineIme: false,
  });
  assert.equal(migrated.version, 2);
  assert.equal(migrated.naturalScrollInvert, true);
  assert.equal(migrated.wheelSpeed, 2);
  assert.equal(migrated.keyProfile, "terminal");
  assert.equal(migrated.altShortcuts, true);
  assert.equal(migrated.inlineIme, false);
  assert.equal(migrated.quality, "balanced");
  assert.equal(migrated.lastDisplay, null);
  assert.equal(migrated.viewportMode, "fit");
  assert.equal(migrated.stillCrispRefresh, true);
  assert.equal(migrated.adaptiveResolution, true);
  assert.equal(migrated.seamlessReconnect, true);

  withMockStorage(() => {
    saveScreenPrefs("dev-1", {
      quality: "sharp",
      lastDisplay: "display-2",
      viewportMode: "native",
      stillCrispRefresh: false,
      adaptiveResolution: true,
      seamlessReconnect: false,
    });
    const a = loadScreenPrefs("dev-1");
    assert.equal(a.quality, "sharp");
    assert.equal(a.lastDisplay, "display-2");
    assert.equal(a.viewportMode, "native");
    assert.equal(a.stillCrispRefresh, false);
    assert.equal(a.adaptiveResolution, true);
    assert.equal(a.seamlessReconnect, false);

    // 无效值兜底回安全默认
    const sanitized = normalizeScreenPrefs({ quality: "4k", viewportMode: "stretch", lastDisplay: "   " });
    assert.equal(sanitized.quality, "balanced");
    assert.equal(sanitized.viewportMode, "fit");
    assert.equal(sanitized.lastDisplay, null);
  });
});

test("screenReconnect classifies transient disconnects, applies monotonic backoff, and checks frame freeze gate", () => {
  assert.equal(isTransientDisconnect(null), false);
  assert.equal(isTransientDisconnect(""), false);
  assert.equal(isTransientDisconnect("denied: 对方没有允许查看画面"), false);
  assert.equal(isTransientDisconnect("permission: 需要授权"), false);
  assert.equal(isTransientDisconnect("relay: 当前连接走中继"), false);
  assert.equal(isTransientDisconnect("capture_zero_frame: 被控端屏幕采集持续 0 帧，自动唤醒并重建一次后仍无画面"), false);
  assert.equal(isTransientDisconnect("被控端屏幕采集持续 0 帧"), false);
  assert.equal(isTransientDisconnect("本机的人点了断开"), false);
  assert.equal(isTransientDisconnect("连接断开了：timed out"), true);
  assert.equal(isTransientDisconnect("和这台设备的连接断开了，重新连上后会自动接着看"), true);

  const screenWinSrc = readFileSync(new URL("../app/src/components/ScreenWindow.tsx", import.meta.url), "utf8");
  assert.match(screenWinSrc, /replace\(\/\^\(relay\|denied\|permission\|capture_zero_frame\):\\s\*\/,\s*""\)/);

  assert.equal(computeReconnectDelayMs(0), 1000);
  assert.equal(computeReconnectDelayMs(1), 2000);
  assert.equal(computeReconnectDelayMs(5), 10000);
  assert.equal(computeReconnectDelayMs(99), 10000);
  assert.equal(MAX_AUTO_RECONNECT_ATTEMPTS, 12);

  assert.equal(shouldFreezeLastFrame(true, true, true), true);
  assert.equal(shouldFreezeLastFrame(false, true, true), false);
  assert.equal(shouldFreezeLastFrame(true, false, true), false);
  assert.equal(shouldFreezeLastFrame(true, true, false), false);
});
