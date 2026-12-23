import { common } from '@kit.AbilityKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { scanBarcode, scanCore } from '@kit.ScanKit';
import { pasteboard } from '@kit.BasicServicesKit';
import p2pcli from 'libp2pcli.so';
import { ConnectPrompt, Core, SessionsState } from '../common/Core';
import { Hero } from '../common/Hero';
import { I18n, t } from '../common/I18n';
import { DeviceView, PairInfo, SessionView, TransferView } from '../common/Model';
import { presenceOf } from '../common/Format';
import { Chip, PlatformTile, sectionHeader } from '../common/Widgets';
import { DevicePage } from './DevicePage';
import { TerminalPage } from './TerminalPage';
import { SettingsContent, SettingsPage } from './SettingsPage';
import { SessionsTab } from './SessionsTab';
import { RelayPage } from './RelayPage';
import { NetCheckRow } from './NetCheckPanel';
import { PermissionsPage } from './PermissionsPage';
import { AboutPage } from './AboutPage';
import { RemoteScreenPage } from './RemoteScreenPage';
import { barGlass, sheetBackground } from '../common/Glass';

/**
 * 首页：开着的终端、连过的设备、局域网里的设备。用系统的 Navigation：
 * 窄屏一层层推进去，宽屏（折叠屏展开、平板）左边一直是设备列表，右边是设备、终端或设置
 */
@Entry
@ComponentV2
struct Index {
  @Local core: Core = Core.shared;
  @Local i18n: I18n = I18n.shared;
  /** 面板开关：跟着 core.prompt、core.fileRequest 走，用户下滑关掉时反过来清掉它们 */
  @Local showConnect: boolean = false;
  @Local showFileRequest: boolean = false;
  /** 远程画面：跟着 core.screen 走，全屏盖在最上面 */
  @Local showScreen: boolean = false;
  /** 要从列表里删掉的设备（左滑、长按“我的设备”里的一行） */
  @Local forgetTarget: DeviceView | null = null;
  @Local showForget: boolean = false;

  @Monitor('core.prompt')
  onPrompt(): void {
    this.showConnect = this.core.prompt !== null;
  }

  @Monitor('core.screen')
  onScreen(): void {
    this.showScreen = this.core.screen !== null;
  }

  @Monitor('core.fileRequest')
  onFileRequest(): void {
    this.showFileRequest = this.core.fileRequest !== null;
  }

  aboutToAppear(): void {
    hilog.info(0x0001, 'p2pcli', 'index: appear');
    try {
      const ctx = AppStorage.get<common.UIAbilityContext>('context') as common.UIAbilityContext;
      I18n.shared.init(ctx);
      this.core.startCore(ctx);
    } catch (e) {
      const err = e as Error;
      hilog.error(0x0001, 'p2pcli', 'index: start threw %{public}s %{public}s', err.message, err.stack ?? '');
      this.core.startState = 'failed';
      this.core.startError = err.message;
    }
  }

  @Builder
  pageMap(name: string, param: Object) {
    if (name === 'device') {
      DevicePage({ endpointId: param as string })
    } else if (name === 'terminal') {
      TerminalPage({ termKey: param as number })
    } else if (name === 'settings') {
      SettingsPage()
    } else if (name === 'relays') {
      RelayPage()
    } else if (name === 'permissions') {
      PermissionsPage()
    } else if (name === 'about') {
      AboutPage()
    }
  }

  /** 远程画面盖住整个窗口 */
  @Builder
  screenCover() {
    if (this.core.screen !== null) {
      RemoteScreenPage({ screen: this.core.screen })
    }
  }

  /** 标题：设备页用软件的 logo 和名字，会话和设置页用页面标题 */
  @Builder
  rootTitle() {
    if (this.core.activeTab === 'devices') {
      Row({ space: 10 }) {
        Image($r('app.media.logo')).width(32).height(32)
        Text('P2PCLI').fontSize(24).fontWeight(FontWeight.Bold).fontColor(Hero.foreground)
      }
      .height('100%')
      .padding({ left: 16 })
    } else {
      Row() {
        Text(this.core.activeTab === 'sessions' ? t('会话') : t('设置'))
          .fontSize(24).fontWeight(FontWeight.Bold).fontColor(Hero.foreground)
      }
      .height('100%')
      .padding({ left: 16 })
    }
  }

