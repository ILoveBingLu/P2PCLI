import Foundation
import Observation
import SwiftTerm
import SwiftUI
import UIKit

/// 手机上开着的一个远程终端。
///
/// 对方电脑上的输出（Rust 从网络收来）交给 SwiftTerm 解析和显示；键盘输入、按键条、
/// 模拟器要回给对方的应答都经 Rust 发回去。终端第一次知道自己有多大（几列几行）时才真正打开。
/// 终端控件跟着这个对象走：切到别的页面再回来，屏幕内容和往回翻的记录都还在。
@MainActor
@Observable
final class RemoteTerminal: Identifiable {
    enum State { case opening, open, closed }

    let key: Int
    let endpointId: String
    /// 断线后在原地接回（revive）时换成新连接的编号
    private(set) var connId: UInt64
    /// 对方电脑上的会话编号；新建的终端打开以后才有
    private(set) var sessionId: String?
    private(set) var state: State = .opening
    /// 结束、断开时给人看的原因
    private(set) var note: String?
    /// 程序退出（终端已结束），不是连接断了
    private(set) var exited = false
    /// 按键条上的 Ctrl、Alt：按一下，下一个键带上它
    var ctrl = false
    var alt = false

    nonisolated var id: Int { key }

    @ObservationIgnored let view: P2PTerminalView
    @ObservationIgnored private var handle: Terminal?
    @ObservationIgnored private var opened = false
    @ObservationIgnored private var resizeTask: Task<Void, Never>?
    @ObservationIgnored private var lastSentSize: (cols: Int, rows: Int)?
    @ObservationIgnored private var opener: (UInt16, UInt16, TerminalListener) async throws -> Terminal
    @ObservationIgnored private var delegate: Delegate?
    @ObservationIgnored private var listener: Listener?
    @ObservationIgnored private var fontSize: CGFloat = 13

