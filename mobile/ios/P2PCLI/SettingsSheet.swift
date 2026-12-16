import SwiftUI
import UniformTypeIdentifiers

private let repoURL = "https://github.com/ILoveBingLu/P2PCLI"

/// 设置：只放手机用得上的。手机只当连接的一方，桌面上给“被连的电脑”用的设置
/// （AI 启动、多机互动、受信设备、配对密码、局域网里显示本机）这里都没有；手机自己的系统权限在“权限”页。
struct SettingsSheet: View {
    @Environment(Core.self) private var core

    var body: some View {
        NavigationStack {
            if let v = core.settings {
                SettingsForm(v: v)
            } else {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        // 设置盖住了首页顶上的提示，这里自己挂一条（中继导入、复制口令这些要看得到）
        .overlay(alignment: .top) { NoticeView() }
        .interactiveDismissDisabled(core.savingSettings || core.savingRelays)
    }
}

private struct SettingsForm: View {
    @Environment(Core.self) private var core
    @Environment(I18n.self) private var i18n
    let v: SettingsView
    @State private var name: String
    @State private var server: String
    @State private var custom: Bool
    @State private var customServer: String
    @State private var proxyOn: Bool
    @State private var proxy: String
    @State private var error: String?
    @State private var pickingInbox = false
    private let permissions = Permissions.shared

    private var permissionSummary: String {
        permissions.missing == 0 ? t("都已允许") : t("{{count}} 项未允许", ["count": permissions.missing])
    }

    init(v: SettingsView) {
        self.v = v
        let s = v.settings
        // 牵线服务器：选了预设就是它的地址；不在预设里的算“自定义”
        let initial = s.server ?? v.defaultServer
        let preset = v.serverPresets.contains { $0.address == initial }
        _name = State(initialValue: s.deviceName ?? "")
        _server = State(initialValue: preset ? initial : "")
        _custom = State(initialValue: !preset)
        _customServer = State(initialValue: preset ? "" : initial)
        _proxyOn = State(initialValue: s.proxy != nil)
        _proxy = State(initialValue: s.proxy ?? "")
    }

    private var next: MobileSettings {
        let chosen = custom ? customServer.trimmingCharacters(in: .whitespaces) : server
        func clean(_ s: String) -> String? {
            let x = s.trimmingCharacters(in: .whitespaces)
            return x.isEmpty ? nil : x
        }
        return MobileSettings(
            deviceName: clean(name),
            // 选的就是默认服务器时不记，以后默认换了跟着换
            server: clean(chosen).flatMap { $0 == v.defaultServer ? nil : $0 },
            // 老版本填的那串中继地址原样留着：现在用中继页的列表，没存过列表时才拿它迁移
            relay: v.settings.relay,
            proxy: proxyOn ? clean(proxy) : nil
        )
    }

    var body: some View {
        @Bindable var i18n = i18n
        @Bindable var push = Push.shared
        let saving = core.savingSettings
        Form {
            // 改了马上生效，不用点保存（和桌面一样）
            Section {
                Picker(selection: $i18n.language) {
                    Text(t("跟随系统")).tag(I18n.Language.system)
                    Text("简体中文").tag(I18n.Language.chinese)
                    Text("English").tag(I18n.Language.english)
                } label: {
                    Label { Text(t("界面语言")) } icon: { Icon("languages", size: 18) }
                }
            } footer: {
                Text(t("跟随系统时，中文环境用简体中文，其他环境用英文。"))
            }

            // 改了马上生效：关了以后连着的电脑不再推送，灵动岛、锁屏上的实时活动也收起
            Section {
                Toggle(isOn: $push.enabled) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(t("AI 停下来时提醒我"))
                        Text(t("AI 等你确认或干完了，手机在后台也会收到通知，灵动岛和锁屏上能看到它干到哪了。"))
                            .font(.footnote).foregroundStyle(Hero.muted)
                    }
                }
                if push.enabled && push.denied {
                    Label { Text(t("没有通知权限，AI 停下来时没法提醒你。可以在系统设置里给 P2PCLI 打开通知")) } icon: { Icon("triangle-alert", size: 18) }
                        .font(.footnote).foregroundStyle(Hero.warning)
                    Button(t("打开系统设置")) {
                        if let url = URL(string: UIApplication.openNotificationSettingsURLString) { UIApplication.shared.open(url) }
                    }
                }
            } header: {
                Text(t("通知"))
            }

            // 相机、通知、实时活动、本地网络：开没开、去哪开
            Section {
                NavigationLink {
                    PermissionsScreen()
                } label: {
                    LabeledContent {
                        Text(permissionSummary).foregroundStyle(permissions.missing > 0 ? Hero.warning : Hero.muted)
                    } label: {
                        Label { Text(t("权限")) } icon: { Icon("shield-check", size: 18) }
                    }
                }
            } footer: {
                Text(t("扫码、通知、灵动岛、局域网发现要用到的系统权限。"))
            }

            Section {
                TextField(v.defaultDeviceName, text: $name)
                    .onChange(of: name) { error = nil }
            } header: {
                Text(t("设备名称"))
            } footer: {
                Text(t("对方电脑上看到的名字，留空用手机型号。"))
            }

            Section {
                ForEach(v.serverPresets, id: \.address) { p in
                    ChoiceRow(selected: !custom && server == p.address, title: p.label,
                              badge: p.address == v.defaultServer ? t("默认") : nil, lines: [p.note, p.address]) {
                        custom = false
                        server = p.address
                        error = nil
                    }
                }
                ChoiceRow(selected: custom, title: t("自定义"), badge: nil,
                          lines: [t("填自己部署的牵线服务器：公钥@IP或域名:端口 走 UDP，wss://域名 走 WebSocket。")]) {
                    custom = true
                    error = nil
                }
                if custom {
                    TextField(t("公钥@IP:端口 或 wss://域名"), text: $customServer)
                        .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                        .font(.system(.body, design: .monospaced))
                        .onChange(of: customServer) { error = nil }
                }
            } header: {
                Text(t("牵线服务器"))
            } footer: {
                Text(t("两台设备要选同一台牵线服务器才能用设备码互相找到：各服务器的登记不互通，换服务器后本机的设备码也会变。"))
            }

            Section {
                NavigationLink {
                    RelayScreen()
                } label: {
                    LabeledContent {
                        Text(relaySummary).foregroundStyle(Hero.muted)
                    } label: {
                        Label { Text(t("中继服务器")) } icon: { Icon("server", size: 18) }
                    }
                }
            } footer: {
                Text(t("两台设备连不上直连时，经中继转发加密数据。"))
            }

            Section {
                Toggle(isOn: $proxyOn) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(t("使用 HTTP 代理"))
                        Text(t("用于 WebSocket 牵线和 HTTP(S) 中继连接，点对点直连不经过代理。"))
                            .font(.footnote).foregroundStyle(Hero.muted)
                    }
                }
                .onChange(of: proxyOn) { error = nil }
                if proxyOn {
                    TextField("http://127.0.0.1:7890", text: $proxy)
                        .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                        .onChange(of: proxy) { error = nil }
                }
            } header: {
                Text(t("代理"))
            } footer: {
                if proxyOn { Text(t("填 http:// 开头的地址；暂不支持 SOCKS5 和账号密码认证。")) }
            }

