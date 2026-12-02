import { useCallback, useEffect, useRef, useState } from "react";
import {
  extractCodeFromFragment,
  formatRescueCode,
  normalizeRescueCode,
} from "@/lib/rescueCrypto";
import {
  RescueClient,
  resolveDefaultRescueServerUrl,
  type RescueSessionSnapshot,
} from "@/lib/rescueTransport";
import { RescueScreenView, type RescueScreenSubscriber } from "./RescueScreenView";
import { RescueTerminalView, type RescueTermSubscriber } from "./RescueTerminalView";
import { detectInitialRescueLocale, rt, type RescueLocale } from "./rescueI18n";

const EMPTY_SNAPSHOT: RescueSessionSnapshot = {
  phase: "idle",
  sasCode: null,
  hostName: null,
  hostPlatform: null,
  control: false,
  screenSupported: false,
  termSupported: false,
  reason: null,
  pingMs: null,
};

function defaultViewerLabel(): string {
  if (typeof navigator === "undefined") return "Browser";
  const ua = navigator.userAgent;
  const browser = ua.includes("Edg/")
    ? "Edge"
    : ua.includes("Chrome/")
      ? "Chrome"
      : ua.includes("Firefox/")
        ? "Firefox"
        : ua.includes("Safari/")
          ? "Safari"
          : "Browser";
  const os = ua.includes("Macintosh")
    ? "macOS"
    : ua.includes("Windows")
      ? "Windows"
      : ua.includes("Android")
        ? "Android"
        : ua.includes("iPhone") || ua.includes("iPad")
          ? "iOS"
          : ua.includes("Linux")
            ? "Linux"
            : "";
  return os ? `${browser} / ${os}` : browser;
}

