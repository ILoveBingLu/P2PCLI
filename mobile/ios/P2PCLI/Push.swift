import ActivityKit
import Foundation
import Observation
import UIKit
import UserNotifications

/// 推送和实时活动（docs/push.md）。手机切到后台连接就断了，电脑盯着手机开的会话，
/// AI 停下来等确认、干完了经推送服务告诉手机：普通通知，加上灵动岛、锁屏上的实时活动。
/// - 连上电脑、系统给了新的推送标识、实时活动开始或结束了，都把订阅重新发给连着的电脑；
/// - App 在前台时看到终端里的 AI 开始干活（或者刚从输入栏发了指令给它），开一个实时活动，前台看到的变化自己更新；
///   到后台以后由电脑推送更新、结束
@MainActor
@Observable
final class Push {
    static let shared = Push()
    private static let enabledKey = "pushEnabled"

    /// 设置里的“AI 停下来时提醒我”，默认开
    var enabled: Bool {
        didSet {
            guard enabled != oldValue else { return }
            UserDefaults.standard.set(enabled, forKey: Self.enabledKey)
            if enabled {
                Task { await askPermission() }
            } else {
                endAll()
            }
            Task { await subscribeAll() }
        }
    }
    /// 系统设置里关了 P2PCLI 的通知：设置页提示去打开
    var denied = false

    /// 设备的推送标识（十六进制）；系统还没给是 nil
    @ObservationIgnored private var token: String?
    /// 正在显示的实时活动：活动编号 → 哪台电脑的哪个会话、活动自己的推送标识
    @ObservationIgnored private var live: [String: (endpointId: String, sessionId: String, token: String)] = [:]
    /// 已经在等推送标识、等结束的活动
    @ObservationIgnored private var watched: Set<String> = []
    /// 刚发了指令的会话（电脑|会话 → 什么时候）：AI 还没来得及开始干活，这几秒读到空闲不算干完
    @ObservationIgnored private var sentAt: [String: Date] = [:]

    private init() {
        enabled = UserDefaults.standard.object(forKey: Self.enabledKey) as? Bool ?? true
    }

    private var core: Core { Core.shared }

    // MARK: 推送标识、通知权限

    /// App 启动：要推送标识（不弹窗，没开通知也给）；接着盯上次没结束的实时活动
    func launched() {
        if enabled { UIApplication.shared.registerForRemoteNotifications() }
        for a in Activity<AgentActivityAttributes>.activities { watch(a) }
        Task { await refreshDenied() }
    }

    func gotToken(_ data: Data) {
        let hex = data.map { String(format: "%02x", $0) }.joined()
        guard hex != token else { return }
        token = hex
        Task { await subscribeAll() }
    }

    /// 第一次连上电脑、在设置里打开时问一次通知权限；问过了系统不会再弹
    private func askPermission() async {
        let center = UNUserNotificationCenter.current()
        if await center.notificationSettings().authorizationStatus == .notDetermined {
            _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
        }
        await refreshDenied()
        UIApplication.shared.registerForRemoteNotifications()
    }

    func refreshDenied() async {
        denied = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus == .denied
    }

    // MARK: 订阅

    /// 连上一台电脑：开着提醒就订阅（第一次时顺便问通知权限），关着就退订（以前订过的电脑不再推）
    func connected(_ c: Connected) {
        Task {
            if enabled { await askPermission() }
            await subscribe(c.endpointId)
        }
    }

    private func subscribeAll() async {
        for id in core.conns.keys { await subscribe(id) }
    }

    /// 把订阅发给连着的这台电脑：live 只放这台电脑的会话。还没拿到推送标识时先不发，拿到了再统一发
    private func subscribe(_ endpointId: String) async {
        guard let c = core.conns[endpointId] else { return }
        var sub: MobilePushSubscription?
        if enabled {
            guard let token else { return }
            #if DEBUG
            let service = "apns_sandbox"
            #else
            let service = "apns"
            #endif
            let mine = live.values.filter { $0.endpointId == endpointId }
            sub = MobilePushSubscription(service: service, token: token,
                                         live: Dictionary(mine.map { ($0.sessionId, $0.token) }, uniquingKeysWith: { _, b in b }),
                                         lang: I18n.shared.isEnglish ? "en" : "zh")
        }
        // 对方版本太旧不认推送：不用管，照常用
        try? await core.pushSubscribe(c, sub)
    }

    // MARK: 实时活动

    private func activity(_ endpointId: String, _ sessionId: String) -> Activity<AgentActivityAttributes>? {
        Activity<AgentActivityAttributes>.activities.first {
            $0.attributes.endpointId == endpointId && $0.attributes.sessionId == sessionId && $0.activityState == .active
        }
    }

    private func state(_ agent: AgentView, status: String, device: String) -> AgentActivityAttributes.ContentState {
        let title = switch status {
        case "waiting": t("等你确认")
        case "done": t("干完了")
        default: t("干活中")
        }
        let detail = status == "waiting" ? agent.approval?.context ?? "" : ""
        return .init(agent: agent.name, kind: agent.kind, status: status, title: title, detail: detail, device: device,
                     since: Int(Date().timeIntervalSince1970))
    }

