import SwiftUI

/// 底部浮动的液态玻璃主导航栏：[ 设备 · 会话 · 设置 ]  (+)
/// 左侧胶囊放三个固定主标签，右侧独立圆形“+”弹出连接菜单（扫码连接 / 输入设备码）。
struct MainTabDock: View {
    @Environment(Core.self) private var core
    @Namespace private var pillNamespace

    var body: some View {
        let waiting = core.waitingAgentCount
        GlassGroup(spacing: 12) {
            HStack(spacing: 12) {
                HStack(spacing: 2) {
                    tabButton(.devices, title: t("设备"), icon: "monitor", badge: 0, id: "tab-devices")
                    tabButton(.sessions, title: t("会话"), icon: "square-terminal", badge: waiting, id: "tab-sessions")
                    tabButton(.settings, title: t("设置"), icon: "settings", badge: 0, id: "open-settings")
                }
                .padding(4)
                .dockCapsule()

                Menu {
                    Button { core.openScan() } label: {
                        lucideLabel(t("扫码连接"), "scan-line")
                    }
                    Button { core.prompt = ConnectPrompt() } label: {
                        lucideLabel(t("输入设备码"), "key-round")
                    }
                } label: {
                    Icon("plus", size: 22)
                        .foregroundStyle(Hero.foreground)
                        .frame(width: 54, height: 54)
                        .contentShape(Circle())
                }
                .disabled(core.connecting != nil)
                .dockCapsule()
                .accessibilityLabel(t("连接新设备"))
                .accessibilityIdentifier("connect-new")
            }
        }
        .padding(.horizontal, 16)
        .padding(.top, 6)
        .padding(.bottom, 8)
    }

