import { scanBarcode, scanCore } from '@kit.ScanKit';
import { pasteboard } from '@kit.BasicServicesKit';
import p2pcli from 'libp2pcli.so';
import { Core } from '../common/Core';
import { Hero } from '../common/Hero';
import { t } from '../common/I18n';
import { MobileRelay, MobileRelayPool, MobileSharedRelay } from '../common/Model';
import { relayHost } from '../common/Format';
import { Chip, sectionHeader } from '../common/Widgets';
import { barGlass, sheetBackground } from '../common/Glass';

/** 复制一份中继，只改开关 */
function withEnabled(r: MobileRelay, enabled: boolean): MobileRelay {
  return {
    id: r.id,
    name: r.name,
    url: r.url,
    token: r.token,
    tls_fingerprint: r.tls_fingerprint,
    enabled: enabled,
    allow_screen: r.allow_screen,
    max_screen_mbps: r.max_screen_mbps,
    quic_port: r.quic_port
  };
}

/** 中继的名字：没起名的用地址 */
function relayName(r: MobileRelay): string {
  return r.name.trim().length > 0 ? r.name : relayHost(r.url);
}

/** 测速状态：文字和颜色 */
class RelayStatus {
  text: string;
  color: string;

  constructor(text: string, color: string) {
    this.text = text;
    this.color = color;
  }
}

/**
 * 中继：直连不上时经它转发加密数据。自己的中继靠别人分享的口令导入（扫码、粘贴），
 * 连过的设备也会把它们的中继自动共享过来。改了马上生效，会重新连网络
 */
@ComponentV2
export struct RelayPage {
  @Local core: Core = Core.shared;
  /** 弹出面板：share | paste | delete */
  @Local sheet: string = '';
  @Local showSheet: boolean = false;
  /** 正在分享或要删掉的中继 */
  @Local target: MobileRelay | null = null;
  @Local shareLink: string = '';
  @Local pasteText: string = '';

  aboutToAppear(): void {
    this.core.loadRelayPool();
    this.core.probeRelays();
  }

  entries(): MobileRelay[] {
    return this.core.relayPool?.entries ?? [];
  }

  shared(): MobileSharedRelay[] {
    return this.core.relayPool?.shared ?? [];
  }

  status(url: string): RelayStatus {
    const p = this.core.relayProbe(url);
    if (p === undefined) {
      return new RelayStatus(this.core.probingRelays ? t('测速中…') : t('未探测'), Hero.muted);
    }
    if (!p.online) {
      return new RelayStatus(t('离线'), Hero.danger);
    }
    if (p.auth_ok === false) {
      return new RelayStatus(t('口令不对'), Hero.warning);
    }
    if (p.rtt_ms !== null) {
      return new RelayStatus(t('{{ms}} 毫秒', ['ms', p.rtt_ms]), Hero.success);
    }
    return new RelayStatus(t('在线'), Hero.success);
  }

  setOfficial(on: boolean): void {
    const pool = this.core.relayPool;
    if (pool === null || pool.include_official === on) {
      return;
    }
    this.core.saveRelayPool(on, pool.entries);
  }

  setEnabled(r: MobileRelay, on: boolean): void {
    const pool = this.core.relayPool;
    if (pool === null) {
      return;
    }
    const current = pool.entries.find((x: MobileRelay) => x.id === r.id);
    if (current === undefined || current.enabled === on) {
      return;
    }
    const list = pool.entries.map((x: MobileRelay) => x.id === r.id ? withEnabled(x, on) : x);
    this.core.saveRelayPool(pool.include_official, list);
  }

  remove(r: MobileRelay): void {
    const pool: MobileRelayPool | null = this.core.relayPool;
    if (pool === null) {
      return;
    }
    this.core.saveRelayPool(pool.include_official, pool.entries.filter((x: MobileRelay) => x.id !== r.id));
  }

  openSheet(kind: string, r: MobileRelay | null): void {
    this.sheet = kind;
    this.target = r;
    this.showSheet = true;
  }

  share(r: MobileRelay): void {
    const link = this.core.relayShareLink(r);
    if (link !== null) {
      this.shareLink = link;
      this.openSheet('share', r);
    }
  }

