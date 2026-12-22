import { picker } from '@kit.CoreFileKit';
import { Core, SessionsState, TermModel } from '../common/Core';
import { Hero } from '../common/Hero';
import { t, tr } from '../common/I18n';
import { Connected, DeviceView, SessionView } from '../common/Model';
import { pathText, relativeTime, sessionTitles, shareText, shortPath } from '../common/Format';
import { AgentStateLabel, Chip, PlatformTile, sectionHeader, SessionTile } from '../common/Widgets';
import { barGlass, sheetBackground } from '../common/Glass';
import { ShareSheet } from './ShareSheet';

/** 一台设备：它上面的后台会话，新建终端、发文件、断开 */
@ComponentV2
export struct DevicePage {
  @Param @Require endpointId: string;
  @Local core: Core = Core.shared;
  /** 弹出面板：actions（长按会话）| rename | share | end | forget；一个组件只能挂一个 bindSheet，几种共用 */
  @Local sheet: string = '';
  @Local showSheet: boolean = false;
  /** 面板对着的会话 */
  @Local target: SessionView | null = null;
  /** 改名面板里正在填的备注 */
  @Local remark: string = '';
  private timer: number = -1;

  aboutToAppear(): void {
    // 会话列表和 AI 状态隔几秒刷新一次
    this.core.loadSessions(this.endpointId);
    this.timer = setInterval(() => this.core.loadSessions(this.endpointId), 3000);
  }

  aboutToDisappear(): void {
    clearInterval(this.timer);
  }

  conn(): Connected | undefined {
    return this.core.conns.get(this.endpointId);
  }

  device(): DeviceView | undefined {
    return this.core.device(this.endpointId);
  }

  state(): SessionsState | undefined {
    return this.core.sessions.get(this.endpointId);
  }

  list(): SessionView[] {
    return (this.state()?.list ?? []).slice().sort((a: SessionView, b: SessionView) => b.created_at - a.created_at);
  }

  openSheet(sheet: string, s: SessionView | null): void {
    this.target = s;
    this.remark = s?.remark ?? '';
    this.sheet = sheet;
    this.showSheet = true;
  }

  sheetTitle(): string {
    if (this.sheet === 'rename') {
      return t('会话备注');
    }
    if (this.sheet === 'forget') {
      return t('删除这台设备');
    }
    const s = this.target;
    const title = s !== null ? (sessionTitles(this.state()?.list ?? []).get(s.id) ?? t('会话')) : '';
    return this.sheet === 'share' ? t('分享「{{label}}」', ['label', title]) : title;
  }

  /** 只能用别人分享来的会话：新建终端、远程画面、发文件都收起来 */
  limited(): boolean {
    return this.core.limited(this.endpointId);
  }

  deviceTitle(): string {
    return this.device()?.remark ?? this.device()?.name ?? this.conn()?.name ?? t('设备');
  }

  pickFiles(): void {
    const ctx = this.core.ctx;
    if (ctx === undefined) {
      return;
    }
    const options = new picker.DocumentSelectOptions();
    options.maxSelectNumber = 20;
    new picker.DocumentViewPicker(ctx).select(options).then((uris: string[]) => {
      this.core.sendFiles(this.endpointId, uris);
    }).catch(() => {
    });
  }

