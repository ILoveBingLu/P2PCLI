import { systemShare } from '@kit.ShareKit';
import { uniformTypeDescriptor } from '@kit.ArkData';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { Core } from '../common/Core';
import { Hero } from '../common/Hero';
import { t, tr } from '../common/I18n';
import { parseError, SessionShareView, ShareLinkView } from '../common/Model';
import { countdown } from '../common/Format';

/** 链接有效几秒，和核心里的一样；读到分享列表以后用列表里的 */
const LINK_TTL = 600;
/** ArkUI 的二维码组件最多装这么多个字符，多的会被截掉 */
const QR_MAX = 512;

/**
 * 做成二维码的内容。链接一般三四百个字符；电脑名很长（中文转义后一个字占 9 个字符）时会超，
 * 这时去掉不影响连接的名字，还超就再去掉中继，靠设备码和地址也能找到对方。复制、系统分享的还是完整链接
 */
function qrText(link: string): string {
  let text = link;
  ['name', 'relay'].forEach((key: string) => {
    if (text.length > QR_MAX) {
      text = text.replace(new RegExp(`&${key}=[^&]*`), '');
    }
  });
  return text;
}

/**
 * 分享一个会话：打开就生成一条一次性链接，对方扫码或打开链接就能用这一个会话；已经在用的设备列在上面，能取消。
 * 开着时隔 2 秒看一次有没有人用上；关掉不作废链接（可能刚发出去）
 */
@ComponentV2
export struct ShareSheet {
  @Param @Require endpointId: string;
  @Param @Require sessionId: string;
  @Local core: Core = Core.shared;
  @Local shares: SessionShareView[] = [];
  @Local link: ShareLinkView | null = null;
  /** 收到这条链接的时间（本机时钟，毫秒）：两台设备的时钟可能对不上，有效期从这时算起 */
  @Local issuedAt: number = 0;
  @Local now: number = 0;
  /** 对方那边已经没有这条链接了：过期，或者被作废 */
  @Local gone: boolean = false;
  @Local making: boolean = false;
  @Local revoking: boolean = false;
  /** 正在确认要不要取消的那条分享 */
  @Local confirming: string = '';
  @Local error: string | null = null;
  private pollTimer: number = -1;
  private tickTimer: number = -1;
  private polling: boolean = false;
  private closed: boolean = false;

  aboutToAppear(): void {
    this.start();
    this.pollTimer = setInterval(() => {
      // 还没有链接（正在生成，或者一开始就没读到）时不用看
      if (this.link !== null && !this.polling) {
        this.polling = true;
        this.read().catch(() => {
          // 网络抖一下：下一轮再读
        }).finally(() => {
          this.polling = false;
        });
      }
    }, 2000);
    this.tickTimer = setInterval(() => {
      this.now = Date.now();
    }, 1000);
  }

  aboutToDisappear(): void {
    this.closed = true;
    clearInterval(this.pollTimer);
    clearInterval(this.tickTimer);
  }

  /** 先读已有的分享，读到了再生成一条新链接 */
  start(): void {
    this.error = null;
    this.read().then(() => {
      if (!this.closed) {
        this.make();
      }
    }).catch((e: Error) => {
      this.error = tr(parseError(e).detail);
    });
  }

  async read(): Promise<void> {
    const id = this.link?.id ?? '';
    const list = await this.core.sessionShares(this.endpointId, this.sessionId);
    this.shares = list;
    // 读的时候又换了一条的不算，等下一轮
    if (id.length > 0 && id === this.link?.id) {
      this.gone = !list.some((s: SessionShareView) => s.id === id);
    }
  }

  make(): void {
    if (this.making) {
      return;
    }
    this.making = true;
    this.error = null;
    this.core.shareSession(this.endpointId, this.sessionId).then((v: ShareLinkView) => {
      this.issuedAt = Date.now();
      this.now = this.issuedAt;
      this.gone = false;
      this.link = v;
    }).catch((e: Error) => {
      this.error = tr(parseError(e).detail);
    }).finally(() => {
      this.making = false;
    });
  }

  revoke(ids: string[]): void {
    if (this.revoking) {
      return;
    }
    this.revoking = true;
    this.core.revokeShares(this.endpointId, this.sessionId, ids).then((): Promise<void> => {
      this.confirming = '';
      return this.read();
    }).catch((e: Error) => {
      this.core.notify(tr(parseError(e).detail));
    }).finally(() => {
      this.revoking = false;
    });
  }

  /** 已经在用这个会话的设备 */
  guests(): SessionShareView[] {
    return this.shares.filter((s: SessionShareView) => s.guest_name !== null);
  }

  /** 以前生成的、还没人用的链接 */
  unused(): SessionShareView[] {
    return this.shares.filter((s: SessionShareView) => s.guest_name === null && s.id !== this.link?.id);
  }

  /** 现在显示的这条链接 */
  current(): SessionShareView | undefined {
    return this.shares.find((s: SessionShareView) => s.id === this.link?.id);
  }

  guestName(s: SessionShareView): string {
    const name = (s.guest_name ?? '').trim();
    return name.length > 0 ? name : t('未命名设备');
  }

  /** 这条链接给谁用上了；还没人用是空 */
  joined(): string | null {
    const s = this.current();
    return s !== undefined && s.guest_name !== null ? this.guestName(s) : null;
  }

  /** 链接还剩几秒 */
  left(): number {
    const s = this.current();
    const ttl = s !== undefined && s.expires_at !== null ? s.expires_at - s.created_at : LINK_TTL;
    return Math.max(0, Math.ceil(ttl - (this.now - this.issuedAt) / 1000));
  }

