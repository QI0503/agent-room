import CryptoKit
import OSLog
import UIKit
import UserNotifications

/// 回给网页的 `push.register`（specs/ios-app/push.md 的“接口”最后一节）。
enum PushRegistration: Equatable, Sendable {
    struct Device: Equatable, Sendable {
        let installationId: String
        let apnsToken: String
        let apnsEnvironment: String
        let appId: String
        let previewKey: String
        let locale: String
        let deviceName: String
    }

    case ready(Device)
    /// 人在系统里不许通知。
    case denied
    /// 拿不到令牌（比如签名里没有推送的授权）。
    case unavailable(reason: String)

    var reply: [String: String] {
        switch self {
        case let .ready(device):
            [
                "status": "ready",
                "installationId": device.installationId,
                "apnsToken": device.apnsToken,
                "apnsEnvironment": device.apnsEnvironment,
                "appId": device.appId,
                "previewKey": device.previewKey,
                "locale": device.locale,
                "deviceName": device.deviceName,
            ]
        case .denied:
            ["status": "denied"]
        case let .unavailable(reason):
            ["status": "unavailable", "reason": reason]
        }
    }

    /// 授权文件里的 `aps-environment` 换成控制面认的说法。
    static func environment(forEntitlement value: String?) -> String? {
        switch value {
        case "development": "sandbox"
        case "production": "production"
        default: nil
        }
    }

    /// 应用只有中文和英文两种界面，按它此刻用的那一种报。
    static func locale(forLocalization localization: String?) -> String {
        localization?.lowercased().hasPrefix("zh") == true ? "zh-CN" : "en"
    }

    static func hex(_ token: Data) -> String {
        token.map { String(format: "%02x", $0) }.joined()
    }
}

/// 这次安装的编号和预览公钥。编号在 App Group 里，私钥在钥匙串里（只在这台手机上）。
struct PushIdentity: Equatable, Sendable {
    enum Failure: Error, Equatable {
        case noAppGroup
        case key(PreviewKeyStore.Failure)
    }

    static let installationKey = "push_installation_id"

    let installationId: String
    let previewKey: String

    /// 第一次用时生成。钥匙串里没有预览钥匙（新装，或者从备份恢复到了另一台手机：编号跟着备份走，钥匙不跟）
    /// 就连编号一起换新的，免得两台手机用同一个编号登记、互相顶掉。
    static func current(
        store: PreviewKeyStore = .standard,
        defaults: UserDefaults? = SharedStorage.defaults
    ) throws(Failure) -> PushIdentity {
        guard let defaults else { throw .noAppGroup }
        var installation = defaults.string(forKey: installationKey).flatMap(UUID.init(uuidString:))
        let key: P256.KeyAgreement.PrivateKey
        do throws(PreviewKeyStore.Failure) {
            if let stored = try store.load() {
                key = stored
            } else {
                key = try store.create()
                installation = nil
            }
        } catch {
            throw .key(error)
        }
        let id = installation ?? UUID()
        let text = id.uuidString.lowercased()
        if installation == nil { defaults.set(text, forKey: installationKey) }
        return PushIdentity(installationId: text, previewKey: PushPreview.publicKeyText(key.publicKey))
    }
}

/// 向系统要 APNs 令牌。网页经 `push.register` 要；登记成功过以后每次启动再要一次，令牌变了告诉网页重新登记。
@MainActor
final class PushRegistrar {
    static let shared = PushRegistrar()
    static let tokenTimeout: Duration = .seconds(15)
    nonisolated static let environmentKey = "AgentRoomAPSEnvironment"
    private static let reportedKey = "push_reported"
    private static let log = Logger(subsystem: "dev.agent-room.ios", category: "push")

    private enum TokenOutcome {
        case token(String)
        case failed
        case timedOut
    }

