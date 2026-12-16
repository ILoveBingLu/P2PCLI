import SwiftUI

/// 终端下面一行：最左边是当前工作目录（点开选目录），后面是对方电脑上装了的命令行 AI，点一下在这个会话里启动。
/// 和桌面一样，终端停在空闲的命令提示符、还没在跑 AI 时才能启动；跑着程序时目录只能看不能切。
/// 这个会话里在跑 AI 时整行不显示：切模型、思考强度、权限的小按钮在输入栏里（AgentChips）
struct AgentBar: View {
    @Environment(Core.self) private var core
    let term: RemoteTerminal
    let session: SessionView?
    let onPickDir: () -> Void
    @State private var launching: String?

    var body: some View {
        let state = core.agents[term.connId]
        let idle = session?.shellReady == true && session?.agent == nil
        let path = Format.shortPath(session?.currentPath)
        if session?.agent == nil { row(state: state, idle: idle, path: path) }
    }

    // MARK: 横向悬浮胶囊栏

    /// 终端上方的横向液态玻璃胶囊栏：
    /// 1. GlassEffectContainer（GlassGroup）包在 ScrollView 外面，避免嵌套在滚动裁剪层内导致左右折射失效或异常粘连
    /// 2. 开启 scrollClipDisabled() 并保留内部留白，按住胶囊放大、出现液态玻璃高光与阴影时上下左右都不会被截断
    private func pillBar<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        GlassGroup {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    content()
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
            }
            .scrollBounceBehavior(.basedOnSize)
            .scrollClipDisabled()
        }
        .padding(.top, 2)
        .padding(.bottom, -6)
        .zIndex(1)
    }


    // MARK: 工作目录、启动 AI

    private func row(state: AgentsState?, idle: Bool, path: String) -> some View {
        pillBar {
            Button(action: onPickDir) {
                HStack(spacing: 6) {
                    Icon("folder-open", size: 15).foregroundStyle(Hero.muted)
                    Text(path.isEmpty ? "~" : path)
                        .font(.system(size: 12.5, design: .monospaced))
                        .foregroundStyle(Hero.foreground)
                        .lineLimit(1).truncationMode(.head)
                        .frame(maxWidth: 180, alignment: .leading)
                }
                .frame(minHeight: 20)
            }
            .agentGlassCapsule()
            .accessibilityLabel(t("当前目录：{{path}}，点击选择目录", ["path": path.isEmpty ? "~" : path]))

            if idle { agents(state) }
        }
        .task(id: term.connId) { core.scanAgents(term.connId) }
    }

    @ViewBuilder
    private func agents(_ state: AgentsState?) -> some View {
        if state == nil || (state?.scanning == true && state?.list == nil) {
            HStack(spacing: 6) {
                ProgressView().controlSize(.small)
                Text(t("正在检测 AI")).font(.system(size: 12.5)).foregroundStyle(Hero.muted).lineLimit(1)
            }
            .frame(minHeight: 20)
            .padding(.horizontal, 12).padding(.vertical, 6)
            .heroCapsuleGlass()
        } else if let list = state?.list {
            if list.isEmpty {
                pill(t("未检测到 AI，点击重新检测")) {
                    Icon("refresh-cw", size: 15).foregroundStyle(Hero.muted)
                    Text(t("未检测到 AI，点击重新检测")).foregroundStyle(Hero.muted)
                } action: { core.scanAgents(term.connId, refresh: true) }
            } else {
                ForEach(list, id: \.kind) { a in
                    agentButton(a)
                }
                Button { core.scanAgents(term.connId, refresh: true) } label: {
                    Group {
                        if state?.scanning == true { ProgressView().controlSize(.small) } else { Icon("refresh-cw", size: 15) }
                    }
                    .foregroundStyle(Hero.muted)
                    .frame(width: 20, height: 20)
                }
                .agentGlassCapsule(circle: true)
                .disabled(launching != nil || state?.scanning == true)
                .accessibilityLabel(t("刷新已安装的 AI"))
            }
        } else {
            pill(t("AI 检测失败，重试")) {
                Icon("refresh-cw", size: 15).foregroundStyle(Hero.muted)
                Text(t("检测失败 · 重试"))
            } action: { core.scanAgents(term.connId, refresh: true) }
        }
    }

    @ViewBuilder
    private func agentButton(_ a: InstalledAgentView) -> some View {
        let button = Button { launch(a, bypass: false) } label: {
            HStack(spacing: 6) {
                if launching == a.kind { ProgressView().controlSize(.small) } else { AgentIcon(kind: a.kind, size: 16) }
                Text(a.name)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(Hero.foreground)
                    .lineLimit(1)
            }
            .frame(minHeight: 20)
        }
        .agentGlassCapsule()
        .disabled(launching != nil)
        .accessibilityLabel(t("启动 {{name}}", ["name": a.name]))

        if a.kind == "claude" {
            // Claude Code 长按可以选“允许之后切换全部放行”，和桌面的右键菜单一样
            button
                .contentShape(.contextMenuPreview, Capsule())
                .contextMenu {
                    Button { launch(a, bypass: false) } label: { lucideLabel(t("正常启动"), "play") }
                    Button { launch(a, bypass: true) } label: { lucideLabel(t("启动并允许之后切换全部放行"), "play") }
                }
        } else {
            button
        }
    }

    private func pill<Content: View>(_ label: String, @ViewBuilder content: () -> Content, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 6) { content() }
                .font(.system(size: 12.5))
                .foregroundStyle(Hero.foreground)
                .frame(minHeight: 20)
        }
        .agentGlassCapsule()
        .accessibilityLabel(label)
    }

    private func launch(_ a: InstalledAgentView, bypass: Bool) {
        guard launching == nil else { return }
        launching = a.kind
        Task {
            await core.launchAgent(term, kind: a.kind, allowBypass: bypass)
            launching = nil
        }
    }
}

