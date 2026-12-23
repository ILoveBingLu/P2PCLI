import { bundleManager, common, Want } from '@kit.AbilityKit';
import { deviceInfo } from '@kit.BasicServicesKit';
import { promptAction } from '@kit.ArkUI';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { webview } from '@kit.ArkWeb';
import { pasteboard } from '@kit.BasicServicesKit';
import { preferences } from '@kit.ArkData';
import { fileIo as fs, fileUri, picker } from '@kit.CoreFileKit';
import p2pcli from 'libp2pcli.so';
import { P2p, Terminal } from 'libp2pcli.so';
import {
  AgentChoiceView, AgentControlView, AgentView, AppEvent, Connected, ConnStatsView, DeviceView, DirListingView, FileRequestView, InstalledAgentView,
  MobileConfig, MobileRelay, MobileRelayPool, MobileRelayProbe, MobileSettings, NetCheck, Overview, PairInfo, parseError, SessionShareView,
  SessionView, SettingsView, ShareLinkView, TransferView
} from './Model';
import { t, tr } from './I18n';
import { relayHost, relayKey } from './Format';
import { Hero } from './Hero';
import { RemoteScreenModel } from './RemoteScreen';
import { PushModel } from './Push';
import { NetWatcher } from './NetWatcher';

/** 一台设备的会话列表；list 为空是还没读到 */
export class SessionsState {
  list: SessionView[] | null = null;
  error: string | null = null;

  constructor(list: SessionView[] | null, error: string | null) {
    this.list = list;
    this.error = error;
  }
}

/** 一条连接上检测到的命令行 AI；list 为空是还没检测完 */
export class AgentsState {
  list: InstalledAgentView[] | null = null;
  error: string | null = null;
  scanning: boolean = false;

  constructor(list: InstalledAgentView[] | null, error: string | null, scanning: boolean) {
    this.list = list;
    this.error = error;
    this.scanning = scanning;
  }
}

/** 连接面板：新连一台设备，或者连某台设备时要填密码 */
@ObservedV2
export class ConnectPrompt {
  /** 已知是哪台设备（从列表里点的）；手输设备码时是空 */
  endpointId: string | null = null;
  name: string | null = null;
  /** 已知的设备码或公钥；手输时用户自己填 */
  target: string = '';
  @Trace error: string | null = null;
}

/** 终端输出最多留多少给重新打开的终端页回放 */
const HISTORY_LIMIT = 512 * 1024;

/**
 * 手机上开着的一个远程终端。画面在终端页的 ArkWeb 里（xterm.js），离开终端页再回来时把攒下的输出重放一遍。
 * 终端第一次知道自己有多大（几列几行）时才真正打开
 */
@ObservedV2
export class TermModel {
  readonly key: number;
  readonly endpointId: string;
  /** 断线后在原地接回（revive）时换成新连接的编号 */
  connId: number;
  @Trace sessionId: string | null;
  /** opening | open | closed */
  @Trace state: string = 'opening';
  @Trace note: string | null = null;
  /** 程序退出（终端已结束），不是连接断了 */
  @Trace exited: boolean = false;
  /** 按键条上的 Ctrl、Alt：按一下，下一个键带上它 */
  @Trace ctrl: boolean = false;
  @Trace alt: boolean = false;
  /** 正在切 AI 的哪一项（model、effort、mode）：那个按钮转圈，别的不让点 */
  @Trace switching: string | null = null;
  /** 输入栏里还没发的字：离开终端页再回来还在，上传完的文件路径也填在这里 */
  @Trace draft: string = '';
  /** 输入栏“+”正在传的那一批（传输编号）；传完把对方电脑上的路径填进输入栏 */
  @Trace uploading: string | null = null;
  handle?: Terminal;
  port?: webview.WebMessagePort;
  private history: ArrayBuffer[] = [];
  private historySize: number = 0;
  private opening: boolean = false;
  private opener: TermOpener;
  /** 第几次打开：原地接回一次加一，旧连接上迟到的输出、关闭通知都不认 */
  private gen: number = 0;
  /** 网页上次量到的大小（列、行）：原地接回时按它打开 */
  private size: number[] | null = null;

  constructor(key: number, endpointId: string, connId: number, sessionId: string | null, opener: TermOpener) {
    this.key = key;
    this.endpointId = endpointId;
    this.connId = connId;
    this.sessionId = sessionId;
    this.opener = opener;
  }

  /** 终端页的网页量好了大小：第一次就打开终端，之后改尺寸 */
  onSize(cols: number, rows: number): void {
    this.size = [cols, rows];
    if (this.handle !== undefined) {
      this.handle.resize(cols, rows);
      return;
    }
    if (this.opening || this.state !== 'opening') {
      return;
    }
    this.open(cols, rows);
  }

  private open(cols: number, rows: number): void {
    this.opening = true;
    const gen = this.gen;
    this.opener(cols, rows, (data: Uint8Array) => {
      if (gen === this.gen) {
        this.output(data);
      }
    }, (info: string) => {
      if (gen === this.gen) {
        this.closed(info);
      }
    }).then((h: Terminal) => {
      // 打开的这会儿又在原地接回了一次：这个作废
      if (gen !== this.gen) {
        h.detach();
        return;
      }
      this.handle = h;
      this.sessionId = h.sessionId();
      this.state = 'open';
    }).catch((e: Error) => {
      if (gen !== this.gen) {
        return;
      }
      this.state = 'closed';
      this.note = tr(parseError(e).detail);
    });
  }

  /** 连接断了又连回来：换上新连接，在原地接回同一个会话，页面不跳。屏幕先清掉，接上后对方会重新画 */
  revive(connId: number, opener: TermOpener): void {
    this.gen++;
    if (this.handle !== undefined) {
      this.handle.detach();
    }
    this.handle = undefined;
    this.connId = connId;
    this.opener = opener;
    this.state = 'opening';
    this.note = null;
    this.exited = false;
    this.opening = false;
    this.history = [];
    this.historySize = 0;
    // ESC c：终端整个复位
    this.output(new Uint8Array([0x1b, 0x63]));
    // 还没量过大小的等 onSize 再开
    if (this.size !== null) {
      this.open(this.size[0], this.size[1]);
    }
  }

  /** 网页换了（重新进终端页）：接上新的消息端口，把之前的输出重放进去 */
  attach(port: webview.WebMessagePort): void {
    this.port = port;
    this.history.forEach((b: ArrayBuffer) => port.postMessageEvent(b));
  }

  detachView(): void {
    this.port = undefined;
  }

  output(data: Uint8Array): void {
    const b = data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength);
    this.history.push(b);
    this.historySize += b.byteLength;
    while (this.historySize > HISTORY_LIMIT && this.history.length > 1) {
      this.historySize -= this.history[0].byteLength;
      this.history.shift();
    }
    if (this.port !== undefined) {
      this.port.postMessageEvent(b);
    }
  }

  closed(info: string): void {
    const v = JSON.parse(info) as ClosedInfo;
    this.handle = undefined;
    this.exited = v.reason === null || v.reason === undefined;
    this.state = 'closed';
    if (v.reason !== null && v.reason !== undefined) {
      this.note = tr(v.reason);
    } else if (v.exit_code !== null && v.exit_code !== undefined) {
      this.note = t('终端视图已结束（退出码 {{code}}）', ['code', v.exit_code]);
    } else {
      this.note = t('终端视图已结束');
    }
  }

  /** 键盘打的字：带上按键条上按下的 Ctrl、Alt 再发出去 */
  input(d: string): void {
    let text = d;
    // 只对打的字生效：终端自己的应答（ESC 开头）不动
    const typed = text.length > 0 && text.length <= 4 && text.charCodeAt(0) !== 0x1b;
    if (typed && this.ctrl) {
      this.ctrl = false;
      if (text.length === 1) {
        const c = text.toUpperCase().charCodeAt(0);
        if (c >= 0x40 && c <= 0x5f) {
          text = String.fromCharCode(c & 0x1f);
        } else if (c === 0x20) {
          text = String.fromCharCode(0);
        }
      }
    }
    if (typed && this.alt) {
      this.alt = false;
      text = '\u001b' + text;
    }
    this.send(text);
  }

  send(text: string): void {
    if (this.handle !== undefined) {
      this.handle.writeText(text);
    }
  }

  /** 粘贴一段再补回车：分开发，有的程序（Claude Code 这些）一起收到会把回车当成粘贴内容 */
  pasteAndEnter(text: string): void {
    this.command({ cmd: 'paste', text: text } as TermCommand);
    setTimeout(() => this.send('\r'), 80);
  }

  /** 给网页发命令：粘贴、方向键、复制、聚焦 */
  command(cmd: TermCommand): void {
    if (this.port !== undefined) {
      this.port.postMessageEvent(JSON.stringify(cmd));
    }
  }

  close(): void {
    if (this.handle !== undefined) {
      this.handle.detach();
    }
    this.handle = undefined;
  }
}