    init(key: Int, endpointId: String, connId: UInt64, sessionId: String?,
         opener: @escaping (UInt16, UInt16, TerminalListener) async throws -> Terminal) {
        self.key = key
        self.endpointId = endpointId
        self.connId = connId
        self.sessionId = sessionId
        self.opener = opener
        view = P2PTerminalView(frame: CGRect(x: 0, y: 0, width: 320, height: 480),
                               font: UIFont.monospacedSystemFont(ofSize: 13, weight: .regular),
                               options: TerminalOptions(scrollback: 5000))
        let d = Delegate(owner: self)
        delegate = d
        listener = Listener(owner: self)
        view.terminalDelegate = d
        view.nativeBackgroundColor = UIColor(hex: 0x111114)
        view.nativeForegroundColor = UIColor(hex: 0xE4E4E7)
        view.caretColor = UIColor(hex: 0x0485F7)
        view.selectedTextBackgroundColor = UIColor(hex: 0x0485F7).withAlphaComponent(0.4)
        view.backgroundColor = UIColor(hex: 0x111114)
        view.keyboardAppearance = .dark
        // 顶部左对齐 + 关闭自动安全区缩进：避免键盘或输入栏收起时内容被缩放拉伸、或和外层 safeAreaBar 抢 inset 导致抽搐
        view.contentMode = .topLeft
        view.layer.contentsGravity = .topLeft
        view.contentInsetAdjustmentBehavior = .never
        view.automaticallyAdjustsScrollIndicatorInsets = false
        view.showsHorizontalScrollIndicator = false
        view.showsVerticalScrollIndicator = true
        view.alwaysBounceVertical = true
        // 自己的按键条在下面，不要 SwiftTerm 自带的那条
        view.inputAccessoryView = nil
        view.optionAsMetaKey = true
        view.accessibilityIdentifier = "terminal"
        let pinch = UIPinchGestureRecognizer(target: d, action: #selector(Delegate.pinch(_:)))
        view.addGestureRecognizer(pinch)
    }

    /// 控件量好了大小：第一次就打开终端，之后防抖再通知远端改尺寸（免得键盘/输入栏收起过程中连发多次 resize 导致远端反复重绘抽搐）
    fileprivate func onSize(cols: Int, rows: Int) {
        guard cols >= 2, rows >= 1 else { return }
        if !opened {
            opened = true
            lastSentSize = (cols, rows)
            open(cols: cols, rows: rows)
        } else {
            scheduleRemoteResize()
        }
    }

    private func scheduleRemoteResize() {
        resizeTask?.cancel()
        resizeTask = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(150))
            guard !Task.isCancelled, let self, let handle = self.handle else { return }
            let t = self.view.getTerminal()
            guard t.cols >= 2, t.rows >= 1 else { return }
            if self.lastSentSize?.cols == t.cols && self.lastSentSize?.rows == t.rows { return }
            self.lastSentSize = (t.cols, t.rows)
            handle.resize(cols: UInt16(t.cols), rows: UInt16(t.rows))
        }
    }

    /// 容器排好版时调：如果尺寸刚好和默认一样，SwiftTerm 不会通知，这里补一次
    fileprivate func laidOut() {
        guard !opened, view.bounds.width > 40, view.bounds.height > 40 else { return }
        let t = view.getTerminal()
        onSize(cols: t.cols, rows: t.rows)
    }

    private func open(cols: Int, rows: Int) {
        guard let listener else { return }
        let opener = opener
        Task {
            do {
                let h = try await opener(UInt16(cols), UInt16(rows), listener)
                // 打开的这会儿又在原地接回了一次：这个作废
                guard self.listener === listener else { return h.detach() }
                handle = h
                sessionId = h.sessionId()
                state = .open
                // 打开的这段时间里屏幕转了、键盘弹了，尺寸可能已经变了
                let t = view.getTerminal()
                if t.cols != cols || t.rows != rows {
                    lastSentSize = (t.cols, t.rows)
                    h.resize(cols: UInt16(t.cols), rows: UInt16(t.rows))
                }
            } catch {
                guard self.listener === listener else { return }
                state = .closed
                note = errorText(error)
            }
        }
    }

    /// 连接断了又连回来：换上新连接，在原地接回同一个会话，页面不跳。
    /// 换一个新的 listener，旧连接上迟到的输出、关闭通知都不认；屏幕先清掉，接上后对方会重新画
    func revive(connId: UInt64, opener: @escaping (UInt16, UInt16, TerminalListener) async throws -> Terminal) {
        resizeTask?.cancel()
        resizeTask = nil
        view.stopMomentum()
        handle?.detach()
        handle = nil
        self.connId = connId
        self.opener = opener
        listener = Listener(owner: self)
        state = .opening
        note = nil
        exited = false
        // ESC c：终端整个复位
        view.feed(byteArray: ArraySlice([0x1b, 0x63]))
        // 还没量过大小的等 onSize 再开
        guard opened else { return }
        let t = view.getTerminal()
        lastSentSize = (t.cols, t.rows)
        open(cols: t.cols, rows: t.rows)
    }

    // MARK: 发给对方

    /// 按键条发的原始字节：走终端控件，和键盘打的一样
    func send(_ text: String) {
        view.send(Array(text.utf8))
    }

    func send(_ bytes: [UInt8]) {
        view.send(bytes)
    }

    /// 方向键：程序开了“应用光标模式”（vim、less 这些）时发的不一样
    func arrow(_ dir: Character) {
        let app = view.getTerminal().applicationCursor
        let seq: [UInt8] = switch dir {
        case "A": app ? EscapeSequences.moveUpApp : EscapeSequences.moveUpNormal
        case "B": app ? EscapeSequences.moveDownApp : EscapeSequences.moveDownNormal
        case "D": app ? EscapeSequences.moveLeftApp : EscapeSequences.moveLeftNormal
        default: app ? EscapeSequences.moveRightApp : EscapeSequences.moveRightNormal
        }
        view.send(seq)
    }

    /// 当成粘贴发：对方程序开了整段粘贴（bracketed paste）就整段发，多行不会被当成几次回车
    func paste(_ text: String) {
        let bracketed = view.getTerminal().bracketedPasteMode
        if bracketed { view.send(EscapeSequences.bracketedPasteStart) }
        view.send(Array(text.utf8))
        if bracketed { view.send(EscapeSequences.bracketedPasteEnd) }
    }

    func pasteClipboard() {
        if let s = UIPasteboard.general.string, !s.isEmpty { paste(s) }
    }

    var hasSelection: Bool { view.hasActiveSelection }

    /// 复制选中的文字；没选中返回 false
    func copySelection() -> Bool {
        guard view.hasActiveSelection else { return false }
        view.copy(nil)
        return true
    }

    func focus() { _ = view.becomeFirstResponder() }

    /// 收起键盘
    func unfocus() { _ = view.resignFirstResponder() }

    /// 关掉手机上的这个终端；对方电脑上的会话接着跑
    func close() {
        resizeTask?.cancel()
        resizeTask = nil
        view.stopMomentum()
        handle?.detach()
        handle = nil
    }

    // MARK: 从终端控件、Rust 来的

    /// 键盘打的字、终端的应答：带上按键条上按下的 Ctrl、Alt 再发出去
    fileprivate func outgoing(_ data: ArraySlice<UInt8>) {
        var bytes = Array(data)
        // 只对打的字生效：终端自己的应答（ESC 开头）不动
        let typed = !bytes.isEmpty && bytes.count <= 4 && bytes[0] != 0x1b
        if typed && ctrl {
            ctrl = false
            if bytes.count == 1 {
                let b = bytes[0]
                if (0x61...0x7a).contains(b) || (0x40...0x5f).contains(b) { bytes = [b & 0x1f] }
                else if b == 0x20 { bytes = [0] }
            }
        }
        if typed && alt {
            alt = false
            bytes.insert(0x1b, at: 0)
        }
        handle?.write(data: Data(bytes))
    }

    fileprivate func output(_ data: Data) {
        view.feed(byteArray: ArraySlice([UInt8](data)))
    }

    fileprivate func closed(exitCode: UInt32?, reason: String?) {
        resizeTask?.cancel()
        resizeTask = nil
        view.stopMomentum()
        handle = nil
        exited = reason == nil
        state = .closed
        if let reason { note = tr(reason) }
        else if let exitCode { note = t("终端视图已结束（退出码 {{code}}）", ["code": exitCode]) }
        else { note = t("终端视图已结束") }
    }

    fileprivate func zoom(_ scale: CGFloat) {
        let size = min(24, max(9, fontSize * scale))
        guard abs(size - view.font.pointSize) >= 0.5 else { return }
        view.font = UIFont.monospacedSystemFont(ofSize: size, weight: .regular)
    }

    fileprivate func zoomEnded() { fontSize = view.font.pointSize }

    /// SwiftTerm 的回调（主线程）
    private final class Delegate: NSObject, TerminalViewDelegate {
        weak var owner: RemoteTerminal?
        init(owner: RemoteTerminal) { self.owner = owner }

        private func on(_ f: @MainActor (RemoteTerminal) -> Void) {
            MainActor.assumeIsolated { if let o = owner { f(o) } }
        }

        func sizeChanged(source: TerminalView, newCols: Int, newRows: Int) { on { $0.onSize(cols: newCols, rows: newRows) } }
        func setTerminalTitle(source: TerminalView, title: String) {}
        func hostCurrentDirectoryUpdate(source: TerminalView, directory: String?) {}
        func send(source: TerminalView, data: ArraySlice<UInt8>) { on { $0.outgoing(data) } }
        func scrolled(source: TerminalView, position: Double) {}
        func requestOpenLink(source: TerminalView, link: String, params: [String: String]) {
            guard let url = URL(string: link), ["http", "https"].contains(url.scheme?.lowercased() ?? "") else { return }
            MainActor.assumeIsolated { UIApplication.shared.open(url) }
        }
        func bell(source: TerminalView) {}
        func clipboardCopy(source: TerminalView, content: Data) {
            if let s = String(data: content, encoding: .utf8) { UIPasteboard.general.string = s }
        }
        func clipboardRead(source: TerminalView) -> Data? { nil }
        func iTermContent(source: TerminalView, content: ArraySlice<UInt8>) {}
        func rangeChanged(source: TerminalView, startY: Int, endY: Int) {}

        /// 两指捏合改字号
        @objc func pinch(_ g: UIPinchGestureRecognizer) {
            on { o in
                switch g.state {
                case .changed: o.zoom(g.scale)
                case .ended, .cancelled: o.zoomEnded()
                default: break
                }
            }
        }
    }

    /// Rust 送来的输出从 Rust 的线程来：按顺序切到主线程
    private final class Listener: TerminalListener, @unchecked Sendable {
        weak var owner: RemoteTerminal?
        init(owner: RemoteTerminal) { self.owner = owner }

        /// 只认现在这个：原地接回以后，旧的那个送来的都丢掉
        private func on(_ f: @escaping @MainActor (RemoteTerminal) -> Void) {
            DispatchQueue.main.async {
                MainActor.assumeIsolated {
                    if let owner = self.owner, owner.listener === self { f(owner) }
                }
            }
        }

        func onOutput(data: Data) { on { $0.output(data) } }

        func onClosed(exitCode: UInt32?, reason: String?) { on { $0.closed(exitCode: exitCode, reason: reason) } }
    }
}

