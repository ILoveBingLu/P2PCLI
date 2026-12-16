import { common, Want } from '@kit.AbilityKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { notificationManager } from '@kit.NotificationKit';
import { liveViewManager } from '@kit.LiveViewKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { Core } from '../common/Core';
import { Hero } from '../common/Hero';
import { t } from '../common/I18n';
import { Chip } from '../common/Widgets';
import { barGlass } from '../common/Glass';

/**
 * App 用到、要用户点允许的权限现在开没开：通知（AI 提醒）、实况窗（锁屏和状态栏上看 AI 干到哪了）。
 * 网络是装上就有的，扫码用系统扫码不要相机权限，所以不列。null 是还没读到
 */
@ObservedV2
export class PermissionState {
  @Trace notifications: boolean | null = null;
  @Trace liveView: boolean | null = null;

  /** 整个 App 一个。实例在文件末尾创建：静态字段里直接 new 的话，@ObservedV2 还没套上去，界面感知不到变化 */
  static get shared(): PermissionState {
    return sharedPermissions;
  }

  /** 读到的没开的有几项 */
  get missing(): number {
    return (this.notifications === false ? 1 : 0) + (this.liveView === false ? 1 : 0);
  }

  refresh(): void {
    notificationManager.isNotificationEnabled().then((on: boolean) => {
      this.notifications = on;
    }).catch((e: BusinessError) => hilog.info(0x0001, 'p2pcli', 'perm: notification state %{public}d', e.code));
    liveViewManager.isLiveViewEnabled().then((on: boolean) => {
      this.liveView = on;
    }).catch((e: BusinessError) => hilog.info(0x0001, 'p2pcli', 'perm: live view state %{public}d', e.code));
  }
}

/** 系统设置里 P2PCLI 这一页：通知、实况窗、各项权限都能在这里开关 */
export function openAppSettings(): void {
  const ctx = AppStorage.get<common.UIAbilityContext>('context');
  if (ctx === undefined) {
    return;
  }
  const want: Want = {
    bundleName: 'com.huawei.hmos.settings',
    abilityName: 'com.huawei.hmos.settings.MainAbility',
    uri: 'application_info_entry',
    parameters: { pushParams: ctx.abilityInfo.bundleName }
  };
  ctx.startAbility(want).catch((e: BusinessError) => hilog.warn(0x0001, 'p2pcli', 'perm: open settings %{public}d', e.code));
}

/** 设置 → 权限：每项写清楚拿来干什么、开没开；没开的点一下，能弹询问就弹，问不了就去系统设置 */
@ComponentV2
export struct PermissionsPage {
  @Local core: Core = Core.shared;
  @Local perms: PermissionState = PermissionState.shared;

  aboutToAppear(): void {
    this.perms.refresh();
  }

  /** 通知：没问过时弹系统询问；拒绝过的系统不再弹，就去系统设置 */
  enableNotifications(): void {
    const ctx = AppStorage.get<common.UIAbilityContext>('context');
    if (ctx === undefined) {
      return;
    }
    notificationManager.requestEnableNotification(ctx).then(() => {
      this.perms.refresh();
    }).catch(() => {
      openAppSettings();
    });
  }

  build() {
    NavDestination() {
      List() {
        ListItemGroup() {
          ListItem() {
            this.row($r('app.media.lucide_bell_accent'), t('通知'), t('电脑上的 AI 等你确认、或者干完了时提醒你。'),
              this.perms.notifications, () => this.enableNotifications())
          }
          ListItem() {
            this.row($r('app.media.lucide_activity_accent'), t('实况窗'), t('在锁屏和状态栏上看 AI 干到哪了。'),
              this.perms.liveView, () => openAppSettings())
          }
        }
        .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 14, endMargin: 12 })
        .backgroundColor(Hero.surface).borderRadius(16).clip(true)

        ListItem() {
          Text(t('App 只能请你允许，不能自己关掉权限。要关哪一项，点下面的“打开系统设置”在里面关。'))
            .fontSize(12).fontColor(Hero.muted).padding({ left: 4, right: 4, top: 8, bottom: 16 })
        }

        ListItemGroup() {
          ListItem() {
            Row({ space: 12 }) {
              Image($r('app.media.lucide_settings_muted')).width(22).height(22)
              Text(t('打开系统设置')).fontSize(16).fontColor(Hero.foreground).layoutWeight(1)
              Image($r('app.media.lucide_chevron_right_muted')).width(16).height(16)
            }
            .width('100%').padding(14)
            .onClick(() => openAppSettings())
          }
        }
        .backgroundColor(Hero.surface).borderRadius(16).clip(true)
      }
      .padding({ left: 16, right: 16, top: 8 })
      .scrollBar(BarState.Off)
      .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
    }
    .title(t('权限'), { systemMaterial: barGlass() })
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
    .backgroundColor(Hero.background)
    // 从系统设置、询问框回来：重新读一遍
    .onShown(() => this.perms.refresh())
  }

  @Builder
  row(icon: Resource, title: string, purpose: string, on: boolean | null, fix: () => void) {
    Row({ space: 12 }) {
      Image(icon).width(22).height(22)
      Column({ space: 3 }) {
        Row({ space: 6 }) {
          Text(title).fontSize(16).fontColor(Hero.foreground)
          if (on !== null) {
            Chip({ text: on ? t('已允许') : t('未允许'), accent: on })
          }
        }
        Text(purpose).fontSize(12).fontColor(Hero.muted)
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
      if (on === false) {
        Button(t('去开启')).height(34).fontSize(14).backgroundColor(Hero.accent).fontColor(Color.White)
          .onClick(fix)
      }
    }
    .width('100%').padding(14)
  }
}

const sharedPermissions: PermissionState = new PermissionState();
