package io.github.ilovebinglu.p2pcli.ui

import android.app.Activity
import android.app.PictureInPictureParams
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.content.res.Configuration
import android.graphics.RectF
import android.os.Build
import android.util.Rational
import android.view.ViewGroup
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import android.os.SystemClock
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectVerticalDragGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SegmentedButton
import androidx.compose.material3.SegmentedButtonDefaults
import androidx.compose.material3.SingleChoiceSegmentedButtonRow
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.boundsInWindow
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.coerceIn
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.app.PictureInPictureModeChangedInfo
import androidx.core.util.Consumer
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LifecycleEventEffect
import io.github.ilovebinglu.p2pcli.Core
import io.github.ilovebinglu.p2pcli.relayHost
import io.github.ilovebinglu.p2pcli.screen.PointerMode
import io.github.ilovebinglu.p2pcli.screen.RemoteScreen
import io.github.ilovebinglu.p2pcli.screen.Shortcut
import io.github.ilovebinglu.p2pcli.t
import io.github.ilovebinglu.p2pcli.tr
import kotlinx.coroutines.delay
import kotlin.math.roundToInt
import uniffi.p2pcli_mobile.ConnStatsView
import uniffi.p2pcli_mobile.PathKind
import uniffi.p2pcli_mobile.ScreenCodec
import uniffi.p2pcli_mobile.ScreenMouseButton
import uniffi.p2pcli_mobile.ScreenQuality