/** 在对方电脑上打开终端：输出、关闭各给一个回调 */
type TermOpener = (cols: number, rows: number, output: (data: Uint8Array) => void,
  closed: (info: string) => void) => Promise<Terminal>;

interface ClosedInfo {
  exit_code?: number | null;
  reason?: string | null;
}

export interface TermCommand {
  cmd: string;
  text?: string;
  dir?: string;
  size?: number;
}

/** 点通知、实况窗要打开的会话：还没连上那台电脑时先记着，连上了再开 */
interface PendingOpen {
  endpointId: string;
  sessionId: string;
}

function sleep(ms: number): Promise<void> {
  return new Promise<void>((resolve: (value: void) => void) => {
    setTimeout(() => resolve(), ms);
  });
}

/** 整个 App 的状态和操作。Rust 那边的接口都在这里调；界面只读这里的状态、调这里的方法 */
@ObservedV2
export class Core {
  /** 整个 App 一个。实例在类定义之后才创建（文件末尾）：静态字段里直接 new 的话，
   *  @ObservedV2 还没套上去，界面感知不到它的变化 */
  static get shared(): Core {
    return sharedCore;
  }
  ctx?: common.UIAbilityContext;
  p2p?: P2p;
  /** 页面：首页是 Navigation 的主页，设备、终端、设置一层层推进去 */
  readonly stack: NavPathStack = new NavPathStack();
  /** 底栏当前主标签：devices | sessions | settings */
  @Trace activeTab: string = 'devices';
  /** starting | ready | failed */
  @Trace startState: string = 'starting';
  @Trace startError: string = '';
  @Trace overview: Overview | null = null;
  @Trace transfers: TransferView[] = [];
  /** 连着的设备：公钥 → 连接 */
  @Trace conns: Map<string, Connected> = new Map();
  /** 各设备的会话列表：公钥 → 列表 */
  @Trace sessions: Map<string, SessionsState> = new Map();
  /** 各连接上装了的 AI：连接编号 → 检测结果（被控端还有五分钟缓存） */
  @Trace agents: Map<number, AgentsState> = new Map();
  @Trace terms: TermModel[] = [];
  /** 正在连哪台设备（公钥）；手输设备码时是 "new" */
  @Trace connecting: string | null = null;
  @Trace connectingName: string | null = null;
  /** 正在连的是别人分享的会话：不用等对方点同意 */
  @Trace openingShare: boolean = false;
  /** 回到前台后正在自己连回去的设备（公钥）：设备页、终端页显示“正在重新连接…” */
  @Trace reconnecting: Set<string> = new Set<string>();
  @Trace prompt: ConnectPrompt | null = null;
  @Trace fileRequest: FileRequestView | null = null;
  @Trace settings: SettingsView | null = null;
  @Trace savingSettings: boolean = false;
  /** 中继：自己的列表、共享来的、官方保底开没开（设置页的摘要和中继页用） */
  @Trace relayPool: MobileRelayPool | null = null;
  /** 最近一次测中继的结果 */
  @Trace relayProbes: MobileRelayProbe[] = [];
  @Trace probingRelays: boolean = false;
  /** 正在保存或导入中继（会换一套网络，连接会断） */
  @Trace savingRelays: boolean = false;
  private probeSeq: number = 0;
  /** 安装包里的版本号（versionName）：只读一次，undefined 是还没读 */
  private bundleVersion: string | null | undefined = undefined;
  /** 正在看的远程画面（全屏盖在最上面） */
  @Trace screen: RemoteScreenModel | null = null;
  private termSeq: number = 1;
  /** App 在前台：这时才隔几秒读会话列表、新开实况窗 */
  private foreground: boolean = false;
  /** 回到前台的时间：刚回来那一会儿断的也算在后台断的 */
  private foregroundAt: number = 0;
  /** 在后台断了、回到前台要自己连回去的设备（公钥） */
  private lost: Set<string> = new Set<string>();
  private watchTimer: number = -1;
  private pendingOpen: PendingOpen | null = null;
  /** 冷启动时点的会话分享链接：启动好了再问要不要打开 */
  private pendingShare: string | null = null;
  /** “打开别人分享的会话？”正开着：网页连着唤起几次也只问一次 */
  private askingShare: boolean = false;
  private hooked: boolean = false;
  /** 各会话里 AI 上次的状态（公钥|会话 → working、waiting、done、none）：看它是不是刚开始干活 */
  private agentStates: Map<string, string> = new Map();

  // ---- 启动 ----

  /**
   * 收到的文件放系统的“下载”文件夹：鸿蒙只给 App 在“下载”里建一个自己名字的文件夹（DOWNLOAD 模式，
   * 不弹选择界面，权限一直有效）。拿不到时放 App 自己的目录
   */
  private async inboxDir(ctx: common.UIAbilityContext): Promise<string> {
    try {
      const options = new picker.DocumentSaveOptions();
      options.pickerMode = picker.DocumentPickerMode.DOWNLOAD;
      const uris: string[] = await new picker.DocumentViewPicker(ctx).save(options);
      if (uris.length > 0) {
        return new fileUri.FileUri(uris[0]).path;
      }
    } catch (e) {
      hilog.warn(0x0001, 'p2pcli', 'start: no download dir: %{public}s', JSON.stringify(e));
    }
    try {
      fs.mkdirSync(ctx.filesDir + '/inbox', true);
    } catch (_) {
    }
    return ctx.filesDir + '/inbox';
  }

  startCore(ctx: common.UIAbilityContext): void {
    this.ctx = ctx;
    this.startState = 'starting';
    hilog.info(0x0001, 'p2pcli', 'start: data dir %{public}s', ctx.filesDir);
    try {
      fs.mkdirSync(ctx.filesDir + '/p2pcli', true);
    } catch (_) {
    }
    this.inboxDir(ctx).catch((): string => ctx.filesDir + '/inbox').then((inbox: string) => this.startWith(ctx, inbox));
    if (!this.hooked) {
      // 重试启动时又会进来：这些只做一次
      this.hooked = true;
      NetWatcher.shared.start();
      // 推送：拿到 Token、实况窗开了或结束了，给连着的电脑重新订阅
      PushModel.shared.onChange = (endpointId: string | null) => this.syncPush(endpointId);
      // EntryAbility 转过来的：切前台后台、点通知或实况窗
      ctx.eventHub.on('p2pcli.open', (want: Want) => this.openFromWant(want));
      ctx.eventHub.on('p2pcli.foreground', (on: boolean) => this.setForeground(on));
      // 页面加载时 App 就在前台（onForeground 比这里早）
      this.setForeground(true);
      const launch = AppStorage.get<Want>('launchWant');
      if (launch !== undefined) {
        AppStorage.delete('launchWant');
        this.openFromWant(launch);
      }
    }
  }