  scan(): void {
    const ctx = this.core.ctx;
    if (ctx === undefined || this.core.connecting !== null) {
      return;
    }
    this.core.prompt = null;
    const options: scanBarcode.ScanOptions = { scanTypes: [scanCore.ScanType.QR_CODE], enableMultiMode: false, enableAlbum: true };
    scanBarcode.startScanForResult(ctx, options).then((r: scanBarcode.ScanResult) => {
      // 别人分享的会话：直接打开
      if (p2pcli.isShareLink(r.originalValue)) {
        this.core.openShare(r.originalValue);
        return;
      }
      // 扫到的是中继口令：直接导入，不当成连接二维码
      if (p2pcli.isRelayLink(r.originalValue)) {
        this.core.importRelayLink(r.originalValue);
        return;
      }
      const text = p2pcli.parsePairLink(r.originalValue);
      if (text === null) {
        this.core.notify(t('这不是 P2PCLI 的连接二维码'));
        return;
      }
      this.core.connectPair(JSON.parse(text) as PairInfo);
    }).catch(() => {
      // 用户返回了，什么都不做
    });
  }

  build() {
    if (this.core.startState === 'ready') {
      // 三个弹出层各挂在一个组件上：一个组件只能挂一个模态（bindSheet、bindContentCover 都算），
      // 后挂的会把前一个顶掉。远程画面以前和发文件面板挂在同一个组件上，一打开就被顶掉，只剩后台在收画面
      Stack() {
      Stack() {
      Navigation(this.core.stack) {
        Stack({ alignContent: Alignment.Bottom }) {
          if (this.core.activeTab === 'devices') {
            this.home()
          } else if (this.core.activeTab === 'sessions') {
            SessionsTab()
          } else {
            SettingsContent({ embedded: true })
          }
          this.bottomDock()
        }
        .width('100%')
        .height('100%')
      }
      .title(this.rootTitle(), { systemMaterial: barGlass() })
      .titleMode(NavigationTitleMode.Mini)
      // 首页是最上层：不要返回箭头
      .hideBackButton(true)
      .menus(this.core.activeTab === 'sessions' ? [
        { value: t('刷新会话'), icon: $r('app.media.menu_refresh_cw'), action: () => this.core.refreshAllSessions() }
      ] : [])
      .mode(NavigationMode.Auto)
      .navBarWidth(360)
      .navBarWidthRange([300, 420])
      .minContentWidth(360)
      .navDestination(this.pageMap)
      .backgroundColor(Hero.background)
      .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
      .bindSheet(this.showConnect!!, this.connectSheet(), {
        height: SheetSize.LARGE,
        backgroundColor: sheetBackground(),
        title: { title: this.core.prompt?.endpointId ? t('连接 {{name}}', ['name', this.core.prompt?.name ?? t('设备')]) : t('连接新设备') },
        onDisappear: () => {
          this.core.prompt = null;
        }
      })
      }
      .width('100%')
      .height('100%')
      .bindSheet(this.showFileRequest!!, this.fileRequestSheet(), {
        height: SheetSize.FIT_CONTENT,
        backgroundColor: sheetBackground(),
        title: { title: t('{{name}} 想发文件给你', ['name', this.core.fileRequest?.name ?? '']) },
        onDisappear: () => {
          if (this.core.fileRequest !== null) {
            this.core.respondFiles(false);
          }
        }
      })
      }
      .width('100%')
      .height('100%')
      // 返回键、返回手势关掉远程画面
      .bindContentCover(this.showScreen, this.screenCover(), {
        modalTransition: ModalTransition.NONE,
        backgroundColor: Color.Black,
        onWillDismiss: (action: DismissContentCoverAction) => {
          this.core.closeScreen();
          action.dismiss();
        }
      })
    } else if (this.core.startState === 'failed') {
      Column({ space: 14 }) {
        Image($r('app.media.lucide_triangle_alert_muted')).width(40).height(40)
        Text(t('启动失败')).fontSize(22).fontWeight(FontWeight.Bold).fontColor(Hero.foreground)
        Text(this.core.startError).fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
        Button(t('重试')).backgroundColor(Hero.accent).onClick(() => {
          if (this.core.ctx !== undefined) {
            this.core.startCore(this.core.ctx);
          }
        })
      }
      .width('100%').height('100%').justifyContent(FlexAlign.Center).padding(32).backgroundColor(Hero.background)
    } else {
      Column({ space: 20 }) {
        Image($r('app.media.logo')).width(68).height(68)
        LoadingProgress().width(28).height(28).color(Hero.muted)
      }
      .width('100%').height('100%').justifyContent(FlexAlign.Center).backgroundColor(Hero.background)
    }
  }