/**
 * 远程控制页：铺满屏幕的对方画面，右下角浮着三个圆按钮（连接详情、操作、键盘）；
 * 弹出键盘时换成按键条（Esc、Tab、修饰键、方向键）。“操作”打开半屏面板：退出、转屏、声音、仅观看、小窗、
 * 按键映射、触控方式、鼠标按键、画质、快捷键。
 * 盖在所有页面上面，藏起状态栏和导航栏；系统返回键关掉这一页（键盘弹着时先收键盘）。
 * 手机横过来（系统没锁方向）时跟着转，画面重新按比例铺满；小窗（画中画）里只留画面。
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun RemoteScreenPage(core: Core, screen: RemoteScreen) {
    val context = LocalContext.current
    val activity = remember(context) { context.findActivity() }
    val keyboardUp = WindowInsets.isImeVisible
    var panel by remember { mutableStateOf(false) }
    var network by remember { mutableStateOf(false) }
    var netCheck by remember { mutableStateOf(false) }
    val inPip = rememberInPictureInPicture(activity)
    val pipSupported = remember(activity) { pipSupported(activity) }
    val landscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    // 进远控页之前 App 的方向设置：点了“旋转屏幕”以后固定成横屏或竖屏，离开这一页还原
    val originalOrientation = remember(activity) { activity?.requestedOrientation ?: ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED }
    var orientation by remember { mutableStateOf<Int?>(null) }
    val controller = remember(activity) { activity?.window?.let { WindowCompat.getInsetsController(it, it.decorView) } }

    BackHandler { core.closeScreen() }
    // 全屏、不锁屏；离开时还原
    DisposableEffect(Unit) {
        controller?.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        controller?.hide(WindowInsetsCompat.Type.systemBars())
        screen.canvas.keepScreenOn = true
        onDispose {
            controller?.show(WindowInsetsCompat.Type.systemBars())
            screen.canvas.keepScreenOn = false
            screen.canvas.hideKeyboard()
            activity?.requestedOrientation = originalOrientation
        }
    }
    // 转屏、从小窗回来以后系统栏可能又冒出来，再藏一次
    LaunchedEffect(inPip, landscape) {
        if (!inPip) controller?.hide(WindowInsetsCompat.Type.systemBars())
    }
    LaunchedEffect(orientation) {
        activity?.requestedOrientation = orientation ?: originalOrientation
    }
    // 从后台回来：要一个关键帧
    LifecycleEventEffect(Lifecycle.Event.ON_RESUME) { screen.resume() }

    // 键盘收起了（或者进了小窗、不能操作了）：画面放回原来的位置
    val covered = keyboardUp && screen.canInput && !inPip
    LaunchedEffect(covered) { if (!covered) screen.canvas.setKeyboardTop(null) }

    Box(Modifier.fillMaxSize().background(Color.Black)) {
        AndroidView(
            factory = { (screen.canvas.parent as? ViewGroup)?.removeView(screen.canvas); screen.canvas },
            modifier = Modifier.fillMaxSize(),
        )
        // 小窗里只留画面：工具栏、面板、浮动按键都不要
        if (!inPip) {
            Status(core, screen)
            val live = screen.phase == RemoteScreen.Phase.Live && screen.hasVideo
            if (live && screen.viewOnly) ViewOnlyBadge()
            if (live && screen.canInput && !keyboardUp && (screen.mouseButtons || screen.keyMapping)) FloatingControls(screen)
            Box(Modifier.fillMaxSize().imePadding(), contentAlignment = Alignment.BottomCenter) {
                when {
                    keyboardUp && screen.canInput -> KeyBar(screen, Modifier.onGloballyPositioned { screen.canvas.setKeyboardTop(it.positionInWindow().y) })
                    else -> Toolbar(
                        core, screen, canLift = !(live && screen.canInput && (screen.mouseButtons || screen.keyMapping)),
                        onNetwork = { network = true }, onPanel = { panel = true },
                    )
                }
            }
        }
    }

    if (network && !inPip) NetworkSheet(core, screen, onCheck = { network = false; netCheck = true }) { network = false }
    if (netCheck && !inPip) NetCheckSheet(core) { netCheck = false }
    if (panel && !inPip) {
        ControlSheet(
            core, screen, pipSupported,
            onRotate = {
                // 竖着就固定成横屏，横着（不管是转过来的还是点出来的）就固定成竖屏
                orientation = if (landscape) ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT else ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            },
            onPip = {
                panel = false
                if (!enterPictureInPicture(activity, screen)) core.notices.tryEmit(t("这台手机不支持小窗"))
            },
            onDismiss = { panel = false },
        )
    }
}

/** 画面上面的提示：等同意、暂停、结束 */
@Composable
private fun Status(core: Core, screen: RemoteScreen) {
    when (val p = screen.phase) {
        RemoteScreen.Phase.Opening -> Card {
            Spinner(28.dp, Color.White)
            Text(t("等待对方同意…"), color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
            Text(t("对方电脑上会弹窗问要不要让你看、能不能操作。"), color = Hero.Muted, fontSize = 14.sp, textAlign = TextAlign.Center)
            HeroButton(t("取消"), { core.closeScreen() }, Modifier.fillMaxWidth())
        }
        RemoteScreen.Phase.Live -> {
            val note = screen.started?.controlNote
            if (!screen.hasVideo) {
                Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Spinner(36.dp, Color.White) }
            } else if (note != null && !screen.canControl) {
                Box(Modifier.fillMaxSize().statusBarsPadding().padding(top = 12.dp), contentAlignment = Alignment.TopCenter) {
                    Text(t("只能看，不能操作：{{reason}}", "reason" to tr(note)), color = Color.White, fontSize = 13.sp,
                        modifier = Modifier.padding(horizontal = 24.dp).clip(RoundedCornerShape(999.dp)).background(Color.Black.copy(alpha = 0.6f))
                            .padding(horizontal = 14.dp, vertical = 8.dp))
                }
            }
        }
        is RemoteScreen.Phase.Paused -> Card {
            Icon(Lucide.CirclePause, null, Modifier.size(32.dp), tint = Color.White)
            Text(if (p.relay) t("现在这条连接走的是中继，画面暂停") else t("正在找直连的路，画面暂停"),
                color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center)
            Text(t("远程画面只走直连，直连接通后自动接着放。"), color = Hero.Muted, fontSize = 14.sp, textAlign = TextAlign.Center)
        }
        is RemoteScreen.Phase.Closed -> if (screen.reconnecting) Card {
            Spinner(28.dp, Color.White)
            Text(t("正在重新连接…"), color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
            HeroButton(t("关闭"), { core.closeScreen() }, Modifier.fillMaxWidth(), kind = ButtonKind.Secondary)
        } else Card {
            Icon(Lucide.Monitor, null, Modifier.size(32.dp), tint = Color.White)
            Text(if (p.reason == null) t("远程画面已结束") else t("远程画面断开了"), color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
            p.reason?.let { Text(it, color = Hero.Muted, fontSize = 14.sp, textAlign = TextAlign.Center) }
            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                HeroButton(t("关闭"), { core.closeScreen() }, Modifier.weight(1f), kind = ButtonKind.Secondary)
                HeroButton(t("重新打开"), { core.reopenScreen() }, Modifier.weight(1f))
            }
        }
    }
}

@Composable
private fun Card(content: @Composable () -> Unit) {
    Box(Modifier.fillMaxSize().padding(24.dp), contentAlignment = Alignment.Center) {
        Column(
            Modifier.widthIn(max = 340.dp).clip(RoundedCornerShape(22.dp)).background(Hero.Surface.copy(alpha = 0.92f)).padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) { content() }
    }
}

/**
 * 平时的工具栏，固定在右下角：连接详情、操作、键盘。键盘在最右边，和弹出键盘后的“收起键盘”同一侧。
 * 几秒没碰就变淡，少挡画面；能上下拖，免得挡住对方屏幕的角（浮着鼠标键、按键映射时固定在底下，不然会压在一起）。
 * 不能操作（对方没允许、开了仅观看）时没有键盘
 */
@Composable
private fun Toolbar(core: Core, screen: RemoteScreen, canLift: Boolean, onNetwork: () -> Unit, onPanel: () -> Unit) {
    val live = screen.phase == RemoteScreen.Phase.Live && screen.hasVideo
    var lift by remember { mutableFloatStateOf(core.screenToolbarLift) }
    var dragging by remember { mutableStateOf(false) }
    var dimmed by remember { mutableStateOf(false) }
    // 每碰一下加一，重新数几秒
    var uses by remember { mutableIntStateOf(0) }
    var rtt by remember { mutableStateOf<ULong?>(null) }
    val alpha by animateFloatAsState(if (dimmed) 0.6f else 1f, label = "toolbar")

    LaunchedEffect(live, dragging, uses) {
        dimmed = false
        if (!live || dragging) return@LaunchedEffect
        delay(4000)
        dimmed = true
    }
    LaunchedEffect(live) {
        while (live) {
            rtt = core.connStats(screen.endpointId)?.path?.rttMs
            delay(2000)
        }
    }

    BoxWithConstraints(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.displayCutout).navigationBarsPadding(),
        contentAlignment = Alignment.BottomEnd,
    ) {
        val range = with(LocalDensity.current) { (maxHeight - 48.dp - 12.dp - 60.dp).toPx() }.coerceAtLeast(1f)
        val drag = rememberDraggableState { dy -> if (canLift) lift = (lift - dy / range).coerceIn(0f, 1f) }
        Row(
            Modifier.offset { IntOffset(0, if (canLift) -(lift * range).roundToInt() else 0) }
                .padding(end = 8.dp, bottom = 12.dp).alpha(alpha)
                .draggable(
                    drag, Orientation.Vertical, enabled = canLift,
                    onDragStarted = { dragging = true },
                    onDragStopped = { dragging = false; core.screenToolbarLift = lift },
                ),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            RoundButton(t("连接详情"), { uses++; onNetwork() }) { SignalBars(rtt, 20.dp) }
            RoundButton(t("操作"), { uses++; onPanel() }) { Icon(Lucide.SlidersHorizontal, null, Modifier.size(21.dp), tint = Color.White) }
            if (screen.canInput) {
                RoundButton(t("键盘"), { uses++; screen.canvas.showKeyboard() }) { Icon(Lucide.Keyboard, null, Modifier.size(21.dp), tint = Color.White) }
            }
        }
    }
}

