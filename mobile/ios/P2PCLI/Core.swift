import Foundation
import Observation
import PhotosUI
import SwiftUI
import UIKit
import WidgetKit

/// 主底栏的三个标签页：设备、会话、设置
enum MainTab: String, CaseIterable, Hashable {
    case devices
    case sessions
    case settings
}

/// 左边列表（窄屏时是首页）选中的东西：右边（窄屏时推进去的那页）显示它
enum Selection: Hashable {
    case device(String)
    case term(Int)
}

/// 右边那一栏里一层层推进去的页面：从设备页开终端
enum Route: Hashable {
    case term(Int)
}

enum StartState: Equatable {
    case starting
    case ready
    case failed(String)
}

/// 一台设备的会话列表；list 为空是还没读到
struct SessionsState {
    var list: [SessionView]?
    var error: String?
}

/// 一条连接上检测到的命令行 AI；list 为空是还没检测完
struct AgentsState {
    var list: [InstalledAgentView]?
    var error: String?
    var scanning = false
}

/// 连接面板：新连一台设备，或者连某台设备时要填密码
struct ConnectPrompt: Identifiable, Equatable {
    let id = UUID()
    /// 已知是哪台设备（从列表里点的）；手输设备码时是空
    var endpointId: String?
    var name: String?
    /// 已知的设备码或公钥；手输时用户自己填
    var target = ""
    var error: String?
    /// 勾了“互相信任”：密码填错重新弹面板时还勾着
    var mutual = false
}

struct Notice: Identifiable, Equatable {
    let id = UUID()
    let text: String
}

/// 整个 App 的状态和操作。Rust 那边的接口都在这里调；界面只读这里的状态、调这里的方法。
@MainActor
@Observable
final class Core {
    static let shared = Core()

    @ObservationIgnored private var p2p: P2p?
    @ObservationIgnored private lazy var bridge = Bridge(core: self)
    @ObservationIgnored private var termSeq = 1
    @ObservationIgnored private var background: UIBackgroundTaskIdentifier = .invalid
    /// 界面在前台；回到前台的时间：刚回来那一会儿断的也算在后台断的
    @ObservationIgnored private var active = true
    @ObservationIgnored private var activeAt = ContinuousClock.now
    /// 在后台断了、回到前台要自己连回去的设备（公钥）
    @ObservationIgnored private var lost: Set<String> = []

    var start: StartState = .starting
    var overview: Overview?
    var transfers: [TransferView] = []
    /// 连着的设备：公钥 → 连接
    var conns: [String: Connected] = [:]
    /// 各设备的会话列表：公钥 → 列表
    var sessions: [String: SessionsState] = [:]
    /// 各连接上装了的 AI：连接编号 → 检测结果（被控端还有五分钟缓存）
    var agents: [UInt64: AgentsState] = [:]
    var terms: [RemoteTerminal] = []
    var tab: MainTab = .devices
    /// 选中的东西（右栏 / 推进去的页面）。设备、会话两个标签各有一套分栏，只在 navTab 那个标签里显示，
    /// 免得同一个终端在两个标签里各开一份；选了新东西就归到当前标签（在设置标签时归到设备标签）
    var selection: Selection? {
        get { selectionValue }
        set {
            if newValue != nil { navTab = tab == .settings ? .devices : tab }
            selectionValue = newValue
        }
    }
    private var selectionValue: Selection?
    /// selection 归哪个标签
    private(set) var navTab: MainTab = .devices
    /// 某个标签里该显示的选中项：不归它的当没选
    func selection(in tab: MainTab) -> Selection? { navTab == tab ? selection : nil }
    var path: [Route] = []
    /// 正在连哪台设备（公钥）；手输设备码时是 "new"
    var connecting: String?
    /// 正在连的设备叫什么：扫码连的新设备列表里还没有，首页顶上显示一张卡片
    var connectingName: String?
    /// 正在连的是别人分享的会话：不用等对方同意，提示的字不一样
    private(set) var openingShare = false
    /// 回到前台后正在自己连回去的设备（公钥）：设备页、终端页显示“正在重新连接…”
    var reconnecting: Set<String> = []
    var prompt: ConnectPrompt?
    var scanning = false
    /// 正在看的远程画面（全屏盖在最上面）
    var screen: RemoteScreen?
    var fileRequest: FileRequestView?
    var settings: SettingsView?
    var savingSettings = false
    /// 中继页：自己的列表、共享来的；测速结果按地址存
    var relayPool: MobileRelayPool?
    var relayProbes: [String: MobileRelayProbe] = [:]
    var probingRelays = false
    var savingRelays = false
    var notice: Notice?
    /// 输入栏上传文件：终端 → 传输编号（还在复制、没拿到编号时是空字符串），“+”按钮转圈
    var uploading: [Int: String] = [:]
    /// 输入栏上传完的文件在对方电脑上的路径（已经按对方的命令行加好引号）：终端 → 要填进输入框的字，输入栏取走
    var uploaded: [Int: String] = [:]
    /// 从通知、实时活动、桌面小组件、控制中心点进来要打开的目标：App 还没启动好、设备还没连上时先记着
    @ObservationIgnored private var pendingRoute: WidgetRoute?
    /// 从别的 App 点进来的分享链接：App 还没启动好时先记着，好了再问要不要打开
    @ObservationIgnored private var pendingShare: String?

    // MARK: 启动

    func startCore() {
        start = .starting
        let fm = FileManager.default
        let support = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent("p2pcli")
        // 收到的文件放在用户选的文件夹（一般是“下载”）；没选过就放“文件”App 里 P2PCLI 自己的文件夹（Info.plist 开了 UIFileSharingEnabled）
        let inbox = resolveInbox() ?? fm.urls(for: .documentDirectory, in: .userDomainMask)[0].appendingPathComponent("Inbox")
        try? fm.createDirectory(at: support, withIntermediateDirectories: true)
        try? fm.createDirectory(at: inbox, withIntermediateDirectories: true)
        let config = MobileConfig(
            dataDir: support.path,
            inboxDir: inbox.path,
            deviceName: UIDevice.current.name,
            server: nil,
            relay: nil,
            proxy: nil,
            appVersion: Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String,
            platform: nil
        )
        let listener = bridge
        Task {
            do {
                // 启动要等网络起来，会阻塞一会儿：放到后台线程
                let p = try await Task.detached { try P2p.start(config: config, listener: listener) }.value
                p2p = p
                await refreshOverview()
                start = .ready
                if let link = pendingShare {
                    pendingShare = nil
                    confirmShare(link)
                }
                if let r = pendingRoute ?? WidgetStore.consumePendingRoute() {
                    pendingRoute = nil
                    handleRoute(r)
                }
            } catch {
                start = .failed(errorText(error))
            }
        }
    }

    // MARK: 页面

    /// 所有设备上有多少个 AI 会话在等确认或疑似卡住（底栏“会话”红点/提醒用）
    var waitingAgentCount: Int {
        var seen = Set<String>()
        var count = 0
        for d in overview?.devices ?? [] where seen.insert(d.endpointId).inserted {
            let list = sessions[d.endpointId]?.list ?? d.sessions
            var seenSessions = Set<String>()
            for s in list where seenSessions.insert(s.id).inserted {
                if let a = s.agent, a.state == .waiting || a.stalled {
                    count += 1
                }
            }
        }
        return count
    }

