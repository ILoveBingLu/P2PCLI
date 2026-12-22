import { webview } from '@kit.ArkWeb';
import { pasteboard } from '@kit.BasicServicesKit';
import { picker } from '@kit.CoreFileKit';
import { photoAccessHelper } from '@kit.MediaLibraryKit';
import { Core, TermCommand, TermModel } from '../common/Core';
import { agentIcon, Hero } from '../common/Hero';
import { t } from '../common/I18n';
import { AgentView, ApprovalChoice, SessionView } from '../common/Model';
import { pathText, sessionTitles } from '../common/Format';
import { AgentStateLabel, SessionTile } from '../common/Widgets';
import { AgentBar, AgentSettings, DirPicker } from './AgentBar';
import { ShareSheet } from './ShareSheet';
import { barGlass, GlassButton, sheetBackground } from '../common/Glass';

/** 网页（终端）发回来的消息 */
interface WebMsg {
  t: string;
  d?: string;
  cols?: number;
  rows?: number;
}

/** 按键条上的一个键 */
class KeyItem {
  label: string;
  icon: Resource | null;
  action: () => void;

  constructor(label: string, icon: Resource | null, action: () => void) {
    this.label = label;
    this.icon = icon;
    this.action = action;
  }
}

/** 一个远程终端：上面是终端（ArkWeb 里的 xterm.js），下面是 AI 的确认选项、输入栏（带上传和切模型的小按钮）、按键条 */
@ComponentV2
export struct TerminalPage {
  @Param @Require termKey: number;
  @Local core: Core = Core.shared;
  @Local composing: boolean = false;
  @Local showKeys: boolean = false;
  @Local showSwitch: boolean = false;
  @Local showDir: boolean = false;
  @Local showShare: boolean = false;
  private controller: webview.WebviewController = new webview.WebviewController();
  private ports: webview.WebMessagePort[] = [];
  /** 跑起 AI 时自动打开过一次输入栏：切模型、思考强度、权限都在输入栏里 */
  private autoComposed: boolean = false;

  aboutToAppear(): void {
    const term = this.term();
    if (term !== undefined) {
      // 之后 AI 状态由 Core 在前台时隔几秒刷新（Core.setForeground）
      this.core.loadSessions(term.endpointId);
    }
  }

  @Monitor('core.sessions')
  onSessions(): void {
    if (!this.autoComposed && (this.agent()?.controls.length ?? 0) > 0) {
      this.autoComposed = true;
      this.composing = true;
    }
  }

  aboutToDisappear(): void {
    this.term()?.detachView();
    this.ports.forEach((p: webview.WebMessagePort) => p.close());
  }

  term(): TermModel | undefined {
    return this.core.term(this.termKey);
  }

  session(): SessionView | null {
    const term = this.term();
    return term !== undefined ? (this.sessions().find((s: SessionView) => s.id === term.sessionId) ?? null) : null;
  }

  sessions(): SessionView[] {
    const term = this.term();
    return term !== undefined ? (this.core.sessions.get(term.endpointId)?.list ?? []) : [];
  }

  agent(): AgentView | null {
    const term = this.term();
    if (term === undefined || term.state !== 'open') {
      return null;
    }
    return this.sessions().find((s: SessionView) => s.id === term.sessionId)?.agent ?? null;
  }

  title(): string {
    const sid = this.term()?.sessionId ?? null;
    return sid !== null ? (sessionTitles(this.sessions()).get(sid) ?? t('新终端')) : t('新终端');
  }

  /** 只能用别人分享来的会话：新建终端、上传文件、启动 AI、选目录都收起来 */
  limited(): boolean {
    const term = this.term();
    return term !== undefined && this.core.limited(term.endpointId);
  }

  /** 这个会话能不能分享给别的设备 */
  canShare(): boolean {
    const term = this.term();
    const s = this.session();
    return term !== undefined && term.state === 'open' && s !== null && this.core.canShare(term.endpointId, s);
  }

  /** 标题前和列表里一样：跑着 AI 显示它的图标，普通终端显示终端图标 */
  @Builder
  titleBar() {
    Row({ space: 8 }) {
      Image(this.titleIcon()).width(18).height(18)
      Text(this.title()).fontSize(20).fontWeight(FontWeight.Bold).fontColor(Hero.foreground)
        .maxLines(1).textOverflow({ overflow: TextOverflow.Ellipsis }).layoutWeight(1)
    }
    .height('100%')
  }

