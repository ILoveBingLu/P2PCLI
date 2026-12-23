import { image } from '@kit.ImageKit';
import { preferences } from '@kit.ArkData';
import { util } from '@kit.ArkTS';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { P2p, ScreenSession } from 'libp2pcli.so';
import { parseError, ScreenEvent, ScreenInput, ScreenStartedView } from './Model';
import { t, tr } from './I18n';
import { ScreenAudioPlayer } from './ScreenAudio';

/** 画质记在这个设置里：下次打开、重连都接着用 */
const QUALITY_KEY: string = 'screen_quality';
/** 工具栏拖到了哪里 */
const LIFT_KEY: string = 'screen_toolbar_lift';
/** 断线后接着打开时，还走着中继就等一等直连：最多试几次，每次隔 1 秒 */
const DIRECT_TRIES: number = 10;

/** 声音断了时 Rust 交过来的：reason 有值是出错或连接断了 */
interface AudioClosedInfo {
  reason: string | null;
}

/**
 * 手机上正在看的一路远程画面，和安卓、iOS 的 RemoteScreen 一样。
 *
 * 画面不经过这里：Rust 收到对方电脑硬件编码的 H.264/H.265，直接交给系统的硬件解码器，画到页面上 XComponent 的 Surface 里。
 * 这里管状态（等同意、在放、暂停、结束）、指针，把手指的操作换成键鼠事件发回去。
 */
@ObservedV2
export class RemoteScreenModel {
  readonly endpointId: string;
  readonly name: string;
  /** 对方的系统：Mac 上的 ⌘ 在 Windows 上是 Win 键 */
  readonly platform: string;
  /** opening（等对方同意）| live | paused | closed */
  @Trace phase: string = 'opening';
  /** 暂停时：连接走了中继（否则是还在找直连的路） */
  @Trace relay: boolean = false;
  /** 结束时的原因；空是正常关掉 */
  @Trace closedReason: string | null = null;
  @Trace started: ScreenStartedView | null = null;
  @Trace display: string = '';
  /** sharp | balanced | smooth */
  @Trace quality: string = 'balanced';
  /** trackpad（触控板：手指滑动挪指针，点一下点在指针上）| touch（直接点） */
  @Trace mode: string = 'trackpad';
  @Trace fps: number = -1;
  @Trace bitrate: number = 0;
  /** 视频这一秒走的是 WebRTC（假是走 QUIC） */
  @Trace webrtc: boolean = false;
  /** 粘住的修饰键（ControlLeft、AltLeft、MetaLeft、ShiftLeft）：下一次按键、点击带上它们，之后松开 */
  @Trace modifiers: string[] = [];
  /** 画面是看到一半断的（不是对方关的、也不是自己关的）：设备连回来后自动接着打开 */
  interrupted: boolean = false;
  /** 已经出过画面 */
  @Trace hasVideo: boolean = false;
  /** 画面的编码，连接详情里显示；还没收到画面时是空 */
  @Trace codec: string = '';
  /** 工具栏离底边多高，占能拖的范围的几分之几 */
  @Trace toolbarLift: number = 0;
  /** 仅观看：本机这边锁住，不发任何点击、键盘、滚轮（防误触；对方电脑上照样能操作） */
  @Trace viewOnly: boolean = false;
  /** 正在放对方电脑的声音 */
  @Trace audioOn: boolean = false;
  /** 画面上浮着鼠标左右键和滚轮条 */
  @Trace mouseButtons: boolean = false;
  /** 画面上浮着游戏按键（WASD 那些） */
  @Trace keyMapping: boolean = false;
  /** 画面的像素尺寸 */
  @Trace videoW: number = 16;
  @Trace videoH: number = 10;
  /** 指针在对方屏幕上的位置（0~1） */
  @Trace cursorX: number = 0.5;
  @Trace cursorY: number = 0.5;
  @Trace cursorVisible: boolean = true;
  @Trace cursorImage: PixelMap | null = null;
  @Trace cursorW: number = 0;
  @Trace cursorH: number = 0;
  @Trace cursorHotX: number = 0;
  @Trace cursorHotY: number = 0;