/// 选工作目录：对方电脑上的目录列表，点子目录进去，点“切换到这里”让终端 cd 过去。
/// 终端跑着程序（包括 AI）时只能看，免得 cd 被当成输入发给程序
struct DirPickerSheet: View {
    @Environment(Core.self) private var core
    @Environment(\.dismiss) private var dismiss
    let term: RemoteTerminal
    let session: SessionView?
    @State private var listing: DirListingView?
    @State private var loading = true
    @State private var error: String?
    @State private var filter = ""
    @State private var changing = false

    var body: some View {
        // Windows 电脑上在盘的根目录点上一级，是“所有磁盘”这一层（路径是 \），只能选盘进去，不能切过去
        let atDrives = listing?.path == "\\"
        let canChange = session?.shellReady == true && session?.agent == nil && !atDrives
        let dirs = (listing?.dirs ?? []).filter { filter.isEmpty || $0.localizedCaseInsensitiveContains(filter) }
        NavigationStack {
            List {
                Section {
                    Text(atDrives ? t("所有磁盘") : listing?.path ?? session?.currentPath ?? "").font(.system(size: 12.5, design: .monospaced))
                        .foregroundStyle(Hero.muted)
                    if let error {
                        Label { Text(tr(error)) } icon: { Icon("triangle-alert", size: 15) }.foregroundStyle(Hero.danger)
                    }
                    if atDrives {
                        Text(t("先选一个盘")).font(.footnote).foregroundStyle(Hero.muted)
                    } else if !canChange {
                        Text(session?.agent.map { t("{{name}} 正在运行，退出后才能切换目录", ["name": $0.name]) }
                             ?? t("终端不在空闲提示符，完成当前输入或退出程序后才能切换"))
                            .font(.footnote).foregroundStyle(Hero.warning)
                    }
                }
                Section {
                    if loading && listing == nil {
                        ProgressView()
                    }
                    ForEach(dirs, id: \.self) { name in
                        Button { if let l = listing { browse(join(l.path, name)) } } label: {
                            Label { Text(name).lineLimit(1) } icon: { Icon("folder", size: 18).foregroundStyle(Hero.muted) }
                        }
                        .disabled(loading)
                    }
                } footer: {
                    if listing?.truncated == true {
                        Text(t("子目录太多，只列出了前 {{shown}} 个，可以输入名字筛选", ["shown": listing?.dirs.count ?? 0]))
                    }
                }
            }
            .searchable(text: $filter, prompt: t("筛选子目录"))
            .navigationTitle(t("选择工作目录"))
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button { dismiss() } label: { lucideLabel(t("关闭"), "x") }
                }
                ToolbarItem(placement: .secondaryAction) {
                    Button { if let parent = listing?.parent { browse(parent) } } label: { lucideLabel(t("上一级"), "arrow-up") }
                        .disabled(listing?.parent == nil || loading)
                }
                ToolbarItem(placement: .secondaryAction) {
                    Button { browse("") } label: { lucideLabel(t("用户目录"), "house") }
                        .disabled(loading)
                }
                ToolbarItem(placement: .bottomBar) {
                    Button {
                        guard let l = listing else { return }
                        changing = true
                        Task {
                            let err = await core.changeDir(term, path: l.path)
                            changing = false
                            if err == nil { dismiss() } else { error = err }
                        }
                    } label: {
                        if changing { ProgressView() } else { lucideLabel(t("切换到这里"), "corner-down-left") }
                    }
                    .disabled(!canChange || listing == nil || changing || loading)
                }
            }
            .task { browse(session?.currentPath ?? "") }
        }
        .presentationDetents([.medium, .large])
    }

    private func browse(_ path: String) {
        loading = true
        error = nil
        Task {
            do {
                let next = try await core.listDir(term.connId, path: path)
                if next.path != listing?.path { filter = "" }
                listing = next
            } catch {
                self.error = errorText(error)
            }
            loading = false
        }
    }

    /// 拼对方电脑上的路径：Windows 用反斜杠
    private func join(_ dir: String, _ name: String) -> String {
        let sep = dir.contains("\\") && !dir.contains("/") ? "\\" : "/"
        return dir.hasSuffix(sep) ? dir + name : dir + sep + name
    }
}