  titleIcon(): Resource {
    const sid = this.term()?.sessionId ?? null;
    const agent = sid !== null ? (this.sessions().find((s: SessionView) => s.id === sid)?.agent ?? null) : null;
    return agent !== null ? agentIcon(agent.kind) : $r('app.media.lucide_square_terminal');
  }

  subtitle(): string {
    const term = this.term();
    if (term === undefined) {
      return '';
    }
    const name = this.core.deviceName(term.endpointId);
    if (term.state !== 'open') {
      return name + ' · ' + t('已断开');
    }
    const conn = this.core.conns.get(term.endpointId);
    return conn !== undefined ? `${name} · ${pathText(conn.path)}` : name;
  }

  /** 网页加载完：建消息端口，一头交给网页，一头留着收发 */
  connectWeb(): void {
    const term = this.term();
    if (term === undefined) {
      return;
    }
    this.ports = this.controller.createWebMessagePorts();
    this.ports[0].onMessageEvent((m: webview.WebMessage) => this.onWeb(m as string));
    this.controller.postMessage('init', [this.ports[1]], '*');
    term.attach(this.ports[0]);
  }

  onWeb(text: string): void {
    const term = this.term();
    if (term === undefined) {
      return;
    }
    const msg = JSON.parse(text) as WebMsg;
    if (msg.t === 'in' && msg.d !== undefined) {
      term.input(msg.d);
    } else if (msg.t === 'size' && msg.cols !== undefined && msg.rows !== undefined) {
      term.onSize(msg.cols, msg.rows);
    } else if (msg.t === 'copy') {
      if (msg.d !== undefined && msg.d.length > 0) {
        this.core.copyText(msg.d);
        this.core.notify(t('已复制'));
      } else {
        this.core.notify(t('要复制先长按终端里的文字，再拖动选择范围。'));
      }
    }
  }

  send(): void {
    const term = this.term();
    if (term === undefined || term.draft.length === 0) {
      return;
    }
    term.pasteAndEnter(term.draft);
    term.draft = '';
    const agent = this.agent();
    if (agent !== null) {
      // 发给 AI 的：开实况窗，切到后台也能看到它干完没有
      this.core.agentPrompted(term, agent);
    }
  }

  /** “+”→ 照片：系统相册选（不用申请读相册的权限） */
  pickPhotos(): void {
    const options = new photoAccessHelper.PhotoSelectOptions();
    options.MIMEType = photoAccessHelper.PhotoViewMIMETypes.IMAGE_VIDEO_TYPE;
    options.maxSelectNumber = 20;
    new photoAccessHelper.PhotoViewPicker().select(options).then((r: photoAccessHelper.PhotoSelectResult) => {
      this.upload(r.photoUris);
    }).catch(() => {
    });
  }

  /** “+”→ 文件：系统文件选择器 */
  pickFiles(): void {
    const ctx = this.core.ctx;
    if (ctx === undefined) {
      return;
    }
    const options = new picker.DocumentSelectOptions();
    options.maxSelectNumber = 20;
    new picker.DocumentViewPicker(ctx).select(options).then((uris: string[]) => {
      this.upload(uris);
    }).catch(() => {
    });
  }

  upload(uris: string[]): void {
    const term = this.term();
    if (term !== undefined && uris.length > 0) {
      this.core.uploadToTerminal(term, uris);
    }
  }