  copy(): void {
    if (this.link !== null) {
      this.core.copyText(this.link.link);
      this.core.notify(t('链接已复制'));
    }
  }

  /** 系统分享面板：发到微信、短信这些 App */
  sendLink(): void {
    const ctx = this.core.ctx;
    if (ctx === undefined || this.link === null) {
      return;
    }
    try {
      const data = new systemShare.SharedData({
        utd: uniformTypeDescriptor.UniformDataType.PLAIN_TEXT,
        content: this.link.link
      });
      new systemShare.ShareController(data).show(ctx, {
        selectionMode: systemShare.SelectionMode.SINGLE,
        previewMode: systemShare.SharePreviewMode.DEFAULT
      }).catch((e: Error) => this.shareFailed(e));
    } catch (e) {
      this.shareFailed(e as Error);
    }
  }

  /** 系统分享打不开：改成复制链接，用户自己去粘贴 */
  shareFailed(e: Error): void {
    hilog.warn(0x0001, 'p2pcli', 'system share failed: %{public}s', e.message);
    this.copy();
  }

  build() {
    Scroll() {
      Column({ space: 14 }) {
        ForEach(this.guests(), (s: SessionShareView) => {
          this.guestRow(s)
        }, (s: SessionShareView) => `${s.id}|${s.guest_name ?? ''}`)

        if (this.joined() !== null) {
          Text(t('{{name}} 已经能用这个会话了', ['name', this.joined() ?? ''])).fontSize(15).fontColor(Hero.success)
            .textAlign(TextAlign.Center).padding({ top: 8 })
          this.makeButton(t('再分享给一台设备'))
        } else if (this.link !== null && (this.gone || this.left() <= 0)) {
          Text(t('这条链接已失效')).fontSize(15).fontColor(Hero.muted).padding({ top: 8 })
          this.makeButton(t('重新生成'))
        } else if (this.link !== null) {
          // 二维码要白底黑码，深色底上扫不出来。链接比较长，码做大一点好扫
          Stack() {
            QRCode(qrText(this.link?.link ?? '')).width(256).height(256).color(Color.Black).backgroundColor(Color.White)
          }
          .padding(14).borderRadius(16).backgroundColor(Color.White)
          Text(t('{{time}} 后失效，只能用一次', ['time', countdown(this.left())])).fontSize(13).fontColor(Hero.muted)
          Row({ space: 10 }) {
            Button(t('复制链接')).layoutWeight(1).height(46).backgroundColor(Hero.accent).onClick(() => this.copy())
            Button(t('发给别人')).layoutWeight(1).height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground)
              .onClick(() => this.sendLink())
          }.width('100%')
        } else if (this.error === null) {
          Row({ space: 10 }) {
            LoadingProgress().width(20).height(20).color(Hero.muted)
            Text(t('正在生成链接…')).fontSize(14).fontColor(Hero.muted)
          }.padding({ top: 32, bottom: 32 })
        }

        if (this.error !== null) {
          Text(this.error).fontSize(14).fontColor(Hero.danger).textAlign(TextAlign.Center).width('100%')
          if (this.link === null) {
            Button(t('重试')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground)
              .enabled(!this.making)
              .onClick(() => this.start())
          }
        }

        if (this.unused().length > 0) {
          Row({ space: 12 }) {
            Text(t('还有 {{count}} 条没用的链接', ['count', this.unused().length])).fontSize(13).fontColor(Hero.muted).layoutWeight(1)
            this.smallButton(t('作废'), Hero.foreground,
              () => this.revoke(this.unused().map((s: SessionShareView) => s.id)))
          }.width('100%')
        }

        Text(t('对方扫码或打开链接，就能用这一个会话，不用密码。对方能在里面输入命令，只发给信得过的人。'))
          .fontSize(13).fontColor(Hero.muted).width('100%')
      }
      .padding({ left: 20, right: 20, bottom: 24 })
    }
    .scrollBar(BarState.Off)
  }

  /** 正在用这个会话的一台设备：点“取消分享”先在这一行里问一声 */
  @Builder
  guestRow(s: SessionShareView) {
    Row({ space: 8 }) {
      Column({ space: 3 }) {
        Text(this.guestName(s)).fontSize(15).fontColor(Hero.foreground).maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        if (this.confirming === s.id) {
          Text(t('取消后对方马上断开')).fontSize(12).fontColor(Hero.muted)
        }
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
      if (this.confirming === s.id) {
        this.smallButton(t('不取消'), Hero.foreground, () => {
          this.confirming = '';
        })
        this.smallButton(t('确定取消'), Hero.danger, () => this.revoke([s.id]))
      } else {
        this.smallButton(t('取消分享'), Hero.foreground, () => {
          this.confirming = s.id;
        })
      }
    }
    .width('100%').padding({ left: 14, right: 10, top: 10, bottom: 10 }).borderRadius(14).backgroundColor(Hero.surfaceSecondary)
  }

  @Builder
  smallButton(label: string, color: string, action: () => void) {
    Button(label).fontSize(13).fontColor(color).height(30).padding({ left: 14, right: 14 })
      .backgroundColor(Hero.tile).enabled(!this.revoking)
      .onClick(action)
  }

  @Builder
  makeButton(label: string) {
    Button() {
      Row({ space: 8 }) {
        if (this.making) {
          LoadingProgress().width(18).height(18).color(Color.White)
        } else {
          Image($r('app.media.lucide_share_2')).width(18).height(18)
        }
        Text(label).fontSize(16).fontColor(Color.White)
      }
    }
    .width('100%').height(46).backgroundColor(Hero.accent).enabled(!this.making)
    .onClick(() => this.make())
  }
}
