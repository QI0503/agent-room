import Foundation

/// 服务器的设置和“上次停在哪一页”，都放在 `UserDefaults` 里。
/// 服务器那一项和 iOS“设置 → Agent Room”（Settings.bundle）是同一个键，人在那里改了，回到应用时就照新的。
@MainActor
final class ServerStore {
    enum Reading: Equatable {
        case valid(ServerConfiguration)
        /// 人填的认不出来：照原样带着，打不开的那一页上给他看。
        case invalid(String)
    }

    static let serverKey = "server_domain"
    private static let lastPageKey = "last_page"

    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        defaults.register(defaults: [Self.serverKey: ServerConfiguration.defaultDomain])
    }

    func read() -> Reading {
        let value = defaults.string(forKey: Self.serverKey) ?? ServerConfiguration.defaultDomain
        if value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return .valid(.standard) }
        return ServerConfiguration(validating: value).map(Reading.valid) ?? .invalid(value)
    }

    func save(_ server: ServerConfiguration) {
        defaults.set(server.storedValue, forKey: Self.serverKey)
        defaults.removeObject(forKey: Self.lastPageKey)
    }

    /// 冷启动时从哪一页开始：上次记下的、还是这台服务器网页端的页面，否则是首页。
    func startPage(for server: ServerConfiguration) -> URL {
        guard
            let stored = defaults.string(forKey: Self.lastPageKey),
            let url = URL(string: stored),
            let page = LastPage.restorable(url, on: server)
        else { return server.appURL }
        return page
    }

    func rememberPage(_ url: URL?, on server: ServerConfiguration) {
        guard let url, let page = LastPage.restorable(url, on: server) else { return }
        defaults.set(page.absoluteString, forKey: Self.lastPageKey)
    }
}

/// 记下来的那一页只留网页端域名下的，去掉 `#` 后面（邀请链接的秘密在那里），带登录回调参数的不记。
enum LastPage {
    private static let callbackParameters: Set<String> = ["code", "state", "session_state", "kc_action", "error"]

    static func restorable(_ url: URL, on server: ServerConfiguration) -> URL? {
        guard server.isAppPage(url), var components = URLComponents(url: url, resolvingAgainstBaseURL: false) else {
            return nil
        }
        components.fragment = nil
        let names = Set(components.queryItems?.map { $0.name.lowercased() } ?? [])
        guard names.isDisjoint(with: callbackParameters) else { return nil }
        let path = components.path.lowercased()
        guard !path.hasPrefix("/auth"), !path.contains("callback"), !path.hasPrefix("/join") else { return nil }
        return components.url
    }
}
