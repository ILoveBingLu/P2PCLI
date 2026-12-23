import SwiftUI
import UIKit

/// 远程控制页：铺满屏幕的对方画面，底下一条浮着的工具栏；弹出键盘时换成按键条（Esc、Tab、修饰键、方向键）。
/// 工具栏只放常用的四个按钮，别的都在“操作”面板里；画面上还能浮着鼠标键、滚轮条和游戏按键
struct RemoteScreenView: View {
    @Environment(Core.self) private var core
    let screen: RemoteScreen
    @State private var showPanel = false
    @State private var showNetwork = false
    /// 系统在四边留的空
    @State private var insets = EdgeInsets()
    @State private var pageHeight: CGFloat = 0

    var body: some View {
        ZStack {
            CanvasHost(canvas: screen.canvas)
                .ignoresSafeArea()
            status
            VStack(spacing: 12) {
                Spacer()
                if showPads {
                    InputPads(screen: screen)
                }
                if screen.keyboardUp && screen.canInput {
                    ScreenKeyBar(screen: screen)
                        .padding(.trailing, -barReserve)
                        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { y in
                            if screen.keyboardUp { screen.canvas.setKeyboardTop(y) }
                        }
                } else {
                    ScreenToolbar(screen: screen, showPanel: $showPanel, showNetwork: $showNetwork, pageHeight: pageHeight, canLift: !showPads)
                        .padding(.trailing, -barReserve)
                }
            }
        }
        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { pageHeight = $0 }
        .onGeometryChange(for: EdgeInsets.self) { $0.safeAreaInsets } action: { insets = $0 }
        .overlay(alignment: .topLeading) {
            if live && screen.canControl && screen.viewOnly {
                Label { Text(t("仅观看")) } icon: { Icon("eye", size: 14) }
                    .font(.footnote.weight(.medium))
                    .foregroundStyle(.white)
                    .padding(.horizontal, 10).padding(.vertical, 6)
                    .heroCapsuleGlass()
                    .padding(12)
                    .allowsHitTesting(false)
            }
        }
        // 提示条挂在根视图上，被这个全屏页盖住了，这里自己再挂一条
        .overlay(alignment: .top) { NoticeView() }
        .background(Color.black)
        .statusBarHidden(true)
        .persistentSystemOverlays(.hidden)
        .preferredColorScheme(.dark)
        .sheet(isPresented: $showPanel) {
            ControlPanel(screen: screen) { showPanel = false }
                .presentationDetents([.medium, .large])
                .presentationDragIndicator(.visible)
        }
        .sheet(isPresented: $showNetwork) {
            NavigationStack { NetworkPanel(screen: screen) }
                .presentationDetents([.medium, .large])
                .presentationDragIndicator(.visible)
        }
        .onAppear {
            // 进远控前先把底下页面（比如终端）可能还留着的键盘焦点清掉，免得转屏时误触发键盘通知
            UIApplication.shared.sendAction(#selector(UIResponder.resignFirstResponder), to: nil, from: nil, for: nil)
            screen.keyboardUp = false
        }
        .onChange(of: showPanel) { _, open in
            if open { screen.canvas.hideKeyboard() }
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillShowNotification)) { note in
            guard screen.canInput, screen.canvas.isKeyboardActive, Self.keyboardVisible(in: note, canvas: screen.canvas) else { return }
            screen.keyboardUp = true
        }
        .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillHideNotification)) { _ in
            screen.keyboardUp = false
        }
        .onChange(of: screen.keyboardUp && screen.canInput) { _, up in
            if !up { screen.canvas.setKeyboardTop(nil) }
        }
        // 离开远程画面（包括对方断开后点关闭）：方向恢复成 App 平时的设置
        .onDisappear {
            screen.canvas.hideKeyboard()
            screen.restoreOrientation()
        }
    }

    /// 键盘结束位置确实落在当前窗口内且高度大于 0 才算可见，过滤转屏或系统过渡期发的空键盘通知
    private static func keyboardVisible(in note: Notification, canvas: ScreenCanvas) -> Bool {
        guard let end = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect,
              end.height > 0 else { return false }
        guard let window = canvas.window else { return true }
        let local = window.convert(end, from: nil)
        return window.bounds.intersection(local).height > 0
    }

    /// iPhone Duo 上系统在右边给竖栏留了位置，这一页没有竖栏，那块可以用。
    /// 刘海是左右留得一样多，只有右边比左边多出来的才是竖栏的
    private var barReserve: CGFloat { max(0, insets.trailing - insets.leading) }

    private var live: Bool { screen.phase == .live && screen.hasVideo }

    /// 浮动鼠标键、按键映射：能操作、没开仅观看、键盘没弹起时才有
    private var showPads: Bool {
        live && screen.canInput && !screen.keyboardUp && (screen.showMouseButtons || screen.keyMapping)
    }

    /// 画面上面的提示：等同意、暂停、结束
    @ViewBuilder private var status: some View {
        switch screen.phase {
        case .opening:
            card {
                ProgressView().tint(.white)
                Text(t("等待对方同意…")).font(.headline)
                Text(t("对方电脑上会弹窗问要不要让你看、能不能操作。")).font(.subheadline).foregroundStyle(Hero.muted)
                    .multilineTextAlignment(.center)
                Button(t("取消")) { core.closeScreen() }.heroProminent()
            }
        case .live:
            if !screen.hasVideo {
                ProgressView().tint(.white).controlSize(.large)
            } else if let note = screen.started?.controlNote, !(screen.started?.control ?? true) {
                VStack {
                    Text(t("只能看，不能操作：{{reason}}", ["reason": tr(note)]))
                        .font(.footnote).foregroundStyle(.white)
                        .padding(.horizontal, 14).padding(.vertical, 8)
                        .heroCapsuleGlass()
                        .padding(.top, 12)
                    Spacer()
                }
            }
        case .paused(let relay):
            card {
                Icon("circle-pause", size: 32)
                Text(relay ? t("现在这条连接走的是中继，画面暂停") : t("正在找直连的路，画面暂停")).font(.headline)
                Text(t("远程画面只走直连，直连接通后自动接着放。")).font(.subheadline).foregroundStyle(Hero.muted)
                    .multilineTextAlignment(.center)
            }
        case .closed where core.reconnecting.contains(screen.endpointId):
            card {
                ProgressView().tint(.white)
                Text(t("正在重新连接…")).font(.headline)
                Button(t("关闭")) { core.closeScreen() }.buttonStyle(.bordered)
            }
        case .closed(let reason):
            card {
                Icon("monitor", size: 32)
                Text(reason == nil ? t("远程画面已结束") : t("远程画面断开了")).font(.headline)
                if let reason { Text(reason).font(.subheadline).foregroundStyle(Hero.muted).multilineTextAlignment(.center) }
                HStack(spacing: 12) {
                    Button(t("关闭")) { core.closeScreen() }.buttonStyle(.bordered)
                    Button(t("重新打开")) { core.reopenScreen() }.heroProminent()
                }
            }
        }
    }

    private func card<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        VStack(spacing: 12) { content() }
            .foregroundStyle(.white)
            .padding(24)
            .frame(maxWidth: 340)
            .background(Hero.surface.opacity(0.92), in: RoundedRectangle(cornerRadius: 22))
            .padding(24)
    }
}

