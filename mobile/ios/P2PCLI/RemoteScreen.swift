import AVFoundation
import CoreMedia
import Observation
import SwiftUI
import UIKit
import VideoToolbox

/// 触屏怎么当鼠标用
enum PointerMode {
    /// 触控板：手指滑动挪指针，点一下点在指针上。默认：手指粗，小按钮也点得准
    case trackpad
    /// 直接点：手指点哪儿就点哪儿
    case touch
}

/// 手机上正在看的一路远程画面。
///
/// 对方电脑硬件编码的 H.264/H.265 从 Rust 原样送来，交给系统的显示层（AVSampleBufferDisplayLayer）硬件解码、直接显示；
/// 手指的操作在 [ScreenCanvas] 里换成鼠标键盘事件发回去。
@MainActor
@Observable
final class RemoteScreen: Identifiable {
    enum Phase: Equatable {
        /// 等对方同意
        case opening
        case live
        /// 对方暂停发画面：relay 为真是连接走了中继
        case paused(relay: Bool)
        case closed(String?)
    }

    struct Stats: Equatable {
        var bitrate: UInt32
        var fps: UInt32
        /// 视频这一秒走的是 WebRTC（假是走 QUIC）
        var webrtc: Bool
    }

    let id = UUID()
    let endpointId: String
    let name: String
    /// 对方的系统：Mac 上的 ⌘ 在 Windows 上是 Win 键
    let platform: String
    var phase: Phase = .opening
    var started: ScreenStartedView?
    var display = ""
    /// 画质：记着上次选的，下次打开、重连都接着用
    private(set) var quality = RemoteScreen.savedQuality
    var mode: PointerMode = .trackpad
    var stats: Stats?
    /// 粘住的修饰键（ControlLeft、AltLeft、MetaLeft、ShiftLeft）：下一次按键、点击带上它们，之后松开
    var modifiers: [String] = []
    var keyboardUp = false
    /// 已经出过画面
    var hasVideo = false
    /// 画面是看到一半断的（不是对方关的、也不是自己关的）：设备连回来后自动接着打开
    @ObservationIgnored private(set) var interrupted = false
    /// 工具栏展开着；刚打开时展开，过几秒自己收起
    var toolbarExpanded = true
    /// 仅观看：本机这边锁住，对方允许操作也不发任何点击、键盘、滚轮。只在这次远控里有效
    var viewOnly = false
    /// 画面上浮着左键、右键和滚轮条
    var showMouseButtons = false
    /// 游戏按键层：WASD 和几个常用键，能同时按住好几个
    var keyMapping = false
    /// 正在放对方电脑的声音
    var audioOn = false
    /// 点“旋转屏幕”锁到了横屏
    var forcedLandscape = false

    @ObservationIgnored let canvas = ScreenCanvas()
    @ObservationIgnored private var handle: ScreenView?
    @ObservationIgnored private var bridge: ScreenBridge?
    @ObservationIgnored private var audio: ScreenAudioPlayer?
    /// 浮动鼠标键按下时带上的粘住的修饰键，松开按钮时再松开它们
    @ObservationIgnored private var buttonMods: [ScreenMouseButton: [String]] = [:]
    @ObservationIgnored private let opener: (ScreenQuality, [ScreenCodec], ScreenListener) async throws -> ScreenView

    /// opener 每次打开都现取这台设备当前的连接：断线重连以后连接换了，拿旧的打不开
    init(endpointId: String, name: String, platform: String,
         opener: @escaping (ScreenQuality, [ScreenCodec], ScreenListener) async throws -> ScreenView) {
        self.endpointId = endpointId
        self.name = name
        self.platform = platform
        self.opener = opener
        canvas.screen = self
    }

    var isMac: Bool { platform.lowercased().contains("mac") || platform.lowercased() == "darwin" }
    var canControl: Bool { started?.control ?? false }
    /// 现在能不能往对方发键鼠：对方允许操作，并且本机没开“仅观看”
    var canInput: Bool { canControl && !viewOnly }
    /// 对方电脑能传声音
    var audioAvailable: Bool { started?.audio ?? false }

    /// waitDirect：断线后接着打开时用。刚连回来常常还走着中继，过几秒才换到直连，这时先等一等，不马上报错
    func open(waitDirect: Bool = false) {
        // 上一路没停干净的先停掉
        stopAudio()
        handle?.stop()
        handle = nil
        interrupted = false
        phase = .opening
        hasVideo = false
        stats = nil
        let bridge = ScreenBridge(owner: self, decoder: canvas.decoder)
        self.bridge = bridge
        canvas.decoder.onNeedKeyframe = { [weak self] in
            DispatchQueue.main.async { self?.handle?.requestKeyframe() }
        }
        var codecs: [ScreenCodec] = [.h264]
        if VTIsHardwareDecodeSupported(kCMVideoCodecType_HEVC) { codecs.insert(.h265, at: 0) }
        let quality = self.quality
        Task {
            do {
                let h = try await openStream(quality, codecs, bridge, waitDirect: waitDirect)
                // 等的时候已经关掉了，或者又重新打开了一次
                guard self.bridge === bridge, case .opening = phase else { h.stop(); return }
                handle = h
                let s = h.started()
                started = s
                display = s.display
                phase = .live
                UIApplication.shared.isIdleTimerDisabled = true
            } catch {
                guard self.bridge === bridge else { return }
                let text = errorText(error)
                phase = .closed(text.hasPrefix("relay:") ? t("现在这条连接走的是中继，远程画面只走直连。终端照常能用；直连接通后再打开画面") : text)
            }
        }
    }

