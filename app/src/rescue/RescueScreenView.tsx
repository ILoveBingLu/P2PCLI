import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Tabs } from "@heroui/react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  buildCursorLook,
  formatBitrateMbps,
  isWideGamutDisplay,
  mapCrossPlatformKeyCode,
  MOUSE_BUTTON_MAP,
  probeHevc444Support,
  probeSupportedCodecs,
  ScreenInputCoalescer,
  videoCodecDisplayName,
  WebCodecsScreenRenderer,
  type CursorLook,
} from "@/lib/screenCodecCore";
import { ScreenImeController } from "@/lib/screenIme";
import { buildChordEvents, shortcutsForPlatform } from "@/lib/screenShortcuts";
import {
  clampPan,
  clientToRemote,
  computeContentRect,
  INITIAL_VIEWPORT,
  remoteToStage,
  SpacePanMachine,
  type Size2D,
  type ViewportState,
} from "@/lib/screenViewport";
import type {
  RescueClient,
  RescueHostMsg,
  RescueQuality,
  RescueScreenStarted,
} from "@/lib/rescueTransport";
import { rt, type RescueLocale } from "./rescueI18n";

export interface RescueScreenSubscriber {
  onControl: (msg: RescueHostMsg) => void;
  onVideoFrame: (frame: { seq: number; tsUs: number; key: boolean; data: Uint8Array }) => void;
}

const localIsMac = typeof navigator !== "undefined" && navigator.userAgent.includes("Mac");

