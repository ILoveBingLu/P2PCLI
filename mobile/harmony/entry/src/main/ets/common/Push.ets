import { common, Want, wantAgent, WantAgent } from '@kit.AbilityKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { liveViewManager } from '@kit.LiveViewKit';
import { notificationManager } from '@kit.NotificationKit';
import { pushService } from '@kit.PushKit';
import { preferences } from '@kit.ArkData';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { promptAction } from '@kit.ArkUI';
import { I18n, t } from './I18n';

/** 发给电脑的推送订阅（docs/push.md 第一节）。live：会话编号 → “实况窗编号:Push Token” */
interface PushSub {
  service: string;
  token: string;
  live: Record<string, string>;
  lang: string;
}

/** 刚从输入框发了话、AI 还没动起来：这段时间里读到空闲不算干完 */
const PROMPT_GRACE_MS = 10000;

/** 一个实况窗：一个会话里的一个 AI */
class LiveEntry {
  readonly id: number;
  readonly endpointId: string;
  readonly sessionId: string;
  agent: string;
  device: string;
  /** working | waiting | done */
  status: string = 'working';
  sequence: number = 1;
  readonly startedAt: number = Date.now();
  /** 真读到过它在干活：从输入框发话开的窗，没读到之前空闲不算干完 */
  seenWorking: boolean;
  /** 系统已经建好了窗；没建好之前的更新等建好再说 */
  started: boolean = false;
  ended: boolean = false;
  action?: WantAgent;

  constructor(id: number, endpointId: string, sessionId: string, agent: string, device: string, seenWorking: boolean) {
    this.id = id;
    this.endpointId = endpointId;
    this.sessionId = sessionId;
    this.agent = agent;
    this.device = device;
    this.seenWorking = seenWorking;
  }

  get key(): string {
    return this.endpointId + '|' + this.sessionId;
  }
}

function statusText(status: string): string {
  switch (status) {
    case 'waiting':
      return t('等你确认');
    case 'done':
      return t('干完了');
    default:
      return t('干活中');
  }
}

function statusColor(status: string): string {
  switch (status) {
    case 'waiting':
      return '#FFF5A524';
    case 'done':
      return '#FF17C964';
    default:
      return '#FF0485F7';
  }
}

/**
 * 华为推送和实况窗。手机到后台以后连接会断，电脑那边盯着手机开的会话，AI 等确认、干完了经推送服务推过来
 * （docs/push.md）。这里拿 Push Token、开关实况窗，订阅内容变了叫 Core 给连着的电脑重新订阅
 */
@ObservedV2
export class PushModel {
  /** 实例在类定义之后才创建（见 Core.shared 的说明） */
  static get shared(): PushModel {
    return sharedPush;
  }
  /** 设置页的开关“AI 停下来时提醒我”：关了就退订，也不开实况窗 */
  @Trace enabled: boolean = true;
  /** 华为 Push Token；还没拿到是空 */
  token: string | null = null;
  /** 订阅内容变了（拿到 Token、开关、实况窗开了或结束了）：Core 给这台（空是全部）连着的电脑重新订阅 */
  onChange: (endpointId: string | null) => void = () => {};
  private ctx?: common.UIAbilityContext;
  private prefs?: preferences.Preferences;
  private lives: Map<string, LiveEntry> = new Map();
  private registering: boolean = false;

  init(ctx: common.UIAbilityContext): void {
    this.ctx = ctx;
    try {
      this.prefs = preferences.getPreferencesSync(ctx, { name: 'p2pcli' } as preferences.Options);
      this.enabled = this.prefs.getSync('push_alerts', true) as boolean;
    } catch (_) {
      this.enabled = true;
    }
    if (this.enabled) {
      this.register(false);
    }
  }

  setEnabled(on: boolean): void {
    this.enabled = on;
    if (this.prefs) {
      this.prefs.putSync('push_alerts', on);
      this.prefs.flush();
    }
    if (on) {
      if (this.token === null) {
        this.register(true);
      } else {
        this.onChange(null);
      }
    } else {
      const all: LiveEntry[] = [];
      this.lives.forEach((e: LiveEntry) => all.push(e));
      all.forEach((e: LiveEntry) => this.endLive(e, false));
      this.onChange(null);
    }
  }

