package io.github.ilovebinglu.p2pcli.screen

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import kotlin.math.max

/**
 * 放对方电脑的声音：Rust 那边解好的 PCM（48 kHz、立体声、左右交错的 float，约 20 ms 一段）直接写进 AudioTrack。
 *
 * 在 Rust 的回调线程上写，用不阻塞的写法：网络抖一下攒了一堆过来，宁可丢掉也不能卡住收数据的线程。
 * 积压（写进去还没放出来的）超过 [MAX_BACKLOG_FRAMES] 就把旧的清掉，免得声音越拖越晚、和画面对不上。
 */
class ScreenAudioPlayer {
    private val track: AudioTrack
    /** 一共写进去的帧数（按 32 位回绕，和 playbackHeadPosition 对着算） */
    private var written = 0L
    private var released = false

    init {
        val channelMask = AudioFormat.CHANNEL_OUT_STEREO
        val min = AudioTrack.getMinBufferSize(SAMPLE_RATE, channelMask, AudioFormat.ENCODING_PCM_FLOAT)
        // 缓冲给到半秒：比积压上限大，正常的抖动都能先收下，多出来的由下面的积压判断丢旧的
        val want = SAMPLE_RATE * CHANNELS * 4 / 2
        track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build(),
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setSampleRate(SAMPLE_RATE)
                    .setEncoding(AudioFormat.ENCODING_PCM_FLOAT)
                    .setChannelMask(channelMask)
                    .build(),
            )
            .setBufferSizeInBytes(max(min, want))
            .setTransferMode(AudioTrack.MODE_STREAM)
            .build()
        track.play()
    }

    /** 收到一段 PCM。Rust 的线程上调；和 [release] 互斥，免得写到已经释放的 AudioTrack 上 */
    @Synchronized
    fun write(pcm: List<Float>) {
        if (released || pcm.isEmpty()) return
        val played = track.playbackHeadPosition.toLong() and MASK
        val queued = (written - played) and MASK
        if (queued > MAX_BACKLOG_FRAMES) {
            // 攒多了：把还没放的旧数据清掉，从这一段接着放
            try {
                track.pause()
                track.flush()
                track.play()
            } catch (_: IllegalStateException) {
                return
            }
            written = track.playbackHeadPosition.toLong() and MASK
        }
        val data = pcm.toFloatArray()
        val n = track.write(data, 0, data.size, AudioTrack.WRITE_NON_BLOCKING)
        if (n > 0) written = (written + n / CHANNELS) and MASK
    }

    @Synchronized
    fun release() {
        if (released) return
        released = true
        try {
            track.pause()
            track.flush()
        } catch (_: IllegalStateException) {
        }
        track.release()
    }

    companion object {
        /** 和 Rust 那边（mobile-ffi 的 SCREEN_AUDIO_SAMPLE_RATE、SCREEN_AUDIO_CHANNELS）一致 */
        const val SAMPLE_RATE = 48_000
        const val CHANNELS = 2
        /** 积压超过 300 ms 就丢旧的 */
        private const val MAX_BACKLOG_FRAMES = SAMPLE_RATE * 3 / 10L
        private const val MASK = 0xffffffffL
    }
}