  /** 底部浮动毛玻璃主标签栏：[ 设备 · 会话 · 设置 ]  (+) */
  @Builder
  bottomDock() {
    Row({ space: 12 }) {
      Row({ space: 2 }) {
        this.dockTab('devices', t('设备'),
          this.core.activeTab === 'devices' ? $r('app.media.lucide_monitor_accent') : $r('app.media.lucide_monitor_muted'), 0)
        this.dockTab('sessions', t('会话'),
          this.core.activeTab === 'sessions' ? $r('app.media.lucide_square_terminal_accent') : $r('app.media.lucide_square_terminal_muted'),
          this.core.waitingAgentCount())
        this.dockTab('settings', t('设置'),
          this.core.activeTab === 'settings' ? $r('app.media.lucide_settings_accent') : $r('app.media.lucide_settings_muted'), 0)
      }
      .layoutWeight(1)
      .height(58)
      .padding(4)
      .borderRadius(29)
      .backgroundColor('#E618181B')
      .backgroundBlurStyle(BlurStyle.COMPONENT_THICK)
      .border({ width: 0.5, color: '#26FFFFFF' })
      .shadow({ radius: 20, color: '#66000000', offsetY: 6 })

      Stack() {
        Image($r('app.media.lucide_plus')).width(22).height(22)
      }
      .width(58)
      .height(58)
      .borderRadius(29)
      .backgroundColor('#E618181B')
      .backgroundBlurStyle(BlurStyle.COMPONENT_THICK)
      .border({ width: 0.5, color: '#26FFFFFF' })
      .shadow({ radius: 20, color: '#66000000', offsetY: 6 })
      .opacity(this.core.connecting === null ? 1 : 0.45)
      .enabled(this.core.connecting === null)
      .accessibilityText(t('连接新设备'))
      .bindMenu([
        {
          value: t('扫码连接'),
          icon: $r('app.media.lucide_scan_line'),
          action: () => this.scan()
        },
        {
          value: t('输入设备码'),
          icon: $r('app.media.lucide_key_round'),
          action: () => this.core.newPrompt()
        }
      ])
    }
    .width('100%')
    .padding({ left: 16, right: 16, bottom: 14 })
  }

  @Builder
  dockTab(id: string, label: string, icon: Resource, badge: number) {
    Column({ space: 2 }) {
      Stack({ alignContent: Alignment.TopEnd }) {
        Image(icon).width(19).height(19)
        if (badge > 0) {
          Circle().width(7).height(7).fill(Hero.warning).offset({ x: 3, y: -2 })
        }
      }
      Text(label)
        .fontSize(11)
        .fontWeight(this.core.activeTab === id ? FontWeight.Medium : FontWeight.Normal)
        .fontColor(this.core.activeTab === id ? Hero.accent : Hero.muted)
        .maxLines(1)
    }
    .layoutWeight(1)
    .height(50)
    .justifyContent(FlexAlign.Center)
    .borderRadius(25)
    .backgroundColor(this.core.activeTab === id ? '#1AFFFFFF' : Color.Transparent)
    .onClick(() => this.core.selectTab(id))
  }