  build() {
    NavDestination() {
      List() {
        ListItem() {
          Column({ space: 10 }) {
            PlatformTile({ platform: this.device()?.platform ?? this.conn()?.platform ?? '', connected: this.conn() !== undefined, tileSize: 76,
              ring: Hero.background })
            if (this.conn() !== undefined) {
              Text(t('已连接') + ' · ' + pathText(this.conn()?.path ?? null)).fontSize(13)
                .fontColor(this.conn()?.path.kind === 'relay' ? Hero.warning : Hero.success)
            } else {
              Text(t('没有连着')).fontSize(13).fontColor(Hero.muted)
            }
          }.width('100%').padding({ top: 12, bottom: 6 })
        }

        if (this.conn() === undefined) {
          ListItem() {
            Column({ space: 12 }) {
              Text(t('没有连着这台设备')).fontSize(18).fontWeight(FontWeight.Medium).fontColor(Hero.foreground)
              Text(t('连接断开了，后台会话还在对方电脑上运行，重新连上就能接着用。')).fontSize(14).fontColor(Hero.muted)
                .textAlign(TextAlign.Center)
              Button(this.core.reconnecting.has(this.endpointId) ? t('正在重新连接…')
                : this.core.connecting === this.endpointId ? t('等待对方同意…') : t('重新连接'))
                .width('100%').height(46).backgroundColor(Hero.accent)
                .enabled(this.device() !== undefined && this.core.connecting === null
                  && !this.core.reconnecting.has(this.endpointId))
                .onClick(() => {
                  const d = this.device();
                  if (d !== undefined) {
                    this.core.openDevice(d);
                  }
                })
            }.padding(20).width('100%')
          }
        } else {
          if (this.limited()) {
            ListItem() {
              Text(t('对方只分享了会话给你，不能用别的功能')).fontSize(13).fontColor(Hero.muted)
                .textAlign(TextAlign.Center).width('100%').padding({ top: 4 })
            }
          } else {
            // 远程控制、新建终端放在一起，都是连上以后最常用的两件事
            ListItem() {
              Column() {
                if (this.core.supportsScreen(this.endpointId)) {
                  this.actionRow($r('app.media.lucide_monitor'), t('远程控制'), t('看对方的屏幕，用手指操作鼠标和键盘'),
                    () => this.core.openScreen(this.endpointId))
                  Divider().color(Hero.surfaceSecondary).margin({ left: 68 })
                }
                this.actionRow($r('app.media.lucide_square_terminal'), t('新建终端'), t('在对方电脑上开一个新的终端会话'),
                  () => this.core.openTerminal(this.endpointId, null, true))
              }
              .width('100%').backgroundColor(Hero.surface).borderRadius(16).clip(true)
              .margin({ top: 12 })
            }
          }
          ListItem() {
            sectionHeader(t('会话'))
          }
          ListItemGroup() {
            if (this.state()?.error) {
              ListItem() {
                Text(t('读不到会话列表：{{error}}', ['error', tr(this.state()?.error ?? '')]))
                  .fontSize(13).fontColor(Hero.danger).padding(14)
              }
            }
            if (this.state() === undefined || (this.state()?.list === null && this.state()?.error === null)) {
              ListItem() {
                Row({ space: 10 }) {
                  LoadingProgress().width(20).height(20).color(Hero.muted)
                  Text(t('正在读取会话…')).fontSize(14).fontColor(Hero.muted)
                }.padding(14)
              }
            } else if (this.list().length === 0) {
              ListItem() {
                Text(this.limited() ? t('分享给你的会话已经结束，或者对方取消了分享。') : t('这台设备上还没有会话，新建一个终端开始用。')).fontSize(14).fontColor(Hero.muted).padding(14)
              }
            }
            ForEach(this.list(), (s: SessionView) => {
              ListItem() {
                SessionRow({ session: s, title: sessionTitles(this.state()?.list ?? []).get(s.id) ?? t('会话'),
                  open: this.core.terms.some((x: TermModel) => x.endpointId === this.endpointId && x.sessionId === s.id && x.state !== 'closed') })
              }
              .onClick(() => this.core.openTerminal(this.endpointId, s.id, true))
              // 长按：重命名、分享、结束会话；左滑有重命名、结束会话
              .gesture(LongPressGesture().onAction(() => this.openSheet('actions', s)))
              .swipeAction({ end: this.swipeButtons(s) })
            }, (s: SessionView) => s.id + (s.agent?.state ?? '') + (s.current_path ?? '') + '|' + (s.remark ?? '')
              + '|' + (shareText(s) ?? ''))
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 66, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            Button() {
              Row({ space: 8 }) {
                Image($r('app.media.lucide_unplug_danger')).width(18).height(18)
                Text(t('断开连接')).fontSize(15).fontColor(Hero.danger)
              }
            }
            .width('100%').height(48).backgroundColor(Hero.surface).margin({ top: 24 })
            .onClick(() => this.core.disconnect(this.endpointId))
          }
        }
        // 连过的设备才能从列表里删；附近设备本来就不在列表里
        if (this.device()?.known) {
          ListItem() {
            Button() {
              Row({ space: 8 }) {
                Image($r('app.media.lucide_trash_danger')).width(18).height(18)
                Text(t('删除这台设备')).fontSize(15).fontColor(Hero.danger)
              }
            }
            .width('100%').height(48).backgroundColor(Hero.surface).margin({ top: this.conn() !== undefined ? 12 : 24 })
            .onClick(() => this.openSheet('forget', null))
          }
        }
      }
      .width('100%').height('100%').padding({ left: 16, right: 16 }).scrollBar(BarState.Off)
      // 列表延伸到底部手势条下面，内容从手势条后面滚过去，不留一条空的底色；
      // 末尾多留一段，最后一项能滚到手势条上面
      .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
      .contentEndOffset(36)
    }
    .title(this.deviceTitle(), { systemMaterial: barGlass() })
    // 页面背景延伸到顶部状态栏、底部手势条下面（系统的安全区），不留窗口的黑底
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
    .menus(this.menuItems())
    .backgroundColor(Hero.background)
    .bindSheet(this.showSheet!!, this.sheetContent(), {
      height: SheetSize.FIT_CONTENT,
      backgroundColor: sheetBackground(),
      title: { title: this.sheetTitle() },
      onDisappear: () => {
        this.target = null;
        this.sheet = '';
      }
    })
  }