    private func openStream(_ quality: ScreenQuality, _ codecs: [ScreenCodec], _ bridge: ScreenBridge,
                            waitDirect: Bool) async throws -> ScreenView {
        var retries = waitDirect ? 10 : 0
        while true {
            do {
                return try await opener(quality, codecs, bridge)
            } catch {
                guard retries > 0, self.bridge === bridge, errorText(error).hasPrefix("relay:") else { throw error }
                retries -= 1
                try await Task.sleep(for: .seconds(1))
                // 等的时候关掉了
                guard self.bridge === bridge else { throw error }
            }
        }
    }

    func stop() {
        stopAudio()
        handle?.stop()
        handle = nil
        bridge = nil
        if case .closed = phase {} else { phase = .closed(nil) }
        UIApplication.shared.isIdleTimerDisabled = false
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        restoreOrientation()
    }

    /// 设备的连接断了（可能比画面自己报的断开早）：停掉这一路，等连回来再打开
    func connectionLost() {
        if case .closed = phase { return }
        stopAudio()
        handle?.stop()
        handle = nil
        bridge = nil
        interrupted = true
        phase = .closed(t("连接已断开"))
        UIApplication.shared.isIdleTimerDisabled = false
    }

    /// 设备也断了，用户点了“重新打开”：连回来后接着打开
    func reopenWhenConnected() { interrupted = true }

    /// 没连回去：写上原因，留着按钮让用户自己再试
    func reconnectFailed(_ reason: String) {
        guard case .closed = phase else { return }
        phase = .closed(reason)
    }

    /// 回到前台：显示层和音频会话在后台会失效，清掉重来，要一个关键帧
    func resume() {
        canvas.decoder.reset()
        audio?.resume()
    }

    func switchDisplay(_ id: String) {
        handle?.switchDisplay(display: id)
    }

    func setQuality(_ q: ScreenQuality) {
        quality = q
        UserDefaults.standard.set(Self.qualityNames[q], forKey: Self.qualityKey)
        handle?.setQuality(quality: q)
    }

    private static let qualityKey = "screenQuality"
    private static let qualityNames: [ScreenQuality: String] = [.sharp: "sharp", .balanced: "balanced", .smooth: "smooth"]
    private static var savedQuality: ScreenQuality {
        let name = UserDefaults.standard.string(forKey: qualityKey)
        return qualityNames.first { $0.value == name }?.key ?? .balanced
    }

    /// 开、关“仅观看”。开的时候先把按着的键和鼠标都松开，不然对方那边会一直按着；手机键盘也收起来
    func setViewOnly(_ on: Bool) {
        if on {
            handle?.send(input: .releaseAll)
            modifiers = []
            buttonMods = [:]
            canvas.hideKeyboard()
        }
        viewOnly = on
    }

    /// 关掉按键映射、浮动鼠标键时：正按着的可能收不到松开，统一松一遍
    func releaseAll() {
        guard canControl else { return }
        handle?.send(input: .releaseAll)
        buttonMods = [:]
    }

    // MARK: 旋转屏幕

    /// 横着就转回竖屏（放开方向锁，之后手机怎么拿跟着怎么转），竖着就锁到横屏
    func toggleRotation() {
        canvas.hideKeyboard()
        if Orientation.isLandscape {
            forcedLandscape = false
            Orientation.set(lock: nil, rotateTo: .portrait)
        } else {
            forcedLandscape = true
            Orientation.set(lock: .landscape, rotateTo: .landscape)
        }
    }

    /// 离开远程画面：点过“旋转屏幕”的放开方向锁、转回竖屏，回到 App 平时的方向设置
    func restoreOrientation() {
        guard forcedLandscape || AppDelegate.orientationLock != nil else { return }
        forcedLandscape = false
        Orientation.set(lock: nil, rotateTo: .portrait)
    }

    // MARK: 声音

    func setAudio(_ on: Bool) {
        guard on else {
            stopAudio()
            return
        }
        guard !audioOn, let handle, audioAvailable else { return }
        let player = ScreenAudioPlayer()
        player.owner = self
        do {
            try player.start()
            try handle.startAudio(listener: player)
            audio = player
            audioOn = true
        } catch {
            player.stop()
            Core.shared.notify(errorText(error))
        }
    }

    private func stopAudio() {
        if audio != nil { handle?.stopAudio() }
        audio?.stop()
        audio = nil
        audioOn = false
    }

    // MARK: 输入

    func send(_ input: ScreenInput) {
        guard canInput else { return }
        handle?.send(input: input)
    }

    /// 点一下：带上粘住的修饰键，点完松开
    func click(_ button: ScreenMouseButton, at p: CGPoint) {
        guard canInput else { return }
        let mods = takeModifiers()
        for m in mods { send(.key(code: m, down: true)) }
        send(.move(x: p.x, y: p.y))
        send(.button(button: button, down: true, x: p.x, y: p.y))
        send(.button(button: button, down: false, x: p.x, y: p.y))
        for m in mods.reversed() { send(.key(code: m, down: false)) }
    }

    /// 拖动开始：修饰键按住到拖完
    @ObservationIgnored private var dragMods: [String] = []

    func dragBegan(at p: CGPoint) {
        guard canInput else { return }
        dragMods = takeModifiers()
        for m in dragMods { send(.key(code: m, down: true)) }
        send(.move(x: p.x, y: p.y))
        send(.button(button: .left, down: true, x: p.x, y: p.y))
    }

    func dragEnded(at p: CGPoint) {
        send(.button(button: .left, down: false, x: p.x, y: p.y))
        for m in dragMods.reversed() { send(.key(code: m, down: false)) }
        dragMods = []
    }

    func typeText(_ text: String) {
        guard canInput, !text.isEmpty else { return }
        handle?.typeText(text: text, modifiers: takeModifiers())
    }

