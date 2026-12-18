import Foundation

/// App 和小组件扩展之间共享的快照、Deep Link 路由、控制中心待办动作。
/// 桌面/锁屏小组件内存上限很小，不能起 Rust P2P 节点：主 App 刷新设备、会话、AI 状态时
/// 写一份轻量 JSON 进 App Group，小组件只读这份快照来画；点击后经 p2pcli:// 链接或待办动作回主 App 执行。
enum WidgetStore {
    static let appGroup = "group.io.github.ilovebinglu.p2pcli"
    private static let snapshotFile = "widget-snapshot.json"
    private static let pendingFile = "widget-pending-route.json"

    private static var containerURL: URL? {
        FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroup)
    }

    static func loadSnapshot() -> WidgetSnapshot {
        guard let url = containerURL?.appendingPathComponent(snapshotFile),
              let data = try? Data(contentsOf: url),
              let snap = try? JSONDecoder().decode(WidgetSnapshot.self, from: data) else {
            return .empty
        }
        return snap
    }

    /// 写入快照；除了时间戳外，内容和上次完全一样时返回 false，避免轮询会话时白白消耗 WidgetKit 每日刷新配额
    @discardableResult
    static func saveSnapshot(_ snapshot: WidgetSnapshot) -> Bool {
        guard let url = containerURL?.appendingPathComponent(snapshotFile) else { return false }
        if let data = try? Data(contentsOf: url),
           let prev = try? JSONDecoder().decode(WidgetSnapshot.self, from: data),
           prev.sameContent(as: snapshot) {
            return false
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        guard let next = try? encoder.encode(snapshot) else { return false }
        try? next.write(to: url, options: .atomic)
        return true
    }

    /// 控制中心 / 锁屏按钮在 Widget Extension 进程触发时写入待执行路由，随后系统拉起主 App 消费
    static func writePendingRoute(_ route: WidgetRoute) {
        guard let url = containerURL?.appendingPathComponent(pendingFile) else { return }
        let payload = PendingRoutePayload(route: route, createdAt: Date().timeIntervalSince1970)
        if let data = try? JSONEncoder().encode(payload) {
            try? data.write(to: url, options: .atomic)
        }
    }

    /// 主 App 回到前台或启动完时取走并删掉未过期的待执行路由（超过 20 秒视为过期）
    static func consumePendingRoute() -> WidgetRoute? {
        guard let url = containerURL?.appendingPathComponent(pendingFile),
              let data = try? Data(contentsOf: url) else { return nil }
        try? FileManager.default.removeItem(at: url)
        guard let payload = try? JSONDecoder().decode(PendingRoutePayload.self, from: data),
              Date().timeIntervalSince1970 - payload.createdAt <= 20 else { return nil }
        return payload.route
    }
}

private struct PendingRoutePayload: Codable {
    var route: WidgetRoute
    var createdAt: TimeInterval
}

/// 写入 App Group 的整份快照
struct WidgetSnapshot: Codable, Equatable {
    var updatedAt: TimeInterval
    var isEnglish: Bool
    var devices: [WidgetDevice]
    var sessions: [WidgetSession]

    static var empty: WidgetSnapshot {
        let english = !(Locale.preferredLanguages.first ?? "en").hasPrefix("zh")
        return WidgetSnapshot(updatedAt: 0, isEnglish: english, devices: [], sessions: [])
    }

