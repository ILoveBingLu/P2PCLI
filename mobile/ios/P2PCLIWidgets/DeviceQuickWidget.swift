import AppIntents
import SwiftUI
import WidgetKit

/// 桌面「主力电脑一键直达」小组件（小号 / 中号）：
/// 长按“编辑小组件”可以指定一台电脑；点按钮跳过首页列表，直接进终端、新建终端、远程控制或扫码连接。
struct DeviceQuickWidget: Widget {
    static let kind = "DeviceQuickWidget"

    var body: some WidgetConfiguration {
        AppIntentConfiguration(kind: Self.kind, intent: SelectDeviceIntent.self, provider: DeviceQuickProvider()) { entry in
            DeviceQuickView(entry: entry)
                .containerBackground(for: .widget) {
                    LinearGradient(
                        colors: [Palette.surface, Palette.background],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                }
        }
        .configurationDisplayName(WidgetL10n.t("主力电脑", english: WidgetSnapshot.empty.isEnglish))
        .description(WidgetL10n.t("一键打开常用电脑的终端或远程控制。", english: WidgetSnapshot.empty.isEnglish))
        .supportedFamilies([.systemSmall, .systemMedium])
    }
}

struct DeviceQuickEntry: TimelineEntry {
    var date: Date
    var snapshot: WidgetSnapshot
    var selectedDeviceId: String?

    var device: WidgetDevice? { snapshot.device(id: selectedDeviceId) }
    var en: Bool { snapshot.isEnglish }
}

struct DeviceQuickProvider: AppIntentTimelineProvider {
    func placeholder(in context: Context) -> DeviceQuickEntry {
        DeviceQuickEntry(date: Date(), snapshot: .preview, selectedDeviceId: nil)
    }

    func snapshot(for configuration: SelectDeviceIntent, in context: Context) async -> DeviceQuickEntry {
        let snap = context.isPreview ? .preview : WidgetStore.loadSnapshot()
        return DeviceQuickEntry(date: Date(), snapshot: snap, selectedDeviceId: configuration.device?.id)
    }

    func timeline(for configuration: SelectDeviceIntent, in context: Context) async -> Timeline<DeviceQuickEntry> {
        let snap = WidgetStore.loadSnapshot()
        let entry = DeviceQuickEntry(date: Date(), snapshot: snap, selectedDeviceId: configuration.device?.id)
        return Timeline(entries: [entry], policy: .never)
    }
}

private struct DeviceQuickView: View {
    @Environment(\.widgetFamily) private var family
    let entry: DeviceQuickEntry

    var body: some View {
        switch family {
        case .systemMedium:
            MediumDeviceQuick(entry: entry)
        default:
            SmallDeviceQuick(entry: entry)
        }
    }
}

/// 小号（2×2）：顶部主力电脑名 + 状态，底部左右双胶囊直达「终端」和「远控」
private struct SmallDeviceQuick: View {
    let entry: DeviceQuickEntry

    var body: some View {
        let en = entry.en
        if let d = entry.device {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 6) {
                    Image(systemName: d.symbolName)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Palette.accent)
                        .frame(width: 26, height: 26)
                        .background(Palette.accent.opacity(0.16), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                    Spacer(minLength: 4)
                    if let badge = pathBadge(d.lastPathKind, en: en) {
                        Text(badge)
                            .font(.system(size: 10, weight: .medium))
                            .foregroundStyle(Palette.muted)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Palette.tile, in: Capsule())
                    }
                }
                Spacer(minLength: 6)
                Text(d.name)
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(Palette.foreground)
                    .lineLimit(1)
                DeviceSubtitle(device: d, en: en)
                    .padding(.top, 2)
                Spacer(minLength: 10)
                HStack(spacing: 6) {
                    Link(destination: WidgetRoute.terminal(endpointId: d.endpointId).url) {
                        SmallActionPill(icon: "terminal", title: WidgetL10n.t("终端", english: en), accent: false)
                    }
                    Link(destination: WidgetRoute.screen(endpointId: d.endpointId).url) {
                        SmallActionPill(icon: "display", title: WidgetL10n.t("远控", english: en), accent: true)
                    }
                }
            }
            .widgetURL(WidgetRoute.device(endpointId: d.endpointId).url)
        } else {
            EmptyQuickCard(en: en, compact: true)
                .widgetURL(WidgetRoute.scan.url)
        }
    }
}

/// 中号（4×2）：左侧主力电脑信息卡片，右侧 2×2 快捷动作格（远程控制 / 打开终端 / 新建终端 / 扫码）
private struct MediumDeviceQuick: View {
    let entry: DeviceQuickEntry