/// 把终端控件放进 SwiftUI。控件属于 RemoteTerminal，切换终端时换掉里面那个
struct TerminalHost: UIViewRepresentable {
    let term: RemoteTerminal

    func makeUIView(context: Context) -> Container { Container() }

    func updateUIView(_ container: Container, context: Context) {
        container.show(term)
    }

    final class Container: UIView {
        private weak var term: RemoteTerminal?

        override init(frame: CGRect) {
            super.init(frame: frame)
            backgroundColor = UIColor(hex: 0x111114)
            clipsToBounds = true
        }

        required init?(coder: NSCoder) { fatalError() }

        @MainActor
        func show(_ term: RemoteTerminal) {
            guard self.term !== term else { return }
            self.term?.view.removeFromSuperview()
            self.term = term
            addSubview(term.view)
            setNeedsLayout()
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            guard let term else { return }
            let target = bounds.inset(by: UIEdgeInsets(top: 4, left: 6, bottom: 0, right: 2))
            guard target.width > 0, target.height > 0 else { return }
            MainActor.assumeIsolated {
                if term.view.frame != target {
                    // 禁用键盘/输入栏收起过程中的隐式帧动画，避免 Core Animation 拉伸重排导致终端内容抽搐
                    UIView.performWithoutAnimation {
                        term.view.layer.removeAllAnimations()
                        term.view.frame = target
                        term.view.layoutIfNeeded()
                    }
                }
                term.laidOut()
            }
        }
    }
}

