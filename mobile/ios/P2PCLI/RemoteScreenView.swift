import SwiftUI
import UIKit

/// 远程控制页：铺满屏幕的对方画面，底下一条浮着的工具栏；弹出键盘时换成按键条（Esc、Tab、修饰键、方向键）。
/// 工具栏只放常用的四个按钮，别的都在“操作”面板里；画面上还能浮着鼠标键、滚轮条和游戏按键
struct RemoteScreenView: View {
    @Environment(Core.self) private var core
    let screen: RemoteScreen
    @State private var showPanel = false
    /// 系统在左右两边留的空
    @State private var insets = EdgeInsets()
    @State private var portrait = true

    var body: some View {
        ZStack {
            CanvasHost(canvas: screen.canvas)
                .ignoresSafeArea()
                .onGeometryChange(for: Bool.self) { $0.size.height > $0.size.width } action: { portrait = $0 }
            status
            VStack(spacing: 12) {
                Spacer()
                if showPads {
                    InputPads(screen: screen)
                }
                if screen.keyboardUp && screen.canInput {
                    ScreenKeyBar(screen: screen)
                        // iPhone Duo 合上时系统在右边给竖栏留了位置，这一页没有竖栏：和键盘一样铺满。横屏要让开刘海，不铺
                        .padding(.leading, portrait ? -insets.leading : 0)
                        .padding(.trailing, portrait ? -insets.trailing : 0)
                        .onGeometryChange(for: CGFloat.self) { $0.frame(in: .global).minY } action: { y in
                            if screen.keyboardUp { screen.canvas.setKeyboardTop(y) }
                        }
                } else if screen.toolbarCollapsed {
                    HStack {
                        Spacer()
                        Button { screen.toolbarCollapsed = false } label: {
                            Icon("ellipsis", size: 20).foregroundStyle(.white).frame(width: 44, height: 44)
                        }
                        .buttonStyle(.plain)
                        .heroCapsuleGlass(interactive: true)
                        .accessibilityLabel(t("显示工具栏"))
                    }
                    .padding(.horizontal, 16)
                    .padding(.bottom, 8)
                } else {
                    ScreenToolbar(screen: screen, showPanel: $showPanel)
                        .padding(.bottom, 8)
                }
            }
        }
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
        .background {
            Color.clear.onGeometryChange(for: EdgeInsets.self) { $0.safeAreaInsets } action: { insets = $0 }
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

/// 平时的工具栏：展开所有窗口、显示桌面、键盘、操作。不能操作（对方不让、或开了仅观看）时只留“操作”
private struct ScreenToolbar: View {
    let screen: RemoteScreen
    @Binding var showPanel: Bool

    var body: some View {
        GlassGroup(spacing: 6) {
            HStack(spacing: 6) {
                if screen.canInput {
                    button(t("展开所有窗口"), "layout-grid") { RemoteShortcut.allWindows(screen.isMac).send(screen) }
                    button(t("显示桌面"), "monitor") { RemoteShortcut.desktop(screen.isMac).send(screen) }
                    button(t("键盘"), "keyboard") { screen.canvas.showKeyboard() }
                }
                button(t("操作"), "sliders-horizontal") { showPanel = true }
            }
        }
    }

    private func button(_ label: String, _ icon: String, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Icon(icon, size: 20).foregroundStyle(.white).frame(width: 44, height: 44)
        }
        .buttonStyle(.plain)
        .heroCapsuleGlass(interactive: true)
        .accessibilityLabel(label)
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
            RemoteShortcut(title: t("切换应用"), icon: "app-window", mods: [mac ? "MetaLeft" : "AltLeft"], code: "Tab"),
            RemoteShortcut(title: t("锁屏"), icon: "lock-keyhole",
                           mods: mac ? ["ControlLeft", "MetaLeft"] : ["MetaLeft"], code: mac ? "KeyQ" : "KeyL"),
            // Mac 上没有任务管理器，⌘⌥Esc 是“强制退出应用”那个窗口
            RemoteShortcut(title: mac ? t("强制退出") : t("任务管理器"), icon: "activity",
                           mods: mac ? ["MetaLeft", "AltLeft"] : ["ControlLeft", "ShiftLeft"], code: "Escape"),
        ]
    }
}

/// “操作”面板：常用按钮一排，再是操作方式、画面、快捷键，最后收起工具栏。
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

