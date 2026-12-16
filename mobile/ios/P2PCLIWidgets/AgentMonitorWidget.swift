import SwiftUI
import WidgetKit

/// 「AI 值守 & 最近会话」小组件（中号 / 大号 / 锁屏矩形 / 锁屏圆形）：
/// 汇总各台电脑上的 AI 进度与待确认项，点任意一条直接进该终端。
struct AgentMonitorWidget: Widget {
    static let kind = "AgentMonitorWidget"

    var body: some WidgetConfiguration {
        StaticConfiguration(kind: Self.kind, provider: AgentMonitorProvider()) { entry in
            AgentMonitorView(entry: entry)
                .containerBackground(for: .widget) {
                    LinearGradient(
                        colors: [Palette.surface, Palette.background],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                }
        }
        .configurationDisplayName(WidgetL10n.t("AI 值守", english: WidgetSnapshot.empty.isEnglish))
        .description(WidgetL10n.t("一眼看到各台电脑上的 AI 进度、待确认和最近会话。", english: WidgetSnapshot.empty.isEnglish))
        .supportedFamilies([.systemMedium, .systemLarge, .accessoryRectangular, .accessoryCircular])
    }
}

struct AgentMonitorEntry: TimelineEntry {
    var date: Date
    var snapshot: WidgetSnapshot
    var en: Bool { snapshot.isEnglish }
}

struct AgentMonitorProvider: TimelineProvider {
    func placeholder(in context: Context) -> AgentMonitorEntry {
        AgentMonitorEntry(date: Date(), snapshot: .preview)
    }

    func getSnapshot(in context: Context, completion: @escaping (AgentMonitorEntry) -> Void) {
        let snap = context.isPreview ? .preview : WidgetStore.loadSnapshot()
        completion(AgentMonitorEntry(date: Date(), snapshot: snap))
    }

    func getTimeline(in context: Context, completion: @escaping (Timeline<AgentMonitorEntry>) -> Void) {
        let snap = WidgetStore.loadSnapshot()
        let entry = AgentMonitorEntry(date: Date(), snapshot: snap)
        completion(Timeline(entries: [entry], policy: .never))
    }
}

private struct AgentMonitorView: View {
    @Environment(\.widgetFamily) private var family
    let entry: AgentMonitorEntry

    var body: some View {
        switch family {
        case .systemLarge:
            LargeAgentBoard(entry: entry)
        case .accessoryRectangular:
            LockRectangularAgent(entry: entry)
        case .accessoryCircular:
            LockCircularAgent(entry: entry)
        default:
            MediumAgentBoard(entry: entry)
        }
    }
}

/// 中号：顶部 AI 汇总状态栏 + 3 条会话直达（没会话时展示常用设备快捷入口）
private struct MediumAgentBoard: View {
    let entry: AgentMonitorEntry

    var body: some View {
        let en = entry.en
        let sessions = Array(entry.snapshot.sessions.prefix(3))
        VStack(alignment: .leading, spacing: 8) {
            BoardHeader(snapshot: entry.snapshot)
            if !sessions.isEmpty {
                VStack(spacing: 6) {
                    ForEach(sessions) { s in
                        SessionRowLink(session: s, en: en, compact: true)
                    }
                }
            } else if !entry.snapshot.devices.isEmpty {
                DeviceFallbackRows(devices: Array(entry.snapshot.devices.prefix(2)), en: en)
            } else {
                EmptyBoardBody(en: en)
            }
            Spacer(minLength: 0)
        }
        .widgetURL(primaryDestination(entry.snapshot))
    }
}

/// 大号：顶部常用电脑横条 + 最多 6 条 AI/最近会话
private struct LargeAgentBoard: View {
    let entry: AgentMonitorEntry

    var body: some View {
        let en = entry.en
        let devices = Array(entry.snapshot.devices.prefix(3))
        let sessions = Array(entry.snapshot.sessions.prefix(6))
        VStack(alignment: .leading, spacing: 10) {
            BoardHeader(snapshot: entry.snapshot)

            if !devices.isEmpty {
                HStack(spacing: 6) {
                    ForEach(devices) { d in
                        Link(destination: WidgetRoute.device(endpointId: d.endpointId).url) {
                            HStack(spacing: 5) {
                                Image(systemName: d.symbolName)
                                    .font(.system(size: 11, weight: .semibold))
                                    .foregroundStyle(d.waitingAgents > 0 ? Palette.warning : Palette.accent)
                                Text(d.name)
                                    .font(.system(size: 11.5, weight: .medium))
                                    .foregroundStyle(Palette.foreground)
                                    .lineLimit(1)
                            }
                            .padding(.horizontal, 8)
                            .padding(.vertical, 6)
                            .frame(maxWidth: .infinity)
                            .background(Palette.tile, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                        }
                    }
                }
            }

            if !sessions.isEmpty {
                VStack(spacing: 7) {
                    ForEach(sessions) { s in
                        SessionRowLink(session: s, en: en, compact: false)
                    }
                }
            } else {
                EmptyBoardBody(en: en)
            }
            Spacer(minLength: 0)
        }
        .widgetURL(primaryDestination(entry.snapshot))
    }
}

private struct BoardHeader: View {
    let snapshot: WidgetSnapshot