export function RescueScreenView({
  client,
  hostPlatform,
  control,
  locale,
  active,
  registerScreenSink,
}: {
  client: RescueClient;
  hostPlatform: string;
  control: boolean;
  locale: RescueLocale;
  active: boolean;
  registerScreenSink: (sink: RescueScreenSubscriber | null) => void;
}) {
  const wrapRef = useRef<HTMLDivElement>(null);
  const stageRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const imeInputRef = useRef<HTMLInputElement>(null);

  const [started, setStarted] = useState<RescueScreenStarted | null>(null);
  const [displayId, setDisplayId] = useState<string>("");
  const [quality, setQuality] = useState<RescueQuality>("balanced");
  const [phase, setPhase] = useState<"starting" | "live" | "ended" | "unsupported">(() =>
    typeof VideoDecoder === "undefined" ? "unsupported" : "starting",
  );
  const [endMessage, setEndMessage] = useState<string | null>(null);
  const [stats, setStats] = useState<{
    fps: number;
    bitrate: number;
    recvFps: number;
    recvBps: number;
    codec?: string;
  } | null>(null);
  const [noFrame, setNoFrame] = useState(false);
  const [look, setLook] = useState<CursorLook | null>(null);
  const [remoteCursor, setRemoteCursor] = useState<{ x: number; y: number; visible: boolean } | null>(null);
  const [stageSize, setStageSize] = useState<Size2D>({ width: 0, height: 0 });
  const [frameSize, setFrameSize] = useState<Size2D>({ width: 0, height: 0 });
  const [viewport, setViewport] = useState<ViewportState>(INITIAL_VIEWPORT);
  const [shortcutOpen, setShortcutOpen] = useState(false);
  const [textOpen, setTextOpen] = useState(false);
  const [textDraft, setTextDraft] = useState("");
  const [imeText, setImeText] = useState("");
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [restartToken, setRestartToken] = useState(0);

  const startedRef = useRef<RescueScreenStarted | null>(null);
  startedRef.current = started;
  const activeRef = useRef(active);
  activeRef.current = active;
  const effectiveControl = control && !!started?.control;
  const effectiveControlRef = useRef(effectiveControl);
  effectiveControlRef.current = effectiveControl;
  const stageSizeRef = useRef(stageSize);
  stageSizeRef.current = stageSize;
  const frameSizeRef = useRef(frameSize);
  frameSizeRef.current = frameSize;
  const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
  const contentRect = computeContentRect(viewport, stageSize, frameSize, dpr);
  const contentRectRef = useRef(contentRect);
  contentRectRef.current = contentRect;
  const insideRef = useRef(false);
  const lookRef = useRef<CursorLook | null>(null);
  lookRef.current = look;
  const remoteCursorRef = useRef(remoteCursor);
  remoteCursorRef.current = remoteCursor;
  const pressedKeys = useRef(new Set<string>());
  const spacePanRef = useRef(new SpacePanMachine());
  const panDragRef = useRef<{ lastX: number; lastY: number; moved: boolean } | null>(null);
  const imeCtrlRef = useRef(new ScreenImeController());
  const firstFrameRef = useRef(false);
  const recvFramesRef = useRef(0);
  const recvBytesRef = useRef(0);

  const coalescerRef = useRef<ScreenInputCoalescer | null>(null);
  if (!coalescerRef.current) {
    coalescerRef.current = new ScreenInputCoalescer((events) => {
      for (const ev of events) {
        client.sendScreenViewer({ t: "input", ev });
      }
    });
  }

  const rendererRef = useRef<WebCodecsScreenRenderer | null>(null);
  if (!rendererRef.current) {
    rendererRef.current = new WebCodecsScreenRenderer({
      onConfigured: ({ codec, width, height }) => {
        setStats((s) => ({
          fps: s?.fps ?? 0,
          bitrate: s?.bitrate ?? 0,
          recvFps: s?.recvFps ?? 0,
          recvBps: s?.recvBps ?? 0,
          codec,
        }));
        setFrameSize((prev) =>
          prev.width === width && prev.height === height ? prev : { width, height },
        );
      },
      onFrameDrawn: ({ width, height, timestamp }) => {
        firstFrameRef.current = true;
        setNoFrame(false);
        setFrameSize((prev) =>
          prev.width === width && prev.height === height ? prev : { width, height },
        );
        const ackSeq = Math.round(timestamp / 1000);
        if (ackSeq > 0) {
          client.sendScreenViewer({ t: "ack", seq: ackSeq });
        }
      },
      onRequestKeyFrame: () => client.sendScreenViewer({ t: "key_frame" }),
      onError: (msg) => {
        setEndMessage(msg);
        setPhase("ended");
      },
    });
  }

  useEffect(() => {
    rendererRef.current?.setCanvas(canvasRef.current);
  });

  useEffect(() => () => {
    coalescerRef.current?.destroy();
    rendererRef.current?.destroy();
  }, []);

  // 监测舞台容器大小
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const sync = () => {
      if (el.clientWidth > 0 && el.clientHeight > 0) {
        setStageSize({ width: el.clientWidth, height: el.clientHeight });
      }
    };
    sync();
    if (typeof ResizeObserver === "undefined") {
      window.addEventListener("resize", sync);
      return () => window.removeEventListener("resize", sync);
    }
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, [active]);

  // 统计每秒接收帧率/码率与首帧超时提示
  useEffect(() => {
    let last = performance.now();
    let mountedAt = last;
    const timer = window.setInterval(() => {
      const now = performance.now();
      const secs = Math.max(0.1, (now - last) / 1000);
      const recvFps = Math.round(recvFramesRef.current / secs);
      const recvBps = (recvBytesRef.current * 8) / secs;
      recvFramesRef.current = 0;
      recvBytesRef.current = 0;
      last = now;
      setStats((s) => ({
        fps: s?.fps ?? recvFps,
        bitrate: s?.bitrate ?? 0,
        recvFps,
        recvBps,
        codec: s?.codec,
      }));
      if (!firstFrameRef.current && now - mountedAt > 5000) {
        setNoFrame(true);
      }
    }, 1000);
    return () => {
      window.clearInterval(timer);
      mountedAt = 0;
    };
  }, [restartToken]);

  // 全屏状态监听
  useEffect(() => {
    const onFs = () => setIsFullscreen(document.fullscreenElement === wrapRef.current);
    document.addEventListener("fullscreenchange", onFs);
    return () => document.removeEventListener("fullscreenchange", onFs);
  }, []);

  // 注册控制与视频回调，并在挂载时启动远程屏幕流
  useEffect(() => {
    if (typeof VideoDecoder === "undefined") {
      setPhase("unsupported");
      return;
    }
    let alive = true;
    firstFrameRef.current = false;
    setNoFrame(false);
    setEndMessage(null);
    setPhase("starting");

    registerScreenSink({
      onControl: (msg) => {
        if (!alive) return;
        if (msg.t === "screen_started") {
          setStarted(msg.started);
          setDisplayId(msg.started.display);
          setPhase("live");
        } else if (msg.t === "video_config") {
          void rendererRef.current?.configure(msg.config, canvasRef.current);
        } else if (msg.t === "screen_host") {
          const hm = msg.msg;
          if (hm.t === "switched") {
            setDisplayId(hm.display);
          } else if (hm.t === "displays") {
            setStarted((prev) => (prev ? { ...prev, displays: hm.displays } : prev));
          } else if (hm.t === "stats") {
            setStats((s) => ({
              fps: hm.fps,
              bitrate: hm.bitrate,
              recvFps: s?.recvFps ?? hm.fps,
              recvBps: s?.recvBps ?? hm.bitrate,
              codec: s?.codec,
            }));
          } else if (hm.t === "cursor") {
            setRemoteCursor({ x: hm.x, y: hm.y, visible: hm.visible });
          } else if (hm.t === "cursor_shape") {
            setLook(buildCursorLook(hm.shape));
          }
        } else if (msg.t === "screen_ended") {
          rendererRef.current?.reset();
          setEndMessage(msg.message ?? null);
          setPhase("ended");
        }
      },
      onVideoFrame: (frame) => {
        if (!alive) return;
        recvFramesRef.current += 1;
        recvBytesRef.current += frame.data.byteLength;
        rendererRef.current?.decodeFrame(frame.data, frame.seq * 1000, frame.key);
      },
    });

    void (async () => {
      const [codecs, chroma444] = await Promise.all([
        probeSupportedCodecs(),
        probeHevc444Support(),
      ]);
      if (!alive) return;
      client.sendScreenStart({
        control,
        quality,
        codecs,
        color_tags: true,
        wide_gamut: isWideGamutDisplay(),
        chroma444,
        refresh_hz: 60,
        keyboard: localIsMac ? "mac" : "pc",
        translate_keys: true,
        key_profile: "auto",
        lock_sync: true,
        audio: false,
        still_crisp: true,
        adaptive_resolution: true,
      });
    })();

    return () => {
      alive = false;
      registerScreenSink(null);
      rendererRef.current?.reset();
      client.sendScreenStop();
    };
  }, [client, control, registerScreenSink, restartToken]);

  // 指针样式同步
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let css = "default";
    if (panDragRef.current?.moved) css = "grabbing";
    else if (effectiveControl && insideRef.current) {
      if (!remoteCursor || !remoteCursor.visible) css = "none";
      else css = look?.css ?? "default";
    }
    if (canvas.style.cursor !== css) canvas.style.cursor = css;
  }, [effectiveControl, look, remoteCursor]);

  const focusInput = useCallback(() => {
    if (textOpen) return;
    if (effectiveControlRef.current && startedRef.current?.input_v2 && imeInputRef.current) {
      imeInputRef.current.focus({ preventScroll: true });
    } else {
      canvasRef.current?.focus({ preventScroll: true });
    }
  }, [textOpen]);

  const isInputTarget = useCallback((target: EventTarget | null) => {
    if (target === canvasRef.current || target === imeInputRef.current) return true;
    const activeEl = document.activeElement;
    return activeEl === canvasRef.current || activeEl === imeInputRef.current;
  }, []);

  const releaseAll = useCallback(() => {
    pressedKeys.current.clear();
    spacePanRef.current.reset();
    panDragRef.current = null;
    imeCtrlRef.current.reset();
    setImeText("");
    if (imeInputRef.current) imeInputRef.current.value = "";
    if (effectiveControlRef.current) {
      coalescerRef.current?.pushImmediate({ k: "release_all" });
    }
  }, []);

  const posFromEvent = useCallback((e: { clientX: number; clientY: number }) => {
    const stage = stageRef.current;
    const rect = contentRectRef.current;
    if (!stage || rect.width <= 0 || rect.height <= 0) return null;
    return clientToRemote(e.clientX, e.clientY, stage.getBoundingClientRect(), rect);
  }, []);

  const onPointerMove = (e: React.PointerEvent) => {
    if (!activeRef.current) return;
    const drag = panDragRef.current;
    if (drag) {
      const dx = e.clientX - drag.lastX;
      const dy = e.clientY - drag.lastY;
      drag.lastX = e.clientX;
      drag.lastY = e.clientY;
      drag.moved = true;
      setViewport((v) =>
        clampPan(
          { ...v, panX: v.panX + dx, panY: v.panY + dy },
          stageSizeRef.current,
          frameSizeRef.current,
          dpr,
        ),
      );
      return;
    }
    const p = posFromEvent(e);
    if (p) insideRef.current = p.inside;
    if (!effectiveControlRef.current || !p) return;
    coalescerRef.current?.enqueueMove(p.x, p.y);
  };

  const onPointerButton = (e: React.PointerEvent, down: boolean) => {
    if (!activeRef.current) return;
    if (down && e.button === 0 && spacePanRef.current.onPointerDragStart()) {
      panDragRef.current = { lastX: e.clientX, lastY: e.clientY, moved: true };
      (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
      focusInput();
      e.preventDefault();
      return;
    }
    if (!down && panDragRef.current && e.button === 0) {
      panDragRef.current = null;
      e.preventDefault();
      return;
    }
    if (!effectiveControlRef.current) {
      if (down) focusInput();
      return;
    }
    const p = posFromEvent(e);
    if (!p || (down && !p.inside)) return;
    const button = MOUSE_BUTTON_MAP[e.button];
    if (!button) return;
    e.preventDefault();
    if (down) {
      (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
      focusInput();
    }
    coalescerRef.current?.pushImmediate({ k: "button", button, down, x: p.x, y: p.y });
  };

  useEffect(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const onWheel = (e: WheelEvent) => {
      if (!activeRef.current || !effectiveControlRef.current) return;
      const p = posFromEvent(e);
      if (!p) return;
      e.preventDefault();
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? stage.clientHeight : 1;
      coalescerRef.current?.enqueueWheel(e.deltaX * unit, e.deltaY * unit, p.x, p.y);
    };
    stage.addEventListener("wheel", onWheel, { passive: false });
    return () => stage.removeEventListener("wheel", onWheel);
  }, [posFromEvent]);

  // 键盘事件捕获（仅当焦距位于画布或 IME 代理框，且非弹窗编辑状态时发送）
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent, down: boolean) => {
      if (!activeRef.current || textOpen) return;
      if (!e.code || e.code === "Unidentified") return;
      const effectiveProfile = startedRef.current?.translate_keys ? "raw" : "auto";
      const code = mapCrossPlatformKeyCode(e.code, effectiveProfile, localIsMac, hostPlatform);

      if (down) {
        if (!effectiveControlRef.current || !isInputTarget(e.target)) return;
        if (
          e.target instanceof HTMLElement &&
          e.target !== canvasRef.current &&
          e.target !== imeInputRef.current
        ) {
          return;
        }
        const imePassthrough = imeCtrlRef.current.shouldLetImeHandleKeyDown(
          {
            key: e.key,
            code: e.code,
            keyCode: e.keyCode,
            isComposing: e.isComposing,
            ctrlKey: e.ctrlKey,
            metaKey: e.metaKey,
            altKey: e.altKey,
          },
          !!startedRef.current?.input_v2,
        );
        if (imePassthrough) return;
        const sp = spacePanRef.current.onKeyDown(e.code, {
          scrollable: contentRectRef.current.scrollable,
          repeat: e.repeat,
          hasModifiers: e.ctrlKey || e.altKey || e.metaKey,
        });
        if (sp.kind === "consume") {
          e.preventDefault();
          return;
        }
        if (sp.kind === "flush_down_then_pass") {
          pressedKeys.current.add("Space");
          coalescerRef.current?.pushImmediate({ k: "key", code: "Space", down: true });
        }
        pressedKeys.current.add(code);
      } else {
        const sp = spacePanRef.current.onKeyUp(e.code);
        if (sp.kind === "consume") {
          e.preventDefault();
          return;
        }
        if (sp.kind === "tap_space") {
          e.preventDefault();
          if (effectiveControlRef.current && isInputTarget(e.target)) {
            coalescerRef.current?.pushImmediate({ k: "key", code: "Space", down: true });
            coalescerRef.current?.pushImmediate({ k: "key", code: "Space", down: false });
          }
          return;
        }
        if (!pressedKeys.current.delete(code)) return;
      }
      e.preventDefault();
      e.stopPropagation();
      coalescerRef.current?.pushImmediate({ k: "key", code, down });
    };

    const kd = (e: KeyboardEvent) => onKey(e, true);
    const ku = (e: KeyboardEvent) => onKey(e, false);
    window.addEventListener("keydown", kd, true);
    window.addEventListener("keyup", ku, true);
    window.addEventListener("blur", releaseAll);
    return () => {
      window.removeEventListener("keydown", kd, true);
      window.removeEventListener("keyup", ku, true);
      window.removeEventListener("blur", releaseAll);
    };
  }, [active, hostPlatform, isInputTarget, releaseAll, textOpen]);

  const sendChord = (codes: readonly string[]) => {
    if (!effectiveControlRef.current) return;
    if (startedRef.current?.key_config) {
      client.sendScreenViewer({ t: "send_chord", codes: [...codes] });
    } else {
      for (const ev of buildChordEvents(codes)) {
        coalescerRef.current?.pushImmediate(ev);
      }
    }
    setShortcutOpen(false);
    requestAnimationFrame(focusInput);
  };

  const shortcuts = useMemo(() => shortcutsForPlatform(hostPlatform).slice(0, 8), [hostPlatform]);

  const canvasStyle: React.CSSProperties =
    frameSize.width > 0 && stageSize.width > 0
      ? {
          left: `${contentRect.left}px`,
          top: `${contentRect.top}px`,
          width: `${contentRect.width}px`,
          height: `${contentRect.height}px`,
        }
      : { inset: 0, width: "100%", height: "100%", objectFit: "contain" };

  return (
    <div ref={wrapRef} className="rescue-screen-root" style={{ display: active ? "flex" : "none" }}>
      <div className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-surface/80 px-3 py-1.5 text-xs">
        {started && started.displays.length > 1 && (
          <label className="flex items-center gap-1">
            <span>{rt("屏幕：", locale)}</span>
            <select
              className="rounded-md border border-border bg-muted-surface px-2 py-1 text-xs"
              value={displayId}
              onChange={(e) => {
                const next = e.target.value;
                setDisplayId(next);
                client.sendScreenViewer({ t: "switch", display: next });
              }}
            >
              {started.displays.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name} ({d.width}×{d.height})
                </option>
              ))}
            </select>
          </label>
        )}

        <Tabs
          selectedKey={quality}
          onSelectionChange={(key) => {
            const q = key as RescueQuality;
            setQuality(q);
            client.sendScreenViewer({ t: "set_quality", quality: q });
          }}
        >
          <Tabs.ListContainer>
            <Tabs.List aria-label={rt("画质", locale)}>
              {(
                [
                  ["balanced", rt("均衡", locale)],
                  ["sharp", rt("清晰", locale)],
                  ["smooth", rt("流畅", locale)],
                ] as const
              ).map(([q, label]) => (
                <Tabs.Tab key={q} id={q}>
                  {label}
                  <Tabs.Indicator />
                </Tabs.Tab>
              ))}
            </Tabs.List>
          </Tabs.ListContainer>
        </Tabs>

        <Button
          variant={viewport.mode === "native" ? "secondary" : "outline"}
          size="xs"
          onClick={() =>
            setViewport((v) =>
              v.mode === "native"
                ? INITIAL_VIEWPORT
                : clampPan(
                    { mode: "native", zoom: 1, panX: 0, panY: 0 },
                    stageSizeRef.current,
                    frameSizeRef.current,
                    dpr,
                  ),
            )
          }
        >
          {viewport.mode === "native" ? rt("适应", locale) : rt("原始像素 1:1", locale)}
        </Button>

        {effectiveControl && (
          <>
            <div className="relative">
              <Button variant={shortcutOpen ? "secondary" : "outline"} size="xs" onClick={() => setShortcutOpen((v) => !v)}>
                {rt("快捷指令", locale)}
              </Button>
              {shortcutOpen && (
                <div className="absolute top-full right-0 z-30 mt-1.5 flex w-60 flex-col gap-1 rounded-xl border border-border bg-overlay p-1.5 shadow-2xl">
                  {shortcuts.map((sc) => (
                    <Button key={sc.id} variant="ghost" size="xs" className="w-full justify-between" onClick={() => sendChord(sc.codes)}>
                      <span>{sc.label}</span>
                      <span className="text-muted-foreground">{sc.keys}</span>
                    </Button>
                  ))}
                </div>
              )}
            </div>

            <Button variant={textOpen ? "secondary" : "outline"} size="xs" onClick={() => setTextOpen((v) => !v)}>
              {rt("发送文字", locale)}
            </Button>
          </>
        )}

        <Button
          variant="outline"
          size="xs"
          onClick={() => {
            if (document.fullscreenElement === wrapRef.current) {
              void document.exitFullscreen?.();
            } else {
              void wrapRef.current?.requestFullscreen?.();
            }
          }}
        >
          {isFullscreen ? rt("退出全屏", locale) : rt("全屏", locale)}
        </Button>

        <div className="ml-auto flex items-center gap-2 text-muted-foreground">
          {!effectiveControl && started && <Badge variant="warning">{rt("对方当前只允许观看画面", locale)}</Badge>}
          {stats && phase === "live" && (
            <span>
              {stats.codec ? `${videoCodecDisplayName(stats.codec)} · ` : ""}
              {frameSize.width > 0 ? `${frameSize.width}×${frameSize.height} · ` : ""}
              {rt("{{fps}} fps", locale, { fps: stats.recvFps })} · {formatBitrateMbps(stats.recvBps)}
            </span>
          )}
        </div>
      </div>

      {textOpen && effectiveControl && (
        <div className="flex items-center gap-2 border-b border-border bg-surface px-3 py-2">
          <Input
            variant="secondary"
            type="text"
            autoFocus
            value={textDraft}
            placeholder={rt("在这里输入要发送到对方电脑的文本（回车发送）", locale)}
            onChange={(e) => setTextDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && textDraft.trim()) {
                e.preventDefault();
                client.sendScreenViewer({ t: "input", ev: { k: "text", text: textDraft } });
                setTextDraft("");
                setTextOpen(false);
                requestAnimationFrame(focusInput);
              } else if (e.key === "Escape") {
                setTextOpen(false);
                requestAnimationFrame(focusInput);
              }
            }}
          />
          <Button
            size="sm"
            disabled={!textDraft}
            onClick={() => {
              if (!textDraft) return;
              client.sendScreenViewer({ t: "input", ev: { k: "text", text: textDraft } });
              setTextDraft("");
              setTextOpen(false);
              requestAnimationFrame(focusInput);
            }}
          >
            {rt("发送", locale)}
          </Button>
        </div>
      )}

      <div
        ref={stageRef}
        className="rescue-stage"
        onMouseDown={(e) => {
          if (e.button === 2) {
            e.preventDefault();
            window.getSelection()?.removeAllRanges();
          }
        }}
        onContextMenu={(e) => {
          e.preventDefault();
          window.getSelection()?.removeAllRanges();
        }}
      >
        <input
          ref={imeInputRef}
          className="rescue-ime-proxy"
          type="text"
          autoComplete="off"
          autoCorrect="off"
          autoCapitalize="off"
          spellCheck={false}
          onCompositionStart={(e) => {
            setImeText(imeCtrlRef.current.onCompositionStart(e.data).text);
          }}
          onCompositionUpdate={(e) => {
            setImeText(imeCtrlRef.current.onCompositionUpdate(e.data).text);
          }}
          onCompositionEnd={(e) => {
            const res = imeCtrlRef.current.onCompositionEnd(
              e.data,
              imeInputRef.current?.value ?? "",
            );
            setImeText(res.text);
            if (res.clearInput && imeInputRef.current) imeInputRef.current.value = "";
            if (res.commit && effectiveControlRef.current && startedRef.current?.input_v2) {
              coalescerRef.current?.pushImmediate({ k: "text", text: res.commit });
            }
          }}
          onInput={(e) => {
            const ne = e.nativeEvent as InputEvent;
            const res = imeCtrlRef.current.onInput({
              data: ne.data ?? null,
              value: e.currentTarget.value,
              isComposing: ne.isComposing,
              inputType: ne.inputType,
            });
            setImeText(res.composing ? res.text : "");
            if (res.clearInput && imeInputRef.current) imeInputRef.current.value = "";
            if (res.commit && effectiveControlRef.current && startedRef.current?.input_v2) {
              coalescerRef.current?.pushImmediate({ k: "text", text: res.commit });
            }
          }}
        />

        <canvas
          ref={canvasRef}
          className="rescue-canvas"
          tabIndex={0}
          style={canvasStyle}
          onPointerMove={onPointerMove}
          onMouseDown={(e) => {
            if (e.button === 2) {
              e.preventDefault();
              window.getSelection()?.removeAllRanges();
            }
          }}
          onPointerDown={(e) => onPointerButton(e, true)}
          onPointerUp={(e) => onPointerButton(e, false)}
          onPointerLeave={() => {
            insideRef.current = false;
          }}
          onContextMenu={(e) => {
            e.preventDefault();
            window.getSelection()?.removeAllRanges();
          }}
        />

        {phase === "live" && !effectiveControl && look && remoteCursor?.visible && frameSize.width > 0 && (() => {
          const pt = remoteToStage(remoteCursor.x, remoteCursor.y, contentRect);
          return (
            <img
              className="rescue-remote-cursor"
              src={look.url}
              alt=""
              width={look.width}
              height={look.height}
              style={{ left: pt.left - look.hotX, top: pt.top - look.hotY }}
            />
          );
        })()}

        {phase === "live" && imeText && <div className="rescue-ime-pill">{imeText}</div>}

        {phase === "live" && noFrame && (
          <div className="rescue-overlay" style={{ background: "rgba(5, 6, 8, 0.55)" }}>
            <p className="max-w-[420px] text-[13px]">
              {rt("暂无画面（对方显示器可能处于休眠或锁屏中，尝试点击或按键唤醒）", locale)}
            </p>
          </div>
        )}

        {phase === "starting" && (
          <div className="rescue-overlay">
            <p>{rt("正在请求开启远程屏幕…", locale)}</p>
          </div>
        )}

        {phase === "unsupported" && (
          <div className="rescue-overlay">
            <p className="max-w-[460px] leading-relaxed">
              {rt(
                "当前浏览器不支持 WebCodecs VideoDecoder，无法解码视频画面，但你仍可使用「虚拟终端」标签页进行命令行救火。",
                locale,
              )}
            </p>
          </div>
        )}

        {phase === "ended" && (
          <div className="rescue-overlay">
            <p>{endMessage || rt("画面已结束", locale)}</p>
            <Button onClick={() => setRestartToken((n) => n + 1)}>{rt("重新连接画面", locale)}</Button>
          </div>
        )}
      </div>
    </div>
  );
}