  private p2p: P2p;
  /** 这台设备当前的连接编号，每次打开都现取：断线重连以后编号变了，拿旧的打不开 */
  private connId: () => number | undefined;
  private prefs?: preferences.Preferences;
  private session: ScreenSession | null = null;
  private surfaceId: string | null = null;
  /** 第几次打开：重新打开以后，旧的那一路的回调就不认了 */
  private gen: number = 0;
  private dragMods: string[] = [];
  /** 最近一次本机挪指针的时间：这之后一小会儿不信对方报回来的位置，免得指针往回跳 */
  lastLocalMove: number = 0;
  /** 最近一次点、拖的位置：直接点模式下浮动鼠标按键按在这里（还没点过时是画面中心） */
  private tapX: number = 0.5;
  private tapY: number = 0.5;
  /** 浮动鼠标按键按下时带上的粘住的修饰键，松开时一起松 */
  private mouseMods: string[] = [];
  private player: ScreenAudioPlayer = new ScreenAudioPlayer();
  /** 第几次开声音：关了又开以后，上一次的回调就不认了 */
  private audioGen: number = 0;
  private notify: (text: string) => void;

  constructor(p2p: P2p, endpointId: string, connId: () => number | undefined, name: string, platform: string,
    prefs: preferences.Preferences | undefined, notify: (text: string) => void) {
    this.p2p = p2p;
    this.endpointId = endpointId;
    this.connId = connId;
    this.name = name;
    this.platform = platform;
    this.notify = notify;
    this.prefs = prefs;
    if (prefs !== undefined) {
      const saved = prefs.getSync(QUALITY_KEY, 'balanced') as string;
      if (saved === 'sharp' || saved === 'smooth') {
        this.quality = saved;
      }
      this.toolbarLift = prefs.getSync(LIFT_KEY, 0) as number;
    }
  }

  get isMac(): boolean {
    const p = this.platform.toLowerCase();
    return p.includes('mac') || p === 'darwin';
  }

  get canControl(): boolean {
    return this.started?.control ?? false;
  }

  /** 现在能发键鼠：对方让操作，本机也没开仅观看 */
  get canInput(): boolean {
    return this.canControl && !this.viewOnly;
  }

  /** 对方电脑能传声音 */
  get audioAvailable(): boolean {
    return this.started?.audio ?? false;
  }

  /** waitDirect：断线后接着打开时用。刚连回来常常还走着中继，过几秒才换到直连，这时先等一等，不马上报错 */
  open(waitDirect: boolean = false): void {
    const gen = ++this.gen;
    this.stopAudio();
    // 上一路没停干净的先停掉
    this.session?.stop();
    this.session = null;
    this.interrupted = false;
    this.phase = 'opening';
    this.hasVideo = false;
    this.closedReason = null;
    this.openStream(gen, waitDirect ? DIRECT_TRIES : 0);
  }

  private openStream(gen: number, retries: number): void {
    const connId = this.connId();
    if (connId === undefined) {
      this.phase = 'closed';
      this.closedReason = t('连接已断开');
      return;
    }
    this.p2p.openScreen(connId, this.quality, (text: string) => this.onEvent(gen, text)).then((s: ScreenSession) => {
      // 等的时候已经关掉了
      if (gen !== this.gen || this.phase !== 'opening') {
        s.stop();
        return;
      }
      this.session = s;
      const started = JSON.parse(s.started()) as ScreenStartedView;
      this.started = started;
      this.display = started.display;
      this.phase = 'live';
      if (this.surfaceId !== null) {
        s.setSurface(this.surfaceId);
      }
    }).catch((e: Error) => {
      if (gen !== this.gen) {
        return;
      }
      const detail = parseError(e).detail;
      if (retries > 0 && this.phase === 'opening' && detail.startsWith('relay:')) {
        setTimeout(() => {
          if (gen === this.gen && this.phase === 'opening') {
            this.openStream(gen, retries - 1);
          }
        }, 1000);
        return;
      }
      hilog.warn(0x0001, 'p2pcli', 'screen: open failed %{public}s', detail);
      this.phase = 'closed';
      this.closedReason = detail.startsWith('relay:')
        ? t('现在这条连接走的是中继，远程画面只走直连。终端照常能用；直连接通后再打开画面') : tr(detail);
    });
  }