/// 画面那块用 UIKit：显示层、指针、手势、藏起来的输入框
private struct CanvasHost: UIViewRepresentable {
    let canvas: ScreenCanvas
    func makeUIView(context: Context) -> ScreenCanvas { canvas }
    func updateUIView(_ uiView: ScreenCanvas, context: Context) {}
}

/// 平时的工具栏，固定在右下角：连接详情、操作、键盘。键盘在最右边，和弹出键盘后的“收起键盘”同一侧。
/// 几秒没碰就变淡，少挡画面；能上下拖，免得挡住对方屏幕的角。
/// 不能操作（对方不让、或开了仅观看）时没有键盘
private struct ScreenToolbar: View {
    @Environment(Core.self) private var core
    let screen: RemoteScreen
    @Binding var showPanel: Bool
    @Binding var showNetwork: Bool
    let pageHeight: CGFloat
    /// 画面上浮着鼠标键、按键映射时固定在底下，不然会压在一起
    let canLift: Bool
    /// 离底边多高，占能拖的范围的几分之几；记住，下次还在那里
    @AppStorage("screenToolbarLift") private var lift = 0.0
    @State private var dragFrom: Double?
    @State private var dimmed = false
    /// 每碰一下加一，重新数几秒
    @State private var uses = 0
    @State private var rtt: UInt64?

    private static let size: CGFloat = 46

    private var live: Bool { screen.phase == .live && screen.hasVideo }
    private var range: CGFloat { max(0, pageHeight - Self.size - 8 - 60) }

