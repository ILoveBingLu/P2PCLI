package io.github.ilovebinglu.p2pcli

import android.Manifest
import android.annotation.SuppressLint
import android.app.Application
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.os.PowerManager
import android.os.SystemClock
import android.provider.OpenableColumns
import android.provider.Settings
import io.github.ilovebinglu.p2pcli.screen.RemoteScreen
import io.github.ilovebinglu.p2pcli.terminal.RemoteTerminal
import io.github.ilovebinglu.p2pcli.terminal.errorText
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.p2pcli_mobile.AgentControlView
import uniffi.p2pcli_mobile.AgentState
import uniffi.p2pcli_mobile.AppListener
import uniffi.p2pcli_mobile.ConnStatsView
import uniffi.p2pcli_mobile.Connected
import uniffi.p2pcli_mobile.DeviceView
import uniffi.p2pcli_mobile.DirListingView
import uniffi.p2pcli_mobile.InstalledAgentView
import uniffi.p2pcli_mobile.FileRequestView
import uniffi.p2pcli_mobile.MobileConfig
import uniffi.p2pcli_mobile.MobileRelay
import uniffi.p2pcli_mobile.MobileRelayPool
import uniffi.p2pcli_mobile.MobileRelayProbe
import uniffi.p2pcli_mobile.MobileSettings
import uniffi.p2pcli_mobile.SettingsView
import uniffi.p2pcli_mobile.Overview
import uniffi.p2pcli_mobile.P2p
import uniffi.p2pcli_mobile.NetCheck
import uniffi.p2pcli_mobile.P2pException
import uniffi.p2pcli_mobile.PairInfo
import uniffi.p2pcli_mobile.RejectReason
import uniffi.p2pcli_mobile.SessionShareView
import uniffi.p2pcli_mobile.SessionView
import uniffi.p2pcli_mobile.ShareLinkView
import uniffi.p2pcli_mobile.TransferView
import uniffi.p2pcli_mobile.isShareLink
import java.io.File

/** 主底栏的三个标签页：设备、会话、设置 */
enum class MainTab { DEVICES, SESSIONS, SETTINGS }

/** 一层一层进的页面 */
sealed interface Screen {
    data object Home : Screen
    data class Device(val endpointId: String) : Screen
    data class Term(val key: Int) : Screen
    data object Settings : Screen
    /** 中继页：从设置页点进来 */
    data object Relays : Screen
    /** 权限页：从设置页点进来 */
    data object Permissions : Screen
    /** 关于页：从设置页点进来 */
    data object About : Screen
    /** 扫码页：全屏盖在最上面，宽屏时也一样 */
    data object Scan : Screen
}

sealed interface StartState {
    data object Starting : StartState
    data object Ready : StartState
    data class Failed(val message: String) : StartState
}

/** Core.connecting 是它时：正在打开别人分享的会话，还不知道是哪台设备 */
const val CONNECTING_SHARE = "share"

/** 这台设备只能用分享来的会话：连着的看这条连接，没连着的看记住的 */
fun limitedDevice(conns: Map<String, Connected>, overview: Overview?, endpointId: String): Boolean =
    conns[endpointId]?.limited ?: (overview?.devices?.firstOrNull { it.endpointId == endpointId }?.limited == true)

/** 一台设备的会话列表；list 为空是还没读到 */
data class SessionsState(val list: List<SessionView>? = null, val error: String? = null)

/** 一条连接上检测到的命令行 AI；list 为空是还没检测完 */
data class AgentsState(val list: List<InstalledAgentView>? = null, val error: String? = null, val scanning: Boolean = false)

/** 连接面板：新连一台设备，或者连某台设备时要填密码 */
data class ConnectPrompt(
    /** 已知是哪台设备（从列表里点的）；手输设备码时是空 */
    val endpointId: String? = null,
    val name: String? = null,
    /** 已知的设备码或公钥；手输时用户自己填 */
    val target: String = "",
    val error: String? = null,
)

/**
 * 整个 App 的状态和操作，进程活着就一直在（转屏、切到后台再回来都不丢连接）。
 * Rust 那边的接口都在这里调；界面只读这里的状态、调这里的方法。
 */
class Core(private val app: Application) : AppListener {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    @Volatile
    private var p2p: P2p? = null

    val start = MutableStateFlow<StartState>(StartState.Starting)
    val overview = MutableStateFlow<Overview?>(null)
    val transfers = MutableStateFlow<List<TransferView>>(emptyList())
    /** 连着的设备：公钥 → 连接 */
    val conns = MutableStateFlow<Map<String, Connected>>(emptyMap())
    /** 各设备的会话列表：公钥 → 列表 */
    val sessions = MutableStateFlow<Map<String, SessionsState>>(emptyMap())
    /** 各连接上装了的 AI：连接编号 → 检测结果（被控端还有五分钟缓存） */
    val agents = MutableStateFlow<Map<ULong, AgentsState>>(emptyMap())
    val terms = MutableStateFlow<List<RemoteTerminal>>(emptyList())
    /** 正在看的远程画面（全屏盖在最上面） */
    val screen = MutableStateFlow<RemoteScreen?>(null)
    val tab = MutableStateFlow(MainTab.DEVICES)
    val stack = MutableStateFlow<List<Screen>>(listOf(Screen.Home))
    private var pendingSession: Pair<String, String>? = null
    /** 从别的 App 点进来的会话分享链接：先问一句，确认了才连 */
    val incomingShare = MutableStateFlow<String?>(null)
    /** 正在连哪台设备（公钥）；手输设备码时是 "new"，打开分享链接时是 CONNECTING_SHARE */
    val connecting = MutableStateFlow<String?>(null)
    /** 正在连的设备叫什么：扫码连的新设备列表里还没有，首页顶上显示一张卡片 */
    val connectingName = MutableStateFlow<String?>(null)
    val prompt = MutableStateFlow<ConnectPrompt?>(null)
    val fileRequest = MutableStateFlow<FileRequestView?>(null)
    /** 设置页显示的；打开设置页时读 */
    val settings = MutableStateFlow<SettingsView?>(null)
    val savingSettings = MutableStateFlow(false)
    /** 中继页显示的：自己的、共享来的、官方保底开没开；打开设置页、中继页时读 */
    val relayPool = MutableStateFlow<MobileRelayPool?>(null)
    /** 测速结果：按 relayKey(地址) 存 */
    val relayProbes = MutableStateFlow<Map<String, MobileRelayProbe>>(emptyMap())
    val probingRelays = MutableStateFlow(false)
    /** 正在存中继、导入中继（会换一套网络，要几秒） */
    val savingRelays = MutableStateFlow(false)
    val relayError = MutableStateFlow<String?>(null)
    /** 扫码页是从中继页打开的：标题、提示换成导入中继的 */
    val scanRelay = MutableStateFlow(false)
    /** 给人看的一句提示 */
    val notices = MutableSharedFlow<String>(extraBufferCapacity = 8)

    private var termSeq = 1
    private var multicast: WifiManager.MulticastLock? = null
    private val prefs = app.getSharedPreferences("p2pcli", Context.MODE_PRIVATE)

