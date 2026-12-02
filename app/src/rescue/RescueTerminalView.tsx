import { useEffect, useRef, useState } from "react";
import { Terminal } from "@xterm/xterm";
import type { RescueClient, RescueHostMsg } from "@/lib/rescueTransport";
import { rt, type RescueLocale } from "./rescueI18n";

export interface RescueTermSubscriber {
  onControl: (msg: RescueHostMsg) => void;
  onData: (termId: number, data: Uint8Array) => void;
}

const textEncoder = new TextEncoder();

function computeGridSize(host: HTMLElement): { cols: number; rows: number } {
  const probe = document.createElement("span");
  probe.textContent = "MMMMMMMMMM";
  probe.style.position = "absolute";
  probe.style.visibility = "hidden";
  probe.style.fontFamily =
    'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, "Liberation Mono", monospace';
  probe.style.fontSize = "13px";
  probe.style.lineHeight = "1.2";
  host.appendChild(probe);
  const rect = probe.getBoundingClientRect();
  host.removeChild(probe);
  const cellW = Math.max(6, rect.width / 10 || 8);
  const cellH = Math.max(12, rect.height || 16);
  const cols = Math.max(20, Math.floor((host.clientWidth - 12) / cellW));
  const rows = Math.max(8, Math.floor((host.clientHeight - 8) / cellH));
  return { cols, rows };
}

export function RescueTerminalView({
  client,
  control,
  locale,
  active,
  registerTermSink,
}: {
  client: RescueClient;
  control: boolean;
  locale: RescueLocale;
  active: boolean;
  registerTermSink: (sink: RescueTermSubscriber | null) => void;
}) {
  const hostRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<Terminal | null>(null);
  const lastGridRef = useRef<{ cols: number; rows: number }>({ cols: 80, rows: 24 });
  const termIdRef = useRef(1);
  const [shellName, setShellName] = useState<string | null>(null);
  const [exited, setExited] = useState<{ code?: number | null; reason?: string | null } | null>(null);
  const [bootSeq, setBootSeq] = useState(1);

  useEffect(() => {
    if (!control) return;
    const host = hostRef.current;
    if (!host) return;

    const termId = bootSeq;
    termIdRef.current = termId;
    setExited(null);
    setShellName(null);

    const grid = computeGridSize(host);
    lastGridRef.current = grid;

    const term = new Terminal({
      cols: grid.cols,
      rows: grid.rows,
      cursorBlink: true,
      fontFamily:
        'ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, "Liberation Mono", monospace',
      fontSize: 13,
      lineHeight: 1.2,
      scrollback: 2000,
      theme: {
        background: "#0a0c12",
        foreground: "#f3f4f8",
        cursor: "#d7b46a",
      },
    });
    term.open(host);
    termRef.current = term;

    const subData = term.onData((data) => {
      client.sendTermData(termId, textEncoder.encode(data));
    });
    const subBin = term.onBinary((bin) => {
      const bytes = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) bytes[i] = bin.charCodeAt(i) & 0xff;
      client.sendTermData(termId, bytes);
    });

    registerTermSink({
      onControl: (msg) => {
        if (msg.t === "term_opened" && msg.term_id === termId) {
          setShellName(msg.shell);
          term.focus();
        } else if (msg.t === "term_exit" && msg.term_id === termId) {
          setExited({ code: msg.code, reason: msg.reason });
        }
      },
      onData: (id, data) => {
        if (id === termId) {
          term.write(data);
        }
      },
    });

    client.openTerminal(termId, grid.cols, grid.rows);

    const handleResize = () => {
      if (!host.clientWidth || !host.clientHeight) return;
      const next = computeGridSize(host);
      if (
        next.cols !== lastGridRef.current.cols ||
        next.rows !== lastGridRef.current.rows
      ) {
        lastGridRef.current = next;
        term.resize(next.cols, next.rows);
        client.resizeTerminal(termId, next.cols, next.rows);
      }
    };

    const ro =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(handleResize) : null;
    ro?.observe(host);

    return () => {
      ro?.disconnect();
      registerTermSink(null);
      subData.dispose();
      subBin.dispose();
      client.closeTerminal(termId);
      // 关页 / 切换时彻底擦除终端缓冲
      try {
        term.clear();
        term.reset();
        term.dispose();
      } catch {
        // 忽略销毁异常
      }
      termRef.current = null;
    };
  }, [bootSeq, client, control, registerTermSink]);

  useEffect(() => {
    if (active && termRef.current) {
      termRef.current.focus();
    }
  }, [active]);

  if (!control) {
    return (
      <div className="rescue-center" style={{ display: active ? "flex" : "none" }}>
        <div className="rescue-card" style={{ textAlign: "center" }}>
          <p>{rt("本次救援以【仅观看】模式建立，被控端未开放虚拟终端权限。", locale)}</p>
        </div>
      </div>
    );
  }

  return (
    <div className="rescue-terminal-root" style={{ display: active ? "flex" : "none" }}>
      <div
        style={{
          display: "flex",
          alignItems: "center",
          gap: 8,
          marginBottom: 6,
          fontSize: 12,
          color: "#9ca3af",
        }}
      >
        <span className="rescue-badge rescue-badge-gold">
          {shellName || rt("正在启动远端虚拟终端…", locale)}
        </span>
        {exited && (
          <>
            <span>
              {exited.reason ||
                rt("虚拟终端已退出", locale) +
                  (exited.code != null ? ` · ${rt("退出码：{{code}}", locale, { code: exited.code })}` : "")}
            </span>
            <button
              type="button"
              className="rescue-btn rescue-btn-sm rescue-btn-primary"
              onClick={() => setBootSeq((n) => n + 1)}
            >
              {rt("重新打开终端", locale)}
            </button>
          </>
        )}
      </div>
      <div ref={hostRef} className="rescue-terminal-host" />
    </div>
  );
}
