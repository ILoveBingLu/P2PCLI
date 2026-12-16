import ActivityKit
import SwiftUI
import WidgetKit

/// 小组件扩展：桌面小组件（主力电脑、AI 值守）、锁屏小组件、控制中心快捷按钮（iOS 18+）、AI 实时活动（灵动岛、锁屏）
@main
struct P2PCLIWidgets: WidgetBundle {
    var body: some Widget {
        DeviceQuickWidget()
        AgentMonitorWidget()
        AgentLiveActivity()
        if #available(iOS 18.0, *) {
            RemoteScreenControlWidget()
            TerminalControlWidget()
            ScanConnectControlWidget()
        }
    }
}

/// 颜色：和 App 的 Hero 一样（桌面 HeroUI 深色主题）
enum Palette {
    static let background = Color(red: 0x06 / 255, green: 0x06 / 255, blue: 0x07 / 255)
    static let surface = Color(red: 0x11 / 255, green: 0x11 / 255, blue: 0x14 / 255)
    static let tile = Color(red: 0x27 / 255, green: 0x27 / 255, blue: 0x2A / 255)
    static let foreground = Color(red: 0xFC / 255, green: 0xFC / 255, blue: 0xFC / 255)
    static let muted = Color(red: 0x9F / 255, green: 0x9F / 255, blue: 0xA9 / 255)
    static let accent = Color(red: 0x04 / 255, green: 0x85 / 255, blue: 0xF7 / 255)
    static let success = Color(red: 0x17 / 255, green: 0xC9 / 255, blue: 0x64 / 255)
    static let warning = Color(red: 0xF5 / 255, green: 0xA5 / 255, blue: 0x24 / 255)

    static func status(_ s: String) -> Color {
        switch s {
        case "waiting": warning
        case "done": success
        default: accent
        }
    }
}

/// 一个会话里的 AI：干活中、等你确认、干完了。点一下打开 App 里这个会话的终端
struct AgentLiveActivity: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: AgentActivityAttributes.self) { context in
            LockScreenView(state: context.state, device: context.attributes.device)
                .activityBackgroundTint(Palette.background.opacity(0.92))
                .activitySystemActionForegroundColor(Palette.foreground)
                .widgetURL(context.attributes.url)
        } dynamicIsland: { context in
            let s = context.state
            return DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    AgentImage(kind: s.kind, size: 30).padding(.leading, 4)
                }
                DynamicIslandExpandedRegion(.trailing) {
                    StatusGlyph(status: s.status, size: 22).padding(.trailing, 4)
                }
                DynamicIslandExpandedRegion(.center) {
                    VStack(spacing: 2) {
                        Text(name(s)).font(.headline).foregroundStyle(Palette.foreground).lineLimit(1)
                        StatusLine(state: s).font(.subheadline)
                    }
                }
                DynamicIslandExpandedRegion(.bottom) {
                    VStack(alignment: .leading, spacing: 4) {
                        if !s.detail.isEmpty {
                            Text(s.detail).font(.footnote).foregroundStyle(Palette.foreground).lineLimit(2)
                        }
                        Label(deviceLabel(s, context.attributes.device), systemImage: "desktopcomputer")
                            .font(.caption).foregroundStyle(Palette.muted).lineLimit(1)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 4)
                }
            } compactLeading: {
                AgentImage(kind: s.kind, size: 18)
            } compactTrailing: {
                StatusGlyph(status: s.status, size: 16)
            } minimal: {
                StatusGlyph(status: s.status, size: 16)
            }
            .widgetURL(context.attributes.url)
            .keylineTint(Palette.status(s.status))
        }
    }
}

private func name(_ s: AgentActivityAttributes.ContentState) -> String {
    s.agent.isEmpty ? "AI" : s.agent
}

private func deviceLabel(_ s: AgentActivityAttributes.ContentState, _ fallback: String) -> String {
    s.device.isEmpty ? fallback : s.device
}

/// 锁屏上的横条：AI 图标、名字、状态，下面是确认框的问题和哪台电脑
private struct LockScreenView: View {
    let state: AgentActivityAttributes.ContentState
    let device: String

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            AgentImage(kind: state.kind, size: 26)
                .frame(width: 42, height: 42)
                .background(Palette.tile, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Text(name(state)).font(.headline).foregroundStyle(Palette.foreground).lineLimit(1)
                    Spacer(minLength: 0)
                    StatusGlyph(status: state.status, size: 20)
                }
                StatusLine(state: state).font(.subheadline)
                if !state.detail.isEmpty {
                    Text(state.detail).font(.footnote).foregroundStyle(Palette.foreground.opacity(0.9)).lineLimit(2)
                }
                Text(deviceLabel(state, device)).font(.caption).foregroundStyle(Palette.muted).lineLimit(1)
            }
        }
        .padding(16)
    }
}

/// 状态那句：干活中后面跟着干了多久
private struct StatusLine: View {
    let state: AgentActivityAttributes.ContentState

    var body: some View {
        HStack(spacing: 6) {
            Text(state.title).foregroundStyle(Palette.status(state.status)).lineLimit(1)
            if state.status == "working" {
                Text(Date(timeIntervalSince1970: TimeInterval(state.since)), style: .timer)
                    .monospacedDigit()
                    .foregroundStyle(Palette.muted)
                    .lineLimit(1)
            }
        }
    }
}

/// 状态小图标：干活中是时钟，等确认是感叹号，干完了是对勾
private struct StatusGlyph: View {
    let status: String
    var size: CGFloat = 18

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: size, weight: .semibold))
            .foregroundStyle(Palette.status(status))
    }

    private var symbol: String {
        switch status {
        case "waiting": "exclamationmark.circle.fill"
        case "done": "checkmark.circle.fill"
        default: "clock.fill"
        }
    }
}

/// AI 的图标（和 App 同一套）；没收录的用终端图标
struct AgentImage: View {
    let kind: String
    var size: CGFloat = 20

    var body: some View {
        if UIImage(named: "agent.\(kind)") != nil {
            Image("agent.\(kind)").resizable().scaledToFit().frame(width: size, height: size)
        } else {
            Image(systemName: "terminal").font(.system(size: size * 0.75, weight: .semibold))
                .foregroundStyle(Palette.foreground).frame(width: size, height: size)
        }
    }
}
