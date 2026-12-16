import CoreImage.CIFilterBuiltins
import SwiftUI

/// 中继：两台设备连不上直连时经它转发加密数据。
/// 自己的中继靠扫码、粘贴口令导入，可以开关、分享、删除；连过的设备共享来的只能看、不用；
/// 官方公共中继只当保底，只走终端不走远程画面。改了马上生效，会重新连网络
struct RelayScreen: View {
    @Environment(Core.self) private var core
    @State private var scanning = false
    @State private var pasting = false
    @State private var pasteText = ""
    @State private var importing = false
    @State private var sharing: MobileRelay?
    @State private var deleting: MobileRelay?
    @State private var error: String?

    var body: some View {
        let pool = core.relayPool
        var seenEntryIds = Set<String>()
        let entries = (pool?.entries ?? []).filter { seenEntryIds.insert($0.id).inserted }
        var seenSharedUrls = Set<String>()
        let shared = (pool?.shared ?? []).filter { seenSharedUrls.insert($0.relay.url).inserted }
        let busy = core.savingRelays || importing
        List {
            Section {
                Text(t("两台设备连不上直连时，经中继转发加密数据，中继看不到内容。远程画面只走自己的、开了“允许画面”的中继。"))
                    .font(.footnote).foregroundStyle(Hero.muted)
            }

            Section {
                Toggle(isOn: Binding(get: { pool?.includeOfficial ?? true },
                                     set: { on in update { $0.includeOfficial = on } })) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(t("官方公共中继保底"))
                        Text(t("自己的中继都连不上时，用官方的 {{count}} 个公共中继。只走终端，不走远程画面。",
                               ["count": pool?.officialCount ?? 0]))
                            .font(.footnote).foregroundStyle(Hero.muted)
                    }
                }
            }

            Section {
                if pool != nil && entries.isEmpty {
                    Text(t("还没有自己的中继。扫中继二维码或者粘贴口令导入。"))
                        .font(.footnote).foregroundStyle(Hero.muted)
                }
                ForEach(entries, id: \.id) { r in
                    HStack(spacing: 10) {
                        RelayInfo(relay: r, probe: core.relayProbe(r.url), probing: core.probingRelays, from: nil)
                        Spacer(minLength: 8)
                        Toggle(t("启用中继 {{name}}", ["name": r.name]), isOn: Binding(
                            get: { r.enabled },
                            set: { on in setEnabled(r.id, on) }
                        ))
                        .labelsHidden()
                    }
                    .swipeActions(edge: .trailing) {
                        Button(role: .destructive) { deleting = r } label: { lucideLabel(t("删除"), "trash") }
                        Button { sharing = r } label: { lucideLabel(t("分享"), "share-2") }
                            .tint(Hero.accent)
                    }
                    .contextMenu {
                        Button { sharing = r } label: { lucideLabel(t("分享"), "share-2") }
                        Button(role: .destructive) { deleting = r } label: { lucideLabel(t("删除"), "trash") }
                    }
                }
                Button { scanning = true } label: {
                    Label { Text(t("扫码导入")) } icon: { Icon("scan-line", size: 18) }
                }
                Button { paste() } label: {
                    Label { Text(t("粘贴口令")) } icon: { Icon("clipboard-paste", size: 18) }
                }
            } header: {
                Text(t("我的中继"))
            } footer: {
                Text(t("左滑一个中继可以分享给朋友或者删掉。"))
            }

            if !shared.isEmpty {
                Section {
                    ForEach(shared, id: \.relay.url) { s in
                        HStack(spacing: 10) {
                            RelayInfo(relay: s.relay, probe: core.relayProbe(s.relay.url), probing: core.probingRelays,
                                      from: s.fromName)
                            Spacer(minLength: 8)
                            Button(t("移除")) {
                                Task { await core.removeSharedRelay(s.relay.url) }
                            }
                            .buttonStyle(.borderless)
                            .foregroundStyle(Hero.danger)
                        }
                    }
                } header: {
                    Text(t("连过的设备共享来的中继"))
                } footer: {
                    Text(t("连过的设备会把它们的中继自动共享给这台手机，连不上直连时也能经它找到对方。"))
                }
                .id("shared-relays")
            }