    /// 令牌（或者编号、预览公钥）和上次交给网页的不一样了。
    var onChange: (() -> Void)?
    /// 这次运行里 `push.register` 回过 `ready`：网页只在服务器开着推送时才登记，所以这时推送会来。
    private(set) var isReady = false
    private var token: String?
    private var waiters: [UUID: CheckedContinuation<TokenOutcome, Never>] = [:]
    private var changed = false
    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
    }

    /// 启动时：备好编号和预览钥匙；登记过的再要一次令牌，看它变没变。
    func prepare() {
        do {
            try Self.announce(PushIdentity.current())
        } catch {
            Self.log.error("push identity unavailable: \(String(describing: error), privacy: .public)")
        }
        guard defaults.string(forKey: Self.reportedKey) != nil else { return }
        Task {
            switch await UNUserNotificationCenter.current().notificationSettings().authorizationStatus {
            case .authorized, .provisional, .ephemeral:
                UIApplication.shared.registerForRemoteNotifications()
            default:
                break
            }
        }
    }

    func register() async -> PushRegistration {
        switch await NotificationBridge.shared.requestPermission() {
        case "granted": break
        case "denied": return .denied
        default: return .unavailable(reason: "authorization_failed")
        }
        guard
            let environment = PushRegistration.environment(
                forEntitlement: Bundle.main.object(forInfoDictionaryKey: Self.environmentKey) as? String
            ),
            let appId = Bundle.main.bundleIdentifier
        else { return .unavailable(reason: "not_configured") }
        let identity: PushIdentity
        do {
            identity = try PushIdentity.current()
        } catch {
            Self.log.error("push identity unavailable: \(String(describing: error), privacy: .public)")
            return .unavailable(reason: "preview_key_unavailable")
        }
        let token: String
        switch await requestToken() {
        case let .token(value): token = value
        case .failed: return .unavailable(reason: "registration_failed")
        case .timedOut: return .unavailable(reason: "timeout")
        }
        let device = PushRegistration.Device(
            installationId: identity.installationId,
            apnsToken: token,
            apnsEnvironment: environment,
            appId: appId,
            previewKey: identity.previewKey,
            locale: PushRegistration.locale(forLocalization: Bundle.main.preferredLocalizations.first),
            deviceName: UIDevice.current.model
        )
        defaults.set(Self.fingerprint(device), forKey: Self.reportedKey)
        changed = false
        isReady = true
        return .ready(device)
    }

    #if DEBUG
        /// 调试用：启动参数带 `-AgentRoomRegisterPush` 时不经网页登记一次。系统会问能不能通知，
        /// 结果记进系统日志（不记令牌）。模拟器里先这样允许通知，`xcrun simctl push` 发的才弹得出来。
        func registerForDebugging() async {
            let reply = await register().reply
            let detail = reply["reason"] ?? reply["apnsEnvironment"] ?? ""
            Self.log.notice("push.register \(reply["status"] ?? "", privacy: .public) \(detail, privacy: .public)")
        }
    #endif

    /// 有没有要告诉网页的变化；问一次就清掉。
    func takeChange() -> Bool {
        defer { changed = false }
        return changed
    }

    func received(deviceToken: Data) {
        let value = PushRegistration.hex(deviceToken)
        token = value
        guard waiters.isEmpty else {
            // 正在登记的那一次自己带着新令牌回去，不用再叫网页重来。
            resumeAll(.token(value))
            return
        }
        guard
            let reported = defaults.string(forKey: Self.reportedKey),
            let identity = try? PushIdentity.current(),
            reported != Self.fingerprint(installationId: identity.installationId, token: value, previewKey: identity.previewKey)
        else { return }
        changed = true
        onChange?()
    }

    func failed(_ error: any Error) {
        Self.log.error("remote notification registration failed: \(error.localizedDescription, privacy: .public)")
        resumeAll(.failed)
    }

    /// 调试版把预览公钥记进系统日志，模拟器里拿它封一条推送试（apps/ios/README.md）。发布版什么都不记。
    private static func announce(_ identity: PushIdentity) {
        #if DEBUG
            log.notice("push preview key \(identity.previewKey, privacy: .public)")
        #endif
    }

    private func requestToken() async -> TokenOutcome {
        if let token { return .token(token) }
        let id = UUID()
        return await withCheckedContinuation { continuation in
            waiters[id] = continuation
            UIApplication.shared.registerForRemoteNotifications()
            Task { [weak self] in
                try? await Task.sleep(for: Self.tokenTimeout)
                self?.resume(id, with: .timedOut)
            }
        }
    }

    private func resume(_ id: UUID, with outcome: TokenOutcome) {
        waiters.removeValue(forKey: id)?.resume(returning: outcome)
    }

    private func resumeAll(_ outcome: TokenOutcome) {
        let pending = waiters
        waiters.removeAll()
        for continuation in pending.values { continuation.resume(returning: outcome) }
    }

    /// 记下交给网页的是哪一套，只存摘要，不存令牌本身。
    private static func fingerprint(_ device: PushRegistration.Device) -> String {
        fingerprint(installationId: device.installationId, token: device.apnsToken, previewKey: device.previewKey)
    }

    private static func fingerprint(installationId: String, token: String, previewKey: String) -> String {
        let digest = SHA256.hash(data: Data("\(installationId)|\(token)|\(previewKey)".utf8))
        return digest.map { String(format: "%02x", $0) }.joined()
    }
}