    func selectTab(_ next: MainTab) {
        tab = next
        switch next {
        case .devices:
            break
        case .sessions:
            Task { await refreshAllSessions() }
        case .settings:
            loadSettingsIfNeeded()
        }
    }

    /// 刷新总览以及所有已连接设备的会话列表
    func refreshAllSessions() async {
        await refreshOverview()
        let ids = Array(conns.keys)
        await withTaskGroup(of: Void.self) { group in
            for eid in ids {
                group.addTask { await self.loadSessions(eid) }
            }
        }
    }

    /// 从跨设备“会话”页点某条会话：已连接直接进终端，未连接则先连上设备再自动打开该会话
    func openSessionFromOverview(endpointId: String, sessionId: String) {
        if conns[endpointId] != nil {
            openTerminal(endpointId, sessionId)
        } else if reconnecting.contains(endpointId) {
            pendingRoute = .session(endpointId: endpointId, sessionId: sessionId)
        } else if let d = device(endpointId) {
            pendingRoute = .session(endpointId: endpointId, sessionId: sessionId)
            openDevice(d)
        }
    }

    /// 列表里点了东西（或者窄屏时退回了首页）
    func select(_ value: Selection?) {
        switch value {
        case .device(let id)?:
            if conns[id] != nil {
                selection = value
                path = []
            } else if let d = device(id) {
                // 避开在 UICollectionView didSelectItemAt 回调里同步改 connecting 触发列表重排
                Task { @MainActor in self.openDevice(d) }
            }
        case .term?:
            selection = value
            path = []
        case nil:
            selection = nil
            path = []
        }
    }

    func device(_ id: String) -> DeviceView? {
        overview?.devices.first { $0.endpointId == id } ?? overview?.nearby.first { $0.endpointId == id }
    }

    func deviceName(_ id: String) -> String {
        if let d = device(id) { return d.remark ?? d.name }
        return conns[id]?.name ?? ""
    }

    /// 只靠别人分享的会话连着（连过）这台设备：只能用分享来的会话，别的功能都不行
    func isLimited(_ endpointId: String) -> Bool {
        conns[endpointId]?.limited ?? device(endpointId)?.limited ?? false
    }

    /// 会话是自己开的：能结束、能分享。别人分享来的都不行
    func ownsSession(_ endpointId: String, _ s: SessionView) -> Bool {
        s.sharedBy == nil && !isLimited(endpointId)
    }

    func notify(_ text: String) {
        let n = Notice(text: text)
        notice = n
        Task {
            try? await Task.sleep(for: .seconds(2.6))
            if notice == n { notice = nil }
        }
    }

    // MARK: Rust 的回调（Bridge 已经切到主线程）

    fileprivate func onDisconnected(_ connId: UInt64, _ reason: String) {
        // 对方取消了分享：不用再连，说一声
        if let c = conns.first(where: { $0.value.connId == connId })?.value, c.limited, reason == "对方取消了会话分享" {
            conns[c.endpointId] = nil
            notify(t("对方取消了会话分享"))
            syncWidgetSnapshot()
            return
        }
        // 自己点的断开在 disconnect 里已经从 conns 拿掉了，这里还在的是对方关了或者网络断了。
        // 在后台断的（多半是被系统挂起了），回到前台自己连回去
        if let eid = conns.first(where: { $0.value.connId == connId })?.key,
           device(eid) != nil, !active || ContinuousClock.now - activeAt < .seconds(15) {
            lost.insert(eid)
        }
        if let eid = conns.first(where: { $0.value.connId == connId })?.key, screen?.endpointId == eid { screen?.connectionLost() }
        conns = conns.filter { $0.value.connId != connId }
        if active { reconnectLost() }
        syncWidgetSnapshot()
    }

    fileprivate func onTransfers(_ list: [TransferView]) {
        let before = Dictionary(uniqueKeysWithValues: transfers.map { ($0.id, $0) })
        transfers = list
        settleUploads(list)
        let mine = Set(uploading.values)
        for x in list {
            // 输入栏上传的不提示“已发给”：路径填进输入框就是结果
            guard let old = before[x.id], old.state != x.state, x.outgoing, !mine.contains(x.id) else { continue }
            if x.state == .done {
                notify(t("已发给 {{name}}：{{label}}", ["name": x.peerName, "label": x.label]))
            } else if x.state == .failed {
                notify(t("没发出去：{{error}}", ["error": x.error.map(tr) ?? x.label]))
            }
        }
    }

    fileprivate func onFileRequest(_ r: FileRequestView) { fileRequest = r }

    fileprivate func onFileRequestCancelled(_ id: UInt64) {
        if fileRequest?.id == id { fileRequest = nil }
    }

    func respondFiles(_ accept: Bool) {
        guard let r = fileRequest else { return }
        fileRequest = nil
        p2p?.respondFiles(id: r.id, accept: accept)
    }

    func refreshOverview() async {
        guard let p = p2p else { return }
        let next = await Task.detached { p.overview() }.value
        if next != overview {
            overview = next
        }
        syncWidgetSnapshot()
    }

    func scanNearby() {
        guard let p = p2p else { return }
        Task {
            do {
                _ = try await p.scanNearby()
                await refreshOverview()
            } catch {
                notify(t("扫描失败：{{error}}", ["error": errorText(error)]))
            }
        }
    }

    // MARK: 连接

    /// 点了列表里的设备：连着就进会话页，没连着先连
    func openDevice(_ d: DeviceView) {
        if conns[d.endpointId] != nil || reconnecting.contains(d.endpointId) {
            selection = .device(d.endpointId)
            path = []
            return
        }
        // 局域网里在线就按公钥直接连，不经过牵线服务器
        let target = d.lanOnline || d.code == nil ? d.endpointId : d.code!
        connect(target, password: nil, endpointId: d.endpointId, name: d.remark ?? d.name)
    }

    /// 连接面板里点“连接”；mutual 是连上以后再请对方电脑信任本机（“互相信任”）
    func submitPrompt(target: String, password: String, mutual: Bool) {
        guard let p = prompt else { return }
        let t = target.trimmingCharacters(in: .whitespacesAndNewlines)
        connect(t.isEmpty ? p.target : t, password: password, endpointId: p.endpointId, name: p.name, mutual: mutual)
    }

    func connectPair(_ pair: PairInfo) {
        connect(pair.code ?? pair.id, password: pair.password, endpointId: pair.id, name: pair.name.isEmpty ? nil : pair.name)
    }

    /// 从别的 App 点了分享链接（p2pcli://share?…）：链接可能来自任何网页、聊天，先问一句再连
    private func confirmShare(_ link: String) {
        guard start == .ready else {
            pendingShare = link
            return
        }
        TopAlert.ask(title: t("打开别人分享的会话？"), message: t("会连到对方的电脑。只打开信得过的人发来的链接。"),
                     confirm: t("打开")) { [weak self] in
            self?.prompt = nil
            self?.openShare(link)
        }
    }