  @Builder
  home() {
    List() {
      ListItem() {
        TransfersCard({ transfers: this.core.transfers })
      }

      // 扫码连的设备列表里还没有：顶上放一张“正在连接”的卡片
      if (this.core.connecting !== null && this.core.device(this.core.connecting) === undefined) {
        ListItem() {
          Row({ space: 12 }) {
            LoadingProgress().width(24).height(24).color(Hero.accent)
            Column({ space: 3 }) {
              Text(this.core.openingShare ? t('正在打开分享的会话…')
                : t('正在连接 {{name}}', ['name', this.core.connectingName ?? t('电脑')]))
                .fontSize(16).fontWeight(FontWeight.Medium).fontColor(Hero.foreground)
              if (!this.core.openingShare) {
                Text(t('等对方在电脑上点同意')).fontSize(13).fontColor(Hero.muted)
              }
            }.alignItems(HorizontalAlign.Start)
          }
          .width('100%').padding(14).borderRadius(16).backgroundColor(Hero.surface).margin({ top: 10 })
        }
      }

      if (this.core.overview !== null && (this.core.overview.server.state === 'none' || this.core.overview.server.state === 'offline')) {
        ListItem() {
          Row({ space: 8 }) {
            Image($r('app.media.lucide_triangle_alert_warning')).width(16).height(16)
            Text(this.core.overview.server.state === 'none'
              ? t('还没配置牵线服务器，只能连同一个局域网里的设备')
              : t('牵线服务器没连上，只能连同一个局域网里的设备')).fontSize(13).fontColor(Hero.warning).layoutWeight(1)
          }
          .width('100%').padding(12).borderRadius(14).backgroundColor('#1FF5A524').margin({ top: 10 })
        }
      }

      ListItem() {
        NetCheckRow()
      }

      if (this.core.overview !== null && this.core.overview.devices.length === 0 && this.core.overview.nearby.length === 0) {
        ListItem() {
          this.emptyHome()
        }
      } else {
        if (this.core.overview !== null && this.core.overview.devices.length > 0) {
          ListItem() {
            sectionHeader(t('我的设备'))
          }
          ListItemGroup() {
            ForEach(this.core.overview.devices, (d: DeviceView) => {
              ListItem() {
                DeviceRow({ device: d, live: this.core.sessions.get(d.endpoint_id) ?? null })
              }
              .onClick(() => this.core.openDevice(d))
              // 左滑、长按都能删掉这台设备
              .gesture(LongPressGesture().onAction(() => this.askForget(d)))
              .swipeAction({ end: this.forgetButton(d) })
            }, (d: DeviceView) => d.endpoint_id)
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 66, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)
        }
        ListItem() {
          this.nearbyHeader()
        }
        ListItemGroup() {
          if (this.core.overview === null || this.core.overview.nearby.length === 0) {
            ListItem() {
              Text(t('同一个局域网里没找到别的设备')).fontSize(14).fontColor(Hero.muted).padding(14).width('100%')
            }
          } else {
            ForEach(this.core.overview.nearby, (d: DeviceView) => {
              ListItem() {
                DeviceRow({ device: d, live: null })
              }
              .onClick(() => this.core.openDevice(d))
            }, (d: DeviceView) => d.endpoint_id)
          }
        }
        // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
        .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 66, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)
      }
    }
    .width('100%')
    .height('100%')
    .padding({ left: 16, right: 16 })
    .scrollBar(BarState.Off)
    .edgeEffect(EdgeEffect.Spring)
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
    .contentEndOffset(104)
    // 一个组件只能挂一个模态：删设备的确认面板挂在列表上
    .bindSheet(this.showForget!!, this.forgetSheet(), {
      height: SheetSize.FIT_CONTENT,
      backgroundColor: sheetBackground(),
      title: { title: t('删除这台设备') },
      onDisappear: () => {
        this.forgetTarget = null;
      }
    })
  }

  forgetName(): string {
    return this.forgetTarget?.remark ?? this.forgetTarget?.name ?? '';
  }

  askForget(d: DeviceView): void {
    this.forgetTarget = d;
    this.showForget = true;
  }

  @Builder
  forgetButton(d: DeviceView) {
    Row() {
      Image($r('app.media.lucide_trash')).width(20).height(20)
    }
    .width(72).height('100%').justifyContent(FlexAlign.Center).backgroundColor(Hero.danger)
    .accessibilityText(t('删除这台设备'))
    .onClick(() => this.askForget(d))
  }

  @Builder
  forgetSheet() {
    Column({ space: 12 }) {
      Text(this.forgetTarget !== null && this.core.limited(this.forgetTarget.endpoint_id)
        ? t('从列表里删掉 {{name}}？以后要再用得让对方重新分享。', ['name', this.forgetName()])
        : t('从列表里删掉 {{name}}？以后要再连得重新输入设备码。', ['name', this.forgetName()]))
        .fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
      Button(t('删除')).width('100%').height(46).backgroundColor(Hero.danger).onClick(() => {
        const d = this.forgetTarget;
        this.showForget = false;
        if (d !== null) {
          this.core.forgetDevice(d.endpoint_id);
        }
      })
      Button(t('取消')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
        this.showForget = false;
      })
    }
    .padding({ left: 20, right: 20, bottom: 24 })
  }

  @Builder
  nearbyHeader() {
    Row() {
      Text(t('附近设备')).fontSize(13).fontColor(Hero.muted).fontWeight(FontWeight.Medium).layoutWeight(1)
      Image($r('app.media.lucide_refresh_cw_accent')).width(16).height(16)
        .accessibilityText(t('刷新附近设备'))
        .onClick(() => this.core.scanNearby())
    }
    .width('100%').padding({ left: 4, right: 8, top: 18, bottom: 8 })
  }

  @Builder
  emptyHome() {
    Column({ space: 12 }) {
      Image($r('app.media.logo')).width(64).height(64)
      Text(t('连接你的电脑')).fontSize(22).fontWeight(FontWeight.Bold).fontColor(Hero.foreground)
      Text(t('在电脑上打开 P2PCLI，点标题栏的手机图标，用这里扫它显示的二维码。'))
        .fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
      Button() {
        Row({ space: 8 }) {
          Image($r('app.media.lucide_scan_line')).width(18).height(18)
          Text(t('扫码连接')).fontSize(16).fontColor(Color.White)
        }
      }
      .width('100%').height(48).backgroundColor(Hero.accent).margin({ top: 8 })
      .onClick(() => this.scan())
      Button() {
        Row({ space: 8 }) {
          Image($r('app.media.lucide_key_round')).width(18).height(18)
          Text(t('输入设备码')).fontSize(16).fontColor(Hero.foreground)
        }
      }
      .width('100%').height(48).backgroundColor(Hero.tile)
      .onClick(() => this.core.newPrompt())
      Button() {
        Row({ space: 8 }) {
          Image($r('app.media.lucide_refresh_cw_accent')).width(18).height(18)
          Text(t('找找附近的设备')).fontSize(15).fontColor(Hero.accent)
        }
      }
      .backgroundColor(Color.Transparent)
      .onClick(() => this.core.scanNearby())
    }
    .width('100%').padding({ top: 48, left: 8, right: 8 }).constraintSize({ maxWidth: 420 })
  }

  @Builder
  connectSheet() {
    if (this.core.prompt !== null) {
      ConnectSheet({ prompt: this.core.prompt, onScan: () => this.scan() })
    }
  }

  @Builder
  fileRequestSheet() {
    Column({ space: 14 }) {
      if (this.core.fileRequest !== null) {
        Text(t('{{count}} 个文件：{{items}}', ['count', this.core.fileRequest.files], ['items', this.core.fileRequest.items.join(t('、'))])).fontSize(14).fontColor(Hero.muted)
      }
      Button(t('接收')).width('100%').height(46).backgroundColor(Hero.accent).onClick(() => this.core.respondFiles(true))
      Button(t('拒绝')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground)
        .onClick(() => this.core.respondFiles(false))
    }
    .padding({ left: 20, right: 20, bottom: 24 })
  }
}

