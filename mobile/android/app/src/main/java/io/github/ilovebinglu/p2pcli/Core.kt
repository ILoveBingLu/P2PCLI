package io.github.ilovebinglu.p2pcli

import android.Manifest
import android.annotation.SuppressLint
import android.app.Application
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.os.SystemClock
import android.provider.OpenableColumns
import android.provider.Settings
import io.github.ilovebinglu.p2pcli.screen.RemoteScreen
import io.github.ilovebinglu.p2pcli.terminal.RemoteTerminal
import io.github.ilovebinglu.p2pcli.terminal.errorText
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.p2pcli_mobile.AgentControlView
import uniffi.p2pcli_mobile.AppListener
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
import uniffi.p2pcli_mobile.P2pException
import uniffi.p2pcli_mobile.PairInfo
import uniffi.p2pcli_mobile.RejectReason
import uniffi.p2pcli_mobile.SessionView
import uniffi.p2pcli_mobile.TransferView
import java.io.File

/** 一层一层进的页面 */
sealed interface Screen {
    data object Home : Screen
    data class Device(val endpointId: String) : Screen
    data class Term(val key: Int) : Screen
    data object Settings : Screen
    /** 中继页：从设置页点进来 */
    data object Relays : Screen
    /** 扫码页：全屏盖在最上面，宽屏时也一样 */
    data object Scan : Screen
}

sealed interface StartState {
    data object Starting : StartState
    data object Ready : StartState
    data class Failed(val message: String) : StartState
}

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
    val stack = MutableStateFlow<List<Screen>>(listOf(Screen.Home))
    /** 正在连哪台设备（公钥）；手输设备码时是 "new" */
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
        if (wide && (screen is Screen.Device || screen is Screen.Settings)) listOf(Screen.Home, screen) else it + screen
    }
    fun back() = stack.update { if (it.size > 1) it.dropLast(1) else it }
    private fun replaceTop(screen: Screen) = stack.update { it.dropLast(1) + screen }
    private fun home() = stack.update { listOf(Screen.Home) }

    // ---- Rust 的回调（Rust 的线程）----

    override fun onOverviewChanged() {
        scope.launch { refreshOverview() }
    }

    override fun onDisconnected(connId: ULong, reason: String) {
        scope.launch {
            conns.update { all -> all.filterValues { it.connId != connId } }
        }
    }

    override fun onTransfersChanged(transfers: List<TransferView>) {
        val before = this.transfers.value.associateBy { it.id }
        this.transfers.value = transfers
        for (x in transfers) {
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
        // 局域网里在线就按公钥直接连，不经过牵线服务器
        val target = if (device.lanOnline || device.code == null) device.endpointId else device.code!!
        connect(target, null, device.endpointId, device.remark ?: device.name)
    }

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

    private fun connect(target: String, password: String?, endpointId: String?, name: String?, mutual: Boolean = false) {
        val p = p2p ?: return
        if (connecting.value != null) return
        connecting.value = endpointId ?: "new"
        connectingName.value = name
        scope.launch {
            try {
                val c = p.connect(target, password)
                conns.update { it + (c.endpointId to c) }
                prompt.value = null
                push(Screen.Device(c.endpointId))
                if (mutual) requestTrust(c, name ?: c.name)
                loadSessions(c.endpointId)
                refreshOverview()
            } catch (e: P2pException.Rejected) {
                if (e.reason == RejectReason.NEED_PASSWORD || e.reason == RejectReason.BAD_PASSWORD) {
                    // 要密码：弹出面板填密码；密码不对时说一声
                    prompt.value = ConnectPrompt(
                        endpointId = endpointId,
                        name = name,
                        target = target,
                        error = if (e.reason == RejectReason.BAD_PASSWORD) e.detail else null,
                    )
                } else {
                    showError(e.detail)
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
        return p2p?.supportsScreen(c.connId) ?: false
    }

    fun openScreen(endpointId: String) {
        val p = p2p ?: return
        val c = conns.value[endpointId] ?: return
        if (screen.value != null) return
        val device = overview.value?.devices?.firstOrNull { it.endpointId == endpointId }
        val s = RemoteScreen(
            app, endpointId, c.connId, device?.remark ?: device?.name ?: c.name, device?.platform ?: c.platform, scope,
            opener = { quality, codecs, listener -> p.openScreen(c.connId, quality, true, codecs, listener) },
            notify = { notices.tryEmit(it) },
        )
        screen.value = s
        s.open()
    }

    fun closeScreen() {
        val s = screen.value ?: return
        screen.value = null
        s.dispose()
    }

    // ---- 会话 ----

    suspend fun loadSessions(endpointId: String) {
        val p = p2p ?: return
        val c = conns.value[endpointId] ?: return
        try {
            val list = p.listSessions(c.connId)
            sessions.update { it + (endpointId to SessionsState(list, null)) }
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

    // ---- 终端 ----

    /** 打开一个会话；sessionId 为空是新建。已经开着就切过去 */
    fun openTerminal(endpointId: String, sessionId: String?) {
        val p = p2p ?: return
        val c = conns.value[endpointId] ?: return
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
            closeTerminal(term.key)
            if (d != null) openDevice(d) else notices.tryEmit(t("找不到这台设备，请回到首页重新连接"))
        }
    }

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
            sessions.update { it + (term.endpointId to SessionsState(list, null)) }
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
        push(Screen.Settings)
    }

    /** 保存并马上生效；成功时退回上一页，格式不对时把原因交给 onError */
    fun saveSettings(value: MobileSettings, onError: (String) -> Unit) {
        val p = p2p ?: return
        if (savingSettings.value) return
        savingSettings.value = true
        scope.launch {
            try {
                p.saveSettings(value)
                settings.value = p.settings()
                notices.tryEmit(t("设置已保存"))
                back()
                refreshOverview()
            } catch (e: Exception) {
                onError(errorText(e))
            } finally {
                savingSettings.value = false
            }
        }
    }

    // ---- 中继 ----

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
}

/** 中继地址里的主机名（带端口），列表里显示用 */
fun relayHost(url: String): String {
    val u = Uri.parse(url.trim())
    val host = u.host?.takeIf { it.isNotEmpty() } ?: return url
    return if (u.port > 0) "$host:${u.port}" else host
}

/** 对得上测速结果的键：地址去掉首尾空白、末尾斜杠，不分大小写 */
fun relayKey(url: String): String = url.trim().trimEnd('/').lowercase()