  stop(): void {
    this.gen++;
    this.stopAudio();
    this.session?.send(JSON.stringify({ k: 'release_all' } as ScreenInput));
    this.session?.stop();
    this.session = null;
    if (this.phase !== 'closed') {
      this.phase = 'closed';
      this.closedReason = null;
    }
  }

  /** 设备的连接断了（可能比画面自己报的断开早）：停掉这一路，等连回来再打开 */
  connectionLost(): void {
    if (this.phase === 'closed') {
      return;
    }
    this.gen++;
    this.stopAudio();
    this.session?.stop();
    this.session = null;
    this.interrupted = true;
    this.phase = 'closed';
    this.closedReason = t('连接已断开');
  }

  /** 没连回去：写上原因，留着按钮让用户自己再试 */
  reconnectFailed(reason: string): void {
    if (this.phase === 'closed') {
      this.closedReason = reason;
    }
  }

  /** XComponent 的 Surface 建好、销毁 */
  setSurface(id: string | null): void {
    this.surfaceId = id;
    this.session?.setSurface(id);
  }

  /** 回到前台：解码器重来，要一个关键帧 */
  resume(): void {
    this.session?.resume();
  }

  switchDisplay(id: string): void {
    this.session?.switchDisplay(id);
  }

  /** remember 为假是临时换的（这台手机解不了这块屏幕的画面），不改用户选的 */
  setQuality(q: string, remember: boolean = true): void {
    this.quality = q;
    if (remember && this.prefs !== undefined) {
      this.prefs.putSync(QUALITY_KEY, q);
      this.prefs.flush();
    }
    this.session?.setQuality(q);
  }

  /** 工具栏拖完了：记住，下次还在那里 */
  saveToolbarLift(): void {
    if (this.prefs !== undefined) {
      this.prefs.putSync(LIFT_KEY, this.toolbarLift);
      this.prefs.flush();
    }
  }

  // ---- 声音 ----

  /** 开、关对方电脑的声音 */
  setAudio(on: boolean): void {
    if (!on) {
      this.stopAudio();
      return;
    }
    const s = this.session;
    if (s === null || this.audioOn) {
      return;
    }
    if (!this.audioAvailable) {
      this.notify(t('对方电脑传不了声音'));
      return;
    }
    const ag = ++this.audioGen;
    try {
      s.startAudio((pcm: Int16Array) => {
        if (ag === this.audioGen) {
          this.player.push(pcm);
        }
      }, (info: string) => this.onAudioClosed(ag, info));
    } catch (e) {
      this.notify(tr(parseError(e as Error).detail));
      return;
    }
    this.audioOn = true;
    this.player.start();
  }

  private stopAudio(): void {
    this.audioGen++;
    if (this.audioOn) {
      this.session?.stopAudio();
    }
    this.audioOn = false;
    this.player.stop();
  }

  private onAudioClosed(ag: number, info: string): void {
    if (ag !== this.audioGen) {
      return;
    }
    this.audioGen++;
    this.audioOn = false;
    this.player.stop();
    const reason = (JSON.parse(info) as AudioClosedInfo).reason;
    if (reason !== null && reason !== undefined && reason.length > 0) {
      this.notify(t('声音断了：{{reason}}', ['reason', tr(reason)]));
    }
  }

  // ---- 输入 ----

  /** 开、关仅观看。开的时候先把按着的键、鼠标键都松开，免得对方那边一直按着 */
  setViewOnly(on: boolean): void {
    if (on) {
      this.releaseAll();
    }
    this.viewOnly = on;
  }

  /** 松开所有按着的键和鼠标键（不管能不能操作都发：本来就是为了收尾） */
  releaseAll(): void {
    this.session?.send(JSON.stringify({ k: 'release_all' } as ScreenInput));
    this.modifiers = [];
    this.dragMods = [];
    this.mouseMods = [];
  }

  send(input: ScreenInput): void {
    if (!this.canInput) {
      return;
    }
    this.session?.send(JSON.stringify(input));
  }