    func tapKey(_ code: String) {
        guard canInput else { return }
        handle?.tapKey(code: code, modifiers: takeModifiers())
    }

    /// 组合键（快捷键、展开所有窗口、显示桌面）：修饰键是按对方系统定好的，不用粘住的那些
    func shortcut(_ mods: [String], _ code: String) {
        guard canInput else { return }
        handle?.tapKey(code: code, modifiers: mods)
    }

    /// 按键映射：按下、松开分开发，好几个键能同时按住（比如 W 加 Shift）
    func key(_ code: String, down: Bool) {
        send(.key(code: code, down: down))
    }

    /// 浮动鼠标键：按下、松开分开发，点在指针现在的位置。
    /// 按住左键时另一只手指在画面上滑（触控板模式挪指针），对方那边就是拖动、框选
    func mouseButton(_ button: ScreenMouseButton, down: Bool) {
        let p = canvas.pointer
        if down {
            guard canInput else { return }
            let mods = takeModifiers()
            buttonMods[button] = mods
            for m in mods { send(.key(code: m, down: true)) }
            send(.move(x: p.x, y: p.y))
            send(.button(button: button, down: true, x: p.x, y: p.y))
        } else {
            send(.button(button: button, down: false, x: p.x, y: p.y))
            for m in (buttonMods.removeValue(forKey: button) ?? []).reversed() { send(.key(code: m, down: false)) }
        }
    }

    /// 滚轮条：dy 是像素，正数往下滚，在指针的位置滚
    func wheel(dy: Double) {
        let p = canvas.pointer
        send(.wheel(dx: 0, dy: dy, x: p.x, y: p.y))
    }

    func toggleModifier(_ code: String) {
        if let i = modifiers.firstIndex(of: code) { modifiers.remove(at: i) } else { modifiers.append(code) }
    }

    private func takeModifiers() -> [String] {
        guard !modifiers.isEmpty else { return [] }
        let m = modifiers
        modifiers = []
        return m
    }

    // MARK: Rust 的回调（已经切到主线程）

    fileprivate func isCurrent(_ b: ScreenBridge) -> Bool { bridge === b }
    fileprivate func onCursor(x: Double, y: Double, visible: Bool) { canvas.remoteCursor(x: x, y: y, visible: visible) }
    fileprivate func onCursorShape(_ s: ScreenCursorShape) { canvas.setCursorShape(s) }
    fileprivate func onConfig(_ c: ScreenVideoConfig) { canvas.setVideoSize(CGSize(width: Int(c.width), height: Int(c.height))) }
    fileprivate func onFirstFrame() { hasVideo = true }
    fileprivate func onPaused(relay: Bool) { if case .live = phase { phase = .paused(relay: relay) } }
    fileprivate func onResumed() { if case .paused = phase { phase = .live } }
    fileprivate func onSwitched(_ d: String) { display = d }
    fileprivate func onStats(bitrate: UInt32, fps: UInt32, webrtc: Bool) { stats = Stats(bitrate: bitrate, fps: fps, webrtc: webrtc) }
    fileprivate func onAudioClosed(_ reason: String?, from player: ScreenAudioPlayer) {
        // 关了又开过：旧的那路的回调不管
        guard audio === player else { return }
        player.stop()
        audio = nil
        audioOn = false
        if let reason { Core.shared.notify(t("声音断了：{{reason}}", ["reason": tr(reason)])) }
    }

    fileprivate func onClosed(_ reason: String?) {
        handle = nil
        // 对方关了画面：声音跟着停
        audio?.stop()
        audio = nil
        audioOn = false
        if case .closed = phase { return }
        interrupted = reason != nil
        phase = .closed(reason.map(tr))
        UIApplication.shared.isIdleTimerDisabled = false
    }
}

/// Rust 那边的回调：画面直接交给解码器（在它自己的队列上），其他的切回主线程
private final class ScreenBridge: ScreenListener, @unchecked Sendable {
    weak var owner: RemoteScreen?
    let decoder: VideoDecoder
    private var sawFrame = false

    init(owner: RemoteScreen, decoder: VideoDecoder) {
        self.owner = owner
        self.decoder = decoder
    }

    private func main(_ f: @escaping @MainActor (RemoteScreen) -> Void) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                // 重新打开以后，旧的那一路晚到的回调不认
                if let o = self.owner, o.isCurrent(self) { f(o) }
            }
        }
    }

    func onConfig(config: ScreenVideoConfig) {
        decoder.configure(config)
        main { $0.onConfig(config) }
    }

    func onFrame(key: Bool, data: Data) {
        decoder.decode(key: key, data: data)
        if !sawFrame {
            sawFrame = true
            main { $0.onFirstFrame() }
        }
    }

    func onCursor(x: Double, y: Double, visible: Bool) { main { $0.onCursor(x: x, y: y, visible: visible) } }
    func onCursorShape(shape: ScreenCursorShape) { main { $0.onCursorShape(shape) } }
    func onPaused(relay: Bool) { main { $0.onPaused(relay: relay) } }
    func onResumed() { main { $0.onResumed() } }
    func onSwitched(display: String) { main { $0.onSwitched(display) } }
    func onStats(bitrate: UInt32, fps: UInt32, webrtc: Bool) { main { $0.onStats(bitrate: bitrate, fps: fps, webrtc: webrtc) } }
    func onClosed(reason: String?) { main { $0.onClosed(reason) } }
}

// MARK: - 声音

