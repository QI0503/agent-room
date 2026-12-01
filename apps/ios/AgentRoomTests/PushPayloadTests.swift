import CryptoKit
import Foundation
import Testing

@testable import AgentRoom

private func json(_ object: [String: Any?]) -> Data {
    let cleaned = object.mapValues { $0 ?? NSNull() }
    return try! JSONSerialization.data(withJSONObject: cleaned)
}

/// 参数化测试的参数要 `Sendable`，所以改动写成一小段 JSON。
private func overrides(_ text: String) -> [String: Any?] {
    let object = try! JSONSerialization.jsonObject(with: Data(text.utf8)) as! [String: Any]
    return object.mapValues { $0 is NSNull ? nil : $0 }
}

private func mention(_ overrides: [String: Any?] = [:]) -> [String: Any?] {
    var fields: [String: Any?] = [
        "v": 1,
        "kind": "mention",
        "eventId": "$Wx3kQf:agentroom.chat",
        "sender": "Codex #2316",
        "room": "备份改造",
        "parent": nil,
        "count": nil,
        "path": "/lobby/0196f7e2-5a1b-7c3d-8e4f-0123456789ab/instance/!abc:agentroom.chat",
    ]
    for (key, value) in overrides { fields[key] = value }
    return fields
}

/// 通知扩展里那份中英文的字（`Push.xcstrings`），按语言单独取。
enum PushCopies {
    static func copy(_ language: String) throws -> PushCopy {
        let plugins = try #require(Bundle.main.builtInPlugInsURL)
        let extensionBundle = try #require(Bundle(url: plugins.appendingPathComponent("AgentRoomNotificationService.appex")))
        let folder = try #require(extensionBundle.path(forResource: language, ofType: "lproj"))
        return PushCopy(bundle: try #require(Bundle(path: folder)), locale: Locale(identifier: language))
    }
}

struct PushContextTests {
    @Test func readsTheExampleFromTheSpec() throws {
        let context = try #require(PushContext(json: json(mention())))
        #expect(context.kind == .mention)
        #expect(context.eventId == "$Wx3kQf:agentroom.chat")
        #expect(context.sender == "Codex #2316")
        #expect(context.room == "备份改造")
        #expect(context.parent == nil)
        #expect(context.count == nil)
        #expect(context.path == "/lobby/0196f7e2-5a1b-7c3d-8e4f-0123456789ab/instance/!abc:agentroom.chat")
    }

    @Test func readsActivityWithACountAndNoEvent() throws {
        let fields = mention(["kind": "activity", "eventId": nil, "sender": nil, "count": 7])
        let context = try #require(PushContext(json: json(fields)))
        #expect(context.kind == .activity)
        #expect(context.count == 7)
        #expect(context.eventId == nil)
    }

    @Test func readsDirectMessagesWithTheirPath() throws {
        let path = "/lobby/0196f7e2-5a1b-7c3d-8e4f-0123456789ab?direct=0196f7e2-0000-7c3d-8e4f-0123456789ab&view=conversation"
        let context = try #require(PushContext(json: json(mention(["kind": "direct", "room": "", "path": path]))))
        #expect(context.kind == .direct)
        #expect(context.path == path)
    }

    @Test func ignoresFieldsItDoesNotKnow() {
        #expect(PushContext(json: json(mention(["future": "field"]))) != nil)
    }

    @Test(arguments: [
        #"{"v": 2}"#,
        #"{"v": "1"}"#,
        #"{"kind": "poke"}"#,
        #"{"kind": "activity"}"#,  // 带了事件号、没有条数
        #"{"kind": "activity", "eventId": null, "count": 0}"#,
        #"{"kind": "activity", "eventId": null, "count": true}"#,
        #"{"kind": "activity", "eventId": null, "count": 2000000}"#,
        #"{"eventId": null}"#,
        #"{"eventId": "Wx3kQf"}"#,
        #"{"eventId": "$with space"}"#,
        #"{"sender": null}"#,
        #"{"sender": 42}"#,
        #"{"sender": "\#(String(repeating: "名", count: 201))"}"#,
        #"{"kind": "invite", "eventId": null, "sender": null}"#,
        #"{"room": null}"#,
        #"{"path": null}"#,
        #"{"path": "lobby/abc"}"#,
        #"{"path": "//evil.example/lobby"}"#,
        #"{"path": "/lobby/abc#secret"}"#,
        #"{"path": "/lobby/a b"}"#,
        #"{"path": "/lobby\\abc"}"#,
        #"{"path": "/\#(String(repeating: "a", count: 2_048))"}"#,
    ])
    func refusesWhatDoesNotFit(change: String) {
        #expect(PushContext(json: json(mention(overrides(change)))) == nil)
    }