    var body: some View {
        let en = snapshot.isEnglish
        let waiting = snapshot.sessions.filter { $0.agentStatus == "waiting" || $0.agentStatus == "stalled" }.count
        let working = snapshot.sessions.filter { $0.agentStatus == "working" }.count
        HStack(spacing: 6) {
            Text("P2PCLI")
                .font(.system(size: 12, weight: .bold, design: .rounded))
                .foregroundStyle(Palette.foreground)
            if waiting > 0 {
                StatusPill(text: WidgetL10n.countWaiting(waiting, english: en), color: Palette.warning)
            } else if working > 0 {
                StatusPill(text: WidgetL10n.countWorking(working, english: en), color: Palette.accent)
            } else {
                Text(WidgetL10n.t("最近会话", english: en))
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(Palette.muted)
            }
            Spacer(minLength: 4)
            Link(destination: WidgetRoute.scan.url) {
                Image(systemName: "qrcode.viewfinder")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(Palette.muted)
                    .frame(width: 24, height: 24)
                    .background(Palette.tile, in: Circle())
            }
        }
    }
}

private struct StatusPill: View {
    let text: String
    let color: Color

    var body: some View {
        HStack(spacing: 4) {
            Circle().fill(color).frame(width: 5, height: 5)
            Text(text).font(.system(size: 10.5, weight: .semibold))
        }
        .foregroundStyle(color)
        .padding(.horizontal, 7)
        .padding(.vertical, 2.5)
        .background(color.opacity(0.16), in: Capsule())
    }
}

private struct SessionRowLink: View {
    let session: WidgetSession
    let en: Bool
    let compact: Bool

    var body: some View {
        let color = statusColor(session.agentStatus)
        let subtitle: String = {
            if session.agentStatus == "waiting", !session.detail.isEmpty {
                return "\(session.deviceName) · \(session.detail)"
            }
            if !compact, !session.cwd.isEmpty {
                return "\(session.deviceName) · \(session.cwd)"
            }
            if !session.detail.isEmpty {
                return "\(session.deviceName) · \(session.detail)"
            }
            return session.deviceName
        }()
        Link(destination: WidgetRoute.session(endpointId: session.endpointId, sessionId: session.sessionId).url) {
            HStack(spacing: 8) {
                AgentImage(kind: session.agentKind ?? "", size: compact ? 18 : 20)
                    .frame(width: compact ? 26 : 30, height: compact ? 26 : 30)
                    .background(Palette.tile, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                VStack(alignment: .leading, spacing: 1.5) {
                    Text(session.title)
                        .font(.system(size: compact ? 12.5 : 13, weight: .semibold))
                        .foregroundStyle(Palette.foreground)
                        .lineLimit(1)
                    Text(subtitle)
                        .font(.system(size: 10.5))
                        .foregroundStyle(Palette.muted)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                if let label = statusLabel(session.agentStatus, en: en) {
                    HStack(spacing: 4) {
                        Circle().fill(color).frame(width: 5.5, height: 5.5)
                        Text(label)
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(color)
                            .lineLimit(1)
                    }
                    .padding(.horizontal, 6)
                    .padding(.vertical, 3)
                    .background(color.opacity(0.14), in: Capsule())
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, compact ? 4.5 : 6)
            .background(
                session.agentStatus == "waiting" ? Palette.warning.opacity(0.1) : Palette.tile.opacity(0.55),
                in: RoundedRectangle(cornerRadius: 10, style: .continuous)
            )
        }
    }
}

/// 没有会话时兜底显示常用电脑和一键「终端 / 远控」按钮
private struct DeviceFallbackRows: View {
    let devices: [WidgetDevice]
    let en: Bool

    var body: some View {
        VStack(spacing: 6) {
            ForEach(devices) { d in
                HStack(spacing: 8) {
                    Image(systemName: d.symbolName)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Palette.accent)
                        .frame(width: 28, height: 28)
                        .background(Palette.accent.opacity(0.16), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    Text(d.name)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Palette.foreground)
                        .lineLimit(1)
                    Spacer(minLength: 4)
                    Link(destination: WidgetRoute.terminal(endpointId: d.endpointId).url) {
                        Text(WidgetL10n.t("终端", english: en))
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Palette.foreground)
                            .padding(.horizontal, 9)
                            .padding(.vertical, 5)
                            .background(Palette.tile, in: Capsule())
                    }
                    Link(destination: WidgetRoute.screen(endpointId: d.endpointId).url) {
                        Text(WidgetL10n.t("远控", english: en))
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Color.white)
                            .padding(.horizontal, 9)
                            .padding(.vertical, 5)
                            .background(Palette.accent, in: Capsule())
                    }
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 6)
                .background(Palette.tile.opacity(0.55), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            }
        }
    }
}

private struct EmptyBoardBody: View {
    let en: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Spacer(minLength: 6)
            Text(WidgetL10n.t("还没有活跃会话", english: en))
                .font(.system(size: 13.5, weight: .semibold))
                .foregroundStyle(Palette.foreground)
            Text(WidgetL10n.t("点上方电脑或扫码快速开始。", english: en))
                .font(.system(size: 11.5))
                .foregroundStyle(Palette.muted)
                .lineLimit(2)
            Spacer(minLength: 0)
        }
    }
}

/// 锁屏矩形小组件：优先显示正在等你确认的 AI，否则显示正在干活的 AI 或主力电脑
private struct LockRectangularAgent: View {
    let entry: AgentMonitorEntry