/// 对方电脑的声音：Rust 大约每 20 ms 从它自己的线程送来一段 48 kHz、立体声、左右交错的 f32，
/// 拆成左右两个声道交给 AVAudioPlayerNode 排队放。
/// 网络一卡一松，排着的声音会越攒越多、越听越晚：积压超过 300 ms 就把排着的全丢掉，从最新的接着放
final class ScreenAudioPlayer: ScreenAudioListener, @unchecked Sendable {
    /// 和 Rust 那边的 SCREEN_AUDIO_SAMPLE_RATE、SCREEN_AUDIO_CHANNELS 一致（常量没导出到 Swift）
    static let sampleRate: Double = 48_000
    static let channels: AVAudioChannelCount = 2
    private static let maxBacklog = Int(sampleRate * 0.3)

    weak var owner: RemoteScreen?
    private let engine = AVAudioEngine()
    private let node = AVAudioPlayerNode()
    /// 标准格式就是 f32、非交错（每个声道一块），和收到的交错数据要转一下
    private let format = AVAudioFormat(standardFormatWithSampleRate: ScreenAudioPlayer.sampleRate,
                                               channels: ScreenAudioPlayer.channels)!
    private let lock = NSLock()
    /// 已经排上、还没放完的帧数
    private var queued = 0
    /// 每丢一次积压加一：丢掉的那些缓冲的“放完了”回调不再减 queued
    private var generation = 0
    private var stopped = false
    private var configObserver: NSObjectProtocol?

    func start() throws {
        let session = AVAudioSession.sharedInstance()
        try session.setCategory(.playback, mode: .default, options: [.mixWithOthers])
        try session.setActive(true)
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        try engine.start()
        node.play()
        // 插拔耳机、接蓝牙时引擎会自己停下，要重新开
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: nil) { [weak self] _ in
            self?.restart()
        }
    }

    func stop() {
        lock.lock()
        stopped = true
        generation += 1
        queued = 0
        lock.unlock()
        if let configObserver { NotificationCenter.default.removeObserver(configObserver) }
        configObserver = nil
        node.stop()
        engine.stop()
    }

    func resume() {
        lock.lock()
        let done = stopped
        lock.unlock()
        guard !done else { return }
        let session = AVAudioSession.sharedInstance()
        try? session.setActive(true)
        if !engine.isRunning {
            restart()
        }
    }

    private func restart() {
        lock.lock()
        let done = stopped
        generation += 1
        queued = 0
        lock.unlock()
        guard !done else { return }
        try? engine.start()
        node.play()
    }

    func onPcm(pcm: [Float]) {
        let channels = Int(Self.channels)
        let frames = pcm.count / channels
        guard frames > 0,
              let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let data = buffer.floatChannelData else { return }
        buffer.frameLength = AVAudioFrameCount(frames)
        let left = data[0], right = data[1]
        pcm.withUnsafeBufferPointer { p in
            for i in 0..<frames {
                left[i] = p[i * channels]
                right[i] = p[i * channels + 1]
            }
        }

        lock.lock()
        if stopped {
            lock.unlock()
            return
        }
        let flush = queued + frames > Self.maxBacklog
        if flush {
            generation += 1
            queued = 0
        }
        lock.unlock()
        if flush {
            // stop 会清掉排着的所有缓冲（它们的回调这时也会被调，按 generation 不算数）
            node.stop()
            node.play()
        }

        lock.lock()
        queued += frames
        let gen = generation
        lock.unlock()
        node.scheduleBuffer(buffer, completionCallbackType: .dataPlayedBack) { [weak self] _ in
            guard let self else { return }
            self.lock.lock()
            if self.generation == gen { self.queued = max(0, self.queued - frames) }
            self.lock.unlock()
        }
    }

    func onAudioClosed(reason: String?) {
        DispatchQueue.main.async {
            MainActor.assumeIsolated {
                self.owner?.onAudioClosed(reason, from: self)
            }
        }
    }
}

// MARK: - 解码显示

/// 显示层：系统硬件解码，解出来直接上屏，不经过我们的代码
final class VideoLayerView: UIView {
    override class var layerClass: AnyClass { AVSampleBufferDisplayLayer.self }
    var videoLayer: AVSampleBufferDisplayLayer { layer as! AVSampleBufferDisplayLayer }
}

/// 把 AVCC 帧包成 CMSampleBuffer 交给显示层。都在自己的串行队列上做，不占界面线程
final class VideoDecoder: @unchecked Sendable {
    let view = VideoLayerView()
    private let queue = DispatchQueue(label: "p2pcli.screen.decode", qos: .userInteractive)
    private var format: CMVideoFormatDescription?
    /// 下一帧要从关键帧开始
    private var needKey = true
    private let renderer: AVSampleBufferVideoRenderer
    /// 解码出错时要一个关键帧（主线程以外调）
    var onNeedKeyframe: (() -> Void)?

    init() {
        view.videoLayer.videoGravity = .resize
        view.backgroundColor = .black
        renderer = view.videoLayer.sampleBufferRenderer
    }

    func configure(_ c: ScreenVideoConfig) {
        queue.async { [self] in
            let atom = c.codec == .h265 ? "hvcC" : "avcC"
            let ext: [CFString: Any] = [
                kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: [atom: c.description as CFData],
            ]
            var fd: CMVideoFormatDescription?
            let status = CMVideoFormatDescriptionCreate(
                allocator: kCFAllocatorDefault,
                codecType: c.codec == .h265 ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264,
                width: Int32(c.width), height: Int32(c.height),
                extensions: ext as CFDictionary, formatDescriptionOut: &fd)
            guard status == noErr, let fd else { return }
            format = fd
            needKey = true
        }
    }

    func decode(key: Bool, data: Data) {
        queue.async { [self] in
            guard let format else { return }
            if needKey && !key { return }
            if renderer.status == .failed || renderer.requiresFlushToResumeDecoding {
                renderer.flush()
                needKey = true
                onNeedKeyframe?()
                if !key { return }
            }
            guard let sample = Self.sample(data, format: format, key: key) else { return }
            renderer.enqueue(sample)
            needKey = false
        }
    }

