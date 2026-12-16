import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// 终端多功能输入栏（参考微信 / iOS 26 液态玻璃变形输入栏）：
/// - 空输入时：左侧是胶囊形液态玻璃输入框（跑 AI 时右侧内嵌模型/思考/权限胶囊），右边独立一颗液态玻璃“+”圆钮（上传照片/文件）
/// - 输入文字后：右侧“+”圆钮通过 GlassEffectContainer 液态玻璃形变收起，输入框平滑向右展开，
///   右侧内嵌紧凑的“+”/设置图标与同心圆角的醒目“发送”胶囊；清空或发送后平滑形变回空态
/// - 相册和文件选择器挂在稳定外层容器上，输入内容切换空/非空时不会打断正在进行的挑选
struct TerminalComposer: View {
    static let height: CGFloat = 42

    @Environment(Core.self) private var core
    let term: RemoteTerminal
    let agent: AgentView?
    @Binding var draft: String
    var focused: FocusState<Bool>.Binding
    let onSend: () -> Void

    @Namespace private var glassNS
    @State private var pickingPhotos = false
    @State private var pickingFiles = false
    @State private var photos: [PhotosPickerItem] = []

    var body: some View {
        let controls = agent?.controls ?? []
        let hasText = !draft.isEmpty
        let busy = core.uploading[term.key] != nil
        let uploadDisabled = busy || core.conns[term.endpointId] == nil

        GlassGroup(spacing: 8) {
            HStack(alignment: .bottom, spacing: 8) {
                HStack(alignment: .bottom, spacing: 4) {
                    TextField(agent.map { t("发给 {{name}}", ["name": $0.name]) } ?? t("输入命令，发送后自动回车"),
                              text: $draft, axis: .vertical)
                        .lineLimit(1...5)
                        .focused(focused)
                        .submitLabel(.send)
                        .onSubmit(onSend)
                        .padding(.leading, 14)
                        .padding(.trailing, (hasText || !controls.isEmpty) ? 2 : 14)
                        .padding(.vertical, 10)
                        .frame(maxWidth: .infinity, alignment: .leading)

                    if hasText || !controls.isEmpty {
                        HStack(spacing: 4) {
                            if hasText {
                                uploadMenu(busy: busy, disabled: uploadDisabled) {
                                    Group {
                                        if busy { ProgressView().controlSize(.mini) } else { Icon("plus", size: 17) }
                                    }
                                    .foregroundStyle(Hero.muted)
                                    .frame(width: 32, height: 32)
                                    .contentShape(Circle())
                                }
                                .transition(.scale(scale: 0.7).combined(with: .opacity))
                            }
                            if !controls.isEmpty {
                                AgentSettingsButton(term: term, controls: controls, compact: hasText)
                            }
                            if hasText {
                                Button(action: onSend) {
                                    Text(t("发送"))
                                        .font(.system(size: 14, weight: .semibold))
                                        .foregroundStyle(.white)
                                        .padding(.horizontal, 14)
                                        .frame(height: 32)
                                        .background(Hero.accent, in: Capsule())
                                        .contentShape(Capsule())
                                }
                                .buttonStyle(.plain)
                                .accessibilityLabel(t("发送"))
                                .transition(.scale(scale: 0.75).combined(with: .opacity))
                            }
                        }
                        // 外胶囊高 42（圆角 21），内按钮高 32（圆角 16），四周留 5 正好同心圆弧
                        .padding(.trailing, 5)
                        .padding(.bottom, 5)
                    }
                }
                .frame(minHeight: Self.height)
                .heroGlass(cornerRadius: Self.height / 2)
                .composerGlassID("field", in: glassNS)

                if !hasText {
                    uploadMenu(busy: busy, disabled: uploadDisabled) {
                        Group {
                            if busy { ProgressView().controlSize(.small) } else { Icon("plus", size: 18) }
                        }
                        .foregroundStyle(Hero.foreground)
                        .frame(width: Self.height, height: Self.height)
                        .heroCapsuleGlass(interactive: true)
                        .contentShape(Circle())
                    }
                    .composerGlassID("plus", in: glassNS)
                    .transition(.scale(scale: 0.6).combined(with: .opacity))
                }
            }
        }
        .animation(.spring(response: 0.34, dampingFraction: 0.84), value: hasText)
        .padding(.horizontal, 8)
        .padding(.vertical, 8)
        // 兼容编码：相册里的 HEIC 导出成 JPEG，对方电脑上的 AI 才认得
        .photosPicker(isPresented: $pickingPhotos, selection: $photos, maxSelectionCount: 20,
                      matching: .any(of: [.images, .videos]), preferredItemEncoding: .compatible)
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            core.uploadToComposer(term, photos: items)
            photos = []
        }
        .fileImporter(isPresented: $pickingFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            switch result {
            case .success(let urls): core.uploadToComposer(term, files: urls)
            case .failure(let error): core.notify(t("上传失败：{{error}}", ["error": errorText(error)]))
            }
        }
    }

    private func uploadMenu<Label: View>(busy: Bool, disabled: Bool, @ViewBuilder label: () -> Label) -> some View {
        Menu {
            Button { pickingPhotos = true } label: { lucideLabel(t("照片"), "image") }
            Button { pickingFiles = true } label: { lucideLabel(t("文件"), "folder") }
        } label: {
            label()
        }
        .menuOrder(.fixed)
        .buttonStyle(.plain)
        .disabled(disabled)
        .accessibilityLabel(busy ? t("正在上传…") : t("上传文件"))
    }
}

