import Foundation
import UIKit
import Testing

@testable import AgentRoom

struct UnreadBadgeTests {
    @Test(arguments: [
        ("(3) Agent Room", 3),
        ("(99+) Agent Room", 99),
        ("(12) General · Agent Room", 12),
        ("Agent Room", 0),
        ("(three) Agent Room", 0),
        ("(3)Agent Room", 0),
        ("(-3) Agent Room", 0),
        ("(123456) Agent Room", 0),
        ("", 0),
    ])
    func readsTheCountInFrontOfTheTitle(title: String, count: Int) {
        #expect(UnreadBadge.count(inTitle: title) == count)
    }

    @Test func treatsNoTitleAsNothingUnread() {
        #expect(UnreadBadge.count(inTitle: nil) == 0)
    }
}

struct EdgeColorTests {
    @Test func picksStatusBarTextByBrightness() throws {
        #expect(try #require(EdgeColor(components: [0x12, 0x30, 0x2E, 255])).prefersLightContent)
        #expect(try #require(EdgeColor(components: [0x0E, 0x12, 0x12])).prefersLightContent)
        #expect(!(try #require(EdgeColor(components: [255, 255, 255, 255]))).prefersLightContent)
        #expect(!(try #require(EdgeColor(components: [0xFF, 0xC5, 0x3D, 255]))).prefersLightContent)
    }

    @Test func ignoresSeeThroughOrBrokenColors() {
        #expect(EdgeColor(components: [0, 0, 0, 0]) == nil)
        #expect(EdgeColor(components: [10, 10, 10, 128]) == nil)
        #expect(EdgeColor(components: [1, 2]) == nil)
        #expect(EdgeColor(components: [300, -4, 20]) == EdgeColor(red: 255, green: 0, blue: 20))
    }
}

struct BridgeMessageTests {
    @Test func readsANotification() {
        let message = BridgeMessage(body: [
            "type": "notification.show", "id": "n1", "title": "Codex", "body": "Done", "tag": "room-1",
        ])
        #expect(message == .showNotification(NotificationNote(id: "n1", title: "Codex", body: "Done", tag: "room-1")))
    }

    @Test func refusesOversizedOrUnknownMessages() {
        #expect(BridgeMessage(body: ["type": "notification.show", "id": "n1", "title": String(repeating: "x", count: 301), "body": "", "tag": ""]) == nil)
        #expect(BridgeMessage(body: ["type": "notification.show", "id": "", "title": "", "body": "", "tag": ""]) == nil)
        #expect(BridgeMessage(body: ["type": "open.file", "path": "/etc/hosts"]) == nil)
        #expect(BridgeMessage(body: "notification.show") == nil)
    }

    @Test func readsAShareWithFiles() throws {
        let message = try #require(BridgeMessage(body: [
            "type": "share", "title": "", "text": "Join my room", "url": "https://agentroom.chat/r/abc",
            "files": [["name": "card.png", "type": "image/png", "data": Data("png".utf8).base64EncodedString()]],
        ]))
        guard case let .share(payload) = message else {
            Issue.record("expected a share")
            return
        }
        #expect(payload.text == "Join my room")
        #expect(payload.url?.absoluteString == "https://agentroom.chat/r/abc")
        #expect(payload.files.first?.data == Data("png".utf8))
    }

    @Test func dropsShareLinksThatAreNotWebAddresses() throws {
        let message = try #require(BridgeMessage(body: [
            "type": "share", "title": "", "text": "hi", "url": "javascript:alert(1)", "files": [],
        ]))
        guard case let .share(payload) = message else {
            Issue.record("expected a share")
            return
        }
        #expect(payload.url == nil)
    }

    @Test func refusesEmptyShares() {
        #expect(BridgeMessage(body: ["type": "share", "title": "", "text": "", "url": "", "files": []]) == nil)
    }
}

struct FileNameTests {
    @Test(arguments: [
        ("report.pdf", "report.pdf"),
        ("../../etc/passwd", "etcpasswd"),
        ("a/b\\c:d.txt", "abcd.txt"),
        ("..hidden", "hidden"),
        ("", "download"),
        ("\n", "download"),
    ])
    func keepsOneSafeName(name: String, expected: String) {
        #expect(FileHandoff.safeFileName(name) == expected)
    }

    @Test func shortensLongNamesButKeepsTheExtension() {
        let name = FileHandoff.safeFileName(String(repeating: "a", count: 300) + ".png")
        #expect(name.count == 120)
        #expect(name.hasSuffix(".png"))
    }
}

struct PushBridgeMessageTests {
    @Test func readsAPushRegistration() {
        #expect(BridgeMessage(body: ["type": "push.register"]) == .registerPush)
        #expect(BridgeMessage(body: ["type": "push.register", "extra": 1]) == .registerPush)
    }

    @Test func refusesLookalikes() {
        #expect(BridgeMessage(body: ["type": "push.Register"]) == nil)
        #expect(BridgeMessage(body: ["type": "push.unregister"]) == nil)
        #expect(BridgeMessage(body: ["kind": "push.register"]) == nil)
    }
}

struct PageNotificationPolicyTests {
    @Test func staysQuietInTheBackgroundOncePushIsReady() {
        #expect(!NotificationBridge.showsPageNotification(pushReady: true, appState: .background))
    }

    @Test func keepsTheForegroundBehaviourWhenPushIsReady() {
        #expect(NotificationBridge.showsPageNotification(pushReady: true, appState: .active))
        #expect(NotificationBridge.showsPageNotification(pushReady: true, appState: .inactive))
    }

    @Test(arguments: [UIApplication.State.background, .active, .inactive])
    func showsPageNotificationsWhenPushWasNeverReady(appState: UIApplication.State) {
        #expect(NotificationBridge.showsPageNotification(pushReady: false, appState: appState))
    }

    @MainActor @Test func pushIsNotReadyBeforeARegistration() {
        #expect(!PushRegistrar(defaults: UserDefaults(suiteName: "test.\(UUID().uuidString)")!).isReady)
    }
}
