import { AbilityConstant, ConfigurationConstant, UIAbility, Want } from '@kit.AbilityKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { KeyboardAvoidMode, window } from '@kit.ArkUI';

const DOMAIN = 0x0000;

export default class EntryAbility extends UIAbility {
  onCreate(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    // 和桌面一样用深色界面
    this.context.getApplicationContext().setColorMode(ConfigurationConstant.ColorMode.COLOR_MODE_DARK);
    // 点通知、实况窗启动的：带着要打开的会话，Core 启动时取走（Core.startCore），连上那台电脑后打开。
    // 点会话分享链接（p2pcli://share?...）启动的也走这里，链接在 want.uri 里
    // 这里不直接引 Core：它在页面加载时才建（字段里有界面的东西）
    AppStorage.setOrCreate<Want>('launchWant', want);
  }

  /** App 已经开着时点了通知、实况窗、会话分享链接 */
  onNewWant(want: Want, launchParam: AbilityConstant.LaunchParam): void {
    this.context.eventHub.emit('p2pcli.open', want);
  }

  onForeground(): void {
    this.context.eventHub.emit('p2pcli.foreground', true);
  }

  onBackground(): void {
    this.context.eventHub.emit('p2pcli.foreground', false);
  }

  onWindowStageCreate(windowStage: window.WindowStage): void {
    AppStorage.setOrCreate('context', this.context);
    windowStage.loadContent('pages/Index', (err) => {
      if (err.code) {
        hilog.error(DOMAIN, 'p2pcli', 'Failed to load the content: %{public}s', JSON.stringify(err));
        return;
      }
      // 键盘弹出时页面跟着缩小：终端变矮，按键条停在键盘上方
      windowStage.getMainWindowSync().getUIContext().setKeyboardAvoidMode(KeyboardAvoidMode.RESIZE);
    });
  }
}