/** 画面上浮着的圆按钮：半透明黑底，不抢画面；只放图标，读屏念 label */
@Composable
private fun RoundButton(label: String, onClick: () -> Unit, icon: @Composable () -> Unit) {
    Box(
        Modifier.size(48.dp).clip(CircleShape).background(Color.Black.copy(alpha = 0.55f)).border(1.dp, Color.White.copy(alpha = 0.14f), CircleShape)
            .clickable(role = Role.Button, onClick = onClick)
            .semantics { contentDescription = label },
        contentAlignment = Alignment.Center,
    ) { icon() }
}

// ---- 连接详情 ----

/** 延时分档，和桌面端一样：80 毫秒内好（4 格），200 以内一般（3 格），再高就差（2 格） */
private fun signalLevel(rtt: ULong?): Pair<Int, Color> = when {
    rtt == null -> 0 to Color.White
    rtt < 80u -> 4 to Hero.Success
    rtt < 200u -> 3 to Hero.Warning
    else -> 2 to Hero.Danger
}

/** 信号格：五格都画出来，没亮的淡一些 */
@Composable
private fun SignalBars(rtt: ULong?, size: Dp) {
    val (on, color) = signalLevel(rtt)
    Canvas(Modifier.size(size)) {
        val w = this.size.width / 12
        for (i in 0 until 5) {
            val x = this.size.width * (0.1f + 0.2f * i)
            val h = this.size.height * (0.06f + 0.19f * i)
            drawLine(
                if (i < on) color else Color.White.copy(alpha = 0.3f),
                Offset(x, this.size.height * 0.88f), Offset(x, this.size.height * 0.88f - h), strokeWidth = w, cap = StrokeCap.Round,
            )
        }
    }
}

private class NetSample(val at: Long, val stats: ConnStatsView)

/** 连接详情：和桌面端点开线路按钮看到的一样。开着时每秒取一次，用前后两次的差算带宽和丢包率 */
@Composable
private fun NetworkSheet(core: Core, screen: RemoteScreen, onCheck: () -> Unit, onDismiss: () -> Unit) {
    var now by remember { mutableStateOf<NetSample?>(null) }
    var before by remember { mutableStateOf<NetSample?>(null) }
    LaunchedEffect(Unit) {
        while (true) {
            // 断着的时候留着最后一次的数
            core.connStats(screen.endpointId)?.let { s ->
                // 重连以后从头计数，不能和断开前的比
                before = now?.takeIf { it.stats.recvBytes <= s.recvBytes && it.stats.sentBytes <= s.sentBytes && it.stats.sentPackets <= s.sentPackets }
                now = NetSample(SystemClock.elapsedRealtime(), s)
            }
            delay(1000)
        }
    }
    val stats = now?.stats
    val rtt = stats?.path?.rttMs
    HeroSheet(onDismiss = onDismiss, title = t("连接详情")) {
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState())) {
            SheetGroup {
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    SignalBars(rtt, 22.dp)
                    Text(t("网络延时"), color = Hero.Foreground, fontSize = 16.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
                    Text(rtt?.let { "$it ms" } ?: "—", color = signalLevel(rtt).second, fontSize = 21.sp, fontWeight = FontWeight.SemiBold)
                }
                InfoRow(t("带宽占用"), netSpeed(before, now) ?: t("统计中…"))
                InfoRow(t("丢包率"), netLoss(before?.stats, stats) ?: t("统计中…"))
            }
            SheetLabel(t("画面"))
            SheetGroup {
                InfoRow(t("分辨率"), screen.video?.let { "${it.width} × ${it.height}" } ?: "—", divider = false)
                InfoRow(t("帧率"), screen.stats?.let { t("{{fps}} 帧/秒", "fps" to it.fps.toInt()) } ?: "—")
                InfoRow(t("码率上限"), screen.stats?.let { "%.1f Mbps".format(it.bitrate.toDouble() / 1_000_000) } ?: "—")
                InfoRow(t("视频通道"), screen.stats?.let { if (it.webrtc) "WebRTC" else "QUIC" } ?: "—")
                InfoRow(t("编码"), screen.video?.let { if (it.codec == ScreenCodec.H265) "H.265" else "H.264" } ?: "—")
            }
            SheetLabel(t("网络"))
            SheetGroup {
                InfoRow(t("线路"), netPath(stats), divider = false)
                InfoRow(t("加密"), t("QUIC · TLS 1.3 端到端"))
                InfoRow(t("对方地址"), netHost(stats?.remote) ?: "—")
                InfoRow(t("本机地址"), netLocal(stats) ?: "—")
            }
            Spacer(Modifier.height(12.dp))
            SheetGroup {
                InfoRow(t("对方版本"), stats?.let { it.version ?: t("0.1.4 以前的版本") } ?: "—", divider = false)
                InfoRow(t("对方系统"), stats?.os ?: platformName(screen.platform))
            }
            Spacer(Modifier.height(12.dp))
            SheetGroup { SheetAction(Lucide.Activity, t("检测手机的网络"), onCheck) }
        }
    }
}