  key(code: string, down: boolean): void {
    this.send({ k: 'key', code: code, down: down } as ScreenInput);
  }

  move(x: number, y: number): void {
    this.cursorX = Math.min(1, Math.max(0, x));
    this.cursorY = Math.min(1, Math.max(0, y));
    this.lastLocalMove = Date.now();
    // 直接点模式下按着浮动鼠标键拖时，松开也要在拖到的地方松
    this.tapX = this.cursorX;
    this.tapY = this.cursorY;
    this.send({ k: 'move', x: this.cursorX, y: this.cursorY } as ScreenInput);
  }

  /** 点一下：带上粘住的修饰键，点完松开 */
  click(button: string, x: number, y: number): void {
    if (!this.canInput) {
      return;
    }
    this.tapX = x;
    this.tapY = y;
    const mods = this.takeModifiers();
    mods.forEach((m: string) => this.key(m, true));
    this.send({ k: 'move', x: x, y: y } as ScreenInput);
    this.send({ k: 'button', button: button, down: true, x: x, y: y } as ScreenInput);
    this.send({ k: 'button', button: button, down: false, x: x, y: y } as ScreenInput);
    mods.reverse().forEach((m: string) => this.key(m, false));
  }

  /** 拖动开始：修饰键按住到拖完 */
  dragBegan(x: number, y: number): void {
    if (!this.canInput) {
      return;
    }
    this.tapX = x;
    this.tapY = y;
    this.dragMods = this.takeModifiers();
    this.dragMods.forEach((m: string) => this.key(m, true));
    this.send({ k: 'move', x: x, y: y } as ScreenInput);
    this.send({ k: 'button', button: 'left', down: true, x: x, y: y } as ScreenInput);
  }

  dragEnded(x: number, y: number): void {
    this.tapX = x;
    this.tapY = y;
    this.send({ k: 'button', button: 'left', down: false, x: x, y: y } as ScreenInput);
    this.dragMods.reverse().forEach((m: string) => this.key(m, false));
    this.dragMods = [];
  }

  wheel(dx: number, dy: number, x: number, y: number): void {
    this.send({ k: 'wheel', dx: dx, dy: dy, x: x, y: y } as ScreenInput);
  }

  /** 浮动鼠标按键、滚轮条作用的位置：触控板模式是指针所在处，直接点模式是上一次点的地方 */
  private pointerX(): number {
    return this.mode === 'trackpad' ? this.cursorX : this.tapX;
  }

  private pointerY(): number {
    return this.mode === 'trackpad' ? this.cursorY : this.tapY;
  }

  /** 浮动鼠标按键：按下、松开分开发。按住时另一只手指在画面上挪指针（触控板模式）就是拖动、框选 */
  mouseButton(button: string, down: boolean): void {
    if (!this.canInput) {
      return;
    }
    const x = this.pointerX();
    const y = this.pointerY();
    if (down) {
      // 粘住的修饰键按住到松开鼠标键：Shift 加点选、Ctrl 加点选都能用
      const mods = this.takeModifiers();
      this.mouseMods = this.mouseMods.concat(mods);
      mods.forEach((m: string) => this.key(m, true));
      this.send({ k: 'move', x: x, y: y } as ScreenInput);
      this.send({ k: 'button', button: button, down: true, x: x, y: y } as ScreenInput);
    } else {
      this.send({ k: 'button', button: button, down: false, x: x, y: y } as ScreenInput);
      this.mouseMods.reverse().forEach((m: string) => this.key(m, false));
      this.mouseMods = [];
    }
  }

  /** 滚轮条：dy 为正往下滚 */
  wheelAtPointer(dy: number): void {
    this.wheel(0, dy, this.pointerX(), this.pointerY());
  }

  /** 按一下组合键（快捷键、工具栏的“显示桌面”这些），粘住的修饰键也带上 */
  shortcut(code: string, mods: string[]): void {
    if (!this.canInput) {
      return;
    }
    const held = this.takeModifiers().filter((m: string) => !mods.includes(m));
    this.session?.tapKey(code, mods.concat(held));
  }