private extension View {
    @ViewBuilder
    func composerGlassID(_ id: String, in namespace: Namespace.ID) -> some View {
        if #available(iOS 26.0, *) {
            self
                .glassEffectID(id, in: namespace)
                .glassEffectTransition(.matchedGeometry)
        } else {
            self
        }
    }
}

/// 输入框里右下角的小按钮：模型、思考强度、权限合成一个，
/// 空输入时显示滑杆图标加当前模型；输入文字时收成紧凑图标给输入框腾出空间。
/// 点开一个菜单，每项一节：有选项的直接勾选切换；没选项的打开 AI 自己的选择框；现在切不了的变灰，节尾说原因
struct AgentSettingsButton: View {
    @Environment(Core.self) private var core
    let term: RemoteTerminal
    let controls: [AgentControlView]
    var compact = false
    /// 正在切哪一项（model、effort、mode）：按钮转圈，切完之前菜单里都不让点
    @State private var switching: String?

    var body: some View {
        Menu {
            ForEach(controls, id: \.what) { c in section(c) }
        } label: {
            Group {
                if compact {
                    Group {
                        if switching != nil {
                            ProgressView().controlSize(.mini)
                        } else {
                            Icon("sliders-horizontal", size: 15).foregroundStyle(Hero.muted)
                        }
                    }
                    .frame(width: 32, height: 32)
                    .contentShape(Circle())
                } else {
                    HStack(spacing: 5) {
                        if switching != nil {
                            ProgressView().controlSize(.mini)
                        } else {
                            Icon("sliders-horizontal", size: 14).foregroundStyle(Hero.muted)
                        }
                        Text(summary).font(.system(size: 12)).lineLimit(1).truncationMode(.tail)
                    }
                    .foregroundStyle(Hero.foreground)
                    .padding(.horizontal, 10)
                    // 按字的长短取宽，最宽 96，放不下的字尾巴用省略号
                    .frame(maxWidth: 96)
                    .fixedSize(horizontal: true, vertical: false)
                    .frame(height: 32)
                    // 输入框本身是玻璃，里面的小按钮只垫一层淡底，不再叠玻璃
                    .background(Hero.foreground.opacity(0.08), in: Capsule())
                    .contentShape(Capsule())
                }
            }
        }
        .menuOrder(.fixed)
        .buttonStyle(.plain)
        .accessibilityLabel(controls.map { t($0.title) }.joined(separator: ", "))
        .accessibilityValue(summary)
    }

    /// 按钮上的字：当前模型；没有模型这一项就用第一项有值的；都没值就是第一项的名字
    private var summary: String {
        if let v = controls.first(where: { $0.what == "model" })?.value { return t(v) }
        if let v = controls.lazy.compactMap(\.value).first { return t(v) }
        return controls.first.map { t($0.title) } ?? ""
    }

    /// 菜单里的一节：标题是这一项的名字；切不了时选项变灰，节尾写原因，否则节尾写说明
    @ViewBuilder
    private func section(_ c: AgentControlView) -> some View {
        let off = c.disabled || switching != nil
        Section(t(c.title)) {
            if !c.choices.isEmpty {
                ForEach(c.choices, id: \.id) { choice in
                    // 菜单里的开关画成对勾；第二行字是说明
                    Toggle(isOn: Binding(get: { c.current == choice.id }, set: { _ in pick(c, choice) })) {
                        Text(t(choice.label))
                        if let hint = choice.hint { Text(t(hint)) }
                    }
                    .disabled(off)
                }
            } else if let picker = c.picker {
                Button { core.openAgentPicker(term, picker) } label: {
                    Text(t(c.title))
                    if let value = c.value { Text(t(value)) }
                }
                .disabled(off)
            }
            // 系统菜单不画节尾，原因、说明放成这一节最后一行灰字
            if c.disabled, let reason = c.reason {
                Text(t(reason))
            } else if let note = c.note {
                Text(t(note))
            }
        }
    }

    private func pick(_ c: AgentControlView, _ choice: AgentChoiceView) {
        guard switching == nil, !c.disabled, c.current != choice.id else { return }
        switching = c.what
        Task {
            await core.switchAgent(term, c, to: choice)
            switching = nil
        }
    }
}

/// 相册里选的照片、视频：系统给的文件回调完就删，先复制到自己的临时目录
struct PickedMedia: Transferable {
    let url: URL

    static var transferRepresentation: some TransferRepresentation {
        FileRepresentation(importedContentType: .image) { PickedMedia(url: try keep($0.file)) }
        FileRepresentation(importedContentType: .movie) { PickedMedia(url: try keep($0.file)) }
    }

    private static func keep(_ file: URL) throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("outgoing/\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let dest = dir.appendingPathComponent(file.lastPathComponent)
        try FileManager.default.copyItem(at: file, to: dest)
        return dest
    }

    /// 相册给的文件名常常是一串编号：改成 photo-20261216-153012-1.jpg 这样，返回新路径
    static func rename(_ url: URL, index: Int) throws -> String {
        let ext = url.pathExtension.isEmpty ? "jpg" : url.pathExtension.lowercased()
        let video = UTType(filenameExtension: ext)?.conforms(to: .movie) == true
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.dateFormat = "yyyyMMdd-HHmmss"
        let stamp = f.string(from: Date())
        let dest = url.deletingLastPathComponent().appendingPathComponent("\(video ? "video" : "photo")-\(stamp)-\(index + 1).\(ext)")
        try FileManager.default.moveItem(at: url, to: dest)
        return dest.path
    }
}
