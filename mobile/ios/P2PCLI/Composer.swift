import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// 输入栏左下角的“+”：选照片或文件发到这个终端所在的电脑，传完把对方电脑上的路径填进输入框
/// （和桌面把文件拖进终端一样）。正在传时转圈
struct UploadButton: View {
    @Environment(Core.self) private var core
    let term: RemoteTerminal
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
            .frame(width: 30, height: 30)
            .background(Hero.foreground.opacity(0.08), in: Circle())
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
