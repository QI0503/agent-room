import UIKit
import UserNotifications

/// 网页的“网页通知”交给系统通知（specs/ios-app/design.md 的“通知”）。
/// 点了通知时把那一条的编号交回网页，网页照原来的 `onclick` 打开那间房。
@MainActor
final class NotificationBridge: NSObject {
    static let shared = NotificationBridge()

    /// 人点了哪一条（注入脚本给的编号）。
    var onClick: ((String) -> Void)?
    /// 点通知把应用拉起来时，网页可能还没准备好，先存着。
    private var pendingClick: String?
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

    fileprivate func clicked(_ id: String) {
        if let onClick {
            onClick(id)
        } else {
            pendingClick = id
        }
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
        let id = response.notification.request.content.userInfo["id"] as? String
        completionHandler()
        guard let id, response.actionIdentifier == UNNotificationDefaultActionIdentifier else { return }
        Task { @MainActor in
            NotificationBridge.shared.clicked(id)
        }
    }
}