    var body: some View {
        let signal = Signal(rtt: rtt)
        HStack(spacing: 0) {
            Spacer(minLength: 0)
            GlassGroup(spacing: 6) {
                HStack(spacing: 8) {
                    button(t("连接详情")) { signal.bars(size: 20) } action: { showNetwork = true }
                    button(t("操作")) { Icon("sliders-horizontal", size: 20) } action: { showPanel = true }
                    if screen.canInput {
                        button(t("键盘")) { Icon("keyboard", size: 20) } action: { screen.canvas.showKeyboard() }
                    }
                }
            }
            .opacity(dimmed ? 0.6 : 1)
            .highPriorityGesture(drag)
        }
        .padding(.trailing, 8)
        .padding(.bottom, 8)
        .offset(y: canLift ? -lift * range : 0)
        .task(id: IdleKey(live: live, dragging: dragFrom != nil, uses: uses)) {
            withAnimation(.easeOut(duration: 0.15)) { dimmed = false }
            guard live, dragFrom == nil else { return }
            do { try await Task.sleep(for: .seconds(4)) } catch { return }
            withAnimation(.easeInOut(duration: 0.4)) { dimmed = true }
        }
        .task(id: live) {
            while live, !Task.isCancelled {
                rtt = await core.connStats(screen.endpointId)?.path.rttMs
                try? await Task.sleep(for: .seconds(2))
            }
        }
    }

    private struct IdleKey: Equatable {
        let live: Bool, dragging: Bool, uses: Int
    }

    /// 上下拖：挪过一小段才算拖，点按钮不受影响
    private var drag: some Gesture {
        DragGesture(minimumDistance: 10, coordinateSpace: .global)
            .onChanged { g in
                guard canLift, range > 0 else { return }
                let from = dragFrom ?? lift
                dragFrom = from
                lift = min(1, max(0, from - g.translation.height / range))
            }
            .onEnded { _ in dragFrom = nil }
    }

    private func button<V: View>(_ label: String, @ViewBuilder _ icon: () -> V, action: @escaping () -> Void) -> some View {
        Button {
            uses += 1
            action()
        } label: {
            icon().foregroundStyle(.white).frame(width: Self.size, height: Self.size).contentShape(Circle())
        }
        .buttonStyle(.plain)
        .heroCapsuleGlass(interactive: true)
        .accessibilityLabel(label)
    }
}

/// 延时分档和信号格，和桌面端一样：80 毫秒内好，200 以内一般，再高就差
private struct Signal {
    let icon: String
    let color: Color

    init(rtt: UInt64?) {
        switch rtt {
        case nil: (icon, color) = ("signal", .white)
        case .some(..<80): (icon, color) = ("signal-high", Hero.success)
        case .some(..<200): (icon, color) = ("signal-medium", Hero.warning)
        default: (icon, color) = ("signal-low", Hero.danger)
        }
    }

    /// 五格都画出来，没亮的淡一些
    func bars(size: CGFloat) -> some View {
        ZStack {
            Icon("signal", size: size).foregroundStyle(.white.opacity(0.3))
            Icon(icon, size: size).foregroundStyle(color)
        }
    }
}

/// 连接详情：和桌面端点开线路按钮看到的一样。开着时每秒取一次，用前后两次的差算带宽和丢包率
private struct NetworkPanel: View {
    @Environment(Core.self) private var core
    let screen: RemoteScreen

    private struct Sample {
        let at: ContinuousClock.Instant
        let stats: ConnStatsView
    }
    @State private var now: Sample?
    @State private var before: Sample?

    var body: some View {
        let stats = now?.stats
        let rtt = stats?.path.rttMs
        let signal = Signal(rtt: rtt)
        Form {
            Section {
                HStack(spacing: 10) {
                    signal.bars(size: 22)
                    Text(t("网络延时")).font(.headline)
                    Spacer()
                    Text(rtt.map { "\($0) ms" } ?? "—").font(.title2.weight(.semibold).monospacedDigit()).foregroundStyle(signal.color)
                }
                .accessibilityElement(children: .combine)
                row(t("带宽占用"), speed ?? t("统计中…"))
                row(t("丢包率"), loss ?? t("统计中…"))
            }
            Section(t("画面")) {
                row(t("分辨率"), screen.video.map { "\($0.width) × \($0.height)" } ?? "—")
                row(t("帧率"), screen.stats.map { t("{{fps}} 帧/秒", ["fps": Int($0.fps)]) } ?? "—")
                row(t("码率上限"), screen.stats.map { String(format: "%.1f Mbps", Double($0.bitrate) / 1_000_000) } ?? "—")
                row(t("视频通道"), screen.stats.map { $0.webrtc ? "WebRTC" : "QUIC" } ?? "—")
                row(t("编码"), screen.video.map { $0.codec == .h265 ? "H.265" : "H.264" } ?? "—")
            }
            Section(t("网络")) {
                row(t("线路"), pathName(stats))
                row(t("加密"), t("QUIC · TLS 1.3 端到端"))
                row(t("对方地址"), Self.host(stats?.remote) ?? "—", copyable: true)
                row(t("本机地址"), local(stats) ?? "—", copyable: true)
            }
            Section {
                row(t("对方版本"), stats.map { $0.version ?? t("0.1.4 以前的版本") } ?? "—")
                row(t("对方系统"), stats?.os ?? PlatformTile.label(screen.platform))
            }
            Section {
                NavigationLink {
                    NetCheckScreen()
                } label: {
                    Label { Text(t("检测手机的网络")) } icon: { Icon("activity", size: 18) }
                }
            }
        }
        .navigationTitle(t("连接详情"))
        .navigationBarTitleDisplayMode(.inline)
        .preferredColorScheme(.dark)
        .task {
            while !Task.isCancelled {
                // 断着的时候留着最后一次的数
                if let s = await core.connStats(screen.endpointId) {
                    // 重连以后从头计数，不能和断开前的比
                    before = now.flatMap { $0.stats.recvBytes <= s.recvBytes && $0.stats.sentPackets <= s.sentPackets ? $0 : nil }
                    now = Sample(at: .now, stats: s)
                }
                try? await Task.sleep(for: .seconds(1))
            }
        }
    }

