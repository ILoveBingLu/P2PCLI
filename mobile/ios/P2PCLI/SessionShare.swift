import SwiftUI

/// 会话分享：自己在电脑上开的一个会话，生成一次性的二维码/链接给别的设备用。
/// 打开别人分享的链接在 Core（openShare、confirmShare）里

/// 分享哪个会话
struct SessionShareTarget: Identifiable {
    let endpointId: String
    let sessionId: String
    let title: String
    var id: String { "\(endpointId)::\(sessionId)" }
}

/// 设备名空着时的叫法
func guestLabel(_ name: String) -> String {
    name.trimmingCharacters(in: .whitespaces).isEmpty ? t("未命名设备") : name
}

/// 分享面板：上面是已经在用的设备（可以取消），下面是新生成的二维码、链接。
/// 开着时每 2 秒看一次有没有人用上；关掉不作废链接，可能刚复制发出去
struct SessionShareSheet: View {
    @Environment(Core.self) private var core
    @Environment(\.dismiss) private var dismiss
    let target: SessionShareTarget
    @State private var phase: Phase = .creating
    @State private var shares: [SessionShareView] = []
    /// 链接什么时候生成的（本机时间）、什么时候失效。对方电脑的钟可能和手机不一样，只用它给的有效时长
    @State private var createdAt = Date()
    @State private var deadline: Date?
    @State private var revoking: SessionShareView?
    /// 正在取消、作废
    @State private var busy = false

    private enum Phase {
        case creating
        case ready(ShareLinkView, UIImage?)
        /// 刚才那条有人用上了：分享编号、设备名
        case taken(String, String)
        case expired
        /// 刚才用上的那台又被取消了：只剩“再分享给一台设备”
        case again
        case failed(String)
    }

    var body: some View {
        let guests = shares.filter { $0.guestName != nil }
        let unused = unusedLinks
        NavigationStack {
            ScrollView {
                VStack(spacing: 18) {
                    if !guests.isEmpty { guestList(guests) }
                    linkArea
                    Text(t("对方扫码或打开链接，就能用这一个会话，不用密码。对方能在里面输入命令，只发给信得过的人。"))
                        .font(.footnote).foregroundStyle(Hero.muted)
                        .multilineTextAlignment(.center)
                    if !unused.isEmpty {
                        HStack(spacing: 8) {
                            Text(t("还有 {{count}} 条没用的链接", ["count": unused.count])).foregroundStyle(Hero.muted)
                            Button(t("作废")) { revoke(unused) }
                                .buttonStyle(.borderless)
                                .foregroundStyle(Hero.danger)
                                .disabled(busy)
                        }
                        .font(.footnote)
                    }
                }
                .padding(24)
                .frame(maxWidth: 460)
                .frame(maxWidth: .infinity)
            }
            .navigationTitle(t("分享会话"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: { lucideLabel(t("关闭"), "x") }
                }
            }
            .confirmationDialog(revoking.map { guestLabel($0.guestName ?? "") } ?? "",
                                isPresented: Binding(get: { revoking != nil }, set: { if !$0 { revoking = nil } }),
                                titleVisibility: .visible, presenting: revoking) { s in
                Button(t("取消分享"), role: .destructive) { revoke([s]) }
                Button(t("再想想"), role: .cancel) {}
            } message: { _ in
                Text(t("取消后对方马上断开，不能再用这个会话。"))
            }
        }
        .overlay(alignment: .top) { NoticeView() }
        .task {
            await reload()
            if case .creating = phase { await create() }
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(2))
                guard !Task.isCancelled else { return }
                await reload()
            }
        }
    }

    // MARK: 已经在用的设备

    private func guestList(_ guests: [SessionShareView]) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(t("已分享给")).font(.footnote).foregroundStyle(Hero.muted)
                .padding(.horizontal, 4)
            VStack(spacing: 0) {
                ForEach(guests, id: \.id) { s in
                    HStack(spacing: 12) {
                        PlatformTile(platform: s.guestPlatform ?? "", size: 36)
                        Text(guestLabel(s.guestName ?? "")).font(.body.weight(.medium)).lineLimit(1)
                        Spacer(minLength: 8)
                        Button(t("取消分享")) { revoking = s }
                            .buttonStyle(.borderless)
                            .foregroundStyle(Hero.danger)
                            .disabled(busy)
                    }
                    .padding(.horizontal, 14).padding(.vertical, 10)
                }
            }
            .background(Hero.surface, in: .rect(cornerRadius: 18))
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: 二维码、链接

    @ViewBuilder
    private var linkArea: some View {
        switch phase {
        case .creating:
            ProgressView().frame(width: 260, height: 260)
        case .ready(let link, let qr):
            if let qr { QRCodeCard(image: qr, label: t("会话分享二维码")) }
            if let deadline {
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    let left = max(0, Int(deadline.timeIntervalSince(context.date)))
                    Text(t("只能用一次，{{time}} 后失效", ["time": String(format: "%d:%02d", left / 60, left % 60)]))
                        .font(.subheadline).monospacedDigit().foregroundStyle(Hero.foreground)
                }
            }
            HStack(spacing: 10) {
                Button {
                    UIPasteboard.general.string = link.link
                    core.notify(t("已复制分享链接"))
                } label: {
                    Label { Text(t("复制链接")) } icon: { Icon("copy", size: 18) }
                }
                .heroProminent()
                ShareLink(item: link.link) {
                    Label { Text(t("发送")) } icon: { Icon("share-2", size: 18) }
                }
                .heroSecondary()
            }
            .controlSize(.large)
        case .taken(_, let name):
            message("circle-check", t("{{name}} 已经能用这个会话了", ["name": name]), color: Hero.success)
            newLinkButton(t("再分享给一台设备"))
        case .expired:
            message("triangle-alert", t("链接已经失效"), color: Hero.warning)
            newLinkButton(t("重新生成"))
        case .again:
            newLinkButton(t("再分享给一台设备"))
        case .failed(let reason):
            message("triangle-alert", reason, color: Hero.danger)
            newLinkButton(t("重试"))
        }
    }

    private func message(_ icon: String, _ text: String, color: Color) -> some View {
        Label { Text(text) } icon: { Icon(icon, size: 18) }
            .font(.body.weight(.medium))
            .foregroundStyle(color)
            .padding(.top, 8)
    }

    private func newLinkButton(_ title: String) -> some View {
        Button { Task { await create() } } label: {
            Label { Text(title) } icon: { Icon("qr-code", size: 18) }
        }
        .heroProminent()
        .controlSize(.large)
    }

    /// 还没人用、又不是现在显示的这条
    private var unusedLinks: [SessionShareView] {
        if case .creating = phase { return [] }
        let current = currentId
        return shares.filter { $0.guestName == nil && $0.id != current }
    }

    private var currentId: String? {
        if case .ready(let link, _) = phase { return link.id }
        return nil
    }

    // MARK: 操作

    private func create() async {
        phase = .creating
        deadline = nil
        if core.conns[target.endpointId] != nil && !core.supportsSessionShare(target.endpointId) {
            phase = .failed(t("对方电脑上的 P2PCLI 版本较旧，不支持分享会话，请更新对方的 P2PCLI"))
            return
        }
        do {
            let link = try await core.shareSession(target.endpointId, target.sessionId)
            createdAt = Date()
            // 链接长，纠错用最低一档，码才不会太密
            phase = .ready(link, qrCodeImage(link.link, correction: "L"))
            await reload()
        } catch {
            phase = .failed(errorText(error))
        }
    }

    /// 重新读这个会话的分享，看现在这条链接有没有人用上、过没过期。一时没读到不要紧，下一轮再读
    private func reload() async {
        let asked = currentId
        guard let next = try? await core.sessionShares(target.endpointId, target.sessionId) else {
            if let deadline, deadline <= Date(), case .ready = phase { phase = .expired }
            return
        }
        shares = next
        switch phase {
        case .ready(let link, _):
            // 读的时候刚好换了新链接：这次的结果里没有它，不算失效
            guard link.id == asked else { return }
            guard let mine = next.first(where: { $0.id == link.id }) else {
                phase = .expired
                return
            }
            if let name = mine.guestName {
                phase = .taken(link.id, guestLabel(name))
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                // 列表上的“已分享给 N 台”跟着变
                await core.loadSessions(target.endpointId)
            } else if deadline == nil, let end = mine.expiresAt, end > mine.createdAt {
                deadline = createdAt.addingTimeInterval(Double(end - mine.createdAt))
            }
        case .taken(let id, _):
            if !next.contains(where: { $0.id == id }) { phase = .again }
        default:
            break
        }
    }

    private func revoke(_ list: [SessionShareView]) {
        guard !busy else { return }
        busy = true
        Task {
            defer { busy = false }
            do {
                for s in list {
                    try await core.revokeSessionShare(target.endpointId, target.sessionId, shareId: s.id)
                }
            } catch {
                core.notify(t("取消失败：{{error}}", ["error": errorText(error)]))
            }
            await reload()
            await core.loadSessions(target.endpointId)
        }
    }
}

