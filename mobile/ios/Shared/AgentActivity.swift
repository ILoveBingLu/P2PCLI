import ActivityKit
import Foundation

/// 实时活动（灵动岛、锁屏）：一个会话里的 AI 在干活、等确认、干完了。App 和小组件扩展都编这个文件。
/// 开始时 App 填好，之后电脑经推送服务更新 ContentState（docs/push.md 里的 content-state），字段名不能改
struct AgentActivityAttributes: ActivityAttributes {
    struct ContentState: Codable, Hashable {
        /// AI 的名字，比如 Claude Code
        var agent: String
        /// claude、codex 这种稳定标识，按它配图标
        var kind: String
        /// working、waiting、done
        var status: String
        /// 一句话：干活中、在等你确认、干完了（电脑按手机的语言写好）
        var title: String
        /// 确认框的问题这些，没有是空的
        var detail: String
        /// 哪台电脑
        var device: String
        /// 这个状态从什么时候开始（秒）
        var since: Int

        init(agent: String, kind: String, status: String, title: String, detail: String, device: String, since: Int) {
            self.agent = agent
            self.kind = kind
            self.status = status
            self.title = title
            self.detail = detail
            self.device = device
            self.since = since
        }

        /// 电脑那边少给了哪项也照样显示，不让整条更新作废
        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            agent = try c.decodeIfPresent(String.self, forKey: .agent) ?? ""
            kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
            status = try c.decodeIfPresent(String.self, forKey: .status) ?? "working"
            title = try c.decodeIfPresent(String.self, forKey: .title) ?? ""
            detail = try c.decodeIfPresent(String.self, forKey: .detail) ?? ""
            device = try c.decodeIfPresent(String.self, forKey: .device) ?? ""
            since = try c.decodeIfPresent(Int.self, forKey: .since) ?? Int(Date().timeIntervalSince1970)
        }
    }

    /// 电脑的公钥
    var endpointId: String
    var sessionId: String
    /// 开始时电脑的名字（ContentState 里的 device 是电脑推来的，以它为准）
    var device: String

    /// 点实时活动打开 App 里这个会话的终端：p2pcli://session?endpoint=…&id=…
    var url: URL {
        var c = URLComponents()
        c.scheme = "p2pcli"
        c.host = "session"
        c.queryItems = [URLQueryItem(name: "endpoint", value: endpointId), URLQueryItem(name: "id", value: sessionId)]
        return c.url ?? URL(string: "p2pcli://session")!
    }

    /// 反过来：从链接里拿出电脑和会话；不是会话链接返回 nil
    static func parse(_ url: URL) -> (endpointId: String?, sessionId: String)? {
        guard url.scheme == "p2pcli", url.host == "session",
              let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems,
              let id = items.first(where: { $0.name == "id" })?.value, !id.isEmpty else { return nil }
        return (items.first { $0.name == "endpoint" }?.value, id)
    }
}
