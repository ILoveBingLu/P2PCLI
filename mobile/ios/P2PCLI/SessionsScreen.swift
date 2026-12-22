import SwiftUI

/// 跨设备会话总览页：正在使用的终端 + 各设备上的后台会话
struct SessionsScreen: View {
    @Environment(Core.self) private var core
    @State private var ending: SessionTarget?
    @State private var renamingEndpointId: String?
    @State private var renamingSession: SessionView?
    @State private var sharing: SessionShareTarget?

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
        let selection = Binding<Selection?>(get: { core.selection(in: .sessions) }, set: { core.select($0) })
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
                            // 分享、结束只能对自己开的会话
                            let owned = group.connected && core.ownsSession(eid, s)
                            Button {
                                core.openSessionFromOverview(endpointId: eid, sessionId: s.id)
                            } label: {
                                SessionRow(session: s, title: title, open: openIds.contains(s.id))
                            }
                            .buttonStyle(.plain)
                            .listRowBackground(Hero.surface)
                            .swipeActions(edge: .trailing) {
                                if owned {
                                    Button(role: .destructive) {
                                        ending = SessionTarget(endpointId: eid, session: s, title: title)
                                    } label: {
                                        lucideLabel(t("结束会话"), "trash")
                                    }
                                    Button {
                                        sharing = SessionShareTarget(endpointId: eid, sessionId: s.id, title: title)
                                    } label: {
                                        lucideLabel(t("分享"), "share-2")
                                    }
                                    .tint(Hero.accent)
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
                                }
                                if owned {
                                    Button {
                                        sharing = SessionShareTarget(endpointId: eid, sessionId: s.id, title: title)
                                    } label: {
                                        lucideLabel(t("分享"), "share-2")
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
        .sheet(item: $sharing) { SessionShareSheet(target: $0) }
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
