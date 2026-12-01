import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        // 点通知把应用拉起来时，这一下要在启动完之前接住。
        NotificationBridge.shared.install()
        FileHandoff.removeLeftovers()
        PushRegistrar.shared.prepare()
        #if DEBUG
            if ProcessInfo.processInfo.arguments.contains("-AgentRoomRegisterPush") {
                Task { await PushRegistrar.shared.registerForDebugging() }
            }
        #endif
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        PushRegistrar.shared.received(deviceToken: deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        PushRegistrar.shared.failed(error)
    }

    func application(
        _ application: UIApplication,
        configurationForConnecting connectingSceneSession: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        UISceneConfiguration(name: "Default", sessionRole: connectingSceneSession.role)
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?
    private var shell: ShellViewController?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options connectionOptions: UIScene.ConnectionOptions) {
        guard let windowScene = scene as? UIWindowScene else { return }
        let shell = ShellViewController(store: ServerStore(), notifications: .shared, push: .shared)
        let window = UIWindow(windowScene: windowScene)
        window.rootViewController = shell
        window.tintColor = UIColor(named: "AccentColor")
        window.makeKeyAndVisible()
        self.window = window
        self.shell = shell
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        shell?.sceneBecameActive()
    }

    func sceneWillEnterForeground(_ scene: UIScene) {
        shell?.sceneWillEnterForeground()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        shell?.sceneEnteredBackground()
    }
}