    /// 打开别人分享的会话：扫码、粘贴的直接到这里，从 App 外面点的先经过 confirmShare。
    /// 从连接面板来的面板先留着，连不上时原因显示在里面
    func openShare(_ link: String) {
        scanning = false
        guard connecting == nil else {
            notify(t("正在连接别的设备，稍后再打开分享的会话"))
            return
        }
        closeScreen()
        pendingRoute = nil
        prompt?.error = nil
        notify(t("正在打开分享的会话…"))
        connect(link, password: nil, endpointId: nil, name: nil, share: true)
    }

    /// 打开扫码页；从连接面板里点的先把面板关了
    func openScan() {
        guard connecting == nil else { return }
        prompt = nil
        scanning = true
    }

    /// 打开输入设备码面板；扫码页开着时先关掉
    func openConnect() {
        guard connecting == nil else { return }
        scanning = false
        prompt = ConnectPrompt()
    }

    /// 扫码页里点“输入设备码”：换成连接面板
    func scanToManual() {
        scanning = false
        prompt = ConnectPrompt()
    }

    /// 扫到了电脑的二维码：关掉扫码页，用里面的设备码和密码去连
    func scanned(_ pair: PairInfo) {
        scanning = false
        connectPair(pair)
    }

    private func connect(_ target: String, password: String?, endpointId: String?, name: String?, mutual: Bool = false, share: Bool = false) {
        guard let p = p2p, connecting == nil else { return }
        connecting = endpointId ?? "new"
        connectingName = name
        openingShare = share
        Task {
            defer {
                connecting = nil
                connectingName = nil
                openingShare = false
            }
            do {
                var c = try await p.connect(target: target, password: password)
                let shared = c.sharedSession
                if share, let old = conns[c.endpointId] {
                    if !old.limited, c.limited, await Self.alive(p, old.connId) {
                        // 本来就平常连着这台电脑，什么都能用：留着原来的连接，分享的会话在它上面一样能开
                        p.disconnect(connId: c.connId)
                        c = old
                    } else {
                        p.disconnect(connId: old.connId)
                    }
                }
                lost.remove(c.endpointId)
                conns[c.endpointId] = c
                reviveTerminals(c)
                prompt = nil
                // 新设备要先进列表，列表的选中才对得上
                await refreshOverview()
                if let shared {
                    // 别人分享的：直接打开那个会话的终端
                    if tab == .settings { tab = .devices }
                    selection = nil
                    path = []
                    openTerminal(c.endpointId, shared)
                } else {
                    selection = .device(c.endpointId)
                    path = []
                }
                if mutual { requestTrust(c) }
                Push.shared.connected(c)
                await loadSessions(c.endpointId)
                syncWidgetSnapshot()
                if let r = pendingRoute, routeTargets(r, endpointId: c.endpointId) {
                    pendingRoute = nil
                    handleRoute(r)
                }
            } catch P2pError.Rejected(let reason, let detail) {
                // 分享链接不用密码；要密码的是对方版本太旧，填了也没用
                if !share && (reason == .needPassword || reason == .badPassword) {
                    // 要密码：弹出面板填密码；密码不对时说一声
                    prompt = ConnectPrompt(endpointId: endpointId, name: name, target: target,
                                           error: reason == .badPassword ? tr(detail) : nil, mutual: mutual)
                } else {
                    pendingRoute = nil
                    showError(tr(detail))
                    // 对方取消了分享：这台设备不再算“分享来的”
                    if reason == .shareInvalid { await refreshOverview() }
                }
            } catch {
                pendingRoute = nil
                showError(errorText(error))
            }
        }
    }

    /// 面板开着时错误显示在面板里，不然弹一句提示
    private func showError(_ message: String) {
        if prompt != nil { prompt?.error = message } else { notify(message) }
    }

    /// 请刚连上的电脑也信任本机：以后连它不用配对密码、不用它那边点同意。
    /// 只有这次是输对配对密码连上的才行，不然对方会拒绝
    private func requestTrust(_ c: Connected) {
        guard let p = p2p else { return }
        Task {
            do {
                try await p.requestTrust(connId: c.connId)
                notify(t("已和 {{name}} 互相信任，以后连它不用密码", ["name": deviceName(c.endpointId)]))
            } catch {
                notify(t("没记下互相信任：{{error}}", ["error": errorText(error)]))
            }
        }
    }

    /// 从设备列表里删掉一台设备：连着的先断开。以后要再连得重新输入设备码
    func forgetDevice(_ endpointId: String) {
        guard let p = p2p else { return }
        lost.remove(endpointId)
        if conns[endpointId] != nil { disconnect(endpointId) }
        do {
            try p.forgetDevice(endpointId: endpointId)
        } catch {
            notify(errorText(error))
            return
        }
        sessions[endpointId] = nil
        if selection == .device(endpointId) {
            selection = nil
            path = []
        }
        Task { await refreshOverview() }
    }

    func disconnect(_ endpointId: String) {
        lost.remove(endpointId)
        guard let c = conns[endpointId] else { return }
        p2p?.disconnect(connId: c.connId)
        conns[endpointId] = nil
        if screen?.endpointId == endpointId { closeScreen() }
        for x in terms where x.endpointId == endpointId { x.close() }
        terms.removeAll { $0.endpointId == endpointId }
        selection = nil
        path = []
        syncWidgetSnapshot()
    }

    // MARK: 远程画面

    /// 对方能不能远程控制（新版本的 macOS、Windows）
    func supportsScreen(_ endpointId: String) -> Bool {
        guard let p = p2p, let c = conns[endpointId] else { return false }
        return p.supportsScreen(connId: c.connId)
    }

    func openScreen(_ endpointId: String) {
        guard let p = p2p, let c = conns[endpointId], !c.limited, screen == nil else { return }
        let s = RemoteScreen(endpointId: endpointId, name: deviceName(endpointId),
                             platform: device(endpointId)?.platform ?? c.platform) { [weak self] quality, codecs, listener in
            // 现取连接：断线重连以后编号变了
            guard let now = self?.conns[endpointId] else { throw P2pError.Disconnected }
            return try await p.openScreen(connId: now.connId, quality: quality, control: true, codecs: codecs, listener: listener)
        }
        screen = s
        s.open()
    }

    /// 手机连着什么网、上次测的结果
    @ObservationIgnored let net = NetWatcher()

    /// 检测手机自己的网络，要几秒
    func checkNetwork() async throws -> NetCheck {
        guard let p = p2p else { throw P2pError.Disconnected }
        return try await p.checkNetwork()
    }

    /// 连接详情；断着的时候没有
    func connStats(_ endpointId: String) async -> ConnStatsView? {
        guard let p = p2p, let connId = conns[endpointId]?.connId else { return nil }
        return await Task.detached { try? p.connStats(connId: connId) }.value
    }

    func closeScreen() {
        screen?.stop()
        screen = nil
    }

    /// 画面断开后点“重新打开”：设备还连着就直接开，也断了就先连回去（连上后 reviveScreen 接着打开）
    func reopenScreen() {
        guard let s = screen else { return }
        if conns[s.endpointId] != nil {
            s.open(waitDirect: true)
        } else {
            s.reopenWhenConnected()
            lost.insert(s.endpointId)
            reconnectQuietly(s.endpointId)
        }
    }

