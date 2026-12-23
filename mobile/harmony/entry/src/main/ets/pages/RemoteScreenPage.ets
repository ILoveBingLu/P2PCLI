import { PiPWindow, window } from '@kit.ArkUI';
import { BusinessError } from '@kit.BasicServicesKit';
import { Core } from '../common/Core';
import { Hero } from '../common/Hero';
import { t, tr } from '../common/I18n';
import { ConnStatsView, ScreenDisplay } from '../common/Model';
import { relayHost } from '../common/Format';
import { RemoteScreenModel } from '../common/RemoteScreen';
import { GlassButton } from '../common/Glass';
import { NetCheckPanel } from './NetCheckPanel';
import { sectionHeader } from '../common/Widgets';

/** 藏起来的输入框里一直放着这个字：框里看起来是空的，按删除时删掉它就知道是退格 */
const SENTINEL: string = '​';

/** 浮动鼠标按键的直径 */
const MOUSE_KEY: number = 60;
/** 浮动按键离屏幕左右边的距离 */
const SIDE: number = 20;
/** 按键映射的键之间的空隙、离屏幕边的距离 */
const GAP: number = 8;
const EDGE: number = 16;
/** 键盘上面那条按键条的高度 */
const KEY_BAR: number = 56;
/** 按键条上一个圆键的大小 */
const KEY_SIZE: number = 46;
/** 信号格的五格；连接详情里各组有哪几行 */
const SIGNAL_BARS: number[] = [0, 1, 2, 3, 4];
const NET_SCREEN: string[] = ['size', 'fps', 'bitrate', 'channel', 'codec'];
const NET_PATH: string[] = ['path', 'crypto', 'remote', 'local'];
const NET_PEER: string[] = ['version', 'os'];
/** 操作面板第一排的常用按钮 */
const TILES: string[] = ['exit', 'rotate', 'audio', 'viewOnly', 'pip'];
/** 操作面板里的快捷键 */
const SHORTCUTS: string[] = ['copy', 'paste', 'undo', 'selectAll', 'allWindows', 'desktop', 'switchApp', 'lock', 'taskManager'];
/** 按键映射：左下 WASD 摆成方向键，右下 Esc Q E / R F Shift / 空格 */
const GAME_KEYS: string[] = ['KeyW', 'KeyA', 'KeyS', 'KeyD', 'Escape', 'KeyQ', 'KeyE', 'KeyR', 'KeyF', 'ShiftLeft', 'Space'];

class Rect {
  x: number = 0;
  y: number = 0;
  w: number = 0;
  h: number = 0;
}

class Point {
  x: number = 0;
  y: number = 0;

  constructor(x: number, y: number) {
    this.x = x;
    this.y = y;
  }
}

/** 一个组合键：按住 mods 按一下 code */
class Combo {
  code: string;
  mods: string[];

  constructor(code: string, mods: string[]) {
    this.code = code;
    this.mods = mods;
  }
}

/** XComponent 的 Surface 建好、销毁时通知解码器（API 12 起的写法） */
class SurfaceController extends XComponentController {
  onCreated: (id: string) => void = () => {
  };
  onDestroyed: () => void = () => {
  };

  onSurfaceCreated(surfaceId: string): void {
    this.onCreated(surfaceId);
  }

  onSurfaceDestroyed(surfaceId: string): void {
    this.onDestroyed();
  }
}

/** 增量文字同步结果：先退格几个字（按码点计），再补发哪段新字 */
class TextDiff {
  deletes: number;
  added: string;

  constructor(deletes: number, added: string) {
    this.deletes = deletes;
    this.added = added;
  }
}

/** 计算从 oldText 变成 newText 需要删几个字（按 Unicode 码点计，emoji 算 1 个）再补哪段文字 */
function diffCodePoints(oldText: string, newText: string): TextDiff {
  let i = 0;
  const limit = Math.min(oldText.length, newText.length);
  while (i < limit) {
    const c1 = oldText.codePointAt(i) ?? 0;
    const c2 = newText.codePointAt(i) ?? 0;
    if (c1 !== c2) {
      break;
    }
    i += c1 > 0xffff ? 2 : 1;
  }
  let deletes = 0;
  for (let j = i; j < oldText.length; ) {
    const cp = oldText.codePointAt(j) ?? 0;
    j += cp > 0xffff ? 2 : 1;
    deletes++;
  }
  return new TextDiff(deletes, newText.substring(i));
}

/** 一个方向上：画面比屏幕小就居中，大就按平移量挪，但不露出边 */
function axis(size: number, bound: number, offset: number): number {
  if (size <= bound) {
    return (bound - size) / 2;
  }
  return Math.min(0, Math.max(bound - size, (bound - size) / 2 + offset));
}

function platformName(p: string): string {
  return p === 'macos' ? 'macOS' : p === 'windows' ? 'Windows' : p === 'linux' ? 'Linux' : p;
}

function netRate(bytesPerSecond: number): string {
  const bits = bytesPerSecond * 8;
  if (bits < 1000) {
    return `${Math.round(bits)} bps`;
  }
  if (bits < 1000000) {
    return `${(bits / 1000).toFixed(bits < 10000 ? 1 : 0)} kbps`;
  }
  return `${(bits / 1000000).toFixed(1)} Mbps`;
}

/** “[240e::1]:7788”“1.2.3.4:5678”只留 IP；中继地址只留主机名 */
function netHost(addr: string | null): string | null {
  if (addr === null || addr.startsWith('hop')) {
    return null;
  }
  if (addr.startsWith('http')) {
    const h = relayHost(addr);
    return h.endsWith('.') ? h.substring(0, h.length - 1) : h;
  }
  if (addr.startsWith('[')) {
    return addr.substring(1, addr.indexOf(']'));
  }
  return addr.split(':')[0];
}

function isPrivateV4(ip: string): boolean {
  const p = ip.split('.').map((x: string) => Number.parseInt(x));
  if (p.length !== 4) {
    return false;
  }
  return p[0] === 10 || p[0] === 127 || (p[0] === 192 && p[1] === 168) || (p[0] === 172 && p[1] >= 16 && p[1] <= 31) ||
    (p[0] === 169 && p[1] === 254) || (p[0] === 100 && p[1] >= 64 && p[1] <= 127);
}

function netLocal(s: ConnStatsView): string | null {
  if (s.hop) {
    return t('经信任好友加密跳转');
  }
  if (s.path.kind === 'relay') {
    return t('经中继，不直连');
  }
  // 内网地址对方看不到，把公网的也带上
  if (s.local !== null && s.public_v4 !== null && isPrivateV4(s.local)) {
    return t('{{publicV4}}（内网 {{local}}）', ['publicV4', s.public_v4], ['local', s.local]);
  }
  return s.local;
}

class KeyItem {
  label: string;
  icon: Resource | null;
  /** 修饰键：按一下粘住 */
  modifier: string | null;
  action: () => void;

  constructor(label: string, icon: Resource | null, modifier: string | null, action: () => void) {
    this.label = label;
    this.icon = icon;
    this.modifier = modifier;
    this.action = action;
  }
}

/**
 * 远程控制页，和安卓、iOS 一样：铺满屏幕的对方画面，底下一排浮着的玻璃圆钮（展开所有窗口、显示桌面、键盘、操作）；
 * 弹出键盘时换成按键条。“操作”是半屏面板：退出、旋转、声音、仅观看、小窗，触控方式、画质、快捷键这些。
 *
 * - 触控板模式（默认）：一指滑动挪指针，点一下左键，两指点一下右键，长按后拖动是按住左键拖。
 * - 直接点模式：点哪儿点哪儿，按住拖动就是拖，长按是右键。
 * - 两指上下左右拖是滚轮；两指捏合放大画面，放大后两指一起挪是平移，指针走到边上画面跟着走。
 * - 打开“显示鼠标按键”时画面上浮着左右键和滚轮条；打开“按键映射”时浮着 WASD 那些游戏按键，都能多指同时按。
 *
 * 画面在 XComponent 里，Rust 直接把解码结果画上去；放大、平移只改 XComponent 的位置和大小。
 * 手机横过来（或点“旋转屏幕”）时窗口尺寸变了，onAreaChange 重算 w、h，画面和坐标换算都跟着 contentRect 走。
 */
@ComponentV2
export struct RemoteScreenPage {
  @Param @Require screen: RemoteScreenModel;
  @Local core: Core = Core.shared;
  @Local w: number = 0;
  @Local h: number = 0;
  /** 没弹键盘时页面有多高：键盘弹出来页面会变矮，画面大小还按原来的算，只往上抬、不缩小 */
  @Local fullH: number = 0;
  /** 按键条左右两边还有没露出来的键 */
  @Local moreLeft: boolean = false;
  @Local moreRight: boolean = false;
  private keyScroller: Scroller = new Scroller();
  /** 连接详情开着；最近两次取到的数，用差算带宽和丢包率 */
  @Local showNetwork: boolean = false;
  @Local showNetCheck: boolean = false;
  @Local net: ConnStatsView | null = null;
  @Local netBefore: ConnStatsView | null = null;
  @Local netAt: number = 0;
  @Local netBeforeAt: number = 0;
  private netTimer: number = -1;
  /** 工具栏几秒没碰，变淡了 */
  @Local barDimmed: boolean = false;
  private dimTimer: number = -1;
  private liftFrom: number = 0;
  /** 放大倍数和平移（相对居中摆放） */
  @Local zoom: number = 1;
  @Local panX: number = 0;
  @Local panY: number = 0;
  @Local keyboardUp: boolean = false;
  @Local showPanel: boolean = false;
  @Local inputText: string = SENTINEL;
  /** 点了“旋转屏幕”，强制横屏 */
  @Local forcedLandscape: boolean = false;
  /** 这台手机能开小窗（画中画） */
  @Local pipOk: boolean = false;
  /** 画面正在小窗里：页面上的工具栏、浮动按键都藏起来 */
  @Local inPip: boolean = false;
  /** 按键映射里正按着的键、正按着的浮动鼠标键（按着时高亮，面板弹出、关掉开关时松开） */
  @Local heldKeys: string[] = [];
  @Local heldMouse: string[] = [];
  private xc: SurfaceController = new SurfaceController();
  private inputCtl: TextInputController = new TextInputController();
  private win: window.Window | null = null;
  /** 进远控页之前 App 的方向设置：离开时恢复 */
  private origOrientation: window.Orientation = window.Orientation.UNSPECIFIED;
  private pip: PiPWindow.PiPController | null = null;
  /** 页面已经关了：拿窗口是异步的，关得比拿到窗口还早时，拿到后就别再藏状态栏、改方向 */
  private gone: boolean = false;
  /** 滚轮条上手指上一次的位置 */
  private stripY: number = 0;
  /** 已经同步发给被控端的文字；输入/语音过程中不重置 inputText，只发增量差异 */
  private syncedText: string = '';
  private onKeyboard: (h: number) => void = (h: number) => {
    const up = h > 0;
    if (this.keyboardUp && !up) {
      this.syncedText = '';
      this.inputText = SENTINEL;
    }
    this.resize(() => {
      this.keyboardUp = up;
    });
  };

