import { common, Want } from '@kit.AbilityKit';
import { Core } from '../common/Core';
import { Hero } from '../common/Hero';
import { t } from '../common/I18n';
import { sectionHeader } from '../common/Widgets';
import { barGlass } from '../common/Glass';

const SITE_URL = 'https://www.p2pcli.cn';
const REPO_URL = 'https://github.com/ILoveBingLu/P2PCLI';

/**
 * 设置 → 关于：上面是 logo、名字、版本的头图卡片，下面是官网和文档、开源项目、本机信息三组，
 * 最底下是技术栈和版权。和桌面的关于面板一个样子：logo 里的绿、蓝两种颜色只在卡片角落淡淡透出来
 */
@ComponentV2
export struct AboutPage {
  @Local core: Core = Core.shared;

  aboutToAppear(): void {
    // 本机公钥、版本号在设置里
    this.core.ensureSettingsLoaded();
  }

  open(url: string): void {
    const ctx = this.core.ctx as common.UIAbilityContext;
    const want: Want = { action: 'ohos.want.action.viewData', entities: ['entity.system.browsable'], uri: url };
    ctx.startAbility(want).catch(() => {
    });
  }

  /** 版本号；读不到是空串 */
  version(): string {
    return this.core.appVersion() ?? '';
  }

  /** 本机公钥只显示前 10 位和后 6 位（和 iOS、安卓一样），点了复制完整的 */
  shortKey(): string {
    const key = this.core.settings?.endpoint_id ?? '';
    return key.length > 16 ? key.substring(0, 10) + '…' + key.substring(key.length - 6) : key;
  }