/// 定制的终端视图：补齐 SwiftTerm 在 iOS 上对鼠标模式（Claude Code、tmux、vim 等）和备用屏幕（Codex、less 等）的触摸滚动。
///
/// SwiftTerm 原生在远端开启 mouseMode 时会挂一个把单指拖动当成鼠标左键拖拽的手势，既抢走滚动又不会发滚轮；
/// 而在备用屏幕下因为没有本地历史，UIScrollView 也滚不动。这里统一接管这两种场景：
/// - 鼠标模式：单指上下滑（含甩动惯性）转成鼠标滚轮（button 4/5）发给远端，点击仍正常上报鼠标点击
/// - 备用屏幕：单指上下滑转成上下方向键（遵循 applicationCursor）
/// - 普通终端：手势直接让给 UIScrollView 原生滚本地历史
final class P2PTerminalView: TerminalView, UIGestureRecognizerDelegate {
    private var scrollPan: UIPanGestureRecognizer!
    private var scrollAccumulator: CGFloat = 0
    private var lastScrollLocation: CGPoint = .zero
    private var momentumLink: CADisplayLink?
    private var momentumVelocity: CGFloat = 0
    private var lastMomentumTimestamp: CFTimeInterval = 0

    private final class DisplayLinkProxy: NSObject {
        weak var owner: P2PTerminalView?
        init(owner: P2PTerminalView) { self.owner = owner }
        @objc func tick(_ link: CADisplayLink) { owner?.stepMomentum(link) }
    }

    override init(frame: CGRect, font: UIFont?, options: TerminalOptions) {
        super.init(frame: frame, font: font, options: options)
        installScrollPan()
    }

    required init?(coder: NSCoder) {
        super.init(coder: coder)
        installScrollPan()
    }

    private func installScrollPan() {
        let pan = UIPanGestureRecognizer(target: self, action: #selector(handleRemoteScroll(_:)))
        pan.maximumNumberOfTouches = 1
        pan.delegate = self
        addGestureRecognizer(pan)
        // 普通模式下 scrollPan 会在 gestureRecognizerShouldBegin 里立刻拒绝，UIScrollView 原生滚动零延迟接管；
        // 鼠标模式 / 备用屏幕下 scrollPan 接管，避免 UIScrollView 抢手势空弹
        panGestureRecognizer.require(toFail: pan)
        scrollPan = pan
    }

    /// 阻止 SwiftTerm 在 mouseMode 开启时挂上会把拖动变成“左键拖拽”的手势；滚动改由 scrollPan 发滚轮
    override func mouseModeChanged(source: SwiftTerm.Terminal) {}

    override func didMoveToWindow() {
        super.didMoveToWindow()
        if window == nil { stopMomentum() }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        stopMomentum()
        super.touchesBegan(touches, with: event)
    }

    override func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
        if gestureRecognizer === scrollPan {
            guard !hasActiveSelection else { return false }
            let t = getTerminal()
            guard (allowMouseReporting && t.mouseMode != .off) || t.isCurrentBufferAlternate else {
                return false
            }
            let loc = scrollPan.location(in: self)
            let v = scrollPan.velocity(in: self)
            // 左边缘横向滑动留给 NavigationStack 返回手势
            if loc.x - contentOffset.x < 24 && abs(v.x) >= abs(v.y) { return false }
            return abs(v.y) > abs(v.x)
        }
        return super.gestureRecognizerShouldBegin(gestureRecognizer)
    }

