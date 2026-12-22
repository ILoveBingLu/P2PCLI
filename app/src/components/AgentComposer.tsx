import { useEffect, useId, useLayoutEffect, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { ArrowUp, ChevronDown, LoaderCircle, Paperclip } from "lucide-react";
import type { AgentInfo } from "../api";
import { Button } from "@/components/ui/button";
import { AgentApproval, AgentWaitingNotice } from "./AgentApproval";
import { t } from "@/i18n";

const HISTORY_KEY = "p2pcli.composer.history";
const HISTORY_MAX = 50;
/** 点过确认以后多久内当成“已提交，等它响应”（和被控端藏起已提交确认框的时间一致） */
const SUBMITTED_HOLD = 10_000;
/** 输入框跟着内容长高，最多这么高，再多就在里面滚 */
const MAX_HEIGHT = 180;

export const isMac = navigator.platform.toLowerCase().includes("mac");
/** 在终端和输入框之间切换焦点的快捷键；Windows 上 Ctrl+L 是清屏，所以加 Shift */
export const COMPOSER_SHORTCUT = isMac ? "⌘L" : "Ctrl+Shift+L";

function loadHistory(): string[] {
  try {
    const list = JSON.parse(localStorage.getItem(HISTORY_KEY) ?? "[]");
    return Array.isArray(list) ? list.filter((x) => typeof x === "string") : [];
  } catch {
    return [];
  }
}

function saveHistory(list: string[]) {
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(list));
  } catch {
    // 存不了历史不影响发送
  }
}

/** 认出命令行 AI 时终端下面的输入框：在本机打完一整句再发过去，中文输入法顺、远程不卡、长段落好改。
 *  回车发送，Shift+回车换行；输入框是空的时候上下箭头翻历史；Esc 回到终端。
 *  AI 在等你确认时不让发：这时候发“1”加回车，就等于替你点了“是” */