    @Test func refusesNonJSONAndHugeInput() {
        #expect(PushContext(json: Data("not json".utf8)) == nil)
        #expect(PushContext(json: Data("[1]".utf8)) == nil)
        #expect(PushContext(json: Data(repeating: 0x20, count: PushContext.maxJSONBytes + 1)) == nil)
    }
}

struct PushTextTests {
    @Test func readsTheSenderText() throws {
        let text = try #require(PushText(json: json(["v": 1, "eventId": "$Wx3kQf:agentroom.chat", "text": "测试都过了 ✅\nPR 在这：#1013"])))
        #expect(text.eventId == "$Wx3kQf:agentroom.chat")
        #expect(text.text == "测试都过了 ✅\nPR 在这：#1013")
    }

    @Test func acceptsTheTruncatedLengthOnly() {
        let truncated = String(repeating: "字", count: 280) + "…"
        #expect(PushText(json: json(["v": 1, "eventId": "$e", "text": truncated])) != nil)
        #expect(PushText(json: json(["v": 1, "eventId": "$e", "text": truncated + "多"])) == nil)
    }

    @Test(arguments: [
        #"{"v": 2, "eventId": "$e", "text": "hi"}"#,
        #"{"v": 1, "eventId": "e", "text": "hi"}"#,
        #"{"v": 1, "text": "hi"}"#,
        #"{"v": 1, "eventId": "$e"}"#,
        #"{"v": 1, "eventId": "$e", "text": 3}"#,
        #"{"v": 1, "eventId": "$e", "text": null}"#,
    ])
    func refusesWhatDoesNotFit(fields: String) {
        #expect(PushText(json: Data(fields.utf8)) == nil)
    }
}

struct PushAlertTests {
    private func alert(
        _ overrides: [String: Any?] = [:],
        text: [String: Any?]? = nil,
        language: String = "zh-Hans"
    ) throws -> PushAlert {
        let context = try #require(PushContext(json: json(mention(overrides))))
        let sealedText = try text.map { try #require(PushText(json: json($0))) }
        return PushAlert(context: context, text: sealedText, copy: try PushCopies.copy(language))
    }

    @Test func mentionWithoutTextSaysWhoAndWhere() throws {
        #expect(try alert() == PushAlert(title: "Codex #2316 · 备份改造", body: "提到了你"))
        #expect(try alert(language: "en") == PushAlert(title: "Codex #2316 · 备份改造", body: "mentioned you"))
    }

    @Test func showsTheTextOfThisEvent() throws {
        let text: [String: Any?] = ["v": 1, "eventId": "$Wx3kQf:agentroom.chat", "text": "测试都过了 ✅\nPR 在这：#1013"]
        #expect(try alert(text: text) == PushAlert(title: "Codex #2316 · 备份改造", body: "测试都过了 ✅\nPR 在这：#1013"))
    }

    @Test func ignoresTextForAnotherEvent() throws {
        let text: [String: Any?] = ["v": 1, "eventId": "$other:agentroom.chat", "text": "别的消息"]
        #expect(try alert(text: text).body == "提到了你")
    }

    @Test func ignoresEmptyText() throws {
        let text: [String: Any?] = ["v": 1, "eventId": "$Wx3kQf:agentroom.chat", "text": " \n "]
        #expect(try alert(text: text).body == "提到了你")
    }

    @Test func writesSubRoomsUnderTheirParent() throws {
        #expect(try alert(["parent": "父房间", "room": "子房间"]).title == "Codex #2316 · 父房间 / 子房间")
        #expect(try alert(["kind": "activity", "eventId": nil, "count": 3, "parent": "父房间", "room": "子房间"]).title == "父房间 / 子房间")
    }

    @Test func eachKindHasItsOwnFallback() throws {
        #expect(try alert(["kind": "reply"]).body == "回复了你")
        #expect(try alert(["kind": "everyone"]).body == "提醒了房间里所有人")
        #expect(try alert(["kind": "reply"], language: "en").body == "replied to you")
        #expect(try alert(["kind": "everyone"], language: "en").body == "notified everyone in the room")
    }

    @Test func directMessagesAreTitledBySender() throws {
        #expect(try alert(["kind": "direct", "room": ""]) == PushAlert(title: "Codex #2316", body: "给你发了消息"))
        #expect(try alert(["kind": "direct"], language: "en") == PushAlert(title: "Codex #2316", body: "sent you a message"))
    }

    @Test func activityCountsNewMessages() throws {
        let activity: [String: Any?] = ["kind": "activity", "eventId": nil, "sender": nil, "count": 3]
        #expect(try alert(activity) == PushAlert(title: "备份改造", body: "有 3 条新消息"))
        #expect(try alert(activity, language: "en") == PushAlert(title: "备份改造", body: "3 new messages"))
        var one = activity
        one["count"] = 1
        #expect(try alert(one, language: "en").body == "1 new message")
    }

    @Test func invitesSayWhoInvited() throws {
        let invite: [String: Any?] = ["kind": "invite", "eventId": nil, "sender": "小王"]
        #expect(try alert(invite) == PushAlert(title: "备份改造", body: "小王 邀请你进房间"))
        #expect(try alert(invite, language: "en") == PushAlert(title: "备份改造", body: "小王 invited you to the room"))
    }

    @Test func namesStayOnOneLine() throws {
        let title = try alert(["sender": "Codex\n#2316", "room": "\u{202E}room\u{2028}"]).title
        #expect(title == "Codex #2316 · room")
    }
}

struct PushNotificationPreviewTests {
    @Test func opensTheWholePayload() throws {
        let phone = P256.KeyAgreement.PrivateKey()
        let context = try PushPreview.seal(json(mention(["parent": "父房间"])), to: phone.publicKey)
        let text = try PushPreview.seal(
            json(["v": 1, "eventId": "$Wx3kQf:agentroom.chat", "text": "看一下备份"]),
            to: phone.publicKey
        )
        let payload: [AnyHashable: Any] = [
            "aps": ["alert": ["title": "Agent Room", "body": "有人找你"], "mutable-content": 1],
            "ar": ["v": 1, "c": context, "t": text],
        ]
        let preview = try #require(PushNotificationPreview(payload: payload, key: phone, copy: try PushCopies.copy("zh-Hans")))
        #expect(preview.alert == PushAlert(title: "Codex #2316 · 父房间 / 备份改造", body: "看一下备份"))
        #expect(preview.path == "/lobby/0196f7e2-5a1b-7c3d-8e4f-0123456789ab/instance/!abc:agentroom.chat")
    }