  // 手势的状态
  private fingers: Map<number, Point> = new Map();
  private downTime: number = 0;
  private downX: number = 0;
  private downY: number = 0;
  private lastX: number = 0;
  private lastY: number = 0;
  private lastTime: number = 0;
  private speed: number = 0;
  private maxPointers: number = 1;
  private moved: boolean = false;
  private longPressed: boolean = false;
  private dragging: boolean = false;
  /** 两指这一下是 undecided | zoom | scroll */
  private twoFinger: string = 'undecided';
  private startSpan: number = 1;
  private startZoom: number = 1;
  private startCx: number = 0;
  private startCy: number = 0;
  private lastCx: number = 0;
  private lastCy: number = 0;
  private longTimer: number = -1;

  aboutToAppear(): void {
    this.xc.onCreated = (id: string) => this.screen.setSurface(id);
    this.xc.onDestroyed = () => this.screen.setSurface(null);
    // 连接详情开着时每秒取一次；没开时两秒一次，只为了工具栏上的信号格
    let tick = 0;
    this.netTimer = setInterval(() => {
      tick++;
      if (this.showNetwork || tick % 2 === 0) {
        this.sampleNet();
      }
    }, 1000);
    this.wakeBar();
    try {
      this.pipOk = PiPWindow.isPiPEnabled();
    } catch (e) {
      this.pipOk = false;
    }
    // 全屏、不锁屏，看着键盘弹没弹出来
    const ctx = this.core.ctx;
    if (ctx !== undefined) {
      window.getLastWindow(ctx).then((w: window.Window) => {
        if (this.gone) {
          return;
        }
        this.win = w;
        w.setSpecificSystemBarEnabled('status', false).catch(() => {
        });
        w.setSpecificSystemBarEnabled('navigationIndicator', false).catch(() => {
        });
        w.setWindowKeepScreenOn(true).catch(() => {
        });
        w.on('keyboardHeightChange', this.onKeyboard);
        try {
          this.origOrientation = w.getPreferredOrientation();
        } catch (e) {
          this.origOrientation = window.Orientation.UNSPECIFIED;
        }
        // 远控页里跟着手机转（系统的方向锁没开时）：横过来就是横屏全屏
        w.setPreferredOrientation(window.Orientation.AUTO_ROTATION_RESTRICTED).catch(() => {
        });
      }).catch(() => {
      });
    }
  }

  aboutToDisappear(): void {
    this.gone = true;
    clearTimeout(this.longTimer);
    clearInterval(this.netTimer);
    clearTimeout(this.dimTimer);
    const pip = this.pip;
    this.pip = null;
    if (pip !== null) {
      pip.off('stateChange');
      pip.stopPiP().catch(() => {
      });
    }
    const w = this.win;
    if (w !== null) {
      w.setSpecificSystemBarEnabled('status', true).catch(() => {
      });
      w.setSpecificSystemBarEnabled('navigationIndicator', true).catch(() => {
      });
      w.setWindowKeepScreenOn(false).catch(() => {
      });
      w.off('keyboardHeightChange', this.onKeyboard);
      // 恢复 App 原来的方向设置
      w.setPreferredOrientation(this.origOrientation).catch(() => {
      });
    }
  }

  // ---- 摆放 ----

  /** 没被键盘、按键条挡住的高度 */
  visibleH(): number {
    return this.keyboardUp && this.screen.canInput && !this.inPip ? Math.max(1, this.h - KEY_BAR) : this.h;
  }

  /**
   * 页面大小变了、键盘弹出或收起：画面跟着往上抬、往下放（和微信的输入框一样）。
   * 露出来的地方放不下整个画面时，保证指针（一般就是要打字的地方）看得见；挪指针时画面接着跟
   */
  resize(apply: () => void): void {
    const before = this.contentRect();
    const oldH = this.visibleH();
    apply();
    const r = this.contentRect();
    const newH = this.visibleH();
    if (r.h === before.h && newH !== oldH) {
      this.panY = before.y - (oldH - newH) - (newH - r.h) / 2;
    }
    this.clampPan();
    if (this.keyboardUp) {
      this.revealCursor();
    }
  }

  /** 画面按比例放进来，再按放大倍数和平移挪 */
  contentRect(): Rect {
    const r = new Rect();
    const vw = this.screen.videoW;
    const vh = this.screen.videoH;
    if (this.w <= 0 || this.h <= 0 || vw <= 0 || vh <= 0) {
      return r;
    }
    const s = Math.min(this.w / vw, Math.max(this.h, this.fullH) / vh) * this.zoom;
    r.w = vw * s;
    r.h = vh * s;
    r.x = axis(r.w, this.w, this.panX);
    r.y = axis(r.h, this.visibleH(), this.panY);
    return r;
  }

  /** 平移量收在画面能盖住的范围里（缩小到比屏幕小时居中） */
  clampPan(): void {
    const r = this.contentRect();
    this.panX = r.w <= this.w ? 0 : r.x - (this.w - r.w) / 2;
    const h = this.visibleH();
    this.panY = r.h <= h ? 0 : r.y - (h - r.h) / 2;
  }

  normX(x: number): number {
    const r = this.contentRect();
    return r.w <= 0 ? 0.5 : Math.min(1, Math.max(0, (x - r.x) / r.w));
  }

  normY(y: number): number {
    const r = this.contentRect();
    return r.h <= 0 ? 0.5 : Math.min(1, Math.max(0, (y - r.y) / r.h));
  }

  /** 本机挪了指针：发过去；放大（或键盘挡住一截）时指针靠近边上，画面往那边挪 */
  moveCursor(x: number, y: number): void {
    this.screen.move(x, y);
    if (this.zoom > 1.01 || this.contentRect().h > this.visibleH() + 1) {
      this.revealCursor();
    }
  }

  /** 平移到指针看得见的地方 */
  revealCursor(): void {
    const r = this.contentRect();
    const h = this.visibleH();
    const px = r.x + this.screen.cursorX * r.w;
    const py = r.y + this.screen.cursorY * r.h;
    const margin = 60;
    // 横屏弹着键盘时露出来的只有一小条，上下的边距跟着收窄
    const marginY = Math.min(margin, h / 3);
    let dx = 0;
    let dy = 0;
    if (px < margin) {
      dx = margin - px;
    } else if (px > this.w - margin) {
      dx = this.w - margin - px;
    }
    if (py < marginY) {
      dy = marginY - py;
    } else if (py > h - marginY) {
      dy = h - marginY - py;
    }
    if (dx !== 0 || dy !== 0) {
      this.panX += dx;
      this.panY += dy;
      this.clampPan();
    }
  }

  // ---- 手势 ----

  onTouchEvent(e: TouchEvent): void {
    const ch = e.changedTouches.length > 0 ? e.changedTouches[0] : e.touches[0];
    if (ch === undefined) {
      return;
    }
    switch (e.type) {
      case TouchType.Down:
        this.fingers.set(ch.id, new Point(ch.x, ch.y));
        if (this.fingers.size === 1) {
          this.downTime = e.timestamp;
          this.downX = ch.x;
          this.downY = ch.y;
          this.lastX = ch.x;
          this.lastY = ch.y;
          this.lastTime = e.timestamp;
          this.speed = 0;
          this.maxPointers = 1;
          this.moved = false;
          this.longPressed = false;
          this.dragging = false;
          this.twoFinger = 'undecided';
          clearTimeout(this.longTimer);
          this.longTimer = setTimeout(() => this.onLongPress(), 350);
        } else {
          clearTimeout(this.longTimer);
          this.maxPointers = Math.max(this.maxPointers, this.fingers.size);
          if (this.dragging) {
            this.dragging = false;
            this.screen.dragEnded(this.screen.cursorX, this.screen.cursorY);
          }
          if (this.fingers.size === 2) {
            const c = this.center();
            this.startSpan = Math.max(1, this.span());
            this.startZoom = this.zoom;
            this.startCx = c.x;
            this.startCy = c.y;
            this.lastCx = c.x;
            this.lastCy = c.y;
          }
        }
        break;
      case TouchType.Move:
        e.touches.forEach((p: TouchObject) => {
          if (this.fingers.has(p.id)) {
            this.fingers.set(p.id, new Point(p.x, p.y));
          }
        });
        if (this.maxPointers >= 2) {
          if (this.fingers.size >= 2) {
            this.twoFingerMove();
          }
        } else {
          const p = this.fingers.values().next().value as Point;
          this.oneFingerMove(p.x, p.y, e.timestamp);
        }
        break;
      case TouchType.Up:
        this.fingers.delete(ch.id);
        if (this.fingers.size === 0) {
          this.touchEnded(ch.x, ch.y, e.timestamp);
        }
        break;
      case TouchType.Cancel:
        this.fingers.clear();
        clearTimeout(this.longTimer);
        if (this.dragging) {
          this.screen.dragEnded(this.screen.cursorX, this.screen.cursorY);
        }
        this.dragging = false;
        break;
      default:
        break;
    }
  }

