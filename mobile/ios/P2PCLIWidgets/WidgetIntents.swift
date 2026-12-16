import AppIntents
import Foundation
import WidgetKit

/// 长按编辑小组件 / 控制中心按钮时可选的一台电脑，数据源来自 App Group 快照
struct DeviceEntity: AppEntity {
    static var typeDisplayRepresentation: TypeDisplayRepresentation {
        TypeDisplayRepresentation(name: LocalizedStringResource("Computer"))
    }

    static var defaultQuery = DeviceEntityQuery()

    var id: String
    var name: String
    var platform: String

    var displayRepresentation: DisplayRepresentation {
        let symbol: String = {
            let p = platform.lowercased()
            if p.contains("mac") || p == "darwin" { return "laptopcomputer" }
            if p.contains("linux") { return "server.rack" }
            return "desktopcomputer"
        }()
        return DisplayRepresentation(title: "\(name)", image: .init(systemName: symbol))
    }
}

struct DeviceEntityQuery: EntityQuery {
    func entities(for identifiers: [String]) async throws -> [DeviceEntity] {
        let devices = WidgetStore.loadSnapshot().devices
        let map = Dictionary(uniqueKeysWithValues: devices.map { ($0.endpointId, $0) })
        return identifiers.compactMap { id in
            guard let d = map[id] else { return nil }
            return DeviceEntity(id: d.endpointId, name: d.name, platform: d.platform)
        }
    }

    func suggestedEntities() async throws -> [DeviceEntity] {
        WidgetStore.loadSnapshot().devices.map {
            DeviceEntity(id: $0.endpointId, name: $0.name, platform: $0.platform)
        }
    }

    func defaultResult() async -> DeviceEntity? {
        guard let first = WidgetStore.loadSnapshot().devices.first else { return nil }
        return DeviceEntity(id: first.endpointId, name: first.name, platform: first.platform)
    }
}

/// 桌面「主力电脑」小组件的配置：不选时默认取第一台常用电脑
struct SelectDeviceIntent: WidgetConfigurationIntent {
    static var title: LocalizedStringResource = "Computer"
    static var description = IntentDescription("Choose which computer to pin on this widget.")

    @Parameter(title: "Computer")
    var device: DeviceEntity?
}

/// 控制中心按钮的配置（iOS 18+）
@available(iOS 18.0, *)
struct SelectControlDeviceIntent: ControlConfigurationIntent {
    static var title: LocalizedStringResource = "Computer"

    @Parameter(title: "Computer")
    var device: DeviceEntity?
}

/// 控制中心 / 快捷方式动作：打开远程控制
struct OpenRemoteScreenIntent: AppIntent {
    static var title: LocalizedStringResource = "Open Remote Screen"
    static var openAppWhenRun: Bool = true

    @Parameter(title: "Computer")
    var endpointId: String?

    init() {}
    init(endpointId: String?) { self.endpointId = endpointId }

    func perform() async throws -> some IntentResult {
        WidgetStore.writePendingRoute(.screen(endpointId: endpointId))
        return .result()
    }
}

/// 控制中心 / 快捷方式动作：打开终端
struct OpenTerminalIntent: AppIntent {
    static var title: LocalizedStringResource = "Open Terminal"
    static var openAppWhenRun: Bool = true

    @Parameter(title: "Computer")
    var endpointId: String?

    init() {}
    init(endpointId: String?) { self.endpointId = endpointId }

    func perform() async throws -> some IntentResult {
        WidgetStore.writePendingRoute(.terminal(endpointId: endpointId))
        return .result()
    }
}

/// 控制中心 / 快捷方式动作：扫码连接
struct ScanConnectIntent: AppIntent {
    static var title: LocalizedStringResource = "Scan QR to Connect"
    static var openAppWhenRun: Bool = true

    init() {}

    func perform() async throws -> some IntentResult {
        WidgetStore.writePendingRoute(.scan)
        return .result()
    }
}