    fun start() {
        start.value = StartState.Starting
        // 局域网发现靠组播；安卓默认把组播包过滤掉
        if (multicast == null) {
            val wifi = app.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
            multicast = wifi?.createMulticastLock("p2pcli")?.apply { setReferenceCounted(false); acquire() }
        }
        scope.launch {
            try {
                val config = MobileConfig(
                    dataDir = File(app.filesDir, "p2pcli").absolutePath,
                    inboxDir = inboxDir().absolutePath,
                    deviceName = deviceName(),
                    server = null,
                    relay = null,
                    proxy = null,
                    appVersion = appVersion(),
                    platform = if (isHarmonyOs()) "harmonyos" else null,
                )
                // 启动要等网络起来，不能在主线程
                p2p = withContext(Dispatchers.IO) { P2p.start(config, this@Core) }
                // 启动途中刚给了存储权限：这时才换到“下载”
                if (inboxDir().absolutePath != config.inboxDir) useDownloads()
                start.value = StartState.Ready
                refreshOverview()
            } catch (e: Exception) {
                start.value = StartState.Failed(errorText(e))
            }
        }
    }

    // ---- 收件目录 ----

    /**
     * 收到的文件放系统的“下载”文件夹。安卓 11 起不要权限就能往里放自己的文件；
     * 10 及以下要存储权限（MainActivity 启动时问），没给之前先放 App 自己的文件夹
     */
    fun downloadsWritable(): Boolean = Build.VERSION.SDK_INT >= Build.VERSION_CODES.R ||
        app.checkSelfPermission(Manifest.permission.WRITE_EXTERNAL_STORAGE) == PackageManager.PERMISSION_GRANTED