export function RescueApp() {
  const [locale, setLocale] = useState<RescueLocale>(() => detectInitialRescueLocale());
  const [initialFragmentCode] = useState<string | null>(() =>
    typeof window !== "undefined" ? extractCodeFromFragment(window.location.hash) : null,
  );
  const [codeInput, setCodeInput] = useState<string>(() =>
    initialFragmentCode ? formatRescueCode(initialFragmentCode) : "",
  );
  const [serverUrl, setServerUrl] = useState<string>(() => resolveDefaultRescueServerUrl());
  const [viewerLabel, setViewerLabel] = useState<string>(() => defaultViewerLabel());
  const [showAdvanced, setShowAdvanced] = useState<boolean>(
    () => !resolveDefaultRescueServerUrl(),
  );
  const [formError, setFormError] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<RescueSessionSnapshot>(EMPTY_SNAPSHOT);
  const [activeTab, setActiveTab] = useState<"screen" | "terminal">("screen");
  const [termMounted, setTermMounted] = useState(false);

  const screenSinkRef = useRef<RescueScreenSubscriber | null>(null);
  const termSinkRef = useRef<RescueTermSubscriber | null>(null);
  const clientRef = useRef<RescueClient | null>(null);

  const registerScreenSink = useCallback((sink: RescueScreenSubscriber | null) => {
    screenSinkRef.current = sink;
  }, []);

  const registerTermSink = useCallback((sink: RescueTermSubscriber | null) => {
    termSinkRef.current = sink;
  }, []);

  const startConnect = useCallback(
    (rawCode: string, targetServer: string, label: string) => {
      const norm = normalizeRescueCode(rawCode);
      if (!norm) {
        setFormError(rt("口令格式不对，请检查是否为 12 位字符（不含 0/1/O/I）", locale));
        return;
      }
      const cleanServer = targetServer.trim();
      if (!cleanServer) {
        setFormError(rt("请输入中继服务器地址（例如 https://relay.example.com）", locale));
        setShowAdvanced(true);
        return;
      }
      setFormError(null);
      setActiveTab("screen");
      setTermMounted(false);
      void clientRef.current?.connect({
        serverUrl: cleanServer,
        code: norm,
        viewerLabel: label.trim() || undefined,
      });
    },
    [locale],
  );

  // 初始化会话客户端、立即擦除地址栏 #code= 片段，并在关页/卸载时强制毁钥
  useEffect(() => {
    if (typeof window !== "undefined" && window.location.hash) {
      try {
        window.history.replaceState(
          null,
          "",
          `${window.location.pathname}${window.location.search}`,
        );
      } catch {
        // 忽略受限上下文 replaceState 异常
      }
    }

    const client = new RescueClient({
      onSnapshot: (snap) => {
        setSnapshot(snap);
        if (snap.phase === "connected" && !snap.screenSupported && snap.termSupported) {
          setActiveTab("terminal");
          setTermMounted(true);
        }
      },
      onHostControl: (msg) => {
        screenSinkRef.current?.onControl(msg);
        termSinkRef.current?.onControl(msg);
      },
      onVideoFrame: (frame) => {
        screenSinkRef.current?.onVideoFrame(frame);
      },
      onTermData: (termId, data) => {
        termSinkRef.current?.onData(termId, data);
      },
    });
    clientRef.current = client;

    if (initialFragmentCode && resolveDefaultRescueServerUrl()) {
      void client.connect({
        serverUrl: resolveDefaultRescueServerUrl(),
        code: initialFragmentCode,
        viewerLabel: defaultViewerLabel(),
      });
    }

    const wipeNow = () => {
      client.disconnectAndDestroy();
      setCodeInput("");
    };
    window.addEventListener("pagehide", wipeNow);
    window.addEventListener("beforeunload", wipeNow);

    return () => {
      window.removeEventListener("pagehide", wipeNow);
      window.removeEventListener("beforeunload", wipeNow);
      client.disconnectAndDestroy();
      if (clientRef.current === client) {
        clientRef.current = null;
      }
    };
  }, [initialFragmentCode]);

  const disconnectAndWipe = () => {
    clientRef.current?.disconnectAndDestroy();
    setCodeInput("");
    setFormError(null);
    setTermMounted(false);
  };

  const resetToIdle = () => {
    clientRef.current?.disconnectAndDestroy();
    setFormError(null);
    setTermMounted(false);
    setSnapshot(EMPTY_SNAPSHOT);
  };

  const toggleLocale = () => {
    setLocale((prev) => (prev === "zh-CN" ? "en" : "zh-CN"));
  };

  if (snapshot.phase === "connected" && clientRef.current) {
    return (
      <div className="rescue-shell">
        <header className="rescue-topbar">
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <strong>{snapshot.hostName || rt("被控设备", locale)}</strong>
            {snapshot.hostPlatform && (
              <span className="rescue-badge">{snapshot.hostPlatform}</span>
            )}
            <span
              className={`rescue-badge ${snapshot.control ? "rescue-badge-green" : "rescue-badge-amber"}`}
            >
              {snapshot.control ? rt("可远控", locale) : rt("仅观看", locale)}
            </span>
            <span
              className="rescue-badge rescue-badge-gold"
              title={
                snapshot.sasCode
                  ? `${rt("安全校验码（SAS）", locale)}: ${snapshot.sasCode}`
                  : undefined
              }
            >
              {rt("端到端加密已就绪", locale)}
              {snapshot.sasCode ? ` · ${snapshot.sasCode}` : ""}
            </span>
            {snapshot.pingMs != null && (
              <span style={{ fontSize: 12, color: "#9ca3af" }}>{snapshot.pingMs} ms</span>
            )}
          </div>

          <div className="rescue-tabs">
            {snapshot.screenSupported && (
              <button
                type="button"
                className={`rescue-btn rescue-btn-sm ${activeTab === "screen" ? "is-active" : ""}`}
                onClick={() => setActiveTab("screen")}
              >
                {rt("远程屏幕", locale)}
              </button>
            )}
            <button
              type="button"
              className={`rescue-btn rescue-btn-sm ${activeTab === "terminal" ? "is-active" : ""}`}
              onClick={() => {
                setActiveTab("terminal");
                setTermMounted(true);
              }}
            >
              {rt("虚拟终端", locale)}
            </button>
          </div>

          <div style={{ marginLeft: "auto", display: "flex", alignItems: "center", gap: 8 }}>
            <button type="button" className="rescue-btn rescue-btn-sm" onClick={toggleLocale}>
              {locale === "zh-CN" ? "EN" : "中文"}
            </button>
            <button
              type="button"
              className="rescue-btn rescue-btn-danger rescue-btn-sm"
              onClick={disconnectAndWipe}
            >
              {rt("断开并销毁密钥", locale)}
            </button>
          </div>
        </header>

        <main className="rescue-workspace">
          {snapshot.screenSupported ? (
            <RescueScreenView
              client={clientRef.current}
              hostPlatform={snapshot.hostPlatform || "linux"}
              control={snapshot.control}
              locale={locale}
              active={activeTab === "screen"}
              registerScreenSink={registerScreenSink}
            />
          ) : (
            activeTab === "screen" && (
              <div className="rescue-center">
                <div className="rescue-card" style={{ textAlign: "center" }}>
                  <p>{rt("被控端不允许或不支持屏幕共享", locale)}</p>
                </div>
              </div>
            )
          )}

          {termMounted && (
            <RescueTerminalView
              client={clientRef.current}
              control={snapshot.control && snapshot.termSupported}
              locale={locale}
              active={activeTab === "terminal"}
              registerTermSink={registerTermSink}
            />
          )}
        </main>
      </div>
    );
  }

  return (
    <div className="rescue-shell">
      <div className="rescue-center">
        <div className="rescue-card">
          <div className="rescue-brand">
            <div>
              <div className="rescue-brand-title">
                <span>P2PCLI Rescue</span>
              </div>
              <div className="rescue-subtitle">
                {rt("免安装 · WebCrypto 端到端加密 · 关页即毁密钥", locale)}
              </div>
            </div>
            <button type="button" className="rescue-btn rescue-btn-sm" onClick={toggleLocale}>
              {locale === "zh-CN" ? "EN" : "中文"}
            </button>
          </div>

          {snapshot.phase === "awaiting_approval" ? (
            <>
              <div className="rescue-sas-box">
                <div style={{ fontSize: 13, fontWeight: 600 }}>
                  {rt("等待对方确认授权", locale)}
                </div>
                <p style={{ fontSize: 12, color: "#cbd5e1", margin: "8px 0 4px" }}>
                  {rt(
                    "请让被控端主人在弹窗中核对以下 6 位端到端安全校验码并点击允许：",
                    locale,
                  )}
                </p>
                <div className="rescue-sas-code">{snapshot.sasCode}</div>
                {snapshot.hostName && (
                  <div style={{ marginTop: 8, fontSize: 12, color: "#cbd5e1" }}>
                    {rt("被控设备", locale)}: <strong>{snapshot.hostName}</strong>
                    {snapshot.hostPlatform ? ` (${snapshot.hostPlatform})` : ""}
                  </div>
                )}
              </div>
              <button
                type="button"
                className="rescue-btn rescue-btn-danger"
                onClick={disconnectAndWipe}
              >
                {rt("取消等待并销毁密钥", locale)}
              </button>
            </>
          ) : snapshot.phase === "connecting" || snapshot.phase === "handshaking" ? (
            <div style={{ padding: "18px 0", textAlign: "center" }}>
              <p style={{ margin: "0 0 14px", fontSize: 14 }}>
                {snapshot.phase === "connecting"
                  ? rt("正在连接中继…", locale)
                  : rt("正在执行端到端密钥握手…", locale)}
              </p>
              <button
                type="button"
                className="rescue-btn rescue-btn-danger"
                onClick={disconnectAndWipe}
              >
                {rt("取消等待并销毁密钥", locale)}
              </button>
            </div>
          ) : (
            <form
              style={{ display: "flex", flexDirection: "column", gap: 14 }}
              onSubmit={(e) => {
                e.preventDefault();
                startConnect(codeInput, serverUrl, viewerLabel);
              }}
            >
              {(snapshot.phase === "error" || snapshot.phase === "closed" || formError) && (
                <div className="rescue-alert">
                  {formError || snapshot.reason || rt("已断开或会话已结束", locale)}
                </div>
              )}

              <div className="rescue-field">
                <label className="rescue-label" htmlFor="rescue-code-input">
                  {rt("救援口令（12 位，自动忽略横杠）", locale)}
                </label>
                <input
                  id="rescue-code-input"
                  className="rescue-input rescue-code-input"
                  type="text"
                  autoComplete="off"
                  autoCorrect="off"
                  autoCapitalize="characters"
                  spellCheck={false}
                  autoFocus
                  placeholder={rt("例如：XXXX-XXXX-XXXX", locale)}
                  value={codeInput}
                  onChange={(e) => {
                    setFormError(null);
                    setCodeInput(e.target.value);
                  }}
                />
              </div>

              <button
                type="button"
                className="rescue-btn rescue-btn-sm"
                style={{ alignSelf: "flex-start" }}
                onClick={() => setShowAdvanced((v) => !v)}
              >
                {rt("高级设置：修改中继服务器 / 昵称", locale)}
              </button>

              {showAdvanced && (
                <>
                  <div className="rescue-field">
                    <label className="rescue-label" htmlFor="rescue-server-input">
                      {rt("救援中继服务器地址", locale)}
                    </label>
                    <input
                      id="rescue-server-input"
                      className="rescue-input"
                      type="url"
                      autoComplete="off"
                      placeholder={rt("与托管页同源（自动识别）", locale)}
                      value={serverUrl}
                      onChange={(e) => setServerUrl(e.target.value)}
                    />
                  </div>
                  <div className="rescue-field">
                    <label className="rescue-label" htmlFor="rescue-label-input">
                      {rt("你的设备标识（可选，仅发给对方弹窗展示）", locale)}
                    </label>
                    <input
                      id="rescue-label-input"
                      className="rescue-input"
                      type="text"
                      autoComplete="off"
                      placeholder={rt("例如：应急浏览器", locale)}
                      value={viewerLabel}
                      onChange={(e) => setViewerLabel(e.target.value)}
                    />
                  </div>
                </>
              )}

              <div style={{ display: "flex", gap: 8 }}>
                <button type="submit" className="rescue-btn rescue-btn-primary" style={{ flex: 1 }}>
                  {snapshot.phase === "error" || snapshot.phase === "closed"
                    ? rt("返回重连", locale)
                    : rt("立即连接", locale)}
                </button>
                {(snapshot.phase === "error" || snapshot.phase === "closed") && (
                  <button type="button" className="rescue-btn" onClick={resetToIdle}>
                    {rt("清除状态", locale)}
                  </button>
                )}
              </div>
            </form>
          )}

          <div className="rescue-security-note">
            {rt(
              "安全承诺：所有口令与会话密钥仅存当前页面内存，关闭标签页后立即销毁，不在本机留存任何缓存或连接历史。",
              locale,
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
