import { Core } from '../common/Core';
import { Hero } from '../common/Hero';
import { t, tr } from '../common/I18n';
import { NetCheck, parseError } from '../common/Model';
import { NetWatcher } from '../common/NetWatcher';
import { sectionHeader } from '../common/Widgets';

function ratingTitle(r: string): string {
  switch (r) {
    case 'good':
      return t('直连条件优秀');
    case 'fair':
      return t('一般能直连');
    case 'poor':
      return t('较难直连');
    default:
      return t('没测出来');
  }
}

function ratingOk(r: string): boolean {
  return r === 'good' || r === 'fair';
}

function natName(n: string): string {
  switch (n) {
    case 'open':
      return t('无 NAT');
    case 'cone':
      return t('锥形 NAT');
    case 'symmetric':
      return t('对称 NAT');
    default:
      return t('未知');
  }
}

function portsName(p: string, step: number | null): string {
  switch (p) {
    case 'same':
      return t('不变（发给谁都是同一个端口）');
    case 'sequential':
      return t('按顺序（每次 {{step}}），会猜端口帮打洞', ['step', step === null ? '' : step > 0 ? `+${step}` : `${step}`]);
    default:
      return t('随机，猜不了');
  }
}

function filteringName(f: string): string {
  switch (f) {
    case 'open':
      return t('不限（谁发来的都收）');
    case 'address':
      return t('只收发过包的 IP');
    default:
      return t('只收发过包的 IP 和端口');
  }
}

/** 首页的入口：没测过时说它是干什么的，测过了直接显示结论 */
@ComponentV2
export struct NetCheckRow {
  @Local net: NetWatcher = NetWatcher.shared;
  @Local open: boolean = false;

  color(): string {
    const r = this.net.result;
    return r === null ? Hero.accent : ratingOk(r.rating) ? Hero.success : Hero.warning;
  }

  text(): string {
    if (this.net.kind === 'none') {
      return t('没有网络');
    }
    const r = this.net.result;
    return r === null ? t('看看这台手机的网络好不好直连') : `${this.net.kindName()} · ${ratingTitle(r.rating)}`;
  }

  build() {
    Row({ space: 12 }) {
      Image($r('app.media.lucide_activity_accent')).width(20).height(20).margin(11)
      Column({ space: 3 }) {
        Text(t('网络诊断')).fontSize(15.5).fontWeight(FontWeight.Medium).fontColor(Hero.foreground)
        Text(this.text()).fontSize(13)
          .fontColor(this.net.kind === 'none' ? Hero.warning : this.net.result === null ? Hero.muted : this.color())
      }
      .alignItems(HorizontalAlign.Start).layoutWeight(1)
      Image($r('app.media.lucide_chevron_right_muted')).width(18).height(18)
    }
    .width('100%').padding(12).borderRadius(16).backgroundColor(Hero.surface).margin({ top: 10 })
    .onClick(() => {
      this.open = true;
    })
    .bindSheet(this.open!!, this.sheet(), {
      detents: [SheetSize.LARGE],
      backgroundColor: Hero.surface,
      title: { title: t('网络诊断') }
    })
  }

  @Builder
  sheet() {
    NetCheckPanel()
  }
}

/**
 * 网络诊断：测这台手机的网络好不好直连。从首页、远控的连接详情里进；进来就测，换了网自动重测。
 * 检测和桌面端是同一套，结论和建议按手机写
 */
@ComponentV2
export struct NetCheckPanel {
  @Local core: Core = Core.shared;
  @Local net: NetWatcher = NetWatcher.shared;
  @Local busy: boolean = false;
  @Local error: string = '';
  /** 第几次检测：测到一半换了网、又点了一次，旧的那次就不算了 */
  private gen: number = 0;

  aboutToAppear(): void {
    this.run();
  }

  aboutToDisappear(): void {
    this.gen++;
  }

  @Monitor('net.changes')
  onNetChange(): void {
    this.run();
  }

  run(): void {
    const gen = ++this.gen;
    this.busy = true;
    this.error = '';
    this.core.checkNetwork().then((r: NetCheck) => {
      if (gen === this.gen) {
        this.net.result = r;
        this.busy = false;
      }
    }).catch((e: Error) => {
      if (gen === this.gen) {
        this.net.result = null;
        this.error = tr(parseError(e).detail);
        this.busy = false;
      }
    });
  }