  typeText(text: string): void {
    if (!this.canInput || text.length === 0) {
      return;
    }
    this.session?.typeText(text, this.takeModifiers());
  }

  tapKey(code: string, useModifiers: boolean = true): void {
    if (!this.canInput) {
      return;
    }
    this.session?.tapKey(code, useModifiers ? this.takeModifiers() : []);
  }

  toggleModifier(code: string): void {
    if (this.modifiers.includes(code)) {
      this.modifiers = this.modifiers.filter((m: string) => m !== code);
    } else {
      this.modifiers = this.modifiers.concat([code]);
    }
  }

  private takeModifiers(): string[] {
    if (this.modifiers.length === 0) {
      return [];
    }
    const m = this.modifiers;
    this.modifiers = [];
    return m;
  }

  // ---- Rust 的回调（已经在主线程）----

  private onEvent(gen: number, text: string): void {
    if (gen !== this.gen) {
      return;
    }
    const ev = JSON.parse(text) as ScreenEvent;
    switch (ev.type) {
      case 'config':
        this.videoW = ev.width ?? 16;
        this.videoH = ev.height ?? 10;
        this.codec = ev.h265 ? 'H.265' : 'H.264';
        break;
      case 'first_frame':
        this.hasVideo = true;
        break;
      case 'cursor':
        this.cursorVisible = ev.visible ?? true;
        if (Date.now() - this.lastLocalMove > 400) {
          this.cursorX = ev.x ?? this.cursorX;
          this.cursorY = ev.y ?? this.cursorY;
        }
        break;
      case 'cursor_shape':
        this.setCursorShape(ev);
        break;
      case 'paused':
        if (this.phase === 'live') {
          this.phase = 'paused';
          this.relay = ev.relay ?? false;
        }
        break;
      case 'resumed':
        if (this.phase === 'paused') {
          this.phase = 'live';
        }
        break;
      case 'switched':
        this.display = ev.display ?? this.display;
        break;
      case 'stats':
        this.fps = ev.fps ?? 0;
        this.bitrate = ev.bitrate ?? 0;
        this.webrtc = ev.webrtc ?? false;
        break;
      case 'unsupported': {
        const args: [string, number][] = [['w', ev.width ?? 0], ['h', ev.height ?? 0]];
        if (this.quality === 'sharp') {
          this.notify(t('这台手机解不了 {{w}}×{{h}} 的画面，已换成均衡画质', ...args));
          this.setQuality('balanced', false);
        } else {
          this.stop();
          this.closedReason = t('这台手机解不了 {{w}}×{{h}} 的画面', ...args);
        }
        break;
      }
      case 'closed':
        this.stopAudio();
        this.session = null;
        if (this.phase !== 'closed') {
          this.phase = 'closed';
          this.interrupted = ev.reason ? true : false;
          this.closedReason = ev.reason ? tr(ev.reason) : null;
        }
        break;
      default:
        break;
    }
  }

  /** 指针图案：RGBA 换成 PixelMap */
  private setCursorShape(ev: ScreenEvent): void {
    const w = ev.width ?? 0;
    const h = ev.height ?? 0;
    if (w <= 0 || h <= 0 || ev.rgba === undefined) {
      return;
    }
    const bytes = new util.Base64Helper().decodeSync(ev.rgba);
    if (bytes.length < w * h * 4) {
      return;
    }
    const buf = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    const opts: image.InitializationOptions = {
      size: { width: w, height: h },
      srcPixelFormat: image.PixelMapFormat.RGBA_8888,
      pixelFormat: image.PixelMapFormat.RGBA_8888,
      alphaType: image.AlphaType.UNPREMUL,
      editable: false
    };
    image.createPixelMap(buf, opts).then((pm: image.PixelMap) => {
      this.cursorImage = pm;
      this.cursorW = w;
      this.cursorH = h;
      this.cursorHotX = ev.hot_x ?? 0;
      this.cursorHotY = ev.hot_y ?? 0;
    }).catch((e: Error) => {
      hilog.warn(0x0001, 'p2pcli', 'cursor pixelmap failed: %{public}s', e.message);
    });
  }
}
