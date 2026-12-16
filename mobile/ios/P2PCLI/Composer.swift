import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// 输入栏最左边、框外的“+”圆钮：选照片或文件发到这个终端所在的电脑，传完把对方电脑上的路径填进输入框
/// （和桌面把文件拖进终端一样）。正在传时转圈。和一行字时的输入框一样高
struct UploadButton: View {
    @Environment(Core.self) private var core
    let term: RemoteTerminal
    var size: CGFloat = 42
    @State private var pickingPhotos = false
    @State private var pickingFiles = false
    @State private var photos: [PhotosPickerItem] = []

    var body: some View {
        let busy = core.uploading[term.key] != nil
        Menu {
            Button { pickingPhotos = true } label: { lucideLabel(t("照片"), "image") }
            Button { pickingFiles = true } label: { lucideLabel(t("文件"), "folder") }
        } label: {
            Group {
                if busy { ProgressView().controlSize(.small) } else { Icon("plus", size: 18) }
            }
            .foregroundStyle(Hero.foreground)
            .frame(width: size, height: size)
            // 在框外，和输入框、发送钮一样是玻璃（正方形上的胶囊就是圆）
            .heroCapsuleGlass(interactive: true)
            .contentShape(Circle())
        }
        .menuOrder(.fixed)
        .buttonStyle(.plain)
        .disabled(busy || core.conns[term.endpointId] == nil)
        .accessibilityLabel(busy ? t("正在上传…") : t("上传文件"))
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
}

/// 输入框里右下角的小按钮：模型、思考强度、权限合成一个，显示滑杆图标加当前模型（没有模型就显示第一项的值），
/// 点开一个菜单，每项一节：有选项的直接勾选切换；没选项的打开 AI 自己的选择框；现在切不了的变灰，节尾说原因
struct AgentSettingsButton: View {
    @Environment(Core.self) private var core
    let term: RemoteTerminal
    let controls: [AgentControlView]
    /// 正在切哪一项（model、effort、mode）：按钮转圈，切完之前菜单里都不让点
    @State private var switching: String?

    var body: some View {
        Menu {
            ForEach(controls, id: \.what) { c in section(c) }
        } label: {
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
            // 按字的长短取宽，最宽 90，放不下的字尾巴用省略号
            .frame(maxWidth: 90)
            .fixedSize(horizontal: true, vertical: false)
            .frame(height: 30)
            // 输入框本身是玻璃，里面的小按钮只垫一层淡底，不再叠玻璃
            .background(Hero.foreground.opacity(0.08), in: Capsule())
            .contentShape(Capsule())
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