  keys(term: TermModel): KeyItem[] {
    return [
      new KeyItem(t('输入栏'), $r(this.composing ? 'app.media.lucide_keyboard_accent' : 'app.media.lucide_keyboard'), () => {
        this.composing = !this.composing;
      }),
      new KeyItem('Esc', null, () => term.send('\u001b')),
      new KeyItem('Tab', null, () => term.send('\t')),
      new KeyItem('Ctrl', null, () => {
        term.ctrl = !term.ctrl;
      }),
      new KeyItem('↑', $r('app.media.lucide_arrow_up'), () => term.command({ cmd: 'arrow', dir: 'A' } as TermCommand)),
      new KeyItem('↓', $r('app.media.lucide_arrow_down'), () => term.command({ cmd: 'arrow', dir: 'B' } as TermCommand)),
      new KeyItem('←', $r('app.media.lucide_arrow_left'), () => term.command({ cmd: 'arrow', dir: 'D' } as TermCommand)),
      new KeyItem('→', $r('app.media.lucide_arrow_right'), () => term.command({ cmd: 'arrow', dir: 'C' } as TermCommand)),
      // 回车单独一个键：AI 问选项、终端里确认都要按，不用先打开输入栏
      new KeyItem(t('回车'), $r('app.media.lucide_corner_down_left'), () => term.send('\r'))
    ];
  }

