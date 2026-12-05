// 免安装临时浏览器救援端专属双语字典（仅基于浏览器语言内存态，绝不读写浏览器持久化存储，且不使用 t()/tr() 命名以免与桌面端检查混淆）。

export type RescueLocale = "zh-CN" | "en";

export function detectInitialRescueLocale(): RescueLocale {
  if (typeof navigator === "undefined") return "zh-CN";
  return navigator.language.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
}

const EN_MAP: Record<string, string> = {
  "P2PCLI 临时浏览器救援端": "P2PCLI Temporary Browser Rescue",
  "免安装 · WebCrypto 端到端加密 · 关页即毁密钥": "Zero-Install · WebCrypto E2E Encrypted · Ephemeral Keys",
  "请输入 12 位临时救援口令": "Enter 12-character rescue passcode",
  "救援口令（12 位，自动忽略横杠）": "Rescue Passcode (12 chars, dashes ignored)",
  "例如：XXXX-XXXX-XXXX": "e.g. XXXX-XXXX-XXXX",
  "立即连接": "Connect",
  "正在连接中继…": "Connecting to relay…",
  "正在执行端到端密钥握手…": "Performing E2E key exchange…",
  "等待对方确认授权": "Waiting for Host Approval",
  "请让被控端主人在弹窗中核对以下 6 位端到端安全校验码并点击允许：": "Ask the host to verify this 6-digit E2E security code in the popup and click Allow:",
  "安全校验码（SAS）": "Security Verification Code (SAS)",
  "被控设备": "Remote Host",
  "救援中继服务器地址": "Rescue Relay Server URL",
  "与托管页同源（自动识别）": "Same origin as this page (auto)",
  "高级设置：修改中继服务器 / 昵称": "Advanced: Relay Server / Viewer Label",
  "你的设备标识（可选，仅发给对方弹窗展示）": "Viewer label (optional, shown on host popup)",
  "例如：应急浏览器": "e.g. Emergency Browser",
  "取消等待并销毁密钥": "Cancel & Wipe Keys",
  "断开并销毁密钥": "Disconnect & Wipe Keys",
  "远程屏幕": "Remote Screen",
  "虚拟终端": "Terminal",
  "仅观看": "View Only",
  "可远控": "Interactive",
  "端到端加密已就绪": "E2E Encrypted",
  "已断开或会话已结束": "Session Ended or Disconnected",
  "返回重连": "Reconnect",
  "清除状态": "Clear",
  "安全承诺：所有口令与会话密钥仅存当前页面内存，关闭标签页后立即销毁，不在本机留存任何缓存或连接历史。": "Zero persistence: Passcodes and session keys exist only in page memory and are destroyed immediately when you close this tab.",
  "正在请求开启远程屏幕…": "Requesting remote screen stream…",
  "当前浏览器不支持 WebCodecs VideoDecoder，无法解码视频画面，但你仍可使用「虚拟终端」标签页进行命令行救火。": "This browser lacks WebCodecs VideoDecoder support. Video streaming is unavailable, but you can still use the Virtual Terminal tab.",
  "清晰": "Sharp",
  "画质": "Quality",
  "均衡": "Balanced",
  "流畅": "Smooth",
  "适应": "Fit",
  "原始像素 1:1": "1:1 Native",
  "快捷指令": "Shortcuts",
  "发送文字": "Send Text",
  "在这里输入要发送到对方电脑的文本（回车发送）": "Type text to send to remote host (Enter to send)",
  "发送": "Send",
  "全屏": "Fullscreen",
  "退出全屏": "Exit Fullscreen",
  "发送 Ctrl+Alt+Del": "Send Ctrl+Alt+Del",
  "发送 Esc": "Send Esc",
  "切换窗口": "Switch Window",
  "任务管理器 / 强退": "Task Manager / Force Quit",
  "终端中断 (Ctrl+C)": "Interrupt (Ctrl+C)",
  "画面已结束": "Screen stream ended",
  "重新连接画面": "Restart Screen",
  "对方当前只允许观看画面": "Host granted view-only access",
  "暂无画面（对方显示器可能处于休眠或锁屏中，尝试点击或按键唤醒）": "No video frame yet (host display may be asleep; try moving mouse or pressing a key)",
  "本次救援以【仅观看】模式建立，被控端未开放虚拟终端权限。": "This rescue session is View-Only. The host did not grant virtual terminal access.",
  "正在启动远端虚拟终端…": "Starting remote PTY shell…",
  "虚拟终端已退出": "Terminal session exited",
  "退出码：{{code}}": "Exit code: {{code}}",
  "重新打开终端": "Reopen Terminal",
  "屏幕：": "Display: ",
  "{{fps}} fps": "{{fps}} fps",
  "被控端不允许或不支持屏幕共享": "Host does not support screen sharing",
  "口令格式不对，请检查是否为 12 位字符（不含 0/1/O/I）": "Invalid passcode format: expected 12 chars (excluding 0/1/O/I)",
  "请输入中继服务器地址（例如 https://relay.example.com）": "Please enter relay server URL (e.g. https://relay.example.com)",
};

export function rt(
  zhText: string,
  locale: RescueLocale,
  vars?: Record<string, string | number>,
): string {
  const base = locale === "en" ? (EN_MAP[zhText] ?? zhText) : zhText;
  if (!vars) return base;
  return base.replace(/\{\{(\w+)\}\}/g, (_, k) => String(vars[k] ?? ""));
}