    /// 设备连回来了：看到一半断掉的画面接着打开
    private func reviveScreen(_ endpointId: String) {
        if let s = screen, s.endpointId == endpointId, s.interrupted { s.open(waitDirect: true) }
    }

    // MARK: 会话

    func loadSessions(_ endpointId: String) async {
        guard let p = p2p, let c = conns[endpointId] else { return }
        do {
            let list = try await p.listSessions(connId: c.connId)
            let before = sessions[endpointId]?.list
            sessions[endpointId] = SessionsState(list: list, error: nil)
            Push.shared.sessionsChanged(endpointId, before: before, after: list)
            syncWidgetSnapshot()
        } catch {
            sessions[endpointId] = SessionsState(list: sessions[endpointId]?.list, error: errorText(error))
        }
    }

    func endSession(_ endpointId: String, _ sessionId: String) {
        guard let p = p2p, let c = conns[endpointId] else { return }
        Task {
            do {
                try await p.endSession(connId: c.connId, sessionId: sessionId)
                for x in terms where x.endpointId == endpointId && x.sessionId == sessionId { closeTerminal(x.key) }
                await loadSessions(endpointId)
                notify(t("会话已结束"))
            } catch {
                notify(t("结束会话失败：{{error}}", ["error": errorText(error)]))
            }
        }
    }

    // MARK: 会话分享

    /// 对方电脑能不能分享会话：版本太旧的不行
    func supportsSessionShare(_ endpointId: String) -> Bool {
        guard let p = p2p, let c = conns[endpointId] else { return false }
        return p.supportsSessionShare(connId: c.connId)
    }

    /// 生成一条新的分享链接：10 分钟内有效，只能用一次
    func shareSession(_ endpointId: String, _ sessionId: String) async throws -> ShareLinkView {
        guard let p = p2p, let c = conns[endpointId] else { throw P2pError.Disconnected }
        return try await p.shareSession(connId: c.connId, sessionId: sessionId)
    }

    /// 这个会话分享给了哪些设备、有哪些还没用的链接
    func sessionShares(_ endpointId: String, _ sessionId: String) async throws -> [SessionShareView] {
        guard let p = p2p, let c = conns[endpointId] else { throw P2pError.Disconnected }
        return try await p.sessionShares(connId: c.connId, sessionId: sessionId)
    }

    /// 取消一条分享：正在用的设备马上断开，没用的链接作废
    func revokeSessionShare(_ endpointId: String, _ sessionId: String, shareId: String) async throws {
        guard let p = p2p, let c = conns[endpointId] else { throw P2pError.Disconnected }
        try await p.revokeSessionShare(connId: c.connId, sessionId: sessionId, shareId: shareId)
    }

    /// 给会话起备注（手机上显示的名字），空着是去掉备注；只存在本机
    func renameSession(_ endpointId: String, _ sessionId: String, remark: String) async {
        guard let p = p2p else { return }
        do {
            try p.setSessionRemark(endpointId: endpointId, sessionId: sessionId,
                                   remark: remark.trimmingCharacters(in: .whitespacesAndNewlines))
            notify(t("会话备注已保存"))
        } catch {
            notify(t("保存失败：{{error}}", ["error": errorText(error)]))
        }
        await loadSessions(endpointId)
        await refreshOverview()
    }

    /// 从通知、实时活动点进来：打开这个会话的终端
    func openSession(endpointId: String?, sessionId: String) {
        guard !sessionId.isEmpty else { return }
        handleRoute(.session(endpointId: endpointId, sessionId: sessionId))
    }

    /// 响应 p2pcli:// 链接：别人分享的会话（先问再开），小组件、实时活动的跳转
    func handleURL(_ url: URL) {
        if url.scheme?.lowercased() == "p2pcli", url.host?.lowercased() == "share" {
            let link = url.absoluteString
            if isShareLink(text: link) { confirmShare(link) } else { notify(t("会话分享链接不完整")) }
        } else if let route = WidgetRoute.parse(url) {
            handleRoute(route)
        }
    }

    /// 响应小组件、控制中心、长按图标快捷方式、通知、实时活动发起的跳转：App 未就绪或设备未连上时先记着，连上后自动直达
    func handleRoute(_ route: WidgetRoute) {
        guard p2p != nil else {
            pendingRoute = route
            return
        }
        // 正全屏看着远程画面时，跳去别的动作先把全屏关掉，免得把新页面盖住
        if let activeScreen = screen {
            if case .screen(let eid) = route, resolveEndpoint(eid) == activeScreen.endpointId {
                return
            }
            closeScreen()
        }
        // 从外面跳进来要看设备、会话：停在设置标签时先回设备标签
        if tab == .settings, route != .scan, route != .connect, route != .sessions { tab = .devices }
        switch route {
        case .scan:
            openScan()
        case .connect:
            openConnect()
        case .sessions:
            scanning = false
            prompt = nil
            selectTab(.sessions)
        case .device(let eid):
            if conns[eid] != nil {
                selection = .device(eid)
                path = []
            } else if reconnecting.contains(eid) {
                pendingRoute = .device(endpointId: eid)
            } else if let d = device(eid) {
                openDevice(d)
            }
        case .session(let endpointId, let sessionId):
            guard !sessionId.isEmpty else { return }
            let found = endpointId
                ?? sessions.first { $0.value.list?.contains { $0.id == sessionId } == true }?.key
                ?? overview?.devices.first { $0.sessions.contains { $0.id == sessionId } }?.endpointId
            guard let eid = found else { return }
            if reconnecting.contains(eid) {
                // 回到前台正在自己连回去：连上了再开
                pendingRoute = .session(endpointId: eid, sessionId: sessionId)
            } else if conns[eid] != nil {
                openTerminal(eid, sessionId)
            } else if let d = device(eid) {
                pendingRoute = .session(endpointId: eid, sessionId: sessionId)
                openDevice(d)
            }
        case .terminal(let endpointId):
            guard let eid = resolveEndpoint(endpointId) else { return }
            if reconnecting.contains(eid) {
                pendingRoute = .terminal(endpointId: eid)
            } else if conns[eid] != nil {
                let list = sessions[eid]?.list ?? device(eid)?.sessions ?? []
                let preferred = bestSessionId(in: list)
                openTerminal(eid, preferred)
            } else if let d = device(eid) {
                pendingRoute = .terminal(endpointId: eid)
                openDevice(d)
            }
        case .newTerminal(let endpointId):
            guard let eid = resolveEndpoint(endpointId) else { return }
            if reconnecting.contains(eid) {
                pendingRoute = .newTerminal(endpointId: eid)
            } else if conns[eid] != nil {
                openTerminal(eid, nil)
            } else if let d = device(eid) {
                pendingRoute = .newTerminal(endpointId: eid)
                openDevice(d)
            }
        case .screen(let endpointId):
            guard let eid = resolveEndpoint(endpointId) else { return }
            if reconnecting.contains(eid) {
                pendingRoute = .screen(endpointId: eid)
            } else if conns[eid] != nil {
                if supportsScreen(eid) {
                    openScreen(eid)
                } else {
                    selection = .device(eid)
                    path = []
                    notify(t("这台设备暂不支持远程控制"))
                }
            } else if let d = device(eid) {
                pendingRoute = .screen(endpointId: eid)
                openDevice(d)
            }
        }
    }

