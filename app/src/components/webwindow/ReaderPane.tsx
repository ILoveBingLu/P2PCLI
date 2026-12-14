// 远程网页窗口的「阅读模式」：对方把对话页的文字抽出来发过来，这里本机排版显示，
// 滚动、选字、打字都在本机，不用等画面。输入框发出去的话由对方填进网页再点发送，对方确认了才算发出。
import { forwardRef, memo, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type ClipboardEvent as ReactClipboardEvent } from "react";
import { ListBox, TextArea } from "@heroui/react";
import {
  BookOpenText, CircleAlert, ClipboardCopy, History, ImageIcon, LoaderCircle, Monitor, RefreshCw, SendHorizontal, Sparkles, Square, WifiOff, X,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Badge } from "@/components/ui/badge";
import { toast } from "@/components/ui/toast";
import { t, tr } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  applyReaderUpdate, compressPastedImage, conversationToMarkdown, sanitizeHtmlToFragment,
  type ReaderMessage, type ReaderState, type ReaderTurn,
} from "./readerModel";

const SITE_LABELS: Record<string, string> = {
  gemini: "Gemini",
  chatgpt: "ChatGPT",
  claude: "Claude",
  grok: "Grok",
};

const CONV_CACHE_KEY = "p2pcli.webwindow.readerCache";
/** 发出去以后等对方确认的时间，过了就当没发出去，把字还给输入框 */
const SEND_ACK_TIMEOUT_MS = 12000;

function loadConvCache(): Record<string, { state: ReaderState; savedAt: number }> {
  try {
    const raw = sessionStorage.getItem(CONV_CACHE_KEY);
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

function saveConvCache(url: string, state: ReaderState) {
  if (!url || state.turns.length === 0) return;
  try {
    const cache = loadConvCache();
    cache[url] = { state, savedAt: Date.now() };
    const entries = Object.entries(cache).sort((a, b) => (b[1]?.savedAt ?? 0) - (a[1]?.savedAt ?? 0)).slice(0, 8);
    sessionStorage.setItem(CONV_CACHE_KEY, JSON.stringify(Object.fromEntries(entries)));
  } catch { /* 存不下就算了 */ }
}

function formatSize(bytes: number) {
  return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
}

type ChipPhase = "preparing" | "sending" | "uploading" | "ready" | "warn" | "error";
interface AttachmentChip { pasteId: string; name: string; thumbUrl: string; phase: ChipPhase }

function chipStatus(phase: ChipPhase) {
  switch (phase) {
    case "preparing": return t("正在压缩…");
    case "sending": return t("等待对方确认…");
    case "uploading": return t("对方网页正在上传…");
    case "ready": return t("已附加");
    case "warn": return t("需要在对方网页上确认");
    case "error": return t("附加失败");
  }
}

/** 排版里要用到的动作：复制代码、加载图片、在对方浏览器打开链接 */
interface TurnActions {
  fetchImage: (imgId: string, wrap: HTMLElement) => void;
  cachedImage: (imgId: string) => string | undefined;
  openRemoteUrl: (url: string) => void;
}

function renderLoadedImage(wrap: HTMLElement, src: string, bytes?: number) {
  wrap.replaceChildren();
  const img = document.createElement("img");
  img.src = src;
  img.alt = t("对方网页里的图片");
  img.className = "webwin-reader-img";
  wrap.appendChild(img);
  if (bytes) {
    const cap = document.createElement("div");
    cap.className = "webwin-reader-img-meta";
    cap.textContent = t("已压缩传回（{{size}}）", { size: formatSize(bytes) });
    wrap.appendChild(cap);
  }
}

/** 一段对方的 HTML：清洗后放进来，再补上代码复制条、图片占位、链接处理。html 不变就不重画 */
const TurnHtml = memo(function TurnHtml({ html, actions }: { html: string | undefined; actions: React.RefObject<TurnActions> }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const host = ref.current;
    if (!host) return;
    host.replaceChildren(sanitizeHtmlToFragment(html));

    for (const pre of Array.from(host.querySelectorAll("pre"))) {
      const code = pre.querySelector("code");
      const bar = document.createElement("div");
      bar.className = "webwin-code-bar";
      const label = document.createElement("span");
      label.textContent = code?.getAttribute("data-lang") || "code";
      const copy = document.createElement("button");
      copy.type = "button";
      copy.className = "webwin-code-copy";
      copy.textContent = t("复制");
      copy.addEventListener("click", () => {
        navigator.clipboard.writeText(code?.textContent ?? pre.textContent ?? "")
          .then(() => toast.success(t("已复制代码")))
          .catch(() => toast.error(t("复制失败，请手动选中后复制")));
      });
      bar.append(label, copy);
      pre.insertBefore(bar, pre.firstChild);
    }

    for (const ph of Array.from(host.querySelectorAll("span.p2p-img-ph"))) {
      const imgId = ph.getAttribute("data-img-id") ?? "";
      const alt = ph.getAttribute("data-alt") || t("图片");
      const w = Number(ph.getAttribute("data-w") ?? 0);
      const h = Number(ph.getAttribute("data-h") ?? 0);
      const wrap = document.createElement("div");
      wrap.className = "webwin-reader-img-box";
      const cached = actions.current.cachedImage(imgId);
      if (cached) {
        renderLoadedImage(wrap, cached);
      } else {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "webwin-reader-img-btn";
        btn.textContent = w > 0 && h > 0
          ? t("加载图片：{{alt}}（{{w}}×{{h}}）", { alt, w, h })
          : t("加载图片：{{alt}}", { alt });
        btn.addEventListener("click", () => {
          btn.disabled = true;
          btn.textContent = t("正在从对方网页取图…");
          actions.current.fetchImage(imgId, wrap);
        });
        wrap.appendChild(btn);
      }
      ph.replaceWith(wrap);
    }

    for (const a of Array.from(host.querySelectorAll("a[data-remote-href]"))) {
      const url = a.getAttribute("data-remote-href");
      const open = (e: Event) => {
        e.preventDefault();
        if (url) actions.current.openRemoteUrl(url);
      };
      a.addEventListener("click", open);
      a.addEventListener("auxclick", open);
    }
  }, [html, actions]);
  return <div ref={ref} className="webwin-turn-body" />;
});