            Section {
                VStack(alignment: .leading, spacing: 6) {
                    Text(t("收到的文件放在"))
                    Text(core.inboxFolder.map { t("“文件” App 里的“{{name}}”文件夹", ["name": $0]) }
                         ?? t("“文件” App › 我的 iPhone › P2PCLI › Inbox"))
                        .font(.footnote).foregroundStyle(Hero.muted)
                }
                Button { pickingInbox = true } label: {
                    Label { Text(core.inboxFolder == nil ? t("改放到“下载”文件夹") : t("换一个文件夹")) } icon: { Icon("folder", size: 18) }
                }
                if let url = URL(string: "shareddocuments://" + v.inboxDir) {
                    Button { UIApplication.shared.open(url) } label: {
                        Label { Text(t("在“文件”里打开")) } icon: { Icon("folder-open", size: 18) }
                    }
                }
            } header: {
                Text(t("文件"))
            } footer: {
                if core.inboxFolder == nil {
                    Text(t("iPhone 不让 App 自己往“下载”里放文件：点上面的按钮，在“我的 iPhone”里选“下载”，选一次就行。"))
                }
            }

            Section(t("关于")) {
                LabeledContent(t("版本"), value: v.appVersion ?? t("未知"))
                Button {
                    UIPasteboard.general.string = v.endpointId
                    core.notify(t("公钥已复制"))
                } label: {
                    LabeledContent {
                        HStack(spacing: 6) {
                            Text(String(v.endpointId.prefix(10)) + "…" + String(v.endpointId.suffix(6))).font(.system(size: 13, design: .monospaced))
                            Icon("copy", size: 15)
                        }
                        .foregroundStyle(Hero.muted)
                    } label: {
                        Text(t("本机公钥")).foregroundStyle(Hero.foreground)
                    }
                }
                Link(destination: URL(string: repoURL)!) { linkRow(t("GitHub 项目")) }
                Link(destination: URL(string: repoURL + "/issues")!) { linkRow(t("反馈问题")) }
                Link(destination: URL(string: repoURL + "/releases")!) { linkRow(t("版本发布")) }
            }

