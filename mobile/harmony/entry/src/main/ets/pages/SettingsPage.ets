import { common, Want } from '@kit.AbilityKit';
import { Core } from '../common/Core';
import { Hero } from '../common/Hero';
import { I18n, t } from '../common/I18n';
import { MobileSettings, ServerPreset, SettingsView } from '../common/Model';
import { PushModel } from '../common/Push';
import { sectionHeader } from '../common/Widgets';
import { barGlass } from '../common/Glass';
import { PermissionState } from './PermissionsPage';

const REPO_URL = 'https://github.com/ILoveBingLu/P2PCLI';

/**
 * 设置：只放手机用得上的。手机只当连接的一方，桌面上给“被连的电脑”用的设置
 * （AI 启动、多机互动、受信设备、配对密码、局域网里显示本机）这里都没有；手机自己的系统权限在“权限”页。
 */
@ComponentV2
export struct SettingsPage {
  build() {
    NavDestination() {
      SettingsContent({ embedded: false })
    }
    .title(t('设置'), { systemMaterial: barGlass() })
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
    .backgroundColor(Hero.background)
  }
}

@ComponentV2
export struct SettingsContent {
  @Param embedded: boolean = false;
  @Local core: Core = Core.shared;
  @Local i18n: I18n = I18n.shared;
  @Local push: PushModel = PushModel.shared;
  @Local perms: PermissionState = PermissionState.shared;
  @Local name: string = '';
  @Local server: string = '';
  @Local custom: boolean = false;
  @Local customServer: string = '';
  /** 老版本在这里填的中继地址：现在在中继页管，保存设置时原样存回去 */
  @Local relay: string = '';
  @Local proxyOn: boolean = false;
  @Local proxy: string = '';
  @Local error: string | null = null;
  private hydrated: boolean = false;

  @Monitor('core.settings')
  onSettingsLoaded(): void {
    if (!this.hydrated && this.core.settings !== null) {
      this.syncFromSettings(this.core.settings);
    }
  }

  aboutToAppear(): void {
    // 权限那一行要显示几项没开
    this.core.ensureSettingsLoaded();
    this.perms.refresh();
    if (this.core.settings !== null) {
      this.syncFromSettings(this.core.settings);
    }
  }

  private syncFromSettings(v: SettingsView): void {
    this.hydrated = true;
    const s = v.settings;
    // 牵线服务器：选了预设就是它的地址；不在预设里的算“自定义”
    const initial = s.server ?? v.default_server;
    const preset = v.server_presets.some((p: ServerPreset) => p.address === initial);
    this.name = s.device_name ?? '';
    this.server = preset ? initial : '';
    this.custom = !preset;
    this.customServer = preset ? '' : initial;
    this.relay = s.relay ?? '';
    this.proxyOn = s.proxy !== null;
    this.proxy = s.proxy ?? '';
  }

  next(v: SettingsView): MobileSettings {
    const clean = (x: string): string | null => x.trim().length > 0 ? x.trim() : null;
    const chosen = clean(this.custom ? this.customServer : this.server);
    return {
      device_name: clean(this.name),
      // 选的就是默认服务器时不记，以后默认换了跟着换
      server: chosen === v.default_server ? null : chosen,
      relay: clean(this.relay),
      proxy: this.proxyOn ? clean(this.proxy) : null
    };
  }

  dirty(v: SettingsView): boolean {
    return JSON.stringify(this.next(v)) !== JSON.stringify(v.settings);
  }

  /** 中继那一行右边的摘要：自己加了几个 */
  relaySummary(): string {
    const pool = this.core.relayPool;
    if (pool === null) {
      return '';
    }
    if (pool.entries.length > 0) {
      return t('{{count}} 个中继', ['count', pool.entries.length]);
    }
    return pool.include_official ? t('用公共中继') : t('没有');
  }

  open(url: string): void {
    const ctx = this.core.ctx as common.UIAbilityContext;
    const want: Want = { action: 'ohos.want.action.viewData', entities: ['entity.system.browsable'], uri: url };
    ctx.startAbility(want).catch(() => {
    });
  }

