package io.github.ilovebinglu.p2pcli.screen

import android.content.Context
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.terminal.errorText
import io.github.ilovebinglu.p2pcli.tr
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.p2pcli_mobile.ScreenAudioListener
import uniffi.p2pcli_mobile.ScreenCodec
import uniffi.p2pcli_mobile.ScreenCursorShape
import uniffi.p2pcli_mobile.ScreenInput
import uniffi.p2pcli_mobile.ScreenListener
import uniffi.p2pcli_mobile.ScreenMouseButton
import uniffi.p2pcli_mobile.ScreenQuality
import uniffi.p2pcli_mobile.ScreenStartedView
import uniffi.p2pcli_mobile.ScreenVideoConfig
import uniffi.p2pcli_mobile.ScreenView

/** 触屏怎么当鼠标用 */
enum class PointerMode {
    /** 触控板：手指滑动挪指针，点一下点在指针上。默认：手指粗，小按钮也点得准 */
    TRACKPAD,
    /** 直接点：手指点哪儿就点哪儿 */
    TOUCH,
}

/** 工具栏和“操作”面板里的组合键；按对方系统换成不同的键，见 [RemoteScreen.keysFor] */
enum class Shortcut { SHOW_ALL_WINDOWS, SHOW_DESKTOP, COPY, PASTE, UNDO, SELECT_ALL, SWITCH_APP, LOCK_SCREEN, TASK_MANAGER }

/**
 * 手机上正在看的一路远程画面，和 iOS 的 RemoteScreen 一样。
 *
 * 对方电脑硬件编码的 H.264/H.265 从 Rust 原样送来，交给 [VideoDecoder]（系统硬件解码）直接画到 [ScreenCanvas] 上；
 * 手指的操作在 [ScreenCanvas] 里换成鼠标键盘事件，经这里发回去。
 */
