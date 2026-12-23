import Network
import Observation
import SwiftUI

/// 手机现在连的是什么网；换了网要重新测
@MainActor
@Observable
final class NetWatcher {
    enum Kind: Equatable { case wifi, cellular, other, none }
    private(set) var kind: Kind?
    /// 每换一次网加一（从一个 Wi-Fi 换到另一个也算）
    private(set) var changes = 0
    /// 这个网上测到的结果；换了网就清掉
    var result: NetCheck?
    @ObservationIgnored private var key: String?
    @ObservationIgnored private let monitor = NWPathMonitor()

    init() {
        monitor.pathUpdateHandler = { [weak self] path in
            let kind: Kind = path.status != .satisfied ? .none
                : path.usesInterfaceType(.wifi) ? .wifi
                : path.usesInterfaceType(.cellular) ? .cellular : .other
            // 网关变了就是换了网；VPN 开关也要重测
            let key = "\(kind) \(path.gateways.map { "\($0)" }.sorted()) \(path.usesInterfaceType(.other))"
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    guard let self, self.key != key else { return }
                    if self.key != nil {
                        self.changes += 1
                        self.result = nil
                    }
                    self.key = key
                    self.kind = kind
                }
            }
        }
        monitor.start(queue: .global(qos: .utility))
    }

    deinit { monitor.cancel() }

    var kindName: String {
        switch kind {
        case .wifi: return t("Wi-Fi")
        case .cellular: return t("手机流量")
        case .other: return t("其他网络")
        case .some(.none): return t("没有网络")
        case nil: return "—"
        }
    }
}

extension NetRating {
    var title: String {
        switch self {
        case .good: return t("直连条件优秀")
        case .fair: return t("一般能直连")
        case .poor: return t("较难直连")
        case .unknown: return t("没测出来")
        }
    }

    var color: Color { self == .good || self == .fair ? Hero.success : Hero.warning }
}

/// 首页的入口：没测过时说它是干什么的，测过了直接显示结论
struct NetCheckRow: View {
    @Environment(Core.self) private var core
    @State private var open = false

    var body: some View {
        let net = core.net
        Button { open = true } label: {
            HStack(spacing: 12) {
                Icon("activity", size: 19).foregroundStyle(net.result?.rating.color ?? Hero.accent)
                    .frame(width: 36, height: 36)
                    .background(Circle().fill((net.result?.rating.color ?? Hero.accent).opacity(0.16)))
                VStack(alignment: .leading, spacing: 3) {
                    Text(t("网络诊断")).font(.body.weight(.medium)).foregroundStyle(Hero.foreground)
                    if net.kind == NetWatcher.Kind.none {
                        Text(t("没有网络")).font(.footnote).foregroundStyle(Hero.warning)
                    } else if let r = net.result {
                        Text("\(net.kindName) · \(r.rating.title)").font(.footnote).foregroundStyle(r.rating.color)
                    } else {
                        Text(t("看看这台手机的网络好不好直连")).font(.footnote).foregroundStyle(Hero.muted)
                    }
                }
                Spacer(minLength: 0)
                Icon("chevron-right", size: 16).foregroundStyle(Hero.muted)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("net-check")
        .listRowBackground(Hero.surface)
        .sheet(isPresented: $open) {
            NavigationStack {
                NetCheckScreen()
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button { open = false } label: { lucideLabel(t("关闭"), "x") }
                        }
                    }
            }
        }
    }
}

/// 网络诊断：测这台手机的网络好不好直连。从首页、远控的连接详情里进；进来就测，换了网自动重测。
/// 检测和桌面端是同一套，结论和建议按手机写
struct NetCheckScreen: View {
    @Environment(Core.self) private var core
    @State private var error: String?
    @State private var busy = false
    /// 每点一次“重新检测”加一
    @State private var runs = 0

    private var net: NetWatcher { core.net }
    private var result: NetCheck? { net.result }