  private startWith(ctx: common.UIAbilityContext, inbox: string): void {
    hilog.info(0x0001, 'p2pcli', 'start: inbox %{public}s', inbox);
    const config: MobileConfig = {
      data_dir: ctx.filesDir + '/p2pcli',
      inbox_dir: inbox,
      device_name: deviceInfo.marketName,
      server: null,
      relay: null,
      proxy: null,
      app_version: null,
      // Rust 编译目标的系统名是 linux，这里明确告诉对方是鸿蒙
      platform: 'harmonyos'
    };
    hilog.info(0x0001, 'p2pcli', 'start: calling rust');
    p2pcli.start(JSON.stringify(config), (event: string) => this.onEvent(event)).then((p: P2p) => {
      hilog.info(0x0001, 'p2pcli', 'start: ready');
      this.p2p = p;
      this.startState = 'ready';
      this.refreshOverview();
      // 首页出来了再请用户允许通知、拿推送标识（窗口还没好时系统弹不出询问框）
      if (PushModel.shared.token === null) {
        PushModel.shared.init(ctx);
      }
      // 冷启动时点的通知、实况窗：这会儿才能去连
      const pending = this.pendingOpen;
      if (pending !== null) {
        this.pendingOpen = null;
        this.openSession(pending.endpointId, pending.sessionId);
      }
      const share = this.pendingShare;
      if (share !== null) {
        this.pendingShare = null;
        this.askShare(share);
      }
    }).catch((e: Error) => {
      hilog.error(0x0001, 'p2pcli', 'start failed: %{public}s', e.message);
      this.startState = 'failed';
      this.startError = tr(parseError(e).detail);
    });
  }

  notify(text: string): void {
    promptAction.showToast({ message: text, duration: 2500 });
  }

  device(id: string): DeviceView | undefined {
    const ov = this.overview;
    if (ov === null) {
      return undefined;
    }
    return ov.devices.find((d: DeviceView) => d.endpoint_id === id) ?? ov.nearby.find((d: DeviceView) => d.endpoint_id === id);
  }

  deviceName(id: string): string {
    const d = this.device(id);
    if (d !== undefined) {
      return d.remark ?? d.name;
    }
    return this.conns.get(id)?.name ?? '';
  }

  /** 这台设备只能用分享来的会话：新建终端、传文件、远程画面、启动 AI、选目录的入口都收起来 */
  limited(id: string): boolean {
    return this.conns.get(id)?.limited ?? this.device(id)?.limited ?? false;
  }

  // ---- Rust 的回调（已经在主线程）----

  private onEvent(text: string): void {
    const ev = JSON.parse(text) as AppEvent;
    switch (ev.type) {
      case 'overview_changed':
        this.refreshOverview();
        break;
      case 'disconnected': {
        // 自己点的断开在 disconnect 里已经从 conns 拿掉了，这里还在的是对方关了或者网络断了。
        // 在后台断的（多半是被系统冻结了），回到前台自己连回去
        const inBackground = !this.foreground || Date.now() - this.foregroundAt < 15000;
        const next = new Map<string, Connected>();
        this.conns.forEach((c: Connected, id: string) => {
          if (c.conn_id === ev.conn_id && this.screen?.endpointId === id) {
            this.screen?.connectionLost();
          }
          if (c.conn_id !== ev.conn_id) {
            next.set(id, c);
          } else if (inBackground && this.device(id) !== undefined) {
            this.lost.add(id);
          }
        });
        this.conns = next;
        if (this.foreground) {
          this.reconnectLost();
        }
        break;
      }
      case 'transfers':
        this.onTransfers(ev.transfers ?? []);
        break;
      case 'file_request':
        this.fileRequest = ev.request ?? null;
        break;
      case 'file_request_cancelled':
        if (this.fileRequest !== null && this.fileRequest.id === ev.id) {
          this.fileRequest = null;
        }
        break;
      default:
        break;
    }
  }

  private onTransfers(list: TransferView[]): void {
    const before = new Map<string, TransferView>();
    this.transfers.forEach((x: TransferView) => before.set(x.id, x));
    this.transfers = list;
    list.forEach((x: TransferView) => {
      // 输入栏“+”传的：传完把路径填进输入栏，不另外提示
      const term = this.terms.find((m: TermModel) => m.uploading === x.id);
      if (term !== undefined) {
        if (x.state === 'done') {
          term.uploading = null;
          this.fillPaths(term, x);
        } else if (x.state === 'failed') {
          term.uploading = null;
          this.notify(t('上传失败：{{error}}', ['error', x.error !== null ? tr(x.error) : x.label]));
        }
        return;
      }
      const old = before.get(x.id);
      if (old === undefined || old.state === x.state || !x.outgoing) {
        return;
      }
      if (x.state === 'done') {
        this.notify(t('已发给 {{name}}：{{label}}', ['name', x.peer_name], ['label', x.label]));
      } else if (x.state === 'failed') {
        this.notify(t('没发出去：{{error}}', ['error', x.error !== null ? tr(x.error) : x.label]));
      }
    });
  }

  respondFiles(accept: boolean): void {
    const r = this.fileRequest;
    if (r === null) {
      return;
    }
    this.fileRequest = null;
    this.p2p?.respondFiles(r.id, accept);
  }

  refreshOverview(): void {
    if (this.p2p !== undefined) {
      this.overview = JSON.parse(this.p2p.overview()) as Overview;
    }
  }