    private func row(_ label: String, _ value: String, copyable: Bool = false) -> some View {
        LabeledContent(label) {
            if copyable {
                Text(value).monospacedDigit().textSelection(.enabled)
            } else {
                Text(value).monospacedDigit()
            }
        }
        .font(.subheadline)
    }

    private var speed: String? {
        guard let now, let before else { return nil }
        let d = now.at - before.at
        let seconds = max(0.001, Double(d.components.seconds) + Double(d.components.attoseconds) / 1e18)
        let up = Self.rate(Double(now.stats.sentBytes - min(before.stats.sentBytes, now.stats.sentBytes)) / seconds)
        let down = Self.rate(Double(now.stats.recvBytes - before.stats.recvBytes) / seconds)
        return "↑ \(up)  ↓ \(down)"
    }

    /// 这一秒发得够多就按这一秒算，发得少就看从连上到现在的
    private var loss: String? {
        guard let s = now?.stats else { return nil }
        var ratio = s.sentPackets > 0 ? Double(s.lostPackets) / Double(s.sentPackets) : 0
        if let b = before?.stats, s.sentPackets - b.sentPackets >= 20 {
            ratio = (Double(s.lostPackets) - Double(b.lostPackets)) / Double(s.sentPackets - b.sentPackets)
        }
        return String(format: "%.1f%%", max(0, ratio) * 100)
    }

    private func pathName(_ s: ConnStatsView?) -> String {
        guard let s else { return "—" }
        if s.hop { return t("好友跳转") }
        switch s.path.kind {
        case .ipv6: return t("IPv6 直连")
        case .ipv4: return t("IPv4 直连")
        case .relay: return t("中继")
        case .local: return t("本机")
        case .unknown: return t("连接中")
        }
    }

    private func local(_ s: ConnStatsView?) -> String? {
        guard let s else { return nil }
        if s.hop { return t("经信任好友加密跳转") }
        if s.path.kind == .relay { return t("经中继，不直连") }
        guard let local = s.local else { return nil }
        // 内网地址对方看不到，把公网的也带上
        if let pub = s.publicV4, !local.contains(":"), Self.isPrivate(local) {
            return t("{{publicV4}}（内网 {{local}}）", ["publicV4": pub, "local": local])
        }
        return local
    }

    private static func isPrivate(_ ip: String) -> Bool {
        let p = ip.split(separator: ".").compactMap { Int($0) }
        guard p.count == 4 else { return false }
        return p[0] == 10 || p[0] == 127 || (p[0] == 192 && p[1] == 168) || (p[0] == 172 && (16...31).contains(p[1]))
            || (p[0] == 169 && p[1] == 254) || (p[0] == 100 && (64...127).contains(p[1]))
    }

    private static func rate(_ bytesPerSecond: Double) -> String {
        let bits = bytesPerSecond * 8
        if bits < 1000 { return "\(Int(bits)) bps" }
        if bits < 1_000_000 { return String(format: bits < 10_000 ? "%.1f kbps" : "%.0f kbps", bits / 1000) }
        return String(format: "%.1f Mbps", bits / 1_000_000)
    }

    /// “[240e::1]:7788”“1.2.3.4:5678”只留 IP；中继地址只留主机名
    private static func host(_ addr: String?) -> String? {
        guard let addr, !addr.hasPrefix("hop") else { return nil }
        if addr.hasPrefix("http"), let h = URL(string: addr)?.host() {
            return h.hasSuffix(".") ? String(h.dropLast()) : h
        }
        if addr.hasPrefix("["), let end = addr.firstIndex(of: "]") { return String(addr[addr.index(after: addr.startIndex)..<end]) }
        return addr.split(separator: ":").first.map(String.init) ?? addr
    }
}

