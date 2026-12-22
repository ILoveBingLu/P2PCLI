import { Core, TermModel } from '../common/Core';
import { Hero } from '../common/Hero';
import { I18n, t } from '../common/I18n';
import { AgentView, DeviceView, SessionView } from '../common/Model';
import { sessionTitles, shareText } from '../common/Format';
import { AgentStateLabel, sectionHeader, SessionTile } from '../common/Widgets';
import { SessionRow } from './DevicePage';
import { ShareSheet } from './ShareSheet';
import { sheetBackground } from '../common/Glass';

interface DeviceSessionGroup {
  device: DeviceView;
  connected: boolean;
  sessions: SessionView[];
  titles: Map<string, string>;
}

interface SessionTarget {
  endpointId: string;
  session: SessionView;
  title: string;
}

function sessionPriority(s: SessionView): number {
  const a = s.agent;
  if (a === null) {
    return 4;
  }
  if (a.state === 'waiting') {
    return 0;
  }
  if (a.stalled) {
    return 1;
  }
  if (a.state === 'working') {
    return 2;
  }
  return 3;
}

/** 跨设备会话总览页：正在使用的终端 + 各设备上的后台会话 */
@ComponentV2
export struct SessionsTab {
  @Local core: Core = Core.shared;
  @Local i18n: I18n = I18n.shared;
  @Local target: SessionTarget | null = null;
  /** actions | rename | share | end */
  @Local sheet: string = '';
  @Local showSheet: boolean = false;
  @Local remarkDraft: string = '';
  private timer: number = -1;

  aboutToAppear(): void {
    this.core.refreshAllSessions();
    this.timer = setInterval(() => {
      this.core.refreshAllSessions();
    }, 3000);
  }

  aboutToDisappear(): void {
    clearInterval(this.timer);
    this.timer = -1;
  }

  groups(): DeviceSessionGroup[] {
    const devices = this.core.overview?.devices ?? [];
    const seenDevices = new Set<string>();
    const result: DeviceSessionGroup[] = [];
    for (let i = 0; i < devices.length; i++) {
      const d = devices[i];
      if (seenDevices.has(d.endpoint_id)) {
        continue;
      }
      seenDevices.add(d.endpoint_id);
      const connected = this.core.conns.has(d.endpoint_id);
      const raw = this.core.sessions.get(d.endpoint_id)?.list ?? d.sessions;
      const seenSessions = new Set<string>();
      const sorted = raw.slice().sort((a: SessionView, b: SessionView) => {
        const pa = sessionPriority(a);
        const pb = sessionPriority(b);
        if (pa !== pb) {
          return pa - pb;
        }
        return b.created_at - a.created_at;
      }).filter((s: SessionView) => {
        if (seenSessions.has(s.id)) {
          return false;
        }
        seenSessions.add(s.id);
        return true;
      });
      if (sorted.length > 0) {
        result.push({
          device: d,
          connected: connected,
          sessions: sorted,
          titles: sessionTitles(raw)
        });
      }
    }
    return result.sort((a: DeviceSessionGroup, b: DeviceSessionGroup) => {
      const aw = a.sessions.some((s: SessionView) => s.agent !== null && (s.agent.state === 'waiting' || s.agent.stalled));
      const bw = b.sessions.some((s: SessionView) => s.agent !== null && (s.agent.state === 'waiting' || s.agent.stalled));
      if (aw !== bw) {
        return aw ? -1 : 1;
      }
      if (a.connected !== b.connected) {
        return a.connected ? -1 : 1;
      }
      return 0;
    });
  }

  openSheet(kind: string, target: SessionTarget): void {
    this.sheet = kind;
    this.target = target;
    if (kind === 'rename') {
      this.remarkDraft = target.session.remark ?? '';
    }
    this.showSheet = true;
  }

  sheetTitle(): string {
    if (this.sheet === 'rename') {
      return t('会话备注');
    }
    if (this.sheet === 'end') {
      return t('结束会话');
    }
    if (this.sheet === 'share') {
      return t('分享「{{label}}」', ['label', this.target?.title ?? t('会话')]);
    }
    return this.target?.title ?? t('会话');
  }

  /** 面板对着的会话能不能分享 */
  canShare(): boolean {
    const item = this.target;
    return item !== null && this.core.canShare(item.endpointId, item.session);
  }

  /** 面板对着的会话能不能结束：别人分享来的不行 */
  canEnd(): boolean {
    const item = this.target;
    return item !== null && this.core.canEnd(item.endpointId, item.session);
  }