    /// 切回前台、显示层失效以后：清掉重来
    func reset() {
        queue.async { [self] in
            renderer.flush()
            needKey = true
        }
        onNeedKeyframe?()
    }

    private static func sample(_ data: Data, format: CMVideoFormatDescription, key: Bool) -> CMSampleBuffer? {
        let len = data.count
        var block: CMBlockBuffer?
        guard CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault, memoryBlock: nil, blockLength: len, blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil, offsetToData: 0, dataLength: len, flags: kCMBlockBufferAssureMemoryNowFlag,
            blockBufferOut: &block) == noErr, let block else { return nil }
        let copied = data.withUnsafeBytes { raw -> OSStatus in
            guard let base = raw.baseAddress else { return -1 }
            return CMBlockBufferReplaceDataBytes(with: base, blockBuffer: block, offsetIntoDestination: 0, dataLength: len)
        }
        guard copied == noErr else { return nil }
        var sample: CMSampleBuffer?
        var size = len
        guard CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault, dataBuffer: block, formatDescription: format, sampleCount: 1,
            sampleTimingEntryCount: 0, sampleTimingArray: nil, sampleSizeEntryCount: 1, sampleSizeArray: &size,
            sampleBufferOut: &sample) == noErr, let sample else { return nil }
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: true), CFArrayGetCount(attachments) > 0 {
            let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            // 一收到就显示，不按时间戳排
            CFDictionarySetValue(dict, Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                                 Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
            if !key {
                CFDictionarySetValue(dict, Unmanaged.passUnretained(kCMSampleAttachmentKey_NotSync).toOpaque(),
                                     Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
            }
        }
        return sample
    }
}

// MARK: - 画面和手势

/// 画面、指针和手势。坐标都换成相对对方屏幕的 0~1 再发
final class ScreenCanvas: UIView, UIGestureRecognizerDelegate {
    weak var screen: RemoteScreen?
    let decoder = VideoDecoder()
    private let cursorView = UIImageView()
    let keyCatcher = KeyCatcher()

    /// 画面的像素尺寸（解码配置里的）
    private var videoSize = CGSize(width: 16, height: 10)
    /// 放大倍数和平移（相对居中摆放）
    private var zoom: CGFloat = 1
    private var pan = CGPoint.zero
    /// 键盘连同按键条的上沿（自己的坐标），它下面的画面被挡住了；键盘没弹出来是空
    private var coveredTop: CGFloat?
    /// 没被键盘挡住的高度
    private var visibleHeight: CGFloat { max(1, min(bounds.height, coveredTop ?? bounds.height)) }
    /// 指针在对方屏幕上的位置（0~1）
    private var cursor = CGPoint(x: 0.5, y: 0.5)
    private var cursorVisible = true
    private var cursorShape: ScreenCursorShape?
    /// 最近一次本机挪指针的时间：这之后一小会儿不信对方报回来的位置，免得指针往回跳
    private var lastLocalMove = Date.distantPast

