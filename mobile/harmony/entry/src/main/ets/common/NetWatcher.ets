import { connection } from '@kit.NetworkKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { NetCheck } from './Model';
import { t } from './I18n';

/** 手机现在连的是什么网、上次网络诊断的结果；换了网要重新测 */
@ObservedV2
export class NetWatcher {
  static readonly shared: NetWatcher = new NetWatcher();
  /** wifi | cellular | other | none；空是还不知道 */
  @Trace kind: string = '';
  /** 每换一次网加一（从一个 Wi-Fi 换到另一个也算） */
  @Trace changes: number = 0;
  /** 这个网上测到的结果；换了网就清掉 */
  @Trace result: NetCheck | null = null;
  private key: string = '';
  private conn: connection.NetConnection | null = null;

  start(): void {
    if (this.conn !== null) {
      return;
    }
    try {
      if (!connection.hasDefaultNetSync()) {
        this.update('none', 'none');
      }
      const c = connection.createNetConnection();
      this.conn = c;
      c.on('netCapabilitiesChange', (info: connection.NetCapabilityInfo) => {
        const types = info.netCap.bearerTypes;
        const kind = types.includes(connection.NetBearType.BEARER_WIFI) ? 'wifi'
          : types.includes(connection.NetBearType.BEARER_CELLULAR) ? 'cellular' : 'other';
        this.update(`${info.netHandle.netId} ${types.join(',')}`, kind);
      });
      c.on('netLost', () => this.update('none', 'none'));
      c.on('netUnavailable', () => this.update('none', 'none'));
      c.register((e: Error) => {
        if (e) {
          hilog.warn(0x0001, 'p2pcli', 'net watch failed: %{public}s', e.message);
        }
      });
    } catch (e) {
      // 看不到换网，照样能手动测
      hilog.warn(0x0001, 'p2pcli', 'net watch failed: %{public}s', (e as Error).message);
    }
  }

  private update(key: string, kind: string): void {
    if (this.key === key) {
      return;
    }
    if (this.key !== '') {
      this.changes++;
      this.result = null;
    }
    this.key = key;
    this.kind = kind;
  }

  kindName(): string {
    switch (this.kind) {
      case 'wifi':
        return t('Wi-Fi');
      case 'cellular':
        return t('手机流量');
      case 'other':
        return t('其他网络');
      case 'none':
        return t('没有网络');
      default:
        return '—';
    }
  }
}
