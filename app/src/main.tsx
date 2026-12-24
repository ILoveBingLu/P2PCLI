import React, { lazy, Suspense, useEffect } from "react";
import ReactDOM from "react-dom/client";
import { useTranslation } from "react-i18next";
import App from "./App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import "./styles.css";
import { syncOsLocale } from "./i18n";
import { startSelftest } from "./selftest";
import { isMobile } from "./lib/platform";
import { initTheme } from "./lib/theme";
import { markHiddenWindow } from "./lib/hiddenWindow";

// 手机的样式都挂在 html[data-mobile] 下面
if (isMobile) document.documentElement.dataset.mobile = "";
// 先挂上主题颜色再渲染，免得一闪默认色。手机端和远程画面窗口固定深色
initTheme({ forceDark: isMobile || new URLSearchParams(location.search).get("window") === "screen" });
markHiddenWindow();

// 代码编辑器的单独窗口（index.html?window=editor）只渲染编辑器，主窗口照旧
const isEditorWindow = new URLSearchParams(location.search).get("window") === "editor";
const EditorWindow = lazy(() => import("./components/editor/EditorWindow"));
// 远程画面的单独窗口（index.html?window=screen）
const isScreenWindow = new URLSearchParams(location.search).get("window") === "screen";
const ScreenWindow = lazy(() => import("./components/ScreenWindow"));
// 远程网页的单独窗口（index.html?window=web）
const isWebWindow = new URLSearchParams(location.search).get("window") === "web";
const WebWindow = lazy(() => import("./components/webwindow/WebWindow"));
// 手机端是另一套界面（mobile/），桌面的 App 不在手机上用
const MobileApp = lazy(() => import("./mobile/MobileApp"));

function LocaleRoot({ children }: { children: React.ReactNode }) {
  const { i18n } = useTranslation();
  useEffect(() => {
    document.documentElement.lang = i18n.resolvedLanguage ?? i18n.language;
  }, [i18n, i18n.language, i18n.resolvedLanguage]);
  return children;
}

void (async () => {
  await Promise.race([
    syncOsLocale(),
    new Promise((resolve) => setTimeout(resolve, 400)),
  ]);
  ReactDOM.createRoot(document.getElementById("root")!).render(
    <React.StrictMode>
      <LocaleRoot>
        {/* 哪里渲染出错都显示出错信息，不再整窗黑屏 */}
        <ErrorBoundary>
          {isEditorWindow ? <Suspense fallback={null}><EditorWindow /></Suspense>
            : isScreenWindow ? <Suspense fallback={null}><ScreenWindow /></Suspense>
            : isWebWindow ? <Suspense fallback={null}><WebWindow /></Suspense>
            : isMobile ? <Suspense fallback={null}><MobileApp /></Suspense>
            : <App />}
        </ErrorBoundary>
      </LocaleRoot>
    </React.StrictMode>,
  );
  if (!isEditorWindow && !isScreenWindow && !isWebWindow) startSelftest();
})();