    private func resolveEndpoint(_ endpointId: String?) -> String? {
        if let endpointId, !endpointId.isEmpty { return endpointId }
        if case .device(let eid)? = selection { return eid }
        // 只分享了会话给本机的电脑开不了终端、看不了屏幕，先挑别的
        if let first = overview?.devices.first(where: { !$0.limited }) ?? overview?.devices.first { return first.endpointId }
        return conns.keys.first
    }

    private func routeTargets(_ route: WidgetRoute, endpointId: String) -> Bool {
        switch route {
        case .session(let eid, _), .terminal(let eid), .newTerminal(let eid), .screen(let eid):
            return eid == endpointId
        case .device(let eid):
            return eid == endpointId
        case .scan, .connect, .sessions:
            return false
        }
    }

    /// 一键进终端时挑最值得接回的会话：等确认 > 卡住 > 干活中 > 最近创建
    private func bestSessionId(in list: [SessionView]) -> String? {
        guard !list.isEmpty else { return nil }
        return list.min { a, b in
            let pa = sessionPriority(a)
            let pb = sessionPriority(b)
            if pa != pb { return pa < pb }
            return a.createdAt > b.createdAt
        }?.id
    }

    private func sessionPriority(_ s: SessionView) -> Int {
        guard let a = s.agent else { return 4 }
        if a.state == .waiting { return 0 }
        if a.stalled { return 1 }
        if a.state == .working { return 2 }
        return 3
    }

    /// 把设备、会话和 AI 状态写成轻量快照进 App Group，供桌面/锁屏/控制中心小组件读取
    func syncWidgetSnapshot() {
        let now = Date().timeIntervalSince1970
        let rawDevices = overview?.devices ?? []
        var widgetDevices: [WidgetDevice] = []
        var widgetSessions: [(priority: Int, createdAt: UInt64, item: WidgetSession)] = []

        for d in rawDevices.prefix(20) {
            let liveList = sessions[d.endpointId]?.list ?? d.sessions
            let titles = Format.sessionTitles(liveList)
            let devName = d.remark ?? d.name
            var activeAgents = 0
            var waitingAgents = 0
            for s in liveList {
                var status: String?
                var detail = s.command ?? ""
                if let a = s.agent {
                    if a.state == .waiting {
                        status = "waiting"
                        waitingAgents += 1
                        activeAgents += 1
                        if let ctx = a.approval?.context, !ctx.isEmpty { detail = ctx }
                    } else if a.stalled {
                        status = "stalled"
                        activeAgents += 1
                    } else if a.state == .working {
                        status = "working"
                        activeAgents += 1
                    } else {
                        status = "idle"
                    }
                }
                let item = WidgetSession(
                    endpointId: d.endpointId,
                    deviceName: devName,
                    sessionId: s.id,
                    title: titles[s.id] ?? s.agent?.name ?? t("会话"),
                    cwd: Format.shortPath(s.currentPath),
                    agentName: s.agent?.name,
                    agentKind: s.agent?.kind,
                    agentStatus: status,
                    detail: detail,
                    updatedAt: Double(s.createdAt)
                )
                widgetSessions.append((sessionPriority(s), s.createdAt, item))
            }
            // 只分享了会话给本机的电脑：会话照样列出来，但不进“常用电脑”，那里都是开终端、看屏幕的按钮
            if isLimited(d.endpointId) { continue }
            let pathKind: String? = {
                if d.lanOnline { return "lan" }
                switch (conns[d.endpointId]?.path ?? d.path)?.kind {
                case .ipv6?, .ipv4?, .local?: return "direct"
                case .relay?: return "relay"
                default: return nil
                }
            }()
            widgetDevices.append(WidgetDevice(
                endpointId: d.endpointId,
                name: devName,
                platform: d.platform,
                sessionCount: liveList.count,
                activeAgents: activeAgents,
                waitingAgents: waitingAgents,
                lastPathKind: pathKind
            ))
        }

        let sortedSessions = widgetSessions
            .sorted { a, b in
                if a.priority != b.priority { return a.priority < b.priority }
                return a.createdAt > b.createdAt
            }
            .prefix(12)
            .map(\.item)

        let snap = WidgetSnapshot(
            updatedAt: now,
            isEnglish: I18n.shared.isEnglish,
            devices: widgetDevices,
            sessions: Array(sortedSessions)
        )
        if WidgetStore.saveSnapshot(snap) {
            WidgetCenter.shared.reloadAllTimelines()
        }
        QuickActions.sync(devices: widgetDevices, totalSessions: widgetSessions.count, waitingAgents: waitingAgentCount)
    }

    /// 现在屏幕上那个终端的会话：前台收到它的通知就不再弹横幅
    var visibleSessionId: String? {
        guard tab == navTab else { return nil }
        var key: Int?
        if case .term(let k)? = path.last { key = k } else if path.isEmpty, case .term(let k)? = selection { key = k }
        return key.flatMap { k in terms.first { $0.key == k }?.sessionId }
    }

    // MARK: 终端

    /// 打开一个会话；sessionId 为空是新建。已经开着就切过去
    func openTerminal(_ endpointId: String, _ sessionId: String?) {
        guard let p = p2p, let c = conns[endpointId] else { return }
        if sessionId == nil && c.limited {
            notify(t("这台电脑只分享了会话给你，不能用别的功能"))
            return
        }
        if let id = sessionId,
           let existing = terms.first(where: { $0.endpointId == endpointId && $0.sessionId == id && $0.state != .closed }) {
            return goTerminal(existing.key)
        }
        let connId = c.connId
        let term = RemoteTerminal(key: termSeq, endpointId: endpointId, connId: connId, sessionId: sessionId) { cols, rows, listener in
            try await p.openTerminal(connId: connId, sessionId: sessionId, cols: cols, rows: rows, listener: listener)
        }
        termSeq += 1
        // 同一个会话之前断开的那个换掉
        let stale = terms.filter { sessionId != nil && $0.endpointId == endpointId && $0.sessionId == sessionId }
        for x in stale { forget(x.key) }
        terms.append(term)
        goTerminal(term.key)
    }

    /// 已经在终端页：原地换；在设备页：推进去；其他：直接显示
    private func goTerminal(_ key: Int) {
        if let last = path.last, case .term = last {
            path[path.count - 1] = .term(key)
        } else if path.isEmpty, case .term = selection {
            selection = .term(key)
        } else if case .device = selection {
            path.append(.term(key))
        } else {
            selection = .term(key)
            path = []
        }
    }

    /// 关掉手机上的这个终端，会话在对方电脑上接着跑
    func closeTerminal(_ key: Int) {
        guard let term = terms.first(where: { $0.key == key }) else { return }
        term.close()
        forget(key)
        if selection == .term(key) {
            selection = conns[term.endpointId] != nil ? .device(term.endpointId) : nil
        }
    }