  /** 扫别人分享的中继二维码 */
  scan(): void {
    const ctx = this.core.ctx;
    if (ctx === undefined || this.core.savingRelays) {
      return;
    }
    const options: scanBarcode.ScanOptions = { scanTypes: [scanCore.ScanType.QR_CODE], enableMultiMode: false, enableAlbum: true };
    scanBarcode.startScanForResult(ctx, options).then((r: scanBarcode.ScanResult) => {
      // 扫到的是别人分享的会话：直接打开
      if (p2pcli.isShareLink(r.originalValue)) {
        this.core.openShare(r.originalValue);
        return;
      }
      this.core.importRelayLink(r.originalValue);
    }).catch(() => {
      // 用户返回了，什么都不做
    });
  }

  importText(text: string): void {
    if (text.trim().length === 0) {
      return;
    }
    if (p2pcli.isShareLink(text)) {
      this.showSheet = false;
      this.core.openShare(text);
      return;
    }
    this.core.importRelayLink(text).then((ok: boolean) => {
      if (ok) {
        this.showSheet = false;
        this.pasteText = '';
      }
    });
  }

  /** 分享的口令里带不带中继的密码 */
  sharesToken(): boolean {
    const r = this.target;
    return r !== null && r.token !== null && r.token.length > 0;
  }

  sheetTitle(): string {
    const name = this.target !== null ? relayName(this.target) : '';
    if (this.sheet === 'share') {
      return t('分享中继 {{name}}', ['name', name]);
    }
    if (this.sheet === 'delete') {
      return t('删除中继 {{name}}？', ['name', name]);
    }
    return t('粘贴口令');
  }