    /// 小组件画廊预览用的示例数据（不写入磁盘）
    static var preview: WidgetSnapshot {
        let english = !(Locale.preferredLanguages.first ?? "en").hasPrefix("zh")
        let now = Date().timeIntervalSince1970
        return WidgetSnapshot(
            updatedAt: now,
            isEnglish: english,
            devices: [
                WidgetDevice(endpointId: "preview-mac", name: "MacBook Pro", platform: "macos",
                             sessionCount: 3, activeAgents: 2, waitingAgents: 1, lastPathKind: "lan"),
                WidgetDevice(endpointId: "preview-win", name: "Studio PC", platform: "windows",
                             sessionCount: 1, activeAgents: 0, waitingAgents: 0, lastPathKind: "direct"),
            ],
            sessions: [
                WidgetSession(endpointId: "preview-mac", deviceName: "MacBook Pro", sessionId: "s1",
                              title: "Claude Code", cwd: "~/Projects/P2PCLI",
                              agentName: "Claude Code", agentKind: "claude", agentStatus: "waiting",
                              detail: english ? "Run git push origin main?" : "允许执行 git push origin main？",
                              updatedAt: now),
                WidgetSession(endpointId: "preview-mac", deviceName: "MacBook Pro", sessionId: "s2",
                              title: "Codex", cwd: "~/Projects/api",
                              agentName: "Codex", agentKind: "codex", agentStatus: "working",
                              detail: "cargo test", updatedAt: now - 45),
                WidgetSession(endpointId: "preview-win", deviceName: "Studio PC", sessionId: "s3",
                              title: english ? "Session 1" : "会话 1", cwd: "~/workspace",
                              agentName: nil, agentKind: nil, agentStatus: nil,
                              detail: "zsh", updatedAt: now - 300),
            ]
        )
    }

    func sameContent(as other: WidgetSnapshot) -> Bool {
        isEnglish == other.isEnglish && devices == other.devices && sessions == other.sessions
    }

    func device(id: String?) -> WidgetDevice? {
        if let id, !id.isEmpty, let found = devices.first(where: { $0.endpointId == id }) {
            return found
        }
        return devices.first
    }
}

struct WidgetDevice: Codable, Equatable, Identifiable, Hashable {
    var endpointId: String
    var name: String
    var platform: String
    var sessionCount: Int
    var activeAgents: Int
    var waitingAgents: Int
    /// lan / direct / relay / nil
    var lastPathKind: String?

    var id: String { endpointId }

    var symbolName: String {
        let p = platform.lowercased()
        if p.contains("mac") || p == "darwin" { return "laptopcomputer" }
        if p.contains("linux") { return "server.rack" }
        return "desktopcomputer"
    }
}

struct WidgetSession: Codable, Equatable, Identifiable, Hashable {
    var endpointId: String
    var deviceName: String
    var sessionId: String
    var title: String
    var cwd: String
    var agentName: String?
    var agentKind: String?
    /// waiting / stalled / working / idle / nil
    var agentStatus: String?
    var detail: String
    var updatedAt: TimeInterval

    var id: String { "\(endpointId)|\(sessionId)" }
}

/// 小组件、实时活动、控制中心、长按图标快捷方式回跳主 App 的统一路由：p2pcli://<action>?...
enum WidgetRoute: Codable, Equatable {
    /// 打开指定会话的终端（兼容灵动岛和锁屏实时活动）
    case session(endpointId: String?, sessionId: String)
    /// 打开指定设备的终端（优先接回活跃会话，没有就新建）
    case terminal(endpointId: String?)
    /// 在指定设备新建终端
    case newTerminal(endpointId: String?)
    /// 打开指定设备的远程控制画面
    case screen(endpointId: String?)
    /// 打开指定设备页
    case device(endpointId: String)
    /// 打开扫码连接
    case scan
    /// 打开输入设备码面板
    case connect
    /// 切换到跨设备会话页
    case sessions

    var url: URL {
        var c = URLComponents()
        c.scheme = "p2pcli"
        switch self {
        case .session(let endpointId, let sessionId):
            c.host = "session"
            var items = [URLQueryItem(name: "id", value: sessionId)]
            if let endpointId, !endpointId.isEmpty {
                items.insert(URLQueryItem(name: "endpoint", value: endpointId), at: 0)
            }
            c.queryItems = items
        case .terminal(let endpointId):
            c.host = "terminal"
            if let endpointId, !endpointId.isEmpty {
                c.queryItems = [URLQueryItem(name: "endpoint", value: endpointId)]
            }
        case .newTerminal(let endpointId):
            c.host = "new-terminal"
            if let endpointId, !endpointId.isEmpty {
                c.queryItems = [URLQueryItem(name: "endpoint", value: endpointId)]
            }
        case .screen(let endpointId):
            c.host = "screen"
            if let endpointId, !endpointId.isEmpty {
                c.queryItems = [URLQueryItem(name: "endpoint", value: endpointId)]
            }
        case .device(let endpointId):
            c.host = "device"
            c.queryItems = [URLQueryItem(name: "endpoint", value: endpointId)]
        case .scan:
            c.host = "scan"
        case .connect:
            c.host = "connect"
        case .sessions:
            c.host = "sessions"
        }
        return c.url ?? URL(string: "p2pcli://scan")!
    }