  /**
   * 请用户允许通知（允许过的不会再弹），再拿 Push Token。不允许也照样拿：以后在系统设置里打开就能收到。
   * fromUser：设置页里刚打开开关，不允许时说一声
   */
  private register(fromUser: boolean): void {
    const ctx = this.ctx;
    if (ctx === undefined || this.registering) {
      return;
    }
    this.registering = true;
    notificationManager.requestEnableNotification(ctx).catch((e: BusinessError) => {
      hilog.info(0x0001, 'p2pcli', 'push: notification not enabled %{public}d', e.code);
      if (fromUser) {
        promptAction.showToast({ message: t('没有通知权限，AI 停下来时没法提醒你。可以在系统设置里给 P2PCLI 打开通知'), duration: 3500 });
      }
    }).then((): Promise<string> => pushService.getToken()).then((token: string) => {
      this.token = token;
      this.onChange(null);
    }).catch((e: BusinessError) => {
      // 没在 AppGallery Connect 开推送、签名不对时拿不到：只是收不到提醒，别的照常
      hilog.warn(0x0001, 'p2pcli', 'push: no token %{public}d %{public}s', e.code, e.message);
    }).finally(() => {
      this.registering = false;
    });
  }

  /** 给某台电脑的订阅（PushSub 的 JSON）；开关关着或者还没拿到 Token 时是空 */
  subJson(endpointId: string): string | null {
    const token = this.token;
    if (!this.enabled || token === null) {
      return null;
    }
    const live: Record<string, string> = {};
    this.lives.forEach((e: LiveEntry) => {
      // 还没建好的、已经结束的不给：华为更新一个不存在的实况窗，这个编号 24 小时内都发不了
      if (e.endpointId === endpointId && e.started && !e.ended) {
        live[e.sessionId] = `${e.id}:${token}`;
      }
    });
    const sub: PushSub = { service: 'hms', token: token, live: live, lang: I18n.shared.isEnglish ? 'en' : 'zh' };
    return JSON.stringify(sub);
  }

  // ---- 实况窗 ----

  /**
   * 会话里 AI 的状态（Core 每次读到会话列表时调）：status 是 working、waiting、done，空是 AI 退出了。
   * start：这次可以新开实况窗（App 在前台，AI 刚开始干活）
   */
  agentChanged(endpointId: string, sessionId: string, agent: string | null, status: string | null, device: string,
    start: boolean): void {
    const e = this.lives.get(endpointId + '|' + sessionId);
    if (e === undefined) {
      if (start && status === 'working' && agent !== null) {
        this.startLive(endpointId, sessionId, agent, device, true);
      }
      return;
    }
    if (status === null) {
      this.endLive(e, false);
      return;
    }
    if (status === 'working') {
      e.seenWorking = true;
    }
    if (status === 'done' && !e.seenWorking) {
      // 刚发了话，AI 还没动起来；过了这一阵还是空闲，就当没干活，收起来
      if (Date.now() - e.startedAt > PROMPT_GRACE_MS) {
        this.endLive(e, false);
      }
      return;
    }
    if (status === e.status) {
      return;
    }
    e.status = status;
    e.device = device;
    if (status === 'done') {
      this.endLive(e, true);
    } else {
      this.updateLive(e);
    }
  }

  /** 从输入框给 AI 发了话：马上开实况窗，不等 AI 动起来 */
  prompted(endpointId: string, sessionId: string, agent: string, device: string): void {
    if (!this.lives.has(endpointId + '|' + sessionId)) {
      this.startLive(endpointId, sessionId, agent, device, false);
    }
  }

  /** 新开一个实况窗。用户没开实况窗、App 没申请到实况窗权益时什么都不做（普通通知照常） */
  private startLive(endpointId: string, sessionId: string, agent: string, device: string, seenWorking: boolean): void {
    const ctx = this.ctx;
    if (ctx === undefined || !this.enabled) {
      return;
    }
    const e = new LiveEntry(this.nextId(), endpointId, sessionId, agent, device, seenWorking);
    // 先占上：建窗要等一会儿，别重复建
    this.lives.set(e.key, e);
    liveViewManager.isLiveViewEnabled().then((ok: boolean): Promise<WantAgent> => {
      if (!ok) {
        return Promise.reject(new Error('live view disabled'));
      }
      return this.clickAction(ctx, e);
    }).then((action: WantAgent) => {
      e.action = action;
      return liveViewManager.startLiveView(this.view(e));
    }).then(() => {
      e.started = true;
      if (e.ended) {
        // 建窗的时候 AI 已经停了
        this.stop(e);
        return;
      }
      this.onChange(endpointId);
    }).catch((err: BusinessError) => {
      if (this.lives.get(e.key) === e) {
        this.lives.delete(e.key);
      }
      hilog.info(0x0001, 'p2pcli', 'live view: not started %{public}s %{public}s', `${err.code}`, err.message);
    });
  }

  private updateLive(e: LiveEntry): void {
    if (!e.started || e.ended) {
      return;
    }
    e.sequence++;
    liveViewManager.updateLiveView(this.view(e)).catch((err: BusinessError) => {
      hilog.info(0x0001, 'p2pcli', 'live view: update failed %{public}d %{public}s', err.code, err.message);
    });
  }

