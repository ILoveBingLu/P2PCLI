// 一个远程终端标签页：xterm.js 画面，字节经 Rust 端走 iroh 连接
import { useEffect, useRef, type MouseEvent } from "react";
import { ClipboardPaste, Copy, TextSelect } from "lucide-react";
import { Channel, invoke } from "@tauri-apps/api/core";
import { Terminal } from "@xterm/xterm";
import { findLocalUrls, findPathLinks, type FoundUrl, type TerminalPathLink } from "./terminalLinks";
import { Unicode11Addon } from "@xterm/addon-unicode11";
import { WebglAddon } from "@xterm/addon-webgl";
import "@xterm/xterm/css/xterm.css";
import type { TermStatus, OpenedTerminal } from "./api";
import { useContextMenu } from "./components/ContextMenu";
import { toast } from "./components/ui/toast";
import { terminalResizeFrame } from "./lib/terminalResizeFrame";
import { emptyShellPrompt, isRightPromptOnly, isTerminalProtocolReply, promptGuard } from "./lib/launcherPrompt";
import { readClipboardText, writeClipboardText } from "./lib/clipboard";
import { t } from "@/i18n";
import { currentTheme, onThemeChange, type AppTheme } from "@/lib/theme";

const isMac = navigator.platform.toLowerCase().includes("mac");

/**
 * 按容器实际宽高算行列，铺满不留边。xterm 6 的滚动条是浮在内容上的，
 * 官方 FitAddon 还按老办法给它扣掉 14px，右边会空出一条，所以自己算。
 * 读字符尺寸用的是 xterm 内部接口，FitAddon 也是这么读的；xterm 版本锁死，升级时要重看。
 */
function fitTerminal(term: Terminal, el: HTMLElement, beforeResize?: () => void) {
  const core = (term as unknown as {
    _core: { _renderService: { dimensions: { css: { cell: { width: number; height: number } } } } };
  })._core;
  const cell = core._renderService.dimensions.css.cell;
  if (!cell.width || !cell.height || el.clientWidth === 0 || el.clientHeight === 0) return;
  const cols = Math.max(2, Math.floor(el.clientWidth / cell.width));
  const rows = Math.max(1, Math.floor(el.clientHeight / cell.height));
  if (cols === term.cols && rows === term.rows) return;
  beforeResize?.();
  // resize 自己会使渲染缓存失效，不要提前清空仍在显示的画布。
  term.resize(cols, rows);
}

/** 16 色和滚动条各主题通用，底色、字色、光标、选区跟着主题走 */
const ansi = {
  // 悬浮滚动条：半透明，不滚的时候自己淡出
  scrollbarSliderBackground: "#ffffff1f",
  scrollbarSliderHoverBackground: "#ffffff38",
  scrollbarSliderActiveBackground: "#ffffff52",
  black: "#1b1f2a",
  red: "#f87171",
  green: "#34d399",
  yellow: "#fbbf24",
  blue: "#60a5fa",
  magenta: "#c084fc",
  cyan: "#22d3ee",
  white: "#d1d5db",
  brightBlack: "#4b5563",
  brightRed: "#fca5a5",
  brightGreen: "#6ee7b7",
  brightYellow: "#fde68a",
  brightBlue: "#93c5fd",
  brightMagenta: "#d8b4fe",
  brightCyan: "#67e8f9",
  brightWhite: "#f9fafb",
};

const terminalTheme = (theme: AppTheme) => ({ ...ansi, ...theme.terminal });

/** 终端对外的操作：底部输入框靠它把整段文字发给终端里的 AI */
export interface TerminalHandle {
  /** 当成粘贴发过去：对面程序开了整段粘贴就整段发，多行不会被当成几次回车 */
  paste: (text: string) => void;
  /** 按一下回车 */
  enter: () => void;
  /** 原样发几个按键，比如 Shift+Tab 是 \x1b[Z */
  keys: (data: string) => void;
  /** 最近几次按键到屏幕回显的时间（毫秒，取中位数）；还没测到是 null */
  echoLatency: () => number | null;
  focus: () => void;
  canLaunch: () => boolean;
}

