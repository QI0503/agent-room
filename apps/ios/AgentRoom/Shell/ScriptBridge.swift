import Foundation
import OSLog
import WebKit

/// 注入的脚本发来的话（`NativeBridge.js`）。字段都限了长度，认不出来的整条不要。
enum BridgeMessage: Equatable {
    case requestNotificationPermission
    case showNotification(NotificationNote)
    case closeNotification(id: String, tag: String)
    case share(SharePayload)
    case edges(top: EdgeColor?, bottom: EdgeColor?)
    case log(level: String, message: String)
    /// 网页要登记推送设备（specs/ios-app/push.md 的“接口”）。
    case registerPush

    init?(body: Any) {
        guard let body = body as? [String: Any], let type = body["type"] as? String else { return nil }
        switch type {
        case "notification.requestPermission":
            self = .requestNotificationPermission
        case "notification.show":
            guard
                let id = Self.text(body["id"], limit: 100), !id.isEmpty,
                let title = Self.text(body["title"], limit: 300),
                let message = Self.text(body["body"], limit: 2_000),
                let tag = Self.text(body["tag"], limit: 300)
            else { return nil }
            self = .showNotification(NotificationNote(id: id, title: title, body: message, tag: tag))
        case "notification.close":
            guard let id = Self.text(body["id"], limit: 100), let tag = Self.text(body["tag"], limit: 300) else {
                return nil
            }
            self = .closeNotification(id: id, tag: tag)
        case "share":
            guard let payload = SharePayload(body: body) else { return nil }
            self = .share(payload)
        case "edges":
            self = .edges(top: Self.color(body["top"]), bottom: Self.color(body["bottom"]))
        case "log":
            guard
                let level = Self.text(body["level"], limit: 10),
                let message = Self.text(body["message"], limit: 2_000)
            else { return nil }
            self = .log(level: level, message: message)
        case "push.register":
            self = .registerPush
        default:
            return nil
        }
    }

    static func text(_ value: Any?, limit: Int) -> String? {
        guard let value = value as? String, value.count <= limit else { return nil }
        return value
    }

    private static func color(_ value: Any?) -> EdgeColor? {
        guard let numbers = value as? [NSNumber] else { return nil }
        return EdgeColor(components: numbers.map(\.intValue))
    }
}

struct NotificationNote: Equatable, Sendable {
    let id: String
    let title: String
    let body: String
    let tag: String
}

struct SharePayload: Equatable, Sendable {
    struct File: Equatable, Sendable {
        let name: String
        let type: String
        let data: Data
    }

    static let maxFiles = 10
    static let maxBytes = 25 * 1024 * 1024

    let title: String
    let text: String
    let url: URL?
    let files: [File]

    init?(body: [String: Any]) {
        guard
            let title = BridgeMessage.text(body["title"], limit: 1_000),
            let text = BridgeMessage.text(body["text"], limit: 10_000),
            let link = BridgeMessage.text(body["url"], limit: 4_000)
        else { return nil }
        let rawFiles = body["files"] as? [[String: Any]] ?? []
        guard rawFiles.count <= Self.maxFiles else { return nil }
        var files: [File] = []
        var total = 0
        for raw in rawFiles {
            guard
                let name = BridgeMessage.text(raw["name"], limit: 255),
                let type = BridgeMessage.text(raw["type"], limit: 255),
                let encoded = raw["data"] as? String,
                let data = Data(base64Encoded: encoded)
            else { return nil }
            total += data.count
            guard total <= Self.maxBytes else { return nil }
            files.append(File(name: name, type: type, data: data))
        }
        let url = URL(string: link).flatMap { ["http", "https"].contains($0.scheme?.lowercased() ?? "") ? $0 : nil }
        guard !title.isEmpty || !text.isEmpty || url != nil || !files.isEmpty else { return nil }
        self.title = title
        self.text = text
        self.url = url
        self.files = files
    }
}

@MainActor
protocol ScriptBridgeDelegate: AnyObject {
    func bridgeRequestsNotificationPermission() async -> String
    func bridgeShows(_ note: NotificationNote)
    func bridgeCloses(notificationID: String, tag: String)
    func bridgeShares(_ payload: SharePayload) async -> String
    func bridgeReports(top: EdgeColor?, bottom: EdgeColor?)
    func bridgeRegistersPush() async -> PushRegistration
}

/// `window.webkit.messageHandlers.agentRoom` 的另一头。只认这台服务器的 https 主框架页面发来的。
@MainActor
final class ScriptBridge: NSObject, WKScriptMessageHandlerWithReply {
    static let handlerName = "agentRoom"
    private static let log = Logger(subsystem: "dev.agent-room.ios", category: "page")

    weak var delegate: ScriptBridgeDelegate?
    var server: ServerConfiguration

    init(server: ServerConfiguration) {
        self.server = server
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage,
        replyHandler: @escaping @MainActor @Sendable (Any?, String?) -> Void
    ) {
        guard isTrusted(message.frameInfo), let parsed = BridgeMessage(body: message.body) else {
            replyHandler(nil, "refused")
            return
        }
        guard let delegate else {
            replyHandler(nil, "unavailable")
            return
        }
        switch parsed {
        case .requestNotificationPermission:
            Task { @MainActor in
                replyHandler(await delegate.bridgeRequestsNotificationPermission(), nil)
            }
        case let .showNotification(note):
            delegate.bridgeShows(note)
            replyHandler(nil, nil)
        case let .closeNotification(id, tag):
            delegate.bridgeCloses(notificationID: id, tag: tag)
            replyHandler(nil, nil)
        case let .share(payload):
            Task { @MainActor in
                replyHandler(await delegate.bridgeShares(payload), nil)
            }
        case let .edges(top, bottom):
            delegate.bridgeReports(top: top, bottom: bottom)
            replyHandler(nil, nil)
        case .registerPush:
            Task { @MainActor in
                replyHandler(await delegate.bridgeRegistersPush().reply, nil)
            }
        case let .log(level, text):
            if level == "error" {
                Self.log.error("\(text, privacy: .public)")
            } else {
                Self.log.warning("\(text, privacy: .public)")
            }
            replyHandler(nil, nil)
        }
    }

    private func isTrusted(_ frame: WKFrameInfo) -> Bool {
        let origin = frame.securityOrigin
        guard frame.isMainFrame, origin.protocol == "https", server.ownsHost(origin.host) else { return false }
        return (origin.port == 0 ? 443 : origin.port) == (server.port ?? 443)
    }
}

/// `WKUserContentController` 一直拿着消息处理者，经这一层弱引用，外壳才放得掉。
@MainActor
final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandlerWithReply {
    private weak var target: ScriptBridge?

    init(_ target: ScriptBridge) {
        self.target = target
    }

    func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage,
        replyHandler: @escaping @MainActor @Sendable (Any?, String?) -> Void
    ) {
        guard let target else {
            replyHandler(nil, "unavailable")
            return
        }
        target.userContentController(userContentController, didReceive: message, replyHandler: replyHandler)
    }
}