            Section {
                if let error {
                    Label { Text(error) } icon: { Icon("triangle-alert", size: 16) }
                        .foregroundStyle(Hero.danger)
                        .id("relay-error")
                }
            } footer: {
                Text(t("改了马上生效：会重新连网络，开着的终端会断开，对方电脑上的会话还在。"))
            }
            .id("relay-footer")
        }
        .transaction { $0.animation = nil }
        .listStyle(.insetGrouped)
        .disabled(busy)
        .navigationTitle(t("中继服务器"))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .confirmationAction) {
                if busy || core.probingRelays {
                    ProgressView()
                } else {
                    Button { Task { await refresh() } } label: { lucideLabel(t("测速"), "refresh-cw") }
                }
            }
        }
        .refreshable { await refresh() }
        .task { await refresh() }
        .fullScreenCover(isPresented: $scanning) { ScanScreen(relayOnly: true) }
        .sheet(item: $sharing) { r in RelayShareSheet(relay: r) }
        .confirmationDialog(deleting?.name ?? "",
                            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
                            titleVisibility: .visible, presenting: deleting) { r in
            Button(t("删除"), role: .destructive) {
                let id = r.id
                update { pool in pool.entries.removeAll { e in e.id == id } }
            }
            Button(t("取消"), role: .cancel) {}
        } message: { _ in
            Text(t("删了以后就不走这个中继了，要用得重新导入。"))
        }
        .alert(t("粘贴中继口令"), isPresented: $pasting) {
            TextField("p2pcli://relay?…", text: $pasteText)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()
            Button(t("取消"), role: .cancel) {}
            Button(t("导入")) { runImport(pasteText) }
        } message: {
            Text(t("剪贴板里没有中继口令。把朋友发来的 p2pcli://relay 开头的口令粘到这里。"))
        }
    }

    private func refresh() async {
        core.loadRelayPool()
        await core.probeRelays()
    }

    private func setEnabled(_ id: String, _ on: Bool) {
        update { pool in
            if let i = pool.entries.firstIndex(where: { $0.id == id }) { pool.entries[i].enabled = on }
        }
    }

    /// 改自己的列表或开关：界面先跟着变，再整份存下去；存不了时列表回到原样，下面显示原因
    private func update(_ change: (inout MobileRelayPool) -> Void) {
        guard var pool = core.relayPool, !core.savingRelays else { return }
        change(&pool)
        let next = pool
        core.relayPool = next
        error = nil
        Task {
            error = await core.saveRelayPool(includeOfficial: next.includeOfficial, entries: next.entries)
            if error == nil { await core.probeRelays() }
        }
    }

    /// 剪贴板里有中继口令就直接导入，没有就弹个框让人粘
    private func paste() {
        if let text = UIPasteboard.general.string, isRelayLink(text: text) {
            runImport(text)
        } else {
            pasteText = ""
            pasting = true
        }
    }

    private func runImport(_ text: String) {
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        importing = true
        error = nil
        Task {
            error = await core.importRelay(text)
            importing = false
        }
    }
}

/// 中继一行：图标、名字、地址、测速结果
private struct RelayInfo: View {
    let relay: MobileRelay
    let probe: MobileRelayProbe?
    let probing: Bool
    /// 共享来的：是哪台设备共享的
    let from: String?