interface Props {
  connId: number;
  sessionId?: string;
  /** 键盘在这个终端上（当前标签） */
  active: boolean;
  /** 显示出来；分屏时别的块里的终端也显示，只是键盘不在它上面。不给就跟着 active */
  visible?: boolean;
  onStatus: (s: TermStatus) => void;
  onReady: (termId: number, sessionId: string) => void;
  onHandle?: (handle: TerminalHandle | null) => void;
  onPromptReady?: (ready: boolean) => void;
  /** 终端里的文件路径被 ⌘/Ctrl+点击 */
  onOpenPath?: (link: TerminalPathLink) => void;
  /** 终端里的本机网址（http://localhost:5173/）被 ⌘/Ctrl+点击：对方电脑上的端口，要转发过来再打开 */
  onOpenUrl?: (url: FoundUrl) => void;
  /** 对面的会话在 tmux 里（macOS、Linux）：滚轮交给它翻历史。Windows 的 psmux 没验证过，还是 xterm 自己的做法。
   *  对面用控制模式接会话时（输出开头带 CONTROL_OSC），历史在本机，这一套不用 */
  tmuxWheel?: boolean;
}

/** 被控端用 tmux 控制模式接会话时，输出开头带的私有 OSC（core 的 tmux_control::CONTROL_MARK）：
 *  之后的输出是程序的原始输出，历史攒在本机，滚轮、鼠标模式都照普通终端处理 */
const CONTROL_OSC = 7737;

/** tmux 开了 mouse 会要本机进这几种鼠标模式，见下面的说明 */
const MOUSE_MODES = new Set([9, 1000, 1001, 1002, 1003, 1005, 1006, 1015, 1016]);
/** 滚轮一格是 3 行，和被控端 sessions.rs 的 WHEEL_BINDINGS 对上 */
const WHEEL_LINES = 3;
/** 中键按下再松开：对面在复制模式就退出，不在就什么都不做 */
const LEAVE_COPY_MODE = "\x1b[<1;1;1M\x1b[<1;1;1m";