  scanNearby(): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    p.scanNearby().then(() => this.refreshOverview()).catch((e: Error) => {
      this.notify(t('扫描失败：{{error}}', ['error', tr(parseError(e).detail)]));
    });
  }

  // ---- 连接 ----

  /** 点了列表里的设备：连着就进会话页，没连着先连 */
  openDevice(d: DeviceView): void {
    if (this.conns.has(d.endpoint_id) || this.reconnecting.has(d.endpoint_id)) {
      this.showDevice(d.endpoint_id);
      return;
    }
    // 局域网里在线就按公钥直接连，不经过牵线服务器
    const target = d.lan_online || d.code === null ? d.endpoint_id : d.code;
    this.connect(target, null, d.endpoint_id, d.remark ?? d.name, false);
  }

  /** 设备页：宽屏时右边一栏直接换成它，不一层层叠 */
  showDevice(id: string): void {
    this.stack.clear(false);
    this.stack.pushPathByName('device', id);
  }

  newPrompt(): void {
    const p = new ConnectPrompt();
    this.prompt = p;
  }

  /** 连接面板里点“连接”。mutual：勾了“互相信任”，连上以后请那台电脑也信任本机 */
  submitPrompt(target: string, password: string, mutual: boolean): void {
    const p = this.prompt;
    if (p === null) {
      return;
    }
    const tgt = target.trim();
    this.connect(tgt.length > 0 ? tgt : p.target, password, p.endpointId, p.name, mutual);
  }

  /** 打开别人分享的会话（扫码、粘贴的，或者点链接确认过的）：text 里带着 p2pcli://share?...，不用密码 */
  openShare(text: string): void {
    if (this.p2p === undefined) {
      return;
    }
    if (this.connecting !== null) {
      this.showError(t('正在连别的设备，等一下再试'));
      return;
    }
    this.openingShare = true;
    this.notify(t('正在打开分享的会话…'));
    this.connect(text, null, null, null, false);
  }

  /** 从 App 外面点了分享链接：链接可能来自任何网页、聊天，先问一声再连 */
  private askShare(text: string): void {
    if (this.p2p === undefined) {
      this.pendingShare = text;
      return;
    }
    if (this.askingShare) {
      return;
    }
    this.askingShare = true;
    promptAction.showDialog({
      title: t('打开别人分享的会话？'),
      message: t('会连到对方的电脑。只打开信得过的人发来的链接。'),
      buttons: [
        { text: t('取消'), color: Hero.muted },
        { text: t('打开'), color: Hero.accent }
      ]
    }).then((r: promptAction.ShowDialogSuccessResponse) => {
      if (r.index === 1) {
        // 正全屏看着远程画面的话先关掉，不然会话开在它下面看不见
        this.closeScreen();
        this.openShare(text);
      }
    }).catch(() => {
      // 按返回键、点外面关掉的：不打开
    }).finally(() => {
      this.askingShare = false;
    });
  }

  connectPair(pair: PairInfo): void {
    this.connect(pair.code ?? pair.id, pair.password, pair.id, pair.name.length > 0 ? pair.name : null, false);
  }

  private connect(target: string, password: string | null, endpointId: string | null, name: string | null,
    mutual: boolean): void {
    const p = this.p2p;
    if (p === undefined || this.connecting !== null) {
      return;
    }
    this.connecting = endpointId ?? 'new';
    this.connectingName = name;
    const share = this.openingShare;
    p.connect(target, password).then((text: string) => {
      const c = JSON.parse(text) as Connected;
      this.lost.delete(c.endpoint_id);
      const old = this.conns.get(c.endpoint_id);
      if (share && c.limited && old !== undefined && !old.limited) {
        // 本来就连着这台电脑、什么都能用：接着用那条连接（分享来的会话它也能开），别换成受限的
        p.disconnect(c.conn_id);
      } else {
        const next = new Map<string, Connected>(this.conns);
        next.set(c.endpoint_id, c);
        this.conns = next;
        this.reviveTerminals(c);
        if (share && old !== undefined && this.screen?.endpointId !== c.endpoint_id) {
          p.disconnect(old.conn_id);
        }
      }
      this.prompt = null;
      this.refreshOverview();
      const shared = c.shared_session ?? null;
      const pending = this.pendingOpen;
      if (shared !== null) {
        // 分享链接连的：直接打开分享的那个会话
        this.pendingOpen = null;
        this.openTerminal(c.endpoint_id, shared, false);
      } else if (pending !== null && pending.endpointId === c.endpoint_id) {
        // 点通知、实况窗连的：直接进那个会话
        this.pendingOpen = null;
        this.openTerminal(c.endpoint_id, pending.sessionId, false);
      } else {
        this.showDevice(c.endpoint_id);
      }
      this.loadSessions(c.endpoint_id);
      if (mutual) {
        this.requestTrust(c);
      }
      this.syncPush(c.endpoint_id);
    }).catch((e: Error) => {
      const err = parseError(e);
      // 分享的会话不靠密码，打不开（过期、用过、对方取消了）只提示，不弹密码框
      if (!share && err.kind === 'rejected' && (err.reason === 'need_password' || err.reason === 'bad_password')) {
        // 要密码：弹出面板填密码；密码不对时说一声
        const prompt = new ConnectPrompt();
        prompt.endpointId = endpointId;
        prompt.name = name;
        prompt.target = target;
        prompt.error = err.reason === 'bad_password' ? tr(err.detail) : null;
        this.prompt = prompt;
      } else {
        this.pendingOpen = null;
        this.showError(tr(err.detail));
      }
    }).finally(() => {
      this.connecting = null;
      this.connectingName = null;
      this.openingShare = false;
    });
  }

  /** 面板开着时错误显示在面板里，不然弹一句提示 */
  private showError(message: string): void {
    if (this.prompt !== null) {
      this.prompt.error = message;
    } else {
      this.notify(message);
    }
  }

  disconnect(endpointId: string): void {
    this.lost.delete(endpointId);
    const c = this.conns.get(endpointId);
    if (c === undefined) {
      return;
    }
    this.p2p?.disconnect(c.conn_id);
    const next = new Map<string, Connected>(this.conns);
    next.delete(endpointId);
    this.conns = next;
    if (this.screen?.endpointId === endpointId) {
      this.closeScreen();
    }
    this.terms.filter((x: TermModel) => x.endpointId === endpointId).forEach((x: TermModel) => x.close());
    this.terms = this.terms.filter((x: TermModel) => x.endpointId !== endpointId);
    this.stack.clear();
  }

  /** “互相信任”：请刚连上的电脑把本机记成受信设备，以后连它不用密码、不用它那边点同意 */
  private requestTrust(c: Connected): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    p.requestTrust(c.conn_id).then(() => {
      this.notify(t('已和 {{name}} 互相信任，以后连它不用密码', ['name', this.deviceName(c.endpoint_id)]));
    }).catch((e: Error) => {
      this.notify(t('没记下互相信任：{{error}}', ['error', tr(parseError(e).detail)]));
    });
  }

  /** 从列表里删掉一台设备：连着的先断开，开着的终端一起关掉，正开着它的设备页退回首页 */
  forgetDevice(endpointId: string): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    this.lost.delete(endpointId);
    if (this.conns.has(endpointId)) {
      this.disconnect(endpointId);
    }
    try {
      p.forgetDevice(endpointId);
    } catch (e) {
      this.notify(tr(parseError(e as Error).detail));
      return;
    }
    this.terms.filter((x: TermModel) => x.endpointId === endpointId).forEach((x: TermModel) => this.closeTerminal(x.key));
    const names = this.stack.getAllPathName();
    for (let i = names.length - 1; i >= 0; i--) {
      if (names[i] === 'device' && this.stack.getParamByIndex(i) === endpointId) {
        this.stack.removeByIndexes([i]);
      }
    }
    const sessions = new Map<string, SessionsState>(this.sessions);
    sessions.delete(endpointId);
    this.sessions = sessions;
    this.refreshOverview();
  }

  // ---- 远程画面 ----

  /** 对方能不能远程控制（新版本的 macOS、Windows） */
  supportsScreen(endpointId: string): boolean {
    const c = this.conns.get(endpointId);
    if (this.p2p === undefined || c === undefined) {
      return false;
    }
    return this.p2p.supportsScreen(c.conn_id);
  }

  openScreen(endpointId: string): void {
    const p = this.p2p;
    const c = this.conns.get(endpointId);
    if (p === undefined || c === undefined || this.screen !== null) {
      return;
    }
    let prefs: preferences.Preferences | undefined = undefined;
    try {
      if (this.ctx !== undefined) {
        prefs = preferences.getPreferencesSync(this.ctx, { name: 'p2pcli' } as preferences.Options);
      }
    } catch (e) {
      hilog.warn(0x0001, 'p2pcli', 'screen: no preferences');
    }
    const s = new RemoteScreenModel(p, endpointId, () => this.conns.get(endpointId)?.conn_id, this.deviceName(endpointId),
      this.device(endpointId)?.platform ?? c.platform, prefs, (text: string) => this.notify(text));
    this.screen = s;
    s.open();
  }

  /** 检测手机自己的网络，要几秒 */
  checkNetwork(): Promise<NetCheck> {
    const p = this.p2p;
    if (p === undefined) {
      return Promise.reject(new Error(t('连接已断开')));
    }
    return p.checkNetwork().then((text: string) => JSON.parse(text) as NetCheck);
  }

  /** 连接详情；断着的时候没有 */
  connStats(endpointId: string): ConnStatsView | null {
    const c = this.conns.get(endpointId);
    if (this.p2p === undefined || c === undefined) {
      return null;
    }
    try {
      return JSON.parse(this.p2p.connStats(c.conn_id)) as ConnStatsView;
    } catch (e) {
      return null;
    }
  }

  closeScreen(): void {
    const s = this.screen;
    if (s === null) {
      return;
    }
    this.screen = null;
    s.stop();
  }

  /** 画面断开后点“重新打开”：设备还连着就直接开，也断了就先连回去（连上后 reviveScreen 接着打开） */
  reopenScreen(): void {
    const s = this.screen;
    if (s === null) {
      return;
    }
    if (this.conns.has(s.endpointId)) {
      s.open(true);
      return;
    }
    s.interrupted = true;
    this.lost.add(s.endpointId);
    this.reconnectQuietly(s.endpointId);
  }

  /** 设备连回来了：看到一半断掉的画面接着打开 */
  private reviveScreen(endpointId: string): void {
    const s = this.screen;
    if (s !== null && s.endpointId === endpointId && s.interrupted) {
      s.open(true);
    }
  }

  // ---- 会话 ----

  loadSessions(endpointId: string): Promise<void> {
    const p = this.p2p;
    const c = this.conns.get(endpointId);
    if (p === undefined || c === undefined) {
      return Promise.resolve();
    }
    return p.listSessions(c.conn_id).then((text: string) => {
      const list = JSON.parse(text) as SessionView[];
      const next = new Map<string, SessionsState>(this.sessions);
      next.set(endpointId, new SessionsState(list, null));
      this.sessions = next;
      this.watchAgents(endpointId, list);
    }).catch((e: Error) => {
      const next = new Map<string, SessionsState>(this.sessions);
      next.set(endpointId, new SessionsState(this.sessions.get(endpointId)?.list ?? null, tr(parseError(e).detail)));
      this.sessions = next;
    });
  }

  endSession(endpointId: string, sessionId: string): void {
    const p = this.p2p;
    const c = this.conns.get(endpointId);
    if (p === undefined || c === undefined) {
      return;
    }
    p.endSession(c.conn_id, sessionId).then(() => {
      this.terms.filter((x: TermModel) => x.endpointId === endpointId && x.sessionId === sessionId)
        .forEach((x: TermModel) => this.closeTerminal(x.key));
      this.loadSessions(endpointId);
      this.notify(t('会话已结束'));
    }).catch((e: Error) => {
      this.notify(t('结束会话失败：{{error}}', ['error', tr(parseError(e).detail)]));
    });
  }

  // ---- 分享会话 ----

  /** 能不能分享这个会话：要是自己开的，对方电脑的版本也要支持 */
  canShare(endpointId: string, s: SessionView): boolean {
    const c = this.conns.get(endpointId);
    if (this.p2p === undefined || c === undefined || s.shared_by !== null || this.limited(endpointId)) {
      return false;
    }
    return this.p2p.supportsSessionShare(c.conn_id);
  }

  /** 能不能结束这个会话：别人分享来的不行 */
  canEnd(endpointId: string, s: SessionView): boolean {
    return s.shared_by === null && !this.limited(endpointId);
  }

  /** 生成一条新的分享链接 */
  shareSession(endpointId: string, sessionId: string): Promise<ShareLinkView> {
    const p = this.p2p;
    const c = this.conns.get(endpointId);
    if (p === undefined || c === undefined) {
      return Promise.reject(new Error(t('连接已断开')));
    }
    return p.shareSession(c.conn_id, sessionId).then((text: string) => JSON.parse(text) as ShareLinkView);
  }

  /** 这个会话分享给了哪些设备、有哪些还没用的链接 */
  sessionShares(endpointId: string, sessionId: string): Promise<SessionShareView[]> {
    const p = this.p2p;
    const c = this.conns.get(endpointId);
    if (p === undefined || c === undefined) {
      return Promise.reject(new Error(t('连接已断开')));
    }
    return p.sessionShares(c.conn_id, sessionId).then((text: string) => JSON.parse(text) as SessionShareView[]);
  }

  /** 取消几条分享：正在用的设备马上断开，没用的链接作废 */
  async revokeShares(endpointId: string, sessionId: string, shareIds: string[]): Promise<void> {
    const p = this.p2p;
    const c = this.conns.get(endpointId);
    if (p === undefined || c === undefined) {
      throw new Error(t('连接已断开'));
    }
    for (let i = 0; i < shareIds.length; i++) {
      await p.revokeSessionShare(c.conn_id, sessionId, shareIds[i]);
    }
    this.loadSessions(endpointId);
  }

  /** 给会话起备注（手机上显示的名字），空着是去掉；存好了返回真 */
  setSessionRemark(endpointId: string, sessionId: string, remark: string): boolean {
    const p = this.p2p;
    if (p === undefined) {
      return false;
    }
    try {
      p.setSessionRemark(endpointId, sessionId, remark.trim());
    } catch (e) {
      this.notify(t('保存失败：{{error}}', ['error', tr(parseError(e as Error).detail)]));
      return false;
    }
    this.notify(t('会话备注已保存'));
    this.loadSessions(endpointId);
    this.refreshOverview();
    return true;
  }

  // ---- 切 AI 的模型、思考强度、权限 ----

  /** 终端这个会话里 AI 的某一项（model、effort、mode）；AI 不支持、或者这会儿读不到时是空 */
  agentControl(term: TermModel, what: string): AgentControlView | null {
    const list = this.sessions.get(term.endpointId)?.list ?? [];
    const s = list.find((x: SessionView) => x.id === term.sessionId);
    if (s === undefined || s.agent === null) {
      return null;
    }
    return s.agent.controls.find((c: AgentControlView) => c.what === what) ?? null;
  }

  /** 没有选项的那几项：打开 AI 自己的选择框。“palette:xxx”是按 Ctrl+P 打开命令面板再粘贴 xxx（不回车，让用户自己确认）；
   *  别的是粘贴命令再回车 */
  openAgentPicker(term: TermModel, command: string): void {
    const prefix = 'palette:';
    if (command.startsWith(prefix)) {
      term.send('\u0010');
      setTimeout(() => term.command({ cmd: 'paste', text: command.substring(prefix.length) } as TermCommand), 120);
    } else {
      term.pasteAndEnter(command);
    }
  }

  /**
   * 切模型、思考强度、权限模式，照用户自己在终端里的做法（和桌面一样）：模型、强度粘贴“/model 档位”再回车；
   * 权限模式按 Shift+Tab 轮换。切完马上重新读会话列表核对，到点没变就说一声，让用户看终端里的提示
   */
  async switchAgent(term: TermModel, what: string, id: string): Promise<void> {
    const before = this.agentControl(term, what);
    if (term.switching !== null || term.sessionId === null || before === null) {
      return;
    }
    const choice = before.choices.find((c: AgentChoiceView) => c.id === id);
    const label = choice !== undefined ? t(choice.label) : id;
    term.switching = what;
    try {
      if (what === 'mode') {
        let mode: string | null = before.current;
        const start = mode;
        // 轮一圈最多五档；每按一下等它真变了再按下一下，回到起点说明这一档这次启动没开
        for (let i = 0; mode !== null && mode !== id && i < 6; i++) {
          term.send('\u001b[Z');
          const prev: string = mode ?? '';
          mode = await this.waitControl(term, what, (c: string | null): boolean => c !== null && c !== prev, 2000);
          if (mode === start) {
            break;
          }
        }
        if (mode !== id) {
          this.notify(t('切不到{{label}}', ['label', label]));
        }
      } else {
        term.pasteAndEnter(`/${what} ${id}`);
        const got = await this.waitControl(term, what, (c: string | null): boolean => c === id, 4000);
        if (got !== id) {
          this.notify(what === 'model' ? t('没切到 {{value}}', ['value', label]) : t('思考强度没切到{{value}}', ['value', label]));
        }
      }
    } finally {
      term.switching = null;
    }
  }

  /** 每 250 毫秒重新读一次会话列表，直到这一项的 current 合 ok；到点了返回空 */
  private async waitControl(term: TermModel, what: string, ok: (current: string | null) => boolean, ms: number): Promise<string | null> {
    const started = Date.now();
    while (Date.now() - started < ms) {
      await sleep(250);
      await this.loadSessions(term.endpointId);
      const current = this.agentControl(term, what)?.current ?? null;
      if (ok(current)) {
        return current;
      }
    }
    return null;
  }

  // ---- 推送、实况窗、点通知打开会话 ----

  /** 给连着的电脑订阅推送（endpointId 为空是全部）：开关关了是退订，还没拿到推送标识时先不订 */
  syncPush(endpointId: string | null): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    const push = PushModel.shared;
    this.conns.forEach((c: Connected, id: string) => {
      if (endpointId !== null && id !== endpointId) {
        return;
      }
      let sub: string | null = null;
      if (push.enabled) {
        sub = push.subJson(id);
        if (sub === null) {
          return;
        }
      }
      // 老版本的电脑不支持推送：订不上就算了
      p.pushSubscribe(c.conn_id, sub).catch((e: Error) => {
        hilog.info(0x0001, 'p2pcli', 'push subscribe failed: %{public}s', e.message);
      });
    });
  }

  /** 切前台、后台（EntryAbility 经 eventHub 转过来）。前台时隔 3 秒读一次开着终端的电脑上的会话：AI 状态、实况窗都跟着它 */
  setForeground(on: boolean): void {
    const back = on && !this.foreground;
    this.foreground = on;
    clearInterval(this.watchTimer);
    this.watchTimer = -1;
    if (on) {
      this.watchTimer = setInterval(() => this.watchSessions(), 3000);
      this.watchSessions();
    }
    if (back) {
      this.foregroundAt = Date.now();
      // 在后台被冻结过：连接看着还在，其实可能早就不通了，先问一句
      this.dropDeadConnections().then(() => this.reconnectLost());
    }
  }

  // ---- 回到前台自己连回去 ----

  /** 每个连接读一次会话列表，几秒内没回的当作断了：断开，记下来重连 */
  private async dropDeadConnections(): Promise<void> {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    const list: Connected[] = [];
    this.conns.forEach((c: Connected) => list.push(c));
    const ok = await Promise.all(list.map((c: Connected) => this.alive(p, c.conn_id)));
    list.forEach((c: Connected, i: number) => {
      if (ok[i] || this.conns.get(c.endpoint_id)?.conn_id !== c.conn_id) {
        return;
      }
      this.lost.add(c.endpoint_id);
      if (this.screen?.endpointId === c.endpoint_id) {
        this.screen?.connectionLost();
      }
      const next = new Map<string, Connected>(this.conns);
      next.delete(c.endpoint_id);
      this.conns = next;
      p.disconnect(c.conn_id);
    });
  }

  /** 连接通不通：6 秒内读到会话列表算通 */
  private alive(p: P2p, connId: number): Promise<boolean> {
    const call = p.listSessions(connId).then(() => true).catch(() => false);
    const timeout = sleep(6000).then(() => false);
    return Promise.race([call, timeout]);
  }

  private reconnectLost(): void {
    this.lost.forEach((id: string) => {
      if (!this.conns.has(id)) {
        this.reconnectQuietly(id);
      }
    });
  }

  private setReconnecting(id: string, on: boolean): void {
    const next = new Set<string>(this.reconnecting);
    if (on) {
      next.add(id);
    } else {
      next.delete(id);
    }
    this.reconnecting = next;
  }

  /**
   * 不出声地连回一台设备：不弹面板、不换页面，连上后断掉的终端原地接回。
   * 网络可能刚恢复，隔 2、4、8 秒再试；要密码、被拒了就不试了（再试只会让对方电脑一直弹窗），
   * 留着终端页上的“重新连接”让用户自己点
   */
  private async reconnectQuietly(eid: string): Promise<void> {
    const p = this.p2p;
    if (p === undefined || this.reconnecting.has(eid) || this.connecting === eid) {
      return;
    }
    this.setReconnecting(eid, true);
    try {
      const waits = [0, 2000, 4000, 8000];
      let failure: string = t('连接已断开');
      for (let i = 0; i < waits.length; i++) {
        if (waits[i] > 0) {
          await sleep(waits[i]);
        }
        // 又切到后台了：留着，下次回来再连
        if (!this.foreground) {
          return;
        }
        // 用户自己断开、删了，或者已经连上了
        const d = this.device(eid);
        if (!this.lost.has(eid) || this.conns.has(eid) || d === undefined) {
          this.lost.delete(eid);
          return;
        }
        const target = d.lan_online || d.code === null ? d.endpoint_id : d.code;
        let text: string = '';
        try {
          text = await p.connect(target, null);
        } catch (e) {
          const err = parseError(e as Error);
          failure = tr(err.detail);
          if (err.kind === 'rejected') {
            if (err.reason === 'share_invalid') {
              this.shareLost(eid, tr(err.detail));
            }
            break;
          }
          continue;
        }
        const c = JSON.parse(text) as Connected;
        if (!this.lost.has(eid) || this.conns.has(eid)) {
          p.disconnect(c.conn_id);
          return;
        }
        this.lost.delete(eid);
        const next = new Map<string, Connected>(this.conns);
        next.set(eid, c);
        this.conns = next;
        this.reviveTerminals(c);
        this.reviveScreen(eid);
        this.refreshOverview();
        this.syncPush(eid);
        this.loadSessions(eid);
        const pending = this.pendingOpen;
        if (pending !== null && pending.endpointId === eid) {
          this.pendingOpen = null;
          this.openTerminal(eid, pending.sessionId, false);
        }
        return;
      }
      this.lost.delete(eid);
      if (this.screen?.endpointId === eid) {
        this.screen?.reconnectFailed(failure);
      }
      if (this.pendingOpen !== null && this.pendingOpen.endpointId === eid) {
        this.pendingOpen = null;
      }
    } finally {
      this.setReconnecting(eid, false);
    }
  }

  /** 自动重连时发现分享已经失效（多半是对方取消了）：说一声，断掉的终端上也写明原因 */
  private shareLost(eid: string, detail: string): void {
    this.notify(detail);
    this.terms.forEach((x: TermModel) => {
      if (x.endpointId === eid && x.state === 'closed') {
        x.note = detail;
      }
    });
  }

  /** 设备连回来了：旧连接上的终端换到新连接，原地接回同一个会话 */
  private reviveTerminals(c: Connected): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    const connId = c.conn_id;
    this.terms.forEach((term: TermModel) => {
      if (term.endpointId !== c.endpoint_id || term.connId === connId || term.exited) {
        return;
      }
      const sessionId = term.sessionId;
      // 没打开过的新终端（没有会话编号）开不成就算了，不替用户新建一个
      if (term.state === 'closed' && sessionId === null) {
        return;
      }
      term.revive(connId, (cols: number, rows: number, output: (data: Uint8Array) => void,
        closed: (info: string) => void) => p.openTerminal(connId, sessionId, cols, rows, output, closed));
    });
  }

  private watchSessions(): void {
    const ids = new Set<string>();
    this.terms.forEach((x: TermModel) => {
      if (x.state === 'open' && this.conns.has(x.endpointId)) {
        ids.add(x.endpointId);
      }
    });
    ids.forEach((id: string) => {
      this.loadSessions(id);
    });
  }

  /** 读到会话列表：本机开着的终端里 AI 的状态交给实况窗。AI 刚开始干活、App 在前台时新开一个 */
  private watchAgents(endpointId: string, list: SessionView[]): void {
    const push = PushModel.shared;
    const device = this.deviceName(endpointId);
    this.terms.forEach((x: TermModel) => {
      const sid = x.sessionId;
      if (x.endpointId !== endpointId || sid === null) {
        return;
      }
      const a: AgentView | null = list.find((v: SessionView) => v.id === sid)?.agent ?? null;
      const status: string | null = a === null ? null : (a.state === 'working' ? 'working' : (a.state === 'waiting' ? 'waiting' : 'done'));
      const key = endpointId + '|' + sid;
      const prev = this.agentStates.get(key);
      this.agentStates.set(key, status ?? 'none');
      push.agentChanged(endpointId, sid, a !== null ? a.name : null, status, device,
        this.foreground && status === 'working' && prev !== 'working');
    });
  }

  /** 从输入栏给 AI 发了话：马上开实况窗（AI 要过一会儿才变成干活中） */
  agentPrompted(term: TermModel, agent: AgentView): void {
    if (term.sessionId === null || !this.foreground) {
      return;
    }
    PushModel.shared.prompted(term.endpointId, term.sessionId, agent.name, this.deviceName(term.endpointId));
  }

  /** 点了通知、实况窗（参数里有会话就打开它），或者会话分享链接（EntryAbility 的 onCreate、onNewWant 转过来） */
  openFromWant(want: Want): void {
    const uri = want.uri;
    if (uri !== undefined && uri.startsWith('p2pcli://share')) {
      if (p2pcli.isShareLink(uri)) {
        this.askShare(uri);
      } else if (this.p2p !== undefined) {
        this.notify(t('这条分享链接不完整'));
      }
      return;
    }
    const params = want.parameters;
    if (params === undefined) {
      return;
    }
    const session: Object | undefined = params['session'];
    const endpoint: Object | undefined = params['endpoint'];
    if (typeof session !== 'string' || (session as string).length === 0) {
      return;
    }
    const eid = typeof endpoint === 'string' && (endpoint as string).length > 0 ? endpoint as string : null;
    this.openSession(eid, session as string);
  }

  /** 打开某台电脑上的某个会话：连着就直接开，没连先连（连上了再开）；不知道是哪台时在开着的终端里找 */
  openSession(endpointId: string | null, sessionId: string): void {
    const eid = endpointId ?? this.terms.find((x: TermModel) => x.sessionId === sessionId)?.endpointId ?? null;
    if (this.p2p === undefined) {
      if (eid !== null) {
        this.pendingOpen = { endpointId: eid, sessionId: sessionId };
      }
      return;
    }
    if (eid === null) {
      return;
    }
    if (this.reconnecting.has(eid)) {
      // 回到前台正在自己连回去：连上了再开
      this.pendingOpen = { endpointId: eid, sessionId: sessionId };
      return;
    }
    if (this.conns.has(eid)) {
      this.openTerminal(eid, sessionId, false);
      return;
    }
    const d = this.device(eid);
    if (d !== undefined) {
      this.pendingOpen = { endpointId: eid, sessionId: sessionId };
      this.openDevice(d);
    }
  }

  // ---- 终端 ----

  term(key: number): TermModel | undefined {
    return this.terms.find((x: TermModel) => x.key === key);
  }

  /** 打开一个会话；sessionId 为空是新建。已经开着就切过去。fromDevice：从设备页点的，推进去，返回能回到设备页 */
  openTerminal(endpointId: string, sessionId: string | null, fromDevice: boolean): void {
    const p = this.p2p;
    const c = this.conns.get(endpointId);
    if (p === undefined || c === undefined) {
      return;
    }
    if (sessionId !== null) {
      const existing = this.terms.find((x: TermModel) => x.endpointId === endpointId && x.sessionId === sessionId && x.state !== 'closed');
      if (existing !== undefined) {
        this.goTerminal(existing.key, fromDevice);
        return;
      }
    }
    const connId = c.conn_id;
    const term = new TermModel(this.termSeq++, endpointId, connId, sessionId,
      (cols: number, rows: number, output: (data: Uint8Array) => void, closed: (info: string) => void) =>
        p.openTerminal(connId, sessionId, cols, rows, output, closed));
    // 同一个会话之前断开的那个换掉
    if (sessionId !== null) {
      this.terms.filter((x: TermModel) => x.endpointId === endpointId && x.sessionId === sessionId)
        .forEach((x: TermModel) => this.forget(x.key));
    }
    this.terms = this.terms.concat([term]);
    this.goTerminal(term.key, fromDevice);
  }

  private goTerminal(key: number, fromDevice: boolean): void {
    const names = this.stack.getAllPathName();
    if (names.length > 0 && names[names.length - 1] === 'terminal') {
      this.stack.replacePathByName('terminal', key, false);
    } else if (fromDevice) {
      this.stack.pushPathByName('terminal', key);
    } else {
      this.stack.clear(false);
      this.stack.pushPathByName('terminal', key);
    }
  }

  /** 关掉手机上的这个终端，会话在对方电脑上接着跑 */
  closeTerminal(key: number): void {
    const term = this.term(key);
    if (term === undefined) {
      return;
    }
    term.close();
    this.forget(key);
  }

  private forget(key: number): void {
    this.terms = this.terms.filter((x: TermModel) => x.key !== key);
    const names = this.stack.getAllPathName();
    for (let i = names.length - 1; i >= 0; i--) {
      if (names[i] === 'terminal' && this.stack.getParamByIndex(i) === key) {
        this.stack.removeByIndexes([i]);
      }
    }
  }

  /** 断开的终端重新连：连接还在就接回同一个会话，不然先重连设备 */
  reopen(term: TermModel): void {
    if (this.conns.has(term.endpointId)) {
      const eid = term.endpointId;
      const sid = term.sessionId;
      this.closeTerminal(term.key);
      this.openTerminal(eid, sid, false);
    } else {
      const d = this.device(term.endpointId);
      this.closeTerminal(term.key);
      if (d !== undefined) {
        this.openDevice(d);
      } else {
        this.notify(t('找不到这台设备，请回到首页重新连接'));
      }
    }
  }

  chooseOption(term: TermModel, approvalId: string, optionId: number): void {
    const p = this.p2p;
    if (p === undefined || term.sessionId === null) {
      return;
    }
    p.chooseAgentOption(term.connId, term.sessionId, approvalId, optionId).catch((e: Error) => {
      this.notify(tr(parseError(e).detail));
    }).finally(() => this.loadSessions(term.endpointId));
  }

  // ---- 启动 AI、选工作目录 ----

  private setAgents(connId: number, state: AgentsState): void {
    const next = new Map<number, AgentsState>(this.agents);
    next.set(connId, state);
    this.agents = next;
  }

  /** 检测对方电脑上装了哪些命令行 AI；已经有结果时不重复检测，refresh 时强制重新检测 */
  scanAgents(connId: number, refresh: boolean): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    const current = this.agents.get(connId);
    if (current !== undefined && (current.scanning || (!refresh && current.list !== null))) {
      return;
    }
    const old = current?.list ?? null;
    this.setAgents(connId, new AgentsState(old, null, true));
    p.installedAgents(connId, refresh).then((text: string) => {
      this.setAgents(connId, new AgentsState(JSON.parse(text) as InstalledAgentView[], null, false));
    }).catch((e: Error) => {
      const detail = tr(parseError(e).detail);
      this.setAgents(connId, new AgentsState(old, detail, false));
      if (refresh) {
        this.notify(t('检测 AI 失败：{{e}}', ['e', detail]));
      }
    });
  }

  /** 在终端的会话里启动一个 AI（会话要停在空闲的命令提示符） */
  launchAgent(term: TermModel, kind: string, allowBypass: boolean): Promise<void> {
    const p = this.p2p;
    if (p === undefined || term.sessionId === null) {
      return Promise.resolve();
    }
    return p.launchAgent(term.connId, term.sessionId, kind, allowBypass).catch((e: Error) => {
      this.notify(t('启动失败：{{e}}', ['e', tr(parseError(e).detail)]));
    }).finally(() => this.loadSessions(term.endpointId));
  }

  /** 对方电脑上某个目录的子目录；路径空着是用户目录 */
  listDir(connId: number, path: string): Promise<DirListingView> {
    const p = this.p2p;
    if (p === undefined) {
      return Promise.reject(new Error(t('连接已断开')));
    }
    return p.listDir(connId, path).then((text: string) => JSON.parse(text) as DirListingView);
  }

  /** 让终端的会话切到这个目录；出错时返回原因 */
  changeDir(term: TermModel, path: string): Promise<string | null> {
    const p = this.p2p;
    if (p === undefined || term.sessionId === null) {
      return Promise.resolve(t('连接已断开'));
    }
    return p.changeDir(term.connId, term.sessionId, path).then((): string | null => {
      this.loadSessions(term.endpointId);
      return null;
    }).catch((e: Error): string | null => tr(parseError(e).detail));
  }

  copyText(text: string): void {
    const data = pasteboard.createData(pasteboard.MIMETYPE_TEXT_PLAIN, text);
    pasteboard.getSystemPasteboard().setDataSync(data);
  }

  // ---- 传文件 ----

  /** 选文件给的是 file:// 地址（相册的也是）：先复制到缓存目录，返回复制出来的路径。复制失败抛错 */
  private stageFiles(ctx: common.UIAbilityContext, uris: string[]): string[] {
    const paths: string[] = [];
    uris.forEach((uri: string, i: number) => {
      // 每个文件一个子目录：同名的各放各的，发过去还是原来的名字
      const dir = `${ctx.cacheDir}/outgoing/${Date.now()}-${i}`;
      fs.mkdirSync(dir, true);
      let name = decodeURIComponent(uri.substring(uri.lastIndexOf('/') + 1));
      if (name.length === 0) {
        name = `file-${i}`;
      }
      const src = fs.openSync(uri, fs.OpenMode.READ_ONLY);
      fs.copyFileSync(src.fd, `${dir}/${name}`);
      fs.closeSync(src);
      paths.push(`${dir}/${name}`);
    });
    return paths;
  }

  sendFiles(endpointId: string, uris: string[]): void {
    const p = this.p2p;
    const ctx = this.ctx;
    if (p === undefined || ctx === undefined || uris.length === 0) {
      return;
    }
    try {
      const paths = this.stageFiles(ctx, uris);
      p.sendFiles(endpointId, paths);
      this.notify(t('开始发送 {{count}} 个文件', ['count', paths.length]));
    } catch (e) {
      const err = e as Error;
      this.notify(t('发不了：{{error}}', ['error', tr(parseError(err).detail)]));
    }
  }

  /** 输入栏的“+”：传到终端那台电脑，传完（onTransfers）把对方电脑上的路径填进输入栏 */
  uploadToTerminal(term: TermModel, uris: string[]): void {
    const p = this.p2p;
    const ctx = this.ctx;
    if (p === undefined || ctx === undefined || uris.length === 0 || term.uploading !== null) {
      return;
    }
    try {
      term.uploading = p.sendFiles(term.endpointId, this.stageFiles(ctx, uris));
    } catch (e) {
      this.notify(t('上传失败：{{error}}', ['error', tr(parseError(e as Error).detail)]));
    }
  }

  /** 路径照对方的系统加引号（带空格的也能直接用），空格隔开，末尾留个空格接着打字 */
  private fillPaths(term: TermModel, x: TransferView): void {
    const platform = this.device(term.endpointId)?.platform ?? this.conns.get(term.endpointId)?.platform ?? '';
    const text = (x.paths ?? []).map((path: string) => p2pcli.shellQuote(path, platform)).join(' ');
    if (text.length === 0) {
      // 老版本的电脑不回路径：只说一声发过去了
      this.notify(t('已发给 {{name}}：{{label}}', ['name', x.peer_name], ['label', x.label]));
      return;
    }
    const d = term.draft;
    term.draft = d + (d.length > 0 && !d.endsWith(' ') ? ' ' : '') + text + ' ';
  }

  // ---- 主标签页 & 跨设备会话 ----

  selectTab(tab: string): void {
    this.activeTab = tab;
    if (tab === 'sessions') {
      this.refreshAllSessions();
    } else if (tab === 'settings') {
      this.ensureSettingsLoaded();
    }
  }

  ensureSettingsLoaded(): void {
    if (this.p2p !== undefined && this.settings === null) {
      this.settings = JSON.parse(this.p2p.settings()) as SettingsView;
    }
    this.loadRelayPool();
  }

  refreshAllSessions(): void {
    this.refreshOverview();
    this.conns.forEach((_c: Connected, eid: string) => {
      this.loadSessions(eid);
    });
  }

  waitingAgentCount(): number {
    const devices = this.overview?.devices ?? [];
    const seen = new Set<string>();
    let count = 0;
    for (let i = 0; i < devices.length; i++) {
      const d = devices[i];
      if (seen.has(d.endpoint_id)) {
        continue;
      }
      seen.add(d.endpoint_id);
      const list = this.sessions.get(d.endpoint_id)?.list ?? d.sessions;
      const seenSessions = new Set<string>();
      for (let j = 0; j < list.length; j++) {
        const s = list[j];
        if (seenSessions.has(s.id)) {
          continue;
        }
        seenSessions.add(s.id);
        if (s.agent !== null && (s.agent.state === 'waiting' || s.agent.stalled)) {
          count++;
        }
      }
    }
    return count;
  }

  openSessionFromOverview(endpointId: string, sessionId: string): void {
    if (this.conns.has(endpointId)) {
      this.openTerminal(endpointId, sessionId, false);
      return;
    }
    const d = this.device(endpointId);
    if (d === undefined) {
      return;
    }
    this.pendingOpen = { endpointId: endpointId, sessionId: sessionId };
    this.openDevice(d);
  }

  // ---- 设置 ----

  openSettings(): void {
    if (this.p2p !== undefined) {
      this.settings = JSON.parse(this.p2p.settings()) as SettingsView;
    }
    this.loadRelayPool();
    this.activeTab = 'settings';
    this.stack.clear(false);
  }

  /** 保存并马上生效；格式不对时返回原因 */
  saveSettings(value: MobileSettings): Promise<string | null> {
    const p = this.p2p;
    if (p === undefined || this.savingSettings) {
      return Promise.resolve(null);
    }
    this.savingSettings = true;
    return p.saveSettings(JSON.stringify(value)).then((): string | null => {
      this.settings = JSON.parse(p.settings()) as SettingsView;
      this.notify(t('设置已保存'));
      const names = this.stack.getAllPathName();
      if (names.length > 0 && names[names.length - 1] === 'settings') {
        this.stack.pop();
      }
      this.refreshOverview();
      return null;
    }).catch((e: Error): string | null => tr(parseError(e).detail)).finally(() => {
      this.savingSettings = false;
    });
  }

  // ---- 中继 ----

  loadRelayPool(): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    try {
      this.relayPool = JSON.parse(p.relayPool()) as MobileRelayPool;
    } catch (e) {
      const err = e as Error;
      hilog.error(0x0001, 'p2pcli', 'relay pool: %{public}s', err.message);
    }
  }

  openRelays(): void {
    this.loadRelayPool();
    this.stack.pushPathByName('relays', null);
  }

  openPermissions(): void {
    this.stack.pushPathByName('permissions', null);
  }

  openAbout(): void {
    this.ensureSettingsLoaded();
    this.stack.pushPathByName('about', null);
  }

  /** 本机 App 的版本号：Rust 那边给了就用它，没给读安装包的 versionName；都读不到是 null */
  appVersion(): string | null {
    const fromCore = this.settings?.app_version ?? null;
    if (fromCore !== null && fromCore.length > 0) {
      return fromCore;
    }
    if (this.bundleVersion === undefined) {
      try {
        const info = bundleManager.getBundleInfoForSelfSync(bundleManager.BundleFlag.GET_BUNDLE_INFO_DEFAULT);
        this.bundleVersion = info.versionName.length > 0 ? info.versionName : null;
      } catch (e) {
        this.bundleVersion = null;
      }
    }
    return this.bundleVersion ?? null;
  }

  /** 测一遍自己的和共享来的中继。又测了一遍的话只认最后一次的结果 */
  probeRelays(): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    const seq = ++this.probeSeq;
    this.probingRelays = true;
    p.probeRelays().then((text: string) => {
      if (seq === this.probeSeq) {
        this.relayProbes = JSON.parse(text) as MobileRelayProbe[];
      }
    }).catch(() => {
    }).finally(() => {
      if (seq === this.probeSeq) {
        this.probingRelays = false;
      }
    });
  }

  /** 某个中继的测速结果；还没测过是 undefined */
  relayProbe(url: string): MobileRelayProbe | undefined {
    const key = relayKey(url);
    return this.relayProbes.find((x: MobileRelayProbe) => x.url === url) ??
      this.relayProbes.find((x: MobileRelayProbe) => relayKey(x.url) === key);
  }

  /** 保存自己的中继列表并马上生效：界面先变过去，失败了再变回来 */
  saveRelayPool(includeOfficial: boolean, entries: MobileRelay[]): void {
    const p = this.p2p;
    const prev = this.relayPool;
    if (p === undefined || prev === null || this.savingRelays) {
      return;
    }
    const next: MobileRelayPool = {
      include_official: includeOfficial,
      entries: entries,
      shared: prev.shared,
      official_count: prev.official_count
    };
    this.relayPool = next;
    this.savingRelays = true;
    p.saveRelayPool(includeOfficial, JSON.stringify(entries)).then(() => {
      this.loadRelayPool();
      this.refreshOverview();
      this.probeRelays();
    }).catch((e: Error) => {
      this.relayPool = prev;
      this.notify(t('保存失败：{{error}}', ['error', tr(parseError(e).detail)]));
    }).finally(() => {
      this.savingRelays = false;
    });
  }

  /** 导入中继口令（扫码、粘贴）；导入成功返回真 */
  importRelayLink(text: string): Promise<boolean> {
    const p = this.p2p;
    if (p === undefined || this.savingRelays) {
      return Promise.resolve(false);
    }
    this.savingRelays = true;
    return p.importRelayLink(text).then((json: string): boolean => {
      const r = JSON.parse(json) as MobileRelay;
      this.notify(t('已导入中继 {{name}}', ['name', r.name.length > 0 ? r.name : relayHost(r.url)]));
      this.loadRelayPool();
      this.refreshOverview();
      this.probeRelays();
      return true;
    }).catch((e: Error): boolean => {
      this.notify(t('导入失败：{{error}}', ['error', tr(parseError(e).detail)]));
      return false;
    }).finally(() => {
      this.savingRelays = false;
    });
  }

  /** 不用某个共享来的中继了 */
  removeSharedRelay(url: string): void {
    const p = this.p2p;
    if (p === undefined) {
      return;
    }
    p.removeSharedRelay(url).then(() => {
      this.loadRelayPool();
      this.probeRelays();
    });
  }

  /** 中继的分享口令；做不出来时提示原因，返回空 */
  relayShareLink(r: MobileRelay): string | null {
    try {
      return p2pcli.relayShareLink(JSON.stringify(r));
    } catch (e) {
      this.notify(tr(parseError(e as Error).detail));
      return null;
    }
  }
}

const sharedCore: Core = new Core();