  center(): Point {
    const ps = Array.from(this.fingers.values());
    return new Point((ps[0].x + ps[1].x) / 2, (ps[0].y + ps[1].y) / 2);
  }

  span(): number {
    const ps = Array.from(this.fingers.values());
    return Math.hypot(ps[0].x - ps[1].x, ps[0].y - ps[1].y);
  }

  onLongPress(): void {
    // 浮动鼠标键按着时，画面上的手指只管挪指针：不然这里再按一次、松一次左键，会把正在拖的东西放下
    if (this.maxPointers !== 1 || this.moved || this.fingers.size !== 1 || this.heldMouse.length > 0) {
      return;
    }
    this.longPressed = true;
    if (this.screen.mode === 'touch') {
      // 直接点：长按是右键
      const x = this.normX(this.downX);
      const y = this.normY(this.downY);
      this.screen.cursorX = x;
      this.screen.cursorY = y;
      this.screen.lastLocalMove = Date.now();
      this.screen.click('right', x, y);
    } else {
      // 触控板：按住左键，接着挪手指就是拖
      this.dragging = true;
      this.screen.dragBegan(this.screen.cursorX, this.screen.cursorY);
    }
  }

  oneFingerMove(x: number, y: number, time: number): void {
    const dx = x - this.lastX;
    const dy = y - this.lastY;
    const dt = (time - this.lastTime) / 1e9;
    if (dt > 0) {
      this.speed = Math.hypot(dx, dy) / dt;
    }
    this.lastTime = time;
    if (!this.moved) {
      if (Math.hypot(x - this.downX, y - this.downY) < 8) {
        return;
      }
      this.moved = true;
      clearTimeout(this.longTimer);
      if (this.screen.mode === 'touch' && !this.longPressed && this.heldMouse.length === 0) {
        // 直接点：从按下的地方开始拖
        this.dragging = true;
        const sx = this.normX(this.downX);
        const sy = this.normY(this.downY);
        this.screen.cursorX = sx;
        this.screen.cursorY = sy;
        this.screen.dragBegan(sx, sy);
      }
    }
    this.lastX = x;
    this.lastY = y;
    if (this.screen.mode === 'touch') {
      // 按着浮动鼠标键时手指走到哪儿指针跟到哪儿，对方那边就是按着键拖
      if (this.dragging || this.heldMouse.length > 0) {
        this.moveCursor(this.normX(x), this.normY(y));
      }
      return;
    }
    // 触控板：手指挪多少，指针挪多少（快的时候多挪一点）；按没放大时的画面算，放大以后挪得慢一点、更细
    const r = this.contentRect();
    if (r.w <= 0) {
      return;
    }
    const accel = this.dragging ? 1 : 1 + Math.min(1.5, this.speed / 1200);
    const k = accel * 1.4 / (r.w / this.zoom) / Math.max(1, this.zoom * 0.7);
    this.moveCursor(this.screen.cursorX + dx * k, this.screen.cursorY + dy * k * (r.w / r.h));
  }

  twoFingerMove(): void {
    const c = this.center();
    const sp = this.span();
    if (this.twoFinger === 'undecided') {
      if (Math.abs(sp / this.startSpan - 1) > 0.08) {
        this.twoFinger = 'zoom';
      } else if (Math.hypot(c.x - this.startCx, c.y - this.startCy) > 12) {
        this.twoFinger = 'scroll';
      } else {
        return;
      }
    }
    const dx = c.x - this.lastCx;
    const dy = c.y - this.lastCy;
    this.lastCx = c.x;
    this.lastCy = c.y;
    if (this.twoFinger === 'zoom') {
      // 以两指中间为中心缩放，两指一起挪是平移
      const before = this.contentRect();
      const ax = (c.x - dx - before.x) / Math.max(1, before.w);
      const ay = (c.y - dy - before.y) / Math.max(1, before.h);
      this.zoom = Math.min(5, Math.max(1, this.startZoom * sp / this.startSpan));
      this.panX = 0;
      this.panY = 0;
      const r = this.contentRect();
      this.panX = c.x - ax * r.w - r.x;
      this.panY = c.y - ay * r.h - r.y;
      this.clampPan();
      return;
    }
    // 自然滚动：手指往上推，内容往下滚
    const k = 2.5;
    const x = this.screen.mode === 'touch' ? this.normX(c.x) : this.screen.cursorX;
    const y = this.screen.mode === 'touch' ? this.normY(c.y) : this.screen.cursorY;
    this.screen.wheel(-dx * k, -dy * k, x, y);
  }

  touchEnded(x: number, y: number, time: number): void {
    clearTimeout(this.longTimer);
    const quick = (time - this.downTime) / 1e6 < 300;
    const touch = this.screen.mode === 'touch';
    if (this.dragging) {
      this.screen.dragEnded(touch ? this.normX(x) : this.screen.cursorX, touch ? this.normY(y) : this.screen.cursorY);
    } else if (this.heldMouse.length > 0) {
      // 浮动鼠标键按着：点一下不再另外点击，免得把按着的键松掉
    } else if (this.maxPointers === 1 && !this.moved && !this.longPressed && quick) {
      if (touch) {
        this.screen.cursorX = this.normX(x);
        this.screen.cursorY = this.normY(y);
        this.screen.lastLocalMove = Date.now();
      }
      this.screen.click('left', this.screen.cursorX, this.screen.cursorY);
    } else if (this.maxPointers === 2 && this.twoFinger === 'undecided' && quick) {
      this.screen.click('right', touch ? this.normX(this.startCx) : this.screen.cursorX,
        touch ? this.normY(this.startCy) : this.screen.cursorY);
    }
    this.dragging = false;
  }

  // ---- 键盘 ----

  showKeyboard(): void {
    if (!this.keyboardUp) {
      this.syncedText = '';
      this.inputText = SENTINEL;
    }
    focusControl.requestFocus('remote-screen-keys');
    if (!this.keyboardUp) {
      setTimeout(() => this.inputCtl.caretPosition(1), 0);
    }
  }

  hideKeyboard(): void {
    this.getUIContext().getFocusController().clearFocus();
  }

  /**
   * 输入法打的字（含中文输入法、语音输入）：
   * 绝不在输入/语音过程中把 inputText 重置回 SENTINEL（小艺等输入法检测到文本或光标被外部改写会直接打断语音输入），
   * 而是保留框里的文字，和 syncedText 做增量对比，只发差异（退格 + 新字）。
   * 只有在空框按退格把 SENTINEL 也删掉（value 为空）时才补回 SENTINEL。
   */
  onInput(value: string, preview?: PreviewText): void {
    const typed = value.split(SENTINEL).join('');
    if (preview !== undefined && preview.value.length > 0) {
      // 拼音组字或语音预览中：已确认部分相对 syncedText 没新增就不动已发出的字，避免闪烁
      if (this.syncedText.startsWith(typed)) {
        return;
      }
      this.syncTyped(typed);
      return;
    }
    const wasEmpty = this.syncedText.length === 0;
    this.syncTyped(typed);
    if (value.length === 0) {
      // 删之前只剩 SENTINEL：这次退格是要删被控端光标前面原本的字
      if (wasEmpty) {
        this.screen.tapKey('Backspace');
      }
      this.inputText = SENTINEL;
      setTimeout(() => this.inputCtl.caretPosition(1), 0);
    }
  }

  private syncTyped(target: string): void {
    if (target === this.syncedText) {
      return;
    }
    const diff = diffCodePoints(this.syncedText, target);
    this.syncedText = target;
    for (let i = 0; i < diff.deletes; i++) {
      // 纯删除保留粘住的修饰键；语音纠错替换不消耗修饰键
      this.screen.tapKey('Backspace', diff.added.length === 0);
    }
    if (diff.added.length > 0) {
      const parts = diff.added.split('\n');
      parts.forEach((part: string, i: number) => {
        if (part.length > 0) {
          this.screen.typeText(part);
        }
        if (i < parts.length - 1) {
          this.screen.tapKey('Enter');
        }
      });
    }
  }

  keys(): KeyItem[] {
    const s = this.screen;
    return [
      new KeyItem('Esc', null, null, () => s.tapKey('Escape')),
      new KeyItem('Tab', null, null, () => s.tapKey('Tab')),
      new KeyItem('Ctrl', null, 'ControlLeft', () => s.toggleModifier('ControlLeft')),
      new KeyItem(s.isMac ? '⌥' : 'Alt', null, 'AltLeft', () => s.toggleModifier('AltLeft')),
      new KeyItem(s.isMac ? '⌘' : 'Win', null, 'MetaLeft', () => s.toggleModifier('MetaLeft')),
      new KeyItem('⇧', null, 'ShiftLeft', () => s.toggleModifier('ShiftLeft')),
      new KeyItem('←', $r('app.media.lucide_arrow_left'), null, () => s.tapKey('ArrowLeft')),
      new KeyItem('↑', $r('app.media.lucide_arrow_up'), null, () => s.tapKey('ArrowUp')),
      new KeyItem('↓', $r('app.media.lucide_arrow_down'), null, () => s.tapKey('ArrowDown')),
      new KeyItem('→', $r('app.media.lucide_arrow_right'), null, () => s.tapKey('ArrowRight')),
      new KeyItem(t('删除'), $r('app.media.lucide_delete'), null, () => s.tapKey('Delete'))
    ];
  }

