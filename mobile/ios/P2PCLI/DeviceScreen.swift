import SwiftUI
import UniformTypeIdentifiers

/// 一台设备：它上面的后台会话，新建终端、发文件、断开
struct DeviceScreen: View {
    @Environment(Core.self) private var core
    let endpointId: String
    @State private var picking = false
    @State private var ending: SessionView?
    @State private var renaming: SessionView?
    @State private var removing: DeviceView?
    @State private var sharing: SessionShareTarget?

    var body: some View {
        let conn = core.conns[endpointId]
        // 只分享了会话给本机：开终端、传文件、看屏幕都不放
        let limited = core.isLimited(endpointId)
        let device = core.device(endpointId)
        let name = device.map { $0.remark ?? $0.name } ?? conn?.name ?? t("设备")
        let platform = device?.platform ?? conn?.platform ?? ""
        let state = core.sessions[endpointId]
        var seenSessionIds = Set<String>()
        let list = (state?.list ?? [])
            .sorted { $0.createdAt > $1.createdAt }
            .filter { seenSessionIds.insert($0.id).inserted }
        let titles = Format.sessionTitles(state?.list ?? [])
        let openIds = Set(core.terms.filter { $0.endpointId == endpointId && $0.state != .closed }.compactMap(\.sessionId))
        let activeTransfers = TransfersRows.active(core.transfers)

        List {
            if !activeTransfers.isEmpty {
                Section {
                    TransfersRows(items: activeTransfers)
                }
                .id("transfers")
            }
            Section {
                VStack(spacing: 10) {
                    PlatformTile(platform: platform, connected: conn != nil, size: 76)
                    if let conn {
                        Text(t("已连接") + " · " + Format.path(conn.path)).font(.footnote)
                            .foregroundStyle(conn.path.kind == .relay ? Hero.warning : Hero.success)
                    } else {
                        Text(t("没有连着")).font(.footnote).foregroundStyle(Hero.muted)
                    }
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 6)
                .listRowBackground(Color.clear)
            }
            .id("header")

            if conn == nil {
                Section {
                    ContentUnavailableView {
                        Text(t("没有连着这台设备"))
                    } description: {
                        Text(t("连接断开了，后台会话还在对方电脑上运行，重新连上就能接着用。"))
                    } actions: {
                        let reconnecting = core.reconnecting.contains(endpointId)
                        let busy = core.connecting == endpointId || reconnecting
                        // 文字只排一行、按钮按内容定宽：不然在列表里被压窄，“等待对方同意…”一字一行把按钮撑成竖条。
                        // 等待时不禁用（禁用后玻璃按钮变灰、字淡得看不见），改成转圈，点了也不会重复连
                        Button {
                            if let device, core.connecting == nil { core.openDevice(device) }
                        } label: {
                            HStack(spacing: 8) {
                                if busy { ProgressView().controlSize(.small).tint(.white) } else { Icon("plug", size: 18) }
                                Text(reconnecting ? t("正在重新连接…") : busy ? (limited ? t("连接中") : t("等待对方同意…")) : t("重新连接")).lineLimit(1)
                            }
                            .fixedSize()
                            .padding(.horizontal, 6)
                        }
                        .heroProminent()
                        .controlSize(.large)
                        .disabled(device == nil || (core.connecting != nil && !busy))
                    }
                    .listRowBackground(Color.clear)
                }
                .id("disconnected")
            } else {
                // 远程控制、新建终端放在一起，都是连上以后最常用的两件事
                if !limited {
                    Section {
                        if core.supportsScreen(endpointId) {
                            actionRow(icon: "monitor", title: t("远程控制"), subtitle: t("看对方的屏幕，用手指操作鼠标和键盘")) {
                                core.openScreen(endpointId)
                            }
                            .accessibilityIdentifier("remote-control")
                            .id("action-screen")
                        }
                        actionRow(icon: "square-terminal", title: t("新建终端"), subtitle: t("在对方电脑上开一个新的终端会话")) {
                            core.openTerminal(endpointId, nil)
                        }
                        .accessibilityIdentifier("new-terminal")
                        .id("action-terminal")
                    }
                    .id("actions")
                }
                Section {
                    if let err = state?.error {
                        Text(t("读不到会话列表：{{error}}", ["error": tr(err)])).font(.footnote).foregroundStyle(Hero.danger)
                            .listRowBackground(Hero.surface)
                            .id("sessions-error")
                    }
                    if state?.list == nil && state?.error == nil {
                        HStack(spacing: 10) {
                            ProgressView()
                            Text(t("正在读取会话…")).foregroundStyle(Hero.muted)
                        }
                        .listRowBackground(Hero.surface)
                        .id("sessions-loading")
                    } else if list.isEmpty {
                        Text(limited ? t("分享给你的会话已经结束了") : t("这台设备上还没有会话，新建一个终端开始用。")).font(.subheadline).foregroundStyle(Hero.muted)
                            .listRowBackground(Hero.surface)
                            .id("sessions-empty")
                    }
                    ForEach(list, id: \.id) { s in
                        // 分享、结束只能对自己开的会话
                        let owned = core.ownsSession(endpointId, s)
                        Button { core.openTerminal(endpointId, s.id) } label: {
                            SessionRow(session: s, title: titles[s.id] ?? t("会话"), open: openIds.contains(s.id))
                        }
                        .buttonStyle(.plain)
                        .listRowBackground(Hero.surface)
                        .swipeActions(edge: .trailing) {
                            if owned {
                                Button(role: .destructive) { ending = s } label: { lucideLabel(t("结束会话"), "trash") }
                                Button { share(s, titles) } label: { lucideLabel(t("分享"), "share-2") }
                                    .tint(Hero.accent)
                            }
                        }
                        .swipeActions(edge: .leading) {
                            Button { renaming = s } label: { lucideLabel(t("重命名"), "pencil-line") }
                                .tint(Hero.accent)
                        }
                        .contextMenu {
                            Button { core.openTerminal(endpointId, s.id) } label: { lucideLabel(t("打开"), "square-arrow-out-up-right") }
                            Button { renaming = s } label: { lucideLabel(t("重命名"), "pencil-line") }
                            if owned {
                                Button { share(s, titles) } label: { lucideLabel(t("分享"), "share-2") }
                                Button(role: .destructive) { ending = s } label: { lucideLabel(t("结束会话"), "trash") }
                            }
                        }
                    }
                } header: {
                    Text(t("会话"))
                } footer: {
                    if limited { Text(t("这台电脑只分享了会话给你，不能用别的功能")) }
                }
                .id("sessions")

                Section {
                    Button(role: .destructive) { core.disconnect(endpointId) } label: {
                        Label { Text(t("断开连接")) } icon: { Icon("unplug", size: 18) }
                            .foregroundStyle(Hero.danger)
                            .frame(maxWidth: .infinity)
                    }
                    .listRowBackground(Hero.surface)
                }
                .id("disconnect")
            }
        }
        .transaction { $0.animation = nil }
        .listStyle(.insetGrouped)
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .refreshable { await core.loadSessions(endpointId) }
        .heroToolbar {
            if conn != nil {
                if !limited {
                    ToolbarItem(placement: .secondaryAction) {
                        Button { picking = true } label: { lucideLabel(t("发送文件"), "file-up") }
                    }
                }
                ToolbarItem(placement: .secondaryAction) {
                    Button { Task { await core.loadSessions(endpointId) } } label: { lucideLabel(t("刷新会话"), "refresh-cw") }
                }
            }
            // 连过的设备（在“我的设备”里）才能删
            if let known = core.overview?.devices.first(where: { $0.endpointId == endpointId }) {
                ToolbarItem(placement: .secondaryAction) {
                    Button(role: .destructive) { removing = known } label: { lucideLabel(t("删除这台设备"), "trash") }
                }
            }
        }
        .modifier(SessionRemarkAlert(endpointId: endpointId, session: $renaming))
        .modifier(ForgetDeviceAlert(device: $removing))
        .sheet(item: $sharing) { SessionShareSheet(target: $0) }
        .fileImporter(isPresented: $picking, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { core.sendFiles(endpointId, urls: urls) }
        }
        .confirmationDialog(ending.map { Format.sessionTitles(state?.list ?? [])[$0.id] ?? t("会话") } ?? "",
                            isPresented: Binding(get: { ending != nil }, set: { if !$0 { ending = nil } }),
                            titleVisibility: .visible, presenting: ending) { s in
            Button(t("结束会话"), role: .destructive) { core.endSession(endpointId, s.id) }
            Button(t("取消"), role: .cancel) {}
        } message: { _ in
            Text(t("结束后里面运行的程序会被关掉，没保存的内容会丢失。"))
        }
        // 会话列表和 AI 状态隔几秒刷新一次
        .task(id: conn?.connId) {
            while conn != nil && !Task.isCancelled {
                await core.loadSessions(endpointId)
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }

    private func share(_ s: SessionView, _ titles: [String: String]) {
        sharing = SessionShareTarget(endpointId: endpointId, sessionId: s.id, title: titles[s.id] ?? t("会话"))
    }

    /// 设备页上的一行大按钮：左边图标块、标题和一句说明、右边箭头
    private func actionRow(icon: String, title: String, subtitle: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Tile { Icon(icon).foregroundStyle(Hero.foreground) }
                VStack(alignment: .leading, spacing: 3) {
                    Text(title).font(.body.weight(.medium))
                    Text(subtitle).font(.caption).foregroundStyle(Hero.muted)
                }
                Spacer(minLength: 0)
                Icon("chevron-right", size: 16).foregroundStyle(Hero.muted.opacity(0.7))
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .listRowBackground(Hero.surface)
    }
}

struct SessionRow: View {
    let session: SessionView
    let title: String
    let open: Bool

    var body: some View {
        HStack(spacing: 12) {
            Tile {
                if let a = session.agent { AgentIcon(kind: a.kind) } else { Icon("square-terminal").foregroundStyle(Hero.foreground) }
            }
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(title).font(.body.weight(.medium)).lineLimit(1)
                    if open { Chip(text: t("已打开"), accent: true) }
                }
                HStack(spacing: 8) {
                    if let a = session.agent {
                        AgentStateLabel(agent: a, size: 13)
                    } else if let c = session.command {
                        Text(c).font(.system(size: 12, design: .monospaced)).foregroundStyle(Hero.muted)
                    }
                    Text(Format.shortPath(session.currentPath)).font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(Hero.muted).lineLimit(1).truncationMode(.head)
                }
                Text(t("{{time}}创建", ["time": Format.relativeTime(session.createdAt)]))
                    .font(.caption).foregroundStyle(Hero.muted.opacity(0.8))
                if let from = session.sharedBy {
                    Text(t("来自 {{name}} 的分享", ["name": guestLabel(from)])).font(.caption).foregroundStyle(Hero.accent).lineLimit(1)
                } else if session.sharedTo > 0 {
                    Text(t("已分享给 {{count}} 台", ["count": Int(session.sharedTo)])).font(.caption).foregroundStyle(Hero.accent)
                }
            }
            Spacer(minLength: 0)
            Icon("chevron-right", size: 16).foregroundStyle(Hero.muted.opacity(0.7))
        }
        .contentShape(Rectangle())
        .padding(.vertical, 2)
    }
}