  build() {
    List() {
      if (this.core.terms.length === 0 && this.groups().length === 0) {
        ListItem() {
          Column({ space: 12 }) {
            Image($r('app.media.lucide_square_terminal_muted')).width(44).height(44)
            Text(t('还没有活跃会话')).fontSize(20).fontWeight(FontWeight.Bold).fontColor(Hero.foreground)
            Text(t('在设备页打开电脑新建终端或启动 AI，所有设备的会话都会汇总在这里。'))
              .fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
            Button(t('前往设备'))
              .width('100%').height(46).backgroundColor(Hero.accent).margin({ top: 8 })
              .onClick(() => this.core.selectTab('devices'))
          }
          .width('100%').padding({ top: 72, left: 16, right: 16 }).constraintSize({ maxWidth: 420 })
        }
      } else {
        if (this.core.terms.length > 0) {
          ListItem() {
            sectionHeader(t('正在使用'))
          }
          ListItemGroup() {
            ForEach(this.core.terms, (term: TermModel) => {
              ListItem() {
                TermRow({ term: term })
              }
              .onClick(() => this.core.openTerminal(term.endpointId, term.sessionId, false))
              .swipeAction({ end: this.closeTermButton(term) })
            }, (term: TermModel) => `${term.key}`)
          }
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 66, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)
        }

        ForEach(this.groups(), (group: DeviceSessionGroup) => {
          ListItem() {
            Row({ space: 6 }) {
              Circle().width(7).height(7).fill(group.connected ? Hero.success : '#669F9FA9')
              Text(group.device.remark ?? group.device.name)
                .fontSize(13).fontColor(Hero.muted).fontWeight(FontWeight.Medium).maxLines(1).layoutWeight(1)
              if (this.core.connecting === group.device.endpoint_id) {
                LoadingProgress().width(14).height(14).color(Hero.accent)
              }
              Text(t('管理'))
                .fontSize(13).fontColor(Hero.accent).fontWeight(FontWeight.Medium)
                .padding({ left: 6, right: 4, top: 2, bottom: 2 })
                .onClick(() => {
                  if (this.core.connecting === null) {
                    this.core.openDevice(group.device);
                  }
                })
            }
            .width('100%').padding({ left: 4, right: 4, top: 18, bottom: 8 })
          }
          ListItemGroup() {
            ForEach(group.sessions, (s: SessionView) => {
              ListItem() {
                SessionRow({
                  session: s,
                  title: group.titles.get(s.id) ?? t('会话'),
                  open: this.core.terms.some((x: TermModel) => x.endpointId === group.device.endpoint_id && x.sessionId === s.id && x.state !== 'closed')
                })
              }
              .onClick(() => this.core.openSessionFromOverview(group.device.endpoint_id, s.id))
              .gesture(LongPressGesture().onAction(() => {
                if (group.connected) {
                  this.openSheet('actions', {
                    endpointId: group.device.endpoint_id,
                    session: s,
                    title: group.titles.get(s.id) ?? t('会话')
                  });
                }
              }))
              .swipeAction(group.connected ? {
                end: this.sessionSwipeButtons(group.device.endpoint_id, s, group.titles.get(s.id) ?? t('会话'))
              } : {})
            }, (s: SessionView) => group.device.endpoint_id + ':' + s.id + (s.agent?.state ?? '') + '|' + (s.remark ?? '')
              + '|' + (shareText(s) ?? ''))
          }
          .divider({ strokeWidth: 0.5, color: '#28282C', startMargin: 66, endMargin: 12 })
          .backgroundColor(Hero.surface).borderRadius(16).clip(true)
        }, (group: DeviceSessionGroup) => group.device.endpoint_id)
      }
    }
    .width('100%')
    .height('100%')
    .padding({ left: 16, right: 16 })
    .scrollBar(BarState.Off)
    .edgeEffect(EdgeEffect.Spring)
    .expandSafeArea([SafeAreaType.SYSTEM], [SafeAreaEdge.BOTTOM])
    .contentEndOffset(104)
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

  @Builder
  closeTermButton(term: TermModel) {
    Row() {
      Image($r('app.media.lucide_x')).width(20).height(20)
    }
    .width(72).height('100%').justifyContent(FlexAlign.Center).backgroundColor(Hero.danger)
    .accessibilityText(t('关闭终端'))
    .onClick(() => this.core.closeTerminal(term.key))
  }