  explain(r: NetCheck): string {
    switch (r.rating) {
      case 'good':
        return r.ipv6.length === 0 ? t('路由器能把 IPv6 转到公网。对方也有 IPv6 时，一般能打洞直连。')
          : t('有公网 IPv6。对方也有 IPv6 时，一般不用打洞就能直接连上。');
      case 'fair':
        return t('没有公网 IPv6，但 IPv4 打洞一般能成功。');
      case 'poor':
        return t('没有公网 IPv6，IPv4 又是对称 NAT。对方网络好时还能直连，不然要走中继，会慢一些。');
      default:
        return t('可能是网络不通，或者检测被拦住了。连接时还是会自动尝试直连，不通就走中继。');
    }
  }

  tips(): string[] {
    const r = this.net.result;
    const out: string[] = [];
    if (r === null) {
      return out;
    }
    if (r.proxy !== null) {
      out.push(r.proxy_blocking ? t('手机上开着 VPN 或代理（{{name}}），多半会挡住直连。关掉它再测一次。', ['name', tr(r.proxy)])
        : t('手机上开着 VPN 或代理（{{name}}）。连不上直连时，可以先关掉它试试。', ['name', tr(r.proxy)]));
    }
    if (!ratingOk(r.rating)) {
      out.push(this.net.kind === 'cellular' ? t('换个 Wi-Fi 再测一次，家里的宽带一般更容易直连。')
        : t('关掉 Wi-Fi，用手机流量再测一次。手机流量一般有 IPv6，往往比公共 Wi-Fi 更容易直连。'));
      out.push(t('在“中继服务器”里加一个自己的中继，直连不上时也能用。'));
    }
    if (r.server !== null && r.server.state === 'offline') {
      out.push(t('牵线服务器连不上，暂时不能用设备码连接。同一个局域网里的设备还能连。'));
    }
    return out;
  }

  /** 明细有哪几行：没测到的不列 */
  rows(): string[] {
    const r = this.net.result;
    const out: string[] = ['kind'];
    if (r !== null) {
      out.push('ipv6', 'ipv4', 'nat');
      if (r.ports !== null) {
        out.push('ports');
      }
      if (r.filtering !== null) {
        out.push('filtering');
      }
    }
    return out;
  }

  serviceRows(): string[] {
    return this.net.result !== null && this.net.result.server !== null ? ['server', 'relay'] : ['relay'];
  }

  label(id: string): string {
    switch (id) {
      case 'kind':
        return t('当前网络');
      case 'ipv6':
        return t('公网 IPv6');
      case 'ipv4':
        return t('公网 IPv4');
      case 'nat':
        return t('NAT 类型');
      case 'ports':
        return t('端口分配');
      case 'filtering':
        return t('来包限制');
      case 'server':
        return t('牵线服务器');
      default:
        return t('中继连接');
    }
  }

  value(id: string): string {
    const r = this.net.result;
    if (id === 'kind') {
      return this.net.kindName();
    }
    if (r === null) {
      return '—';
    }
    switch (id) {
      case 'ipv6':
        return r.ipv6.length > 0 ? r.ipv6[0]
          : r.ipv6_outbound !== null ? t('{{addr}}（路由器转换后的出口）', ['addr', r.ipv6_outbound]) : t('未检测到');
      case 'ipv4':
        return r.ipv4 ?? t('未检测到');
      case 'nat':
        return natName(r.nat);
      case 'ports':
        return portsName(r.ports ?? '', r.port_step);
      case 'filtering':
        return filteringName(r.filtering ?? '');
      case 'server':
        return r.server?.state === 'online' ? t('在线') : r.server?.state === 'offline' ? t('离线') : t('连接中');
      default:
        return r.relay_connected ? t('已连接{{value}}', ['value', r.relay_rtt_ms === null ? '' : ` · ${r.relay_rtt_ms} ms`]) : t('未连接');
    }
  }

  valueColor(id: string): string {
    const r = this.net.result;
    if (r === null) {
      return Hero.muted;
    }
    switch (id) {
      case 'ipv6':
        return r.rating === 'good' ? Hero.success : Hero.muted;
      case 'nat':
        return r.nat === 'symmetric' ? Hero.warning : r.nat === 'unknown' ? Hero.muted : Hero.success;
      case 'server':
        return r.server?.state === 'online' ? Hero.success : r.server?.state === 'offline' ? Hero.danger : Hero.muted;
      case 'relay':
        return r.relay_connected ? Hero.success : Hero.warning;
      default:
        return Hero.muted;
    }
  }

  copy(): void {
    const r = this.net.result;
    if (r === null) {
      return;
    }
    const lines: string[] = ['P2PCLI ' + t('网络诊断'), ratingTitle(r.rating)];
    this.rows().concat(this.serviceRows()).forEach((id: string) => {
      lines.push(`${this.label(id)}: ${id === 'ipv6' && r.ipv6.length > 0 ? r.ipv6.join(', ') : this.value(id)}`);
    });
    if (r.proxy !== null) {
      lines.push(`VPN: ${tr(r.proxy)}`);
    }
    if (r.relay !== null) {
      lines.push(r.relay);
    }
    this.core.copyText(lines.join('\n'));
    this.core.notify(t('已复制'));
  }