class RemoteScreen(
    context: Context,
    val endpointId: String,
    val name: String,
    /** 对方的系统：Mac 上的 ⌘ 在 Windows 上是 Win 键 */
    val platform: String,
    private val scope: CoroutineScope,
    /** 每次打开都现取这台设备当前的连接：断线重连以后连接换了，拿旧的打不开 */
    private val opener: suspend (ScreenQuality, List<ScreenCodec>, ScreenListener) -> ScreenView,
    /** 给人看的一句提示 */
    private val notify: (String) -> Unit,
) {
    sealed interface Phase {
        /** 等对方同意 */
        data object Opening : Phase
        data object Live : Phase
        /** 对方暂停发画面：relay 为真是连接走了中继 */
        data class Paused(val relay: Boolean) : Phase
        data class Closed(val reason: String?) : Phase
    }

    /** webrtc：视频这一秒走的是 WebRTC（假是走 QUIC） */
    data class Stats(val bitrate: UInt, val fps: UInt, val webrtc: Boolean)

    var phase by mutableStateOf<Phase>(Phase.Opening)
        private set
    var started by mutableStateOf<ScreenStartedView?>(null)
        private set
    var display by mutableStateOf("")
        private set
    private val prefs = context.getSharedPreferences("p2pcli", Context.MODE_PRIVATE)
    /** 画质：记着上次选的，下次打开、重连都接着用 */
    var quality by mutableStateOf(
        ScreenQuality.entries.firstOrNull { it.name == prefs.getString(KEY_QUALITY, null) } ?: ScreenQuality.BALANCED,
    )
        private set
    var mode by mutableStateOf(PointerMode.TRACKPAD)
    var stats by mutableStateOf<Stats?>(null)
        private set
    /** 粘住的修饰键（ControlLeft、AltLeft、MetaLeft、ShiftLeft）：下一次按键、点击带上它们，之后松开 */
    val modifiers = mutableStateListOf<String>()
    /** 已经出过画面 */
    var hasVideo by mutableStateOf(false)
        private set
    /** 画面是看到一半断的（不是对方关的、也不是自己关的）：设备连回来后自动接着打开 */
    var interrupted = false
        private set
    /** 设备断了，正在自己连回去 */
    var reconnecting by mutableStateOf(false)
        private set
    /** 正在放的画面：编码、尺寸，连接详情里显示 */
    var video by mutableStateOf<ScreenVideoConfig?>(null)
        private set
    /** 仅观看：本机这边锁住，不发任何点击、键盘、滚轮（只在这次远控里有效） */
    var viewOnly by mutableStateOf(false)
        private set
    /** 画面上浮着游戏按键（WASD、空格这些），按住就是按住 */
    var keyMapping by mutableStateOf(false)
    /** 画面上浮着鼠标左右键和滚轮条 */
    var mouseButtons by mutableStateOf(false)
    /** 正在放对方电脑的声音 */
    var audioOn by mutableStateOf(false)
        private set

    private val main = Handler(Looper.getMainLooper())
    private var handle: ScreenView? = null
    /** 当前这一路的回调；Rust 的线程上也读，重新打开以后旧的那一路的回调就不认了 */
    @Volatile
    private var bridge: Bridge? = null

    val decoder = VideoDecoder(
        onNeedKeyframe = { main.post { handle?.requestKeyframe() } },
        onUnsupported = { w, h -> main.post { onUnsupported(w, h) } },
    )
    val canvas = ScreenCanvas(context, this)

    val isMac: Boolean get() = platform.lowercase().let { it.contains("mac") || it == "darwin" }
    val canControl: Boolean get() = started?.control ?: false
    /** 现在能不能往对方发键鼠：对方允许，而且本机没开“仅观看” */
    val canInput: Boolean get() = canControl && !viewOnly
    /** 对方能传声音（老版本、抓不了系统声音的电脑不行） */
    val hasAudio: Boolean get() = started?.audio ?: false

    /** waitDirect：断线后接着打开时用。刚连回来常常还走着中继，过几秒才换到直连，这时先等一等，不马上报错 */
    fun open(waitDirect: Boolean = false) {
        // 上一路没停干净的先停掉
        releaseAudio()
        handle?.stop()
        handle = null
        interrupted = false
        reconnecting = false
        phase = Phase.Opening
        hasVideo = false
        stats = null
        val b = Bridge(this)
        bridge = b
        val q = quality
        scope.launch {
            try {
                val h = openStream(q, b, waitDirect)
                // 等的时候已经关掉了
                if (phase != Phase.Opening || bridge !== b) {
                    h.stop()
                    return@launch
                }
                handle = h
                val s = h.started()
                started = s
                display = s.display
                phase = Phase.Live
            } catch (e: Exception) {
                if (bridge !== b) return@launch
                val text = errorText(e)
                phase = Phase.Closed(
                    if (text.startsWith("relay:")) t("现在这条连接走的是中继，远程画面只走直连。终端照常能用；直连接通后再打开画面") else text,
                )
            }
        }
    }

    private suspend fun openStream(q: ScreenQuality, b: Bridge, waitDirect: Boolean): ScreenView {
        var retries = if (waitDirect) 10 else 0
        while (true) {
            try {
                return opener(q, VideoDecoder.supportedCodecs(), b)
            } catch (e: Exception) {
                if (retries-- <= 0 || bridge !== b || !errorText(e).startsWith("relay:")) throw e
                delay(1000)
                // 等的时候关掉了
                if (bridge !== b) throw e
            }
        }
    }

    /** 设备的连接断了（可能比画面自己报的断开早）：停掉这一路，等连回来再打开。返回真是要自己连回去 */
    fun connectionLost(): Boolean {
        if (phase !is Phase.Closed) {
            releaseAudio()
            handle?.stop()
            handle = null
            bridge = null
            interrupted = true
            phase = Phase.Closed(t("连接已断开"))
        }
        return interrupted
    }

    /** 设备断了，开始连回去；连上后接着打开画面 */
    fun reconnectStarted() {
        interrupted = true
        reconnecting = true
    }

    /** 没连回去：留着“重新打开”让用户自己再试；reason 是原因，没有就留着原来的 */
    fun reconnectFailed(reason: String?) {
        reconnecting = false
        if (reason != null && phase is Phase.Closed) phase = Phase.Closed(reason)
    }

    fun stop() {
        releaseAudio()
        handle?.stop()
        handle = null
        bridge = null
        if (phase !is Phase.Closed) phase = Phase.Closed(null)
    }

    /** 整个页面关掉：解码线程也停 */
    fun dispose() {
        stop()
        decoder.release()
    }

    /** 回到前台：要一个关键帧，免得画面停在切出去之前 */
    fun resume() {
        decoder.reset()
    }

    fun switchDisplay(id: String) {
        handle?.switchDisplay(id)
    }

    /** remember 为假是临时换的（这台手机解不了这块屏幕的画面），不改用户选的 */
    fun changeQuality(q: ScreenQuality, remember: Boolean = true) {
        quality = q
        if (remember) prefs.edit().putString(KEY_QUALITY, q.name).apply()
        handle?.setQuality(q)
    }

    // ---- 输入 ----

    fun send(input: ScreenInput) {
        if (!canInput) return
        handle?.send(input)
    }

    /** 点一下：带上粘住的修饰键，点完松开 */
    fun click(button: ScreenMouseButton, x: Double, y: Double) {
        if (!canInput) return
        val mods = takeModifiers()
        for (m in mods) send(ScreenInput.Key(m, true))
        send(ScreenInput.Move(x, y))
        send(ScreenInput.Button(button, true, x, y))
        send(ScreenInput.Button(button, false, x, y))
        for (m in mods.reversed()) send(ScreenInput.Key(m, false))
    }

    /** 拖动开始：修饰键按住到拖完 */
    private var dragMods: List<String> = emptyList()

    fun dragBegan(x: Double, y: Double) {
        if (!canInput) return
        dragMods = takeModifiers()
        for (m in dragMods) send(ScreenInput.Key(m, true))
        send(ScreenInput.Move(x, y))
        send(ScreenInput.Button(ScreenMouseButton.LEFT, true, x, y))
    }

    fun dragEnded(x: Double, y: Double) {
        send(ScreenInput.Button(ScreenMouseButton.LEFT, false, x, y))
        for (m in dragMods.reversed()) send(ScreenInput.Key(m, false))
        dragMods = emptyList()
    }

    fun typeText(text: String) {
        if (!canInput || text.isEmpty()) return
        handle?.typeText(text, takeModifiers())
    }

    /** 按一个键；extra 是实体键盘上按着的修饰键，useModifiers 为假时不消耗粘住的修饰键（比如语音纠错的退格） */
    fun tapKey(code: String, extra: List<String> = emptyList(), useModifiers: Boolean = true) {
        if (!canInput) return
        val mods = if (useModifiers) (takeModifiers() + extra).distinct() else extra
        handle?.tapKey(code, mods)
    }

    /** 按一次组合键 */
    fun press(shortcut: Shortcut) {
        val (code, mods) = keysFor(shortcut)
        tapKey(code, mods)
    }

    /** 组合键在对方系统上是哪几个键：Mac 上 ⌘（MetaLeft）当 Ctrl 用，Windows、Linux 上 MetaLeft 是 Win 键 */
    fun keysFor(shortcut: Shortcut): Pair<String, List<String>> {
        val mac = isMac
        val primary = if (mac) "MetaLeft" else "ControlLeft"
        return when (shortcut) {
            // Mac：调度中心；Windows：任务视图
            Shortcut.SHOW_ALL_WINDOWS -> if (mac) "ArrowUp" to listOf("ControlLeft") else "Tab" to listOf("MetaLeft")
            Shortcut.SHOW_DESKTOP -> if (mac) "F3" to listOf("MetaLeft") else "KeyD" to listOf("MetaLeft")
            Shortcut.COPY -> "KeyC" to listOf(primary)
            Shortcut.PASTE -> "KeyV" to listOf(primary)
            Shortcut.UNDO -> "KeyZ" to listOf(primary)
            Shortcut.SELECT_ALL -> "KeyA" to listOf(primary)
            Shortcut.SWITCH_APP -> "Tab" to listOf(if (mac) "MetaLeft" else "AltLeft")
            Shortcut.LOCK_SCREEN -> if (mac) "KeyQ" to listOf("ControlLeft", "MetaLeft") else "KeyL" to listOf("MetaLeft")
            // Mac 上是“强制退出应用”窗口
            Shortcut.TASK_MANAGER -> if (mac) "Escape" to listOf("MetaLeft", "AltLeft") else "Escape" to listOf("ControlLeft", "ShiftLeft")
        }
    }

    /**
     * 开关“仅观看”。打开时先让对方把按着的键、鼠标都松开：浮动按键、拖动可能正按着，锁住以后就再也发不出松开了
     */
    fun changeViewOnly(on: Boolean) {
        if (on == viewOnly) return
        if (on) {
            handle?.send(ScreenInput.ReleaseAll)
            heldKeys.clear()
            heldButtons.clear()
            dragMods = emptyList()
            modifiers.clear()
            canvas.hideKeyboard()
        }
        viewOnly = on
    }

    // ---- 浮动鼠标键、按键映射：按下和松开分开发，能按住拖、能多个键一起按 ----

    private val heldButtons = mutableSetOf<ScreenMouseButton>()
    private val heldKeys = mutableSetOf<String>()

    /** 浮动的鼠标键正按着：直接点模式下另一只手指滑动只挪指针，不再自己按下左键 */
    val mouseHeld: Boolean get() = heldButtons.isNotEmpty()

    /** 浮动鼠标键按下、松开：点在当前指针的位置（触控板模式就是指针所在处，直接点模式是上一次点的地方） */
    fun mouseButton(button: ScreenMouseButton, down: Boolean) {
        val x = canvas.pointerX
        val y = canvas.pointerY
        if (down) {
            if (!canInput || !heldButtons.add(button)) return
            send(ScreenInput.Move(x, y))
            send(ScreenInput.Button(button, true, x, y))
        } else {
            if (!heldButtons.remove(button)) return
            send(ScreenInput.Button(button, false, x, y))
        }
    }

    /** 滚轮条：dy 是像素，正数往下滚 */
    fun wheel(dy: Double) {
        send(ScreenInput.Wheel(0.0, dy, canvas.pointerX, canvas.pointerY))
    }

    /** 按键映射的键按下 */
    fun keyDown(code: String) {
        if (!canInput || !heldKeys.add(code)) return
        send(ScreenInput.Key(code, true))
    }

    fun keyUp(code: String) {
        if (!heldKeys.remove(code)) return
        send(ScreenInput.Key(code, false))
    }

    // ---- 声音 ----

    private var audio: ScreenAudioPlayer? = null
    /** 当前这一路声音的回调；关掉或重开以后旧的回调就不认了 */
    @Volatile
    private var audioBridge: AudioBridge? = null

    /** 开关声音。对方传不了时给一句提示 */
    fun changeAudio(on: Boolean) {
        if (!on) {
            handle?.stopAudio()
            releaseAudio()
            return
        }
        if (audioOn) return
        val h = handle ?: return
        if (!hasAudio) {
            notify(t("对方电脑传不了声音"))
            return
        }
        val player = try {
            ScreenAudioPlayer()
        } catch (e: Exception) {
            notify(t("这台手机放不了声音：{{error}}", "error" to (e.message ?: e.toString())))
            return
        }
        val b = AudioBridge(this, player)
        audio = player
        audioBridge = b
        try {
            h.startAudio(b)
            audioOn = true
        } catch (e: Exception) {
            releaseAudio()
            notify(errorText(e))
        }
    }

    /** 停播放器（Rust 那边的声音由调用的地方关） */
    private fun releaseAudio() {
        audioBridge = null
        audio?.release()
        audio = null
        audioOn = false
    }

    private fun onAudioClosed(reason: String?) {
        releaseAudio()
        if (reason != null) notify(t("声音断了：{{reason}}", "reason" to tr(reason)))
    }

    fun toggleModifier(code: String) {
        if (!modifiers.remove(code)) modifiers.add(code)
    }

    private fun takeModifiers(): List<String> {
        if (modifiers.isEmpty()) return emptyList()
        val m = modifiers.toList()
        modifiers.clear()
        return m
    }

    // ---- Rust 的回调（已经切到主线程）----

    private fun onUnsupported(w: Int, h: Int) {
        if (quality == ScreenQuality.SHARP) {
            notify(t("这台手机解不了 {{w}}×{{h}} 的画面，已换成均衡画质", "w" to w, "h" to h))
            changeQuality(ScreenQuality.BALANCED, remember = false)
        } else {
            stop()
            phase = Phase.Closed(t("这台手机解不了 {{w}}×{{h}} 的画面", "w" to w, "h" to h))
        }
    }

    private fun onPaused(relay: Boolean) {
        if (phase == Phase.Live) phase = Phase.Paused(relay)
    }

    private fun onResumed() {
        if (phase is Phase.Paused) phase = Phase.Live
    }

    private fun onClosed(reason: String?) {
        handle = null
        releaseAudio()
        if (phase is Phase.Closed) return
        interrupted = reason != null
        phase = Phase.Closed(reason?.let { tr(it) })
    }

    /** Rust 那边的回调：画面直接交给解码器（它有自己的线程），其他的切回主线程 */
    private class Bridge(private val owner: RemoteScreen) : ScreenListener {
        private val main = Handler(Looper.getMainLooper())
        @Volatile
        private var sawFrame = false

        private fun ui(f: RemoteScreen.() -> Unit) {
            main.post { if (owner.bridge === this) owner.f() }
        }

        override fun onConfig(config: ScreenVideoConfig) {
            if (owner.bridge !== this) return
            owner.decoder.configure(config)
            ui {
                video = config
                canvas.setVideoSize(config.width.toInt(), config.height.toInt())
            }
        }

        override fun onFrame(key: Boolean, data: ByteArray) {
            if (owner.bridge !== this) return
            owner.decoder.decode(key, data)
            if (!sawFrame) {
                sawFrame = true
                ui { hasVideo = true }
            }
        }

        override fun onCursor(x: Double, y: Double, visible: Boolean) = ui { canvas.remoteCursor(x, y, visible) }
        override fun onCursorShape(shape: ScreenCursorShape) = ui { canvas.setCursorShape(shape) }
        override fun onPaused(relay: Boolean) = ui { onPaused(relay) }
        override fun onResumed() = ui { onResumed() }
        override fun onSwitched(display: String) = ui { this.display = display }
        override fun onStats(bitrate: UInt, fps: UInt, webrtc: Boolean) = ui { stats = Stats(bitrate, fps, webrtc) }
        override fun onClosed(reason: String?) = ui { onClosed(reason) }
    }

    /** Rust 那边的声音回调：PCM 在 Rust 的线程上直接写进播放器，断开切回主线程 */
    private class AudioBridge(private val owner: RemoteScreen, private val player: ScreenAudioPlayer) : ScreenAudioListener {
        private val main = Handler(Looper.getMainLooper())

        override fun onPcm(pcm: List<Float>) {
            if (owner.audioBridge !== this) return
            player.write(pcm)
        }

        override fun onAudioClosed(reason: String?) {
            main.post { if (owner.audioBridge === this) owner.onAudioClosed(reason) }
        }
    }

    private companion object {
        const val KEY_QUALITY = "screen_quality"
    }
}