  /** “收起键盘”最常用：固定在按键条最右边，不跟着左边那些键一起滑 */
  hideKey(): KeyItem {
    return new KeyItem(t('收起键盘'), $r('app.media.lucide_keyboard_off'), null, () => this.hideKeyboard());
  }

  // ---- 工具栏、面板的动作 ----

  /** 对方电脑上的组合键：Mac 和 Windows、Linux 不一样（Mac 的 ⌘ 是 MetaLeft） */
  combo(id: string): Combo {
    const mac = this.screen.isMac;
    const cmd = mac ? 'MetaLeft' : 'ControlLeft';
    switch (id) {
      case 'allWindows':
        // Mac 是调度中心，Windows 是任务视图
        return mac ? new Combo('ArrowUp', ['ControlLeft']) : new Combo('Tab', ['MetaLeft']);
      case 'desktop':
        return mac ? new Combo('F3', ['MetaLeft']) : new Combo('KeyD', ['MetaLeft']);
      case 'copy':
        return new Combo('KeyC', [cmd]);
      case 'paste':
        return new Combo('KeyV', [cmd]);
      case 'undo':
        return new Combo('KeyZ', [cmd]);
      case 'selectAll':
        return new Combo('KeyA', [cmd]);
      case 'switchApp':
        return mac ? new Combo('Tab', ['MetaLeft']) : new Combo('Tab', ['AltLeft']);
      case 'lock':
        return mac ? new Combo('KeyQ', ['ControlLeft', 'MetaLeft']) : new Combo('KeyL', ['MetaLeft']);
      default:
        // 任务管理器；Mac 上是“强制退出应用”
        return mac ? new Combo('Escape', ['MetaLeft', 'AltLeft']) : new Combo('Escape', ['ControlLeft', 'ShiftLeft']);
    }
  }

  /** 键帽上的名字：按对方系统的习惯写 */
  keyName(code: string): string {
    const mac = this.screen.isMac;
    switch (code) {
      case 'MetaLeft':
        return mac ? '⌘' : 'Win';
      case 'ControlLeft':
        return mac ? '⌃' : 'Ctrl';
      case 'AltLeft':
        return mac ? '⌥' : 'Alt';
      case 'ShiftLeft':
        return mac ? '⇧' : 'Shift';
      case 'Escape':
        return 'Esc';
      case 'ArrowUp':
        return '↑';
      default:
        return code.startsWith('Key') ? code.substring(3) : code;
    }
  }

  /** 快捷键下面那行小字：Mac 写成 ⌘C，其他写成 Ctrl+C */
  comboText(id: string): string {
    const c = this.combo(id);
    const parts = c.mods.map((m: string) => this.keyName(m)).concat([this.keyName(c.code)]);
    return this.screen.isMac ? parts.join('') : parts.join('+');
  }

  sendCombo(id: string, closePanel: boolean): void {
    const c = this.combo(id);
    this.screen.shortcut(c.code, c.mods);
    if (closePanel) {
      // 关掉面板，马上能看到对方电脑上的反应
      this.showPanel = false;
    }
  }

  openPanel(): void {
    // 面板盖住了画面：先把按着的浮动键松开，免得对方那边一直按着
    this.releaseHeld();
    this.showPanel = true;
  }

  /** 松开按键映射、浮动鼠标键里按着的键 */
  releaseHeld(): void {
    if (this.heldKeys.length > 0 || this.heldMouse.length > 0) {
      this.screen.releaseAll();
    }
    this.heldKeys = [];
    this.heldMouse = [];
  }

  /** 旋转屏幕：强制横屏；再点回竖屏，之后照旧跟着手机转（受系统的方向锁控制） */
  toggleRotation(): void {
    const w = this.win;
    if (w === null) {
      return;
    }
    this.forcedLandscape = !this.forcedLandscape;
    w.setPreferredOrientation(this.forcedLandscape ? window.Orientation.LANDSCAPE : window.Orientation.USER_ROTATION_PORTRAIT)
      .catch(() => {
      });
  }

  /**
   * 小窗（画中画）：系统把画面的 XComponent 整个挪进小窗，Rust 照旧往同一个 Surface 里画。
   * 远控页是盖在首页 Navigation 上面的全屏模态，不在 Navigation 的页面栈里，所以不传 navigationId
   */
  startPip(): void {
    this.showPanel = false;
    const ctx = this.core.ctx;
    if (!this.pipOk || ctx === undefined) {
      this.core.notify(t('这台手机不支持小窗'));
      return;
    }
    const existing = this.pip;
    if (existing !== null) {
      existing.updateContentSize(this.screen.videoW, this.screen.videoH);
      existing.startPiP().catch((e: BusinessError) => this.pipFailed(e));
      return;
    }
    const config: PiPWindow.PiPConfiguration = {
      context: ctx,
      componentController: this.xc,
      // 直播模板：画面一直是实时的，没有进度条
      templateType: PiPWindow.PiPTemplateType.VIDEO_LIVE,
      contentWidth: this.screen.videoW,
      contentHeight: this.screen.videoH
    };
    PiPWindow.create(config).then((c: PiPWindow.PiPController) => {
      this.pip = c;
      c.on('stateChange', (state: PiPWindow.PiPState, reason: string) => this.onPipState(state));
      try {
        // 直播模板自带的暂停键用不上：远程画面停不了
        c.setPiPControlEnabled(PiPWindow.PiPControlType.VIDEO_PLAY_PAUSE, false);
      } catch (e) {
        // 老系统没有这个接口，留着暂停键也不影响
      }
      c.startPiP().catch((e: BusinessError) => this.pipFailed(e));
    }).catch((e: BusinessError) => this.pipFailed(e));
  }

  pipFailed(e: BusinessError): void {
    this.inPip = false;
    this.core.notify(t('开不了小窗：{{error}}', ['error', e.message]));
  }

  onPipState(state: PiPWindow.PiPState): void {
    switch (state) {
      case PiPWindow.PiPState.ABOUT_TO_START:
      case PiPWindow.PiPState.STARTED:
        this.releaseHeld();
        this.inPip = true;
        break;
      case PiPWindow.PiPState.ABOUT_TO_RESTORE:
      case PiPWindow.PiPState.STOPPED:
      case PiPWindow.PiPState.ERROR:
        if (this.inPip) {
          this.inPip = false;
          // XComponent 挪回来了：解码器重来、要一个关键帧，免得花屏
          this.screen.resume();
        }
        break;
      default:
        break;
    }
  }

  // ---- 面板第一排的常用按钮 ----

  tileLabel(id: string): string {
    switch (id) {
      case 'exit':
        return t('退出远控');
      case 'rotate':
        return t('旋转屏幕');
      case 'audio':
        return t('声音');
      case 'viewOnly':
        return t('仅观看');
      default:
        return t('小窗');
    }
  }

  tileIcon(id: string): Resource {
    switch (id) {
      case 'exit':
        return $r('app.media.lucide_log_out_danger');
      case 'rotate':
        return this.forcedLandscape ? $r('app.media.lucide_rotate_cw_accent') : $r('app.media.lucide_rotate_cw');
      case 'audio':
        if (!this.screen.audioAvailable) {
          return $r('app.media.lucide_volume_x_muted');
        }
        return this.screen.audioOn ? $r('app.media.lucide_volume_2_accent') : $r('app.media.lucide_volume_x');
      case 'viewOnly':
        if (!this.screen.canControl) {
          // 对方只给看：显示成已锁
          return $r('app.media.lucide_lock_keyhole_muted');
        }
        return this.screen.viewOnly ? $r('app.media.lucide_eye_accent') : $r('app.media.lucide_eye');
      default:
        return this.pipOk ? $r('app.media.lucide_picture_in_picture_2') : $r('app.media.lucide_picture_in_picture_2_muted');
    }
  }

  tileActive(id: string): boolean {
    switch (id) {
      case 'rotate':
        return this.forcedLandscape;
      case 'audio':
        return this.screen.audioOn;
      case 'viewOnly':
        return this.screen.viewOnly || !this.screen.canControl;
      default:
        return false;
    }
  }

  /** 置灰：对方传不了声音、对方只给看、手机不支持小窗 */
  tileDimmed(id: string): boolean {
    switch (id) {
      case 'audio':
        return !this.screen.audioAvailable;
      case 'viewOnly':
        return !this.screen.canControl;
      case 'pip':
        return !this.pipOk;
      default:
        return false;
    }
  }

  tapTile(id: string): void {
    switch (id) {
      case 'exit':
        this.showPanel = false;
        this.core.closeScreen();
        break;
      case 'rotate':
        this.toggleRotation();
        break;
      case 'audio':
        if (!this.screen.audioAvailable) {
          this.core.notify(t('对方电脑传不了声音'));
        } else {
          this.screen.setAudio(!this.screen.audioOn);
        }
        break;
      case 'viewOnly':
        if (this.screen.canControl) {
          this.releaseHeld();
          this.screen.setViewOnly(!this.screen.viewOnly);
        }
        break;
      default:
        this.startPip();
        break;
    }
  }

  // ---- 面板里的开关、分段 ----

  switchOn(id: string): boolean {
    return id === 'keys' ? this.screen.keyMapping : this.screen.mouseButtons;
  }

  setSwitch(id: string, on: boolean): void {
    if (!on) {
      this.releaseHeld();
    }
    if (id === 'keys') {
      this.screen.keyMapping = on;
    } else {
      this.screen.mouseButtons = on;
    }
  }

  segmentLabel(group: string, value: string): string {
    if (group === 'mode') {
      return value === 'touch' ? t('屏幕触控') : t('鼠标指针');
    }
    if (value === 'sharp') {
      return t('清晰');
    }
    return value === 'balanced' ? t('均衡') : t('流畅');
  }