    @Test func fallsBackWhenTheTextCannotBeOpened() throws {
        let phone = P256.KeyAgreement.PrivateKey()
        let context = try PushPreview.seal(json(mention()), to: phone.publicKey)
        let foreign = try PushPreview.seal(
            json(["v": 1, "eventId": "$Wx3kQf:agentroom.chat", "text": "封给别的手机的"]),
            to: P256.KeyAgreement.PrivateKey().publicKey
        )
        let payload: [AnyHashable: Any] = ["ar": ["v": 1, "c": context, "t": foreign]]
        let preview = try #require(PushNotificationPreview(payload: payload, key: phone, copy: try PushCopies.copy("zh-Hans")))
        #expect(preview.alert.body == "提到了你")
    }

    @Test func givesUpWithoutAReadableContext() throws {
        let phone = P256.KeyAgreement.PrivateKey()
        let copy = try PushCopies.copy("en")
        let sealed = try PushPreview.seal(json(mention()), to: phone.publicKey)
        #expect(PushNotificationPreview(payload: [:], key: phone, copy: copy) == nil)
        #expect(PushNotificationPreview(payload: ["ar": ["v": 2, "c": sealed]], key: phone, copy: copy) == nil)
        #expect(PushNotificationPreview(payload: ["ar": ["v": 1, "c": "v1.AAAA"]], key: phone, copy: copy) == nil)
        let otherPhone = P256.KeyAgreement.PrivateKey()
        #expect(PushNotificationPreview(payload: ["ar": ["v": 1, "c": sealed]], key: otherPhone, copy: copy) == nil)
        let notAContext = try PushPreview.seal(Data("{\"v\":1}".utf8), to: phone.publicKey)
        #expect(PushNotificationPreview(payload: ["ar": ["v": 1, "c": notAContext]], key: phone, copy: copy) == nil)
    }
}

struct PushedPageTests {
    private let server = ServerConfiguration.standard

    @Test func opensRoomPagesOnThisServer() throws {
        let url = PushedPage.url(forPath: "/lobby/abc/instance/!room:agentroom.chat", on: server)
        #expect(url?.absoluteString == "https://app.agentroom.chat/lobby/abc/instance/!room:agentroom.chat")
        let direct = PushedPage.url(forPath: "/lobby/abc?direct=def&view=conversation", on: server)
        #expect(direct?.absoluteString == "https://app.agentroom.chat/lobby/abc?direct=def&view=conversation")
    }

