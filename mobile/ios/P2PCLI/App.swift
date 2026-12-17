import SwiftUI
import UIKit
import UserNotifications

@main
struct P2PCLIApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @State private var core = Core.shared
    @Environment(\.scenePhase) private var phase

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(core)
                .environment(I18n.shared)
                .preferredColorScheme(.dark)
                .tint(Hero.accent)
                .onAppear { if core.start == .starting { core.startCore() } }
                // 点灵动岛、锁屏实时活动、桌面/锁屏小组件：p2pcli://...
                .onOpenURL { url in
                    core.handleURL(url)
                }
        }
        .onChange(of: phase) { _, now in
            switch now {
            case .background: core.enteredBackground()
            case .active:
                core.becameActive()
                Task { await Push.shared.refreshDenied() }
            default: break
            }
        }
    }
}

/// SwiftUI 没有地方接的几件事：
/// - 界面方向：平时按 Info.plist（iPhone 竖屏、横屏都行，iPad 四个方向）；
///   远程画面点“旋转屏幕”时临时锁到横屏，SwiftUI 没有别的地方能告诉系统“现在只许横屏”
/// - 推送：系统给的推送标识；点了通知打开那个会话（通知的 thread-id 是会话编号）
final class AppDelegate: NSObject, UIApplicationDelegate, UNUserNotificationCenterDelegate {
    /// 临时锁定的方向；nil 是没锁，按平时的来
    @MainActor static var orientationLock: UIInterfaceOrientationMask?

    func application(_ application: UIApplication,
                     supportedInterfaceOrientationsFor window: UIWindow?) -> UIInterfaceOrientationMask {
        MainActor.assumeIsolated { Self.orientationLock ?? Orientation.normal }
    }

    func application(_ application: UIApplication,
                     didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil) -> Bool {
        UNUserNotificationCenter.current().delegate = self
        MainActor.assumeIsolated { Push.shared.launched() }
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        MainActor.assumeIsolated { Push.shared.gotToken(deviceToken) }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        // 没有推送权限（自己签名装的包没开推送）：照常用，只是收不到提醒
        print("推送注册失败：\(error)")
    }

    /// App 在前台：正看着的那个会话就不弹横幅，别的照常弹
    func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification,
                                withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void) {
        let thread = notification.request.content.threadIdentifier
        DispatchQueue.main.async {
            let watching = MainActor.assumeIsolated { !thread.isEmpty && Core.shared.visibleSessionId == thread }
            completionHandler(watching ? [] : [.banner, .list, .sound])
        }
    }

    func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
                                withCompletionHandler completionHandler: @escaping () -> Void) {
        let thread = response.notification.request.content.threadIdentifier
        DispatchQueue.main.async {
            MainActor.assumeIsolated { Core.shared.openSession(endpointId: nil, sessionId: thread) }
            completionHandler()
        }
    }
}

/// 界面方向：远程画面的“旋转屏幕”用
@MainActor
enum Orientation {
    /// 平时支持的方向，和 Info.plist 一致（不能问系统要：系统会回头来问 AppDelegate）
    static var normal: UIInterfaceOrientationMask {
        UIDevice.current.userInterfaceIdiom == .pad ? .all : .allButUpsideDown
    }

    private static var scene: UIWindowScene? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        return scenes.first { $0.activationState == .foregroundActive } ?? scenes.first
    }

    /// 现在界面是不是横着的
    static var isLandscape: Bool { scene?.interfaceOrientation.isLandscape ?? false }

    /// 锁到 lock（nil 是放开，回到平时），再请系统转到 target。
    /// 要先让各层页面重新报一遍支持的方向（全屏盖着的远程画面是最上层那个），系统才认新的限制
    static func set(lock: UIInterfaceOrientationMask?, rotateTo target: UIInterfaceOrientationMask) {
        AppDelegate.orientationLock = lock
        guard let scene else { return }
        for window in scene.windows {
            var vc = window.rootViewController
            while let v = vc {
                v.setNeedsUpdateOfSupportedInterfaceOrientations()
                vc = v.presentedViewController
            }
        }
        // iPad 分屏、台前调度时转不了，系统会报错，不用管
        scene.requestGeometryUpdate(.iOS(interfaceOrientations: target)) { _ in }
    }
}