    var body: some View {
        Form {
            Section {
                verdict
            } footer: {
                Text(t("直连要看两边的网络，这里测的只是这台手机。"))
            }

            if let r = result, !tips(r).isEmpty {
                Section(t("建议")) {
                    ForEach(tips(r), id: \.self) { tip in
                        Label { Text(tip).font(.subheadline) } icon: { Icon("info", size: 18).foregroundStyle(Hero.accent) }
                    }
                }
            }

            Section(t("网络")) {
                row(t("当前网络"), net.kindName)
                if let r = result {
                    row(t("公网 IPv6"), r.ipv6.first ?? r.ipv6Outbound.map { t("{{addr}}（路由器转换后的出口）", ["addr": $0]) } ?? t("未检测到"),
                        color: r.rating == .good ? Hero.success : nil)
                    row(t("公网 IPv4"), r.ipv4 ?? t("未检测到"))
                    row(t("NAT 类型"), natName(r.nat), color: r.nat == .symmetric ? Hero.warning : r.nat == .unknown ? nil : Hero.success)
                    if let p = r.ports { row(t("端口分配"), portsName(p, r.portStep)) }
                    if let f = r.filtering { row(t("来包限制"), filteringName(f)) }
                }
            }

            if let r = result {
                Section {
                    if let s = r.server {
                        switch s {
                        case .online: row(t("牵线服务器"), t("在线"), color: Hero.success)
                        case .connecting, .none: row(t("牵线服务器"), t("连接中"))
                        case .offline: row(t("牵线服务器"), t("离线"), color: Hero.danger)
                        }
                    }
                    row(t("中继连接"),
                        r.relayConnected ? t("已连接{{value}}", ["value": r.relayRttMs.map { " · \($0) ms" } ?? ""]) : t("未连接"),
                        color: r.relayConnected ? Hero.success : Hero.warning)
                }

                Section {
                    Button {
                        UIPasteboard.general.string = report(r)
                        core.notify(t("已复制"))
                    } label: {
                        Label { Text(t("复制检测结果")) } icon: { Icon("copy", size: 18) }
                    }
                } footer: {
                    Text(t("结果里有你的公网地址，只发给信得过的人。"))
                }
            }
        }
        .navigationTitle(t("网络诊断"))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button { runs += 1 } label: { lucideLabel(t("重新检测"), "refresh-cw") }
                    .disabled(busy)
            }
        }
        .task(id: [runs, net.changes]) { await run() }
    }

    private func run() async {
        busy = true
        error = nil
        do {
            let r = try await core.checkNetwork()
            // 测到一半换了网、又点了一次：这次的不算，新的那次接着测
            guard !Task.isCancelled else { return }
            net.result = r
        } catch {
            guard !Task.isCancelled else { return }
            net.result = nil
            self.error = errorText(error)
        }
        busy = false
    }

    // MARK: 结论

    @ViewBuilder private var verdict: some View {
        if net.kind == NetWatcher.Kind.none {
            headline("triangle-alert", Hero.danger, t("没有网络"), t("先连上 Wi-Fi 或打开手机流量。"))
        } else if busy {
            HStack(spacing: 12) {
                ProgressView()
                Text(t("正在检测网络，请稍候…")).foregroundStyle(Hero.muted)
            }
            .padding(.vertical, 8)
        } else if let error {
            headline("triangle-alert", Hero.danger, t("检测失败"), error)
        } else if let r = result {
            switch r.rating {
            case .good:
                headline("circle-check", r.rating.color, r.rating.title,
                         r.ipv6.isEmpty ? t("路由器能把 IPv6 转到公网。对方也有 IPv6 时，一般能打洞直连。")
                                        : t("有公网 IPv6。对方也有 IPv6 时，一般不用打洞就能直接连上。"))
            case .fair:
                headline("circle-check", r.rating.color, r.rating.title, t("没有公网 IPv6，但 IPv4 打洞一般能成功。"))
            case .poor:
                headline("triangle-alert", r.rating.color, r.rating.title,
                         t("没有公网 IPv6，IPv4 又是对称 NAT。对方网络好时还能直连，不然要走中继，会慢一些。"))
            case .unknown:
                headline("triangle-alert", r.rating.color, r.rating.title,
                         t("可能是网络不通，或者检测被拦住了。连接时还是会自动尝试直连，不通就走中继。"))
            }
        }
    }

    private func headline(_ icon: String, _ color: Color, _ title: String, _ text: String) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Icon(icon, size: 26).foregroundStyle(color)
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.headline).foregroundStyle(color)
                Text(text).font(.subheadline).foregroundStyle(Hero.muted)
            }
        }
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
    }

    private func tips(_ r: NetCheck) -> [String] {
        var out: [String] = []
        if let p = r.proxy {
            out.append(r.proxyBlocking ? t("手机上开着 VPN 或代理（{{name}}），多半会挡住直连。关掉它再测一次。", ["name": tr(p)])
                                       : t("手机上开着 VPN 或代理（{{name}}）。连不上直连时，可以先关掉它试试。", ["name": tr(p)]))
        }
        if r.rating == .poor || r.rating == .unknown {
            out.append(net.kind == .cellular ? t("换个 Wi-Fi 再测一次，家里的宽带一般更容易直连。")
                                             : t("关掉 Wi-Fi，用手机流量再测一次。手机流量一般有 IPv6，往往比公共 Wi-Fi 更容易直连。"))
            out.append(t("在“中继服务器”里加一个自己的中继，直连不上时也能用。"))
        }
        if case .offline = r.server { out.append(t("牵线服务器连不上，暂时不能用设备码连接。同一个局域网里的设备还能连。")) }
        return out
    }

    // MARK: 明细

    private func row(_ label: String, _ value: String, color: Color? = nil) -> some View {
        LabeledContent(label) {
            Text(value).monospacedDigit().foregroundStyle(color ?? Hero.muted).multilineTextAlignment(.trailing).textSelection(.enabled)
        }
        .font(.subheadline)
    }

    private func natName(_ n: NatType) -> String {
        switch n {
        case .open: return t("无 NAT")
        case .cone: return t("锥形 NAT")
        case .symmetric: return t("对称 NAT")
        case .unknown: return t("未知")
        }
    }

    private func portsName(_ p: NatPorts, _ step: Int32?) -> String {
        switch p {
        case .same: return t("不变（发给谁都是同一个端口）")
        case .sequential: return t("按顺序（每次 {{step}}），会猜端口帮打洞", ["step": step.map { $0 > 0 ? "+\($0)" : "\($0)" } ?? ""])
        case .random: return t("随机，猜不了")
        }
    }

    private func filteringName(_ f: NatFiltering) -> String {
        switch f {
        case .open: return t("不限（谁发来的都收）")
        case .address: return t("只收发过包的 IP")
        case .addressPort: return t("只收发过包的 IP 和端口")
        }
    }

    private func report(_ r: NetCheck) -> String {
        var lines = ["P2PCLI " + t("网络诊断")]
        func add(_ k: String, _ v: String) { lines.append("\(k): \(v)") }
        lines.append(r.rating.title)
        add(t("当前网络"), net.kindName)
        add(t("公网 IPv6"), r.ipv6.isEmpty ? (r.ipv6Outbound ?? t("未检测到")) : r.ipv6.joined(separator: ", "))
        add(t("公网 IPv4"), r.ipv4 ?? t("未检测到"))
        add(t("NAT 类型"), natName(r.nat))
        if let p = r.ports { add(t("端口分配"), portsName(p, r.portStep)) }
        if let f = r.filtering { add(t("来包限制"), filteringName(f)) }
        if let p = r.proxy { add("VPN", tr(p)) }
        if case .offline(let e) = r.server { add(t("牵线服务器"), tr(e)) }
        add(t("中继连接"), r.relayConnected ? "\(r.relay ?? "") \(r.relayRttMs.map { "\($0) ms" } ?? "")" : t("未连接"))
        return lines.joined(separator: "\n")
    }
}