  save(): void {
    const v = this.core.settings;
    if (v !== null && this.dirty(v)) {
      this.core.saveSettings(this.next(v)).then((e: string | null) => {
        this.error = e;
      });
    }
  }

  build() {
    Column() {
      if (this.core.settings !== null && this.dirty(this.core.settings)) {
        Row({ space: 10 }) {
          Text(t('保存后马上生效。改了代理或中继会重新连网络，开着的终端会断开，对方电脑上的会话还在。'))
            .fontSize(12).fontColor(Hero.muted).maxLines(2).layoutWeight(1)
          Button(this.core.savingSettings ? t('正在保存…') : t('保存'))
            .height(34).fontSize(14).backgroundColor(Hero.accent).fontColor(Color.White)
            .enabled(!this.core.savingSettings)
            .onClick(() => this.save())
        }
        .width('100%').padding({ left: 16, right: 16, top: 8, bottom: 8 })
        .backgroundColor(Hero.surface)
      }
      if (this.core.settings !== null) {
        List() {
          ListItem() {
            sectionHeader(t('界面语言'))
          }
          ListItemGroup() {
            ForEach([['system', t('跟随系统')], ['chinese', '简体中文'], ['english', 'English']], (o: string[]) => {
              ListItem() {
                this.choice(this.i18n.language === o[0], o[1],
                  o[0] === 'system' ? [t('跟随系统时，中文环境用简体中文，其他环境用英文。')] : [], null, () => this.i18n.setLanguage(o[0]))
              }
            }, (o: string[]) => o[0])
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            sectionHeader(t('通知'))
          }
          ListItemGroup() {
            // 和界面语言一样点了马上生效，不用点保存
            ListItem() {
              Row({ space: 12 }) {
                Column({ space: 3 }) {
                  Text(t('AI 停下来时提醒我')).fontSize(16).fontColor(Hero.foreground)
                  Text(t('AI 等你确认或干完了，手机在后台也会收到通知，锁屏和状态栏的实况窗上能看到它干到哪了。'))
                    .fontSize(12).fontColor(Hero.muted)
                }.alignItems(HorizontalAlign.Start).layoutWeight(1)
                Toggle({ type: ToggleType.Switch, isOn: this.push.enabled }).selectedColor(Hero.accent)
                  .onChange((on: boolean) => {
                    if (on !== this.push.enabled) {
                      this.push.setEnabled(on);
                    }
                  })
              }.padding(14)
            }
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            sectionHeader(t('设备名称'))
          }
          ListItemGroup() {
            ListItem() {
              Column({ space: 8 }) {
                TextInput({ placeholder: this.core.settings?.default_device_name ?? '', text: this.name })
                  .backgroundColor(Hero.tile).fontColor(Hero.foreground)
                  .onChange((v: string) => {
                    this.name = v;
                    this.error = null;
                  })
                Text(t('对方电脑上看到的名字，留空用手机型号。')).fontSize(12).fontColor(Hero.muted)
              }.alignItems(HorizontalAlign.Start).padding(14)
            }
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            sectionHeader(t('牵线服务器'))
          }
          ListItemGroup() {
            ForEach(this.core.settings?.server_presets ?? [], (p: ServerPreset) => {
              ListItem() {
                this.choice(!this.custom && this.server === p.address, p.label, [p.note, p.address],
                  p.address === this.core.settings?.default_server ? t('默认') : null, () => {
                    this.custom = false;
                    this.server = p.address;
                    this.error = null;
                  })
              }
            }, (p: ServerPreset) => p.address)
            ListItem() {
              this.choice(this.custom, t('自定义'), [t('填自己部署的牵线服务器：公钥@IP或域名:端口 走 UDP，wss://域名 走 WebSocket。')], null,
                () => {
                  this.custom = true;
                  this.error = null;
                })
            }
            if (this.custom) {
              ListItem() {
                TextInput({ placeholder: t('公钥@IP:端口 或 wss://域名'), text: this.customServer })
                  .backgroundColor(Hero.tile).fontColor(Hero.foreground).fontFamily('monospace')
                  .onChange((v: string) => {
                    this.customServer = v;
                    this.error = null;
                  }).margin({ left: 14, right: 14, bottom: 14 })
              }
            }
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)
          ListItem() {
            Text(t('两台设备要选同一台牵线服务器才能用设备码互相找到：各服务器的登记不互通，换服务器后本机的设备码也会变。'))
              .fontSize(12).fontColor(Hero.muted).padding({ left: 4, right: 4, top: 8 })
          }

          ListItem() {
            sectionHeader(t('权限'))
          }
          ListItemGroup() {
            // 通知、实况窗开没开：单独一页，点进去能去开
            ListItem() {
              Row({ space: 10 }) {
                Column({ space: 3 }) {
                  Text(t('权限')).fontSize(16).fontColor(Hero.foreground)
                  Text(t('通知、实况窗要用到的系统权限。')).fontSize(12).fontColor(Hero.muted)
                }.alignItems(HorizontalAlign.Start).layoutWeight(1)
                Text(this.perms.missing === 0 ? t('都已允许') : t('{{count}} 项未允许', ['count', this.perms.missing]))
                  .fontSize(13).fontColor(this.perms.missing === 0 ? Hero.muted : Hero.warning)
                Image($r('app.media.lucide_chevron_right_muted')).width(16).height(16)
              }
              .width('100%').padding(14)
              .onClick(() => this.core.openPermissions())
            }
          }
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            sectionHeader(t('中继'))
          }
          ListItemGroup() {
            // 中继单独一页：导入口令、扫码、开关、分享
            ListItem() {
              Row({ space: 10 }) {
                Column({ space: 3 }) {
                  Text(t('中继服务器')).fontSize(16).fontColor(Hero.foreground)
                  Text(t('两台设备直连不上时，经中继转发加密数据。')).fontSize(12).fontColor(Hero.muted)
                }.alignItems(HorizontalAlign.Start).layoutWeight(1)
                Text(this.relaySummary()).fontSize(13).fontColor(Hero.muted)
                Image($r('app.media.lucide_chevron_right_muted')).width(16).height(16)
              }
              .width('100%').padding(14)
              .onClick(() => this.core.openRelays())
            }
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            sectionHeader(t('代理'))
          }
          ListItemGroup() {
            ListItem() {
              Row({ space: 12 }) {
                Column({ space: 3 }) {
                  Text(t('使用 HTTP 代理')).fontSize(16).fontColor(Hero.foreground)
                  Text(t('用于 WebSocket 牵线和 HTTP(S) 中继连接，点对点直连不经过代理。')).fontSize(12).fontColor(Hero.muted)
                }.alignItems(HorizontalAlign.Start).layoutWeight(1)
                Toggle({ type: ToggleType.Switch, isOn: this.proxyOn }).selectedColor(Hero.accent)
                  .onChange((on: boolean) => {
                    this.proxyOn = on;
                    this.error = null;
                  })
              }.padding(14)
            }
            if (this.proxyOn) {
              ListItem() {
                Column({ space: 8 }) {
                  TextInput({ placeholder: 'http://127.0.0.1:7890', text: this.proxy })
                    .backgroundColor(Hero.tile).fontColor(Hero.foreground).type(InputType.URL)
                    .onChange((v: string) => {
                      this.proxy = v;
                      this.error = null;
                    })
                  Text(t('填 http:// 开头的地址；暂不支持 SOCKS5 和账号密码认证。')).fontSize(12).fontColor(Hero.muted)
                }.alignItems(HorizontalAlign.Start).padding({ left: 14, right: 14, bottom: 14 })
              }
            }
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            sectionHeader(t('关于'))
          }
          ListItemGroup() {
            ListItem() {
              this.infoRow(t('本机公钥'), (this.core.settings?.endpoint_id ?? '').substring(0, 10) + '…', $r('app.media.lucide_copy_muted'),
                () => {
                  this.core.copyText(this.core.settings?.endpoint_id ?? '');
                  this.core.notify(t('公钥已复制'));
                })
            }
            ListItem() {
              this.infoRow(t('GitHub 项目'), '', $r('app.media.lucide_square_arrow_out_up_right_muted'), () => this.open(REPO_URL))
            }
            ListItem() {
              this.infoRow(t('反馈问题'), '', $r('app.media.lucide_square_arrow_out_up_right_muted'), () => this.open(REPO_URL + '/issues'))
            }
            ListItem() {
              this.infoRow(t('版本发布'), '', $r('app.media.lucide_square_arrow_out_up_right_muted'), () => this.open(REPO_URL + '/releases'))
            }
          }
          // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和安卓、iOS 一样）
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)

          ListItem() {
            Column({ space: 10 }) {
              if (this.error !== null) {
                Text(this.error).fontSize(14).fontColor(Hero.danger).width('100%')
                  .padding({ left: 14, right: 14, top: 10, bottom: 10 }).borderRadius(12).backgroundColor(Hero.dangerSoft)
              }
              if (this.core.settings !== null) {
                Button(this.core.savingSettings ? t('正在保存…') : t('保存'))
                  .width('100%').height(46).backgroundColor(Hero.accent).fontColor(Color.White)
                  .enabled(this.dirty(this.core.settings) && !this.core.savingSettings)
                  .opacity(this.dirty(this.core.settings) && !this.core.savingSettings ? 1 : 0.45)
                  .onClick(() => this.save())
              }
              Text(t('保存后马上生效。改了代理或中继会重新连网络，开着的终端会断开，对方电脑上的会话还在。')).fontSize(12).fontColor(Hero.muted)
            }.padding({ top: 16, bottom: 32 })
          }
        }
        .width('100%').layoutWeight(1).padding({ left: 16, right: 16 }).scrollBar(BarState.Off)
        // 列表延伸到底部手势条下面，内容从手势条后面滚过去，不留一条空的底色；
        // 末尾多留一段，最后一项能滚到底部浮栏上面
        .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
        .contentEndOffset(this.embedded ? 104 : 36)
      } else {
        Column() {
          LoadingProgress().width(28).height(28).color(Hero.muted)
        }
        .width('100%').layoutWeight(1).justifyContent(FlexAlign.Center)
      }
    }
    .width('100%').height('100%').backgroundColor(Hero.background)
  }

  @Builder
  choice(selected: boolean, title: string, lines: string[], badge: string | null, action: () => void) {
    Row({ space: 12 }) {
      Stack() {
        if (selected) {
          Circle().width(8).height(8).fill(Color.White)
        }
      }
      // 没选中的画一圈描边，不然和卡片底色混在一起看不出来
      .width(20).height(20).borderRadius(10).backgroundColor(selected ? Hero.accent : Color.Transparent)
      .border({ width: selected ? 0 : 2, color: '#52525B' })
      Column({ space: 3 }) {
        Row({ space: 6 }) {
          Text(title).fontSize(16).fontColor(Hero.foreground)
          if (badge !== null) {
            Text(badge).fontSize(11).fontColor(Hero.muted).padding({ left: 7, right: 7, top: 2, bottom: 2 })
              .borderRadius(8).backgroundColor(Hero.tile)
          }
        }
        ForEach(lines, (line: string, i: number) => {
          Text(line).fontSize(i > 0 ? 12 : 13).fontFamily(i > 0 ? 'monospace' : undefined).fontColor(Hero.muted)
        }, (line: string) => line)
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
    }
    .width('100%').padding(14)
    .onClick(action)
  }

  @Builder
  infoRow(title: string, value: string, icon: Resource, action: () => void) {
    Row({ space: 10 }) {
      Text(title).fontSize(16).fontColor(Hero.foreground).layoutWeight(1)
      if (value.length > 0) {
        Text(value).fontSize(13).fontFamily('monospace').fontColor(Hero.muted)
      }
      Image(icon).width(16).height(16)
    }
    .width('100%').padding({ left: 14, right: 14, top: 15, bottom: 15 })
    .onClick(action)
  }
}