/// 发给对方的组合键。对方是 Mac 时修饰键换成 ⌘（MetaLeft）那一套，其余用 Ctrl、Win
struct RemoteShortcut: Identifiable {
    let title: String
    let icon: String
    let mods: [String]
    let code: String
    var id: String { title }

    @MainActor func send(_ screen: RemoteScreen) { screen.shortcut(mods, code) }

    /// 展开所有窗口：Mac 是调度中心（Ctrl+↑），Windows 是任务视图（Win+Tab）
    static func allWindows(_ mac: Bool) -> RemoteShortcut {
        RemoteShortcut(title: t("展开所有窗口"), icon: "layout-grid",
                       mods: [mac ? "ControlLeft" : "MetaLeft"], code: mac ? "ArrowUp" : "Tab")
    }

    /// 显示桌面：Mac 是 ⌘F3，Windows 是 Win+D
    static func desktop(_ mac: Bool) -> RemoteShortcut {
        RemoteShortcut(title: t("显示桌面"), icon: "monitor", mods: ["MetaLeft"], code: mac ? "F3" : "KeyD")
    }

    /// “操作”面板里的快捷键
    static func panel(_ mac: Bool) -> [RemoteShortcut] {
        let cmd = mac ? "MetaLeft" : "ControlLeft"
        return [
            RemoteShortcut(title: t("复制"), icon: "copy", mods: [cmd], code: "KeyC"),
            RemoteShortcut(title: t("粘贴"), icon: "clipboard-paste", mods: [cmd], code: "KeyV"),
            RemoteShortcut(title: t("撤销"), icon: "undo-2", mods: [cmd], code: "KeyZ"),
            RemoteShortcut(title: t("全选"), icon: "square-dashed-text", mods: [cmd], code: "KeyA"),
            allWindows(mac),
            desktop(mac),
            RemoteShortcut(title: t("切换应用"), icon: "app-window", mods: [mac ? "MetaLeft" : "AltLeft"], code: "Tab"),
            RemoteShortcut(title: t("锁屏"), icon: "lock-keyhole",
                           mods: mac ? ["ControlLeft", "MetaLeft"] : ["MetaLeft"], code: mac ? "KeyQ" : "KeyL"),
            // Mac 上没有任务管理器，⌘⌥Esc 是“强制退出应用”那个窗口
            RemoteShortcut(title: mac ? t("强制退出") : t("任务管理器"), icon: "activity",
                           mods: mac ? ["MetaLeft", "AltLeft"] : ["ControlLeft", "ShiftLeft"], code: "Escape"),
        ]
    }
}

/// “操作”面板：常用按钮一排，再是操作方式、画面、快捷键。
/// 开关、模式都记在这次远控的 RemoteScreen 上，关了面板再开还在
private struct ControlPanel: View {
    @Environment(Core.self) private var core
    @Bindable var screen: RemoteScreen
    let close: () -> Void

    var body: some View {
        Form {
            Section {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 10) {
                        PanelTile(title: t("退出远控"), icon: "log-out") {
                            close()
                            core.closeScreen()
                        }
                        PanelTile(title: t("旋转屏幕"), icon: "rotate-ccw-square", on: screen.forcedLandscape) {
                            screen.toggleRotation()
                        }
                        PanelTile(title: t("声音"), icon: screen.audioOn ? "volume-2" : "volume-x",
                                  on: screen.audioOn, enabled: screen.audioAvailable) {
                            screen.setAudio(!screen.audioOn)
                        }
                        // 对方不让操作时这一格一直是锁住的，点不了
                        PanelTile(title: t("仅观看"), icon: screen.canControl ? "eye" : "lock-keyhole",
                                  on: screen.viewOnly || !screen.canControl, enabled: screen.canControl) {
                            screen.setViewOnly(!screen.viewOnly)
                        }
                    }
                    .padding(.horizontal, 16)
                    .padding(.vertical, 4)
                }
                .listRowInsets(EdgeInsets())
                .listRowBackground(Color.clear)
            } footer: {
                if !screen.audioAvailable {
                    Text(t("对方电脑传不了声音"))
                }
            }