  build() {
    NavDestination() {
      List() {
        ListItem() {
          this.hero()
        }
        ListItem() {
          Text(t('扫码或输入设备码，就能在手机上用另一台电脑的终端。Claude Code、Codex 这类命令行 AI 直接用那台电脑上的账号和环境运行。'))
            .fontSize(13).fontColor(Hero.muted).lineHeight(20).padding({ left: 4, right: 4, top: 14 })
        }

        ListItem() {
          sectionHeader(t('了解 P2PCLI'))
        }
        ListItemGroup() {
          ListItem() {
            this.linkRow($r('app.media.lucide_globe_muted'), t('官网'), 'www.p2pcli.cn', SITE_URL)
          }
          ListItem() {
            this.linkRow($r('app.media.lucide_book_open_muted'), t('使用说明'), '', SITE_URL + '/docs?doc=usage')
          }
          ListItem() {
            this.linkRow($r('app.media.lucide_scroll_text_muted'), t('更新日志'), '', SITE_URL + '/changelog')
          }
          ListItem() {
            this.linkRow($r('app.media.lucide_shield_check_muted'), t('隐私政策'), '', SITE_URL + '/privacy/')
          }
        }
        // 卡片：标题在外面，组和组之间靠标题上方的留白隔开（和设置页一样）
        .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 46, endMargin: 12 })
        .backgroundColor(Hero.surface).borderRadius(16).clip(true)

        ListItem() {
          sectionHeader(t('开源项目'))
        }
        ListItemGroup() {
          ListItem() {
            this.linkRow($r('app.media.brand_github_muted'), t('GitHub 项目'), '', REPO_URL)
          }
          ListItem() {
            this.linkRow($r('app.media.lucide_bug_muted'), t('反馈问题'), '', REPO_URL + '/issues')
          }
          ListItem() {
            this.linkRow($r('app.media.lucide_package_muted'), t('版本发布'), '', REPO_URL + '/releases')
          }
        }
        .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 46, endMargin: 12 })
        .backgroundColor(Hero.surface).borderRadius(16).clip(true)
        ListItem() {
          Text(t('项目开源，觉得好用欢迎点个 Star，遇到问题也可以直接提。'))
            .fontSize(12).fontColor(Hero.muted).padding({ left: 4, right: 4, top: 8 })
        }

        ListItem() {
          sectionHeader(t('本设备'))
        }
        ListItemGroup() {
          ListItem() {
            Row({ space: 12 }) {
              Image($r('app.media.lucide_info_muted')).width(20).height(20)
              Text(t('版本')).fontSize(16).fontColor(Hero.foreground).layoutWeight(1)
              Text(this.version().length > 0 ? this.version() : t('未知')).fontSize(14).fontColor(Hero.muted)
            }
            .width('100%').padding({ left: 14, right: 14, top: 15, bottom: 15 })
          }
          ListItem() {
            Row({ space: 12 }) {
              Image($r('app.media.lucide_key_round_muted')).width(20).height(20)
              Text(t('本机公钥')).fontSize(16).fontColor(Hero.foreground).layoutWeight(1)
              Text(this.shortKey()).fontSize(13).fontFamily('monospace').fontColor(Hero.muted)
              Image($r('app.media.lucide_copy_muted')).width(16).height(16)
            }
            .width('100%').padding({ left: 14, right: 14, top: 15, bottom: 15 })
            .onClick(() => {
              this.core.copyText(this.core.settings?.endpoint_id ?? '');
              this.core.notify(t('公钥已复制'));
            })
          }
        }
        .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 46, endMargin: 12 })
        .backgroundColor(Hero.surface).borderRadius(16).clip(true)

        ListItem() {
          Column({ space: 6 }) {
            Text('Rust × iroh × ArkUI').fontSize(12).fontColor(Hero.muted).opacity(0.8)
            Text(t('© 2026 ILoveBingLu · MIT 开源协议')).fontSize(12).fontColor(Hero.muted)
          }
          .width('100%').alignItems(HorizontalAlign.Center).padding({ top: 32, bottom: 16 })
        }
      }
      .padding({ left: 16, right: 16, top: 8 })
      .scrollBar(BarState.Off)
      // 和设置页一样延伸到底部手势条下面，末尾多留一段
      .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
      .contentEndOffset(36)
    }
    .title(t('关于'), { systemMaterial: barGlass() })
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
    .backgroundColor(Hero.background)
  }

  /** 头图卡片：三层叠起来，最外层是卡片底色，中间一层左上角绿光，里层右下角蓝光（logo 里的两种颜色，透明度 0.18） */
  @Builder
  hero() {
    Column() {
      Column() {
        Column() {
          Image($r('app.media.logo')).width(76).height(76)
          Text('P2PCLI').fontSize(26).fontWeight(FontWeight.Bold).fontColor(Hero.foreground).margin({ top: 14 })
          if (this.version().length > 0) {
            // 版本徽章：和桌面关于面板同一套金色
            Text('v' + this.version()).fontSize(12).fontWeight(FontWeight.Medium).fontFamily('monospace')
              .fontColor('#E7C477').backgroundColor('#17130C')
              .border({ width: 0.5, color: '#80B78C3F' }).borderRadius(8)
              .padding({ left: 8, right: 8, top: 2, bottom: 2 })
              .margin({ top: 8 })
          }
          Text(t('点对点远程终端')).fontSize(14).fontColor(Hero.muted).margin({ top: 10 })
        }
        .width('100%').alignItems(HorizontalAlign.Center)
        .padding({ left: 16, right: 16, top: 32, bottom: 28 })
        .radialGradient({ center: ['100%', '100%'], radius: 180, colors: [['#2E60A5FA', 0], ['#0060A5FA', 1]] })
      }
      .width('100%')
      .radialGradient({ center: [0, 0], radius: 180, colors: [['#2E34D399', 0], ['#0034D399', 1]] })
    }
    .width('100%').backgroundColor(Hero.surface).borderRadius(20).clip(true)
    .border({ width: 0.5, color: '#28282C' })
  }

  /** 外链一行：左边小图标、标题，右边可选的灰字和外链图标，点了用浏览器打开 */
  @Builder
  linkRow(icon: Resource, title: string, value: string, url: string) {
    Row({ space: 12 }) {
      Image(icon).width(20).height(20)
      Text(title).fontSize(16).fontColor(Hero.foreground).layoutWeight(1)
      if (value.length > 0) {
        Text(value).fontSize(13).fontColor(Hero.muted)
      }
      Image($r('app.media.lucide_square_arrow_out_up_right_muted')).width(16).height(16)
    }
    .width('100%').padding({ left: 14, right: 14, top: 15, bottom: 15 })
    .onClick(() => this.open(url))
  }
}