/// 二维码：白底、四周留白，深色界面里也扫得出来
struct QRCodeCard: View {
    let image: UIImage
    let label: String

    var body: some View {
        Image(uiImage: image)
            .interpolation(.none)
            .resizable()
            .scaledToFit()
            .frame(maxWidth: 260)
            .padding(14)
            .background(Color.white, in: .rect(cornerRadius: 16))
            .accessibilityLabel(label)
    }
}

/// 从 App 外面点链接进来时的确认框。用 UIKit 弹在最上面那层：开着面板、远程画面时，
/// 挂在根视图上的 SwiftUI 弹窗弹不出来
@MainActor
enum TopAlert {
    private static weak var showing: UIAlertController?
    private static var waiting: Task<Void, Never>?

    /// 又来一次就换成新的
    static func ask(title: String, message: String, confirm: String, onConfirm: @escaping @MainActor () -> Void) {
        waiting?.cancel()
        waiting = Task {
            if let old = showing {
                old.dismiss(animated: false)
                showing = nil
            }
            // App 刚打开、面板正在收、已经有别的弹窗时先等一等
            for _ in 0..<300 {
                guard !Task.isCancelled else { return }
                if let host = top, !host.isBeingPresented, !host.isBeingDismissed, !(host is UIAlertController) {
                    let alert = UIAlertController(title: title, message: message, preferredStyle: .alert)
                    alert.addAction(UIAlertAction(title: t("取消"), style: .cancel))
                    let ok = UIAlertAction(title: confirm, style: .default) { _ in onConfirm() }
                    alert.addAction(ok)
                    alert.preferredAction = ok
                    showing = alert
                    host.present(alert, animated: true)
                    return
                }
                try? await Task.sleep(for: .milliseconds(200))
            }
        }
    }

    private static var top: UIViewController? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        guard let scene = scenes.first(where: { $0.activationState == .foregroundActive }),
              var vc = scene.keyWindow?.rootViewController else { return nil }
        while let next = vc.presentedViewController { vc = next }
        return vc
    }
}