            Section(t("操作")) {
                Toggle(isOn: Binding(get: { screen.keyMapping }, set: { on in
                    screen.keyMapping = on
                    if !on { screen.releaseAll() }
                })) {
                    Label { Text(t("启用按键映射")) } icon: { Icon("gamepad-2") }
                }
                VStack(alignment: .leading, spacing: 8) {
                    Text(t("触控方式"))
                    Picker(t("触控方式"), selection: $screen.mode) {
                        Text(t("屏幕触控")).tag(PointerMode.touch)
                        Text(t("鼠标指针")).tag(PointerMode.trackpad)
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    Text(screen.mode == .trackpad
                         ? t("鼠标指针：手指滑动挪指针，点一下点在指针上")
                         : t("屏幕触控：手指点哪儿就点哪儿"))
                        .font(.footnote).foregroundStyle(Hero.muted)
                }
                Toggle(isOn: Binding(get: { screen.showMouseButtons }, set: { on in
                    screen.showMouseButtons = on
                    if !on { screen.releaseAll() }
                })) {
                    Label { Text(t("显示鼠标按键")) } icon: { Icon("mouse-left") }
                }
            }
            .disabled(!screen.canControl)

            Section(t("画面")) {
                VStack(alignment: .leading, spacing: 8) {
                    Text(t("画质"))
                    Picker(t("画质"), selection: Binding(get: { screen.quality }, set: { screen.setQuality($0) })) {
                        ForEach([ScreenQuality.sharp, .balanced, .smooth], id: \.self) { q in
                            Text(qualityName(q)).tag(q)
                        }
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                }
                if let displays = screen.started?.displays, displays.count > 1 {
                    // 选了以后等对方切好才会变（onSwitched），所以不直接改 display
                    Picker(t("屏幕"), selection: Binding(get: { screen.display }, set: { screen.switchDisplay($0) })) {
                        ForEach(displays, id: \.id) { d in
                            Text(d.name).tag(d.id)
                        }
                    }
                }
                if let s = screen.stats {
                    Text("\(s.fps) fps · \(String(format: "%.1f", Double(s.bitrate) / 1_000_000)) Mbps · \(s.webrtc ? "WebRTC" : "QUIC")")
                        .font(.footnote.monospacedDigit()).foregroundStyle(Hero.muted)
                }
            }

            Section(t("快捷键")) {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 76), spacing: 10)], spacing: 10) {
                    ForEach(RemoteShortcut.panel(screen.isMac)) { k in
                        PanelTile(title: k.title, icon: k.icon, enabled: screen.canInput) { k.send(screen) }
                    }
                }
                .padding(.vertical, 4)
            }
        }
        .preferredColorScheme(.dark)
    }
}