function TurnCard({ turn, actions }: { turn: ReaderTurn; actions: React.RefObject<TurnActions> }) {
  const role = turn.role ?? "assistant";
  return (
    <article className={cn("webwin-turn", `is-${role}`)}>
      <div className="webwin-turn-role">{role === "user" ? t("我") : role === "article" ? t("正文") : "AI"}</div>
      {turn.thoughtsHtml && (
        <details className="webwin-thoughts">
          <summary>{t("思考过程")}</summary>
          <TurnHtml html={turn.thoughtsHtml} actions={actions} />
        </details>
      )}
      <TurnHtml html={turn.html} actions={actions} />
    </article>
  );
}

export interface ReaderPaneHandle {
  handleMessage: (msg: ReaderMessage) => void;
  handleImageResult: (msg: ReaderMessage) => void;
  handlePasteImageResult: (msg: ReaderMessage) => void;
  handleSendAck: (msg: ReaderMessage) => void;
  reset: () => void;
  hasContent: () => boolean;
  focusInput: () => void;
}

interface ReaderPaneProps {
  active: boolean;
  /** 连接断了：已经显示的内容照常能看、能复制，上面挂一条提示 */
  offline: boolean;
  send: (msg: Record<string, unknown>) => boolean;
  sendCtrl: (msg: Record<string, unknown>) => void;
  onSwitchToScreen: () => void;
}

