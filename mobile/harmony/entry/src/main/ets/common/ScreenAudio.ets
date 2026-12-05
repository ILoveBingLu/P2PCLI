import { audio } from '@kit.AudioKit';
import { BusinessError } from '@kit.BasicServicesKit';
import { hilog } from '@kit.PerformanceAnalysisKit';

/** 对方电脑的声音：Rust 解好、转成 16 位整数交过来，48 kHz、立体声、左右交错 */
const SAMPLE_RATE: number = 48000;
const CHANNELS: number = 2;
/** 每毫秒多少个采样（两个声道都算） */
const PER_MS: number = SAMPLE_RATE * CHANNELS / 1000;
/** 攒到 60 毫秒才开始放：网络抖一下不至于马上断音 */
const PRIME: number = PER_MS * 60;
/** 积压超过 300 毫秒就丢掉旧的，只留 100 毫秒：延迟不会越攒越大 */
const MAX_BACKLOG: number = PER_MS * 300;
const KEEP: number = PER_MS * 100;

/**
 * 远程画面的声音播放器：系统的 AudioRenderer 来要数据（writeData）时从队列里取。
 * 收数据（Rust 经线程安全函数交回主线程）和系统要数据都在 ArkTS 主线程上，队列不用加锁
 */
export class ScreenAudioPlayer {
  private renderer: audio.AudioRenderer | null = null;
  private queue: Int16Array[] = [];
  /** 队首那段已经放掉了多少个采样 */
  private offset: number = 0;
  /** 队列里还没放的采样数 */
  private queued: number = 0;
  /** 垫够了数据、正在往外放；放空了就回到垫数据 */
  private primed: boolean = false;
  private running: boolean = false;
  /** 第几次开：开了又马上关时，晚到的 createAudioRenderer 结果就不认了 */
  private gen: number = 0;

  private onWrite = (data: ArrayBuffer): audio.AudioDataCallbackResult => {
    const out = new Int16Array(data);
    let pos = 0;
    if (!this.primed && this.queued >= PRIME) {
      this.primed = true;
    }
    if (this.primed) {
      while (pos < out.length && this.queue.length > 0) {
        const head = this.queue[0];
        const n = Math.min(out.length - pos, head.length - this.offset);
        out.set(head.subarray(this.offset, this.offset + n), pos);
        pos += n;
        this.offset += n;
        this.queued -= n;
        if (this.offset >= head.length) {
          this.queue.shift();
          this.offset = 0;
        }
      }
      if (pos < out.length) {
        // 放空了：重新垫一点再放，免得一卡一卡地响
        this.primed = false;
      }
    }
    // 不够的地方填静音：系统一直要数据，给 INVALID 反而会断断续续
    if (pos < out.length) {
      out.fill(0, pos);
    }
    return audio.AudioDataCallbackResult.VALID;
  };

  start(): void {
    if (this.running) {
      return;
    }
    this.running = true;
    this.clear();
    const gen = ++this.gen;
    const options: audio.AudioRendererOptions = {
      streamInfo: {
        samplingRate: audio.AudioSamplingRate.SAMPLE_RATE_48000,
        channels: audio.AudioChannel.CHANNEL_2,
        sampleFormat: audio.AudioSampleFormat.SAMPLE_FORMAT_S16LE,
        encodingType: audio.AudioEncodingType.ENCODING_TYPE_RAW
      },
      rendererInfo: {
        // 按看视频处理：和别的 App 的音乐抢焦点时系统按视频的规则来
        usage: audio.StreamUsage.STREAM_USAGE_MOVIE,
        rendererFlags: 0
      }
    };
    audio.createAudioRenderer(options).then((r: audio.AudioRenderer) => {
      if (gen !== this.gen) {
        r.release().catch(() => {
        });
        return;
      }
      this.renderer = r;
      r.on('writeData', this.onWrite);
      r.start().catch((e: BusinessError) => {
        hilog.warn(0x0001, 'p2pcli', 'audio renderer start failed: %{public}d', e.code);
      });
    }).catch((e: BusinessError) => {
      hilog.warn(0x0001, 'p2pcli', 'create audio renderer failed: %{public}d', e.code);
    });
  }

  /** 收到一段声音 */
  push(pcm: Int16Array): void {
    if (!this.running || pcm.length === 0) {
      return;
    }
    this.queue.push(pcm);
    this.queued += pcm.length;
    if (this.queued > MAX_BACKLOG) {
      // 整段整段地丢最旧的，丢到只剩 100 毫秒左右
      while (this.queued > KEEP && this.queue.length > 1) {
        const head = this.queue[0];
        this.queue.shift();
        this.queued -= head.length - this.offset;
        this.offset = 0;
      }
    }
  }

  stop(): void {
    this.running = false;
    this.gen++;
    this.clear();
    const r = this.renderer;
    this.renderer = null;
    if (r !== null) {
      r.off('writeData', this.onWrite);
      r.stop().catch(() => {
      }).finally(() => {
        r.release().catch(() => {
        });
      });
    }
  }

  private clear(): void {
    this.queue = [];
    this.offset = 0;
    this.queued = 0;
    this.primed = false;
  }
}