/** 正在收发的文件和进度 */
@ComponentV2
struct TransfersCard {
  @Param transfers: TransferView[] = [];

  build() {
    Column({ space: 8 }) {
      ForEach(this.transfers.filter((x: TransferView) => x.state !== 'done' && x.state !== 'failed'), (x: TransferView) => {
        Row({ space: 12 }) {
          Image(x.outgoing ? $r('app.media.lucide_arrow_up_accent') : $r('app.media.lucide_arrow_down_accent'))
            .width(18).height(18).padding(9).borderRadius(18).backgroundColor(Hero.accentSoft)
          Column({ space: 4 }) {
            Text(x.label).fontSize(15).fontColor(Hero.foreground).maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis })
            Text(this.status(x)).fontSize(12).fontColor(Hero.muted)
            Progress({ value: x.total > 0 ? x.done / x.total * 100 : 0, total: 100, type: ProgressType.Linear })
              .color(Hero.accent).width('100%')
          }.alignItems(HorizontalAlign.Start).layoutWeight(1)
        }
        .width('100%').padding(14).borderRadius(16).backgroundColor(Hero.surface).margin({ top: 10 })
      }, (x: TransferView) => x.id)
    }
  }

  status(x: TransferView): string {
    if (x.state === 'waiting') {
      return t('等 {{name}} 同意', ['name', x.peer_name]);
    }
    if (x.state === 'connecting') {
      return t('正在连接 {{name}}', ['name', x.peer_name]);
    }
    const who = x.outgoing ? t('发给 {{name}}', ['name', x.peer_name])
      : t('来自 {{name}}', ['name', x.peer_name]);
    const pct = x.total > 0 ? Math.floor(x.done / x.total * 100) : 0;
    return `${who} · ${pct}%`;
  }
}

