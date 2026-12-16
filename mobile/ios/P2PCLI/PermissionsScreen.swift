import ActivityKit
import AVFoundation
import SwiftUI
import UserNotifications

/// App 用到的系统权限现在开没开。App 只能请系统弹窗问、或者带用户去系统设置；关掉权限也只能在系统设置里关
@MainActor
@Observable
final class Permissions {
    static let shared = Permissions()

    enum Status: Equatable {
        /// 已允许
        case granted
        /// 拒绝了（或者家长控制限制了）：只能去系统设置开
        case denied
        /// 还没问过：点一下弹系统询问
        case notAsked
        /// 系统不告诉 App（本地网络）
        case unknown
    }

    var camera: Status = .unknown
    var notifications: Status = .unknown
    var liveActivities: Status = .unknown
    /// 本地网络权限：iOS 没有查询接口，永远是 unknown
    let localNetwork: Status = .unknown

    /// 能看出来没开的有几项（本地网络看不出来，不算）
    var missing: Int {
        let all: [Status] = [camera, notifications, liveActivities]
        return all.filter { (s: Status) -> Bool in s == .denied || s == .notAsked }.count
    }

    func refresh() async {
        camera = switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized: .granted
        case .notDetermined: .notAsked
        default: .denied
        }
        notifications = switch await UNUserNotificationCenter.current().notificationSettings().authorizationStatus {
        case .authorized, .provisional, .ephemeral: .granted
        case .notDetermined: .notAsked
        default: .denied
        }
        // 实时活动没有“还没问过”：开关在系统设置里，默认开
        liveActivities = ActivityAuthorizationInfo().areActivitiesEnabled ? .granted : .denied
    }

    func requestCamera() async {
        _ = await AVCaptureDevice.requestAccess(for: .video)
        await refresh()
    }

    func requestNotifications() async {
        _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])
        await refresh()
        if notifications == .granted {
            UIApplication.shared.registerForRemoteNotifications()
        }
        await Push.shared.refreshDenied()
    }

    /// 系统设置里 P2PCLI 这一页（相机、本地网络、通知、实时活动都在里面）
    static func openSystemSettings() {
        if let url = URL(string: UIApplication.openSettingsURLString) { UIApplication.shared.open(url) }
    }

    static func openNotificationSettings() {
        if let url = URL(string: UIApplication.openNotificationSettingsURLString) { UIApplication.shared.open(url) }
    }
}

/// 设置 → 权限：每项写清楚拿来干什么、现在开没开；没问过的点“允许”，拒绝了的点“去设置”
struct PermissionsScreen: View {
    @Environment(\.scenePhase) private var phase
    private let p = Permissions.shared

    var body: some View {
        Form {
            Section {
                PermissionRow(icon: "camera", title: t("相机"), purpose: t("扫电脑上显示的二维码，一下就连上。"),
                              status: p.camera) {
                    Task { await p.requestCamera() }
                } settings: { Permissions.openSystemSettings() }

                PermissionRow(icon: "bell", title: t("通知"), purpose: t("电脑上的 AI 等你确认、或者干完了时提醒你。"),
                              status: p.notifications) {
                    Task { await p.requestNotifications() }
                } settings: { Permissions.openNotificationSettings() }

                PermissionRow(icon: "activity", title: t("实时活动"), purpose: t("在灵动岛和锁屏上看 AI 干到哪了。"),
                              status: p.liveActivities, request: nil) {
                    Permissions.openSystemSettings()
                }

                PermissionRow(icon: "wifi", title: t("本地网络"), purpose: t("找到同一个 Wi-Fi 里的电脑，不经过外网直接连。"),
                              status: p.localNetwork, request: nil) {
                    Permissions.openSystemSettings()
                }
            } footer: {
                Text(t("App 只能请你允许，不能自己关掉权限。要关哪一项，点“系统设置”在里面关；iOS 不告诉 App 本地网络开没开，要去系统设置里看。"))
            }

            Section {
                Button {
                    Permissions.openSystemSettings()
                } label: {
                    Label { Text(t("打开系统设置")) } icon: { Icon("settings", size: 18) }
                }
            }
        }
        .navigationTitle(t("权限"))
        .navigationBarTitleDisplayMode(.inline)
        .task { await p.refresh() }
        // 从系统设置改完切回来：重新看一遍
        .onChange(of: phase) { _, now in
            if now == .active { Task { await p.refresh() } }
        }
    }
}

private struct PermissionRow: View {
    let icon: String
    let title: String
    let purpose: String
    let status: Permissions.Status
    /// 还没问过时点“允许”做的事；nil 是这项问不了（只能去系统设置）
    let request: (() -> Void)?
    let settings: () -> Void

    var body: some View {
        HStack(alignment: .center, spacing: 12) {
            Icon(icon, size: 20)
                .foregroundStyle(Hero.accent)
                .frame(width: 28)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(title)
                    Chip(text: statusText, accent: status == .granted)
                }
                Text(purpose).font(.footnote).foregroundStyle(Hero.muted)
            }
            Spacer(minLength: 8)
            switch status {
            case .granted:
                EmptyView()
            case .notAsked where request != nil:
                Button(t("允许")) { request?() }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.small)
            default:
                Button(t("系统设置")) { settings() }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
            }
        }
        .padding(.vertical, 2)
    }

    private var statusText: String {
        switch status {
        case .granted: t("已允许")
        case .denied: t("未允许")
        case .notAsked: t("还没问过")
        case .unknown: t("在系统设置里看")
        }
    }
}