    static func parse(_ url: URL) -> WidgetRoute? {
        guard url.scheme?.lowercased() == "p2pcli", let host = url.host?.lowercased() else { return nil }
        let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        let endpoint = items.first { $0.name == "endpoint" }?.value.flatMap { $0.isEmpty ? nil : $0 }
        let id = items.first { $0.name == "id" }?.value.flatMap { $0.isEmpty ? nil : $0 }
        switch host {
        case "session":
            guard let id else { return nil }
            return .session(endpointId: endpoint, sessionId: id)
        case "terminal":
            return .terminal(endpointId: endpoint)
        case "new-terminal":
            return .newTerminal(endpointId: endpoint)
        case "screen":
            return .screen(endpointId: endpoint)
        case "device":
            guard let endpoint else { return nil }
            return .device(endpointId: endpoint)
        case "scan":
            return .scan
        case "connect":
            return .connect
        case "sessions":
            return .sessions
        default:
            return nil
        }
    }
}

/// 小组件用的轻量双语翻译（不把整份 en.json 打进扩展里）
enum WidgetL10n {
    private static let en: [String: String] = [
        "主力电脑": "Quick Access",
        "一键打开常用电脑的终端或远程控制。": "Jump straight into a computer's terminal or remote screen.",
        "AI 值守": "AI Watch",
        "一眼看到各台电脑上的 AI 进度、待确认和最近会话。": "Track AI agents, approvals, and recent sessions across your computers.",
        "终端": "Terminal",
        "远控": "Screen",
        "打开终端": "Terminal",
        "远程控制": "Remote Screen",
        "新建终端": "New Term",
        "扫码连接": "Scan QR",
        "扫码": "Scan",
        "最近会话": "Recent Sessions",
        "常用电脑": "Computers",
        "点此扫码连接电脑": "Tap to scan & connect",
        "还没有连过电脑": "No computers yet",
        "在 App 里扫码连接一台电脑，这里就会出现快捷入口。": "Connect a computer in P2PCLI to pin quick actions here.",
        "还没有活跃会话": "No active sessions",
        "点上方电脑或扫码快速开始。": "Pick a computer or scan a QR code to start.",
        "等你确认": "Waiting",
        "可能卡住": "Stalled",
        "干活中": "Working",
        "空闲": "Idle",
        "局域网": "LAN",
        "直连": "Direct",
        "中继": "Relay",
        "一键直达": "Quick Launch",
        "待确认": "Need approval",
        "运行中": "Running",
        "全部空闲": "All idle",
        "选择电脑": "Computer",
        "自动选择最近主力电脑": "Auto (Primary)",
        "电脑": "Computer",
        "已配对的电脑": "Paired Computer",
    ]

    static func t(_ zh: String, english: Bool) -> String {
        english ? (en[zh] ?? zh) : zh
    }

    static func countWaiting(_ n: Int, english: Bool) -> String {
        english ? (n == 1 ? "1 waiting" : "\(n) waiting") : "\(n) 项待确认"
    }

    static func countWorking(_ n: Int, english: Bool) -> String {
        english ? (n == 1 ? "1 running" : "\(n) running") : "\(n) 个干活中"
    }

    static func countSessions(_ n: Int, english: Bool) -> String {
        if n <= 0 { return english ? "Ready" : "点击即连" }
        return english ? (n == 1 ? "1 session" : "\(n) sessions") : "\(n) 个会话"
    }
}