/// 面板里的方块按钮：图标加一行字。开着的用主题色
private struct PanelTile: View {
    let title: String
    let icon: String
    var on = false
    var enabled = true
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: 8) {
                Icon(icon, size: 22)
                Text(title).font(.caption).lineLimit(1).minimumScaleFactor(0.7)
            }
            .foregroundStyle(on ? Color.white : Hero.foreground)
            .padding(.horizontal, 6)
            .frame(minWidth: 76, minHeight: 70)
            .background(on ? Hero.accent : Hero.tile, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
            .contentShape(RoundedRectangle(cornerRadius: 16, style: .continuous))
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .opacity(enabled ? 1 : 0.4)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

// MARK: - 浮动鼠标键、按键映射

/// 画面上浮着的按键：左边一列是左键和 WASD，右边一列是滚轮条、右键和常用键。
/// 两边靠底对齐、中间留空，空的地方手指照样落在画面上（按住左键另一只手指在画面上滑就是拖动）
private struct InputPads: View {
    let screen: RemoteScreen

    /// 按键映射的键：方向键那样的 WASD 一组，其余一组
    private static let keySize: CGFloat = 46
    private static let gap: CGFloat = 6

    var body: some View {
        HStack(alignment: .bottom, spacing: 0) {
            VStack(alignment: .leading, spacing: 12) {
                if screen.showMouseButtons {
                    mouseButton(.left, t("鼠标左键"), "mouse-left")
                }
                if screen.keyMapping { wasd }
            }
            Spacer(minLength: 12)
            VStack(alignment: .trailing, spacing: 12) {
                if screen.showMouseButtons {
                    // 按键映射开着时右边要放常用键，滚轮条就不放了，免得挤在一起
                    if !screen.keyMapping { WheelStrip(screen: screen) }
                    mouseButton(.right, t("鼠标右键"), "mouse-right")
                }
                if screen.keyMapping { actionKeys }
            }
        }
        .padding(.horizontal, 16)
    }

    private func mouseButton(_ button: ScreenMouseButton, _ label: String, _ icon: String) -> some View {
        HoldKey(label: label, width: 56, height: 56) { down in
            screen.mouseButton(button, down: down)
        } content: {
            Icon(icon, size: 24)
        }
    }

    private var wasd: some View {
        VStack(spacing: Self.gap) {
            key("W")
            HStack(spacing: Self.gap) {
                key("A")
                key("S")
                key("D")
            }
        }
    }

    private var actionKeys: some View {
        VStack(alignment: .trailing, spacing: Self.gap) {
            HStack(spacing: Self.gap) {
                key("Esc", code: "Escape")
                key("Q")
                key("E")
            }
            HStack(spacing: Self.gap) {
                key("R")
                key("F")
                key("⇧", code: "ShiftLeft", accessibility: "Shift")
            }
            key(t("空格"), code: "Space", width: Self.keySize * 3 + Self.gap * 2)
        }
    }

    /// 一个字母键：code 不给就是 Key 加字母
    private func key(_ text: String, code: String? = nil, accessibility: String? = nil,
                     width: CGFloat = InputPads.keySize) -> some View {
        let keyCode = code ?? "Key\(text)"
        return HoldKey(label: accessibility ?? text, width: width, height: Self.keySize) { down in
            screen.key(keyCode, down: down)
        } content: {
            Text(text).font(.system(size: text.count > 1 ? 13 : 17, weight: .semibold, design: .rounded))
        }
    }
}

/// 按住算按下、松手算松开的玻璃圆键。触摸交给 UIKit 的 PressArea 自己管：
/// 每个键各管各的手指，几个键能同时按住，也不和画面上的手势抢
private struct HoldKey<Content: View>: View {
    let label: String
    var width: CGFloat
    var height: CGFloat
    let onChange: (Bool) -> Void
    @ViewBuilder var content: Content
    @State private var down = false

    var body: some View {
        content
            .foregroundStyle(.white)
            .frame(width: width, height: height)
            .heroCapsuleGlass(tint: down ? Hero.accent : nil)
            .opacity(down ? 1 : 0.85)
            .overlay {
                PressArea { pressed in
                    down = pressed
                    if pressed { UIImpactFeedbackGenerator(style: .light).impactOccurred() }
                    onChange(pressed)
                }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(label)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction {
                onChange(true)
                onChange(false)
            }
    }
}

/// 滚轮条：手指在条上上下拖就是滚轮，往上拖往上滚
private struct WheelStrip: View {
    let screen: RemoteScreen
    @State private var active = false

    var body: some View {
        Icon("move-vertical", size: 20)
            .foregroundStyle(.white)
            .frame(width: 44, height: 140)
            .heroCapsuleGlass(tint: active ? Hero.accent : nil)
            .opacity(active ? 1 : 0.85)
            .overlay {
                PressArea(onPress: { active = $0 }, onMove: { dy in
                    // 往上拖 dy 是负数，正好是往上滚；放大一点，拖一小段就能滚一页
                    screen.wheel(dy: Double(dy) * 3)
                })
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(t("滚轮"))
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: screen.wheel(dy: -120)
                case .decrement: screen.wheel(dy: 120)
                @unknown default: break
                }
            }
    }
}

/// 透明的一层 UIKit 视图，只管按下、挪动、松开。
/// 不用 SwiftUI 的手势：几个手指同时按在不同的键上、或者一只手指按键另一只在画面上滑时，SwiftUI 的手势会互相抢
private struct PressArea: UIViewRepresentable {
    var onPress: (Bool) -> Void
    var onMove: ((CGFloat) -> Void)? = nil

    func makeUIView(context: Context) -> PressView { PressView() }

    func updateUIView(_ view: PressView, context: Context) {
        view.onPress = onPress
        view.onMove = onMove
    }
}

final class PressView: UIView {
    var onPress: ((Bool) -> Void)?
    var onMove: ((CGFloat) -> Void)?
    /// 按在这个键上的那只手指；一个键只认一只
    private var touch: UITouch?
    private var lastY: CGFloat = 0

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .clear
        isMultipleTouchEnabled = false
    }

    required init?(coder: NSCoder) { fatalError() }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard touch == nil, let t = touches.first else { return }
        touch = t
        lastY = t.location(in: self).y
        onPress?(true)
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard let t = touch, touches.contains(t) else { return }
        let y = t.location(in: self).y
        let dy = y - lastY
        lastY = y
        if dy != 0 { onMove?(dy) }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) { lift(touches) }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) { lift(touches) }

    private func lift(_ touches: Set<UITouch>) {
        guard let t = touch, touches.contains(t) else { return }
        touch = nil
        onPress?(false)
    }

    /// 按着的时候键被拿掉（关了按键映射、开了仅观看）：当它松开了，不然对方那边一直按着
    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil, touch != nil {
            touch = nil
            onPress?(false)
        }
    }
}