    var body: some View {
        let en = entry.en
        if let s = entry.snapshot.sessions.first {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 4) {
                    Image(systemName: s.agentStatus == "waiting" ? "exclamationmark.circle.fill" : "terminal.fill")
                        .font(.system(size: 11, weight: .semibold))
                    Text(s.title)
                        .font(.system(size: 13, weight: .semibold))
                        .lineLimit(1)
                    Spacer(minLength: 2)
                    if let label = statusLabel(s.agentStatus, en: en) {
                        Text(label)
                            .font(.system(size: 10.5, weight: .semibold))
                            .lineLimit(1)
                    }
                }
                Text(s.agentStatus == "waiting" && !s.detail.isEmpty ? s.detail : s.deviceName)
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .widgetURL(WidgetRoute.session(endpointId: s.endpointId, sessionId: s.sessionId).url)
        } else if let d = entry.snapshot.devices.first {
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 4) {
                    Image(systemName: d.symbolName).font(.system(size: 11, weight: .semibold))
                    Text(d.name).font(.system(size: 13, weight: .semibold)).lineLimit(1)
                }
                Text(WidgetL10n.t("一键直达", english: en) + " · P2PCLI")
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .widgetURL(WidgetRoute.terminal(endpointId: d.endpointId).url)
        } else {
            VStack(alignment: .leading, spacing: 2) {
                Label("P2PCLI", systemImage: "terminal.fill")
                    .font(.system(size: 13, weight: .semibold))
                Text(WidgetL10n.t("点此扫码连接电脑", english: en))
                    .font(.system(size: 11.5))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .widgetURL(WidgetRoute.scan.url)
        }
    }
}

/// 锁屏圆形小组件：有待确认时醒目显示感叹号与数字，否则显示终端图标直达主力电脑
private struct LockCircularAgent: View {
    let entry: AgentMonitorEntry

    var body: some View {
        let waiting = entry.snapshot.sessions.filter { $0.agentStatus == "waiting" || $0.agentStatus == "stalled" }.count
        let working = entry.snapshot.sessions.filter { $0.agentStatus == "working" }.count
        ZStack {
            AccessoryWidgetBackground()
            if waiting > 0 {
                VStack(spacing: 1) {
                    Image(systemName: "exclamationmark.circle.fill")
                        .font(.system(size: 14, weight: .bold))
                    Text("\(waiting)")
                        .font(.system(size: 14, weight: .bold, design: .rounded))
                        .monospacedDigit()
                }
            } else if working > 0 {
                VStack(spacing: 1) {
                    Image(systemName: "bolt.fill")
                        .font(.system(size: 13, weight: .bold))
                    Text("\(working)")
                        .font(.system(size: 14, weight: .bold, design: .rounded))
                        .monospacedDigit()
                }
            } else {
                Image(systemName: "terminal.fill")
                    .font(.system(size: 20, weight: .semibold))
            }
        }
        .widgetURL(primaryDestination(entry.snapshot))
    }
}

private func primaryDestination(_ snap: WidgetSnapshot) -> URL {
    if let first = snap.sessions.first {
        return WidgetRoute.session(endpointId: first.endpointId, sessionId: first.sessionId).url
    }
    if let d = snap.devices.first {
        return WidgetRoute.terminal(endpointId: d.endpointId).url
    }
    return WidgetRoute.scan.url
}

private func statusColor(_ status: String?) -> Color {
    switch status {
    case "waiting", "stalled": Palette.warning
    case "working": Palette.accent
    default: Palette.muted
    }
}

private func statusLabel(_ status: String?, en: Bool) -> String? {
    switch status {
    case "waiting": WidgetL10n.t("等你确认", english: en)
    case "stalled": WidgetL10n.t("可能卡住", english: en)
    case "working": WidgetL10n.t("干活中", english: en)
    case "idle": WidgetL10n.t("空闲", english: en)
    default: nil
    }
}