private fun platformName(p: String): String =
    mapOf("macos" to "macOS", "windows" to "Windows", "linux" to "Linux")[p] ?: p

@Composable
internal fun InfoRow(label: String, value: String, divider: Boolean = true, color: Color = Hero.Muted) {
    if (divider) GroupDivider()
    Row(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 11.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Text(label, color = Hero.Foreground, fontSize = 14.5.sp)
        SelectionContainer(Modifier.weight(1f)) {
            Text(value, color = color, fontSize = 14.5.sp, textAlign = TextAlign.End, modifier = Modifier.fillMaxWidth())
        }
    }
}

private fun netSpeed(before: NetSample?, now: NetSample?): String? {
    if (before == null || now == null) return null
    val seconds = ((now.at - before.at) / 1000.0).coerceAtLeast(0.001)
    val up = netRate((now.stats.sentBytes - before.stats.sentBytes).toDouble() / seconds)
    val down = netRate((now.stats.recvBytes - before.stats.recvBytes).toDouble() / seconds)
    return "↑ $up  ↓ $down"
}

private fun netRate(bytesPerSecond: Double): String {
    val bits = bytesPerSecond * 8
    return when {
        bits < 1000 -> "${bits.toInt()} bps"
        bits < 1_000_000 -> (if (bits < 10_000) "%.1f kbps" else "%.0f kbps").format(bits / 1000)
        else -> "%.1f Mbps".format(bits / 1_000_000)
    }
}

/** 这一秒发得够多就按这一秒算，发得少就看从连上到现在的 */
private fun netLoss(b: ConnStatsView?, s: ConnStatsView?): String? {
    if (s == null) return null
    val sent = if (b != null) (s.sentPackets - b.sentPackets).toLong() else 0L
    val ratio = when {
        b != null && sent >= 20 -> (s.lostPackets.toDouble() - b.lostPackets.toDouble()) / sent
        s.sentPackets > 0u -> s.lostPackets.toDouble() / s.sentPackets.toDouble()
        else -> 0.0
    }
    return "%.1f%%".format(ratio.coerceAtLeast(0.0) * 100)
}

private fun netPath(s: ConnStatsView?): String = when {
    s == null -> "—"
    s.hop -> t("好友跳转")
    else -> when (s.path.kind) {
        PathKind.IPV6 -> t("IPv6 直连")
        PathKind.IPV4 -> t("IPv4 直连")
        PathKind.RELAY -> t("中继")
        PathKind.LOCAL -> t("本机")
        PathKind.UNKNOWN -> t("连接中")
    }
}

private fun netLocal(s: ConnStatsView?): String? {
    if (s == null) return null
    if (s.hop) return t("经信任好友加密跳转")
    if (s.path.kind == PathKind.RELAY) return t("经中继，不直连")
    val local = s.local ?: return null
    // 内网地址对方看不到，把公网的也带上
    val pub = s.publicV4
    return if (pub != null && isPrivateV4(local)) t("{{publicV4}}（内网 {{local}}）", "publicV4" to pub, "local" to local) else local
}

private fun isPrivateV4(ip: String): Boolean {
    val p = ip.split(".").mapNotNull { it.toIntOrNull() }
    if (p.size != 4) return false
    return p[0] == 10 || p[0] == 127 || (p[0] == 192 && p[1] == 168) || (p[0] == 172 && p[1] in 16..31) ||
        (p[0] == 169 && p[1] == 254) || (p[0] == 100 && p[1] in 64..127)
}

/** “[240e::1]:7788”“1.2.3.4:5678”只留 IP；中继地址只留主机名 */
private fun netHost(addr: String?): String? = when {
    addr == null || addr.startsWith("hop") -> null
    addr.startsWith("http") -> relayHost(addr).trimEnd('.')
    addr.startsWith("[") -> addr.drop(1).substringBefore("]")
    else -> addr.substringBefore(":")
}

/** 开了仅观看：画面左上角一个小标记，免得以为卡了 */
@Composable
private fun ViewOnlyBadge() {
    Box(
        Modifier.fillMaxSize().statusBarsPadding().windowInsetsPadding(WindowInsets.displayCutout).padding(12.dp),
        contentAlignment = Alignment.TopStart,
    ) {
        Row(
            Modifier.clip(RoundedCornerShape(999.dp)).background(Color.Black.copy(alpha = 0.6f)).padding(horizontal = 10.dp, vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Icon(Lucide.Eye, null, Modifier.size(14.dp), tint = Color.White)
            Text(t("仅观看"), color = Color.White, fontSize = 12.sp)
        }
    }
}

// ---- 浮动鼠标键、按键映射 ----

/**
 * 画面上浮着的鼠标左右键、滚轮条和游戏按键，都在工具栏上方。
 * 只开鼠标键：左键左下、右键右下、滚轮条贴右边；开了按键映射：WASD 左下，其余键右下，鼠标左右键并到右下那一组的最上面，
 * 滚轮条不放（右边位置让给按键）。
 */
@Composable
private fun FloatingControls(screen: RemoteScreen) {
    Box(
        Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.displayCutout).navigationBarsPadding()
            .padding(start = 16.dp, end = 16.dp, top = 16.dp, bottom = 76.dp),
    ) {
        if (screen.keyMapping) {
            DirectionKeys(screen, Modifier.align(Alignment.BottomStart))
            Column(
                Modifier.align(Alignment.BottomEnd),
                horizontalAlignment = Alignment.End,
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                if (screen.mouseButtons) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        MouseKey(screen, ScreenMouseButton.LEFT)
                        MouseKey(screen, ScreenMouseButton.RIGHT)
                    }
                }
                ActionKeys(screen)
            }
        } else {
            MouseKey(screen, ScreenMouseButton.LEFT, Modifier.align(Alignment.BottomStart))
            MouseKey(screen, ScreenMouseButton.RIGHT, Modifier.align(Alignment.BottomEnd))
            WheelStrip(screen, Modifier.align(Alignment.CenterEnd))
        }
    }
}

