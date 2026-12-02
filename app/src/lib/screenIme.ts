/**
 * 远控透明内嵌 IME 组字状态机：
 * 统一处理 Chromium（WebView2：compositionend 先于 insertFromComposition input）
 * 与 WebKit（WKWebView：input[isComposing=true] 先于 compositionend）的差异，
 * 确保中文词组和标点只通过 InputEvent::Text 发送一次，取消组字时不误发拼音。
 */

export interface ImeStepResult {
  composing: boolean;
  text: string;
  commit: string | null;
  clearInput: boolean;
}

export interface ImeInputEvent {
  data: string | null;
  value: string;
  isComposing: boolean;
  inputType?: string;
}

export interface ImeKeyCheck {
  key: string;
  code: string;
  keyCode?: number;
  isComposing?: boolean;
  ctrlKey: boolean;
  metaKey: boolean;
  altKey: boolean;
}

export class ScreenImeController {
  private composing = false;
  private text = "";
  private justEnded = false;
  private lastEndedData = "";

  onCompositionStart(initialData = ""): ImeStepResult {
    this.composing = true;
    this.justEnded = false;
    this.lastEndedData = "";
    this.text = initialData;
    return { composing: true, text: this.text, commit: null, clearInput: false };
  }

  onCompositionUpdate(data: string): ImeStepResult {
    this.composing = true;
    this.text = data;
    return { composing: true, text: this.text, commit: null, clearInput: false };
  }

  onCompositionEnd(data: string, inputValue = ""): ImeStepResult {
    this.composing = false;
    const committed = data || inputValue;
    this.text = "";
    if (committed) {
      this.justEnded = true;
      this.lastEndedData = committed;
      return { composing: false, text: "", commit: committed, clearInput: true };
    }
    this.justEnded = false;
    this.lastEndedData = "";
    return { composing: false, text: "", commit: null, clearInput: true };
  }

  onInput(ev: ImeInputEvent): ImeStepResult {
    if (ev.isComposing || this.composing) {
      this.composing = true;
      this.text = ev.value || ev.data || "";
      return { composing: true, text: this.text, commit: null, clearInput: false };
    }
    const data = ev.data ?? "";
    if (this.justEnded) {
      this.justEnded = false;
      const isTrailingComposition =
        ev.inputType === "insertCompositionText" ||
        ev.inputType === "insertFromComposition" ||
        (data === this.lastEndedData && (ev.value === "" || ev.value === this.lastEndedData));
      this.lastEndedData = "";
      if (isTrailingComposition) {
        this.text = "";
        return { composing: false, text: "", commit: null, clearInput: true };
      }
    }
    const direct = ev.value || data;
    this.text = "";
    return {
      composing: false,
      text: "",
      commit: direct || null,
      clearInput: true,
    };
  }

  /** 判断 keydown 是否应交给本地中文输入法处理，而不是拦截成物理按键发给远端 */
  shouldLetImeHandleKeyDown(ev: ImeKeyCheck, inlineImeEnabled: boolean): boolean {
    if (!inlineImeEnabled) return false;
    if (this.composing) return true;
    if (ev.ctrlKey || ev.metaKey || ev.altKey) return false;
    if (ev.isComposing || ev.key === "Process" || ev.keyCode === 229) return true;
    if (ev.key.length === 1 && ev.key.charCodeAt(0) > 0x7f) return true;
    return false;
  }

  reset(): ImeStepResult {
    this.composing = false;
    this.text = "";
    this.justEnded = false;
    this.lastEndedData = "";
    return { composing: false, text: "", commit: null, clearInput: true };
  }
}