/** 设备列表里的一行 */
@ComponentV2
struct DeviceRow {
  @Param @Require device: DeviceView;
  @Param live: SessionsState | null = null;
  @Local core: Core = Core.shared;

  build() {
    Row({ space: 12 }) {
      PlatformTile({ platform: this.device.platform, connected: this.core.conns.has(this.device.endpoint_id) })
      Column({ space: 3 }) {
        Text(this.device.remark ?? this.device.name).fontSize(16).fontWeight(FontWeight.Medium).fontColor(Hero.foreground).maxLines(1)
        Row({ space: 8 }) {
          if (this.core.connecting === this.device.endpoint_id) {
            Text(t('等待对方同意…')).fontSize(13).fontColor(Hero.accent)
          } else {
            Text(presenceOf(this.device, this.core.conns.has(this.device.endpoint_id)).text).fontSize(13)
              .fontColor(presenceOf(this.device, this.core.conns.has(this.device.endpoint_id)).color)
            if (this.device.lan_online && !this.core.conns.has(this.device.endpoint_id) && this.device.known) {
              Chip({ text: t('局域网') })
            }
            if (this.sessions().length > 0) {
              Text(t('{{count}} 个会话', ['count', this.sessions().length])).fontSize(13).fontColor(Hero.muted)
            }
          }
        }
        if (this.waiting() > 0) {
          Text(t('{{count}} 个 AI 在等你确认', ['count', this.waiting()]))
            .fontSize(13).fontWeight(FontWeight.Medium).fontColor(Hero.warning)
        }
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
      if (this.core.connecting === this.device.endpoint_id) {
        LoadingProgress().width(22).height(22).color(Hero.accent)
      } else {
        Image($r('app.media.lucide_chevron_right_muted')).width(18).height(18)
      }
    }
    .width('100%').padding({ left: 12, right: 12, top: 10, bottom: 10 })
    .opacity(this.core.connecting !== null && this.core.connecting !== this.device.endpoint_id ? 0.5 : 1)
  }

  sessions(): SessionView[] {
    return this.live?.list ?? this.device.sessions;
  }

  waiting(): number {
    return this.sessions().filter((s: SessionView) => s.agent !== null && s.agent.state === 'waiting').length;
  }
}

/** 连接面板：扫码，或者输入设备码和配对密码 */
@ComponentV2
struct ConnectSheet {
  @Param @Require prompt: ConnectPrompt;
  @Event onScan: () => void = () => {};
  @Local core: Core = Core.shared;
  @Local code: string = '';
  @Local password: string = '';
  /** 互相信任：连上以后请那台电脑也信任本机 */
  @Local mutual: boolean = false;