private extension View {
    /// 终端上方的浮动胶囊按钮：iOS 26 以上采用系统原生 .glass 按钮样式，
    /// 由系统统一处理胶囊四周的液态玻璃光学折射、按压弹性与 Menu 交互；旧系统退回胶囊边框按钮
    @ViewBuilder
    func agentGlassCapsule(circle: Bool = false) -> some View {
        if #available(iOS 26.0, *) {
            self
                .buttonStyle(.glass)
                .buttonBorderShape(circle ? .circle : .capsule)
                .controlSize(.small)
        } else {
            self
                .buttonStyle(.bordered)
                .buttonBorderShape(circle ? .circle : .capsule)
                .controlSize(.small)
                .tint(Hero.tile)
        }
    }
}

/// 输入栏底下那排切模型、思考强度、权限的小按钮（和桌面输入框里那排一样）：图标加当前值，放不下左右滑
struct AgentChips: View {
    @Environment(Core.self) private var core
    let term: RemoteTerminal
    let controls: [AgentControlView]
    /// 正在切哪一项（model、effort、mode）：那个按钮转圈，切完之前别的都不让点
    @State private var switching: String?

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(controls, id: \.what) { c in control(c) }
            }
        }
        .scrollBounceBehavior(.basedOnSize, axes: .horizontal)
    }

    /// 一项设置：有选项的点开菜单直接切；没选项的打开 AI 自己的选择框；现在切不了的变灰，点了说原因
    @ViewBuilder
    private func control(_ c: AgentControlView) -> some View {
        if c.disabled || switching != nil {
            Button { if c.disabled, let r = c.reason { core.notify(t(r)) } } label: { chip(c) }
                .buttonStyle(.plain)
                .accessibilityLabel(t(c.title))
                .accessibilityValue(c.reason.map { t($0) } ?? c.value.map { t($0) } ?? "")
        } else if !c.choices.isEmpty {
            Menu {
                Section(t(c.title)) {
                    ForEach(c.choices, id: \.id) { choice in
                        // 菜单里的开关画成对勾；第二行字是说明
                        Toggle(isOn: Binding(get: { c.current == choice.id }, set: { _ in pick(c, choice) })) {
                            Text(t(choice.label))
                            if let hint = choice.hint { Text(t(hint)) }
                        }
                    }
                }
                if let note = c.note {
                    Section { Text(t(note)) }
                }
            } label: { chip(c) }
            .menuOrder(.fixed)
            .buttonStyle(.plain)
            .accessibilityLabel(t(c.title))
            .accessibilityValue(c.value.map { t($0) } ?? "")
        } else if let picker = c.picker {
            Button { core.openAgentPicker(term, picker) } label: { chip(c) }
                .buttonStyle(.plain)
                .accessibilityLabel(t(c.title))
                .accessibilityValue(c.value.map { t($0) } ?? "")
        }
    }

    /// 输入框本身是玻璃，里面的小按钮只垫一层淡底，不再叠玻璃
    private func chip(_ c: AgentControlView) -> some View {
        HStack(spacing: 5) {
            if switching == c.what {
                ProgressView().controlSize(.mini)
            } else {
                Icon(c.icon, size: 14).foregroundStyle(Hero.muted)
            }
            Text(t(c.value ?? c.title)).font(.system(size: 12)).lineLimit(1)
        }
        .foregroundStyle(c.disabled ? Hero.muted : Hero.foreground)
        .opacity(c.disabled ? 0.6 : 1)
        .padding(.horizontal, 10).frame(height: 30)
        .background(Hero.foreground.opacity(0.08), in: Capsule())
        .contentShape(Capsule())
    }

    private func pick(_ c: AgentControlView, _ choice: AgentChoiceView) {
        guard switching == nil, c.current != choice.id else { return }
        switching = c.what
        Task {
            await core.switchAgent(term, c, to: choice)
            switching = nil
        }
    }
}