    @objc private func handleRemoteScroll(_ gesture: UIPanGestureRecognizer) {
        switch gesture.state {
        case .began:
            stopMomentum()
            scrollAccumulator = 0
            lastScrollLocation = gesture.location(in: self)
        case .changed:
            let dy = gesture.translation(in: self).y
            gesture.setTranslation(.zero, in: self)
            lastScrollLocation = gesture.location(in: self)
            consumeScrollDelta(dy, at: lastScrollLocation)
        case .ended:
            let vy = gesture.velocity(in: self).y
            if abs(vy) > 180 {
                startMomentum(velocity: min(max(vy, -2800), 2800))
            }
        case .cancelled, .failed:
            stopMomentum()
        default:
            break
        }
    }

    private func rowStepHeight() -> CGFloat {
        let rows = max(1, getTerminal().rows)
        guard bounds.height > 0 else { return 18 }
        return max(12, bounds.height / CGFloat(rows))
    }

    private func consumeScrollDelta(_ dy: CGFloat, at location: CGPoint) {
        let step = rowStepHeight()
        scrollAccumulator += dy
        let lines = Int(scrollAccumulator / step)
        guard lines != 0 else { return }
        scrollAccumulator -= CGFloat(lines) * step
        emitRemoteScroll(lines: lines, at: location)
    }

    private func emitRemoteScroll(lines: Int, at location: CGPoint) {
        guard lines != 0 else { return }
        let t = getTerminal()
        let up = lines > 0
        let count = min(abs(lines), 12)
        if allowMouseReporting && t.mouseMode != .off {
            let cols = max(1, t.cols)
            let rows = max(1, t.rows)
            let cellW = max(1, bounds.width / CGFloat(cols))
            let cellH = max(1, bounds.height / CGFloat(rows))
            let vx = min(max(0, location.x - contentOffset.x), bounds.width)
            let vy = min(max(0, location.y - contentOffset.y), bounds.height)
            let col = min(cols - 1, max(0, Int(vx / cellW)))
            let row = min(rows - 1, max(0, Int(vy / cellH)))
            let flags = t.encodeButton(button: up ? 4 : 5, release: false, shift: false, meta: false, control: false)
            for _ in 0..<count {
                t.sendEvent(buttonFlags: flags, x: col, y: row, pixelX: Int(vx), pixelY: Int(vy))
            }
        } else if t.isCurrentBufferAlternate {
            let seq = up
                ? (t.applicationCursor ? EscapeSequences.moveUpApp : EscapeSequences.moveUpNormal)
                : (t.applicationCursor ? EscapeSequences.moveDownApp : EscapeSequences.moveDownNormal)
            for _ in 0..<count {
                send(seq)
            }
        }
    }

    private func startMomentum(velocity: CGFloat) {
        stopMomentum()
        momentumVelocity = velocity
        lastMomentumTimestamp = 0
        let link = CADisplayLink(target: DisplayLinkProxy(owner: self), selector: #selector(DisplayLinkProxy.tick(_:)))
        link.add(to: .main, forMode: .common)
        momentumLink = link
    }

    func stopMomentum() {
        momentumLink?.invalidate()
        momentumLink = nil
        momentumVelocity = 0
        lastMomentumTimestamp = 0
    }

    private func stepMomentum(_ link: CADisplayLink) {
        guard window != nil else {
            stopMomentum()
            return
        }
        let t = getTerminal()
        guard (allowMouseReporting && t.mouseMode != .off) || t.isCurrentBufferAlternate else {
            stopMomentum()
            return
        }
        let now = link.timestamp
        let dt = lastMomentumTimestamp == 0 ? (1.0 / 60.0) : min(0.05, max(0.001, now - lastMomentumTimestamp))
        lastMomentumTimestamp = now
        consumeScrollDelta(momentumVelocity * CGFloat(dt), at: lastScrollLocation)
        momentumVelocity *= CGFloat(pow(0.04, dt))
        if abs(momentumVelocity) < 40 {
            stopMomentum()
        }
    }
}
