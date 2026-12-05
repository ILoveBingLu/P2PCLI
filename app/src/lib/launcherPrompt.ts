/** 与被控端 launchers::empty_prompt 一致；未知提示符保守地不快捷启动。 */
export function emptyShellPrompt(line: string): boolean {
  const text = line.trim();
  const mark = text.slice(-1);
  if (!mark || !"$#%❯➜>".includes(mark)) return false;
  const prefix = text.slice(0, -1).trim();
  if (/[$#%❯➜>]/u.test(prefix)) return false;
  const core = prefix.replace(/^(?:\([^()\s]+\)(?:\s+|$))+/, "").trim();
  if (mark === ">") return core.startsWith("PS ") || core.includes("@") || /^[A-Za-z]:[\\/]/.test(core);
  return (
    !core
    || core.includes("@")
    || (core.startsWith("[") && core.endsWith("]"))
    || core.startsWith("/")
    || core.startsWith("~")
    || /^[A-Za-z]:[\\/]/.test(core)
    || /^(?:sh|bash|zsh|dash|ash|ksh|fish|csh|tcsh|pwsh)-\d+(?:\.\d+)*$/i.test(core)
    || ((mark === "❯" || mark === "➜") && core.length <= 120 && !/[?!,;"'=|&]/.test(core))
  );
}

/** 识别仅包含终端自身协议应答（如 CPR 光标回报、DA 设备属性、Focus 事件、OSC 配色回报）的数据，避免误当成用户按键输入。 */
export function isTerminalProtocolReply(data: string): boolean {
  if (!data) return false;
  return /^(?:\x1b\[\??\d+(?:;\d+)*R|\x1b\[\??\d+n|\x1b\[[?>=][\d;]*c|\x1b\[\??\d+;\d+\$y|\x1b\[[48];\d+;\d+t|\x1b\[[IO]|\x1b\](?:4|10|11|12);[^\x07\x1b]*(?:\x07|\x1b\\)|\x1bP[^\x1b]*\x1b\\)+$/.test(data);
}

/** 光标右侧若全为空白，或相隔至少 4 个空格才出现右对齐提示符（RPROMPT），仍视为空提示符。 */
export function isRightPromptOnly(after: string): boolean {
  return !after.trim() || /^ {4,}\S/.test(after);
}

/** 本地输入发生后，在收到变化的终端画面前，不能使用旧提示符启动。 */
export function promptGuard() {
  let blocked: string | null = null;
  return {
    input(signature: string) { blocked = signature; },
    ready(signature: string, empty: boolean) {
      if (blocked === signature) return false;
      blocked = null;
      return empty;
    },
  };
}