/// 设备列表在左、设备和终端在右。
/// 用系统的分栏容器：窄屏（普通 iPhone、iPhone Duo 合上时的外屏）自动变成一层层推进去的页面，
/// 宽屏（iPhone Duo 展开、iPad、横屏）两栏并排，折叠时系统会让两栏避开折痕
struct RootView: View {
    @Environment(Core.self) private var core
    @State private var columns: NavigationSplitViewVisibility = .all

    var body: some View {
        @Bindable var core = core
        Group {
            switch core.start {
            case .starting:
                VStack(spacing: 20) {
                    Image("logo").resizable().frame(width: 68, height: 68)
                    ProgressView()
                }
            case .failed(let message):
                ContentUnavailableView {
                    Label { Text(t("启动失败")) } icon: { Icon("triangle-alert", size: 40) }
                } description: {
                    Text(message)
                } actions: {
                    Button(t("重试")) { core.startCore() }.heroProminent()
                }
            case .ready:
                NavigationSplitView(columnVisibility: $columns) {
                    SidebarTabs()
                        .navigationSplitViewColumnWidth(min: 300, ideal: 340, max: 420)
                } detail: {
                    NavigationStack(path: $core.path) {
                        DetailRoot()
                            .navigationDestination(for: Route.self) { route in
                                switch route {
                                case .term(let key): TerminalScreen(key: key)
                                }
                            }
                    }
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .sheet(item: $core.prompt) { p in ConnectSheet(prompt: p) }
        .fullScreenCover(isPresented: $core.scanning) { ScanScreen() }
        .fullScreenCover(item: $core.screen) { s in RemoteScreenView(screen: s) }
        .alert(core.fileRequest.map { t("{{name}} 想发文件给你", ["name": $0.name]) } ?? "",
               isPresented: Binding(get: { core.fileRequest != nil }, set: { if !$0 { core.respondFiles(false) } }),
               presenting: core.fileRequest) { _ in
            Button(t("拒绝"), role: .cancel) { core.respondFiles(false) }
            Button(t("接收")) { core.respondFiles(true) }
        } message: { r in
            Text(t("{{count}} 个文件：{{items}}", ["count": r.files, "items": r.items.joined(separator: t("、"))]))
        }
        .overlay(alignment: .top) { NoticeView() }
    }
}

/// 左栏（窄屏时是首页）：设备 / 会话 / 设置 三个主标签 + 底部液态玻璃标签栏与独立“+”按钮
private struct SidebarTabs: View {
    @Environment(Core.self) private var core

    var body: some View {
        ZStack {
            switch core.tab {
            case .devices: HomeScreen()
            case .sessions: SessionsScreen()
            case .settings: SettingsTabView()
            }
        }
        .heroBottomBar { MainTabDock() }
    }
}

/// 右边一栏的第一页：选中的设备或终端；什么都没选时给句提示
private struct DetailRoot: View {
    @Environment(Core.self) private var core

    var body: some View {
        switch core.selection {
        case .device(let id)?: DeviceScreen(endpointId: id)
        case .term(let key)?: TerminalScreen(key: key)
        case nil:
            ContentUnavailableView {
                Label { Text(t("选择一台设备")) } icon: { Icon("square-terminal", size: 40) }
            } description: {
                Text(t("从左边的列表里选一台设备，或者连接一台新设备。"))
            }
        }
    }
}

/// 一句提示：在顶上停一会儿自己消失。远程画面是盖在最上面的全屏页，根视图上这条看不到，那边自己也挂一条
struct NoticeView: View {
    @Environment(Core.self) private var core

    var body: some View {
        if let n = core.notice {
            Text(n.text)
                .font(.subheadline)
                .foregroundStyle(Hero.foreground)
                .multilineTextAlignment(.center)
                .padding(.horizontal, 18).padding(.vertical, 11)
                .heroCapsuleGlass()
                .padding(.horizontal, 24)
                .padding(.top, 6)
                .transition(.move(edge: .top).combined(with: .opacity))
                .id(n.id)
                .onTapGesture { core.notice = nil }
                .accessibilityAddTraits(.isStaticText)
        }
    }
}