export function TerminalView({ connId, sessionId, active, visible = active, onStatus, onReady, onHandle, onPromptReady, onOpenPath, onOpenUrl, tmuxWheel = false }: Props) {
  const box = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const resizeFrameRef = useRef<ReturnType<typeof terminalResizeFrame> | null>(null);
  const inputReady = useRef(false);
  const menu = useContextMenu();
  const cb = useRef({ onStatus, onReady, onHandle, onPromptReady, onOpenPath, onOpenUrl });
  cb.current = { onStatus, onReady, onHandle, onPromptReady, onOpenPath, onOpenUrl };

  const openContextMenu = (e: MouseEvent<HTMLDivElement>) => {
    // 在捕获阶段拦截，避免 xterm 的隐藏输入框弹出 WebView 原生菜单。
    e.preventDefault();
    e.stopPropagation();
    const term = termRef.current;
    if (!term) return;
    // 菜单获取焦点前保存选区，复制不受菜单打开后的焦点变化影响。
    const selected = term.getSelection();
    const focus = () => { if (termRef.current === term) term.focus(); };
    menu.open(e, [
      {
        id: "copy", label: t("复制"), icon: <Copy className="size-4" />, disabled: !selected,
        onAction: () => {
          void writeClipboardText(selected)
            .catch((error) => toast.error(t("复制失败：{{error}}", { error: String(error) })))
            .finally(focus);
        },
      },
      {
        id: "paste", label: t("粘贴"), icon: <ClipboardPaste className="size-4" />, disabled: !inputReady.current,
        onAction: () => {
          void readClipboardText().then((text) => {
            if (termRef.current === term && inputReady.current) term.paste(text);
          }).catch((error) => toast.error(t("粘贴失败：{{error}}", { error: String(error) }))).finally(focus);
        },
      },
      {
        id: "select-all", label: t("全选"), icon: <TextSelect className="size-4" />, separated: true,
        onAction: () => { term.selectAll(); focus(); },
      },
    ]);
  };

  useEffect(() => {
    if (!active) menu.close();
  }, [active, menu.close]);

  useEffect(() => {
    const el = box.current!;
    const term = new Terminal({
      fontFamily: '"SF Mono", Menlo, Monaco, "Cascadia Mono", Consolas, "PingFang SC", "Microsoft YaHei UI", monospace',
      fontSize: 13,
      lineHeight: 1.15,
      cursorBlink: true,
      scrollback: 10000,
      allowProposedApi: true,
      macOptionIsMeta: true,
      theme: terminalTheme(currentTheme()),
    });
    term.loadAddon(new Unicode11Addon());
    term.unicode.activeVersion = "11";
    term.open(el);
    try {
      // 保留上一帧，只有改尺寸时才复制，用于遮住远端重绘的中间画面。
      const gl = new WebglAddon(true);
      gl.onContextLoss(() => gl.dispose());
      term.loadAddon(gl);
    } catch {
      // 没有 WebGL 就用默认渲染
    }
    termRef.current = term;
    const stopTheme = onThemeChange((theme) => { term.options.theme = terminalTheme(theme); });
    window.__ptTest?.terms.push(term);
    // 编译报错、AI 输出里的 src/main.rs:42:5 这类路径：⌘/Ctrl+点击在编辑器里打开（和 VS Code 一样，普通点击照常选文字）
    const links = term.registerLinkProvider({
      provideLinks(row, callback) {
        if (!cb.current.onOpenPath && !cb.current.onOpenUrl) return callback(undefined);
        const line = term.buffer.active.getLine(row - 1);
        if (!line) return callback(undefined);
        // 中文这类宽字符占两格：记下每个字符在第几格
        let text = "";
        const cells: number[] = [];
        for (let x = 0; x < line.length; x++) {
          const cell = line.getCell(x);
          if (!cell || cell.getWidth() === 0) continue;
          const chars = cell.getChars() || " ";
          for (let i = 0; i < chars.length; i++) cells.push(x + 1);
          text += chars;
        }
        const range = (start: number, end: number) => ({ start: { x: cells[start], y: row }, end: { x: cells[end - 1], y: row } });
        const leave = () => { el.title = ""; };
        // 网址优先：网址里的一段路径不再单独算文件
        const urls = cb.current.onOpenUrl ? findLocalUrls(text) : [];
        const urlLinks = urls.map((url) => ({
          range: range(url.start, url.end),
          text: text.slice(url.start, url.end),
          decorations: { pointerCursor: true, underline: true },
          hover: () => { el.title = t("⌘/Ctrl+点击在本机浏览器里打开（自动转发端口 {{port}}）", { port: url.port }); },
          leave,
          activate: (event: globalThis.MouseEvent) => { if (event.metaKey || event.ctrlKey) cb.current.onOpenUrl?.(url); },
        }));
        const pathLinks = (cb.current.onOpenPath ? findPathLinks(text) : [])
          .filter((link) => !urls.some((url) => link.start < url.end && link.end > url.start))
          .map((link) => ({
            range: range(link.start, link.end),
            text: text.slice(link.start, link.end),
            decorations: { pointerCursor: true, underline: true },
            hover: () => { el.title = t("⌘/Ctrl+点击在编辑器里打开"); },
            leave,
            activate: (event: globalThis.MouseEvent) => {
              if (event.metaKey || event.ctrlKey) cb.current.onOpenPath?.({ path: link.path, line: link.line, col: link.col });
            },
          }));
        const found = [...urlLinks, ...pathLinks];
        callback(found.length ? found : undefined);
      },
    });
    fitTerminal(term, el);
    const resizeFrame = terminalResizeFrame(term, el);
    resizeFrameRef.current = resizeFrame;

    let termId: number | null = null;
    let disposed = false;
    let resizeTimer: number | undefined;
    let remoteResizeTimer: number | undefined;
    let lastFit = 0;
    // 改大小时只有全屏程序（vim、全屏界面的 AI 这类）先盖一张旧画面等对面重画；
    // 普通命令行本机按新宽度重新折行就是对的，不用盖，直接显示
    const beforeFit = () => {
      if (term.buffer.active.type === "alternate") resizeFrame.begin();
    };
    const guard = promptGuard();
    const prompt = () => {
      const buffer = term.buffer.active;
      const row = buffer.baseY + buffer.cursorY;
      const line = buffer.getLine(row);
      const before = line?.translateToString(false, 0, buffer.cursorX) ?? "";
      const after = line?.translateToString(true, buffer.cursorX) ?? "";
      return {
        signature: `${buffer.type}:${row}:${buffer.cursorX}:${before}`,
        // tmux attach 本身就在外层备用屏幕中；内层是否运行全屏程序由被控端
        // 的 alternate_on / pane_in_mode 和进程检查决定，不能用外层 buffer.type 判断。
        empty: inputReady.current && !line?.isWrapped && isRightPromptOnly(after) && emptyShellPrompt(before),
      };
    };
    const canLaunch = () => { const p = prompt(); return guard.ready(p.signature, p.empty); };
    const reportPrompt = () => cb.current.onPromptReady?.(canLaunch());
    // 滚轮交给对面的 tmux：shell 里翻它的历史，全屏程序要了鼠标就转给程序，less 这类转成上下键，规则在被控端 sessions.rs 的 WHEEL_BINDINGS。
    // tmux 开了 mouse 会要本机进鼠标模式，不答应：点击、拖选、右键都留在本机，只把滚轮按 3 行一格换成 tmux 认的滚轮序列发过去。
    // 往上滚过以后对面可能停在复制模式，那里按键是复制模式的命令；所以打字前先发一下中键退出来，字照常进 shell
    let maybeCopyMode = false;
    let wheelRest = 0;
    let controlMode = false;
    term.parser.registerOscHandler(CONTROL_OSC, (data) => {
      if (data !== "p2pcli-control") return false;
      controlMode = true;
      return true;
    });
    // 按键回显：终端安静时敲一个键开始计时，下一次有输出就停表。AI 在刷屏时分不清哪段是回显，不测
    let echoStart: number | null = null;
    let lastOutput = 0;
    const echoSamples: number[] = [];
    const typed = (data: string) => {
      const now = performance.now();
      if (echoStart == null && data.length <= 4 && now - lastOutput > 300) echoStart = now;
    };
    const received = () => {
      const now = performance.now();
      lastOutput = now;
      if (echoStart == null) return;
      const ms = now - echoStart;
      echoStart = null;
      if (ms < 2000) {
        echoSamples.push(ms);
        if (echoSamples.length > 9) echoSamples.shift();
      }
    };
    const send = (data: string, binary = false) => {
      guard.input(prompt().signature);
      cb.current.onPromptReady?.(false);
      if (maybeCopyMode) {
        maybeCopyMode = false;
        data = LEAVE_COPY_MODE + data;
      }
      if (termId != null) invoke("term_input", { termId, data, binary });
    };
    if (tmuxWheel) {
      term.parser.registerCsiHandler({ prefix: "?", final: "h" }, (params) =>
        !controlMode && params.length > 0 && params.every((p) => typeof p === "number" && MOUSE_MODES.has(p)));
      term.attachCustomWheelEventHandler((e) => {
        // 控制模式、或者没接上 tmux 时（普通屏幕）照常滚本机的回滚区
        if (controlMode || term.buffer.active.type !== "alternate" || e.deltaY === 0) return true;
        e.preventDefault();
        const rect = (el.querySelector(".xterm-screen") ?? el).getBoundingClientRect();
        const cellHeight = rect.height / term.rows;
        const cellWidth = rect.width / term.cols;
        const delta = e.deltaMode === 1 ? e.deltaY * cellHeight : e.deltaMode === 2 ? e.deltaY * rect.height : e.deltaY;
        // 换方向就从头攒，免得触控板回弹时先抵掉一截
        if (Math.sign(delta) !== Math.sign(wheelRest)) wheelRest = 0;
        wheelRest += delta;
        const step = cellHeight * WHEEL_LINES;
        const col = Math.min(term.cols, Math.max(1, Math.floor((e.clientX - rect.left) / cellWidth) + 1));
        const row = Math.min(term.rows, Math.max(1, Math.floor((e.clientY - rect.top) / cellHeight) + 1));
        let out = "";
        while (Math.abs(wheelRest) >= step) {
          const up = wheelRest < 0;
          out += `\x1b[<${up ? 64 : 65};${col};${row}M`;
          wheelRest += up ? step : -step;
          if (up) maybeCopyMode = true;
        }
        if (out && termId != null) invoke("term_input", { termId, data: out, binary: false });
        return false;
      });
    }

    term.attachCustomKeyEventHandler((e) => {
      if (e.type !== "keydown") return true;
      // Shift+回车换行，Claude Code 和 Codex 都认 ESC+回车
      if (e.key === "Enter" && e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
        send("\x1b\r");
        return false;
      }
      if (!isMac && e.ctrlKey && !e.altKey) {
        const k = e.key.toLowerCase();
        // Windows 习惯：有选中时 Ctrl+C 复制，Ctrl+V 粘贴
        if (k === "c" && (e.shiftKey || term.hasSelection())) {
          void writeClipboardText(term.getSelection())
            .catch((error) => toast.error(t("复制失败：{{error}}", { error: String(error) })));
          term.clearSelection();
          return false;
        }
        if (k === "v") return false;
      }
      return true;
    });

    cb.current.onHandle?.({
      paste: (text) => {
        // xterm 按对面程序有没有开整段粘贴（bracketed paste）来包；没开的话换行用 ESC+回车，Claude Code 和 Codex 都当换行
        if (term.modes.bracketedPasteMode) term.paste(text);
        else send(text.replace(/\r?\n/g, "\x1b\r"));
      },
      enter: () => send("\r"),
      keys: (data) => send(data),
      echoLatency: () => {
        if (!echoSamples.length) return null;
        const sorted = [...echoSamples].sort((a, b) => a - b);
        return Math.round(sorted[Math.floor(sorted.length / 2)]);
      },
      focus: () => term.focus(),
      canLaunch,
    });

    const output = new Channel<ArrayBuffer>();
    output.onmessage = (buf) => {
      if (disposed) return;
      received();
      resizeFrame.write(new Uint8Array(buf));
    };
    const status = new Channel<TermStatus>();
    status.onmessage = (s) => {
      if (!disposed) { inputReady.current = false; cb.current.onPromptReady?.(false); cb.current.onStatus(s); }
    };

    // Let StrictMode's setup/cleanup rehearsal finish before creating a persistent session.
    const openTimer = window.setTimeout(() => {
      if (disposed) return;
      void invoke<OpenedTerminal>("open_terminal", { connId, sessionId: sessionId ?? null, cols: term.cols, rows: term.rows, output, status })
      .then(({ term_id: id, session_id }) => {
        if (disposed) {
          invoke("term_close", { termId: id });
          return;
        }
        termId = id;
        inputReady.current = true;
        reportPrompt();
        cb.current.onReady(id, session_id);
        // 打开期间窗口可能变过大小
        invoke("term_resize", { termId: id, cols: term.cols, rows: term.rows });
      })
      .catch((err) => {
        if (disposed) return;
        term.write(`\r\n\x1b[31m${t("打开终端失败：{{err}}", { err })}\x1b[0m\r\n`);
        cb.current.onStatus({ type: "closed", reason: String(err) });
      });
    }, 0);

    const subs = [
      term.onWriteParsed(reportPrompt),
      term.onData((d) => {
        if (isTerminalProtocolReply(d)) {
          if (termId != null) invoke("term_input", { termId, data: d, binary: false });
          return;
        }
        typed(d);
        send(d);
      }),
      term.onBinary((d) => send(d, true)),
      term.onResize(() => {
        // 拖窗口、拖分屏分隔线时本机每一下都跟着排版，对面只在停手后收一次最终大小，免得一路重画好几轮
        window.clearTimeout(remoteResizeTimer);
        remoteResizeTimer = window.setTimeout(() => {
          if (termId != null && !disposed) invoke("term_resize", { termId, cols: term.cols, rows: term.rows });
        }, 150);
      }),
    ];
    const ro = new ResizeObserver(() => {
      // 拖动中本机最多每 50 毫秒排一次版，跟着手走；停下后再补一次最终大小。
      // 输入框动画这种逐帧变高度的也就排几次，对面只收最后一次
      window.clearTimeout(resizeTimer);
      const now = performance.now();
      if (now - lastFit >= 50) {
        lastFit = now;
        fitTerminal(term, el, beforeFit);
      }
      resizeTimer = window.setTimeout(() => {
        lastFit = performance.now();
        if (!disposed) fitTerminal(term, el, beforeFit);
      }, 80);
    });
    ro.observe(el);

    return () => {
      disposed = true;
      cb.current.onHandle?.(null);
      cb.current.onPromptReady?.(false);
      inputReady.current = false;
      if (termRef.current === term) termRef.current = null;
      window.clearTimeout(openTimer);
      window.clearTimeout(resizeTimer);
      window.clearTimeout(remoteResizeTimer);
      ro.disconnect();
      resizeFrame.dispose();
      if (resizeFrameRef.current === resizeFrame) resizeFrameRef.current = null;
      subs.forEach((s) => s.dispose());
      if (termId != null) invoke("term_close", { termId });
      links.dispose();
      stopTheme();
      term.dispose();
    };
  // sessionId identifies this attachment at mount; onReady publishes the assigned ID.
  }, [connId]);

  useEffect(() => {
    if (!active) return;
    const id = requestAnimationFrame(() => {
      const term = termRef.current;
      if (box.current && term) fitTerminal(term, box.current, () => {
        if (term.buffer.active.type === "alternate") resizeFrameRef.current?.begin();
      });
      termRef.current?.focus();
    });
    return () => cancelAnimationFrame(id);
  }, [active]);

  return <>
    <div className="term" ref={box} style={{ display: visible ? "block" : "none" }}
      onContextMenuCapture={openContextMenu} />
    {active && menu.element}
  </>;
}