    private lazy var oneFingerPan = UIPanGestureRecognizer(target: self, action: #selector(onOneFingerPan(_:)))
    private lazy var twoFingerPan = UIPanGestureRecognizer(target: self, action: #selector(onTwoFingerPan(_:)))
    private lazy var pinch = UIPinchGestureRecognizer(target: self, action: #selector(onPinch(_:)))
    private lazy var tap = UITapGestureRecognizer(target: self, action: #selector(onTap(_:)))
    private lazy var twoFingerTap = UITapGestureRecognizer(target: self, action: #selector(onTwoFingerTap(_:)))
    private lazy var longPress = UILongPressGestureRecognizer(target: self, action: #selector(onLongPress(_:)))

    init() {
        super.init(frame: .zero)
        backgroundColor = .black
        clipsToBounds = true
        isMultipleTouchEnabled = true
        addSubview(decoder.view)
        cursorView.isHidden = true
        cursorView.isUserInteractionEnabled = false
        addSubview(cursorView)
        keyCatcher.canvas = self
        addSubview(keyCatcher)

        oneFingerPan.maximumNumberOfTouches = 1
        twoFingerPan.minimumNumberOfTouches = 2
        twoFingerPan.maximumNumberOfTouches = 2
        twoFingerTap.numberOfTouchesRequired = 2
        longPress.minimumPressDuration = 0.35
        for g in [oneFingerPan, twoFingerPan, pinch, tap, twoFingerTap, longPress] as [UIGestureRecognizer] {
            g.delegate = self
            addGestureRecognizer(g)
        }
        tap.require(toFail: twoFingerTap)
    }

    required init?(coder: NSCoder) { fatalError() }

    private var mode: PointerMode { screen?.mode ?? .trackpad }

    /// 指针现在在对方屏幕上的位置（0~1）。触控板模式是指针所在处；直接点模式是上一次点的地方，没点过是画面中心
    var pointer: CGPoint { cursor }

    // MARK: 摆放

    /// 画面按比例放进来，再按放大倍数和平移挪。弹出键盘时大小不变，只在没挡住的那一块里摆
    private var contentRect: CGRect {
        let b = bounds.size
        guard b.width > 0, b.height > 0, videoSize.width > 0, videoSize.height > 0 else { return .zero }
        let s = min(b.width / videoSize.width, b.height / videoSize.height) * zoom
        let w = videoSize.width * s, h = videoSize.height * s
        func axis(_ size: CGFloat, _ bound: CGFloat, _ offset: CGFloat) -> CGFloat {
            if size <= bound { return (bound - size) / 2 }
            return min(0, max(bound - size, (bound - size) / 2 + offset))
        }
        return CGRect(x: axis(w, b.width, pan.x), y: axis(h, visibleHeight, pan.y), width: w, height: h)
    }

    /// 上次摆放时的大小：转屏、横屏全屏后大小变了，平移量要重新收一下
    private var laidOutSize = CGSize.zero

    override func layoutSubviews() {
        super.layoutSubviews()
        if bounds.size != laidOutSize {
            laidOutSize = bounds.size
            clampPan()
        }
        layoutContent()
    }

    private func layoutContent() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        decoder.view.frame = contentRect
        layoutCursor()
        CATransaction.commit()
    }

    /// 平移量收在画面能盖住的范围里（缩小到比屏幕小时居中）
    private func clampPan() {
        let r = contentRect
        let b = bounds.size
        pan.x = r.width <= b.width ? 0 : r.minX - (b.width - r.width) / 2
        pan.y = r.height <= visibleHeight ? 0 : r.minY - (visibleHeight - r.height) / 2
    }

    /// 键盘弹出、收起、换高度：画面跟着往上抬、往下放（和微信的输入框一样）。
    /// 露出来的地方放不下整个画面时，保证指针（一般就是要打字的地方）看得见；挪指针时画面接着跟。
    /// windowY 是键盘连同按键条的上沿，窗口坐标；收起了传空
    func setKeyboardTop(_ windowY: CGFloat?) {
        let top = windowY.map { convert(CGPoint(x: 0, y: $0), from: nil).y }
        guard top != coveredTop else { return }
        let before = contentRect
        let oldHeight = visibleHeight
        coveredTop = top
        let y = before.minY - (oldHeight - visibleHeight)
        pan.y = y - (visibleHeight - before.height) / 2
        clampPan()
        if top != nil { revealCursor() }
        UIView.animate(withDuration: 0.25, delay: 0, options: [.curveEaseOut, .beginFromCurrentState, .allowUserInteraction]) {
            self.decoder.view.frame = self.contentRect
            self.layoutCursor()
        }
    }

    func setVideoSize(_ size: CGSize) {
        videoSize = size
        clampPan()
        layoutContent()
    }

    private func normalized(_ p: CGPoint) -> CGPoint {
        let r = contentRect
        guard r.width > 0, r.height > 0 else { return CGPoint(x: 0.5, y: 0.5) }
        return CGPoint(x: min(1, max(0, (p.x - r.minX) / r.width)), y: min(1, max(0, (p.y - r.minY) / r.height)))
    }

    private func viewPoint(_ n: CGPoint) -> CGPoint {
        let r = contentRect
        return CGPoint(x: r.minX + n.x * r.width, y: r.minY + n.y * r.height)
    }

    // MARK: 指针

    func setCursorShape(_ s: ScreenCursorShape) {
        cursorShape = s
        let w = Int(s.width), h = Int(s.height)
        guard w > 0, h > 0, s.rgba.count >= w * h * 4,
              let provider = CGDataProvider(data: s.rgba as CFData),
              let image = CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: w * 4,
                                  space: CGColorSpaceCreateDeviceRGB(),
                                  bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
                                  provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
        else { return }
        cursorView.image = UIImage(cgImage: image)
        layoutCursor()
    }

    func remoteCursor(x: Double, y: Double, visible: Bool) {
        cursorVisible = visible
        if Date().timeIntervalSince(lastLocalMove) > 0.4 {
            cursor = CGPoint(x: x, y: y)
        }
        layoutCursor()
    }

    /// 指针图案按对方屏幕上的大小缩放，太小了手机上看不清，至少 20 点高
    private func layoutCursor() {
        guard let s = cursorShape, cursorView.image != nil else {
            cursorView.isHidden = true
            return
        }
        cursorView.isHidden = !cursorVisible
        let r = contentRect
        let screenWidth = CGFloat(screen?.started?.displays.first { $0.id == screen?.display }?.width ?? UInt32(videoSize.width))
        var scale = screenWidth > 0 ? r.width / screenWidth : 1
        scale = max(scale, 20 / max(1, CGFloat(s.height)))
        let size = CGSize(width: CGFloat(s.width) * scale, height: CGFloat(s.height) * scale)
        let p = viewPoint(cursor)
        cursorView.frame = CGRect(x: p.x - CGFloat(s.hotX) * scale, y: p.y - CGFloat(s.hotY) * scale, width: size.width, height: size.height)
    }

    /// 本机挪了指针：画上、发过去；放大时画面跟着指针走
    private func moveCursor(to n: CGPoint) {
        cursor = CGPoint(x: min(1, max(0, n.x)), y: min(1, max(0, n.y)))
        lastLocalMove = Date()
        screen?.send(.move(x: cursor.x, y: cursor.y))
        if zoom > 1.01 || contentRect.height > visibleHeight + 1 { follow() }
        layoutCursor()
    }

    /// 放大（或键盘挡住一截）时指针靠近边上，画面往那边挪
    private func follow() {
        if revealCursor() { layoutContent() }
    }

    /// 平移到指针看得见的地方；本来就看得见返回假
    @discardableResult
    private func revealCursor() -> Bool {
        let p = viewPoint(cursor)
        let margin: CGFloat = 60
        // 横屏弹着键盘时露出来的只有一小条，上下的边距跟着收窄
        let marginY = min(margin, visibleHeight / 3)
        var dx: CGFloat = 0, dy: CGFloat = 0
        if p.x < margin { dx = margin - p.x } else if p.x > bounds.width - margin { dx = bounds.width - margin - p.x }
        if p.y < marginY { dy = marginY - p.y } else if p.y > visibleHeight - marginY { dy = visibleHeight - marginY - p.y }
        guard dx != 0 || dy != 0 else { return false }
        pan.x += dx
        pan.y += dy
        clampPan()
        return true
    }

    // MARK: 手势

    /// 手指一碰画面，展开着的工具栏就收起来
    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        super.touchesBegan(touches, with: event)
        if let screen, screen.toolbarExpanded, screen.phase == .live {
            withAnimation(.spring(duration: 0.35, bounce: 0.2)) { screen.toolbarExpanded = false }
        }
    }

    func gestureRecognizer(_ g: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        // 两指的捏合和拖动一起认，开始后按先动的那个决定是缩放还是滚动
        let pair: Set<UIGestureRecognizer> = [pinch, twoFingerPan]
        return pair.contains(g) && pair.contains(other)
    }

    @objc private func onTap(_ g: UITapGestureRecognizer) {
        guard let screen else { return }
        if mode == .touch {
            let n = normalized(g.location(in: self))
            cursor = n
            lastLocalMove = Date()
            layoutCursor()
            screen.click(.left, at: n)
        } else {
            screen.click(.left, at: cursor)
        }
    }

    @objc private func onTwoFingerTap(_ g: UITapGestureRecognizer) {
        let n = mode == .touch ? normalized(g.location(in: self)) : cursor
        screen?.click(.right, at: n)
    }

    /// 触控板：手指挪多少，指针挪多少（快的时候多挪一点）。直接点：按住拖动
    private var dragging = false

    @objc private func onOneFingerPan(_ g: UIPanGestureRecognizer) {
        if mode == .touch {
            let n = normalized(g.location(in: self))
            switch g.state {
            case .began:
                // 手指挪过一小段才认出是拖动：从按下的地方开始拖
                let p = g.location(in: self), t = g.translation(in: self)
                let start = normalized(CGPoint(x: p.x - t.x, y: p.y - t.y))
                dragging = true
                cursor = start
                screen?.dragBegan(at: start)
                moveCursor(to: n)
            case .changed:
                moveCursor(to: n)
            default:
                if dragging { screen?.dragEnded(at: n) }
                dragging = false
            }
            return
        }
        guard g.state == .changed else { return }
        let d = g.translation(in: self)
        g.setTranslation(.zero, in: self)
        let v = g.velocity(in: self)
        let speed = hypot(v.x, v.y)
        let accel = 1 + min(1.5, speed / 1200)
        let r = contentRect
        guard r.width > 0 else { return }
        // 按没放大时的画面算，放大以后挪得慢一点、更细
        let base = r.width / zoom
        let k = accel * 1.4 / base / max(1, zoom * 0.7)
        moveCursor(to: CGPoint(x: cursor.x + d.x * k, y: cursor.y + d.y * k * (r.width / r.height)))
    }

    /// 长按：触控板模式下按住开始拖（再挪手指拖动），直接点模式下是右键
    private var pressAnchor = CGPoint.zero

    @objc private func onLongPress(_ g: UILongPressGestureRecognizer) {
        let p = g.location(in: self)
        if mode == .touch {
            if g.state == .began {
                let n = normalized(p)
                cursor = n
                layoutCursor()
                UIImpactFeedbackGenerator(style: .medium).impactOccurred()
                screen?.click(.right, at: n)
            }
            return
        }
        switch g.state {
        case .began:
            pressAnchor = p
            dragging = true
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
            screen?.dragBegan(at: cursor)
        case .changed:
            let r = contentRect
            guard r.width > 0 else { return }
            let k = 1.4 / (r.width / zoom) / max(1, zoom * 0.7)
            let d = CGPoint(x: p.x - pressAnchor.x, y: p.y - pressAnchor.y)
            pressAnchor = p
            moveCursor(to: CGPoint(x: cursor.x + d.x * k, y: cursor.y + d.y * k * (r.width / r.height)))
        default:
            if dragging { screen?.dragEnded(at: cursor) }
            dragging = false
        }
    }

    /// 两指：先判断这一下是缩放还是滚动
    private enum TwoFinger { case undecided, zoom, scroll }
    private var twoFinger = TwoFinger.undecided
    private var pinchStartZoom: CGFloat = 1
    private var scrollAnchor = CGPoint.zero
    private var scrollRest = CGPoint.zero

    @objc private func onPinch(_ g: UIPinchGestureRecognizer) {
        switch g.state {
        case .began:
            pinchStartZoom = zoom
        case .changed:
            if twoFinger == .undecided && abs(g.scale - 1) > 0.08 { twoFinger = .zoom }
            guard twoFinger == .zoom else { return }
            // 以两指中间为中心缩放
            let c = g.location(in: self)
            let before = contentRect
            let anchor = CGPoint(x: (c.x - before.minX) / max(1, before.width), y: (c.y - before.minY) / max(1, before.height))
            zoom = min(5, max(1, pinchStartZoom * g.scale))
            pan = .zero
            let r = contentRect
            pan = CGPoint(x: c.x - anchor.x * r.width - r.minX, y: c.y - anchor.y * r.height - r.minY)
            clampPan()
            layoutContent()
        default:
            endTwoFinger(g)
        }
    }

    @objc private func onTwoFingerPan(_ g: UIPanGestureRecognizer) {
        switch g.state {
        case .began:
            scrollAnchor = .zero
            scrollRest = .zero
        case .changed:
            let t = g.translation(in: self)
            if twoFinger == .undecided && hypot(t.x, t.y) > 12 { twoFinger = .scroll }
            if twoFinger == .zoom {
                // 缩放时两指一起挪就是平移画面
                pan.x += t.x - scrollAnchor.x
                pan.y += t.y - scrollAnchor.y
                scrollAnchor = t
                clampPan()
                layoutContent()
                return
            }
            guard twoFinger == .scroll else { return }
            let d = CGPoint(x: t.x - scrollAnchor.x, y: t.y - scrollAnchor.y)
            scrollAnchor = t
            // 自然滚动：手指往上推，内容往下滚
            let k: CGFloat = 2.5
            let at = mode == .touch ? normalized(g.location(in: self)) : cursor
            screen?.send(.wheel(dx: Double(-d.x * k), dy: Double(-d.y * k), x: at.x, y: at.y))
        default:
            endTwoFinger(g)
        }
    }

    private func endTwoFinger(_ g: UIGestureRecognizer) {
        if pinch.state != .changed && pinch.state != .began && twoFingerPan.state != .changed && twoFingerPan.state != .began {
            twoFinger = .undecided
        }
    }

    // MARK: 键盘

    /// 只有主动点了工具栏里的“键盘”且输入框确实拿着焦点时，才算远控键盘已弹起
    var isKeyboardActive: Bool { keyCatcher.wantsKeyboard && keyCatcher.isFirstResponder }

    func showKeyboard() {
        keyCatcher.wantsKeyboard = true
        if !keyCatcher.isFirstResponder { keyCatcher.reset() }
        if !keyCatcher.becomeFirstResponder() {
            keyCatcher.wantsKeyboard = false
        }
    }

    func hideKeyboard() {
        keyCatcher.wantsKeyboard = false
        keyCatcher.resignFirstResponder()
        screen?.keyboardUp = false
    }
}

/// 藏起来的输入框：系统键盘（包括中文输入法、语音听写）打的字从这里拿。
/// 输入过程中绝不清空 text（iOS 听写和第三方键盘的语音输入遇到程序改写 text 会立刻中止），
/// 而是保留框里的文字、和上次已发给被控端的 synced 做增量对比，只发差异（退格 + 新字），收起键盘时再清空
final class KeyCatcher: UITextField, UITextFieldDelegate {
    weak var canvas: ScreenCanvas?
    /// 只有用户主动点开“键盘”才允许成为第一响应者，避免转屏或关闭面板时被系统焦点拉起
    var wantsKeyboard = false
    /// 已经同步发给被控端的文字；和框里当前已确认的文字做差，算出退格和新增
    private var synced = ""
    /// 正在清空本地缓冲区，忽略回调免得当成用户删除
    private var resetting = false

    override var canBecomeFirstResponder: Bool {
        wantsKeyboard && super.canBecomeFirstResponder
    }

    override init(frame: CGRect) {
        super.init(frame: CGRect(x: -1000, y: -1000, width: 10, height: 10))
        autocorrectionType = .no
        autocapitalizationType = .none
        spellCheckingType = .no
        smartQuotesType = .no
        smartDashesType = .no
        smartInsertDeleteType = .no
        keyboardAppearance = .dark
        returnKeyType = .default
        alpha = 0.01
        delegate = self
        addTarget(self, action: #selector(changed), for: .editingChanged)
    }

    convenience init() { self.init(frame: .zero) }
    required init?(coder: NSCoder) { fatalError() }

    /// 清空本地缓冲区：只在键盘收起或重新打开前调，不在打字、语音听写过程中调
    func reset() {
        resetting = true
        synced = ""
        text = ""
        resetting = false
    }

    @objc private func changed() { sync() }

    func textFieldDidChangeSelection(_ textField: UITextField) {
        sync()
    }

    func textFieldDidEndEditing(_ textField: UITextField) {
        wantsKeyboard = false
        sync()
        reset()
        MainActor.assumeIsolated { canvas?.screen?.keyboardUp = false }
    }

    /// 把框里已确认的文字同步给被控端：算出和 synced 的最长公共前缀，先补退格再发新字
    private func sync() {
        guard !resetting else { return }
        let target: String
        if let marked = markedTextRange, !marked.isEmpty {
            // 拼音组字或语音候选中：只看 marked 之前已经确定的部分
            let before = textRange(from: beginningOfDocument, to: marked.start).flatMap { text(in: $0) } ?? ""
            let clean = before.replacingOccurrences(of: "\u{FFFC}", with: "")
            // 还在末尾拼字、或输入法把刚发出的末尾回标成候选时先按兵不动，免得被控端闪退格
            if synced.hasPrefix(clean) { return }
            target = clean
        } else {
            target = (text ?? "").replacingOccurrences(of: "\u{FFFC}", with: "")
        }
        guard target != synced else { return }
        let oldChars = Array(synced)
        let newChars = Array(target)
        var common = 0
        while common < oldChars.count && common < newChars.count && oldChars[common] == newChars[common] {
            common += 1
        }
        let deletes = oldChars.count - common
        let added = common < newChars.count ? String(newChars[common...]) : ""
        synced = target
        MainActor.assumeIsolated {
            guard let screen = canvas?.screen else { return }
            if deletes > 0 {
                // 纯删除带上粘住的修饰键（比如 ⌘+退格）；语音纠错替换不消耗修饰键
                for _ in 0..<deletes {
                    if added.isEmpty { screen.tapKey("Backspace") } else { screen.shortcut([], "Backspace") }
                }
            }
            if !added.isEmpty {
                screen.typeText(added)
            }
        }
    }

    /// 框里空着（或光标在最开头、删不动框里的字）时按删除：发退格给被控端
    override func deleteBackward() {
        let atStart: Bool = {
            if (text ?? "").isEmpty { return true }
            guard let sel = selectedTextRange, sel.isEmpty else { return false }
            return compare(sel.start, to: beginningOfDocument) == .orderedSame
        }()
        if markedTextRange == nil && atStart {
            MainActor.assumeIsolated { canvas?.screen?.tapKey("Backspace") }
        }
        super.deleteBackward()
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        MainActor.assumeIsolated { canvas?.screen?.tapKey("Enter") }
        return false
    }
}