    var body: some View {
        let en = entry.en
        if let d = entry.device {
            HStack(spacing: 12) {
                Link(destination: WidgetRoute.device(endpointId: d.endpointId).url) {
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 6) {
                            Image(systemName: d.symbolName)
                                .font(.system(size: 15, weight: .semibold))
                                .foregroundStyle(Palette.accent)
                                .frame(width: 30, height: 30)
                                .background(Palette.accent.opacity(0.16), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
                            Spacer(minLength: 4)
                            if let badge = pathBadge(d.lastPathKind, en: en) {
                                Text(badge)
                                    .font(.system(size: 10, weight: .medium))
                                    .foregroundStyle(Palette.muted)
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Palette.tile, in: Capsule())
                            }
                        }
                        Spacer(minLength: 4)
                        Text(d.name)
                            .font(.system(size: 16, weight: .semibold))
                            .foregroundStyle(Palette.foreground)
                            .lineLimit(2)
                            .minimumScaleFactor(0.85)
                        DeviceSubtitle(device: d, en: en)
                        Spacer(minLength: 0)
                        Text("P2PCLI")
                            .font(.system(size: 10, weight: .semibold, design: .rounded))
                            .foregroundStyle(Palette.muted.opacity(0.75))
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
                }

                VStack(spacing: 8) {
                    HStack(spacing: 8) {
                        Link(destination: WidgetRoute.screen(endpointId: d.endpointId).url) {
                            MediumActionTile(icon: "display", title: WidgetL10n.t("远程控制", english: en), accent: true)
                        }
                        Link(destination: WidgetRoute.terminal(endpointId: d.endpointId).url) {
                            MediumActionTile(icon: "terminal", title: WidgetL10n.t("打开终端", english: en), accent: false)
                        }
                    }
                    HStack(spacing: 8) {
                        Link(destination: WidgetRoute.newTerminal(endpointId: d.endpointId).url) {
                            MediumActionTile(icon: "plus.rectangle.on.rectangle", title: WidgetL10n.t("新建终端", english: en), accent: false)
                        }
                        Link(destination: WidgetRoute.scan.url) {
                            MediumActionTile(icon: "qrcode.viewfinder", title: WidgetL10n.t("扫码连接", english: en), accent: false)
                        }
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .widgetURL(WidgetRoute.device(endpointId: d.endpointId).url)
        } else {
            EmptyQuickCard(en: en, compact: false)
                .widgetURL(WidgetRoute.scan.url)
        }
    }
}

private struct DeviceSubtitle: View {
    let device: WidgetDevice
    let en: Bool

    var body: some View {
        HStack(spacing: 5) {
            if device.waitingAgents > 0 {
                Circle().fill(Palette.warning).frame(width: 6, height: 6)
                Text(WidgetL10n.countWaiting(device.waitingAgents, english: en))
                    .foregroundStyle(Palette.warning)
            } else if device.activeAgents > 0 {
                Circle().fill(Palette.accent).frame(width: 6, height: 6)
                Text(WidgetL10n.countWorking(device.activeAgents, english: en))
                    .foregroundStyle(Palette.accent)
            } else {
                Text(WidgetL10n.countSessions(device.sessionCount, english: en))
                    .foregroundStyle(Palette.muted)
            }
        }
        .font(.system(size: 11.5, weight: .medium))
        .lineLimit(1)
    }
}

private struct SmallActionPill: View {
    let icon: String
    let title: String
    let accent: Bool

    var body: some View {
        HStack(spacing: 4) {
            Image(systemName: icon)
                .font(.system(size: 11, weight: .semibold))
            Text(title)
                .font(.system(size: 11.5, weight: .semibold))
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
        .foregroundStyle(accent ? Color.white : Palette.foreground)
        .frame(maxWidth: .infinity)
        .frame(height: 32)
        .background(accent ? Palette.accent : Palette.tile, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }
}

private struct MediumActionTile: View {
    let icon: String
    let title: String
    let accent: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Image(systemName: icon)
                .font(.system(size: 14, weight: .semibold))
                .foregroundStyle(accent ? Color.white : Palette.accent)
            Spacer(minLength: 0)
            Text(title)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(accent ? Color.white : Palette.foreground)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
        .background(accent ? Palette.accent : Palette.tile, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

private struct EmptyQuickCard: View {
    let en: Bool
    let compact: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Image(systemName: "qrcode.viewfinder")
                .font(.system(size: compact ? 20 : 22, weight: .semibold))
                .foregroundStyle(Palette.accent)
                .frame(width: 36, height: 36)
                .background(Palette.accent.opacity(0.16), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            Spacer(minLength: 4)
            Text(WidgetL10n.t("还没有连过电脑", english: en))
                .font(.system(size: compact ? 13.5 : 15, weight: .semibold))
                .foregroundStyle(Palette.foreground)
                .lineLimit(1)
            Text(compact
                 ? WidgetL10n.t("点此扫码连接电脑", english: en)
                 : WidgetL10n.t("在 App 里扫码连接一台电脑，这里就会出现快捷入口。", english: en))
                .font(.system(size: 11.5))
                .foregroundStyle(Palette.muted)
                .lineLimit(2)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
    }
}

private func pathBadge(_ kind: String?, en: Bool) -> String? {
    switch kind {
    case "lan": WidgetL10n.t("局域网", english: en)
    case "direct": WidgetL10n.t("直连", english: en)
    case "relay": WidgetL10n.t("中继", english: en)
    default: nil
    }
}