  build() {
    NavDestination() {
      if (this.core.relayPool !== null) {
        List() {
          ListItem() {
            Text(t('两台设备直连不上时，经中继转发加密数据，中继看不到内容。别人分享的中继可以扫码或粘贴口令导入。'))
              .fontSize(13).fontColor(Hero.muted).padding({ left: 4, right: 4, top: 8 })
          }

          ListItem() {
            sectionHeader(t('公共中继'))
          }
          ListItemGroup() {
            ListItem() {
              Row({ space: 12 }) {
                Column({ space: 3 }) {
                  Text(t('官方公共中继保底')).fontSize(16).fontColor(Hero.foreground)
                  Text(t('自己的中继都连不上时，用内置的 {{count}} 个公共中继。只能用终端，看不了远程画面。',
                    ['count', this.core.relayPool?.official_count ?? 0])).fontSize(12).fontColor(Hero.muted)
                }.alignItems(HorizontalAlign.Start).layoutWeight(1)
                Toggle({ type: ToggleType.Switch, isOn: this.core.relayPool?.include_official ?? false })
                  .selectedColor(Hero.accent)
                  .enabled(!this.core.savingRelays)
                  .onChange((on: boolean) => this.setOfficial(on))
              }.padding(14)
            }
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和设置页一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            sectionHeader(t('我的中继'))
          }
          ListItemGroup() {
            if (this.entries().length === 0) {
              ListItem() {
                Text(t('还没有自己的中继，扫码或粘贴口令导入一个。')).fontSize(14).fontColor(Hero.muted).padding(14)
              }
            }
            // 键带上全部内容：开关、重新导入改了名字或口令时这一行跟着重画
            ForEach(this.entries(), (r: MobileRelay) => {
              ListItem() {
                this.relayRow(r)
              }
            }, (r: MobileRelay) => JSON.stringify(r))
          }
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            Row({ space: 10 }) {
              this.importButton($r('app.media.lucide_scan_line_accent'), t('扫码导入'), () => this.scan())
              this.importButton($r('app.media.lucide_clipboard_paste_accent'), t('粘贴口令'), () => {
                this.pasteText = '';
                this.openSheet('paste', null);
              })
            }.width('100%').margin({ top: 12 })
          }

          if (this.shared().length > 0) {
            ListItem() {
              sectionHeader(t('连过的设备共享来的中继'))
            }
            ListItemGroup() {
              ForEach(this.shared(), (s: MobileSharedRelay) => {
                ListItem() {
                  this.sharedRow(s)
                }
              }, (s: MobileSharedRelay) => JSON.stringify(s))
            }
            .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
            .backgroundColor(Hero.surface).borderRadius(16).clip(true)
            ListItem() {
              Text(t('连过的设备会把它们的中继自动共享给手机，直连不上时也能经它找到对方。'))
                .fontSize(12).fontColor(Hero.muted).padding({ left: 4, right: 4, top: 8 })
            }
          }

          ListItem() {
            Text(t('改动马上生效：会重新连网络，开着的终端会断开，对方电脑上的会话还在。'))
              .fontSize(12).fontColor(Hero.muted).padding({ left: 4, right: 4, top: 16, bottom: 32 })
          }
        }
        .width('100%').height('100%').padding({ left: 16, right: 16 }).scrollBar(BarState.Off)
        // 列表延伸到底部手势条下面，末尾多留一段，最后一项能滚到手势条上面
        .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
        .contentEndOffset(36)
      }
    }
    .title(t('中继服务器'), { systemMaterial: barGlass() })
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
    .menus([
      { value: t('刷新'), icon: $r('app.media.menu_refresh_cw'), isEnabled: !this.core.probingRelays,
        action: () => this.core.probeRelays() }
    ])
    .backgroundColor(Hero.background)
    // 分享、粘贴、删除共用一个面板：一个组件只能挂一个 bindSheet
    .bindSheet(this.showSheet!!, this.sheetContent(), {
      height: SheetSize.FIT_CONTENT,
      backgroundColor: sheetBackground(),
      title: { title: this.sheetTitle() }
    })
  }

  /** 自己的一个中继：名字、地址、测速，开关；下面是分享、删除 */
  @Builder
  relayRow(r: MobileRelay) {
    Column({ space: 10 }) {
      Row({ space: 12 }) {
        Column({ space: 3 }) {
          Row({ space: 6 }) {
            Text(relayName(r)).fontSize(16).fontColor(Hero.foreground).maxLines(1)
              .textOverflow({ overflow: TextOverflow.Ellipsis }).flexShrink(1)
            if (r.allow_screen) {
              Chip({ text: t('允许画面') })
            }
          }
          Text(relayHost(r.url)).fontSize(12).fontFamily('monospace').fontColor(Hero.muted).maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis })
          if (r.enabled) {
            Text(this.status(r.url).text).fontSize(12).fontColor(this.status(r.url).color)
          }
        }.alignItems(HorizontalAlign.Start).layoutWeight(1)
        Toggle({ type: ToggleType.Switch, isOn: r.enabled }).selectedColor(Hero.accent)
          .enabled(!this.core.savingRelays)
          .onChange((on: boolean) => this.setEnabled(r, on))
      }.width('100%')
      Row({ space: 8 }) {
        this.smallButton(t('分享'), Hero.foreground, () => this.share(r))
        this.smallButton(t('删除'), Hero.danger, () => this.openSheet('delete', r))
      }.width('100%')
    }
    .alignItems(HorizontalAlign.Start).padding(14)
  }

  /** 共享来的一个中继：只能看、能移除 */
  @Builder
  sharedRow(s: MobileSharedRelay) {
    Row({ space: 12 }) {
      Column({ space: 3 }) {
        Row({ space: 6 }) {
          Text(relayName(s.relay)).fontSize(16).fontColor(Hero.foreground).maxLines(1)
            .textOverflow({ overflow: TextOverflow.Ellipsis }).flexShrink(1)
          if (s.relay.allow_screen) {
            Chip({ text: t('允许画面') })
          }
        }
        Text(t('来自 {{name}}', ['name', s.from_name])).fontSize(12).fontColor(Hero.muted).maxLines(1)
        Text(relayHost(s.relay.url)).fontSize(12).fontFamily('monospace').fontColor(Hero.muted).maxLines(1)
          .textOverflow({ overflow: TextOverflow.Ellipsis })
        if (s.relay.enabled) {
          Text(this.status(s.relay.url).text).fontSize(12).fontColor(this.status(s.relay.url).color)
        }
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
      this.smallButton(t('移除'), Hero.foreground, () => this.core.removeSharedRelay(s.relay.url))
    }
    .width('100%').padding(14)
  }

  @Builder
  smallButton(label: string, color: string, action: () => void) {
    Button(label).fontSize(13).fontColor(color).height(30).padding({ left: 14, right: 14 })
      .backgroundColor(Hero.tile).enabled(!this.core.savingRelays)
      .onClick(action)
  }

  @Builder
  importButton(icon: Resource, label: string, action: () => void) {
    Button() {
      Row({ space: 8 }) {
        Image(icon).width(18).height(18)
        Text(label).fontSize(15).fontColor(Hero.accent)
      }
    }
    .layoutWeight(1).height(46).backgroundColor(Hero.surface)
    .enabled(!this.core.savingRelays)
    .onClick(action)
  }

  @Builder
  sheetContent() {
    if (this.sheet === 'share') {
      this.shareSheet()
    } else if (this.sheet === 'delete') {
      this.deleteSheet()
    } else if (this.sheet === 'paste') {
      this.pasteSheet()
    }
  }

  /** 分享：二维码加口令，对方扫码或粘贴就能用 */
  @Builder
  shareSheet() {
    Column({ space: 14 }) {
      // 二维码要白底黑码，深色底上扫不出来
      Stack() {
        QRCode(this.shareLink).width(220).height(220).color(Color.Black).backgroundColor(Color.White)
      }
      .padding(12).borderRadius(16).backgroundColor(Color.White)
      Text(this.shareLink).fontSize(12).fontFamily('monospace').fontColor(Hero.muted).maxLines(4)
        .textOverflow({ overflow: TextOverflow.Ellipsis }).width('100%')
      Text(this.sharesToken()
        ? t('对方扫这个码、或者粘贴这段口令就能用这个中继。里面带着中继的密码，只发给信得过的人。')
        : t('对方扫这个码、或者粘贴这段口令就能用这个中继。'))
        .fontSize(13).fontColor(Hero.muted).width('100%')
      Button(t('复制口令')).width('100%').height(46).backgroundColor(Hero.accent).onClick(() => {
        this.core.copyText(this.shareLink);
        this.core.notify(t('已复制'));
      })
      Button(t('关闭')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
        this.showSheet = false;
      })
    }
    .padding({ left: 20, right: 20, bottom: 24 })
  }

  @Builder
  deleteSheet() {
    Column({ space: 12 }) {
      Text(t('删掉以后不再经它转发，想再用得重新导入。')).fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
      Button(t('删除')).width('100%').height(46).backgroundColor(Hero.danger).onClick(() => {
        const r = this.target;
        this.showSheet = false;
        if (r !== null) {
          this.remove(r);
        }
      })
      Button(t('取消')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
        this.showSheet = false;
      })
    }
    .padding({ left: 20, right: 20, bottom: 24 })
  }

  /** 粘贴口令：手动粘进输入框，或者点系统的粘贴按钮（读剪贴板不用申请权限） */
  @Builder
  pasteSheet() {
    Column({ space: 12 }) {
      TextArea({ placeholder: t('请粘贴 p2pcli://relay?... 分享口令'), text: this.pasteText })
        .height(110).backgroundColor(Hero.tile).fontColor(Hero.foreground).fontSize(13).fontFamily('monospace')
        .onChange((v: string) => {
          this.pasteText = v;
        })
      Row({ space: 10 }) {
        Stack() {
          PasteButton({ icon: PasteIconStyle.LINES, text: PasteDescription.PASTE, buttonType: ButtonType.Normal })
            .iconColor(Hero.foreground).fontColor(Hero.foreground).backgroundColor(Hero.tile).borderRadius(23)
            .width('100%').height(46)
            .onClick((event: ClickEvent, result: PasteButtonOnClickResult) => {
              if (result === PasteButtonOnClickResult.SUCCESS) {
                const text = pasteboard.getSystemPasteboard().getDataSync().getPrimaryText();
                if (text) {
                  this.pasteText = text;
                  this.importText(text);
                }
              }
            })
        }
        .layoutWeight(1).height(46)
        Button(t('导入')).layoutWeight(1).height(46).backgroundColor(Hero.accent)
          .enabled(this.pasteText.trim().length > 0 && !this.core.savingRelays)
          .onClick(() => this.importText(this.pasteText))
      }.width('100%')
    }
    .padding({ left: 20, right: 20, bottom: 24 })
  }
}