  build() {
    Scroll() {
      Column() {
        Column() {
          if (this.net.kind === 'none') {
            this.verdict('danger', t('没有网络'), t('先连上 Wi-Fi 或打开手机流量。'))
          } else if (this.busy) {
            Row({ space: 12 }) {
              LoadingProgress().width(22).height(22).color(Hero.muted)
              Text(t('正在检测网络，请稍候…')).fontSize(14.5).fontColor(Hero.muted)
            }
            .width('100%').padding(16)
          } else if (this.error !== '') {
            this.verdict('danger', t('检测失败'), this.error)
          } else if (this.net.result !== null) {
            this.verdict(ratingOk(this.net.result.rating) ? 'ok' : 'warn', ratingTitle(this.net.result.rating), this.explain(this.net.result))
          }
        }
        .width('100%').borderRadius(16).backgroundColor(Hero.surfaceSecondary)

        Text(t('直连要看两边的网络，这里测的只是这台手机。')).fontSize(12.5).fontColor(Hero.muted)
          .width('100%').padding({ left: 4, top: 8 })

        if (this.tips().length > 0) {
          sectionHeader(t('建议'))
          Column() {
            ForEach(this.tips(), (tip: string) => {
              Row({ space: 12 }) {
                Image($r('app.media.lucide_info_accent')).width(18).height(18)
                Text(tip).fontSize(14).lineHeight(20).fontColor(Hero.foreground).layoutWeight(1)
              }
              .width('100%').padding(14).alignItems(VerticalAlign.Top)
            }, (tip: string) => tip)
          }
          .width('100%').borderRadius(16).backgroundColor(Hero.surfaceSecondary)
        }

        sectionHeader(t('网络'))
        this.group('net')
        if (this.net.result !== null) {
          Column().height(12)
          this.group('service')
        }

        Button(t('重新检测')).width('100%').height(46).margin({ top: 16 }).backgroundColor(Hero.accent)
          .enabled(!this.busy).onClick(() => this.run())
        if (this.net.result !== null) {
          Button(t('复制检测结果')).width('100%').height(46).margin({ top: 10 })
            .backgroundColor(Hero.tile).fontColor(Hero.foreground).onClick(() => this.copy())
          Text(t('结果里有你的公网地址，只发给信得过的人。')).fontSize(12.5).fontColor(Hero.muted)
            .width('100%').padding({ left: 4, top: 8 })
        }
      }
      .padding({ left: 16, right: 16, bottom: 24 })
    }
    .scrollBar(BarState.Off)
    .edgeEffect(EdgeEffect.Spring)
    .width('100%')
    .height('100%')
  }

  /** level：ok | warn | danger */
  @Builder
  verdict(level: string, title: string, text: string) {
    Row({ space: 12 }) {
      Image(level === 'ok' ? $r('app.media.lucide_activity_accent')
        : level === 'warn' ? $r('app.media.lucide_triangle_alert_warning') : $r('app.media.lucide_triangle_alert_danger')).width(24).height(24)
      Column({ space: 4 }) {
        Text(title).fontSize(17).fontWeight(FontWeight.Medium)
          .fontColor(level === 'ok' ? Hero.success : level === 'warn' ? Hero.warning : Hero.danger)
        Text(text).fontSize(14).lineHeight(20).fontColor(Hero.muted)
      }
      .alignItems(HorizontalAlign.Start).layoutWeight(1)
    }
    .width('100%').padding(14).alignItems(VerticalAlign.Top)
  }

  /** which：net | service。有哪几行在里面读状态：传数组进来是按值传的，测完了不会跟着刷新 */
  @Builder
  group(which: string) {
    Column() {
      ForEach(which === 'net' ? this.rows() : this.serviceRows(), (id: string, i: number) => {
        if (i > 0) {
          Divider().strokeWidth(0.5).color('#33FFFFFF').margin({ left: 14 })
        }
        Row({ space: 12 }) {
          Text(this.label(id)).fontSize(14.5).fontColor(Hero.foreground)
          Text(this.value(id)).fontSize(14.5).fontColor(this.valueColor(id)).textAlign(TextAlign.End).layoutWeight(1)
            .copyOption(CopyOptions.LocalDevice)
        }
        .width('100%').padding({ left: 14, right: 14, top: 11, bottom: 11 })
      }, (id: string) => id)
    }
    .width('100%').borderRadius(16).backgroundColor(Hero.surfaceSecondary)
  }
}
