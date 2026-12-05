// Monaco 只在第一次打开编辑器时才加载（十几 MB 的脚本），不拖慢软件启动。
import * as monaco from "monaco-editor";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import TsWorker from "monaco-editor/languages/features/typescript/ts.worker.js?worker";
import JsonWorker from "monaco-editor/languages/features/json/json.worker.js?worker";
import CssWorker from "monaco-editor/languages/features/css/css.worker.js?worker";
import HtmlWorker from "monaco-editor/languages/features/html/html.worker.js?worker";
import { currentTheme, onThemeChange, type AppTheme } from "@/lib/theme";

// 自己建 worker：Monaco 默认用 blob: 地址起 worker，会被软件的内容安全策略挡住
self.MonacoEnvironment = {
  getWorker(_id: string, label: string) {
    if (label === "typescript" || label === "javascript") return new TsWorker();
    if (label === "json") return new JsonWorker();
    if (label === "css" || label === "scss" || label === "less") return new CssWorker();
    if (label === "html" || label === "handlebars" || label === "razor") return new HtmlWorker();
    return new EditorWorker();
  },
};

// 编辑器里只有单个文件，没有整个项目和依赖：类型检查会把每个 import 都标成找不到，“已弃用”之类的提示也不准，只留语法错误
for (const defaults of [monaco.typescript.typescriptDefaults, monaco.typescript.javascriptDefaults]) {
  defaults.setDiagnosticsOptions({ noSemanticValidation: true, noSuggestionDiagnostics: true, noSyntaxValidation: false });
}

/** 编辑器配色跟着界面主题走：每个主题注册一份，换主题时整个窗口的编辑器一起换 */
function defineEditorTheme(theme: AppTheme): string {
  const name = `p2pcli-${theme.id}-${theme.mode}`;
  const c = theme.editor;
  monaco.editor.defineTheme(name, {
    base: c.base,
    inherit: true,
    rules: [],
    colors: {
      "editor.background": c.background,
      "editorGutter.background": c.background,
      "minimap.background": c.background,
      "editor.lineHighlightBackground": c.lineHighlight,
      "editorLineNumber.foreground": c.lineNumber,
      "editorLineNumber.activeForeground": c.lineNumberActive,
      "editorWidget.background": c.widget,
      "editorWidget.border": c.widgetBorder,
    },
  });
  return name;
}

/** 新建编辑器时用的主题名 */
export function editorThemeName(): string {
  return defineEditorTheme(currentTheme());
}

onThemeChange((theme) => monaco.editor.setTheme(defineEditorTheme(theme)));

/** 按文件名挑语言：先看完整文件名（Dockerfile、Makefile），再看扩展名 */
export function languageFor(name: string): string {
  const lower = name.toLowerCase();
  let best: { id: string; length: number } | null = null;
  for (const language of monaco.languages.getLanguages()) {
    if (language.filenames?.some((f) => f.toLowerCase() === lower)) return language.id;
    for (const ext of language.extensions ?? []) {
      if (lower.endsWith(ext.toLowerCase()) && (!best || ext.length > best.length)) best = { id: language.id, length: ext.length };
    }
  }
  return best?.id ?? "plaintext";
}

export { monaco };