  segmentOn(group: string, value: string): boolean {
    return group === 'mode' ? this.screen.mode === value : this.screen.quality === value;
  }

  pickSegment(group: string, value: string): void {
    if (group === 'mode') {
      this.screen.mode = value;
    } else if (this.screen.quality !== value) {
      this.screen.setQuality(value);
    }
  }

  shortcutLabel(id: string): string {
    switch (id) {
      case 'copy':
        return t('复制');
      case 'paste':
        return t('粘贴');
      case 'undo':
        return t('撤销');
      case 'selectAll':
        return t('全选');
      case 'allWindows':
        return t('展开所有窗口');
      case 'desktop':
        return t('显示桌面');
      case 'switchApp':
        return t('切换应用');
      case 'lock':
        return t('锁屏');
      default:
        return this.screen.isMac ? t('强制退出') : t('任务管理器');
    }
  }

  // ---- 浮动按键的摆放 ----

  /** 浮动按键摆在工具栏上面 */
  bottomInset(): number {
    return 92;
  }

  /** 按键映射的键的大小：竖屏窄的手机上左右两组也放得下 */
  keySize(): number {
    return Math.min(52, Math.max(36, (this.w - EDGE * 2 - 24 - GAP * 4) / 6));
  }

  /** 按键映射右边那组（三行）最上面的位置 */
  keysTop(): number {
    const k = this.keySize();
    return this.h - this.bottomInset() - GAP - k * 3 - GAP * 2;
  }

  gameKeyRect(code: string): Rect {
    const k = this.keySize();
    const step = k + GAP;
    const bottom = this.h - this.bottomInset() - GAP;
    const r = new Rect();
    r.w = k;
    r.h = k;
    // 左下：W 在上，A S D 在下
    const lx = EDGE;
    const ly = bottom - k - step;
    // 右下：三行
    const rx = this.w - EDGE - (k * 3 + GAP * 2);
    const ry = this.keysTop();
    switch (code) {
      case 'KeyW':
        r.x = lx + step;
        r.y = ly;
        break;
      case 'KeyA':
        r.x = lx;
        r.y = ly + step;
        break;
      case 'KeyS':
        r.x = lx + step;
        r.y = ly + step;
        break;
      case 'KeyD':
        r.x = lx + step * 2;
        r.y = ly + step;
        break;
      case 'Escape':
        r.x = rx;
        r.y = ry;
        break;
      case 'KeyQ':
        r.x = rx + step;
        r.y = ry;
        break;
      case 'KeyE':
        r.x = rx + step * 2;
        r.y = ry;
        break;
      case 'KeyR':
        r.x = rx;
        r.y = ry + step;
        break;
      case 'KeyF':
        r.x = rx + step;
        r.y = ry + step;
        break;
      case 'ShiftLeft':
        r.x = rx + step * 2;
        r.y = ry + step;
        break;
      default:
        // 空格：占右边一整行
        r.x = rx;
        r.y = ry + step * 2;
        r.w = k * 3 + GAP * 2;
        break;
    }
    return r;
  }

  gameKeyLabel(code: string): string {
    switch (code) {
      case 'Escape':
        return 'Esc';
      case 'ShiftLeft':
        return '⇧';
      case 'Space':
        return t('空格');
      default:
        return code.substring(3);
    }
  }

  /** 浮动鼠标键的高度：按键映射开着时挪到那些键的上面，不重叠 */
  mouseKeyY(): number {
    if (this.screen.keyMapping) {
      return Math.max(EDGE, this.keysTop() - MOUSE_KEY - 12);
    }
    return this.h - this.bottomInset() - MOUSE_KEY - GAP;
  }

  mouseKeyX(button: string): number {
    return button === 'left' ? SIDE : this.w - SIDE - MOUSE_KEY;
  }

  /** 滚轮条：右键正上方一条竖着的，高度按屏幕剩下的地方定 */
  stripRect(): Rect {
    const r = new Rect();
    const bottom = this.mouseKeyY() - 12;
    r.w = 40;
    r.h = Math.min(200, bottom - 80);
    r.x = this.w - SIDE - MOUSE_KEY / 2 - r.w / 2;
    r.y = bottom - r.h;
    return r;
  }

  /** 按键映射开着时右边的地方不够，滚轮条不显示（两指拖照样能滚） */
  showStrip(): boolean {
    return !this.screen.keyMapping && this.stripRect().h >= 80;
  }

  /** 浮动按键（鼠标键、按键映射）只在能操作、在放画面、键盘没弹出来、不在小窗时显示 */
  floatingVisible(): boolean {
    return !this.inPip && !this.keyboardUp && this.screen.phase === 'live' && this.screen.hasVideo && this.screen.canInput;
  }

  // ---- 浮动按键的触摸：按下、松开分开发，每个键各收各的手指，多指同时按互不影响 ----

  onMouseKeyTouch(button: string, e: TouchEvent): void {
    e.stopPropagation();
    if (e.type === TouchType.Down) {
      if (!this.heldMouse.includes(button)) {
        this.heldMouse = this.heldMouse.concat([button]);
        this.screen.mouseButton(button, true);
      }
    } else if (e.type === TouchType.Up || e.type === TouchType.Cancel) {
      if (this.heldMouse.includes(button)) {
        this.heldMouse = this.heldMouse.filter((b: string) => b !== button);
        this.screen.mouseButton(button, false);
      }
    }
  }

  onGameKeyTouch(code: string, e: TouchEvent): void {
    e.stopPropagation();
    if (e.type === TouchType.Down) {
      if (!this.heldKeys.includes(code)) {
        this.heldKeys = this.heldKeys.concat([code]);
        this.screen.key(code, true);
      }
    } else if (e.type === TouchType.Up || e.type === TouchType.Cancel) {
      if (this.heldKeys.includes(code)) {
        this.heldKeys = this.heldKeys.filter((c: string) => c !== code);
        this.screen.key(code, false);
      }
    }
  }

  /** 滚轮条：手指往上拖是往上滚（滚轮的 dy 为负），位移放大一点手感顺 */
  onStripTouch(e: TouchEvent): void {
    e.stopPropagation();
    const ch = e.changedTouches.length > 0 ? e.changedTouches[0] : e.touches[0];
    if (ch === undefined) {
      return;
    }
    if (e.type === TouchType.Down) {
      this.stripY = ch.y;
    } else if (e.type === TouchType.Move) {
      const dy = ch.y - this.stripY;
      this.stripY = ch.y;
      if (dy !== 0) {
        this.screen.wheelAtPointer(dy * 3);
      }
    }
  }

  // ---- 界面 ----

  build() {
    Stack({ alignContent: Alignment.TopStart }) {
      XComponent({ id: 'remote-screen', type: XComponentType.SURFACE, controller: this.xc })
        .position({ x: this.contentRect().x, y: this.contentRect().y })
        .width(this.contentRect().w)
        .height(this.contentRect().h)
        .hitTestBehavior(HitTestMode.None)

      if (this.screen.cursorImage !== null && this.screen.cursorVisible) {
        this.cursor()
      }

      // 手势层：盖在画面上面
      Column()
        .width('100%')
        .height('100%')
        .onTouch((e: TouchEvent) => this.onTouchEvent(e))

      // 藏起来的输入框：系统键盘（包括中文输入法）打的字从这里拿
      TextInput({ text: this.inputText!!, controller: this.inputCtl })
        .id('remote-screen-keys')
        .width(1)
        .height(1)
        .opacity(0)
        .position({ x: 0, y: 0 })
        .focusable(true)
        .enterKeyType(EnterKeyType.Send)
        .onChange((value: string, preview?: PreviewText) => this.onInput(value, preview))
        .onSubmit((key: EnterKeyType, event?: SubmitEvent) => {
          this.screen.tapKey('Enter');
          event?.keepEditableState();
        })

      this.status()

      if (this.screen.viewOnly && this.screen.phase === 'live' && !this.inPip) {
        this.viewOnlyBadge()
      }

      // 浮动按键：盖在手势层上面，按在它们上面的手指不算画面上的手势
      if (this.floatingVisible()) {
        if (this.screen.keyMapping) {
          ForEach(GAME_KEYS, (code: string) => {
            this.gameKey(code)
          }, (code: string) => code)
        }
        if (this.screen.mouseButtons) {
          this.mouseKey('left')
          this.mouseKey('right')
          if (this.showStrip()) {
            this.wheelStrip()
          }
        }
      }

      // 画面在小窗里时页面上什么都不放
      Column() {
        if (this.inPip) {
          Blank()
        } else if (this.keyboardUp && this.screen.canInput) {
          this.keyBar()
        } else {
          this.bottomBar()
        }
      }
      .width('100%')
      .height('100%')
      .justifyContent(FlexAlign.End)
      .alignItems(HorizontalAlign.End)
      .hitTestBehavior(HitTestMode.Transparent)
      // 一个组件只能挂一个面板：操作面板挂在最外层，连接详情挂在这里
      .bindSheet(this.showNetwork!!, this.networkPanel(), {
        detents: [SheetSize.MEDIUM, SheetSize.LARGE],
        backgroundColor: Hero.surface,
        title: { title: this.showNetCheck ? t('网络诊断') : t('连接详情') }
      })
    }
    .width('100%')
    .height('100%')
    .clip(true)
    .backgroundColor(Color.Black)
    // 横屏时刘海、两侧也铺满，不留安全区的黑边
    .expandSafeArea([SafeAreaType.SYSTEM, SafeAreaType.CUTOUT],
      [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM, SafeAreaEdge.START, SafeAreaEdge.END])
    .onAreaChange((_: Area, a: Area) => {
      const w = a.width as number;
      const h = a.height as number;
      this.resize(() => {
        // 宽度没变只是变矮，那是键盘弹出来了；宽度变了是转屏，重新记
        this.fullH = w === this.w ? Math.max(this.fullH, h) : h;
        this.w = w;
        this.h = h;
      });
    })
    .bindSheet(this.showPanel!!, this.panel(), {
      detents: [SheetSize.MEDIUM, SheetSize.LARGE],
      backgroundColor: Hero.surface,
      title: { title: this.screen.name }
    })
  }