  @Builder
  sessionSwipeButtons(endpointId: string, session: SessionView, title: string) {
    Row() {
      Row() {
        Image($r('app.media.lucide_pencil')).width(20).height(20)
      }
      .width(72).height('100%').justifyContent(FlexAlign.Center).backgroundColor(Hero.tile)
      .accessibilityText(t('重命名'))
      .onClick(() => this.openSheet('rename', { endpointId: endpointId, session: session, title: title }))
      // 别人分享来的不能结束
      if (this.core.canEnd(endpointId, session)) {
        Row() {
          Image($r('app.media.lucide_trash')).width(20).height(20)
        }
        .width(72).height('100%').justifyContent(FlexAlign.Center).backgroundColor(Hero.danger)
        .accessibilityText(t('结束会话'))
        .onClick(() => this.openSheet('end', { endpointId: endpointId, session: session, title: title }))
      }
    }
  }

  @Builder
  sheetContent() {
    if (this.sheet === 'actions' && this.target !== null) {
      Column({ space: 10 }) {
        Button(t('打开')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
          const item = this.target;
          this.showSheet = false;
          if (item !== null) {
            this.core.openSessionFromOverview(item.endpointId, item.session.id);
          }
        })
        Button(t('重命名')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
          if (this.target !== null) {
            this.remarkDraft = this.target.session.remark ?? '';
            this.sheet = 'rename';
          }
        })
        if (this.canShare()) {
          Button(t('分享')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
            this.sheet = 'share';
          })
        }
        if (this.canEnd()) {
          Button(t('结束会话')).width('100%').height(46).backgroundColor(Hero.danger).onClick(() => {
            this.sheet = 'end';
          })
        }
      }.padding({ left: 20, right: 20, bottom: 24 })
    } else if (this.sheet === 'share' && this.target !== null) {
      ShareSheet({ endpointId: this.target.endpointId, sessionId: this.target.session.id })
    } else if (this.sheet === 'rename' && this.target !== null) {
      Column({ space: 14 }) {
        TextInput({ placeholder: t('起个好认的名字，空着就是去掉'), text: this.remarkDraft })
          .height(48).backgroundColor(Hero.tile).borderRadius(12).fontColor(Hero.foreground)
          .onChange((v: string) => {
            this.remarkDraft = v;
          })
        Row({ space: 10 }) {
          Button(t('取消')).layoutWeight(1).height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
            this.showSheet = false;
          })
          Button(t('保存')).layoutWeight(1).height(46).backgroundColor(Hero.accent).onClick(() => {
            const item = this.target;
            this.showSheet = false;
            if (item !== null) {
              this.core.setSessionRemark(item.endpointId, item.session.id, this.remarkDraft);
            }
          })
        }.width('100%')
      }.padding({ left: 20, right: 20, bottom: 24 })
    } else if (this.sheet === 'end' && this.target !== null) {
      Column({ space: 12 }) {
        Text(t('结束后里面运行的程序会被关掉，没保存的内容会丢失。'))
          .fontSize(14).fontColor(Hero.muted).textAlign(TextAlign.Center)
        Button(t('结束会话')).width('100%').height(46).backgroundColor(Hero.danger).onClick(() => {
          const item = this.target;
          this.showSheet = false;
          if (item !== null) {
            this.core.endSession(item.endpointId, item.session.id);
          }
        })
        Button(t('取消')).width('100%').height(46).backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => {
          this.showSheet = false;
        })
      }.padding({ left: 20, right: 20, bottom: 24 })
    }
  }
}

/** 开着的一个终端 */
@ComponentV2
export struct TermRow {
  @Param @Require term: TermModel;
  @Local core: Core = Core.shared;

  build() {
    Row({ space: 12 }) {
      SessionTile({ agent: this.agent(), dimmed: this.term.state === 'closed' })
      Column({ space: 3 }) {
        Text(this.title()).fontSize(16).fontWeight(FontWeight.Medium).fontColor(Hero.foreground).maxLines(1)
        Row({ space: 8 }) {
          Text(this.core.deviceName(this.term.endpointId) + (this.term.state === 'closed' ? ' · ' + t('已断开') : ''))
            .fontSize(13).fontColor(Hero.muted).maxLines(1)
          AgentStateLabel({ agent: this.agent() })
        }
      }.alignItems(HorizontalAlign.Start).layoutWeight(1)
    }
    .width('100%').padding({ left: 12, right: 12, top: 10, bottom: 10 })
  }

  list(): SessionView[] {
    return this.core.sessions.get(this.term.endpointId)?.list ?? [];
  }

  agent(): AgentView | null {
    if (this.term.state !== 'open') {
      return null;
    }
    const s = this.list().find((x: SessionView) => x.id === this.term.sessionId);
    return s?.agent ?? null;
  }

  title(): string {
    const sid = this.term.sessionId;
    return sid !== null ? (sessionTitles(this.list()).get(sid) ?? t('新终端')) : t('新终端');
  }
}