func qualityName(_ q: ScreenQuality) -> String {
    switch q {
    case .sharp: return t("清晰")
    case .balanced: return t("均衡")
    case .smooth: return t("流畅")
    }
}

/// 键盘弹着时的按键条：手机键盘上没有的键。修饰键按一下粘住，下一个键或点击带上它。
/// 一个个圆形玻璃按钮，和底部工具栏一样；“收起键盘”最常用，固定在最右边。
/// 左边的键能横着滑，哪边还有没露出来的，哪边渐隐，后面不垫底色
private struct ScreenKeyBar: View {
    let screen: RemoteScreen
    /// 能滑的那一段有多宽
    @State private var width: CGFloat = 0
    @State private var moreLeft = false
    @State private var moreRight = false

    private static let keyCount: CGFloat = 11
    private static let size: CGFloat = 46
    private static let fade: CGFloat = 28
    /// 上下多留一点：玻璃按钮按着时会鼓出来，下面紧挨着就被键盘盖住了
    private static let height: CGFloat = 62

    /// 横屏放得下就把间距摊开，放不下就紧着排、横着滑
    private var spacing: CGFloat {
        min(20, max(6, (width - 16 - Self.size * Self.keyCount) / (Self.keyCount - 1)))
    }

    var body: some View {
        HStack(spacing: 0) {
            keys
            RoundKey(label: t("收起键盘"), icon: "keyboard-off") { screen.canvas.hideKeyboard() }
                .padding(.trailing, 8)
        }
        .frame(height: Self.height)
    }

    private var keys: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: spacing) {
                RoundKey(label: "Esc") { screen.tapKey("Escape") }
                RoundKey(label: "Tab") { screen.tapKey("Tab") }
                modifier("Ctrl", "ControlLeft")
                modifier(screen.isMac ? "⌥" : "Alt", "AltLeft")
                modifier(screen.isMac ? "⌘" : "Win", "MetaLeft")
                modifier("⇧", "ShiftLeft")
                RoundKey(label: "←", icon: "arrow-left") { screen.tapKey("ArrowLeft") }
                RoundKey(label: "↑", icon: "arrow-up") { screen.tapKey("ArrowUp") }
                RoundKey(label: "↓", icon: "arrow-down") { screen.tapKey("ArrowDown") }
                RoundKey(label: "→", icon: "arrow-right") { screen.tapKey("ArrowRight") }
                RoundKey(label: t("删除"), icon: "delete") { screen.tapKey("Delete") }
            }
            .padding(.leading, 8)
            .padding(.trailing, 6)
            .frame(height: Self.height)
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .scrollView) } action: { updateEdges($0) }
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        // 滚动区域自己不裁：按钮按着时鼓出来的一圈会被切掉。左右的渐隐交给下面的 mask
        .scrollClipDisabled()
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .mask {
            HStack(spacing: 0) {
                LinearGradient(colors: [.black.opacity(moreLeft ? 0 : 1), .black], startPoint: .leading, endPoint: .trailing)
                    .frame(width: Self.fade)
                Color.black
                LinearGradient(colors: [.black, .black.opacity(moreRight ? 0 : 1)], startPoint: .leading, endPoint: .trailing)
                    .frame(width: Self.fade)
            }
            // 上下往外放，不切按钮；右边没有藏着的键时也放开一点
            .padding(.vertical, -40)
            .padding(.trailing, moreRight ? 0 : -16)
        }
    }

    private func updateEdges(_ content: CGRect) {
        let left = content.minX < -2, right = content.maxX > width + 2
        guard left != moreLeft || right != moreRight else { return }
        withAnimation(.easeOut(duration: 0.15)) {
            moreLeft = left
            moreRight = right
        }
    }

    private func modifier(_ label: String, _ code: String) -> some View {
        RoundKey(label: label, active: screen.modifiers.contains(code)) { screen.toggleModifier(code) }
    }
}

/// 按键条里的一个圆形玻璃键；粘住的修饰键是主题色
private struct RoundKey: View {
    let label: String
    var icon: String?
    var active = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Group {
                if let icon {
                    Icon(icon, size: 19)
                } else {
                    Text(label).font(.system(size: 15, weight: .medium)).lineLimit(1).minimumScaleFactor(0.7)
                }
            }
            .foregroundStyle(.white)
            .frame(width: 46, height: 46)
            .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .heroCapsuleGlass(tint: active ? Hero.accent : nil, interactive: true)
        .accessibilityLabel(label)
        .accessibilityAddTraits(active ? .isSelected : [])
    }
}