  /** 指针图案按对方屏幕上的大小缩放，太小了手机上看不清，至少 20 高 */
  @Builder
  cursor() {
    Image(this.screen.cursorImage)
      .width(this.cursorScale() * this.screen.cursorW)
      .height(this.cursorScale() * this.screen.cursorH)
      .position({
        x: this.contentRect().x + this.screen.cursorX * this.contentRect().w - this.screen.cursorHotX * this.cursorScale(),
        y: this.contentRect().y + this.screen.cursorY * this.contentRect().h - this.screen.cursorHotY * this.cursorScale()
      })
      .interpolation(ImageInterpolation.High)
      .hitTestBehavior(HitTestMode.None)
  }

  cursorScale(): number {
    const d = this.screen.started?.displays.find((x: ScreenDisplay) => x.id === this.screen.display);
    const screenWidth = d?.width ?? this.screen.videoW;
    const r = this.contentRect();
    const scale = screenWidth > 0 ? r.w / screenWidth : 1;
    return Math.max(scale, 20 / Math.max(1, this.screen.cursorH));
  }

  /** 画面上面的提示：等同意、暂停、结束 */
  @Builder
  status() {
    if (this.screen.phase === 'opening') {
      this.card()
    } else if (this.screen.phase === 'live') {
      if (!this.screen.hasVideo) {
        Column() {
          LoadingProgress().width(36).height(36).color(Color.White)
        }.width('100%').height('100%').justifyContent(FlexAlign.Center).hitTestBehavior(HitTestMode.None)
      } else if (!this.screen.canControl && this.screen.started?.control_note) {
        Column() {
          Text(t('只能看，不能操作：{{reason}}', ['reason', tr(this.screen.started?.control_note ?? '')]))
            .fontSize(13).fontColor(Color.White)
            .padding({ left: 14, right: 14, top: 8, bottom: 8 })
            .backgroundColor('#99000000').borderRadius(999)
        }.width('100%').padding({ top: 12, left: 24, right: 24 }).hitTestBehavior(HitTestMode.None)
      }
    } else {
      this.card()
    }
  }