    private func forget(_ key: Int) {
        terms.removeAll { $0.key == key }
        path.removeAll { $0 == .term(key) }
        uploading[key] = nil
        uploaded[key] = nil
    }

    /// 断开的终端重新连：连接还在就接回同一个会话，不然先重连设备
    func reopen(_ term: RemoteTerminal) {
        if conns[term.endpointId] != nil {
            let (eid, sid) = (term.endpointId, term.sessionId)
            closeTerminal(term.key)
            openTerminal(eid, sid)
        } else {
            let d = device(term.endpointId)
            closeTerminal(term.key)
            // 分享来的：连上以后直接回到这个会话
            if let d, d.limited, connecting == nil, let sid = term.sessionId {
                pendingRoute = .session(endpointId: d.endpointId, sessionId: sid)
            }
            if let d { openDevice(d) } else { notify(t("找不到这台设备，请回到首页重新连接")) }
        }
    }

    func chooseOption(_ term: RemoteTerminal, approvalId: String, optionId: UInt64) {
        guard let p = p2p, let session = term.sessionId else { return }
        Task {
            do {
                try await p.chooseAgentOption(connId: term.connId, sessionId: session, approvalId: approvalId, optionId: optionId)
            } catch {
                notify(errorText(error))
            }
            await loadSessions(term.endpointId)
        }
    }

    // MARK: 切 AI 的模型、思考强度、权限

    /// 这个终端的会话里，AI 的某一项（model、effort、mode）现在的样子
    private func agentControl(_ term: RemoteTerminal, _ what: String) -> AgentControlView? {
        sessions[term.endpointId]?.list?.first { $0.id == term.sessionId }?.agent?.controls.first { $0.what == what }
    }

    /// 隔 250 毫秒重新读一次会话列表，直到这一项的当前值满足 ok；超时返回 nil
    private func waitControl(_ term: RemoteTerminal, _ what: String, ms: Int, until ok: (String?) -> Bool) async -> String? {
        let deadline = Date().addingTimeInterval(Double(ms) / 1000)
        while Date() < deadline {
            try? await Task.sleep(for: .milliseconds(250))
            await loadSessions(term.endpointId)
            let current = agentControl(term, what)?.current
            if ok(current) { return current }
        }
        return nil
    }

    /// 切到某一档，照用户自己在终端里的做法（和桌面一样）：模型、思考强度粘贴“/model 档位”再回车；
    /// 权限按 Shift+Tab 轮换，每按一下等它真变了再按下一下，回到起点说明这一档这次启动没开。
    /// 切完重新读会话列表核对，到点没变就说一声
    func switchAgent(_ term: RemoteTerminal, _ control: AgentControlView, to choice: AgentChoiceView) async {
        let label = t(choice.label)
        if control.what == "mode" {
            var mode = control.current
            let start = mode
            var tries = 0
            while let before = mode, before != choice.id, tries < 6 {
                tries += 1
                term.send("\u{1b}[Z")
                mode = await waitControl(term, "mode", ms: 2000) { $0 != nil && $0 != before }
                if mode == start { break }
            }
            if mode != choice.id { notify(t("切不到{{label}}", ["label": label])) }
        } else {
            // 粘贴和回车分开发：Claude Code 这些一起收到会把回车当成粘贴内容
            term.paste("/\(control.what) \(choice.id)")
            try? await Task.sleep(for: .milliseconds(80))
            term.send("\r")
            if await waitControl(term, control.what, ms: 4000, until: { $0 == choice.id }) == nil {
                notify(control.what == "model" ? t("没切到 {{value}}", ["value": label]) : t("思考强度没切到{{value}}", ["value": label]))
            }
        }
    }

    /// 打开 AI 自己的选择框：“palette:xxx”是按 Ctrl+P 打开命令面板再粘贴 xxx（不回车，让用户自己确认）；
    /// 别的是粘贴命令再回车
    func openAgentPicker(_ term: RemoteTerminal, _ picker: String) {
        Task {
            if picker.hasPrefix("palette:") {
                term.send("\u{10}")
                try? await Task.sleep(for: .milliseconds(120))
                term.paste(String(picker.dropFirst("palette:".count)))
            } else {
                term.paste(picker)
                try? await Task.sleep(for: .milliseconds(80))
                term.send("\r")
            }
        }
    }

    // MARK: 启动 AI、选工作目录

    /// 检测对方电脑上装了哪些命令行 AI；已经有结果时不重复检测，refresh 时强制重新检测
    func scanAgents(_ connId: UInt64, refresh: Bool = false) {
        guard let p = p2p else { return }
        let current = agents[connId]
        if current?.scanning == true || (!refresh && current?.list != nil) { return }
        agents[connId] = AgentsState(list: current?.list, error: nil, scanning: true)
        Task {
            do {
                let list = try await p.installedAgents(connId: connId, refresh: refresh)
                agents[connId] = AgentsState(list: list, error: nil, scanning: false)
            } catch {
                agents[connId] = AgentsState(list: current?.list, error: errorText(error), scanning: false)
                if refresh { notify(t("检测 AI 失败：{{e}}", ["e": errorText(error)])) }
            }
        }
    }

    /// 在终端的会话里启动一个 AI（会话要停在空闲的命令提示符）
    func launchAgent(_ term: RemoteTerminal, kind: String, allowBypass: Bool) async {
        guard let p = p2p, let session = term.sessionId else { return }
        do {
            try await p.launchAgent(connId: term.connId, sessionId: session, kind: kind, allowBypass: allowBypass)
        } catch {
            notify(t("启动失败：{{e}}", ["e": errorText(error)]))
        }
        await loadSessions(term.endpointId)
    }

    /// 对方电脑上某个目录的子目录；路径空着是用户目录
    func listDir(_ connId: UInt64, path: String) async throws -> DirListingView {
        guard let p = p2p else { throw P2pError.Disconnected }
        return try await p.listDir(connId: connId, path: path)
    }

    /// 让终端的会话切到这个目录；出错时返回原因
    func changeDir(_ term: RemoteTerminal, path: String) async -> String? {
        guard let p = p2p, let session = term.sessionId else { return t("连接已断开") }
        do {
            try await p.changeDir(connId: term.connId, sessionId: session, path: path)
            await loadSessions(term.endpointId)
            return nil
        } catch {
            return errorText(error)
        }
    }

    // MARK: 传文件

    /// 系统选文件给的地址要先申请访问：复制到临时目录，再按路径发
    func sendFiles(_ endpointId: String, urls: [URL]) {
        guard let p = p2p, !urls.isEmpty else { return }
        Task {
            do {
                let paths = try await Task.detached { try urls.enumerated().map { try Self.stage($0.element, $0.offset) } }.value
                _ = try await Task.detached { try p.sendFiles(target: endpointId, paths: paths) }.value
                notify(t("开始发送 {{count}} 个文件", ["count": paths.count]))
            } catch {
                notify(t("发不了：{{error}}", ["error": errorText(error)]))
            }
        }
    }

