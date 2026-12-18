import UIKit

/// 主屏幕长按 App 图标弹出的快捷方式（Home Screen Quick Actions）：
/// - 静态项（Info.plist，装完没打开过 App 就能用）：扫码连接
/// - 动态项（最多再补 3 项，iOS 上限共 4 项）：
///   有常用电脑时提供主力电脑的「打开终端」「远程控制」以及「查看会话」；
///   还没连过电脑时提供「输入设备码」和「查看会话」。
@MainActor
enum QuickActions {
    private static let prefix = "io.github.ilovebinglu.p2pcli.shortcut."
    private static let scanType = prefix + "scan"
    private static let connectType = prefix + "connect"
    private static let sessionsType = prefix + "sessions"
    private static let terminalType = prefix + "terminal"
    private static let screenType = prefix + "screen"
    private static let endpointKey = "endpointId"

    /// 根据当前设备、会话与语言刷新动态快捷方式；内容没变时跳过，避免重复写入系统
    static func sync(devices: [WidgetDevice], totalSessions: Int, waitingAgents: Int) {
        var items: [UIApplicationShortcutItem] = []

        if let primary = devices.first {
            items.append(UIApplicationShortcutItem(
                type: terminalType,
                localizedTitle: t("打开终端"),
                localizedSubtitle: primary.name,
                icon: UIApplicationShortcutIcon(systemImageName: "terminal"),
                userInfo: [endpointKey: primary.endpointId as NSSecureCoding]
            ))

            if let screenDevice = preferredScreenDevice(in: devices) {
                items.append(UIApplicationShortcutItem(
                    type: screenType,
                    localizedTitle: t("远程控制"),
                    localizedSubtitle: screenDevice.name,
                    icon: UIApplicationShortcutIcon(systemImageName: "display"),
                    userInfo: [endpointKey: screenDevice.endpointId as NSSecureCoding]
                ))
            } else {
                items.append(connectItem())
            }

            let subtitle: String? = if waitingAgents > 0 {
                t("{{count}} 个 AI 在等你确认", ["count": waitingAgents])
            } else if totalSessions > 0 {
                t("{{count}} 个会话", ["count": totalSessions])
            } else {
                nil
            }
            items.append(UIApplicationShortcutItem(
                type: sessionsType,
                localizedTitle: t("查看会话"),
                localizedSubtitle: subtitle,
                icon: UIApplicationShortcutIcon(systemImageName: "rectangle.stack"),
                userInfo: nil
            ))
        } else {
            items.append(connectItem())
            items.append(UIApplicationShortcutItem(
                type: sessionsType,
                localizedTitle: t("查看会话"),
                localizedSubtitle: nil,
                icon: UIApplicationShortcutIcon(systemImageName: "rectangle.stack"),
                userInfo: nil
            ))
        }

        if UIApplication.shared.shortcutItems != items {
            UIApplication.shared.shortcutItems = items
        }
    }

    /// 处理用户点击某条长按快捷方式，转为统一的 WidgetRoute 交给 Core
    @discardableResult
    static func handle(_ item: UIApplicationShortcutItem) -> Bool {
        guard let route = route(for: item) else { return false }
        Core.shared.handleRoute(route)
        return true
    }

    static func route(for item: UIApplicationShortcutItem) -> WidgetRoute? {
        let endpointId = item.userInfo?[endpointKey] as? String
        switch item.type {
        case scanType:
            return .scan
        case connectType:
            return .connect
        case sessionsType:
            return .sessions
        case terminalType:
            return .terminal(endpointId: endpointId)
        case screenType:
            return .screen(endpointId: endpointId)
        default:
            return nil
        }
    }

    private static func connectItem() -> UIApplicationShortcutItem {
        UIApplicationShortcutItem(
            type: connectType,
            localizedTitle: t("输入设备码"),
            localizedSubtitle: nil,
            icon: UIApplicationShortcutIcon(systemImageName: "keyboard"),
            userInfo: nil
        )
    }

    /// 优先挑主力电脑；如果主力是 Linux（不支持远程画面），再从其他设备里找一台 macOS/Windows
    private static func preferredScreenDevice(in devices: [WidgetDevice]) -> WidgetDevice? {
        devices.first { !$0.platform.lowercased().contains("linux") }
    }
}