  build() {
    Column({ space: 16 }) {
      if (this.prompt.endpointId === null) {
        Button() {
          Row({ space: 8 }) {
            Image($r('app.media.lucide_scan_line')).width(18).height(18)
            Text(t('扫码连接')).fontSize(16).fontColor(Color.White)
          }
        }
        .width('100%').height(48).backgroundColor(Hero.accent).enabled(this.core.connecting === null)
        .onClick(() => this.onScan())
        Text(t('在电脑上点标题栏的手机图标，会显示二维码')).fontSize(12).fontColor(Hero.muted)
        Text(t('或者输入设备码')).fontSize(14).fontWeight(FontWeight.Medium).fontColor(Hero.foreground).width('100%')
        TextInput({ placeholder: '123 456 789', text: this.code })
          .type(InputType.Number).maxLength(9).fontSize(22).fontColor(Hero.foreground)
          .height(52).backgroundColor(Hero.tile).borderRadius(12)
          .enabled(this.core.connecting === null)
          .onChange((v: string) => {
            this.code = v.replace(new RegExp('[^0-9]', 'g'), '');
          })
        // 上面只能输数字，分享链接从这里粘贴。用系统的粘贴控件：读剪贴板不用申请权限
        Row({ space: 12 }) {
          Text(t('用别人分享给你的会话')).fontSize(12).fontColor(Hero.muted).layoutWeight(1)
          PasteButton({ icon: PasteIconStyle.LINES, text: PasteDescription.PASTE, buttonType: ButtonType.Normal })
            .iconColor(Hero.foreground).fontColor(Hero.foreground).backgroundColor(Hero.tile).borderRadius(18).height(36)
            .enabled(this.core.connecting === null)
            .onClick((event: ClickEvent, result: PasteButtonOnClickResult) => {
              if (result === PasteButtonOnClickResult.SUCCESS) {
                this.paste(pasteboard.getSystemPasteboard().getDataSync().getPrimaryText());
              }
            })
        }.width('100%')
      }
      Text(t('配对密码')).fontSize(14).fontWeight(FontWeight.Medium).fontColor(Hero.foreground).width('100%')
      TextInput({ placeholder: t('输入对方的配对密码'), text: this.password })
        .type(InputType.Password).height(48).backgroundColor(Hero.tile).borderRadius(12).fontColor(Hero.foreground)
        .enterKeyType(EnterKeyType.Go)
        .enabled(this.core.connecting === null)
        .onChange((v: string) => {
          this.password = v;
        })
        .onSubmit(() => this.submit())
      Row({ space: 12 }) {
        Column({ space: 3 }) {
          Text(t('互相信任')).fontSize(15).fontColor(Hero.foreground)
          Text(t('同时让这台电脑信任本机：以后连它不用配对密码，也不用它那边点同意。仅建议用于自己的电脑。'))
            .fontSize(12).fontColor(Hero.muted)
        }.alignItems(HorizontalAlign.Start).layoutWeight(1)
        Toggle({ type: ToggleType.Switch, isOn: this.mutual }).selectedColor(Hero.accent)
          .enabled(this.core.connecting === null)
          .onChange((on: boolean) => {
            this.mutual = on;
          })
      }.width('100%')
      if (this.prompt.error !== null) {
        Text(this.prompt.error).fontSize(14).fontColor(Hero.danger).width('100%')
          .padding({ left: 14, right: 14, top: 10, bottom: 10 }).borderRadius(12).backgroundColor(Hero.dangerSoft)
      }
      Button() {
        Row({ space: 8 }) {
          if (this.core.connecting !== null) {
            LoadingProgress().width(20).height(20).color(Color.White)
          }
          Text(this.core.openingShare ? t('正在打开分享的会话…')
            : this.core.connecting !== null ? t('等待对方同意…') : t('连接')).fontSize(16).fontColor(Color.White)
        }
      }
      .width('100%').height(48).backgroundColor(Hero.accent)
      .enabled(this.core.connecting === null && (this.prompt.endpointId !== null || this.code.length === 9))
      .onClick(() => this.submit())
      Row({ space: 6 }) {
        Image($r('app.media.lucide_lock_keyhole_muted')).width(14).height(14)
        Text(t('连接时对方电脑上会弹窗问要不要同意')).fontSize(12).fontColor(Hero.muted)
      }
    }
    .padding({ left: 20, right: 20, top: 8, bottom: 24 })
  }

  /** 粘贴的是分享链接就直接打开；是设备码就填进上面的框 */
  paste(text: string): void {
    if (text && p2pcli.isShareLink(text)) {
      this.prompt.error = null;
      this.core.openShare(text);
      return;
    }
    const digits = (text ?? '').replace(new RegExp('[\\s-]', 'g'), '');
    if (new RegExp('^[0-9]{9}$').test(digits)) {
      this.code = digits;
    } else {
      this.prompt.error = t('剪贴板里没有会话分享链接');
    }
  }

  submit(): void {
    this.core.submitPrompt(this.prompt.endpointId !== null ? this.prompt.target : this.code, this.password, this.mutual);
  }
}
