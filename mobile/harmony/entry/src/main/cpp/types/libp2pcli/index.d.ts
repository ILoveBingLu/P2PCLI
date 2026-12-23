// Rust 库（crates/harmony-ffi）导出给 ArkTS 的接口。数据都是 JSON 字符串，结构见 ets/common/Model.ets。
// 会等网络的方法返回 Promise；出错时 Error.message 也是 JSON：{"kind":"rejected","reason":"need_password","detail":"…"}

/** 启动：读身份、连牵线服务器、开始局域网发现。config 是 MobileConfig 的 JSON；onEvent 收后台变化（AppEvent 的 JSON） */
export const start: (config: string, onEvent: (event: string) => void) => Promise<P2p>;
/** 把对方电脑上的路径变成能直接贴进命令行的样子（带空格的加引号）；platform 是对方的系统，windows 用 PowerShell 的写法 */
export const shellQuote: (path: string, platform: string) => string;
/** 扫出来的不是 P2PCLI 的二维码时返回 null；是的话返回 PairInfo 的 JSON */
export const parsePairLink: (text: string) => string | null;
/** 是不是别人分享的会话（p2pcli://share?...，一段话里能找到就算）：是的话整段交给 connect */
export const isShareLink: (text: string) => boolean;
/** 是不是中继口令（p2pcli://relay?...，一段话里能找到就算） */
export const isRelayLink: (text: string) => boolean;
/** 解析中继口令，返回 MobileRelay 的 JSON；不是中继口令时抛错 */
export const parseRelayLinkText: (text: string) => string;
/** 把一个中继（MobileRelay 的 JSON）做成分享口令 */
export const relayShareLink: (relay: string) => string;

export class P2p {
  overview(): string;
  scanNearby(): Promise<string>;
  /** target 是设备码、公钥，或者整段会话分享链接（不用密码）。返回 Connected 的 JSON */
  connect(target: string, password: string | null): Promise<string>;
  disconnect(connId: number): void;
  listSessions(connId: number): Promise<string>;
  endSession(connId: number, sessionId: string): Promise<void>;
  /** 对方电脑能不能分享会话：版本太旧、或者本机自己就是靠分享连上的，都是假 */
  supportsSessionShare(connId: number): boolean;
  /** 分享自己开的一个会话，返回 ShareLinkView 的 JSON：链接只能用一次、10 分钟内有效 */
  shareSession(connId: number, sessionId: string): Promise<string>;
  /** 这个会话的分享：SessionShareView 数组的 JSON */
  sessionShares(connId: number, sessionId: string): Promise<string>;
  /** 取消一条分享：正在用的设备马上断开，没用的链接作废 */
  revokeSessionShare(connId: number, sessionId: string, shareId: string): Promise<void>;
  chooseAgentOption(connId: number, sessionId: string, approvalId: string, optionId: number): Promise<void>;
  installedAgents(connId: number, refresh: boolean): Promise<string>;
  launchAgent(connId: number, sessionId: string, kind: string, allowBypass: boolean): Promise<void>;
  listDir(connId: number, path: string): Promise<string>;
  changeDir(connId: number, sessionId: string, path: string): Promise<void>;
  openTerminal(connId: number, sessionId: string | null, cols: number, rows: number,
    onOutput: (data: Uint8Array) => void, onClosed: (info: string) => void): Promise<Terminal>;
  sendFiles(target: string, paths: string[]): string;
  transfers(): string;
  respondFiles(id: number, accept: boolean): void;
  setDeviceRemark(endpointId: string, remark: string): void;
  setSessionRemark(endpointId: string, sessionId: string, remark: string): void;
  requestTrust(connId: number): Promise<void>;
  pushSubscribe(connId: number, sub: string | null): Promise<void>;
  forgetDevice(endpointId: string): void;
  refreshDevices(): void;
  settings(): string;
  saveSettings(settings: string): Promise<void>;
  /** 中继页：MobileRelayPool 的 JSON */
  relayPool(): string;
  /** 保存自己的中继列表并马上生效；entries 是 MobileRelay 数组的 JSON */
  saveRelayPool(includeOfficial: boolean, entries: string): Promise<void>;
  /** 导入一个中继口令（扫码、粘贴），返回导入的 MobileRelay 的 JSON */
  importRelayLink(text: string): Promise<string>;
  /** 测一遍中继：MobileRelayProbe 数组的 JSON */
  probeRelays(): Promise<string>;
  /** 检测手机自己的网络，要几秒：NetCheck 的 JSON */
  checkNetwork(): Promise<string>;
  /** 不用某个共享来的中继了 */
  removeSharedRelay(url: string): Promise<boolean>;
  shutdown(): void;
  /** 对方能不能远程控制（新版本的 macOS、Windows） */
  supportsScreen(connId: number): boolean;
  /** 连接详情：ConnStatsView 的 JSON。连接已经断开时抛错 */
  connStats(connId: number): string;
  /** 开始看对方的画面，对方点了同意才返回。quality：sharp | balanced | smooth。
   *  onEvent 收状态（ScreenEvent 的 JSON）；画面不经过 ArkTS，Rust 直接解码画到 setSurface 给的 XComponent 上 */
  openScreen(connId: number, quality: string, onEvent: (event: string) => void): Promise<ScreenSession>;
}

/** 一路正在看的远程画面 */
export class ScreenSession {
  /** ScreenStartedView 的 JSON */
  started(): string;
  /** XComponent 的 Surface 建好了（surfaceId）或者没了（null） */
  setSurface(surfaceId: string | null): void;
  /** 键鼠事件：ScreenInput 的 JSON，比如 {"k":"move","x":0.5,"y":0.5} */
  send(input: string): void;
  typeText(text: string, modifiers: string[]): void;
  tapKey(code: string, modifiers: string[]): void;
  switchDisplay(display: string): void;
  setQuality(quality: string): void;
  /** 开声音：对方电脑这才开始抓系统声音。onPcm 收约 20 毫秒一段的 PCM（48 kHz、立体声、左右交错的 16 位整数）；
   *  onClosed 收 {"reason":…}：声音断了（reason 有值是出错或连接断了），自己 stopAudio 时不回调。对方传不了声音时抛错 */
  startAudio(onPcm: (pcm: Int16Array) => void, onClosed: (info: string) => void): void;
  /** 关声音：对方电脑停止抓声音 */
  stopAudio(): void;
  /** 切回前台：解码器重来，要一个关键帧 */
  resume(): void;
  stop(): void;
}

export class Terminal {
  sessionId(): string;
  write(data: Uint8Array): void;
  writeText(text: string): void;
  resize(cols: number, rows: number): void;
  detach(): void;
}