  /** 收起实况窗。done：干完了，锁屏上留一阵；不是的话（AI 退出了、开关关了）马上收 */
  private endLive(e: LiveEntry, done: boolean): void {
    if (this.lives.get(e.key) === e) {
      this.lives.delete(e.key);
    }
    const wasLive = e.started && !e.ended;
    e.ended = true;
    if (done) {
      e.status = 'done';
    }
    if (e.started) {
      this.stop(e);
    }
    if (wasLive) {
      // 从订阅里去掉：电脑别再推这个窗的更新
      this.onChange(e.endpointId);
    }
  }

  private stop(e: LiveEntry): void {
    e.sequence++;
    liveViewManager.stopLiveView(this.view(e)).catch((err: BusinessError) => {
      hilog.info(0x0001, 'p2pcli', 'live view: stop failed %{public}d %{public}s', err.code, err.message);
    });
  }

  /**
   * 实况窗的内容：标题是 AI 的名字，正文是状态 · 设备，下面一条进度（干活中、等你确认、干完了三个节点）。
   * 到后台以后由华为推过来的更新（服务器的 hms_live_payload）接着改同一个窗
   */
  private view(e: LiveEntry): liveViewManager.LiveView {
    const color = statusColor(e.status);
    // TODO(待核对)：进度模板各字段的取值范围和图标尺寸；图标填 rawfile 里的文件名
    const layout: liveViewManager.ProgressLayout = {
      layoutType: liveViewManager.LayoutType.LAYOUT_TYPE_PROGRESS,
      progress: e.status === 'done' ? 100 : (e.status === 'waiting' ? 50 : 10),
      color: color,
      backgroundColor: '#33FFFFFF',
      indicatorType: liveViewManager.IndicatorType.INDICATOR_TYPE_UP,
      indicatorIcon: 'live_logo.png',
      lineType: liveViewManager.LineType.LINE_TYPE_DOTTED_LINE,
      nodeIcons: ['live_node_start.png', 'live_node_wait.png', 'live_node_done.png']
    };
    // 状态栏上的胶囊：终端图标加状态
    const capsule: liveViewManager.TextCapsule = {
      type: liveViewManager.CapsuleType.CAPSULE_TYPE_TEXT,
      status: 1,
      icon: 'live_capsule.png',
      backgroundColor: color,
      title: statusText(e.status)
    };
    const primary: liveViewManager.PrimaryData = {
      title: e.agent,
      content: [
        { text: statusText(e.status), textColor: color },
        { text: ' · ' + e.device }
      ],
      // TODO(待核对)：keepTime 的单位（结束后在锁屏上留多久）；干完了留 15 分钟，别的马上收
      keepTime: e.status === 'done' ? 15 : 1,
      layoutData: layout
    };
    if (e.action !== undefined) {
      primary.clickAction = e.action;
    }
    // 通用进度场景（PROGRESS）：不能从服务器新建，只能 App 在前台自己建，之后服务器按编号更新、结束
    return {
      id: e.id,
      event: 'PROGRESS',
      sequence: e.sequence,
      liveViewData: { primary: primary, capsule: capsule }
    };
  }

  /** 点实况窗：打开 App，带上是哪台电脑的哪个会话（EntryAbility 收到后打开那个终端） */
  private clickAction(ctx: common.UIAbilityContext, e: LiveEntry): Promise<WantAgent> {
    const want: Want = {
      bundleName: ctx.abilityInfo.bundleName,
      abilityName: ctx.abilityInfo.name,
      parameters: { endpoint: e.endpointId, session: e.sessionId }
    };
    const info: wantAgent.WantAgentInfo = {
      wants: [want],
      actionType: wantAgent.OperationType.START_ABILITIES,
      // 每个窗一个 requestCode：同一个的话后建的会把前一个的参数换掉
      requestCode: e.id,
      actionFlags: [wantAgent.WantAgentFlags.UPDATE_PRESENT_FLAG]
    };
    return wantAgent.getWantAgent(info);
  }

  /** 实况窗编号：华为按编号认窗，用过的别再用，存着接着往上数 */
  private nextId(): number {
    let n = 0;
    try {
      n = this.prefs !== undefined ? this.prefs.getSync('live_seq', 0) as number : 0;
    } catch (_) {
      n = 0;
    }
    n = n >= 2000000000 ? 1 : n + 1;
    if (this.prefs !== undefined) {
      this.prefs.putSync('live_seq', n);
      this.prefs.flush();
    }
    return n;
  }
}

const sharedPush: PushModel = new PushModel();