  /** 标题栏上的按钮：连着才有；只能用分享来的会话时不能发文件 */
  menuItems(): NavigationMenuItem[] {
    if (this.conn() === undefined) {
      return [];
    }
    const refresh: NavigationMenuItem = {
      value: t('刷新会话'), icon: $r('app.media.menu_refresh_cw'), action: () => {
        this.core.loadSessions(this.endpointId);
      }
    };
    if (this.limited()) {
      return [refresh];
    }
    const send: NavigationMenuItem = {
      value: t('发送文件'), icon: $r('app.media.menu_file_up'), action: () => this.pickFiles()
    };
    return [send, refresh];
  }

  /** 设备页上的一行大按钮：左边图标块、标题和一句说明、右边箭头 */
  @Builder
  actionRow(icon: Resource, title: string, subtitle: string, action: () => void) {
    Row({ space: 12 }) {
      Stack() {
        Image(icon).width(20).height(20)
      }.width(42).height(42).borderRadius(13).backgroundColor(Hero.tile)
      Column({ space: 3 }) {
        Text(title).fontSize(16).fontWeight(FontWeight.Medium).fontColor(Hero.foreground)
        Text(subtitle).fontSize(13).fontColor(Hero.muted)
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
      Image($r('app.media.lucide_chevron_right_muted')).width(16).height(16)
    }
    .width('100%').padding({ left: 14, right: 12, top: 11, bottom: 11 })
    .onClick(action)
  }

  /** 左滑出来的两个按钮：改名、结束会话（别人分享来的不能结束） */
  @Builder
  swipeButtons(s: SessionView) {
    Row() {
      Row() {
        Image($r('app.media.lucide_pencil')).width(20).height(20)
      }
      .width(72).height('100%').justifyContent(FlexAlign.Center).backgroundColor(Hero.tile)
      .accessibilityText(t('重命名'))
      .onClick(() => this.openSheet('rename', s))
      if (this.core.canEnd(this.endpointId, s)) {
        Row() {
          Image($r('app.media.lucide_trash')).width(20).height(20)
        }
        .width(72).height('100%').justifyContent(FlexAlign.Center).backgroundColor(Hero.danger)
        .accessibilityText(t('结束会话'))
        .onClick(() => this.openSheet('end', s))
      }
    }
    .height('100%')
  }

  @Builder
  sheetContent() {
    if (this.sheet === 'actions') {
      this.actionsSheet()
    } else if (this.sheet === 'rename') {
      this.renameSheet()
    } else if (this.sheet === 'share' && this.target !== null) {
      ShareSheet({ endpointId: this.endpointId, sessionId: this.target.id })
    } else if (this.sheet === 'end') {
      this.endSheet()
    } else if (this.sheet === 'forget') {
      this.forgetSheet()
    }
  }

  /** 长按会话：重命名、分享、结束会话；别人分享来的只能改名 */
  @Builder
  actionsSheet() {
    Column({ space: 4 }) {
      Row({ space: 12 }) {
        Image($r('app.media.lucide_pencil')).width(20).height(20)
        Text(t('重命名')).fontSize(16).fontColor(Hero.foreground).layoutWeight(1)
      }
      .width('100%').padding(14)
      .onClick(() => {
        this.remark = this.target?.remark ?? '';
        this.sheet = 'rename';
      })
      if (this.target !== null && this.core.canShare(this.endpointId, this.target)) {
        Row({ space: 12 }) {
          Image($r('app.media.lucide_share_2')).width(20).height(20)
          Text(t('分享')).fontSize(16).fontColor(Hero.foreground).layoutWeight(1)
        }
        .width('100%').padding(14)
        .onClick(() => {
          this.sheet = 'share';
        })
      }
      if (this.target !== null && this.core.canEnd(this.endpointId, this.target)) {
        Row({ space: 12 }) {
          Image($r('app.media.lucide_trash_danger')).width(20).height(20)
          Text(t('结束会话')).fontSize(16).fontColor(Hero.danger).layoutWeight(1)
        }
        .width('100%').padding(14)
        .onClick(() => {
          this.sheet = 'end';
        })
      }
    }
    .padding({ left: 12, right: 12, bottom: 24 })
  }

  /** 会话备注：手机上显示成这个会话的名字，空着是去掉 */
  @Builder
  renameSheet() {
    Column({ space: 12 }) {
      TextInput({ placeholder: t('起个好认的名字，空着就是去掉'), text: this.remark })
        .height(48).backgroundColor(Hero.tile).borderRadius(12).fontColor(Hero.foreground)
        .defaultFocus(true)
        .enterKeyType(EnterKeyType.Done)
        .onChange((v: string) => {
          this.remark = v;
        })
        .onSubmit(() => this.saveRemark())
      Row({ space: 10 }) {
        Button(t('取消')).layoutWeight(1).height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
          this.showSheet = false;
        })
        Button(t('保存')).layoutWeight(1).height(46).backgroundColor(Hero.accent).onClick(() => this.saveRemark())
      }.width('100%')
    }.padding({ left: 20, right: 20, bottom: 24 })
  }

  saveRemark(): void {
    const s = this.target;
    if (s !== null && this.core.setSessionRemark(this.endpointId, s.id, this.remark)) {
      this.showSheet = false;
    }
  }

  @Builder
  endSheet() {
    Column({ space: 12 }) {
      Text(t('结束后里面运行的程序会被关掉，没保存的内容会丢失。')).fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
      Button(t('结束会话')).width('100%').height(46).backgroundColor(Hero.danger).onClick(() => {
        const s = this.target;
        this.showSheet = false;
        if (s !== null) {
          this.core.endSession(this.endpointId, s.id);
        }
      })
      Button(t('取消')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
        this.showSheet = false;
      })
    }.padding({ left: 20, right: 20, bottom: 24 })
  }

  /** 删除这台设备：从列表里删掉，连着的先断开 */
  @Builder
  forgetSheet() {
    Column({ space: 12 }) {
      Text(this.limited() ? t('从列表里删掉 {{name}}？以后要再用得让对方重新分享。', ['name', this.deviceTitle()])
        : t('从列表里删掉 {{name}}？以后要再连得重新输入设备码。', ['name', this.deviceTitle()])).fontSize(14).fontColor(Hero.muted)
        .textAlign(TextAlign.Center)
      Button(t('删除')).width('100%').height(46).backgroundColor(Hero.danger).onClick(() => {
        this.showSheet = false;
        this.core.forgetDevice(this.endpointId);
      })
      Button(t('取消')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
        this.showSheet = false;
      })
    }.padding({ left: 20, right: 20, bottom: 24 })
  }
}