  @Builder
  card() {
    Column() {
      Column({ space: 12 }) {
        if (this.screen.phase === 'opening') {
          LoadingProgress().width(28).height(28).color(Color.White)
          Text(t('等待对方同意…')).fontSize(17).fontWeight(FontWeight.Medium).fontColor(Color.White)
          Text(t('对方电脑上会弹窗问要不要让你看、能不能操作。')).fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
          Button(t('取消')).width('100%').height(46).backgroundColor(Hero.accent).onClick(() => this.core.closeScreen())
        } else if (this.screen.phase === 'paused') {
          Image($r('app.media.lucide_circle_pause')).width(32).height(32)
          Text(this.screen.relay ? t('现在这条连接走的是中继，画面暂停') : t('正在找直连的路，画面暂停'))
            .fontSize(17).fontWeight(FontWeight.Medium).fontColor(Color.White).textAlign(TextAlign.Center)
          Text(t('远程画面只走直连，直连接通后自动接着放。')).fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
        } else if (this.core.reconnecting.has(this.screen.endpointId)) {
          LoadingProgress().width(28).height(28).color(Color.White)
          Text(t('正在重新连接…')).fontSize(17).fontWeight(FontWeight.Medium).fontColor(Color.White)
          Button(t('关闭')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground)
            .onClick(() => this.core.closeScreen())
        } else {
          Image($r('app.media.lucide_monitor')).width(32).height(32)
          Text(this.screen.closedReason === null ? t('远程画面已结束') : t('远程画面断开了'))
            .fontSize(17).fontWeight(FontWeight.Medium).fontColor(Color.White)
          if (this.screen.closedReason !== null) {
            Text(this.screen.closedReason).fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
          }
          Row({ space: 12 }) {
            Button(t('关闭')).layoutWeight(1).height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground)
              .onClick(() => this.core.closeScreen())
            Button(t('重新打开')).layoutWeight(1).height(46).backgroundColor(Hero.accent).onClick(() => this.core.reopenScreen())
          }.width('100%')
        }
      }
      .width('100%')
      .constraintSize({ maxWidth: 340 })
      .padding(24)
      .backgroundColor('#EB18181B')
      .borderRadius(22)
    }
    .width('100%').height('100%').justifyContent(FlexAlign.Center).padding(24)
  }

  /** 仅观看时画面左上角的小标记 */
  @Builder
  viewOnlyBadge() {
    Row({ space: 5 }) {
      Image($r('app.media.lucide_eye')).width(14).height(14)
      Text(t('仅观看')).fontSize(12).fontColor(Color.White)
    }
    .padding({ left: 10, right: 10, top: 5, bottom: 5 })
    .backgroundColor('#99000000')
    .borderRadius(999)
    .position({ x: 16, y: 16 })
    .hitTestBehavior(HitTestMode.None)
  }

  /**
   * 平时的工具栏，固定在右下角：连接详情、操作、键盘。键盘在最右边，和弹出键盘后的“收起键盘”同一侧。
   * 几秒没碰就变淡，少挡画面；能上下拖，免得挡住对方屏幕的角。不能操作（或开了仅观看）时没有键盘
   */
  @Builder
  bottomBar() {
    Row({ space: 8 }) {
      Button({ type: ButtonType.Circle, stateEffect: true }) {
        this.signalBars(1)
      }
      .width(48).height(48)
      .accessibilityText(t('连接详情'))
      .onClick(() => {
        this.wakeBar();
        this.showNetCheck = false;
        this.showNetwork = true;
        this.sampleNet();
      })
      .attributeModifier(new GlassButton('#8C000000'))

      this.roundButton(t('操作'), $r('app.media.lucide_sliders_horizontal'), () => this.openPanel())
      if (this.screen.canInput) {
        this.roundButton(t('键盘'), $r('app.media.lucide_keyboard'), () => this.showKeyboard())
      }
    }
    .margin({ right: 8, bottom: 28 })
    .translate({ y: this.canLift() ? -this.screen.toolbarLift * this.liftRange() : 0 })
    .opacity(this.barDimmed ? 0.6 : 1)
    .animation({ duration: 250 })
    .priorityGesture(PanGesture({ direction: PanDirection.Vertical, distance: 10 })
      .onActionStart(() => {
        this.liftFrom = this.screen.toolbarLift;
        this.wakeBar();
      })
      .onActionUpdate((e: GestureEvent) => {
        if (this.canLift()) {
          this.screen.toolbarLift = Math.min(1, Math.max(0, this.liftFrom - e.offsetY / this.liftRange()));
        }
      })
      .onActionEnd(() => {
        this.screen.saveToolbarLift();
        this.wakeBar();
      }))
  }

  /** 画面上浮着鼠标键、按键映射时工具栏固定在底下，不然会压在一起 */
  canLift(): boolean {
    return !(this.floatingVisible() && (this.screen.mouseButtons || this.screen.keyMapping));
  }

  liftRange(): number {
    return Math.max(1, this.h - 48 - 28 - 60);
  }

  /** 碰了工具栏：亮起来，几秒后再变淡 */
  wakeBar(): void {
    this.barDimmed = false;
    clearTimeout(this.dimTimer);
    this.dimTimer = setTimeout(() => {
      this.barDimmed = this.screen.phase === 'live' && this.screen.hasVideo;
    }, 4000);
  }

  /** 玻璃圆钮，只放图标，读屏念 label */
  @Builder
  roundButton(label: string, icon: Resource, action: () => void) {
    Button({ type: ButtonType.Circle, stateEffect: true }) {
      Image(icon).width(21).height(21)
    }
    .width(48).height(48)
    .accessibilityText(label)
    .onClick(() => {
      this.wakeBar();
      action();
    })
    .attributeModifier(new GlassButton('#8C000000'))
  }

  // ---- 连接详情 ----

  /** 取一次连接详情。断着的时候留着最后一次的数 */
  sampleNet(): void {
    const s = this.core.connStats(this.screen.endpointId);
    if (s === null) {
      return;
    }
    const last = this.net;
    // 重连以后从头计数，不能和断开前的比
    this.netBefore = last !== null && last.recv_bytes <= s.recv_bytes && last.sent_bytes <= s.sent_bytes &&
      last.sent_packets <= s.sent_packets ? last : null;
    this.netBeforeAt = this.netAt;
    this.net = s;
    this.netAt = Date.now();
  }

  /** 亮几格，和桌面端一样分档：80 毫秒内好，200 以内一般，再高就差 */
  signalOn(): number {
    const rtt = this.net?.path.rtt_ms ?? null;
    return rtt === null ? 0 : rtt < 80 ? 4 : rtt < 200 ? 3 : 2;
  }

  signalColor(): string {
    const on = this.signalOn();
    return on === 4 ? Hero.success : on === 3 ? Hero.warning : on === 2 ? Hero.danger : Hero.foreground;
  }

  /** 信号格：五格都画出来，没亮的淡一些 */
  @Builder
  signalBars(scale: number) {
    Row({ space: 2 * scale }) {
      ForEach(SIGNAL_BARS, (i: number) => {
        Column()
          .width(2.2 * scale)
          .height((3 + 3.4 * i) * scale)
          .borderRadius(1.1 * scale)
          .backgroundColor(i < this.signalOn() ? this.signalColor() : '#4DFFFFFF')
      }, (i: number) => i.toString())
    }
    .alignItems(VerticalAlign.Bottom)
  }

  @Builder
  networkPanel() {
    // 点了“检测手机的网络”：面板里换成网络诊断，不再叠一层
    if (this.showNetCheck) {
      NetCheckPanel()
    } else {
      this.networkDetails()
    }
  }

  @Builder
  networkDetails() {
    Scroll() {
      Column() {
        Column() {
          Row({ space: 10 }) {
            this.signalBars(1.1)
            Text(t('网络延时')).fontSize(16).fontWeight(FontWeight.Medium).fontColor(Hero.foreground).layoutWeight(1)
            Text(this.netValue('rtt')).fontSize(21).fontWeight(FontWeight.Medium).fontColor(this.signalColor())
          }
          .width('100%').padding({ left: 14, right: 14, top: 12, bottom: 12 })
          this.panelDivider()
          this.netRow('speed')
          this.panelDivider()
          this.netRow('loss')
        }
        .width('100%').borderRadius(16).backgroundColor(Hero.surfaceSecondary).clip(true)

        sectionHeader(t('画面'))
        this.netGroup(NET_SCREEN)
        sectionHeader(t('网络'))
        this.netGroup(NET_PATH)
        Column().height(12)
        this.netGroup(NET_PEER)
        Button(t('检测手机的网络')).width('100%').height(46).margin({ top: 12 })
          .backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
            this.showNetCheck = true;
          })
      }
      .padding({ left: 16, right: 16, bottom: 24 })
    }
    .scrollBar(BarState.Off)
    .edgeEffect(EdgeEffect.Spring)
    .width('100%')
    .height('100%')
  }

  @Builder
  netGroup(ids: string[]) {
    Column() {
      ForEach(ids, (id: string, i: number) => {
        if (i > 0) {
          this.panelDivider()
        }
        this.netRow(id)
      }, (id: string) => id)
    }
    .width('100%').borderRadius(16).backgroundColor(Hero.surfaceSecondary).clip(true)
  }

  @Builder
  netRow(id: string) {
    Row({ space: 12 }) {
      Text(this.netLabel(id)).fontSize(14.5).fontColor(Hero.foreground)
      Text(this.netValue(id)).fontSize(14.5).fontColor(Hero.muted).textAlign(TextAlign.End).layoutWeight(1)
        .copyOption(CopyOptions.LocalDevice)
    }
    .width('100%').padding({ left: 14, right: 14, top: 11, bottom: 11 })
  }

  netLabel(id: string): string {
    switch (id) {
      case 'speed':
        return t('带宽占用');
      case 'loss':
        return t('丢包率');
      case 'size':
        return t('分辨率');
      case 'fps':
        return t('帧率');
      case 'bitrate':
        return t('码率上限');
      case 'channel':
        return t('视频通道');
      case 'codec':
        return t('编码');
      case 'path':
        return t('线路');
      case 'crypto':
        return t('加密');
      case 'remote':
        return t('对方地址');
      case 'local':
        return t('本机地址');
      case 'version':
        return t('对方版本');
      default:
        return t('对方系统');
    }
  }

  netValue(id: string): string {
    const s = this.net;
    const none = '—';
    const playing = this.screen.fps >= 0;
    switch (id) {
      case 'rtt':
        return s === null || s.path.rtt_ms === null ? none : `${s.path.rtt_ms} ms`;
      case 'speed':
        return this.netSpeed();
      case 'loss':
        return this.netLoss();
      case 'size':
        return this.screen.codec === '' ? none : `${this.screen.videoW} × ${this.screen.videoH}`;
      case 'fps':
        return playing ? t('{{fps}} 帧/秒', ['fps', this.screen.fps]) : none;
      case 'bitrate':
        return playing ? `${(this.screen.bitrate / 1000000).toFixed(1)} Mbps` : none;
      case 'channel':
        return playing ? (this.screen.webrtc ? 'WebRTC' : 'QUIC') : none;
      case 'codec':
        return this.screen.codec === '' ? none : this.screen.codec;
      case 'path':
        return s === null ? none : this.netPath(s);
      case 'crypto':
        return t('QUIC · TLS 1.3 端到端');
      case 'remote':
        return s === null ? none : (netHost(s.remote) ?? none);
      case 'local':
        return s === null ? none : (netLocal(s) ?? none);
      case 'version':
        return s === null ? none : (s.version ?? t('0.1.4 以前的版本'));
      default:
        return s?.os ?? platformName(this.screen.platform);
    }
  }

  netPath(s: ConnStatsView): string {
    if (s.hop) {
      return t('好友跳转');
    }
    switch (s.path.kind) {
      case 'ipv6':
        return t('IPv6 直连');
      case 'ipv4':
        return t('IPv4 直连');
      case 'relay':
        return t('中继');
      case 'local':
        return t('本机');
      default:
        return t('连接中');
    }
  }

  netSpeed(): string {
    const s = this.net;
    const b = this.netBefore;
    if (s === null || b === null) {
      return t('统计中…');
    }
    const seconds = Math.max(0.001, (this.netAt - this.netBeforeAt) / 1000);
    return `↑ ${netRate((s.sent_bytes - b.sent_bytes) / seconds)}  ↓ ${netRate((s.recv_bytes - b.recv_bytes) / seconds)}`;
  }

  /** 这一秒发得够多就按这一秒算，发得少就看从连上到现在的 */
  netLoss(): string {
    const s = this.net;
    const b = this.netBefore;
    if (s === null) {
      return t('统计中…');
    }
    let ratio = s.sent_packets > 0 ? s.lost_packets / s.sent_packets : 0;
    if (b !== null && s.sent_packets - b.sent_packets >= 20) {
      ratio = (s.lost_packets - b.lost_packets) / (s.sent_packets - b.sent_packets);
    }
    return `${(Math.max(0, ratio) * 100).toFixed(1)}%`;
  }

  /** 浮动鼠标键：左键在左下、右键在右下 */
  @Builder
  mouseKey(button: string) {
    Button({ type: ButtonType.Circle, stateEffect: true }) {
      Image(button === 'left' ? $r('app.media.lucide_mouse_left') : $r('app.media.lucide_mouse_right')).width(24).height(24)
    }
    .width(MOUSE_KEY).height(MOUSE_KEY)
    .position({ x: this.mouseKeyX(button), y: this.mouseKeyY() })
    .accessibilityText(button === 'left' ? t('鼠标左键') : t('鼠标右键'))
    .onTouch((e: TouchEvent) => this.onMouseKeyTouch(button, e))
    .attributeModifier(new GlassButton(this.heldMouse.includes(button) ? '#990485F7' : '#8C000000',
      this.heldMouse.includes(button) ? '#590485F7' : undefined))
  }

  @Builder
  wheelStrip() {
    Button({ type: ButtonType.Normal, stateEffect: false }) {
      Image($r('app.media.lucide_chevrons_up_down')).width(20).height(20)
    }
    .width(this.stripRect().w)
    .height(this.stripRect().h)
    .borderRadius(20)
    .position({ x: this.stripRect().x, y: this.stripRect().y })
    .accessibilityText(t('滚轮'))
    .onTouch((e: TouchEvent) => this.onStripTouch(e))
    .attributeModifier(new GlassButton('#8C000000'))
  }

  /** 按键映射的一个键：半透明玻璃，字在中间，按着时变蓝 */
  @Builder
  gameKey(code: string) {
    Button({ type: code === 'Space' ? ButtonType.Capsule : ButtonType.Circle, stateEffect: true }) {
      Text(this.gameKeyLabel(code)).fontSize(code === 'Space' ? 14 : 17).fontWeight(FontWeight.Medium).maxLines(1)
        .fontColor(this.heldKeys.includes(code) ? Hero.accent : Color.White)
    }
    .width(this.gameKeyRect(code).w)
    .height(this.gameKeyRect(code).h)
    .position({ x: this.gameKeyRect(code).x, y: this.gameKeyRect(code).y })
    .opacity(0.85)
    .accessibilityText(this.gameKeyLabel(code))
    .onTouch((e: TouchEvent) => this.onGameKeyTouch(code, e))
    .attributeModifier(new GlassButton(this.heldKeys.includes(code) ? '#590485F7' : '#73000000',
      this.heldKeys.includes(code) ? '#590485F7' : undefined))
  }

  /**
   * 键盘弹着时的按键条：手机键盘上没有的键。修饰键按一下粘住，下一个键或点击带上它。
   * 一个个圆按钮，和底部工具栏一样；“收起键盘”最常用，固定在最右边。
   * 左边的键能横着滑，哪边还有没露出来的，哪边渐隐，后面不垫底色
   */
  @Builder
  keyBar() {
    Row() {
      this.scrollKeys()
      this.keyButton(this.hideKey(), false)
    }
    .width('100%')
    .height(KEY_BAR)
    .padding({ right: 8 })
  }

  @Builder
  scrollKeys() {
    Stack() {
      Scroll(this.keyScroller) {
        Row({ space: this.keyGap() }) {
          ForEach(this.keys(), (k: KeyItem) => {
            this.keyButton(k, k.modifier !== null && this.screen.modifiers.includes(k.modifier))
          }, (k: KeyItem) => k.label + (k.modifier !== null && this.screen.modifiers.includes(k.modifier)))
        }
        .padding({ left: 8, right: 6 })
      }
      .width('100%')
      .align(Alignment.Start)
      .scrollable(ScrollDirection.Horizontal)
      .scrollBar(BarState.Off)
      .onDidScroll(() => this.updateKeyEdges())
      .onAreaChange(() => this.updateKeyEdges())

      // 用渐变把两边擦淡：只留下渐变不透明的地方，底下的画面照样透出来；不接触摸
      Row()
        .width('100%')
        .height('100%')
        .linearGradient({
          direction: GradientDirection.Right,
          colors: [[this.moreLeft ? '#00000000' : '#FF000000', 0], ['#FF000000', this.fadeStop()],
            ['#FF000000', 1 - this.fadeStop()], [this.moreRight ? '#00000000' : '#FF000000', 1]]
        })
        .blendMode(BlendMode.DST_IN, BlendApplyType.OFFSCREEN)
        .hitTestBehavior(HitTestMode.None)
    }
    .height('100%')
    .layoutWeight(1)
    .blendMode(BlendMode.SRC_OVER, BlendApplyType.OFFSCREEN)
  }

  /** 能滑的那一段有多宽：去掉右边的“收起键盘”和边距 */
  keysWidth(): number {
    return Math.max(1, this.w - KEY_SIZE - 8);
  }

  /** 渐隐那一段占多宽（0~1） */
  fadeStop(): number {
    return Math.min(0.3, 28 / this.keysWidth());
  }

  /** 横屏放得下就把间距摊开，放不下就紧着排、横着滑 */
  keyGap(): number {
    const n = this.keys().length;
    return Math.min(20, Math.max(6, (this.keysWidth() - 14 - KEY_SIZE * n) / (n - 1)));
  }

  updateKeyEdges(): void {
    const n = this.keys().length;
    const content = 14 + KEY_SIZE * n + this.keyGap() * (n - 1);
    this.moreLeft = (this.keyScroller.currentOffset()?.xOffset ?? 0) > 2;
    this.moreRight = content > this.keysWidth() + 2 && !this.keyScroller.isAtEnd();
  }

  /** 一个圆键；粘住的修饰键是主题色。这里不挂系统的玻璃材质：外面一层要做渐隐，材质叠在里面不一定画得对 */
  @Builder
  keyButton(k: KeyItem, active: boolean) {
    Button({ type: ButtonType.Circle, stateEffect: true }) {
      if (k.icon !== null) {
        Image(k.icon).width(19).height(19)
      } else {
        Text(k.label).fontSize(14).fontWeight(FontWeight.Medium).maxLines(1).fontColor(Color.White)
      }
    }
    .width(KEY_SIZE).height(KEY_SIZE).padding(0)
    .backgroundColor(active ? Hero.accent : '#8C000000')
    .border({ width: 1, color: '#24FFFFFF', radius: KEY_SIZE / 2 })
    .accessibilityText(k.label)
    .onClick(k.action)
  }

  // ---- 操作面板 ----

  /**
   * 操作面板（半屏，往上拖能拉满）：常用按钮一排、操作、画面、快捷键。
   * 面板里的状态都在 RemoteScreenModel 上，关掉面板再打开还在；这些 builder 只收固定的 id，状态在里面读，开关一拨马上刷新
   */
  @Builder
  panel() {
    Scroll() {
      Column() {
        Scroll() {
          Row({ space: 10 }) {
            ForEach(TILES, (id: string) => {
              this.tile(id)
            }, (id: string) => id)
          }
          .padding({ left: 16, right: 16, top: 4, bottom: 4 })
        }
        .scrollable(ScrollDirection.Horizontal)
        .scrollBar(BarState.Off)
        .width('100%')

        Column() {
          sectionHeader(t('操作'))
          Column() {
            this.switchRow('keys')
            this.panelDivider()
            Column({ space: 8 }) {
              Text(t('触控方式')).fontSize(15.5).fontColor(Hero.foreground).width('100%')
              Row() {
                this.segment('mode', 'touch')
                this.segment('mode', 'trackpad')
              }
              .width('100%').padding(3).borderRadius(10).backgroundColor(Hero.background)
            }
            .padding({ left: 14, right: 14, top: 10, bottom: 12 })
            this.panelDivider()
            this.switchRow('mouse')
          }
          .width('100%').borderRadius(16).backgroundColor(Hero.surfaceSecondary).clip(true)
          .enabled(this.screen.canControl)
          .opacity(this.screen.canControl ? 1 : 0.45)

          sectionHeader(t('画面'))
          Column() {
            Column({ space: 8 }) {
              Text(t('画质')).fontSize(15.5).fontColor(Hero.foreground).width('100%')
              Row() {
                this.segment('quality', 'sharp')
                this.segment('quality', 'balanced')
                this.segment('quality', 'smooth')
              }
              .width('100%').padding(3).borderRadius(10).backgroundColor(Hero.background)
              if (this.screen.fps >= 0) {
                Text(`${this.screen.fps} fps · ${(this.screen.bitrate / 1000000).toFixed(1)} Mbps · ${this.screen.webrtc ? 'WebRTC' : 'QUIC'}`)
                  .fontSize(12.5).fontColor(Hero.muted).fontFamily('monospace').width('100%')
              }
            }
            .padding({ left: 14, right: 14, top: 10, bottom: 12 })
            if ((this.screen.started?.displays.length ?? 0) > 1) {
              this.panelDivider()
              Text(t('屏幕')).fontSize(15.5).fontColor(Hero.foreground).width('100%')
                .padding({ left: 14, right: 14, top: 10, bottom: 2 })
              ForEach(this.screen.started?.displays ?? [], (d: ScreenDisplay) => {
                this.displayRow(d.id, d.name)
              }, (d: ScreenDisplay) => d.id)
            }
          }
          .width('100%').borderRadius(16).backgroundColor(Hero.surfaceSecondary).clip(true)

          sectionHeader(t('快捷键'))
          Flex({ wrap: FlexWrap.Wrap }) {
            ForEach(SHORTCUTS, (id: string) => {
              Column() {
                this.shortcutTile(id)
              }
              .width('25%').padding(4)
            }, (id: string) => id)
          }
          .width('100%')
          .enabled(this.screen.canInput)
          .opacity(this.screen.canInput ? 1 : 0.45)
        }
        .padding({ left: 16, right: 16, bottom: 24 })
      }
    }
    .scrollBar(BarState.Off)
    .edgeEffect(EdgeEffect.Spring)
    // 要给定高度：不给的话 Scroll 跟着内容一样高，面板装不下的部分被截掉，滚也滚不动
    .width('100%')
    .height('100%')
  }

  /** 常用按钮：图标加一行字的方块 */
  @Builder
  tile(id: string) {
    Button({ type: ButtonType.Normal, stateEffect: true }) {
      Column({ space: 6 }) {
        Image(this.tileIcon(id)).width(22).height(22)
        Text(this.tileLabel(id)).fontSize(12).maxFontSize(12).minFontSize(9).maxLines(1)
          .fontColor(this.tileActive(id) && !this.tileDimmed(id) ? Hero.accent : Hero.foreground)
      }
      .padding({ left: 4, right: 4 })
    }
    .width(76).height(76).borderRadius(18)
    .opacity(this.tileDimmed(id) ? 0.45 : 1)
    // 对方只给看时“仅观看”这一格锁住，不能点
    .enabled(id !== 'viewOnly' || this.screen.canControl)
    .accessibilityText(this.tileLabel(id))
    .onClick(() => this.tapTile(id))
    .attributeModifier(new GlassButton(this.tileActive(id) && !this.tileDimmed(id) ? '#380485F7' : Hero.tile,
      this.tileActive(id) && !this.tileDimmed(id) ? '#590485F7' : undefined))
  }

  @Builder
  switchRow(id: string) {
    Row({ space: 12 }) {
      Text(id === 'keys' ? t('启用按键映射') : t('显示鼠标按键')).fontSize(15.5).fontColor(Hero.foreground).layoutWeight(1)
      Toggle({ type: ToggleType.Switch, isOn: this.switchOn(id) })
        .selectedColor(Hero.accent)
        .onChange((on: boolean) => this.setSwitch(id, on))
    }
    .width('100%').padding({ left: 14, right: 10, top: 8, bottom: 8 })
  }

  /** 分段选择的一格：选中的那格亮起来 */
  @Builder
  segment(group: string, value: string) {
    Button({ type: ButtonType.Normal, stateEffect: true }) {
      Text(this.segmentLabel(group, value)).fontSize(14).maxLines(1)
        .fontColor(this.segmentOn(group, value) ? Hero.foreground : Hero.muted)
        .fontWeight(this.segmentOn(group, value) ? FontWeight.Medium : FontWeight.Regular)
    }
    .layoutWeight(1).height(32).borderRadius(8)
    .backgroundColor(this.segmentOn(group, value) ? Hero.tile : Color.Transparent)
    .accessibilityText(this.segmentLabel(group, value))
    .onClick(() => this.pickSegment(group, value))
  }

  @Builder
  displayRow(id: string, name: string) {
    Row({ space: 14 }) {
      Text(name).fontSize(15).fontColor(Hero.foreground).layoutWeight(1).maxLines(1)
        .textOverflow({ overflow: TextOverflow.Ellipsis })
      if (this.screen.display === id) {
        Image($r('app.media.lucide_check_accent')).width(20).height(20)
      }
    }
    .width('100%').height(46).padding({ left: 14, right: 14 })
    .onClick(() => this.screen.switchDisplay(id))
  }

  @Builder
  shortcutTile(id: string) {
    Button({ type: ButtonType.Normal, stateEffect: true }) {
      Column({ space: 3 }) {
        Text(this.shortcutLabel(id)).fontSize(13.5).maxFontSize(13.5).minFontSize(10).maxLines(1)
          .fontColor(Hero.foreground)
        Text(this.comboText(id)).fontSize(11).maxFontSize(11).minFontSize(8).maxLines(1)
          .fontColor(Hero.muted).fontFamily('monospace')
      }
      .padding({ left: 4, right: 4 })
    }
    .width('100%').height(58).borderRadius(14)
    .accessibilityText(this.shortcutLabel(id))
    .onClick(() => this.sendCombo(id, true))
    .attributeModifier(new GlassButton(Hero.tile))
  }

  @Builder
  panelDivider() {
    Divider().strokeWidth(0.5).color('#33FFFFFF').margin({ left: 14 })
  }
}