  build() {
    NavDestination() {
      if (this.term() !== undefined) {
        // 外面多一层只为挂分享面板：一个组件只能挂一个 bindSheet
        Stack() {
        Column() {
          Stack() {
            Web({ src: $rawfile('terminal/index.html'), controller: this.controller })
              .javaScriptAccess(true)
              .domStorageAccess(false)
              .fileAccess(false)
              .backgroundColor(Hero.terminal)
              .overScrollMode(OverScrollMode.NEVER)
              .onPageEnd(() => this.connectWeb())
            if (this.term()?.state === 'opening') {
              Row({ space: 10 }) {
                LoadingProgress().width(20).height(20).color(Hero.muted)
                Text(t('正在打开终端…')).fontSize(14).fontColor(Hero.muted)
              }
            } else if (this.term()?.state === 'closed' && this.core.reconnecting.has(this.term()?.endpointId ?? '')) {
              Row({ space: 10 }) {
                LoadingProgress().width(20).height(20).color(Hero.muted)
                Text(t('正在重新连接…')).fontSize(14).fontColor(Hero.muted)
              }
            } else if (this.term()?.state === 'closed') {
              this.closedCard()
            }
          }
          .layoutWeight(1)
          .width('100%')
          .backgroundColor(Hero.terminal)
          // 三个面板各挂一个组件：同一个组件挂两个 bindSheet，后挂的会把前一个顶掉
          .bindSheet(this.showDir!!, this.dirSheet(), {
            height: SheetSize.LARGE,
            backgroundColor: sheetBackground(),
            title: { title: t('选择工作目录') }
          })

          this.approvalPanel()
          if (this.composing && this.term()?.state === 'open') {
            this.composeBar()
          }
          if (this.term()?.state === 'open') {
            if (!this.limited()) {
              AgentBar({ term: this.term() as TermModel, session: this.session(), onPickDir: () => {
                this.showDir = true;
              } })
            }
            this.keyBar()
          }
        }
        .width('100%')
        .height('100%')
        // 两个面板挂在不同的组件上：同一个组件挂两个 bindSheet，后挂的会把前一个顶掉
        .bindSheet(this.showKeys, this.keysPanel(), {
          height: SheetSize.FIT_CONTENT,
          backgroundColor: sheetBackground(),
          title: { title: t('更多按键') },
          onDisappear: () => {
            this.showKeys = false;
          }
        })
        }
        .width('100%')
        .height('100%')
        .bindSheet(this.showShare!!, this.shareSheet(), {
          height: SheetSize.FIT_CONTENT,
          backgroundColor: sheetBackground(),
          title: { title: t('分享「{{label}}」', ['label', this.title()]) }
        })
      }
    }
    .title(this.titleBar(), { systemMaterial: barGlass() })
    // 终端的底色延伸到状态栏、手势条下面，标题和按键条仍然在安全区里
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.TOP, SafeAreaEdge.BOTTOM])
    .menus(this.menuItems())
    .backgroundColor(Hero.terminal)
    .bindSheet(this.showSwitch, this.switchPanel(), {
      height: SheetSize.MEDIUM,
      backgroundColor: sheetBackground(),
      title: { title: t('开着的终端'), subtitle: this.subtitle() },
      onDisappear: () => {
        this.showSwitch = false;
      }
    })
  }

  /** 标题栏上的按钮；窄屏放不下的系统收进“更多”里 */
  menuItems(): NavigationMenuItem[] {
    const list: NavigationMenuItem[] = [];
    list.push({ value: t('开着的终端'), icon: $r('app.media.menu_square_terminal'), action: () => {
      this.showSwitch = true;
    } });
    if (!this.limited()) {
      list.push({ value: t('新建终端'), icon: $r('app.media.menu_plus'), action: () => {
        const term = this.term();
        if (term !== undefined) {
          this.core.openTerminal(term.endpointId, null, true);
        }
      } });
    }
    if (this.canShare()) {
      list.push({ value: t('分享'), icon: $r('app.media.menu_share_2'), action: () => {
        this.showShare = true;
      } });
    }
    list.push({ value: t('关闭这个终端'), icon: $r('app.media.menu_x'), action: () => {
      this.core.closeTerminal(this.termKey);
    } });
    return list;
  }

  @Builder
  shareSheet() {
    if (this.session() !== null) {
      ShareSheet({ endpointId: this.term()?.endpointId ?? '', sessionId: this.session()?.id ?? '' })
    }
  }

  @Builder
  dirSheet() {
    if (this.term() !== undefined) {
      DirPicker({ term: this.term() as TermModel, session: this.session(), onDone: () => {
        this.showDir = false;
      } })
    }
  }

  /** 断开是因为对方取消了分享 */
  private unshared(): boolean {
    return (this.term()?.note ?? '').includes(t('对方取消了会话分享'));
  }

  @Builder
  closedCard() {
    Column({ space: 10 }) {
      Text(this.term()?.exited ? t('这个终端已经结束') : t('连接已断开')).fontSize(18).fontWeight(FontWeight.Medium)
        .fontColor(Hero.foreground)
      if (this.term()?.note) {
        Text(this.term()?.note ?? '').fontSize(14).fontColor(Hero.foreground).textAlign(TextAlign.Center)
      }
      // 对方取消了分享：再连也连不上，不给“重新连接”
      if (!this.unshared()) {
        Text(t('会话还在对方电脑上运行的话，重新连上就能接着用。')).fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
      }
      // 别人分享来的会话结束了就没了，不能在对方电脑上新开
      if (!this.unshared() && (!this.term()?.exited || !this.limited())) {
        Button(this.term()?.exited ? t('新建终端') : t('重新连接')).width('100%').height(46).backgroundColor(Hero.accent)
          .onClick(() => {
            const term = this.term();
            if (term !== undefined) {
              this.core.reopen(term);
            }
          })
      }
      Button(t('关闭')).width('100%').height(42).backgroundColor(Color.Transparent).fontColor(Hero.accent)
        .onClick(() => this.core.closeTerminal(this.termKey))
    }
    .padding(20).width('86%').constraintSize({ maxWidth: 340 }).borderRadius(22).backgroundColor(Hero.surface)
  }

  /** AI 等你确认：选项直接点，不用到终端里按方向键 */
  @Builder
  approvalPanel() {
    if (this.agent() !== null && this.agent()?.state === 'waiting' && this.agent()?.approval) {
      Column({ space: 6 }) {
        Text(t('{{name}} · 等待确认', ['name', this.agent()?.name ?? ''])).fontSize(12).fontColor(Hero.muted)
        Text(this.agent()?.approval?.context ?? '').fontSize(13).fontColor(Hero.foreground)
        ForEach(this.agent()?.approval?.options ?? [], (opt: ApprovalChoice) => {
          Row({ space: 9 }) {
            Text(`${opt.id + 1}`).fontSize(12).fontColor(Hero.foreground).width(22).height(22).textAlign(TextAlign.Center)
              .borderRadius(7).backgroundColor(Hero.surfaceSecondary)
            Text(opt.label).fontSize(14).fontColor(Hero.foreground).layoutWeight(1)
            Image($r('app.media.lucide_square_arrow_out_up_right_muted')).width(15).height(15)
          }
          .width('100%').constraintSize({ minHeight: 46 }).padding(8)
          .onClick(() => {
            const term = this.term();
            const approval = this.agent()?.approval;
            if (term !== undefined && approval) {
              this.core.chooseOption(term, approval.id, opt.id);
            }
          })
        }, (opt: ApprovalChoice) => `${opt.id}`)
      }
      .alignItems(HorizontalAlign.Start).padding(10).margin({ left: 8, right: 8, top: 8 }).borderRadius(16)
      .backgroundColor(Hero.surface)
    }
  }

  /**
   * 输入栏，打一行字时整个就一行：左边“+”（传照片、文件到对方电脑，传完路径填进来），中间圆角框里打字，
   * 跑着能切的 AI 时框里右下角一个小按钮（模型、思考强度、权限合在一起），右边发送键
   */
  @Builder
  composeBar() {
    Row({ space: 8 }) {
      if (!this.limited()) {
        this.uploadButton()
      }
      // 文字和小按钮并排，字不会跑到按钮底下；字多了框变高，按钮留在右下角
      Row() {
        TextArea({ placeholder: this.agent() !== null ? t('发给 {{name}}', ['name', this.agent()?.name ?? ''])
          : t('输入命令，发送后自动回车'), text: this.term()?.draft ?? '' })
          .layoutWeight(1).constraintSize({ minHeight: 44, maxHeight: 120 }).backgroundColor(Color.Transparent)
          .padding({ left: 14, right: (this.agent()?.controls.length ?? 0) > 0 ? 6 : 14, top: 11, bottom: 11 })
          .fontColor(Hero.foreground)
          .onChange((v: string) => {
            const term = this.term();
            if (term !== undefined) {
              term.draft = v;
            }
          })
        if ((this.agent()?.controls.length ?? 0) > 0) {
          AgentSettings({ term: this.term() as TermModel, agent: this.agent() as AgentView })
            .margin({ right: 7, bottom: 7 })
        }
      }
      .layoutWeight(1).alignItems(VerticalAlign.Bottom).constraintSize({ minHeight: 44 })
      .backgroundColor(Hero.surface).borderRadius(22)
      Button() {
        Image($r('app.media.lucide_send_horizontal')).width(20).height(20)
      }
      .width(44).height(44).backgroundColor((this.term()?.draft.length ?? 0) > 0 ? Hero.accent : Hero.tile)
      .enabled((this.term()?.draft.length ?? 0) > 0)
      .accessibilityText(t('发送'))
      .onClick(() => this.send())
    }
    .alignItems(VerticalAlign.Bottom).padding({ left: 8, right: 8, top: 8 })
  }

  /** 输入栏左边的“+”：和一行字的输入框一样高，选照片还是文件；正在传时转圈 */
  @Builder
  uploadButton() {
    Button({ type: ButtonType.Circle, stateEffect: true }) {
      if ((this.term()?.uploading ?? null) !== null) {
        LoadingProgress().width(20).height(20).color(Hero.accent)
      } else {
        Image($r('app.media.lucide_plus')).width(20).height(20)
      }
    }
    .width(44).height(44)
    .enabled(this.term() !== undefined && (this.term()?.uploading ?? null) === null)
    .accessibilityText((this.term()?.uploading ?? null) !== null ? t('正在上传…') : t('上传文件'))
    .bindMenu([
      { value: t('照片'), action: () => this.pickPhotos() },
      { value: t('文件'), action: () => this.pickFiles() }
    ])
    .attributeModifier(new GlassButton())
  }

  /** 终端下面一排最常用的键，一屏放得下，不用左右滑；不常用的在“⋯”里 */
  @Builder
  keyBar() {
    Row({ space: 4 }) {
      ForEach(this.keys(this.term() as TermModel), (k: KeyItem) => {
        this.keyButton(k.label, k.icon, k.label === 'Ctrl' && (this.term()?.ctrl ?? false), k.action)
      }, (k: KeyItem) => k.label)
      // 粘贴用系统的粘贴控件：读剪贴板不用申请权限
      Stack() {
        PasteButton({ icon: PasteIconStyle.LINES, buttonType: ButtonType.Normal })
          .iconColor(Hero.foreground).iconSize(18).backgroundColor(Hero.tile).borderRadius(10)
          .width('100%').height(40).padding(0)
          .onClick((event: ClickEvent, result: PasteButtonOnClickResult) => {
            if (result === PasteButtonOnClickResult.SUCCESS) {
              const data = pasteboard.getSystemPasteboard().getDataSync();
              const text = data.getPrimaryText();
              if (text) {
                this.term()?.command({ cmd: 'paste', text: text } as TermCommand);
              }
            }
          })
      }
      .layoutWeight(1).height(40)
      this.keyButton(t('更多按键'), $r('app.media.lucide_ellipsis'), false, () => {
        this.showKeys = true;
      })
    }
    .width('100%').padding({ left: 6, right: 6, top: 8, bottom: 8 })
  }

  @Builder
  keyButton(label: string, icon: Resource | null, active: boolean, action: () => void) {
    // 系统按钮承载沉浸光感材质（common/Glass.ets）；按下的 Ctrl、Alt 叠一层蓝
    Button({ type: ButtonType.Normal, stateEffect: true }) {
      if (icon !== null) {
        Image(icon).width(18).height(18)
      } else {
        // 一排键多了窄屏放不下：字跟着按钮宽度缩小，不截断
        Text(label).maxFontSize(13).minFontSize(9).fontWeight(FontWeight.Medium).fontFamily('monospace').maxLines(1)
          .fontColor(active ? Hero.accent : Hero.foreground)
      }
    }
    .layoutWeight(1).height(40).borderRadius(10).padding(0)
    .accessibilityText(label)
    .onClick(action)
    .attributeModifier(new GlassButton(active ? '#380485F7' : Hero.tile, active ? '#590485F7' : undefined))
  }

  /** “⋯”里不常用的键：按一下就发，面板跟着关上，回到终端 */
  @Builder
  keysPanel() {
    Column({ space: 8 }) {
      Grid() {
        ForEach([['⇧Tab', '\u001b[Z'], ['^C', '\u0003'], ['^D', '\u0004'], ['^Z', '\u001a'], ['^L', '\u000c'],
          ['^R', '\u0012'], ['|', '|'], ['~', '~'], ['/', '/'], ['-', '-']], (k: string[]) => {
          GridItem() {
            this.keyButton(k[0], null, false, () => {
              this.showKeys = false;
              this.term()?.send(k[1]);
            })
          }
        }, (k: string[]) => k[0])
      }
      .columnsTemplate('1fr 1fr 1fr 1fr 1fr').rowsGap(8).columnsGap(8).height(88)
      Row({ space: 8 }) {
        this.keyButton('Alt', null, this.term()?.alt ?? false, () => {
          const term = this.term();
          if (term !== undefined) {
            term.alt = !term.alt;
          }
          this.showKeys = false;
        })
        // 终端里的撤销：bash、zsh、Claude Code 的输入框都是 Ctrl+_
        this.keyButton(t('撤销'), null, false, () => {
          this.showKeys = false;
          this.term()?.send('\u001f');
        })
        this.keyButton(t('复制'), null, false, () => {
          this.showKeys = false;
          this.term()?.command({ cmd: 'copy' } as TermCommand);
        })
      }
    }
    .padding({ left: 16, right: 16, bottom: 24 })
  }

  @Builder
  switchPanel() {
    List() {
      ForEach(this.core.terms, (other: TermModel) => {
        ListItem() {
          Row({ space: 12 }) {
            SessionTile({ agent: null, dimmed: other.state === 'closed' })
            Column({ space: 3 }) {
              Text(other.sessionId !== null ? (sessionTitles(this.core.sessions.get(other.endpointId)?.list ?? []).get(other.sessionId) ?? t('新终端'))
                : t('新终端')).fontSize(16).fontColor(Hero.foreground)
              Text(this.core.deviceName(other.endpointId) + (other.state === 'closed' ? ' · ' + t('已断开') : ''))
                .fontSize(13).fontColor(Hero.muted)
            }.alignItems(HorizontalAlign.Start).layoutWeight(1)
            if (other.key === this.termKey) {
              Image($r('app.media.lucide_check_accent')).width(16).height(16)
            }
            Image($r('app.media.lucide_x_muted')).width(20).height(20).accessibilityText(t('关闭'))
              .onClick(() => {
                if (this.core.terms.length === 1) {
                  this.showSwitch = false;
                }
                this.core.closeTerminal(other.key);
              })
          }.width('100%').padding(10)
        }
        .onClick(() => {
          this.showSwitch = false;
          this.core.openTerminal(other.endpointId, other.sessionId, false);
        })
      }, (other: TermModel) => `${other.key}`)
    }
    .padding({ left: 12, right: 12 })
  }
}
