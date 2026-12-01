import UIKit
import UserNotifications

/// 网页的“网页通知”交给系统通知（specs/ios-app/design.md 的“通知”）。
/// 点了通知时把那一条的编号交回网页，网页照原来的 `onclick` 打开那间房。
/// 点了推送（specs/ios-app/push.md）时把通知扩展放进去的网页路径交给外壳打开。
@MainActor
final class NotificationBridge: NSObject {
    static let shared = NotificationBridge()

    /// 人点了哪一条（注入脚本给的编号）。
    var onClick: ((String) -> Void)?
    /// 人点了哪一条推送：要打开的网页路径。
    var onOpenPage: ((String) -> Void)?
    /// 这次运行里推送登记好了没有（`push.register` 回过 `ready`）。
    var pushReady: @MainActor () -> Bool = { PushRegistrar.shared.isReady }
    /// 点通知把应用拉起来时，网页可能还没准备好，先存着。
    private var pendingClick: String?
    private var pendingPage: String?
    private var badge = 0

    private var center: UNUserNotificationCenter { .current() }

    /// 应用一启动就要设好，冷启动时点的那一下才收得到。
    func install() {
        center.delegate = self
    }

    /// 照浏览器的说法回答：`granted`、`denied`、`default`。
    func permission() async -> String {
        Self.permissionName(await center.notificationSettings().authorizationStatus)
    }

    func requestPermission() async -> String {
        let current = await center.notificationSettings().authorizationStatus
        guard current == .notDetermined else { return Self.permissionName(current) }
        _ = try? await center.requestAuthorization(options: [.alert, .sound, .badge])
        return await permission()
    }

    func show(_ note: NotificationNote) {
        guard Self.showsPageNotification(pushReady: pushReady(), appState: UIApplication.shared.applicationState) else {
            return
        }
        let content = UNMutableNotificationContent()
        content.title = note.title
        content.body = note.body
        content.sound = .default
        content.userInfo = ["id": note.id]
        if !note.tag.isEmpty { content.threadIdentifier = note.tag }
        // 同一个标记的新通知顶掉旧的，和浏览器一样。
        let identifier = note.tag.isEmpty ? note.id : "tag:\(note.tag)"
        center.add(UNNotificationRequest(identifier: identifier, content: content, trigger: nil))
    }

    func close(id: String, tag: String) {
        let identifier = tag.isEmpty ? id : "tag:\(tag)"
        center.removeDeliveredNotifications(withIdentifiers: [identifier])
        center.removePendingNotificationRequests(withIdentifiers: [identifier])
    }

    /// 回到应用就是在看了：通知中心里留着的收掉。
    func clearDelivered() {
        center.removeAllDeliveredNotifications()
    }

    func updateBadge(fromTitle title: String?) {
        let count = UnreadBadge.count(inTitle: title)
        guard count != badge else { return }
        badge = count
        applyBadge(count)
    }

    /// 回到前台：推送攒下的条数清零，角标照标题里的条数重新设一次（推送设过的角标标题那边不知道）。
    func resetBadge(title: String?) {
        if let defaults = SharedStorage.defaults { PushBadge.reset(in: defaults) }
        badge = UnreadBadge.count(inTitle: title)
        applyBadge(badge)
    }

    private func applyBadge(_ count: Int) {
        Task {
            let settings = await center.notificationSettings()
            guard settings.badgeSetting == .enabled else { return }
            try? await center.setBadgeCount(count)
        }
    }

    /// 网页准备好了，有没交出去的点击就交出去。
    func deliverPendingClick() {
        guard let pendingClick, let onClick else { return }
        self.pendingClick = nil
        onClick(pendingClick)
    }

    /// 外壳准备好接了，有没交出去的推送就交出去。
    func deliverPendingPage() {
        guard let pendingPage, let onOpenPage else { return }
        self.pendingPage = nil
        onOpenPage(pendingPage)
    }

    fileprivate func openPage(_ path: String) {
        if let onOpenPage {
            onOpenPage(path)
        } else {
            pendingPage = path
        }
    }

    fileprivate func clicked(_ id: String) {
        if let onClick {
            onClick(id)
        } else {
            pendingClick = id
        }
    }

    /// 网页自己弹的通知弹不弹（specs/ios-app/push.md 的“状态”）：推送登记好了、应用又在后台时不弹，
    /// 推送会弹同一条，两条一起来就重了。推送没登记好（服务器没开、不许通知、拿不到令牌）照旧弹；
    /// 应用在前台（包括拉下通知中心时的 `inactive`）照旧交给系统，系统那边本来就不弹横幅。
    nonisolated static func showsPageNotification(pushReady: Bool, appState: UIApplication.State) -> Bool {
        !(pushReady && appState == .background)
    }

    private static func permissionName(_ status: UNAuthorizationStatus) -> String {
        switch status {
        case .authorized, .provisional, .ephemeral: "granted"
        case .denied: "denied"
        case .notDetermined: "default"
        @unknown default: "default"
        }
    }
}

extension NotificationBridge: UNUserNotificationCenterDelegate {
    /// 应用在前台时不弹横幅：人正在看，网页自己会在页面里提示。
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter,
        didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let request = response.notification.request
        // 推送只认通知扩展放进去的路径（解不开的推送没有，点了只是回到应用）；网页弹的本地通知只认编号。
        let remote = request.trigger is UNPushNotificationTrigger
        let path = remote ? request.content.userInfo["path"] as? String : nil
        let id = remote ? nil : request.content.userInfo["id"] as? String
        completionHandler()
        guard response.actionIdentifier == UNNotificationDefaultActionIdentifier else { return }
        Task { @MainActor in
            if let path {
                NotificationBridge.shared.openPage(path)
            } else if let id {
                NotificationBridge.shared.clicked(id)
            }
        }
    }
}
