import { useCallback, useEffect, useRef, useState } from "react";
import { LoaderCircle } from "lucide-react";
import { Tabs } from "@heroui/react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Field, FieldLabel } from "@/components/ui/field";
import { Input } from "@/components/ui/input";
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
  // 只在打开时算一次：链接里的 # 片段（口令、服务器）马上会从地址栏擦掉
  const [initialServer] = useState<string>(() => resolveDefaultRescueServerUrl());
  const [serverUrl, setServerUrl] = useState<string>(initialServer);
  const [viewerLabel, setViewerLabel] = useState<string>(() => defaultViewerLabel());
  const [showAdvanced, setShowAdvanced] = useState<boolean>(
    () => !initialServer,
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

    if (initialFragmentCode && initialServer) {
      void client.connect({
        serverUrl: initialServer,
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
  }, [initialFragmentCode, initialServer]);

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

  const langButton = (
    <Button variant="ghost" size="sm" onClick={toggleLocale}>
      {locale === "zh-CN" ? "EN" : "中文"}
    </Button>
  );
  const ended = snapshot.phase === "error" || snapshot.phase === "closed";

  if (snapshot.phase === "connected" && clientRef.current) {
    return (
      <div className="rescue-shell">
        <header className="flex shrink-0 flex-wrap items-center gap-2 border-b border-border bg-surface px-3 py-2">
          <div className="flex flex-wrap items-center gap-2">
            <strong className="text-sm">{snapshot.hostName || rt("被控设备", locale)}</strong>
            {snapshot.hostPlatform && <Badge variant="secondary">{snapshot.hostPlatform}</Badge>}
            <Badge variant={snapshot.control ? "success" : "warning"}>
              {snapshot.control ? rt("可远控", locale) : rt("仅观看", locale)}
            </Badge>
            <Badge variant="outline">
              <span title={snapshot.sasCode ? `${rt("安全校验码（SAS）", locale)}: ${snapshot.sasCode}` : undefined}>
                {rt("端到端加密已就绪", locale)}
                {snapshot.sasCode ? ` · ${snapshot.sasCode}` : ""}
              </span>
            </Badge>
            {snapshot.pingMs != null && <span className="text-xs text-muted-foreground">{snapshot.pingMs} ms</span>}
          </div>

          <Tabs
            selectedKey={activeTab}
            onSelectionChange={(key) => {
              const tab = key === "terminal" ? "terminal" : "screen";
              setActiveTab(tab);
              if (tab === "terminal") setTermMounted(true);
            }}
          >
            <Tabs.ListContainer>
              <Tabs.List aria-label={rt("远程屏幕", locale)}>
                {snapshot.screenSupported && (
                  <Tabs.Tab id="screen">
                    {rt("远程屏幕", locale)}
                    <Tabs.Indicator />
                  </Tabs.Tab>
                )}
                <Tabs.Tab id="terminal">
                  {rt("虚拟终端", locale)}
                  <Tabs.Indicator />
                </Tabs.Tab>
              </Tabs.List>
            </Tabs.ListContainer>
          </Tabs>

          <div className="ml-auto flex items-center gap-2">
            {langButton}
            <Button variant="destructive" size="sm" onClick={disconnectAndWipe}>
              {rt("断开并销毁密钥", locale)}
            </Button>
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
              <div className="flex flex-1 items-center justify-center p-5">
                <Card className="w-full max-w-md p-6 text-center text-sm">{rt("被控端不允许或不支持屏幕共享", locale)}</Card>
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
      <div className="flex flex-1 items-center justify-center overflow-auto p-5">
        <Card className="flex w-full max-w-[480px] flex-col gap-4 p-6 shadow-2xl">
          <div className="flex items-start justify-between gap-3">
            <div>
              <div className="text-lg font-semibold">P2PCLI Rescue</div>
              <div className="mt-1 text-xs text-muted-foreground">
                {rt("免安装 · WebCrypto 端到端加密 · 关页即毁密钥", locale)}
              </div>
            </div>
            {langButton}
          </div>

          {snapshot.phase === "awaiting_approval" ? (
            <>
              <div className="rounded-xl border border-border bg-muted-surface/50 p-4">
                <div className="text-sm font-semibold">{rt("等待对方确认授权", locale)}</div>
                <p className="mt-2 mb-1 text-xs text-muted-foreground">
                  {rt("请让被控端主人在弹窗中核对以下 6 位端到端安全校验码并点击允许：", locale)}
                </p>
                <div className="font-mono text-3xl font-semibold tracking-[0.3em] text-accent">{snapshot.sasCode}</div>
                {snapshot.hostName && (
                  <div className="mt-2 text-xs text-muted-foreground">
                    {rt("被控设备", locale)}: <strong className="text-foreground">{snapshot.hostName}</strong>
                    {snapshot.hostPlatform ? ` (${snapshot.hostPlatform})` : ""}
                  </div>
                )}
              </div>
              <Button variant="destructive" onClick={disconnectAndWipe}>
                {rt("取消等待并销毁密钥", locale)}
              </Button>
            </>
          ) : snapshot.phase === "connecting" || snapshot.phase === "handshaking" ? (
            <div className="flex flex-col items-center gap-3 py-4 text-center">
              <p className="flex items-center gap-2 text-sm">
                <LoaderCircle className="size-4 animate-spin" />
                {snapshot.phase === "connecting" ? rt("正在连接中继…", locale) : rt("正在执行端到端密钥握手…", locale)}
              </p>
              <Button variant="destructive" onClick={disconnectAndWipe}>
                {rt("取消等待并销毁密钥", locale)}
              </Button>
            </div>
          ) : (
            <form
              className="flex flex-col gap-3.5"
              onSubmit={(e) => {
                e.preventDefault();
                startConnect(codeInput, serverUrl, viewerLabel);
              }}
            >
              {(ended || formError) && (
                <Alert variant="destructive" className="border border-destructive/40 bg-destructive/10">
                  <AlertDescription className="text-destructive">{formError || snapshot.reason || rt("已断开或会话已结束", locale)}</AlertDescription>
                </Alert>
              )}

              <Field>
                <FieldLabel htmlFor="rescue-code-input">{rt("救援口令（12 位，自动忽略横杠）", locale)}</FieldLabel>
                <Input
                  variant="secondary"
                  id="rescue-code-input"
                  className="text-center font-mono text-lg tracking-[0.2em] uppercase"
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
              </Field>

              <Button variant="ghost" size="sm" className="self-start" onClick={() => setShowAdvanced((v) => !v)}>
                {rt("高级设置：修改中继服务器 / 昵称", locale)}
              </Button>

              {showAdvanced && (
                <>
                  <Field>
                    <FieldLabel htmlFor="rescue-server-input">{rt("救援中继服务器地址", locale)}</FieldLabel>
                    <Input
                      variant="secondary"
                      id="rescue-server-input"
                      type="url"
                      autoComplete="off"
                      placeholder={rt("与托管页同源（自动识别）", locale)}
                      value={serverUrl}
                      onChange={(e) => setServerUrl(e.target.value)}
                    />
                  </Field>
                  <Field>
                    <FieldLabel htmlFor="rescue-label-input">{rt("你的设备标识（可选，仅发给对方弹窗展示）", locale)}</FieldLabel>
                    <Input
                      variant="secondary"
                      id="rescue-label-input"
                      type="text"
                      autoComplete="off"
                      placeholder={rt("例如：应急浏览器", locale)}
                      value={viewerLabel}
                      onChange={(e) => setViewerLabel(e.target.value)}
                    />
                  </Field>
                </>
              )}

              <div className="flex gap-2">
                <Button type="submit" className="flex-1">
                  {ended ? rt("返回重连", locale) : rt("立即连接", locale)}
                </Button>
                {ended && (
                  <Button variant="outline" onClick={resetToIdle}>
                    {rt("清除状态", locale)}
                  </Button>
                )}
              </div>
            </form>
          )}

          <p className="border-t border-border pt-3 text-xs leading-relaxed text-muted-foreground">
            {rt(
              "安全承诺：所有口令与会话密钥仅存当前页面内存，关闭标签页后立即销毁，不在本机留存任何缓存或连接历史。",
              locale,
            )}
          </p>
        </Card>
      </div>
    </div>
  );
}