/** W 在上，A S D 在下，排成方向键 */
@Composable
private fun DirectionKeys(screen: RemoteScreen, modifier: Modifier) {
    Column(modifier, horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        GameKey(screen, "W", "KeyW")
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            GameKey(screen, "A", "KeyA")
            GameKey(screen, "S", "KeyS")
            GameKey(screen, "D", "KeyD")
        }
    }
}

/** 右下那一组：Esc Q E / R F Shift / 空格。三个一行，竖屏时和左边的 WASD 也碰不到 */
@Composable
private fun ActionKeys(screen: RemoteScreen) {
    Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            GameKey(screen, "Esc", "Escape")
            GameKey(screen, "Q", "KeyQ")
            GameKey(screen, "E", "KeyE")
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            GameKey(screen, "R", "KeyR")
            GameKey(screen, "F", "KeyF")
            GameKey(screen, "⇧", "ShiftLeft", label = "Shift")
        }
        GameKey(screen, t("空格"), "Space", width = 160.dp)
    }
}

@Composable
private fun GameKey(screen: RemoteScreen, text: String, code: String, label: String = text, width: Dp = 48.dp) {
    HoldKey(screen, label, width = width, height = 48.dp, text = text, onDown = { screen.keyDown(code) }, onUp = { screen.keyUp(code) })
}

@Composable
private fun MouseKey(screen: RemoteScreen, button: ScreenMouseButton, modifier: Modifier = Modifier) {
    val left = button == ScreenMouseButton.LEFT
    HoldKey(
        screen, if (left) t("左键") else t("右键"), modifier, width = 56.dp, height = 56.dp,
        icon = if (left) Lucide.MouseLeft else Lucide.MouseRight,
        onDown = { screen.mouseButton(button, true) }, onUp = { screen.mouseButton(button, false) },
    )
}

/**
 * 按住才算按着的圆键：手指按下发按下，抬起（或手指滑走、这个键被收起）发松开。每个键自己收自己的手指，几个键能一起按（W + Shift）。
 * 不用 clickable：它要等抬手才算一次点击，按住拖、按住跑都做不到。
 */
