import CryptoKit
import OSLog
import UserNotifications

/// 通知服务扩展（specs/ios-app/push.md 的“APNs 负载”）：拿钥匙串里的预览钥匙解开 `ar.c` 和 `ar.t`，
/// 换上标题和正文，把要打开的网页路径放进 `userInfo["path"]`，角标加一。
/// 哪一步不对、或者系统说时间快到了，都照原样交出去（那几句不带名字的字）。日志里不记解开的东西。
final class NotificationService: UNNotificationServiceExtension {
    private static let log = Logger(subsystem: "dev.agent-room.ios", category: "push")

    private var contentHandler: ((UNNotificationContent) -> Void)?
    private var original: UNNotificationContent?

    override func didReceive(
        _ request: UNNotificationRequest,
        withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        self.contentHandler = contentHandler
        original = request.content
        deliver(Self.opened(request.content) ?? request.content)
    }

    override func serviceExtensionTimeWillExpire() {
        if let original { deliver(original) }
    }

    private func deliver(_ content: UNNotificationContent) {
        guard let contentHandler else { return }
        self.contentHandler = nil
        contentHandler(content)
    }

    private static func opened(_ content: UNNotificationContent) -> UNNotificationContent? {
        guard content.userInfo["ar"] != nil else { return nil }
        let key: P256.KeyAgreement.PrivateKey
        do {
            guard let stored = try PreviewKeyStore.standard.load() else {
                log.notice("push preview key is missing")
                return nil
            }
            key = stored
        } catch {
            log.error("push preview key is unreadable: \(String(describing: error), privacy: .public)")
            return nil
        }
        guard let preview = PushNotificationPreview(payload: content.userInfo, key: key, copy: PushCopy(bundle: .main))
        else {
            log.notice("push preview could not be opened")
            return nil
        }
        guard let updated = content.mutableCopy() as? UNMutableNotificationContent else { return nil }
        updated.title = preview.alert.title
        updated.body = preview.alert.body
        var userInfo = updated.userInfo
        userInfo["path"] = preview.path
        updated.userInfo = userInfo
        if let defaults = SharedStorage.defaults {
            updated.badge = NSNumber(value: PushBadge.increment(in: defaults))
        }
        return updated
    }
}