export const ReaderPane = forwardRef<ReaderPaneHandle, ReaderPaneProps>(function ReaderPane(
  { active, offline, send, sendCtrl, onSwitchToScreen }, handle,
) {
  const [state, setState] = useState<ReaderState | null>(null);
  const [chips, setChips] = useState<AttachmentChip[]>([]);
  const [busy, setBusy] = useState<null | "sending" | "waiting-image">(null);
  const [dialogOverride, setDialogOverride] = useState("");
  const [sidebarOpen, setSidebarOpen] = useState(false);
  const [input, setInput] = useState("");

  const stateRef = useRef<ReaderState | null>(null);
  const chipsRef = useRef<AttachmentChip[]>([]);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const inputValue = useRef("");
  const scrollRef = useRef<HTMLDivElement>(null);
  const stickBottom = useRef(false);
  const pendingSend = useRef<{ sendId: string; text: string; timer: number } | null>(null);
  const queuedSend = useRef(false);
  const seq = useRef({ send: 1, paste: 1, img: 1 });
  const imageCache = useRef(new Map<string, string>());
  const pendingImages = useRef(new Map<string, HTMLElement>());
  const sendRef = useRef(send);
  sendRef.current = send;

  stateRef.current = state;
  chipsRef.current = chips;
  inputValue.current = input;

  const updateChips = useCallback((fn: (prev: AttachmentChip[]) => AttachmentChip[]) => {
    chipsRef.current = fn(chipsRef.current);
    setChips(chipsRef.current);
  }, []);

  const actions = useRef<TurnActions>({
    fetchImage: (imgId, wrap) => {
      pendingImages.current.set(imgId, wrap);
      sendRef.current({ type: "readerFetchImage", reqId: `req-${seq.current.img++}`, imgId });
    },
    cachedImage: (imgId) => imageCache.current.get(imgId),
    openRemoteUrl: (url) => {
      sendRef.current({ type: "openUrl", url, newTab: true });
      toast.notice(t("已在对方浏览器的新标签页打开链接"));
    },
  });

  const isNearBottom = () => {
    const el = scrollRef.current;
    return !el || el.scrollHeight - el.scrollTop - el.clientHeight < 120;
  };

  const commitState = useCallback((next: ReaderState | null, keepBottom: boolean) => {
    stickBottom.current = stickBottom.current || keepBottom;
    stateRef.current = next;
    setState(next);
  }, []);

  useLayoutEffect(() => {
    if (!stickBottom.current) return;
    stickBottom.current = false;
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [state]);

  const uploading = () =>
    chipsRef.current.some((c) => c.phase === "preparing" || c.phase === "sending" || c.phase === "uploading")
    || Boolean(stateRef.current?.composerUploading);
  const hasReadyAttachment = () =>
    chipsRef.current.some((c) => c.phase === "ready") || (stateRef.current?.composerAttachments ?? 0) > 0;

  const clearChips = useCallback(() => {
    for (const c of chipsRef.current) if (c.thumbUrl) URL.revokeObjectURL(c.thumbUrl);
    updateChips(() => []);
  }, [updateChips]);

  const handleSendAck = (msg: ReaderMessage) => {
    const pending = pendingSend.current;
    if (!pending || (msg.sendId && pending.sendId !== msg.sendId)) return;
    window.clearTimeout(pending.timer);
    pendingSend.current = null;
    setBusy(null);
    if (msg.ok) {
      setDialogOverride("");
      clearChips();
      commitState(stateRef.current, true);
      return;
    }
    // 没发出去：字还给输入框
    if (pending.text && !inputValue.current.trim()) setInput(pending.text);
    inputRef.current?.focus();
    if (msg.reason === "dialog_open") {
      setDialogOverride(msg.dialogText || t("对方网页弹出了确认框"));
      toast.notice(t("对方网页有确认框没处理，输入的文字已保留"), { description: t("切到完整画面点一下确认，再发送"), warning: true });
    } else if (msg.reason === "still_uploading") {
      toast.notice(t("对方网页还在上传图片，输入的文字已保留，稍后再发送"), { warning: true });
    } else {
      toast.error(t("对方没有确认发出，输入的文字已保留，请重试或切到完整画面"));
    }
  };

  const dispatchSend = (text: string, allowEmpty: boolean) => {
    const sendId = `send-${seq.current.send++}`;
    if (pendingSend.current) window.clearTimeout(pendingSend.current.timer);
    const timer = window.setTimeout(() => {
      if (pendingSend.current?.sendId === sendId) handleSendAck({ sendId, ok: false, reason: "timeout" });
    }, SEND_ACK_TIMEOUT_MS);
    pendingSend.current = { sendId, text, timer };
    setInput("");
    setBusy("sending");
    if (!sendRef.current({ type: "readerSend", sendId, text, allowEmpty })) {
      handleSendAck({ sendId, ok: false, reason: "ws_disconnected" });
    }
  };

  const submit = () => {
    if (pendingSend.current) {
      toast.notice(t("上一条还在等对方确认，请稍候"));
      return;
    }
    const text = inputValue.current.trim();
    if (uploading()) {
      queuedSend.current = true;
      setBusy("waiting-image");
      toast.notice(t("图片还在上传，传完会自动发送"));
      return;
    }
    const allowEmpty = !text && hasReadyAttachment();
    if (!text && !allowEmpty) return;
    dispatchSend(text, allowEmpty);
  };

  /** 排着队等图片传完的发送：图片好了就发，出问题就取消排队 */
  const flushQueuedSend = () => {
    if (!queuedSend.current || uploading() || pendingSend.current) return;
    queuedSend.current = false;
    if (chipsRef.current.some((c) => c.phase === "warn" || c.phase === "error")) {
      setBusy(null);
      return;
    }
    const text = inputValue.current.trim();
    const allowEmpty = !text && hasReadyAttachment();
    if (text || allowEmpty) dispatchSend(text, allowEmpty);
    else setBusy(null);
  };

  const handlePasteImageResult = (msg: ReaderMessage) => {
    const { pasteId, ok, status, count, dialogText, reason } = msg;
    const setPhase = (phase: ChipPhase) => updateChips((prev) => prev.map((c) => (c.pasteId === pasteId ? { ...c, phase } : c)));
    if (ok && (status === "attached" || status === "uploading" || status === "dispatched")) {
      if (status === "uploading") {
        setPhase("uploading");
      } else {
        setPhase("ready");
        setDialogOverride("");
        toast.success(count > 1 ? t("已附加 {{count}} 张图片", { count }) : t("图片已附加到对方的输入框"));
      }
    } else if (status === "dialog_required") {
      setPhase("warn");
      setDialogOverride(dialogText || t("对方网页弹出了图片上传的确认框"));
      toast.notice(t("对方网页弹出了确认框"), { description: t("切到完整画面点一下允许"), warning: true });
      if (queuedSend.current) { queuedSend.current = false; setBusy(null); }
    } else {
      setPhase("error");
      const detail = reason && reason !== "no_preview_detected" ? `（${reason}）` : "";
      toast.error(t("对方网页没收到图片{{detail}}，请切到完整画面粘贴或重试", { detail }));
      if (queuedSend.current) { queuedSend.current = false; setBusy(null); }
    }
    flushQueuedSend();
  };

  const handleMessage = (msg: ReaderMessage) => {
    const prev = stateRef.current;
    const next = applyReaderUpdate(prev, msg);
    if (next.activeDialog) setDialogOverride((old) => next.activeDialog?.text || old);
    else if (prev?.activeDialog) setDialogOverride("");
    if (!next.composerUploading && chipsRef.current.some((c) => c.phase === "uploading")) {
      updateChips((list) => list.map((c) => (c.phase === "uploading" ? { ...c, phase: "ready" } : c)));
      toast.success(t("图片已上传到对方的输入框"));
    }
    commitState(next, isNearBottom());
    if (next.url && next.turns.length > 0) saveConvCache(next.url, next);
    flushQueuedSend();
  };

  const handleImageResult = ({ imgId, dataUrl, error, bytes }: ReaderMessage) => {
    const wrap = pendingImages.current.get(imgId);
    pendingImages.current.delete(imgId);
    if (error || !dataUrl) {
      const btn = wrap?.querySelector<HTMLButtonElement>(".webwin-reader-img-btn");
      if (btn) {
        btn.disabled = false;
        btn.textContent = t("图片没取到（{{error}}），点一下重试", { error: error || t("失败") });
      }
      return;
    }
    imageCache.current.set(imgId, dataUrl);
    if (wrap?.isConnected) renderLoadedImage(wrap, dataUrl, bytes);
  };

  const reset = () => {
    queuedSend.current = false;
    setDialogOverride("");
    if (pendingSend.current) window.clearTimeout(pendingSend.current.timer);
    pendingSend.current = null;
    setBusy(null);
    clearChips();
    imageCache.current.clear();
    pendingImages.current.clear();
    commitState(null, false);
  };

  const focusInput = () => {
    const s = stateRef.current;
    if (!s || s.isChatSite || s.hasInput) inputRef.current?.focus();
  };

  const latest = useRef({ handleMessage, handleImageResult, handlePasteImageResult, handleSendAck, reset, focusInput });
  latest.current = { handleMessage, handleImageResult, handlePasteImageResult, handleSendAck, reset, focusInput };
  useImperativeHandle(handle, () => ({
    handleMessage: (m) => latest.current.handleMessage(m),
    handleImageResult: (m) => latest.current.handleImageResult(m),
    handlePasteImageResult: (m) => latest.current.handlePasteImageResult(m),
    handleSendAck: (m) => latest.current.handleSendAck(m),
    reset: () => latest.current.reset(),
    hasContent: () => (stateRef.current?.turns.length ?? 0) > 0,
    focusInput: () => latest.current.focusInput(),
  }), []);

  // 粘贴图片：压一压发给对方，对方贴进它的输入框
  const onPaste = async (e: ReactClipboardEvent) => {
    const item = Array.from(e.clipboardData?.items ?? []).find((i) => i.type.startsWith("image/"));
    const file = item?.getAsFile();
    if (!item || !file) return;
    e.preventDefault();
    const pasteId = `paste-${seq.current.paste++}`;
    const thumbUrl = URL.createObjectURL(file);
    updateChips((prev) => [...prev, { pasteId, name: file.name || t("剪贴板截图"), thumbUrl, phase: "preparing" }]);
    try {
      const payload = await compressPastedImage(file);
      updateChips((prev) => prev.map((c) => (c.pasteId === pasteId ? { ...c, phase: "sending" } : c)));
      if (!sendRef.current({ type: "pasteImage", pasteId, ...payload })) {
        handlePasteImageResult({ pasteId, ok: false, status: "error", reason: "ws_disconnected" });
      }
    } catch (err) {
      handlePasteImageResult({ pasteId, ok: false, status: "error", reason: String(err) });
    }
  };

  // 自动长高的输入框
  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(180, Math.max(40, el.scrollHeight))}px`;
  }, [input]);

  useEffect(() => () => {
    if (pendingSend.current) window.clearTimeout(pendingSend.current.timer);
  }, []);

  const copyMarkdown = () => {
    const md = conversationToMarkdown(stateRef.current);
    if (!md) {
      toast.notice(t("现在没有可复制的内容"));
      return;
    }
    navigator.clipboard.writeText(md)
      .then(() => toast.success(t("已复制为 Markdown（{{count}} 字）", { count: md.length })))
      .catch(() => toast.error(t("复制失败，请检查剪贴板权限")));
  };

  const selectConversation = (href: string) => {
    for (const [url, cached] of Object.entries(loadConvCache())) {
      if (url.includes(href) && cached?.state) {
        commitState(cached.state, false);
        break;
      }
    }
    send({ type: "readerSelectConv", href });
    if (window.innerWidth < 860) setSidebarOpen(false);
  };

  const conversations = state?.conversations ?? [];
  const showComposer = !state || state.isChatSite || state.hasInput;
  const dialogText = state?.activeDialog?.text || dialogOverride;
  const remoteCount = state?.composerAttachments ?? 0;
  const siteLabel = state ? SITE_LABELS[state.site] : undefined;

  return (
    <section className={cn("webwin-reader", !active && "webwin-hidden")} aria-label={t("阅读模式")} onPaste={(e) => void onPaste(e)}>
      <div className="webwin-reader-head">
        {conversations.length > 0 && (
          <Button variant="ghost" size="icon-sm" aria-label={t("历史对话")} title={t("显示或隐藏历史对话")}
            aria-pressed={sidebarOpen} onPress={() => setSidebarOpen((v) => !v)}>
            <History />
          </Button>
        )}
        <span className="webwin-reader-site">
          {siteLabel ? <Sparkles aria-hidden="true" /> : <BookOpenText aria-hidden="true" />}
          <span className="truncate">{siteLabel ?? t("阅读模式")}</span>
        </span>
        {state?.modelLabel && <Badge>{state.modelLabel}</Badge>}
        <span className="flex-1" />
        <Button variant="ghost" size="sm" onPress={copyMarkdown} title={t("把当前对话复制成 Markdown")}>
          <ClipboardCopy data-icon="inline-start" />{t("复制 Markdown")}
        </Button>
        <Button variant="ghost" size="sm" title={t("重新从对方网页读取全文")}
          onPress={() => { send({ type: "readerSync" }); toast.notice(t("正在重新读取页面内容…")); }}>
          <RefreshCw data-icon="inline-start" />{t("重新读取")}
        </Button>
      </div>

      {offline && (
        <div className="webwin-banner is-warn" role="status">
          <WifiOff aria-hidden="true" />
          <span>{t("连接断了，正在自动重连。已经显示的内容照常能看、能复制。")}</span>
        </div>
      )}

      <div className="webwin-reader-main">
        {sidebarOpen && conversations.length > 0 && (
          <aside className="webwin-reader-sidebar" aria-label={t("历史对话")}>
            <div className="webwin-reader-sidebar-title">{t("历史对话")}</div>
            <ListBox aria-label={t("历史对话")} selectionMode="single" className="webwin-conv-list"
              selectedKeys={conversations.filter((c) => c.active).map((c) => c.href)}
              onAction={(key) => selectConversation(String(key))}>
              {conversations.map((c) => (
                <ListBox.Item key={c.href} id={c.href} textValue={c.title || c.href}>
                  <span className="truncate">{c.title || c.href}</span>
                </ListBox.Item>
              ))}
            </ListBox>
          </aside>
        )}

        <div ref={scrollRef} className="webwin-reader-scroll">
          <div className="webwin-reader-content">
            {!state ? (
              <div className="webwin-reader-empty">
                <LoaderCircle className="animate-spin" aria-hidden="true" />
                <p>{t("正在读取对方网页的内容…")}</p>
              </div>
            ) : !state.readable ? (
              <div className="webwin-reader-empty">
                <Monitor aria-hidden="true" />
                <h3>{t("这个页面适合用完整画面操作")}</h3>
                <p>{t("页面上没找到对话或长文（可能是登录页、控制台或画布），切到完整画面直接操作。")}</p>
                <Button onPress={onSwitchToScreen}><Monitor data-icon="inline-start" />{t("切到完整画面")}</Button>
              </div>
            ) : state.turns.length === 0 ? (
              <div className="webwin-reader-empty">
                <BookOpenText aria-hidden="true" />
                <h3>{t("{{site}} 阅读模式已就绪", { site: siteLabel ?? t("网页") })}</h3>
                <p>{t("这是一个新对话。在下面输入问题，打字、滚动都在本机，不等画面。")}</p>
              </div>
            ) : (
              state.turns.map((turn, i) => <TurnCard key={turn.id ?? `${i}`} turn={turn} actions={actions} />)
            )}
          </div>
        </div>
      </div>

      {dialogText && (
        <div className="webwin-banner is-warn" role="alert">
          <CircleAlert aria-hidden="true" />
          <span className="min-w-0 flex-1">{t("对方网页弹出了确认框：「{{text}}」，需要切到完整画面点一下", { text: tr(dialogText) })}</span>
          <Button size="sm" variant="secondary" onPress={onSwitchToScreen}>
            <Monitor data-icon="inline-start" />{t("去处理")}
          </Button>
        </div>
      )}

      {(chips.length > 0 || remoteCount > 0) && (
        <div className="webwin-attachments" aria-live="polite">
          {chips.length === 0 ? (
            <div className={cn("webwin-att-chip", state?.composerUploading ? "is-uploading" : "is-ready")}>
              <ImageIcon aria-hidden="true" />
              <div className="webwin-att-meta">
                <span className="webwin-att-name">{t("对方输入框里已有 {{count}} 个附件", { count: remoteCount })}</span>
                <span className="webwin-att-status">{state?.composerUploading ? t("对方网页正在上传…") : t("已附加，可以连同文字一起发送")}</span>
              </div>
            </div>
          ) : chips.map((c) => (
            <div key={c.pasteId} className={cn("webwin-att-chip", `is-${c.phase}`)}>
              {c.thumbUrl ? <img src={c.thumbUrl} alt={c.name} className="webwin-att-thumb" /> : <ImageIcon aria-hidden="true" />}
              <div className="webwin-att-meta">
                <span className="webwin-att-name">{c.name}</span>
                <span className="webwin-att-status">{chipStatus(c.phase)}</span>
              </div>
              <Button variant="ghost" size="icon-xs" aria-label={t("移除")} title={t("移除这条图片状态")}
                onPress={() => {
                  if (c.thumbUrl) URL.revokeObjectURL(c.thumbUrl);
                  updateChips((prev) => prev.filter((x) => x.pasteId !== c.pasteId));
                }}>
                <X />
              </Button>
            </div>
          ))}
        </div>
      )}

      {showComposer && (
        <footer className="webwin-composer">
          <TextArea
            ref={inputRef}
            rows={1}
            className="webwin-composer-input"
            aria-label={t("发给对方网页的内容")}
            placeholder={t("输入或粘贴问题，Enter 发送，Shift+Enter 换行，可以粘贴截图")}
            value={input}
            onChange={(e) => setInput(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing || e.keyCode === 229) return;
              if (e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.altKey) {
                e.preventDefault();
                submit();
              }
            }}
          />
          {state?.isGenerating && (
            <Button variant="destructive" onPress={() => sendCtrl({ type: "readerStop" })} title={t("让对方网页停止生成")}>
              <Square data-icon="inline-start" />{t("停止")}
            </Button>
          )}
          <Button onPress={submit} isDisabled={busy != null} title={t("发送到对方网页")}>
            {busy ? <LoaderCircle data-icon="inline-start" className="animate-spin" /> : <SendHorizontal data-icon="inline-start" />}
            {busy === "sending" ? t("发送中…") : busy === "waiting-image" ? t("等图片上传…") : t("发送")}
          </Button>
        </footer>
      )}
    </section>
  );
});