    private static func status(_ s: AgentState) -> String {
        switch s {
        case .working: "working"
        case .waiting: "waiting"
        case .idle: "done"
        }
    }

    /// 刚从输入栏发了指令给 AI：开一个实时活动（已经有就改成干活中）
    func sentToAgent(_ endpointId: String, _ sessionId: String, _ agent: AgentView) {
        sentAt["\(endpointId)|\(sessionId)"] = Date()
        if let a = activity(endpointId, sessionId) {
            update(a, agent, status: "working")
        } else {
            start(endpointId, sessionId, agent)
        }
    }

    /// 前台读到了新的会话列表：手机开着的终端里 AI 开始干活就开实时活动；已经开着的跟着改，AI 停了、退出了就结束
    func sessionsChanged(_ endpointId: String, before: [SessionView]?, after: [SessionView]) {
        guard UIApplication.shared.applicationState == .active else { return }
        let open = Set(core.terms.filter { $0.endpointId == endpointId && $0.state == .open }.compactMap(\.sessionId))
        for s in after where open.contains(s.id) {
            let old = before?.first { $0.id == s.id }?.agent
            if let a = activity(endpointId, s.id) {
                if let agent = s.agent {
                    if agent.state == .idle {
                        if let at = sentAt["\(endpointId)|\(s.id)"], Date().timeIntervalSince(at) < 8 { continue }
                        finish(a, final: state(agent, status: "done", device: core.deviceName(endpointId)))
                    } else {
                        update(a, agent, status: Self.status(agent.state))
                    }
                } else {
                    // AI 退出了：直接收起
                    Task { await a.end(nil, dismissalPolicy: .immediate) }
                }
            } else if let agent = s.agent, agent.state == .working, before != nil, old?.state != .working {
                // 第一次读到的列表只记下来，和电脑那边一样
                start(endpointId, s.id, agent)
            }
        }
        // 会话结束了：活动也收起
        let ids = Set(after.map(\.id))
        for a in Activity<AgentActivityAttributes>.activities
        where a.attributes.endpointId == endpointId && a.activityState == .active && !ids.contains(a.attributes.sessionId) {
            Task { await a.end(nil, dismissalPolicy: .immediate) }
        }
    }

    private func start(_ endpointId: String, _ sessionId: String, _ agent: AgentView) {
        guard enabled, ActivityAuthorizationInfo().areActivitiesEnabled, activity(endpointId, sessionId) == nil else { return }
        let device = core.deviceName(endpointId)
        let attributes = AgentActivityAttributes(endpointId: endpointId, sessionId: sessionId, device: device)
        do {
            let a = try Activity.request(attributes: attributes,
                                         content: .init(state: state(agent, status: "working", device: device), staleDate: nil),
                                         pushType: .token)
            watch(a)
        } catch {
            // 系统不让开（开得太多、用户关了）：不提示，照常用
        }
    }

    /// 状态变了才更新；since 换成这次变化的时间
    private func update(_ a: Activity<AgentActivityAttributes>, _ agent: AgentView, status: String) {
        let next = state(agent, status: status, device: a.content.state.device.isEmpty ? core.deviceName(a.attributes.endpointId) : a.content.state.device)
        let now = a.content.state
        guard now.status != next.status || now.detail != next.detail || now.agent != next.agent else { return }
        Task { await a.update(.init(state: next, staleDate: nil)) }
    }

    /// 前台看到 AI 干完了：结束活动。正看着这个会话就直接收起，不然在锁屏上留 15 分钟（和电脑推的一样）
    private func finish(_ a: Activity<AgentActivityAttributes>, final: AgentActivityAttributes.ContentState) {
        let watching = core.visibleSessionId == a.attributes.sessionId
        Task {
            await a.end(.init(state: final, staleDate: nil),
                        dismissalPolicy: watching ? .immediate : .after(Date().addingTimeInterval(15 * 60)))
        }
    }

    /// 关了提醒：实时活动都收起
    private func endAll() {
        for a in Activity<AgentActivityAttributes>.activities {
            Task { await a.end(nil, dismissalPolicy: .immediate) }
        }
    }

    /// 等活动的推送标识（拿到、换了都重新订阅），活动结束了从订阅里去掉
    private func watch(_ a: Activity<AgentActivityAttributes>) {
        guard !watched.contains(a.id) else { return }
        watched.insert(a.id)
        let id = a.id
        let endpointId = a.attributes.endpointId
        let sessionId = a.attributes.sessionId
        Task {
            for await data in a.pushTokenUpdates {
                live[id] = (endpointId, sessionId, data.map { String(format: "%02x", $0) }.joined())
                await subscribe(endpointId)
            }
        }
        Task {
            for await s in a.activityStateUpdates where s == .ended || s == .dismissed {
                watched.remove(id)
                if live.removeValue(forKey: id) != nil { await subscribe(endpointId) }
                break
            }
        }
    }
}