    @Suppress("DEPRECATION")
    private fun downloadsDir(): File = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)

    private fun inboxDir(): File =
        if (downloadsWritable()) downloadsDir() else File(app.getExternalFilesDir(null) ?: app.filesDir, "inbox")

    /** 安卓 10 及以下刚给了存储权限：收件目录马上换到“下载”（还没启动完的，启动时自己会用“下载”） */
    fun useDownloads() {
        val p = p2p ?: return
        try {
            p.setInboxDir(downloadsDir().absolutePath)
            settings.value?.let { settings.value = p.settings() }
        } catch (e: Exception) {
            notices.tryEmit(errorText(e))
        }
    }

    // ---- 页面 ----

    val top: Screen get() = stack.value.last()

    /**
     * 宽屏（折叠屏展开、平板、横屏）：左边一直是设备列表，右边是设备、终端或设置。
     * 这时从列表里点设备、设置，右边直接换成它，不一层层往里叠
     */
    @Volatile
    var wide = false
    /** 宽屏时把左边的列表收起来，终端用整个屏幕 */
    val sidebarHidden = MutableStateFlow(false)

    fun push(screen: Screen) = stack.update {
        if (wide && (screen is Screen.Device || screen is Screen.Settings || screen is Screen.Relays || screen is Screen.Permissions || screen is Screen.About)) {
            listOf(Screen.Home, screen)
        } else {
            it + screen
        }
    }
    fun back() = stack.update { if (it.size > 1) it.dropLast(1) else it }
    private fun replaceTop(screen: Screen) = stack.update { it.dropLast(1) + screen }
    private fun home() = stack.update { listOf(Screen.Home) }

    fun selectTab(next: MainTab) {
        tab.value = next
        when (next) {
            MainTab.DEVICES -> {}
            MainTab.SESSIONS -> refreshAllSessions()
            MainTab.SETTINGS -> ensureSettingsLoaded()
        }
    }

    fun ensureSettingsLoaded() {
        val p = p2p ?: return
        if (settings.value == null) settings.value = p.settings()
        relayPool.value = p.relayPool()
    }

    /** 刷新总览以及所有已连接设备的会话列表 */
    fun refreshAllSessions() {
        scope.launch {
            refreshOverview()
            for (eid in conns.value.keys.toList()) {
                loadSessions(eid)
            }
        }
    }

    /** 从跨设备“会话”页点某条会话：已连接直接进终端，未连接先连上设备再自动打开 */
    fun openSessionFromOverview(endpointId: String, sessionId: String) {
        if (conns.value.containsKey(endpointId)) {
            openTerminal(endpointId, sessionId)
            return
        }
        val d = overview.value?.devices?.firstOrNull { it.endpointId == endpointId }
            ?: overview.value?.nearby?.firstOrNull { it.endpointId == endpointId }
            ?: return
        pendingSession = endpointId to sessionId
        openDevice(d)
    }

    // ---- Rust 的回调（Rust 的线程）----

    override fun onOverviewChanged() {
        scope.launch { refreshOverview() }
    }

    override fun onDisconnected(connId: ULong, reason: String) {
        scope.launch {
            // 自己点的断开在 disconnect 里已经从 conns 拿掉了，这里还在的是对方关了或者网络断了。
            // App 在后台时（多半是手机睡了、换了网络）过一会儿自己连回去；要先记下来再改 conns，前台服务才不会被停掉
            val lost = conns.value.values.firstOrNull { it.connId == connId }
            val viewing = lost?.let { l -> screen.value?.takeIf { it.endpointId == l.endpointId } }
            val resume = viewing?.connectionLost() == true
            // 刚切回来那一会儿断的也算在后台断的：进程被冻住时断线要等回来才知道
            val away = !foreground || SystemClock.elapsedRealtime() - foregroundAt < 15_000
            if (lost != null && away && overview.value?.devices?.any { it.endpointId == lost.endpointId } == true) {
                reconnects[lost.endpointId] = Retry(SystemClock.elapsedRealtime() + if (foreground) 0 else 2000)
                if (resume) viewing?.reconnectStarted()
                startReconnect()
            }
            conns.update { all -> all.filterValues { it.connId != connId } }
        }
    }

    override fun onTransfersChanged(transfers: List<TransferView>) {
        // Rust 的线程来的：换到主线程，输入框上传的回调要改界面
        scope.launch { transfersChanged(transfers) }
    }

    private fun transfersChanged(transfers: List<TransferView>) {
        val before = this.transfers.value.associateBy { it.id }
        this.transfers.value = transfers
        for (x in transfers) {
            // 输入框里传的：传完把路径填进输入框，不另外弹“已发给”
            if (uploads.containsKey(x.id)) {
                settleUpload(x)
                continue
            }
            val old = before[x.id] ?: continue
            if (old.state == x.state || !x.outgoing) continue
            when (x.state) {
                uniffi.p2pcli_mobile.TransferState.DONE -> notices.tryEmit(t("已发给 {{name}}：{{label}}", "name" to x.peerName, "label" to x.label))
                uniffi.p2pcli_mobile.TransferState.FAILED -> notices.tryEmit(t("没发出去：{{error}}", "error" to (x.error?.let { tr(it) } ?: x.label)))
                else -> {}
            }
        }
    }

    override fun onFileRequest(request: FileRequestView) {
        fileRequest.value = request
    }

    override fun onFileRequestCancelled(id: ULong) {
        fileRequest.update { if (it?.id == id) null else it }
    }

    fun respondFiles(accept: Boolean) {
        val req = fileRequest.value ?: return
        fileRequest.value = null
        p2p?.respondFiles(req.id, accept)
    }

    suspend fun refreshOverview() {
        val p = p2p ?: return
        overview.value = withContext(Dispatchers.IO) { p.overview() }
    }

    fun scanNearby() {
        val p = p2p ?: return
        scope.launch {
            try {
                withContext(Dispatchers.IO) { p.scanNearby() }
                refreshOverview()
            } catch (e: Exception) {
                notices.tryEmit(t("扫描失败：{{error}}", "error" to errorText(e)))
            }
        }
    }

    // ---- 连接 ----

    /** 点了列表里的设备：连着就进会话页，没连着先连 */
    fun openDevice(device: DeviceView) {
        if (conns.value.containsKey(device.endpointId)) return push(Screen.Device(device.endpointId))
        connect(connectTarget(device), null, device.endpointId, device.remark ?: device.name)
    }

    /** 连列表里的设备用什么：局域网里在线就按公钥直接连，不经过牵线服务器 */
    private fun connectTarget(device: DeviceView): String =
        if (device.lanOnline || device.code == null) device.endpointId else device.code!!

    /** 连接面板里点“连接”；mutual 是勾了“互相信任” */
    fun submitPrompt(target: String, password: String, mutual: Boolean = false) {
        val p = prompt.value ?: return
        connect(target.ifBlank { p.target }, password, p.endpointId, p.name, mutual)
    }

    fun connectPair(pair: PairInfo) = connect(pair.code ?: pair.id, pair.password, pair.id, pair.name.ifBlank { null })

    /** 打开扫码页；从连接面板里点的先把面板关了 */
    fun openScan() {
        if (connecting.value != null) return
        prompt.value = null
        scanRelay.value = false
        push(Screen.Scan)
    }

    /** 中继页里点“扫码导入” */
    fun openRelayScan() {
        if (top == Screen.Scan) return
        scanRelay.value = true
        push(Screen.Scan)
    }

    fun closeScan() {
        if (top == Screen.Scan) back()
    }

    /** 扫码页里点“输入设备码”：换成连接面板 */
    fun scanToManual() {
        closeScan()
        prompt.value = ConnectPrompt()
    }

    /** 扫到了电脑的二维码：关掉扫码页，用里面的设备码和密码去连 */
    fun scanned(pair: PairInfo) {
        closeScan()
        connectPair(pair)
    }

    // ---- 别人分享的会话 ----

    /**
     * 别的 App 里点了 p2pcli://share 链接（MainActivity 收到的）。链接可能来自任何网页、聊天，
     * 这里只记下来，界面弹确认，点了“打开”才连
     */
    fun offerShare(text: String) {
        scope.launch {
            if (withContext(Dispatchers.IO) { isShareLink(text) }) incomingShare.value = text
            else notices.tryEmit(t("这条分享链接不完整"))
        }
    }

    /** 确认框里点了“打开” */
    fun openIncomingShare() {
        val link = incomingShare.value ?: return
        if (connecting.value != null) return
        incomingShare.value = null
        if (screen.value != null) closeScreen()
        openShare(link)
    }

    /** 扫码页扫到了分享的会话 */
    fun scannedShare(link: String) {
        closeScan()
        openShare(link)
    }

    /** 打开别人分享的会话：不要密码、对方不用点同意，连上直接进那个会话的终端。出错弹提示，不弹密码面板 */
    fun openShare(link: String) {
        if (connecting.value != null) {
            notices.tryEmit(t("正在连别的设备，等一下再试"))
            return
        }
        prompt.value = null
        pendingSession = null
        connect(link, null, null, null, share = true)
    }

    /**
     * 用分享链接连上了，返回之后用哪条连接。本来就连着这台电脑的接着用原来那条（授权按设备记在对方电脑上，原来的也认）：
     * 开着的终端不断，也不会从什么都能用变成只能用分享的会话
     */
    private fun pickShareConn(c: Connected): Connected {
        val old = conns.value[c.endpointId] ?: return c
        if (old.limited && !c.limited) return c
        p2p?.disconnect(c.connId)
        return old
    }

    fun isLimited(endpointId: String): Boolean = limitedDevice(conns.value, overview.value, endpointId)

    private fun connect(target: String, password: String?, endpointId: String?, name: String?, mutual: Boolean = false, share: Boolean = false) {
        val p = p2p ?: return
        if (connecting.value != null) return
        connecting.value = if (share) CONNECTING_SHARE else endpointId ?: "new"
        connectingName.value = name
        scope.launch {
            try {
                val joined = p.connect(target, password)
                val sharedSession = joined.sharedSession
                val c = if (share) pickShareConn(joined) else joined
                reconnects.remove(c.endpointId)
                conns.update { it + (c.endpointId to c) }
                // 第一次连上时问通知权限：常驻通知、AI 提醒都要它
                askNotificationsOnce()
                prompt.value = null
                if (sharedSession != null) {
                    // 分享链接：直接进那个会话，返回时到这台设备的页面
                    stack.value = listOf(Screen.Home, Screen.Device(c.endpointId))
                    openTerminal(c.endpointId, sharedSession)
                } else {
                    push(Screen.Device(c.endpointId))
                }
                if (mutual) requestTrust(c, name ?: c.name)
                loadSessions(c.endpointId)
                refreshOverview()
                val pending = pendingSession
                if (pending != null && pending.first == c.endpointId) {
                    pendingSession = null
                    openTerminal(c.endpointId, pending.second)
                }
            } catch (e: P2pException.Rejected) {
                if (!share && (e.reason == RejectReason.NEED_PASSWORD || e.reason == RejectReason.BAD_PASSWORD)) {
                    // 要密码：弹出面板填密码；密码不对时说一声
                    prompt.value = ConnectPrompt(
                        endpointId = endpointId,
                        name = name,
                        target = target,
                        error = if (e.reason == RejectReason.BAD_PASSWORD) e.detail else null,
                    )
                } else {
                    // 分享失效的不会再自己好：别记着“连上后打开哪个会话”，也不弹密码面板
                    if (e.reason == RejectReason.SHARE_INVALID) pendingSession = null
                    showError(errorText(e))
                    refreshOverview()
                }
            } catch (e: Exception) {
                showError(errorText(e))
            } finally {
                connecting.value = null
                connectingName.value = null
            }
        }
    }

    /** 面板开着时错误显示在面板里，不然弹一句提示 */
    private fun showError(message: String) {
        val p = prompt.value
        if (p != null) prompt.value = p.copy(error = message) else notices.tryEmit(message)
    }

    /** 连上以后请这台电脑也信任本机（连接面板里勾了“互相信任”）：以后连它不用密码、不用它那边点同意 */
    private fun requestTrust(c: Connected, name: String) {
        val p = p2p ?: return
        scope.launch {
            try {
                p.requestTrust(c.connId)
                notices.tryEmit(t("已和 {{name}} 互相信任，以后连它不用密码", "name" to name))
                refreshOverview()
            } catch (e: Exception) {
                notices.tryEmit(t("没记下互相信任：{{error}}", "error" to errorText(e)))
            }
        }
    }

    fun disconnect(endpointId: String) {
        reconnects.remove(endpointId)
        val c = conns.value[endpointId] ?: return
        p2p?.disconnect(c.connId)
        conns.update { it - endpointId }
        if (screen.value?.endpointId == endpointId) closeScreen()
        terms.value.filter { it.endpointId == endpointId }.forEach { it.close() }
        terms.update { all -> all.filter { it.endpointId != endpointId } }
        home()
    }

    /** 从列表里删掉一台设备：连着的先断开，开着的终端也关掉。以后要再连得重新输入设备码 */
    fun forgetDevice(endpointId: String) {
        val p = p2p ?: return
        reconnects.remove(endpointId)
        seen.keys.removeAll { it.startsWith("$endpointId/") }
        if (conns.value.containsKey(endpointId)) disconnect(endpointId)
        terms.value.filter { it.endpointId == endpointId }.forEach { closeTerminal(it.key) }
        stack.update { all -> all.filter { it != Screen.Device(endpointId) }.ifEmpty { listOf(Screen.Home) } }
        scope.launch {
            try {
                withContext(Dispatchers.IO) { p.forgetDevice(endpointId) }
                sessions.update { it - endpointId }
                notices.tryEmit(t("已删除"))
            } catch (e: Exception) {
                notices.tryEmit(errorText(e))
            }
            refreshOverview()
        }
    }

    // ---- 远程画面 ----

    /** 对方能不能远程控制（新版本的 macOS、Windows） */
    fun supportsScreen(endpointId: String): Boolean {
        val c = conns.value[endpointId] ?: return false
        if (c.limited) return false
        return p2p?.supportsScreen(c.connId) ?: false
    }

    fun openScreen(endpointId: String) {
        val p = p2p ?: return
        val c = conns.value[endpointId] ?: return
        if (screen.value != null) return
        val device = overview.value?.devices?.firstOrNull { it.endpointId == endpointId }
        val s = RemoteScreen(
            app, endpointId, device?.remark ?: device?.name ?: c.name, device?.platform ?: c.platform, scope,
            // 现取连接：断线重连以后编号变了
            opener = { quality, codecs, listener ->
                val now = conns.value[endpointId] ?: throw P2pException.Disconnected()
                p.openScreen(now.connId, quality, true, codecs, listener)
            },
            notify = { notices.tryEmit(it) },
        )
        screen.value = s
        s.open()
    }

    /** 手机连着什么网、上次网络诊断的结果 */
    val net = NetWatcher(app)

    /** 检测手机自己的网络，要几秒 */
    suspend fun checkNetwork(): NetCheck {
        val p = p2p ?: throw P2pException.Disconnected()
        return p.checkNetwork()
    }

    /** 连接详情；断着的时候没有 */
    suspend fun connStats(endpointId: String): ConnStatsView? {
        val p = p2p ?: return null
        val c = conns.value[endpointId] ?: return null
        return withContext(Dispatchers.IO) { runCatching { p.connStats(c.connId) }.getOrNull() }
    }

    /** 远控工具栏离底边多高（占能拖的范围的几分之几）；记住，下次还在那里 */
    var screenToolbarLift: Float
        get() = prefs.getFloat(KEY_TOOLBAR_LIFT, 0f)
        set(v) = prefs.edit().putFloat(KEY_TOOLBAR_LIFT, v).apply()

    fun closeScreen() {
        val s = screen.value ?: return
        screen.value = null
        s.dispose()
    }

    /** 画面断开后点“重新打开”：设备还连着就直接开，也断了就先连回去（连上后 reconnectQuietly 接着打开） */
    fun reopenScreen() {
        val s = screen.value ?: return
        if (conns.value.containsKey(s.endpointId)) {
            s.open(waitDirect = true)
        } else {
            s.reconnectStarted()
            reconnects[s.endpointId] = Retry(0)
            startReconnect()
        }
    }

    /** 不再自己重连这台设备了；画面页还等着的话告诉它没连上 */
    private fun stopReconnect(endpointId: String, reason: String? = null) {
        reconnects.remove(endpointId)
        if (conns.value.containsKey(endpointId)) return
        screen.value?.takeIf { it.endpointId == endpointId }?.reconnectFailed(reason)
    }

    // ---- 会话 ----

    suspend fun loadSessions(endpointId: String) {
        val p = p2p ?: return
        val c = conns.value[endpointId] ?: return
        try {
            gotSessions(endpointId, p.listSessions(c.connId))
        } catch (e: Exception) {
            sessions.update { it + (endpointId to SessionsState(it[endpointId]?.list, errorText(e))) }
        }
    }

    /** 按钮点的刷新：不用等下一轮 */
    fun refreshSessions(endpointId: String) {
        scope.launch { loadSessions(endpointId) }
    }

    fun endSession(endpointId: String, sessionId: String) {
        val p = p2p ?: return
        val c = conns.value[endpointId] ?: return
        scope.launch {
            try {
                p.endSession(c.connId, sessionId)
                terms.value.filter { it.endpointId == endpointId && it.sessionId == sessionId }.forEach { closeTerminal(it.key) }
                loadSessions(endpointId)
                notices.tryEmit(t("会话已结束"))
            } catch (e: Exception) {
                notices.tryEmit(t("结束会话失败：{{error}}", "error" to errorText(e)))
            }
        }
    }

    /** 给会话起备注（手机上显示的名字），空着是去掉备注 */
    fun setSessionRemark(endpointId: String, sessionId: String, remark: String) {
        val p = p2p ?: return
        scope.launch {
            try {
                withContext(Dispatchers.IO) { p.setSessionRemark(endpointId, sessionId, remark.trim()) }
                notices.tryEmit(t("会话备注已保存"))
            } catch (e: Exception) {
                notices.tryEmit(t("保存失败：{{error}}", "error" to errorText(e)))
            }
            loadSessions(endpointId)
        }
    }

    // ---- 把自己开的会话分享给别的设备 ----

    /** 对方电脑能不能分享会话（要新版本） */
    fun supportsSessionShare(endpointId: String): Boolean {
        val c = conns.value[endpointId] ?: return false
        return p2p?.supportsSessionShare(c.connId) ?: false
    }

    /** 生成一条新的分享链接：只能用一次，10 分钟内有效。这几个出错时都抛出，分享面板自己显示 */
    suspend fun shareSession(endpointId: String, sessionId: String): ShareLinkView {
        val (p, c) = connected(endpointId)
        return p.shareSession(c.connId, sessionId)
    }

    /** 这个会话分享给了哪些设备、有哪些还没用的链接 */
    suspend fun sessionShares(endpointId: String, sessionId: String): List<SessionShareView> {
        val (p, c) = connected(endpointId)
        return p.sessionShares(c.connId, sessionId)
    }

    /** 取消一条分享：正在用的设备马上断开，没用的链接作废 */
    suspend fun revokeSessionShare(endpointId: String, sessionId: String, shareId: String) {
        val (p, c) = connected(endpointId)
        p.revokeSessionShare(c.connId, sessionId, shareId)
    }

    private fun connected(endpointId: String): Pair<P2p, Connected> {
        val p = p2p ?: error(t("连接已断开"))
        val c = conns.value[endpointId] ?: error(t("连接已断开"))
        return p to c
    }

    // ---- 终端 ----

    /** 打开一个会话；sessionId 为空是新建。已经开着就切过去 */
    fun openTerminal(endpointId: String, sessionId: String?) {
        val p = p2p ?: return
        val c = conns.value[endpointId] ?: return
        // 只能用分享来的会话，不能开新的
        if (sessionId == null && c.limited) return
        val existing = sessionId?.let { id ->
            terms.value.firstOrNull { it.endpointId == endpointId && it.sessionId == id && it.state != RemoteTerminal.State.CLOSED }
        }
        if (existing != null) return goTerminal(existing.key)
        val term = RemoteTerminal(app, termSeq++, endpointId, c.connId, sessionId, scope) { cols, rows, listener ->
            p.openTerminal(c.connId, sessionId, cols, rows, listener)
        }
        // 同一个会话之前断开的那个换掉
        terms.update { all ->
            all.filter { sessionId == null || it.endpointId != endpointId || it.sessionId != sessionId } + term
        }
        goTerminal(term.key)
    }

    private fun goTerminal(key: Int) {
        if (top is Screen.Term) replaceTop(Screen.Term(key)) else push(Screen.Term(key))
    }

    /** 关掉手机上的这个终端，会话在对方电脑上接着跑 */
    fun closeTerminal(key: Int) {
        val term = terms.value.firstOrNull { it.key == key } ?: return
        term.close()
        terms.update { all -> all.filter { it.key != key } }
        stack.update { all -> all.filter { it != Screen.Term(key) }.ifEmpty { listOf(Screen.Home) } }
    }

    /** 断开的终端重新连：连接还在就接回同一个会话，不然先重连设备 */
    fun reopen(term: RemoteTerminal) {
        if (conns.value.containsKey(term.endpointId)) {
            closeTerminal(term.key)
            openTerminal(term.endpointId, term.sessionId)
        } else {
            val d = overview.value?.devices?.firstOrNull { it.endpointId == term.endpointId }
            val session = term.sessionId
            closeTerminal(term.key)
            // 分享来的会话：设备连上后接着打开它，不停在设备页
            if (d != null && session != null && connecting.value == null && isSharedToMe(term.endpointId, session)) {
                pendingSession = term.endpointId to session
            }
            if (d != null) openDevice(d) else notices.tryEmit(t("找不到这台设备，请回到首页重新连接"))
        }
    }

    /** 是不是别人分享给本机的会话 */
    private fun isSharedToMe(endpointId: String, sessionId: String): Boolean = isLimited(endpointId) ||
        sessions.value[endpointId]?.list?.any { it.id == sessionId && it.sharedBy != null } == true

    fun chooseOption(term: RemoteTerminal, approvalId: String, optionId: ULong) {
        val p = p2p ?: return
        val session = term.sessionId ?: return
        scope.launch {
            try {
                p.chooseAgentOption(term.connId, session, approvalId, optionId)
            } catch (e: Exception) {
                notices.tryEmit(errorText(e))
            } finally {
                loadSessions(term.endpointId)
            }
        }
    }

    // ---- AI 的模型、思考强度、权限 ----

    /** 正在切哪个终端的哪一项（终端编号 to model、effort、mode）；切的时候那个按钮转圈，别的也不让点 */
    val switching = MutableStateFlow<Pair<Int, String>?>(null)

    /** 重新读一次会话列表，返回这个终端里 AI 的那一项；读不到是空 */
    private suspend fun readControl(term: RemoteTerminal, what: String): AgentControlView? {
        val p = p2p ?: return null
        return try {
            val list = p.listSessions(term.connId)
            gotSessions(term.endpointId, list)
            list.firstOrNull { it.id == term.sessionId }?.agent?.controls?.firstOrNull { it.what == what }
        } catch (_: Exception) {
            null
        }
    }

    /** 隔 250 毫秒读一次，直到 ok 或者超时；超时是空 */
    private suspend fun waitControl(term: RemoteTerminal, what: String, ms: Long, ok: (AgentControlView?) -> Boolean): AgentControlView? {
        val started = SystemClock.elapsedRealtime()
        while (SystemClock.elapsedRealtime() - started < ms) {
            delay(250)
            val c = readControl(term, what)
            if (ok(c)) return c
        }
        return null
    }

    /**
     * 没有选项的那种（Codex、OpenCode）：打开 AI 自己的选择框。“/model”这种粘贴进去再回车；
     * “palette:permissions”是按 Ctrl+P 打开命令面板再粘贴 permissions，不回车，让用户自己确认
     */
    fun openAgentPicker(term: RemoteTerminal, picker: String) {
        scope.launch {
            if (picker.startsWith("palette:")) {
                term.send("\u0010")
                delay(120)
                term.paste(picker.removePrefix("palette:"))
            } else {
                term.paste(picker)
                delay(80)
                term.send("\r")
            }
        }
    }

    /**
     * 切模型、思考强度、权限模式，照桌面的 switchAgent：模型、强度粘贴“/model 档位”再回车；
     * 权限模式按 Shift+Tab 轮换，每按一下等它真变了再按下一下，回到起点说明这一档这次启动没开。
     * 切完马上重新读会话列表核对，不等下一轮刷新；到点没变就说一声，让用户看终端里的提示
     */
    fun switchAgent(term: RemoteTerminal, control: AgentControlView, id: String) {
        if (switching.value != null || term.sessionId == null) return
        val what = control.what
        val label = tr(control.choices.firstOrNull { it.id == id }?.label ?: id)
        val agent = sessions.value[term.endpointId]?.list?.firstOrNull { it.id == term.sessionId }?.agent
        switching.value = term.key to what
        scope.launch {
            try {
                if (what == "mode") {
                    var mode = control.current
                    val start = mode
                    // 轮一圈最多五档
                    var i = 0
                    while (mode != null && mode != id && i < 6) {
                        term.send("\u001b[Z")
                        val before = mode
                        mode = waitControl(term, what, 2000) { c -> val now = c?.current; now != null && now != before }?.current
                        if (mode == start) break
                        i++
                    }
                    if (mode != id) {
                        val hint = if (agent?.kind == "claude" && id == "bypassPermissions") t("启动 Claude Code 时没加 --dangerously-skip-permissions，这一档不在轮换里")
                        else t("终端里看看现在是什么情况")
                        notices.tryEmit(t("切不到{{label}}", "label" to label) + "\n" + hint)
                    }
                } else {
                    term.paste("/$what $id")
                    delay(80)
                    term.send("\r")
                    if (waitControl(term, what, 4000) { c -> c?.current == id } == null) {
                        val main = if (what == "model") t("没切到 {{value}}", "value" to label.substringAfterLast('/'))
                        else t("思考强度没切到{{value}}", "value" to label)
                        notices.tryEmit(main + "\n" + t("终端里看看 {{name}} 的提示，可能这个账号或模型不支持", "name" to (agent?.name ?: "AI")))
                    }
                }
            } finally {
                switching.value = null
            }
        }
    }

    // ---- 启动 AI、选工作目录 ----

    /** 检测对方电脑上装了哪些命令行 AI；已经有结果时不重复检测，refresh 时强制重新检测 */
    fun scanAgents(connId: ULong, refresh: Boolean = false) {
        val p = p2p ?: return
        val current = agents.value[connId]
        if (current?.scanning == true || (!refresh && current?.list != null)) return
        agents.update { it + (connId to (current ?: AgentsState()).copy(scanning = true, error = null)) }
        scope.launch {
            try {
                val list = p.installedAgents(connId, refresh)
                agents.update { it + (connId to AgentsState(list, null, false)) }
            } catch (e: Exception) {
                agents.update { it + (connId to AgentsState(current?.list, errorText(e), false)) }
                if (refresh) notices.tryEmit(t("检测 AI 失败：{{e}}", "e" to errorText(e)))
            }
        }
    }

    /** 在终端的会话里启动一个 AI（会话要停在空闲的命令提示符） */
    fun launchAgent(term: RemoteTerminal, kind: String, allowBypass: Boolean, onDone: () -> Unit) {
        val p = p2p ?: return onDone()
        val session = term.sessionId ?: return onDone()
        scope.launch {
            try {
                p.launchAgent(term.connId, session, kind, allowBypass)
            } catch (e: Exception) {
                notices.tryEmit(t("启动失败：{{e}}", "e" to errorText(e)))
            } finally {
                onDone()
                loadSessions(term.endpointId)
            }
        }
    }

    /** 对方电脑上某个目录的子目录；路径空着是用户目录。出错时抛出 */
    suspend fun listDir(connId: ULong, path: String): DirListingView {
        val p = p2p ?: error(t("连接已断开"))
        return p.listDir(connId, path)
    }

    /** 让终端的会话切到这个目录；出错时把原因交给 onDone */
    fun changeDir(term: RemoteTerminal, path: String, onDone: (String?) -> Unit) {
        val p = p2p ?: return onDone(t("连接已断开"))
        val session = term.sessionId ?: return onDone(t("连接已断开"))
        scope.launch {
            try {
                p.changeDir(term.connId, session, path)
                loadSessions(term.endpointId)
                onDone(null)
            } catch (e: Exception) {
                onDone(errorText(e))
            }
        }
    }

    // ---- 传文件 ----

    /** 系统选择框给的是 content:// 地址：先复制到缓存目录，再按路径发 */
    fun sendFiles(endpointId: String, uris: List<Uri>) {
        val p = p2p ?: return
        if (uris.isEmpty()) return
        scope.launch {
            try {
                val paths = withContext(Dispatchers.IO) { uris.mapIndexed { i, uri -> stage(uri, i) } }
                withContext(Dispatchers.IO) { p.sendFiles(endpointId, paths) }
                notices.tryEmit(t("开始发送 {{count}} 个文件", "count" to paths.size))
            } catch (e: Exception) {
                notices.tryEmit(t("发不了：{{error}}", "error" to errorText(e)))
            }
        }
    }

    /** 输入框里正在传的：传输编号 → 传完、传失败了交给谁 */
    private class Upload(val onDone: (List<String>) -> Unit, val onError: (String) -> Unit)
    private val uploads = HashMap<String, Upload>()

    /**
     * 输入框里点“+”选的文件：和 sendFiles 一样先复制到缓存再发，传完把每一项在对方电脑上的路径交给 onDone
     * （输入框把它们填进去），出错把原因交给 onError
     */
    fun uploadFiles(endpointId: String, uris: List<Uri>, onDone: (List<String>) -> Unit, onError: (String) -> Unit) {
        val p = p2p ?: return onError(t("连接已断开"))
        if (uris.isEmpty()) return onDone(emptyList())
        scope.launch {
            try {
                val paths = withContext(Dispatchers.IO) { uris.mapIndexed { i, uri -> stage(uri, i) } }
                val id = withContext(Dispatchers.IO) { p.sendFiles(endpointId, paths) }
                uploads[id] = Upload(onDone, onError)
                // 发得快的，回调可能已经先到了
                transfers.value.firstOrNull { it.id == id }?.let { settleUpload(it) }
            } catch (e: Exception) {
                onError(errorText(e))
            }
        }
    }

    private fun settleUpload(x: TransferView) {
        when (x.state) {
            uniffi.p2pcli_mobile.TransferState.DONE -> uploads.remove(x.id)?.onDone?.invoke(x.paths)
            uniffi.p2pcli_mobile.TransferState.FAILED -> uploads.remove(x.id)?.onError?.invoke(x.error?.let { tr(it) } ?: x.label)
            else -> {}
        }
    }

    private fun stage(uri: Uri, index: Int): String {
        val resolver = app.contentResolver
        val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        }?.substringAfterLast('/')?.takeIf { it.isNotBlank() && it != "." && it != ".." } ?: "file-$index"
        // 每个文件一个子目录：同名的各放各的，发过去还是原来的名字
        val dir = File(app.cacheDir, "outgoing/${System.currentTimeMillis()}-$index").apply { mkdirs() }
        val file = File(dir, name)
        resolver.openInputStream(uri)?.use { input -> file.outputStream().use { input.copyTo(it) } }
            ?: error(t("读不了这个文件"))
        return file.absolutePath
    }

    // ---- 设置 ----

    fun openSettings() {
        settings.value = p2p?.settings()
        relayPool.value = p2p?.relayPool()
        tab.value = MainTab.SETTINGS
        if (!wide) home()
    }

    /** 保存并马上生效；若是从独立设置页进来的则退回，格式不对时把原因交给 onError */
    fun saveSettings(value: MobileSettings, onError: (String) -> Unit) {
        val p = p2p ?: return
        if (savingSettings.value) return
        savingSettings.value = true
        scope.launch {
            try {
                p.saveSettings(value)
                settings.value = p.settings()
                notices.tryEmit(t("设置已保存"))
                if (top == Screen.Settings) back()
                refreshOverview()
            } catch (e: Exception) {
                onError(errorText(e))
            } finally {
                savingSettings.value = false
            }
        }
    }

    // ---- 中继 ----

    fun openPermissions() = push(Screen.Permissions)

    fun openAbout() = push(Screen.About)

    fun openRelays() {
        relayPool.value = p2p?.relayPool()
        relayError.value = null
        push(Screen.Relays)
        probeRelays()
    }

    private var probeAgain = false

    /** 测一遍自己的和共享来的中继；正在测时等这一轮测完再测一遍（换了网络后的结果才准） */
    fun probeRelays() {
        val p = p2p ?: return
        if (probingRelays.value) {
            probeAgain = true
            return
        }
        probingRelays.value = true
        scope.launch {
            try {
                relayProbes.value = p.probeRelays().associateBy { relayKey(it.url) }
            } catch (_: Exception) {
            } finally {
                probingRelays.value = false
            }
            if (probeAgain) {
                probeAgain = false
                probeRelays()
            }
        }
    }

    /** 存自己的中继列表，马上生效（换一套网络，开着的终端会断）。界面先改过去，存不上再改回来 */
    fun saveRelays(includeOfficial: Boolean, entries: List<MobileRelay>) {
        val p = p2p ?: return
        if (savingRelays.value) return
        savingRelays.value = true
        relayError.value = null
        relayPool.update { it?.copy(includeOfficial = includeOfficial, entries = entries) }
        scope.launch {
            try {
                p.saveRelayPool(includeOfficial, entries)
            } catch (e: Exception) {
                relayError.value = errorText(e)
            } finally {
                relayPool.value = p.relayPool()
                savingRelays.value = false
            }
            refreshOverview()
            probeRelays()
        }
    }

    /** 导入中继口令（扫码、粘贴）；结果弹一句提示，onDone 告诉调用的成没成 */
    fun importRelay(text: String, onDone: (Boolean) -> Unit = {}) {
        val p = p2p ?: return onDone(false)
        if (savingRelays.value) {
            notices.tryEmit(t("正在保存中继，等一下再试"))
            return onDone(false)
        }
        savingRelays.value = true
        relayError.value = null
        scope.launch {
            var ok = false
            try {
                val r = p.importRelayLink(text)
                notices.tryEmit(t("已导入中继 {{name}}", "name" to r.name.ifBlank { relayHost(r.url) }))
                ok = true
            } catch (e: Exception) {
                notices.tryEmit(t("导入失败：{{error}}", "error" to errorText(e)))
            } finally {
                relayPool.value = p.relayPool()
                savingRelays.value = false
            }
            onDone(ok)
            if (ok) {
                refreshOverview()
                probeRelays()
            }
        }
    }

    /** 不用某个共享来的中继了 */
    fun removeSharedRelay(url: String) {
        val p = p2p ?: return
        scope.launch {
            if (!p.removeSharedRelay(url)) notices.tryEmit(t("没删掉，稍后再试"))
            relayPool.value = p.relayPool()
        }
    }

    // ---- 常驻连接、后台提醒 ----
    // 安卓没有推送：连着电脑时开前台服务，App 到后台也不断开；每 3 秒读一次会话，AI 停下来就发本地通知（docs/push.md 第五节）

    val alerts = AgentAlerts(app)
    /** 设置里的“AI 停下来时提醒我”，默认开 */
    val aiAlerts = MutableStateFlow(prefs.getBoolean(KEY_AI_ALERTS, true))

    /** App 的界面在不在前台（MainActivity 的 onStart、onStop） */
    @Volatile
    var foreground = false
        private set
    /** 上次回到前台的时间 */
    private var foregroundAt = 0L
    /** 界面在前台时由 MainActivity 给：弹系统的通知权限框 */
    private var askNotifications: (() -> Unit)? = null

    private enum class KeepAlive { OFF, STARTING, ON }
    private var keepAlive = KeepAlive.OFF
    /** 常驻通知上次显示的，没变就不重发 */
    private var shownLive: LiveState? = null

    /** 每个会话上次看到的 AI 状态：公钥/会话编号 → 状态（没有 AI 是空）。第一次看到只记下来，不提醒 */
    private val seen = HashMap<String, AgentState?>()
    /** 各设备上次读到会话列表的时间：界面刚读过的这一轮就不重复读 */
    private val loadedAt = HashMap<String, Long>()
    private var watchJob: Job? = null

    /** 有 AI 在干活、App 在后台时不让 CPU 睡：不然手机一锁屏就不轮询了，干完了也收不到提醒 */
    private val wake = (app.getSystemService(Context.POWER_SERVICE) as PowerManager)
        .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "p2pcli:agents").apply { setReferenceCounted(false) }

    /** 在后台断开、要自己连回去的设备：公钥 → 下次什么时候试、试过几次 */
    private class Retry(var at: Long, var tries: Int = 0)
    private val reconnects = HashMap<String, Retry>()
    private var reconnectJob: Job? = null

    init {
        // 连上、断开都会改 conns：跟着开、停前台服务，开始、停止盯 AI（放在最后，上面的都初始化好了才跑）
        scope.launch { conns.collect { syncKeepAlive() } }
    }

    fun setAiAlerts(on: Boolean) {
        aiAlerts.value = on
        prefs.edit().putBoolean(KEY_AI_ALERTS, on).apply()
        if (on) askNotificationsOnce(force = true)
    }

    /** MainActivity 的 onStart、onStop；回到前台时在重连的设备马上再试一次，前台服务没开成的再开 */
    fun setForeground(on: Boolean, ask: (() -> Unit)?) {
        if (on && !foreground) foregroundAt = SystemClock.elapsedRealtime()
        foreground = on
        askNotifications = ask
        if (!on) return
        reconnects.values.forEach { it.at = 0 }
        syncKeepAlive()
    }

    /** 安卓 13 起发通知要权限：第一次连上时问一次；在设置里打开提醒时再问 */
    private fun askNotificationsOnce(force: Boolean = false) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (app.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
        if (!force && prefs.getBoolean(KEY_NOTIFY_ASKED, false)) return
        val ask = askNotifications ?: return
        prefs.edit().putBoolean(KEY_NOTIFY_ASKED, true).apply()
        ask()
    }

    /** 刚给了通知权限：常驻通知重发一次才看得到 */
    fun notificationsGranted() {
        shownLive = null
        updateOngoing()
    }

    /** 常驻通知上点了“断开全部” */
    fun disconnectAll() {
        reconnects.keys.toList().forEach { stopReconnect(it) }
        conns.value.keys.toList().forEach { disconnect(it) }
        syncKeepAlive()
    }

    /** 点了通知：进那台设备的那个会话；没连着就停在设备页，那里有“重新连接” */
    fun openFromNotification(endpointId: String, sessionId: String?) {
        prompt.value = null
        if (screen.value != null) closeScreen()
        stack.value = listOf(Screen.Home, Screen.Device(endpointId))
        if (sessionId != null && conns.value.containsKey(endpointId)) openTerminal(endpointId, sessionId)
    }

    /** 有连接或者在重连就开着前台服务；开前台服务要在 App 在前台时（安卓 12 起），所以连上时就开 */
    private fun syncKeepAlive() {
        if (conns.value.isNotEmpty()) startWatch()
        val want = conns.value.isNotEmpty() || reconnects.isNotEmpty()
        val intent = Intent(app, KeepAliveService::class.java)
        if (want && keepAlive == KeepAlive.OFF) {
            try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) app.startForegroundService(intent) else app.startService(intent)
                keepAlive = KeepAlive.STARTING
            } catch (_: Exception) {
                // 在后台开不了（安卓 12 起）：回到前台时再开
            }
        } else if (!want && keepAlive == KeepAlive.ON) {
            keepAlive = KeepAlive.OFF
            app.stopService(intent)
        }
        // 正在开（STARTING）时不用了：等服务起来进了前台再停，见 keepAliveStarted
        updateOngoing()
    }

    /** 前台服务起来了；返回假是这会儿已经不用了，服务自己停 */
    internal fun keepAliveStarted(): Boolean {
        if (conns.value.isEmpty() && reconnects.isEmpty()) {
            keepAlive = KeepAlive.OFF
            return false
        }
        keepAlive = KeepAlive.ON
        return true
    }

    internal fun keepAliveStopped() {
        keepAlive = KeepAlive.OFF
        shownLive = null
    }

    /** 前台服务进前台时用的通知 */
    internal fun ongoingNotification(): android.app.Notification {
        val s = liveState()
        shownLive = s
        return alerts.ongoing(s)
    }

    private fun updateOngoing() {
        if (keepAlive != KeepAlive.ON) return
        val s = liveState()
        if (s == shownLive) return
        shownLive = s
        alerts.showOngoing(s)
    }

    private fun deviceLabel(endpointId: String): String {
        val d = overview.value?.devices?.firstOrNull { it.endpointId == endpointId }
        return d?.remark ?: d?.name ?: conns.value[endpointId]?.name ?: t("设备")
    }

    private fun liveState(): LiveState {
        val working = mutableListOf<BusyAgent>()
        val waiting = mutableListOf<BusyAgent>()
        for (endpointId in conns.value.keys) {
            val list = sessions.value[endpointId]?.list ?: continue
            val device = deviceLabel(endpointId)
            for (s in list) {
                val a = s.agent ?: continue
                val busy = BusyAgent(endpointId, s.id, a.name, device, a.approval?.context)
                when (a.state) {
                    AgentState.WORKING -> working += busy
                    AgentState.WAITING -> waiting += busy
                    AgentState.IDLE -> {}
                }
            }
        }
        return LiveState(conns.value.keys.map { deviceLabel(it) }, reconnects.size, working, waiting)
    }

    /** 读到了一台设备的会话列表（界面的定时刷新、切模型后的核对、后台轮询都走这里） */
    private fun gotSessions(endpointId: String, list: List<SessionView>) {
        sessions.update { it + (endpointId to SessionsState(list, null)) }
        loadedAt[endpointId] = SystemClock.elapsedRealtime()
        observe(endpointId, list)
        updateOngoing()
    }

    /**
     * 和上次比 AI 的状态，照 docs/push.md 第二节的表发提醒：干活 → 空闲是“干完了”；
     * 变成等确认是“在等你确认”（从空闲、刚启动直接弹确认框的也算，确认框不点 AI 就一直停着）。
     * 正在前台看着的那个会话不提醒
     */
    private fun observe(endpointId: String, list: List<SessionView>) {
        val prefix = "$endpointId/"
        val ids = list.map { prefix + it.id }.toSet()
        seen.keys.removeAll { it.startsWith(prefix) && it !in ids }
        for (s in list) {
            val key = prefix + s.id
            val now = s.agent?.state
            val known = seen.containsKey(key)
            val before = seen.put(key, now)
            if (!known || before == now) continue
            // 不等确认了（电脑上点过了）：收回那条提醒
            if (before == AgentState.WAITING) alerts.cancel(key)
            val agent = s.agent ?: continue
            if (!aiAlerts.value || watching(endpointId, s.id)) continue
            val device = deviceLabel(endpointId)
            if (now == AgentState.WAITING) {
                val question = agent.approval?.context?.trim()?.takeIf { it.isNotEmpty() }
                alerts.alert(key, t("{{name}} 在等你确认", "name" to agent.name), question ?: device, endpointId, s.id)
            } else if (now == AgentState.IDLE && before == AgentState.WORKING) {
                val body = listOfNotNull(device, s.remark?.takeIf { it.isNotBlank() }).joinToString(" · ")
                alerts.alert(key, t("{{name}} 干完了", "name" to agent.name), body, endpointId, s.id)
            }
        }
    }

    /** 用户正在前台看着这个会话的终端 */
    private fun watching(endpointId: String, sessionId: String): Boolean {
        if (!foreground || screen.value != null) return false
        val current = stack.value.last() as? Screen.Term ?: return false
        val term = terms.value.firstOrNull { it.key == current.key } ?: return false
        return term.endpointId == endpointId && term.sessionId == sessionId
    }

    /** 有连接时每 3 秒读一次每台设备的会话；界面刚读过的（设备页、终端页自己也在刷）跳过 */
    private fun startWatch() {
        if (watchJob?.isActive == true) return
        watchJob = scope.launch {
            while (conns.value.isNotEmpty()) {
                for (endpointId in conns.value.keys.toList()) {
                    val last = loadedAt[endpointId] ?: 0L
                    if (SystemClock.elapsedRealtime() - last >= 2500) loadSessions(endpointId)
                }
                updateOngoing()
                // 每轮续 60 秒，轮询卡住了也会自己放开
                if (!foreground && liveState().working.isNotEmpty()) wake.acquire(60_000) else if (wake.isHeld) wake.release()
                delay(3000)
            }
            if (wake.isHeld) wake.release()
        }
    }

    /** 在后台断开的设备隔一阵连一次（2 秒起，翻倍到 1 分钟），试几次不行就算了；不弹错误 */
    private fun startReconnect() {
        if (reconnectJob?.isActive == true) return
        reconnectJob = scope.launch {
            while (reconnects.isNotEmpty()) {
                for (endpointId in reconnects.keys.toList()) {
                    val r = reconnects[endpointId] ?: continue
                    if (conns.value.containsKey(endpointId)) {
                        reconnects.remove(endpointId)
                        continue
                    }
                    if (SystemClock.elapsedRealtime() < r.at || connecting.value != null) continue
                    if (reconnectQuietly(endpointId)) {
                        stopReconnect(endpointId)
                    } else {
                        r.tries++
                        if (r.tries >= RECONNECT_TRIES) stopReconnect(endpointId)
                        else r.at = SystemClock.elapsedRealtime() + (2000L shl r.tries).coerceAtMost(60_000L)
                    }
                }
                syncKeepAlive()
                delay(1000)
            }
            syncKeepAlive()
        }
    }

    /**
     * 不出声地重连一台设备（和点列表里的设备一样连，不弹面板、不换页面）。
     * 返回真是不用再试了：连上了，或者要密码、被拒了（再试只会让对方电脑一直弹窗）
     */
    private suspend fun reconnectQuietly(endpointId: String): Boolean {
        val p = p2p ?: return false
        val device = overview.value?.devices?.firstOrNull { it.endpointId == endpointId } ?: return true
        return try {
            val c = withTimeoutOrNull(20_000) { p.connect(connectTarget(device), null) } ?: return false
            // 连的这会儿用户断开了、删了，或者自己点着连上了：这条不要
            if (!reconnects.containsKey(endpointId) || conns.value.containsKey(c.endpointId)) {
                p.disconnect(c.connId)
                return true
            }
            conns.update { it + (c.endpointId to c) }
            // 看到一半断掉的远程画面接着打开
            screen.value?.takeIf { it.endpointId == c.endpointId && it.interrupted }?.open(waitDirect = true)
            loadSessions(c.endpointId)
            refreshOverview()
            true
        } catch (e: P2pException.Rejected) {
            // 对方取消了分享：说一声，回到前台就看得到
            if (e.reason == RejectReason.SHARE_INVALID) notices.tryEmit(errorText(e))
            stopReconnect(endpointId, errorText(e))
            true
        } catch (_: Exception) {
            false
        }
    }

    // ---- 杂项 ----

    private fun deviceName(): String {
        val name = Settings.Global.getString(app.contentResolver, Settings.Global.DEVICE_NAME)
        return name?.takeIf { it.isNotBlank() } ?: "${Build.MANUFACTURER} ${Build.MODEL}"
    }

    /**
     * 鸿蒙手机跑的是安卓包，Rust 那边只知道是 android。华为在鸿蒙上加了 BuildEx.getOsBrand()，
     * 返回 harmony；另外鸿蒙有 hw_sc.build.platform.version 这个系统属性。两个都查，查到一个就算
     */
    @SuppressLint("PrivateApi")
    private fun isHarmonyOs(): Boolean {
        val brand = try {
            Class.forName("com.huawei.system.BuildEx").getMethod("getOsBrand").invoke(null) as? String
        } catch (_: Throwable) {
            null
        }
        if (brand.equals("harmony", ignoreCase = true)) return true
        val version = try {
            Class.forName("android.os.SystemProperties").getMethod("get", String::class.java)
                .invoke(null, "hw_sc.build.platform.version") as? String
        } catch (_: Throwable) {
            null
        }
        return !version.isNullOrBlank()
    }

    private fun appVersion(): String? = try {
        app.packageManager.getPackageInfo(app.packageName, 0).versionName
    } catch (_: Exception) {
        null
    }

    private companion object {
        const val KEY_AI_ALERTS = "ai_alerts"
        const val KEY_NOTIFY_ASKED = "notify_asked"
        const val KEY_TOOLBAR_LIFT = "screen_toolbar_lift"
        /** 后台重连最多试几次（大约 4 分钟） */
        const val RECONNECT_TRIES = 7
    }
}

/** 中继地址里的主机名（带端口），列表里显示用 */
fun relayHost(url: String): String {
    val u = Uri.parse(url.trim())
    val host = u.host?.takeIf { it.isNotEmpty() } ?: return url
    return if (u.port > 0) "$host:${u.port}" else host
}

/** 对得上测速结果的键：地址去掉首尾空白、末尾斜杠，不分大小写 */
fun relayKey(url: String): String = url.trim().trimEnd('/').lowercase()
