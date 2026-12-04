// 双向远程麦克风发送端采集：通过 Web Audio 获取本机麦克风，转为 48 kHz 立体声交错 f32 PCM，
// 按 20 ms（960 帧 = 1920 个 f32 样本）分段推送给后端 Opus 编码器。

export const MIC_SAMPLE_RATE = 48_000;
export const MIC_CHANNELS = 2;
export const MIC_FRAME_SAMPLES = 960;
const CHUNK_FLOATS = MIC_FRAME_SAMPLES * MIC_CHANNELS;

/** 将任意采样率单声道（或立体声平均）样本线性重采样为 48 kHz 立体声交错 PCM */
export function resampleMonoToStereo48k(
  left: Float32Array,
  right: Float32Array | null,
  inputRate: number,
  outSampleRate = MIC_SAMPLE_RATE,
): Float32Array {
  const len = left.length;
  if (len === 0) return new Float32Array(0);
  if (inputRate === outSampleRate) {
    const out = new Float32Array(len * MIC_CHANNELS);
    for (let i = 0; i < len; i++) {
      const l = left[i];
      const r = right ? right[i] : l;
      out[i * 2] = l;
      out[i * 2 + 1] = r;
    }
    return out;
  }
  const ratio = outSampleRate / inputRate;
  const outFrames = Math.max(1, Math.round(len * ratio));
  const out = new Float32Array(outFrames * MIC_CHANNELS);
  for (let i = 0; i < outFrames; i++) {
    const srcPos = i / ratio;
    const idx = Math.min(len - 1, Math.floor(srcPos));
    const next = Math.min(len - 1, idx + 1);
    const frac = srcPos - idx;
    const l = left[idx] * (1 - frac) + left[next] * frac;
    const r = right ? right[idx] * (1 - frac) + right[next] * frac : l;
    out[i * 2] = l;
    out[i * 2 + 1] = r;
  }
  return out;
}

const WORKLET_CODE = `
class P2pMicCaptureProcessor extends AudioWorkletProcessor {
  process(inputs) {
    const ch = inputs[0];
    if (ch && ch[0] && ch[0].length > 0) {
      const l = new Float32Array(ch[0]);
      const r = ch[1] ? new Float32Array(ch[1]) : null;
      this.port.postMessage({ l, r }, r ? [l.buffer, r.buffer] : [l.buffer]);
    }
    return true;
  }
}
registerProcessor("p2pcli-mic-capture", P2pMicCaptureProcessor);
`;

export class MicCapturer {
  private stream: MediaStream | null = null;
  private ctx: AudioContext | null = null;
  private source: MediaStreamAudioSourceNode | null = null;
  private node: AudioNode | null = null;
  private workletUrl: string | null = null;
  private pending: number[] = [];
  private stopped = false;
  private readonly onChunk: (pcm: Float32Array) => void;

  private constructor(onChunk: (pcm: Float32Array) => void) {
    this.onChunk = onChunk;
  }

  static async start(onChunk: (pcm: Float32Array) => void): Promise<MicCapturer> {
    if (typeof navigator === "undefined" || !navigator.mediaDevices?.getUserMedia) {
      throw new Error("当前环境不支持麦克风采集");
    }
    const capturer = new MicCapturer(onChunk);
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        channelCount: { ideal: 1 },
        sampleRate: { ideal: MIC_SAMPLE_RATE },
      },
      video: false,
    });
    capturer.stream = stream;

    try {
      const ctx = new AudioContext({ sampleRate: MIC_SAMPLE_RATE, latencyHint: "interactive" });
      capturer.ctx = ctx;
      if (ctx.state === "suspended") {
        await ctx.resume().catch(() => {});
      }
      const source = ctx.createMediaStreamSource(stream);
      capturer.source = source;

      if (ctx.audioWorklet && typeof Blob !== "undefined" && typeof URL !== "undefined") {
        try {
          const blob = new Blob([WORKLET_CODE], { type: "application/javascript" });
          const url = URL.createObjectURL(blob);
          capturer.workletUrl = url;
          await ctx.audioWorklet.addModule(url);
          const worklet = new AudioWorkletNode(ctx, "p2pcli-mic-capture", {
            numberOfInputs: 1,
            numberOfOutputs: 0,
          });
          worklet.port.onmessage = (ev: MessageEvent<{ l: Float32Array; r: Float32Array | null }>) => {
            if (capturer.stopped) return;
            capturer.pushSamples(ev.data.l, ev.data.r, ctx.sampleRate);
          };
          source.connect(worklet);
          capturer.node = worklet;
          return capturer;
        } catch {
          if (capturer.workletUrl) {
            URL.revokeObjectURL(capturer.workletUrl);
            capturer.workletUrl = null;
          }
        }
      }

      const silentGain = ctx.createGain();
      silentGain.gain.value = 0;
      const proc = ctx.createScriptProcessor(1024, 1, 1);
      proc.onaudioprocess = (ev) => {
        if (capturer.stopped) return;
        const left = ev.inputBuffer.getChannelData(0);
        const right = ev.inputBuffer.numberOfChannels > 1 ? ev.inputBuffer.getChannelData(1) : null;
        capturer.pushSamples(left, right, ctx.sampleRate);
      };
      source.connect(proc);
      proc.connect(silentGain);
      silentGain.connect(ctx.destination);
      capturer.node = proc;
      return capturer;
    } catch (e) {
      capturer.stop();
      throw e;
    }
  }

  private pushSamples(left: Float32Array, right: Float32Array | null, sampleRate: number) {
    const stereo = resampleMonoToStereo48k(left, right, sampleRate, MIC_SAMPLE_RATE);
    for (let i = 0; i < stereo.length; i++) {
      this.pending.push(stereo[i]);
    }
    while (this.pending.length >= CHUNK_FLOATS) {
      const chunk = new Float32Array(this.pending.splice(0, CHUNK_FLOATS));
      this.onChunk(chunk);
    }
  }

  stop() {
    if (this.stopped) return;
    this.stopped = true;
    try {
      this.source?.disconnect();
    } catch { /* ignore */ }
    try {
      this.node?.disconnect();
    } catch { /* ignore */ }
    this.stream?.getTracks().forEach((track) => {
      try {
        track.stop();
      } catch { /* ignore */ }
    });
    if (this.ctx) {
      void this.ctx.close().catch(() => {});
    }
    if (this.workletUrl) {
      URL.revokeObjectURL(this.workletUrl);
      this.workletUrl = null;
    }
    this.pending = [];
    this.source = null;
    this.node = null;
    this.stream = null;
    this.ctx = null;
  }
}