@Composable
private fun HoldKey(
    screen: RemoteScreen,
    label: String,
    modifier: Modifier = Modifier,
    width: Dp,
    height: Dp,
    text: String = label,
    icon: ImageVector? = null,
    onDown: () -> Unit,
    onUp: () -> Unit,
) {
    var pressed by remember { mutableStateOf(false) }
    val down by rememberUpdatedState(onDown)
    val up by rememberUpdatedState(onUp)
    val shape = RoundedCornerShape(50)
    Box(
        modifier.size(width, height).canvasOverlay(screen).clip(shape)
            .background(if (pressed) Hero.Accent.copy(alpha = 0.6f) else Color.Black.copy(alpha = 0.42f))
            .border(1.dp, Color.White.copy(alpha = if (pressed) 0.5f else 0.18f), shape)
            .semantics {
                contentDescription = label
                role = Role.Button
            }
            .pointerInput(Unit) {
                awaitEachGesture {
                    val first = awaitFirstDown(requireUnconsumed = false)
                    first.consume()
                    pressed = true
                    down()
                    try {
                        do {
                            val event = awaitPointerEvent()
                            event.changes.forEach { it.consume() }
                        } while (event.changes.any { it.id == first.id && it.pressed })
                    } finally {
                        pressed = false
                        up()
                    }
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        if (icon != null) Icon(icon, null, Modifier.size(24.dp), tint = Color.White)
        else Text(text, color = Color.White, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, fontFamily = Hero.Mono, maxLines = 1)
    }
}

/** 竖着的滚轮条：手指在条上往上拖就往上滚，往下拖往下滚 */
@Composable
private fun WheelStrip(screen: RemoteScreen, modifier: Modifier) {
    val shape = RoundedCornerShape(50)
    val label = t("滚轮")
    Box(
        modifier.size(40.dp, 150.dp).canvasOverlay(screen).clip(shape)
            .background(Color.Black.copy(alpha = 0.42f))
            .border(1.dp, Color.White.copy(alpha = 0.18f), shape)
            .semantics { contentDescription = label }
            .pointerInput(screen) {
                detectVerticalDragGestures { change, dy ->
                    change.consume()
                    // 按位移放大一点：拖一小段就能滚过一屏
                    screen.wheel(dy / density * 4.0)
                }
            },
        contentAlignment = Alignment.Center,
    ) { Icon(Lucide.ChevronsUpDown, null, Modifier.size(20.dp), tint = Color.White.copy(alpha = 0.8f)) }
}

/**
 * 把这个浮动按钮的位置告诉画面：Compose 会把按在按钮上的手指也塞给画面那个 View，画面按这些位置把它们去掉，
 * 免得“左手按住左键、右手在画面上滑”被当成两指缩放
 */
@Composable
private fun Modifier.canvasOverlay(screen: RemoteScreen): Modifier {
    val key = remember { Any() }
    DisposableEffect(screen, key) { onDispose { screen.canvas.setOverlay(key, null) } }
    return onGloballyPositioned { c ->
        val b = c.boundsInWindow()
        screen.canvas.setOverlay(key, RectF(b.left, b.top, b.right, b.bottom))
    }
}

// ---- “操作”面板 ----

/** “操作”半屏面板：常用、操作、画面、快捷键。开关都存在 RemoteScreen 里，关了面板还在 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun ControlSheet(
    core: Core,
    screen: RemoteScreen,
    pipSupported: Boolean,
    onRotate: () -> Unit,
    onPip: () -> Unit,
    onDismiss: () -> Unit,
) {
    val can = screen.canInput
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = rememberModalBottomSheetState(),
        containerColor = Hero.Surface,
        contentColor = Hero.Foreground,
        // 遮罩淡一点：面板开着也能看见后面的画面
        scrimColor = Color.Black.copy(alpha = 0.4f),
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        dragHandle = {
            Box(Modifier.padding(top = 8.dp, bottom = 12.dp).size(38.dp, 5.dp).clip(RoundedCornerShape(3.dp)).background(Hero.Foreground.copy(alpha = 0.22f)))
        },
    ) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(start = 16.dp, end = 16.dp, bottom = 18.dp).navigationBarsPadding(),
        ) {
            Text(screen.name, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center, maxLines = 1,
                overflow = TextOverflow.Ellipsis, modifier = Modifier.fillMaxWidth().padding(bottom = 14.dp))

            // 常用
            Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                QuickTile(Lucide.LogOut, t("退出远控")) {
                    onDismiss()
                    core.closeScreen()
                }
                QuickTile(Lucide.RotateCwSquare, t("旋转屏幕"), onClick = onRotate)
                QuickTile(
                    if (screen.audioOn) Lucide.Volume2 else Lucide.VolumeX, t("声音"),
                    active = screen.audioOn, enabled = screen.hasAudio,
                ) { screen.changeAudio(!screen.audioOn) }
                if (screen.canControl) {
                    QuickTile(Lucide.Eye, t("仅观看"), active = screen.viewOnly) { screen.changeViewOnly(!screen.viewOnly) }
                } else {
                    // 对方没允许操作：本来就只能看，锁着点不动
                    QuickTile(Lucide.Lock, t("仅观看"), active = true, enabled = false, onClick = null)
                }
                QuickTile(Lucide.PictureInPicture2, t("小窗"), enabled = pipSupported) {
                    if (pipSupported) onPip() else core.notices.tryEmit(t("这台手机不支持小窗"))
                }
            }

            // 操作
            SheetLabel(t("操作"))
            SheetGroup {
                ToggleRow(Lucide.Gamepad2, t("启用按键映射"), screen.keyMapping, enabled = can) { screen.keyMapping = it }
                GroupDivider()
                Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    RowLabel(Lucide.MousePointer2, t("触控方式"), enabled = can)
                    Segmented(
                        listOf(PointerMode.TOUCH to t("屏幕触控"), PointerMode.TRACKPAD to t("鼠标指针")),
                        screen.mode, enabled = can,
                    ) { m ->
                        if (m != screen.mode) {
                            screen.mode = m
                            core.notices.tryEmit(
                                if (m == PointerMode.TRACKPAD) t("触控板模式：手指滑动挪指针，点一下点在指针上")
                                else t("直接点模式：手指点哪儿就点哪儿"),
                            )
                        }
                    }
                }
                GroupDivider()
                ToggleRow(Lucide.MousePointerClick, t("显示鼠标按键"), screen.mouseButtons, enabled = can) { screen.mouseButtons = it }
            }

            // 画面
            SheetLabel(t("画面"))
            SheetGroup {
                Column(Modifier.fillMaxWidth().padding(horizontal = 14.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    RowLabel(Lucide.Monitor, t("画质"))
                    Segmented(
                        listOf(ScreenQuality.SHARP, ScreenQuality.BALANCED, ScreenQuality.SMOOTH).map { it to qualityName(it) },
                        screen.quality,
                    ) { q -> if (q != screen.quality) screen.changeQuality(q) }
                    Text(qualityNote(screen.quality), color = Hero.Muted, fontSize = 12.5.sp)
                }
                val displays = screen.started?.displays.orEmpty()
                if (displays.size > 1) {
                    GroupDivider()
                    Column(Modifier.fillMaxWidth().padding(horizontal = 4.dp, vertical = 6.dp)) {
                        Text(t("屏幕"), color = Hero.Muted, fontSize = 12.5.sp, modifier = Modifier.padding(start = 10.dp, top = 4.dp))
                        displays.forEach { d ->
                            SheetAction(if (d.id == screen.display) Lucide.Check else Lucide.Monitor, d.name, { screen.switchDisplay(d.id) })
                        }
                    }
                }
                screen.stats?.let { s ->
                    GroupDivider()
                    Text("${s.fps} fps · ${"%.1f".format(s.bitrate.toDouble() / 1_000_000)} Mbps · ${if (s.webrtc) "WebRTC" else "QUIC"}", color = Hero.Muted, fontSize = 12.5.sp,
                        fontFamily = Hero.Mono, modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp))
                }
            }

            // 快捷键：按对方系统换修饰键（见 RemoteScreen.keysFor）
            SheetLabel(t("快捷键"))
            val shortcuts = listOf(
                Triple(Lucide.Copy, t("复制"), Shortcut.COPY),
                Triple(Lucide.ClipboardPaste, t("粘贴"), Shortcut.PASTE),
                Triple(Lucide.Undo2, t("撤销"), Shortcut.UNDO),
                Triple(Lucide.SquareDashedText, t("全选"), Shortcut.SELECT_ALL),
                Triple(Lucide.LayoutGrid, t("展开所有窗口"), Shortcut.SHOW_ALL_WINDOWS),
                Triple(Lucide.Monitor, t("显示桌面"), Shortcut.SHOW_DESKTOP),
                Triple(Lucide.ArrowLeftRight, t("切换应用"), Shortcut.SWITCH_APP),
                Triple(Lucide.Lock, t("锁屏"), Shortcut.LOCK_SCREEN),
                Triple(Lucide.Activity, if (screen.isMac) t("强制退出") else t("任务管理器"), Shortcut.TASK_MANAGER),
            )
            shortcuts.chunked(4).forEach { row ->
                Row(Modifier.fillMaxWidth().padding(bottom = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    row.forEach { (icon, label, shortcut) ->
                        QuickTile(icon, label, Modifier.weight(1f), enabled = can, onClick = if (can) ({ screen.press(shortcut) }) else null)
                    }
                    repeat(4 - row.size) { Spacer(Modifier.weight(1f)) }
                }
            }
        }
    }
}

/** 面板里的方块按钮：图标 + 一行字。active 是开着的开关（蓝），enabled 为假时置灰 */
@Composable
private fun QuickTile(
    icon: ImageVector,
    label: String,
    modifier: Modifier = Modifier.width(78.dp),
    active: Boolean = false,
    enabled: Boolean = true,
    onClick: (() -> Unit)?,
) {
    val shape = RoundedCornerShape(16.dp)
    val base = if (active) Hero.Accent else Hero.Foreground
    val color = if (enabled) base else base.copy(alpha = 0.4f)
    Column(
        modifier.clip(shape).background(if (active) Hero.AccentSoft else Hero.Tile)
            .then(if (onClick != null) Modifier.clickable(role = Role.Button, onClick = onClick) else Modifier)
            .semantics { selected = active }
            .padding(horizontal = 4.dp, vertical = 12.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        Icon(icon, null, Modifier.size(22.dp), tint = color)
        Text(label, color = color, fontSize = 12.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, textAlign = TextAlign.Center)
    }
}

/** 面板里的一组：底色比面板亮一点（Hero 的 Group 和面板同色，放在面板里看不出来） */
@Composable
internal fun SheetGroup(content: @Composable ColumnScope.() -> Unit) {
    Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(Hero.SurfaceSecondary), content = content)
}

/** 一行开关：整行都能点 */
@Composable
private fun ToggleRow(icon: ImageVector, title: String, checked: Boolean, enabled: Boolean, onChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().toggleable(value = checked, enabled = enabled, role = Role.Switch, onValueChange = onChange)
            .padding(horizontal = 14.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        RowLabel(icon, title, enabled, Modifier.weight(1f))
        Switch(
            checked = checked,
            onCheckedChange = null,
            enabled = enabled,
            colors = SwitchDefaults.colors(
                checkedThumbColor = Color.White,
                checkedTrackColor = Hero.Accent,
                checkedBorderColor = Hero.Accent,
                uncheckedThumbColor = Hero.Muted,
                uncheckedTrackColor = Hero.Default,
                uncheckedBorderColor = Hero.Foreground.copy(alpha = 0.16f),
            ),
        )
    }
}

@Composable
private fun RowLabel(icon: ImageVector, title: String, enabled: Boolean = true, modifier: Modifier = Modifier) {
    Row(modifier, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        Icon(icon, null, Modifier.size(20.dp), tint = if (enabled) Hero.Muted else Hero.Muted.copy(alpha = 0.45f))
        Text(title, color = if (enabled) Hero.Foreground else Hero.Foreground.copy(alpha = 0.45f), fontSize = 15.5.sp)
    }
}

/** 分段选择（系统的 SegmentedButton，配色换成 Hero 的），选中的不打勾 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun <T> Segmented(options: List<Pair<T, String>>, selected: T, enabled: Boolean = true, onSelect: (T) -> Unit) {
    SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
        options.forEachIndexed { i, (value, label) ->
            SegmentedButton(
                selected = value == selected,
                onClick = { onSelect(value) },
                shape = SegmentedButtonDefaults.itemShape(index = i, count = options.size),
                enabled = enabled,
                colors = SegmentedButtonDefaults.colors(
                    activeContainerColor = Hero.AccentSoft,
                    activeContentColor = Hero.Accent,
                    activeBorderColor = Hero.Accent.copy(alpha = 0.5f),
                    inactiveContainerColor = Color.Transparent,
                    inactiveContentColor = Hero.Foreground,
                    inactiveBorderColor = Hero.Foreground.copy(alpha = 0.16f),
                ),
                icon = {},
                label = { Text(label, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis) },
            )
        }
    }
}

/** 按键条里能滑的键有几个、一个多大 */
private const val BAR_KEYS = 11
private val KEY_SIZE = 46.dp

/**
 * 键盘弹着时的按键条：手机键盘上没有的键。修饰键按一下粘住，下一个键或点击带上它。
 * 一个个圆按钮，和底部工具栏一样；“收起键盘”最常用，固定在最右边。
 * 左边的键能横着滑，哪边还有没露出来的，哪边渐隐，后面不垫底色
 */
@Composable
private fun KeyBar(screen: RemoteScreen, modifier: Modifier = Modifier) {
    Row(modifier.fillMaxWidth().height(56.dp).padding(end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
        ScrollKeys(screen, Modifier.weight(1f))
        Key(t("收起键盘"), Lucide.KeyboardOff) { screen.canvas.hideKeyboard() }
    }
}

@Composable
private fun ScrollKeys(screen: RemoteScreen, modifier: Modifier) {
    val scroll = rememberScrollState()
    BoxWithConstraints(modifier) {
        // 横屏放得下就把间距摊开，放不下就紧着排、横着滑
        val gap = ((maxWidth - 14.dp - KEY_SIZE * BAR_KEYS) / (BAR_KEYS - 1)).coerceIn(6.dp, 20.dp)
        Row(
            Modifier.fadeEdges(scroll).horizontalScroll(scroll).padding(start = 8.dp, end = 6.dp),
            horizontalArrangement = Arrangement.spacedBy(gap),
        ) {
            Key("Esc") { screen.tapKey("Escape") }
            Key("Tab") { screen.tapKey("Tab") }
            ModKey("Ctrl", "ControlLeft", screen)
            ModKey(if (screen.isMac) "⌥" else "Alt", "AltLeft", screen)
            ModKey(if (screen.isMac) "⌘" else "Win", "MetaLeft", screen)
            ModKey("⇧", "ShiftLeft", screen)
            Key("←", Lucide.ArrowLeft) { screen.tapKey("ArrowLeft") }
            Key("↑", Lucide.ArrowUp) { screen.tapKey("ArrowUp") }
            Key("↓", Lucide.ArrowDown) { screen.tapKey("ArrowDown") }
            Key("→", Lucide.ArrowRight) { screen.tapKey("ArrowRight") }
            Key(t("删除"), Lucide.Delete) { screen.tapKey("Delete") }
        }
    }
}

/** 哪边还有没露出来的，哪边渐隐：先画到单独一层，再用渐变把边上擦淡，底下的画面照样透出来 */
private fun Modifier.fadeEdges(scroll: ScrollState): Modifier =
    graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }.drawWithContent {
        drawContent()
        val w = 28.dp.toPx()
        if (scroll.canScrollBackward) {
            drawRect(Brush.horizontalGradient(listOf(Color.Transparent, Color.Black), endX = w), size = Size(w, size.height), blendMode = BlendMode.DstIn)
        }
        if (scroll.canScrollForward) {
            drawRect(
                Brush.horizontalGradient(listOf(Color.Black, Color.Transparent), startX = size.width - w, endX = size.width),
                topLeft = Offset(size.width - w, 0f), size = Size(w, size.height), blendMode = BlendMode.DstIn,
            )
        }
    }

@Composable
private fun ModKey(label: String, code: String, screen: RemoteScreen) {
    Key(label, active = code in screen.modifiers) { screen.toggleModifier(code) }
}

/** 一个圆键：有图标画图标（读屏念 label），没有就写 label；粘住的修饰键是主题色。不抢焦点，键盘不会收起 */
@Composable
private fun Key(label: String, icon: ImageVector? = null, active: Boolean = false, onClick: () -> Unit) {
    val source = remember { MutableInteractionSource() }
    val pressed by source.collectIsPressedAsState()
    val fill = when {
        active -> Hero.Accent
        pressed -> Color(0xFF4A4A4F)
        else -> Color.Black.copy(alpha = 0.55f)
    }
    Box(
        Modifier.size(KEY_SIZE).clip(CircleShape).background(fill).border(1.dp, Color.White.copy(alpha = 0.14f), CircleShape)
            .clickable(interactionSource = source, indication = null, role = Role.Button, onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (icon != null) Icon(icon, label, Modifier.size(19.dp), tint = Color.White)
        else Text(label, color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.Medium, maxLines = 1)
    }
}

@Composable
internal fun SheetLabel(text: String) {
    Text(text, color = Hero.Muted, fontSize = 13.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(start = 4.dp, top = 20.dp, bottom = 8.dp))
}

fun qualityName(q: ScreenQuality): String = when (q) {
    ScreenQuality.SHARP -> t("清晰")
    ScreenQuality.BALANCED -> t("均衡")
    ScreenQuality.SMOOTH -> t("流畅")
}

private fun qualityNote(q: ScreenQuality): String = when (q) {
    ScreenQuality.SHARP -> t("原始分辨率，看小字")
    ScreenQuality.BALANCED -> t("最高 1080p")
    ScreenQuality.SMOOTH -> t("720p、30 帧，网差时用")
}

// ---- 小窗（画中画） ----

/** 系统能不能画中画：安卓 8 以上，而且厂商没关掉 */
private fun pipSupported(activity: Activity?): Boolean =
    activity != null && Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
        activity.packageManager.hasSystemFeature(PackageManager.FEATURE_PICTURE_IN_PICTURE)

/** 进小窗：窗口比例和画面一样（系统只认 1:2.39 到 2.39:1 之间，超出的按 2.3 算，离边界留点余量） */
private fun enterPictureInPicture(activity: Activity?, screen: RemoteScreen): Boolean {
    if (activity == null || Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return false
    val w = screen.canvas.videoWidth.coerceAtLeast(1)
    val h = screen.canvas.videoHeight.coerceAtLeast(1)
    val ratio = w.toFloat() / h
    val aspect = when {
        ratio > 2.3f -> Rational(23, 10)
        ratio < 1 / 2.3f -> Rational(10, 23)
        else -> Rational(w, h)
    }
    return try {
        activity.enterPictureInPictureMode(PictureInPictureParams.Builder().setAspectRatio(aspect).build())
    } catch (_: Exception) {
        false
    }
}

/** 现在是不是在小窗里：进出小窗时 Activity 不重建（Manifest 的 configChanges），靠监听拿到 */
@Composable
private fun rememberInPictureInPicture(activity: Activity?): Boolean {
    var inPip by remember { mutableStateOf(activity?.isInPictureInPictureMode == true) }
    DisposableEffect(activity) {
        val owner = activity as? ComponentActivity
        val listener = Consumer<PictureInPictureModeChangedInfo> { inPip = it.isInPictureInPictureMode }
        owner?.addOnPictureInPictureModeChangedListener(listener)
        onDispose { owner?.removeOnPictureInPictureModeChangedListener(listener) }
    }
    return inPip
}

private fun Context.findActivity(): Activity? {
    var c: Context? = this
    while (c is ContextWrapper) {
        if (c is Activity) return c
        c = c.baseContext
    }
    return null
}