            Section {
                Button {
                    screen.toolbarCollapsed = true
                    close()
                } label: {
                    Label { Text(t("收起工具栏")) } icon: { Icon("panel-bottom-close") }
                }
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
/// 一整条玻璃，键都在里面；“收起键盘”最常用，固定在最右端。左边的键能横着滑，哪边还有没露出来的，哪边渐隐
private struct ScreenKeyBar: View {
    let screen: RemoteScreen
    /// 能滑的那一段有多宽
    @State private var width: CGFloat = 0
    @State private var moreLeft = false
    @State private var moreRight = false

    private static let keyCount: CGFloat = 11
    private static let fade: CGFloat = 32

    /// 放不下时每个键 46，横着滑；横屏放得下就摊开占满，太宽（iPad）就不再撑
    private var keyWidth: CGFloat { min(72, max(46, width / Self.keyCount)) }

    var body: some View {
        HStack(spacing: 0) {
            keys
            BarKey(label: t("收起键盘"), icon: "keyboard-off") { screen.canvas.hideKeyboard() }
                .frame(width: 48)
        }
        .padding(.horizontal, 4)
        .frame(height: 44)
        .heroCapsuleGlass()
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
    }

    private var keys: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 0) {
                key("Esc") { screen.tapKey("Escape") }
                key("Tab") { screen.tapKey("Tab") }
                modifier("Ctrl", "ControlLeft")
                modifier(screen.isMac ? "⌥" : "Alt", "AltLeft")
                modifier(screen.isMac ? "⌘" : "Win", "MetaLeft")
                modifier("⇧", "ShiftLeft")
                key("←", "arrow-left") { screen.tapKey("ArrowLeft") }
                key("↑", "arrow-up") { screen.tapKey("ArrowUp") }
                key("↓", "arrow-down") { screen.tapKey("ArrowDown") }
                key("→", "arrow-right") { screen.tapKey("ArrowRight") }
                key(t("删除"), "delete") { screen.tapKey("Delete") }
            }
            .onGeometryChange(for: CGRect.self) { $0.frame(in: .scrollView) } action: { updateEdges($0) }
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .mask {
            HStack(spacing: 0) {
                LinearGradient(colors: [.black.opacity(moreLeft ? 0 : 1), .black], startPoint: .leading, endPoint: .trailing)
                    .frame(width: Self.fade)
                Color.black
                LinearGradient(colors: [.black, .black.opacity(moreRight ? 0 : 1)], startPoint: .leading, endPoint: .trailing)
                    .frame(width: Self.fade)
            }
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

    private func key(_ label: String, _ icon: String? = nil, action: @escaping () -> Void) -> some View {
        BarKey(label: label, icon: icon, action: action).frame(width: keyWidth)
    }

    private func modifier(_ label: String, _ code: String) -> some View {
        BarKey(label: label, active: screen.modifiers.contains(code)) { screen.toggleModifier(code) }
            .frame(width: keyWidth)
    }
}

/// 按键条里的一个键：自己没有底，按着、粘住时才亮一块
private struct BarKey: View {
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
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .buttonStyle(BarKeyStyle(active: active))
        .accessibilityLabel(label)
        .accessibilityAddTraits(active ? .isSelected : [])
    }
}

private struct BarKeyStyle: ButtonStyle {
    let active: Bool

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .background {
                Capsule().fill(active ? Hero.accent : .white.opacity(configuration.isPressed ? 0.18 : 0))
                    .padding(.horizontal, 2)
                    .padding(.vertical, 5)
            }
            .contentShape(Rectangle())
    }
}