    @Test func keepsThePortOfSelfHostedServers() throws {
        let custom = try #require(ServerConfiguration(validating: "room.example.com:8443"))
        #expect(PushedPage.url(forPath: "/lobby/abc", on: custom)?.absoluteString == "https://app.room.example.com:8443/lobby/abc")
    }

    @Test(arguments: [
        "",
        "lobby/abc",
        "//evil.example/lobby",
        "https://evil.example/",
        "/lobby/abc#secret",
        "/join?x=1",
        "/auth/callback",
        "/?code=abc&state=xyz",
        "/lobby/a b",
        "/lobby\\abc",
        "/lobby/\u{0000}",
    ])
    func refusesAnythingElse(path: String) {
        #expect(PushedPage.url(forPath: path, on: server) == nil)
    }
}

struct PushRegistrationTests {
    @Test func repliesLikeTheContract() {
        let device = PushRegistration.Device(
            installationId: "6f1c2c80-0d4f-4a43-9a7e-4f3f4d1b2c3d",
            apnsToken: "ab01",
            apnsEnvironment: "sandbox",
            appId: "dev.agent-room.ios",
            previewKey: "BGD-1LolWp0",
            locale: "zh-CN",
            deviceName: "iPhone"
        )
        #expect(PushRegistration.ready(device).reply == [
            "status": "ready",
            "installationId": "6f1c2c80-0d4f-4a43-9a7e-4f3f4d1b2c3d",
            "apnsToken": "ab01",
            "apnsEnvironment": "sandbox",
            "appId": "dev.agent-room.ios",
            "previewKey": "BGD-1LolWp0",
            "locale": "zh-CN",
            "deviceName": "iPhone",
        ])
        #expect(PushRegistration.denied.reply == ["status": "denied"])
        #expect(PushRegistration.unavailable(reason: "timeout").reply == ["status": "unavailable", "reason": "timeout"])
    }

    @Test func mapsTheEntitlementToTheAPNsEnvironment() {
        #expect(PushRegistration.environment(forEntitlement: "development") == "sandbox")
        #expect(PushRegistration.environment(forEntitlement: "production") == "production")
        #expect(PushRegistration.environment(forEntitlement: "$(APS_ENVIRONMENT)") == nil)
        #expect(PushRegistration.environment(forEntitlement: nil) == nil)
    }

    @Test func reportsTheAppLanguage() {
        #expect(PushRegistration.locale(forLocalization: "zh-Hans") == "zh-CN")
        #expect(PushRegistration.locale(forLocalization: "en") == "en")
        #expect(PushRegistration.locale(forLocalization: nil) == "en")
    }

    @Test func writesTheTokenInLowercaseHex() {
        #expect(PushRegistration.hex(Data([0x00, 0xAB, 0x7F, 0xFF])) == "00ab7fff")
    }

    @Test func readsTheBuildSettingsFromInfoPlist() throws {
        let environment = Bundle.main.object(forInfoDictionaryKey: PushRegistrar.environmentKey) as? String
        #expect(PushRegistration.environment(forEntitlement: environment) == "sandbox")
        let group = try #require(SharedStorage.keychainGroup)
        #expect(group.hasSuffix(".dev.agent-room.ios.shared"))
    }
}

/// 钥匙串和 App Group：用测试自己的账户和一份临时的设置，别碰真的那一把。
@Suite(.serialized)
struct PushIdentityTests {
    private let store = PreviewKeyStore(account: "test-\(UUID().uuidString)", accessGroup: SharedStorage.keychainGroup)
    private let suite = "test.\(UUID().uuidString)"

    @Test func keepsTheSameIdentityUntilTheKeyIsGone() throws {
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer {
            store.delete()
            defaults.removePersistentDomain(forName: suite)
        }
        let first = try PushIdentity.current(store: store, defaults: defaults)
        #expect(UUID(uuidString: first.installationId) != nil)
        #expect(first.installationId == first.installationId.lowercased())
        #expect(Base64URL.decode(first.previewKey)?.count == 65)
        #expect(try PushIdentity.current(store: store, defaults: defaults) == first)

        // 钥匙没了（恢复到另一台手机）：编号和公钥都换新的。
        store.delete()
        let second = try PushIdentity.current(store: store, defaults: defaults)
        #expect(second.installationId != first.installationId)
        #expect(second.previewKey != first.previewKey)
    }

    @Test func badgeCountsUpAndResets() throws {
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        #expect(PushBadge.increment(in: defaults) == 1)
        #expect(PushBadge.increment(in: defaults) == 2)
        PushBadge.reset(in: defaults)
        #expect(PushBadge.increment(in: defaults) == 1)
    }
}