export function AgentComposer({ agent, draft, expanded, onDraft, onSend, onTerminal, onToggle, onUpload, onChoose, inputRef, tools }: {
  agent: AgentInfo;
  /** 输入框右侧的模型、思考强度和权限切换工具。 */
  tools?: ReactNode;
  draft: string;
  expanded: boolean;
  onDraft: (text: string) => void;
  /** 整段发给终端里的 AI，再补一个回车 */
  onSend: (text: string) => void;
  onTerminal: () => void;
  onToggle: () => void;
  /** 不能传文件时（只靠分享连上的设备）不给，按钮也不显示 */
  onUpload?: () => Promise<void>;
  onChoose: (approvalId: string, optionId: number) => Promise<void>;
  inputRef: RefObject<HTMLTextAreaElement | null>;
}) {
  const panelId = useId();
  const [picking, setPicking] = useState(false);
  const [history, setHistory] = useState(loadHistory);
  /** 正在翻第几条历史；没在翻是 null */
  const [browsing, setBrowsing] = useState<number | null>(null);
  const waiting = agent.state === "waiting";
  const approval = waiting ? agent.approval : null;
  /** 收起的确认框（它的 id；认不出选项的提示是 "notice"）：下一个新的确认才再弹 */
  const [dismissed, setDismissed] = useState<string | null>(null);
  /** 刚在上面点过的确认：被控端会把它藏一会儿等 AI 重画屏幕，这时候别说“先在终端里选” */
  const [submitted, setSubmitted] = useState<{ id: string; at: number } | null>(null);
  const justSubmitted = submitted != null && Date.now() - submitted.at < SUBMITTED_HOLD;
  useEffect(() => {
    // 不等了、或者来了新的确认：之前的提交和收起都作废
    if (!waiting) {
      setSubmitted(null);
      setDismissed(null);
    } else if (approval && submitted && approval.id !== submitted.id) {
      setSubmitted(null);
    }
  }, [waiting, approval, submitted]);
  useEffect(() => {
    if (!submitted) return;
    const timer = window.setTimeout(() => setSubmitted(null), Math.max(0, SUBMITTED_HOLD - (Date.now() - submitted.at)));
    return () => window.clearTimeout(timer);
  }, [submitted]);
  const choose = async (approvalId: string, optionId: number) => {
    await onChoose(approvalId, optionId);
    setSubmitted({ id: approvalId, at: Date.now() });
  };
  const blocked = !waiting ? null
    : justSubmitted && !approval ? t("已提交，等 {{name}} 响应…", { name: agent.name })
    : t("{{name}} 在等你确认，{{value}}", { name: agent.name, value: approval && dismissed !== approval.id ? t("请在上方选择") : t("先在终端里选") });

  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    el.style.height = "auto";
    // scrollHeight 不含边框，框是 border-box，要把上下边框补上，不然差两像素就冒滚动条
    const full = el.scrollHeight + el.offsetHeight - el.clientHeight;
    el.style.height = `${Math.min(full, MAX_HEIGHT)}px`;
    el.style.overflowY = full > MAX_HEIGHT ? "auto" : "hidden";
  }, [draft, expanded, inputRef]);

  const upload = async () => {
    if (picking || !onUpload) return;
    setPicking(true);
    try { await onUpload(); } finally { setPicking(false); }
  };

  const submit = () => {
    const text = draft.trim();
    if (!text || blocked) return;
    onSend(text);
    const next = [text, ...history.filter((h) => h !== text)].slice(0, HISTORY_MAX);
    setHistory(next);
    saveHistory(next);
    setBrowsing(null);
    onDraft("");
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    // 输入法选字时按的回车是确认候选词，不是发送
    if (e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (e.key === "Enter" && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey) {
      e.preventDefault();
      submit();
      return;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      onTerminal();
      return;
    }
    const el = e.currentTarget;
    // 多行内容里上下箭头先在行间移动，到了第一行 / 最后一行再翻历史
    const onFirstLine = !el.value.slice(0, el.selectionStart).includes("\n");
    const onLastLine = !el.value.slice(el.selectionEnd).includes("\n");
    // 只在输入框是空的、或者已经在翻历史时翻，免得把正在写的内容冲掉
    if (e.key === "ArrowUp" && onFirstLine && (draft === "" || browsing != null) && history.length) {
      e.preventDefault();
      const i = browsing == null ? 0 : Math.min(browsing + 1, history.length - 1);
      setBrowsing(i);
      onDraft(history[i]);
    } else if (e.key === "ArrowDown" && browsing != null && onLastLine) {
      e.preventDefault();
      const i = browsing - 1;
      setBrowsing(i < 0 ? null : i);
      onDraft(i < 0 ? "" : history[i]);
    }
  };

  return (
    <div className="agent-composer-dock" data-expanded={expanded}>
      {approval && dismissed !== approval.id && (
        <AgentApproval key={approval.id} approval={approval} name={agent.name} onChoose={choose} onTerminal={onTerminal}
          onDismiss={() => { setDismissed(approval.id); onTerminal(); }} />
      )}
      {waiting && !approval && !justSubmitted && dismissed !== "notice" && (
        <AgentWaitingNotice name={agent.name} onTerminal={onTerminal} onDismiss={() => setDismissed("notice")} />
      )}
      <Button variant="ghost" size="icon-sm" className="agent-composer-toggle"
        aria-label={expanded ? t("收起输入框") : t("展开输入框")}
        aria-expanded={expanded} aria-controls={panelId}
        title={t("{{value}}输入框（{{COMPOSER_SHORTCUT}}）", { value: expanded ? t("收起") : t("展开"), COMPOSER_SHORTCUT })} onPress={onToggle}>
        <ChevronDown />
      </Button>
      <div className="agent-composer-reveal">
        <div id={panelId} className="agent-composer-clip" inert={!expanded} aria-hidden={!expanded}>
          <div className="agent-composer" data-blocked={blocked ? "" : undefined}>
            {onUpload && <Button variant="ghost" size="icon-sm" aria-label={t("上传文件")} title={t("上传文件")}
              isDisabled={picking} onPress={() => void upload()}>
              {picking ? <LoaderCircle className="animate-spin" /> : <Paperclip />}
            </Button>}
            <textarea
              ref={inputRef}
              rows={1}
              value={draft}
              placeholder={blocked ?? t("给 {{name}} 发消息，回车发送，Shift+回车换行，{{COMPOSER_SHORTCUT}} 切回终端", { name: agent.name, COMPOSER_SHORTCUT })}
              aria-label={t("给 {{name}} 发消息", { name: agent.name })}
              spellCheck={false}
              onChange={(e) => {
                onDraft(e.target.value);
                setBrowsing(null);
              }}
              onKeyDown={onKeyDown}
            />
            {/* 已经写了字就看不到占位符，单独说一声为什么发不出去；写好的字留着，确认完再发 */}
            {blocked && draft.trim() && <span className="agent-composer-hint">{approval && dismissed !== approval.id ? t("先在上方确认") : t("先在终端里确认")}</span>}
            {tools}
            <Button size="icon-sm" aria-label={t("发送")} title={t("发送（回车）")} isDisabled={!draft.trim() || !!blocked} onPress={submit}>
              <ArrowUp />
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