    /// 输入栏的“+”：选好的文件、照片发到这个终端所在的电脑，传完把对方电脑上的路径填进输入框
    func uploadToComposer(_ term: RemoteTerminal, files: [URL] = [], photos: [PhotosPickerItem] = []) {
        guard let p = p2p, uploading[term.key] == nil, !(files.isEmpty && photos.isEmpty) else { return }
        let key = term.key
        let endpointId = term.endpointId
        uploading[key] = ""
        Task {
            do {
                var paths = try await Task.detached { try files.enumerated().map { try Self.stage($0.element, $0.offset) } }.value
                for (i, item) in photos.enumerated() {
                    if let m = try await item.loadTransferable(type: PickedMedia.self) {
                        paths.append(try PickedMedia.rename(m.url, index: i))
                    }
                }
                guard !paths.isEmpty else {
                    uploading[key] = nil
                    return
                }
                let id = try await Task.detached { try p.sendFiles(target: endpointId, paths: paths) }.value
                uploading[key] = id
                // 小文件可能在拿到编号之前就传完了：现在的列表也看一遍
                settleUploads(p.transfers())
            } catch {
                uploading[key] = nil
                notify(t("上传失败：{{error}}", ["error": errorText(error)]))
            }
        }
    }

    /// 输入栏上传的传完了：路径按对方的命令行加好引号，交给输入栏；失败了说一声
    private func settleUploads(_ list: [TransferView]) {
        for (key, id) in uploading where !id.isEmpty {
            guard let x = list.first(where: { $0.id == id }) else { continue }
            if x.state == .done {
                uploading[key] = nil
                guard !x.paths.isEmpty else {
                    // 对方版本太旧不回路径：只能说一声发到了
                    notify(t("已发给 {{name}}：{{label}}", ["name": x.peerName, "label": x.label]))
                    continue
                }
                let platform = terms.first { $0.key == key }.map { device($0.endpointId)?.platform ?? conns[$0.endpointId]?.platform ?? "" } ?? ""
                let text = x.paths.map { shellQuote(path: $0, platform: platform) }.joined(separator: " ") + " "
                uploaded[key] = (uploaded[key] ?? "") + text
            } else if x.state == .failed {
                uploading[key] = nil
                notify(t("上传失败：{{error}}", ["error": x.error.map(tr) ?? x.label]))
            }
        }
    }

    /// 输入栏取走上传完的路径
    func takeUploaded(_ key: Int) -> String? {
        uploaded.removeValue(forKey: key)
    }