@ComponentV2
export struct SessionRow {
  @Param @Require session: SessionView;
  @Param title: string = '';
  @Param open: boolean = false;

  build() {
    Row({ space: 12 }) {
      SessionTile({ agent: this.session.agent })
      Column({ space: 3 }) {
        Row({ space: 6 }) {
          Text(this.title).fontSize(16).fontWeight(FontWeight.Medium).fontColor(Hero.foreground).maxLines(1)
          if (this.open) {
            Chip({ text: t('已打开'), accent: true })
          }
        }
        Row({ space: 8 }) {
          if (this.session.agent !== null) {
            AgentStateLabel({ agent: this.session.agent, textSize: 13 })
          } else if (this.session.command !== null) {
            Text(this.session.command).fontSize(12).fontFamily('monospace').fontColor(Hero.muted)
          }
          Text(shortPath(this.session.current_path)).fontSize(12).fontFamily('monospace').fontColor(Hero.muted).maxLines(1)
        }
        if (shareText(this.session) !== null) {
          Row({ space: 5 }) {
            Image($r('app.media.lucide_share_2_muted')).width(12).height(12)
            Text(shareText(this.session) ?? '').fontSize(12).fontColor(Hero.muted).maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis }).flexShrink(1)
          }
        }
        Text(t('{{time}}创建', ['time', relativeTime(this.session.created_at)]))
          .fontSize(12).fontColor(Hero.muted).opacity(0.8)
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
      Image($r('app.media.lucide_chevron_right_muted')).width(16).height(16)
    }
    .width('100%').padding({ left: 12, right: 12, top: 10, bottom: 10 })
  }
}