            Section {
                if let error {
                    Label { Text(error) } icon: { Icon("triangle-alert", size: 16) }
                        .foregroundStyle(Hero.danger)
                }
            } footer: {
                Text(t("保存后马上生效。改了代理或中继会重新连网络，开着的终端会断开，对方电脑上的会话还在。"))
            }
        }
        .disabled(saving)
        .navigationTitle(t("设置"))
        // 权限那一行要显示几项没开：打开设置、从权限页或系统设置回来都重新看
        .task { await permissions.refresh() }
        // 选收件文件夹（一般是“我的 iPhone › 下载”）
        .fileImporter(isPresented: $pickingInbox, allowedContentTypes: [.folder]) { result in
            if case .success(let url) = result { core.chooseInbox(url) }
        }
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button { core.showSettings = false } label: { lucideLabel(t("关闭"), "x") }
                    .accessibilityIdentifier("close-settings")
            }
            ToolbarItem(placement: .confirmationAction) {
                if saving {
                    ProgressView()
                } else {
                    Button {
                        Task { error = await core.saveSettings(next) }
                    } label: { lucideLabel(t("保存"), "check") }
                    .disabled(next == v.settings)
                }
            }
        }
    }

    /// 中继那一行右边的一句：自己加了几个；没加时看官方保底开没开
    private var relaySummary: String {
        guard let pool = core.relayPool else { return "" }
        let own = pool.entries.filter(\.enabled).count
        if own > 0 { return t("已加 {{count}} 个", ["count": own]) }
        return pool.includeOfficial ? t("官方公共中继") : t("没有")
    }

    private func linkRow(_ title: String) -> some View {
        HStack {
            Text(title).foregroundStyle(Hero.foreground)
            Spacer()
            Icon("square-arrow-out-up-right", size: 16).foregroundStyle(Hero.muted)
        }
    }
}

private struct ChoiceRow: View {
    let selected: Bool
    let title: String
    let badge: String?
    let lines: [String]
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Circle().fill(selected ? Hero.accent : Hero.tile).frame(width: 20, height: 20)
                    .overlay { if selected { Circle().fill(.white).frame(width: 8, height: 8) } }
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 6) {
                        Text(title).foregroundStyle(Hero.foreground)
                        if let badge { Chip(text: badge) }
                    }
                    ForEach(Array(lines.enumerated()), id: \.offset) { i, line in
                        Text(line)
                            .font(i > 0 ? .system(size: 12, design: .monospaced) : .footnote)
                            .foregroundStyle(Hero.muted)
                    }
                }
                Spacer(minLength: 0)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