    var body: some View {
        let state = Self.status(probe, probing: probing)
        HStack(spacing: 12) {
            Tile(dimmed: !relay.enabled) { Icon("server").foregroundStyle(Hero.foreground) }
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(relay.name).font(.body.weight(.medium)).lineLimit(1)
                    if relay.allowScreen { Chip(text: t("允许画面"), accent: true) }
                }
                Text(Self.host(relay.url))
                    .font(.system(size: 12, design: .monospaced)).foregroundStyle(Hero.muted)
                    .lineLimit(1).truncationMode(.middle)
                if let from {
                    Text(t("来自 {{name}}", ["name": from])).font(.caption).foregroundStyle(Hero.muted)
                }
                HStack(spacing: 4) {
                    Dot(color: state.color, size: 6)
                    Text(state.text).font(.system(size: 12)).foregroundStyle(state.color)
                }
            }
        }
        .padding(.vertical, 2)
    }

    /// 地址里只显示主机名（和不是默认的端口）
    static func host(_ url: String) -> String {
        guard let c = URLComponents(string: url), let host = c.host, !host.isEmpty else { return url }
        if let port = c.port { return "\(host):\(port)" }
        return host
    }

    static func status(_ probe: MobileRelayProbe?, probing: Bool) -> (text: String, color: Color) {
        guard let p = probe else { return (probing ? t("测速中…") : t("未探测"), Hero.muted) }
        if p.authOk == false { return (t("口令不对"), Hero.danger) }
        if !p.online { return (t("离线"), Hero.muted) }
        if let ms = p.rttMs { return (t("{{ms}} 毫秒", ["ms": ms]), Hero.success) }
        return (t("在线"), Hero.success)
    }
}

/// 分享一个中继：二维码和口令，朋友扫码或者粘贴口令就能导入
private struct RelayShareSheet: View {
    @Environment(Core.self) private var core
    @Environment(\.dismiss) private var dismiss
    let relay: MobileRelay

    init(relay: MobileRelay) {
        self.relay = relay
    }

    var body: some View {
        let link = Result { try relayShareLink(relay: relay) }
        NavigationStack {
            ScrollView {
                VStack(spacing: 18) {
                    switch link {
                    case .success(let text):
                        if let qr = Self.qrImage(text) {
                            Image(uiImage: qr)
                                .interpolation(.none)
                                .resizable()
                                .scaledToFit()
                                .frame(maxWidth: 260)
                                .padding(14)
                                .background(Color.white, in: .rect(cornerRadius: 16))
                                .accessibilityLabel(t("中继分享二维码"))
                        }
                        Text(text)
                            .font(.system(size: 12, design: .monospaced))
                            .foregroundStyle(Hero.muted)
                            .multilineTextAlignment(.center)
                            .textSelection(.enabled)
                        Button {
                            UIPasteboard.general.string = text
                            core.notify(t("已复制中继分享口令"))
                        } label: {
                            Label { Text(t("复制口令")) } icon: { Icon("copy", size: 18) }
                        }
                        .heroProminent()
                        Text(t("朋友扫这个码，或者粘贴口令，就能用你的中继。口令里带着访问密码，只发给信得过的人。"))
                            .font(.footnote).foregroundStyle(Hero.muted)
                            .multilineTextAlignment(.center)
                    case .failure(let e):
                        Label { Text(errorText(e)) } icon: { Icon("triangle-alert", size: 16) }
                            .foregroundStyle(Hero.danger)
                    }
                }
                .padding(24)
                .frame(maxWidth: .infinity)
            }
            .navigationTitle(relay.name)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: { lucideLabel(t("关闭"), "x") }
                }
            }
        }
        .overlay(alignment: .top) { NoticeView() }
    }

    /// 用系统的 CoreImage 生成二维码，放大时不糊
    private static func qrImage(_ text: String) -> UIImage? {
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        guard let image = filter.outputImage?.transformed(by: CGAffineTransform(scaleX: 10, y: 10)),
              let cg = CIContext().createCGImage(image, from: image.extent) else { return nil }
        return UIImage(cgImage: cg)
    }
}

/// 分享面板用 sheet(item:) 打开：中继本来就有 id
extension MobileRelay: Identifiable {}