    private func tabButton(_ tab: MainTab, title: String, icon: String, badge: Int, id: String) -> some View {
        let selected = core.tab == tab
        return Button {
            withAnimation(.spring(response: 0.28, dampingFraction: 0.84)) {
                core.selectTab(tab)
            }
        } label: {
            VStack(spacing: 3) {
                ZStack(alignment: .topTrailing) {
                    Icon(icon, size: 19)
                        .foregroundStyle(selected ? Hero.accent : Hero.muted)
                    if badge > 0 {
                        Circle()
                            .fill(Hero.warning)
                            .frame(width: 7, height: 7)
                            .offset(x: 4, y: -2)
                            .accessibilityHidden(true)
                    }
                }
                Text(title)
                    .font(.system(size: 10.5, weight: selected ? .semibold : .medium))
                    .foregroundStyle(selected ? Hero.accent : Hero.muted)
                    .lineLimit(1)
                    .minimumScaleFactor(0.8)
            }
            .frame(maxWidth: .infinity)
            .frame(height: 46)
            .background {
                if selected {
                    Capsule()
                        .fill(Color.white.opacity(0.12))
                        .matchedGeometryEffect(id: "main-tab-pill", in: pillNamespace)
                }
            }
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(id)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

private extension View {
    @ViewBuilder
    func dockCapsule() -> some View {
        if #available(iOS 26.0, *) {
            self.glassEffect(Glass.regular.interactive(), in: .capsule)
        } else {
            self
                .background(Hero.surface.opacity(0.94), in: .capsule)
                .overlay(Capsule().strokeBorder(Color.white.opacity(0.1), lineWidth: 0.5))
                .shadow(color: .black.opacity(0.35), radius: 12, y: 4)
        }
    }
}

/// 跨设备会话总览页：正在使用的终端 + 各设备上的后台会话
struct SessionsScreen: View {
    @Environment(Core.self) private var core
    @State private var ending: SessionTarget?
    @State private var renamingEndpointId: String?
    @State private var renamingSession: SessionView?

    private struct DeviceGroup: Identifiable {
        let device: DeviceView
        let connected: Bool
        let sessions: [SessionView]
        let titles: [String: String]
        var id: String { device.endpointId }
    }

    private struct SessionTarget: Identifiable {
        let endpointId: String
        let session: SessionView
        let title: String
        var id: String { "\(endpointId)::\(session.id)" }
    }

    var body: some View {
        let groups = deviceGroups()
        let selection = Binding<Selection?>(get: { core.selection }, set: { core.select($0) })
        let openByDevice = Dictionary(grouping: core.terms.filter { $0.state != .closed }, by: \.endpointId)
            .mapValues { Set($0.compactMap(\.sessionId)) }
        let empty = core.terms.isEmpty && groups.isEmpty

        List(selection: selection) {
            if empty {
                Section {
                    ContentUnavailableView {
                        Label { Text(t("还没有活跃会话")) } icon: { Icon("square-terminal", size: 36) }
                    } description: {
                        Text(t("在设备页打开电脑新建终端或启动 AI，所有设备的会话都会汇总在这里。"))
                    } actions: {
                        Button {
                            withAnimation(.spring(response: 0.28, dampingFraction: 0.84)) {
                                core.selectTab(.devices)
                            }
                        } label: {
                            Text(t("前往设备"))
                        }
                        .heroProminent()
                    }
                    .listRowBackground(Color.clear)
                }
                .id("sessions-empty")
            } else {
                if !core.terms.isEmpty {
                    Section(t("正在使用")) {
                        ForEach(core.terms) { term in
                            TermRow(term: term)
                                .tag(Selection.term(term.key))
                                .swipeActions(edge: .trailing) {
                                    Button(role: .destructive) { core.closeTerminal(term.key) } label: {
                                        lucideLabel(t("关闭终端"), "x")
                                    }
                                }
                        }
                    }
                    .id("active-terms")
                }

                ForEach(groups) { group in
                    let eid = group.device.endpointId
                    let openIds = openByDevice[eid] ?? []
                    Section {
                        ForEach(group.sessions, id: \.id) { s in
                            let title = group.titles[s.id] ?? t("会话")
                            Button {
                                core.openSessionFromOverview(endpointId: eid, sessionId: s.id)
                            } label: {
                                SessionRow(session: s, title: title, open: openIds.contains(s.id))
                            }
                            .buttonStyle(.plain)
                            .listRowBackground(Hero.surface)
                            .swipeActions(edge: .trailing) {
                                if group.connected {
                                    Button(role: .destructive) {
                                        ending = SessionTarget(endpointId: eid, session: s, title: title)
                                    } label: {
                                        lucideLabel(t("结束会话"), "trash")
                                    }
                                }
                            }
                            .swipeActions(edge: .leading) {
                                if group.connected {
                                    Button {
                                        renamingEndpointId = eid
                                        renamingSession = s
                                    } label: {
                                        lucideLabel(t("重命名"), "pencil-line")
                                    }
                                    .tint(Hero.accent)
                                }
                            }
                            .contextMenu {
                                Button {
                                    core.openSessionFromOverview(endpointId: eid, sessionId: s.id)
                                } label: {
                                    lucideLabel(t("打开"), "square-arrow-out-up-right")
                                }
                                if group.connected {
                                    Button {
                                        renamingEndpointId = eid
                                        renamingSession = s
                                    } label: {
                                        lucideLabel(t("重命名"), "pencil-line")
                                    }
                                    Button(role: .destructive) {
                                        ending = SessionTarget(endpointId: eid, session: s, title: title)
                                    } label: {
                                        lucideLabel(t("结束会话"), "trash")
                                    }
                                }
                            }
                        }
                    } header: {
                        HStack(spacing: 6) {
                            Dot(color: group.connected ? Hero.success : Hero.muted.opacity(0.6), size: 7)
                            Text(group.device.remark ?? group.device.name)
                                .lineLimit(1)
                            if core.connecting == eid {
                                ProgressView().controlSize(.mini)
                            }
                            Spacer(minLength: 0)
                            Button {
                                core.openDevice(group.device)
                            } label: {
                                Text(t("管理"))
                                    .font(.caption.weight(.medium))
                                    .foregroundStyle(Hero.accent)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .id("device-\(eid)")
                }
            }
        }
        .transaction { $0.animation = nil }
        .listStyle(.insetGrouped)
        .navigationTitle(t("会话"))
        .navigationBarTitleDisplayMode(.inline)
        .refreshable {
            await core.refreshAllSessions()
        }
        .heroToolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    Task { await core.refreshAllSessions() }
                } label: {
                    lucideLabel(t("刷新会话"), "refresh-cw")
                }
            }
        }
        .modifier(SessionRemarkAlert(endpointId: renamingEndpointId ?? "", session: $renamingSession))
        .confirmationDialog(
            ending?.title ?? "",
            isPresented: Binding(get: { ending != nil }, set: { if !$0 { ending = nil } }),
            titleVisibility: .visible,
            presenting: ending
        ) { target in
            Button(t("结束会话"), role: .destructive) {
                core.endSession(target.endpointId, target.session.id)
            }
            Button(t("取消"), role: .cancel) {}
        } message: { _ in
            Text(t("结束后里面运行的程序会被关掉，没保存的内容会丢失。"))
        }
        .task {
            while !Task.isCancelled {
                await core.refreshAllSessions()
                try? await Task.sleep(for: .seconds(3))
            }
        }
    }

    private func deviceGroups() -> [DeviceGroup] {
        let devices = HomeScreen.uniqueDevices(core.overview?.devices ?? [])
        var result: [DeviceGroup] = []
        for d in devices {
            let connected = core.conns[d.endpointId] != nil
            let raw = core.sessions[d.endpointId]?.list ?? d.sessions
            var seen = Set<String>()
            let list = raw
                .sorted { a, b in
                    let pa = Self.priority(a)
                    let pb = Self.priority(b)
                    if pa != pb { return pa < pb }
                    return a.createdAt > b.createdAt
                }
                .filter { seen.insert($0.id).inserted }
            if !list.isEmpty {
                result.append(DeviceGroup(
                    device: d,
                    connected: connected,
                    sessions: list,
                    titles: Format.sessionTitles(raw)
                ))
            }
        }
        // 已连接且有等待确认的设备排在前面
        return result.sorted { a, b in
            let aw = a.sessions.contains { $0.agent?.state == .waiting || $0.agent?.stalled == true }
            let bw = b.sessions.contains { $0.agent?.state == .waiting || $0.agent?.stalled == true }
            if aw != bw { return aw }
            if a.connected != b.connected { return a.connected }
            return false
        }
    }

    private static func priority(_ s: SessionView) -> Int {
        guard let a = s.agent else { return 4 }
        if a.state == .waiting { return 0 }
        if a.stalled { return 1 }
        if a.state == .working { return 2 }
        return 3
    }
}