    nonisolated static func stage(_ url: URL, _ index: Int) throws -> String {
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        // 每个文件一个子目录：同名的各放各的，发过去还是原来的名字
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("outgoing/\(Int(Date().timeIntervalSince1970 * 1000))-\(index)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let name = url.lastPathComponent.isEmpty ? "file-\(index)" : url.lastPathComponent
        let dest = dir.appendingPathComponent(name)
        try FileManager.default.copyItem(at: url, to: dest)
        return dest.path
    }

    // MARK: 推送

    /// 让连着的电脑在本机后台时推送 AI 的状态；nil 是退订。对方版本太旧不认时报错，调用的人不用管
    func pushSubscribe(_ c: Connected, _ sub: MobilePushSubscription?) async throws {
        guard let p = p2p else { return }
        try await p.pushSubscribe(connId: c.connId, sub: sub)
    }

    // MARK: 收件目录

    /// 用户在“文件”里选的收件文件夹，名字给设置页显示；没选过是 nil，文件放 App 自己的文件夹
    var inboxFolder: String?
    /// 正拿着读写权限的收件文件夹：权限要一直拿着，Rust 那边才能往里写
    @ObservationIgnored private var inboxAccess: URL?
    private static let inboxBookmarkKey = "inboxBookmark"

    /// iOS 不让 App 直接写系统的“下载”文件夹，只能用户在“文件”里选一次，存成书签，
    /// 以后每次启动凭书签拿回读写权限。没选过、书签失效（文件夹删了）时返回 nil
    private func resolveInbox() -> URL? {
        guard let data = UserDefaults.standard.data(forKey: Self.inboxBookmarkKey) else { return nil }
        var stale = false
        guard let url = try? URL(resolvingBookmarkData: data, options: [], relativeTo: nil, bookmarkDataIsStale: &stale),
              url.startAccessingSecurityScopedResource() else {
            return nil
        }
        if stale, let fresh = try? url.bookmarkData() {
            UserDefaults.standard.set(fresh, forKey: Self.inboxBookmarkKey)
        }
        inboxAccess = url
        inboxFolder = url.lastPathComponent
        return url
    }

    /// 用户在“文件”里选了收件文件夹：马上生效，下次启动也用它
    func chooseInbox(_ url: URL) {
        guard url.startAccessingSecurityScopedResource() else {
            notify(t("没有拿到这个文件夹的读写权限，换一个试试"))
            return
        }
        do {
            let bookmark = try url.bookmarkData()
            try p2p?.setInboxDir(dir: url.path)
            UserDefaults.standard.set(bookmark, forKey: Self.inboxBookmarkKey)
            inboxAccess?.stopAccessingSecurityScopedResource()
            inboxAccess = url
            inboxFolder = url.lastPathComponent
            settings = p2p?.settings()
            notify(t("收到的文件会放到“{{name}}”", ["name": url.lastPathComponent]))
        } catch {
            url.stopAccessingSecurityScopedResource()
            notify(errorText(error))
        }
    }

    // MARK: 设置

    func loadSettingsIfNeeded() {
        if settings == nil {
            settings = p2p?.settings()
        }
        relayPool = p2p?.relayPool()
    }

    func openSettings() {
        settings = p2p?.settings()
        relayPool = p2p?.relayPool()
        tab = .settings
    }

    /// 保存并马上生效；格式不对时返回原因
    func saveSettings(_ value: MobileSettings) async -> String? {
        guard let p = p2p, !savingSettings else { return nil }
        savingSettings = true
        defer { savingSettings = false }
        do {
            try await p.saveSettings(settings: value)
            settings = p.settings()
            notify(t("设置已保存"))
            await refreshOverview()
            return nil
        } catch {
            return errorText(error)
        }
    }

    // MARK: 中继

    func loadRelayPool() {
        relayPool = p2p?.relayPool()
    }

    /// 存自己的中继列表并马上生效（会换一套网络，开着的终端会断开）；出错时返回原因，列表回到存着的样子
    func saveRelayPool(includeOfficial: Bool, entries: [MobileRelay]) async -> String? {
        guard let p = p2p, !savingRelays else { return nil }
        savingRelays = true
        defer { savingRelays = false }
        do {
            try await p.saveRelayPool(includeOfficial: includeOfficial, entries: entries)
            relayPool = p.relayPool()
            await refreshOverview()
            return nil
        } catch {
            relayPool = p.relayPool()
            return errorText(error)
        }
    }

    /// 导入中继口令（扫码、粘贴）：成功时说一声，出错时返回原因
    func importRelay(_ text: String) async -> String? {
        guard let p = p2p else { return nil }
        do {
            let r = try await p.importRelayLink(text: text)
            relayPool = p.relayPool()
            notify(t("已导入中继 {{name}}", ["name": r.name]))
            await refreshOverview()
            Task { await probeRelays() }
            return nil
        } catch {
            return errorText(error)
        }
    }

    /// 测一遍自己的和共享来的中继
    func probeRelays() async {
        guard let p = p2p, !probingRelays else { return }
        probingRelays = true
        defer { probingRelays = false }
        let list = await p.probeRelays()
        relayProbes = Dictionary(list.map { (Self.relayKey($0.url), $0) }, uniquingKeysWith: { a, _ in a })
    }

    func relayProbe(_ url: String) -> MobileRelayProbe? {
        relayProbes[Self.relayKey(url)]
    }

    /// 不用某个共享来的中继了
    func removeSharedRelay(_ url: String) async {
        guard let p = p2p else { return }
        if await p.removeSharedRelay(url: url) {
            relayPool = p.relayPool()
        } else {
            notify(t("没删掉，稍后再试"))
        }
    }

    /// 测速结果和列表里的地址对上：去掉空格、末尾的斜杠，不分大小写
    private nonisolated static func relayKey(_ url: String) -> String {
        var s = url.trimmingCharacters(in: .whitespaces).lowercased()
        while s.hasSuffix("/") { s.removeLast() }
        return s
    }

    // MARK: 切到后台

    /// 切到后台时向系统多要一点时间，刚切出去又切回来连接不会断
    func enteredBackground() {
        active = false
        syncWidgetSnapshot()
        guard background == .invalid else { return }
        background = UIApplication.shared.beginBackgroundTask(withName: "p2pcli") { [weak self] in
            MainActor.assumeIsolated { self?.endBackground() }
        }
    }

    func becameActive() {
        let wasActive = active
        active = true
        activeAt = .now
        endBackground()
        screen?.resume()
        if let pending = WidgetStore.consumePendingRoute() {
            handleRoute(pending)
        }
        Task {
            await refreshOverview()
            // 在后台被挂起过：连接看着还在，其实可能早就不通了，先问一句
            if !wasActive { await dropDeadConnections() }
            reconnectLost()
        }
    }

    /// 每个连接读一次会话列表，几秒内没回的当作断了：断开，记下来重连
    private func dropDeadConnections() async {
        guard let p = p2p else { return }
        let snapshot = conns.map { (endpointId: $0.key, connId: $0.value.connId) }
        let dead = await withTaskGroup(of: (String, UInt64)?.self) { group in
            for c in snapshot {
                group.addTask { await Self.alive(p, c.connId) ? nil : (c.endpointId, c.connId) }
            }
            var out: [(String, UInt64)] = []
            for await x in group { if let x { out.append(x) } }
            return out
        }
        for (eid, connId) in dead where conns[eid]?.connId == connId {
            lost.insert(eid)
            if screen?.endpointId == eid { screen?.connectionLost() }
            conns[eid] = nil
            p.disconnect(connId: connId)
        }
    }

    /// 连接通不通：6 秒内读到会话列表算通。Rust 那边的调用取消不了，超时了就不等它
    private nonisolated static func alive(_ p: P2p, _ connId: UInt64) async -> Bool {
        let (stream, cont) = AsyncStream.makeStream(of: Bool.self)
        let call = Task { cont.yield((try? await p.listSessions(connId: connId)) != nil) }
        let timer = Task {
            try? await Task.sleep(for: .seconds(6))
            cont.yield(false)
        }
        defer {
            call.cancel()
            timer.cancel()
        }
        for await ok in stream { return ok }
        return false
    }

    private func reconnectLost() {
        for eid in lost where conns[eid] == nil { reconnectQuietly(eid) }
    }

    /// 不出声地连回一台设备：不弹面板、不换页面，连上后断掉的终端原地接回。
    /// 网络可能刚恢复，隔 2、4、8 秒再试；要密码、被拒了就不试了（再试只会让对方电脑一直弹窗），
    /// 留着终端页上的“重新连接”让用户自己点
    private func reconnectQuietly(_ eid: String) {
        guard let p = p2p, !reconnecting.contains(eid), connecting != eid else { return }
        reconnecting.insert(eid)
        Task {
            defer { reconnecting.remove(eid) }
            var failure = t("连接已断开")
            for wait in [0, 2, 4, 8] {
                if wait > 0 { try? await Task.sleep(for: .seconds(wait)) }
                // 又切到后台了：留着，下次回来再连
                guard active else { return }
                // 用户自己断开、删了，或者已经连上了
                guard lost.contains(eid), conns[eid] == nil, let d = device(eid) else {
                    lost.remove(eid)
                    return
                }
                let target = d.lanOnline || d.code == nil ? d.endpointId : d.code!
                do {
                    let c = try await p.connect(target: target, password: nil)
                    guard lost.contains(eid), conns[eid] == nil else {
                        p.disconnect(connId: c.connId)
                        return
                    }
                    lost.remove(eid)
                    conns[eid] = c
                    reviveTerminals(c)
                    reviveScreen(eid)
                    Push.shared.connected(c)
                    await refreshOverview()
                    await loadSessions(eid)
                    if let r = pendingRoute, routeTargets(r, endpointId: eid) {
                        pendingRoute = nil
                        handleRoute(r)
                    }
                    return
                } catch P2pError.Rejected(let reason, let detail) {
                    failure = tr(detail)
                    // 对方取消了分享：说一声，不然看着像网络不好
                    if reason == .shareInvalid {
                        notify(tr(detail))
                        await refreshOverview()
                    }
                    break
                } catch {
                    failure = errorText(error)
                    continue
                }
            }
            lost.remove(eid)
            if screen?.endpointId == eid { screen?.reconnectFailed(failure) }
            if let r = pendingRoute, routeTargets(r, endpointId: eid) { pendingRoute = nil }
        }
    }

    /// 设备连回来了：旧连接上的终端换到新连接，原地接回同一个会话
    private func reviveTerminals(_ c: Connected) {
        guard let p = p2p else { return }
        let connId = c.connId
        for term in terms where term.endpointId == c.endpointId && term.connId != connId && !term.exited {
            let sessionId = term.sessionId
            // 没打开过的新终端（没有会话编号）开不成就算了，不替用户新建一个
            if term.state == .closed && sessionId == nil { continue }
            term.revive(connId: connId) { cols, rows, listener in
                try await p.openTerminal(connId: connId, sessionId: sessionId, cols: cols, rows: rows, listener: listener)
            }
        }
    }

    private func endBackground() {
        if background != .invalid {
            UIApplication.shared.endBackgroundTask(background)
            background = .invalid
        }
    }
}

/// Rust 的回调从 Rust 的线程来：按顺序切到主线程再交给 Core
private final class Bridge: AppListener, @unchecked Sendable {
    weak var core: Core?

    init(core: Core) { self.core = core }

    private func main(_ f: @escaping @MainActor (Core) -> Void) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                if let core = self.core { f(core) }
            }
        }
    }

    func onOverviewChanged() { main { core in Task { await core.refreshOverview() } } }
    func onDisconnected(connId: UInt64, reason: String) { main { $0.onDisconnected(connId, reason) } }
    func onTransfersChanged(transfers: [TransferView]) { main { $0.onTransfers(transfers) } }
    func onFileRequest(request: FileRequestView) { main { $0.onFileRequest(request) } }
    func onFileRequestCancelled(id: UInt64) { main { $0.onFileRequestCancelled(id) } }
}