/// 给会话起备注：弹一个输入框，空着保存就是去掉备注。备注会当成会话的名字显示
struct SessionRemarkAlert: ViewModifier {
    @Environment(Core.self) private var core
    let endpointId: String
    @Binding var session: SessionView?
    @State private var draft = ""

    func body(content: Content) -> some View {
        content
            .alert(t("会话备注"), isPresented: Binding(get: { session != nil }, set: { if !$0 { session = nil } }),
                   presenting: session) { s in
                TextField(t("起个好认的名字，空着就是去掉"), text: $draft)
                Button(t("取消"), role: .cancel) {}
                Button(t("保存")) {
                    let remark = draft
                    Task { await core.renameSession(endpointId, s.id, remark: remark) }
                }
            }
            // 打开时填上原来的备注
            .onChange(of: session?.id) { _, _ in draft = session?.remark ?? "" }
    }
}

/// 从设备列表里删掉一台设备前问一下：以后要再连得重新输入设备码
struct ForgetDeviceAlert: ViewModifier {
    @Environment(Core.self) private var core
    @Binding var device: DeviceView?

    func body(content: Content) -> some View {
        content
            .alert(t("删除这台设备"), isPresented: Binding(get: { device != nil }, set: { if !$0 { device = nil } }),
                   presenting: device) { d in
                Button(t("取消"), role: .cancel) {}
                Button(t("删除"), role: .destructive) { core.forgetDevice(d.endpointId) }
            } message: { d in
                Text(d.limited
                     ? t("从列表里删掉 {{name}}？以后要再用得让对方重新分享。", ["name": d.remark ?? d.name])
                     : t("从列表里删掉 {{name}}？以后要再连得重新输入设备码。", ["name": d.remark ?? d.name]))
            }
    }
}
