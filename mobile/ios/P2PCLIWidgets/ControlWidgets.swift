import AppIntents
import SwiftUI
import WidgetKit

/// iOS 18+ 控制中心 / 锁屏底部 / Action Button 快捷按钮：一键远程控制
@available(iOS 18.0, *)
struct RemoteScreenControlWidget: ControlWidget {
    static let kind = "RemoteScreenControlWidget"

    var body: some ControlWidgetConfiguration {
        AppIntentControlConfiguration(kind: Self.kind, provider: ControlDeviceProvider()) { value in
            ControlWidgetButton(action: OpenRemoteScreenIntent(endpointId: value.endpointId)) {
                Label(value.deviceName ?? WidgetL10n.t("远程控制", english: value.isEnglish), systemImage: "display")
            }
        }
        .displayName(LocalizedStringResource("Remote Screen"))
        .description(LocalizedStringResource("Jump straight into remote screen control."))
    }
}

/// iOS 18+ 控制中心 / 锁屏快捷按钮：一键打开终端
@available(iOS 18.0, *)
struct TerminalControlWidget: ControlWidget {
    static let kind = "TerminalControlWidget"

    var body: some ControlWidgetConfiguration {
        AppIntentControlConfiguration(kind: Self.kind, provider: ControlDeviceProvider()) { value in
            ControlWidgetButton(action: OpenTerminalIntent(endpointId: value.endpointId)) {
                Label(value.deviceName ?? WidgetL10n.t("打开终端", english: value.isEnglish), systemImage: "terminal")
            }
        }
        .displayName(LocalizedStringResource("Open Terminal"))
        .description(LocalizedStringResource("Jump straight into a computer's terminal."))
    }
}

/// iOS 18+ 控制中心 / 锁屏快捷按钮：一键扫码连接
@available(iOS 18.0, *)
struct ScanConnectControlWidget: ControlWidget {
    static let kind = "ScanConnectControlWidget"

    var body: some ControlWidgetConfiguration {
        StaticControlConfiguration(kind: Self.kind) {
            let en = WidgetStore.loadSnapshot().isEnglish
            ControlWidgetButton(action: ScanConnectIntent()) {
                Label(WidgetL10n.t("扫码连接", english: en), systemImage: "qrcode.viewfinder")
            }
        }
        .displayName(LocalizedStringResource("Scan QR"))
        .description(LocalizedStringResource("Scan a P2PCLI QR code to connect."))
    }
}

@available(iOS 18.0, *)
struct ControlDeviceValue {
    var endpointId: String?
    var deviceName: String?
    var isEnglish: Bool
}

@available(iOS 18.0, *)
struct ControlDeviceProvider: AppIntentControlValueProvider {
    func previewValue(configuration: SelectControlDeviceIntent) -> ControlDeviceValue {
        let snap = WidgetStore.loadSnapshot()
        let d = snap.device(id: configuration.device?.id)
        return ControlDeviceValue(endpointId: d?.endpointId, deviceName: d?.name, isEnglish: snap.isEnglish)
    }

    func currentValue(configuration: SelectControlDeviceIntent) async throws -> ControlDeviceValue {
        let snap = WidgetStore.loadSnapshot()
        let d = snap.device(id: configuration.device?.id)
        return ControlDeviceValue(endpointId: d?.endpointId, deviceName: d?.name, isEnglish: snap.isEnglish)
    }
}
