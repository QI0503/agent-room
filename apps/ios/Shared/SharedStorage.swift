import CryptoKit
import Foundation
import Security

/// 外壳和通知扩展共用的地方：App Group 里的设置，和钥匙串里共用的那一组。
enum SharedStorage {
    static let appGroup = "group.dev.agent-room.ios"
    static let keychainGroupName = "dev.agent-room.ios.shared"
    /// Info.plist 里填 `$(AppIdentifierPrefix)`，运行时拼出钥匙串分组的全名。
    static let appIdentifierPrefixKey = "AgentRoomAppIdentifierPrefix"

    static var defaults: UserDefaults? {
        UserDefaults(suiteName: appGroup)
    }

    /// `<团队前缀>dev.agent-room.ios.shared`。前缀没写进 Info.plist 时回 nil：不带分组存取的就是授权文件里列的第一组，
    /// 外壳和扩展列的第一组都是它，照样对得上。
    static var keychainGroup: String? {
        guard
            let prefix = Bundle.main.object(forInfoDictionaryKey: appIdentifierPrefixKey) as? String,
            !prefix.isEmpty, !prefix.contains("$"), prefix.hasSuffix(".")
        else { return nil }
        return prefix + keychainGroupName
    }
}

/// 推送预览的私钥（P-256 密钥协商），只在这台手机的钥匙串里：第一次解锁以后能读（锁屏时也要解推送），
/// 不进备份、不跟着 iCloud 钥匙串走。
struct PreviewKeyStore: Sendable {
    enum Failure: Error, Equatable {
        case keychain(OSStatus)
        case malformed
    }

    static let service = "dev.agent-room.ios.push-preview"
    static var standard: PreviewKeyStore {
        PreviewKeyStore(account: "preview-key-v1", accessGroup: SharedStorage.keychainGroup)
    }

    let account: String
    let accessGroup: String?

    func load() throws(Failure) -> P256.KeyAgreement.PrivateKey? {
        var query = baseQuery()
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw .keychain(status) }
        guard let data = item as? Data, let key = try? P256.KeyAgreement.PrivateKey(rawRepresentation: data) else {
            throw .malformed
        }
        return key
    }

    /// 新生成一把存进去。已经有了（另一处刚存的）就用那一把。
    func create() throws(Failure) -> P256.KeyAgreement.PrivateKey {
        let key = P256.KeyAgreement.PrivateKey()
        var attributes = baseQuery()
        attributes[kSecValueData as String] = key.rawRepresentation
        attributes[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(attributes as CFDictionary, nil)
        switch status {
        case errSecSuccess:
            return key
        case errSecDuplicateItem:
            guard let existing = try load() else { throw .keychain(status) }
            return existing
        default:
            throw .keychain(status)
        }
    }

    func delete() {
        SecItemDelete(baseQuery() as CFDictionary)
    }

    private func baseQuery() -> [String: Any] {
        var query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: Self.service,
            kSecAttrAccount as String: account,
            kSecAttrSynchronizable as String: false,
        ]
        if let accessGroup { query[kSecAttrAccessGroup as String] = accessGroup }
        return query
    }
}

/// 应用图标上推送攒下的条数：通知扩展每解开一条加一，外壳回到前台清零。
enum PushBadge {
    static let key = "push_badge_count"
    static let maximum = 9_999

    static func increment(in defaults: UserDefaults) -> Int {
        let next = min(max(defaults.integer(forKey: key), 0) + 1, maximum)
        defaults.set(next, forKey: key)
        return next
    }

    static func reset(in defaults: UserDefaults) {
        defaults.set(0, forKey: key)
    }
}
