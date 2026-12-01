import Foundation

/// 外壳连的是哪一台 Agent Room。只记基础域名，其余地址照部署的约定推出来：
/// 网页在 `app.<域名>`，控制面、聊天服务器、身份服务也都在它下面（docs/self-hosting.md 的 DNS 一节）。
struct ServerConfiguration: Equatable, Sendable {
    static let defaultDomain = "agentroom.chat"
    static let standard = ServerConfiguration(trustedDomain: defaultDomain, port: nil)

    /// 小写的基础域名，比如 `agentroom.chat`、`room.example.com`。
    let domain: String
    /// 不是 443 时才有（自托管测试用）。
    let port: Int?

    private init(trustedDomain: String, port: Int?) {
        self.domain = trustedDomain
        self.port = port
    }

    /// 认人填的几种写法：`room.example.com`、`app.room.example.com`、`https://app.room.example.com/rooms`。
    /// 只认 https；认不出来回 nil。
    init?(validating input: String) {
        let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, trimmed.count <= 300 else { return nil }
        let withScheme = trimmed.contains("://") ? trimmed : "https://\(trimmed)"
        guard
            let components = URLComponents(string: withScheme),
            components.scheme?.lowercased() == "https",
            components.user == nil,
            components.password == nil,
            var host = components.host?.lowercased(),
            !host.isEmpty
        else { return nil }
        if host.hasSuffix(".") { host.removeLast() }
        if host.hasPrefix("app.") { host.removeFirst(4) }
        guard Self.isHostname(host) else { return nil }
        let port: Int?
        switch components.port {
        case nil, 443: port = nil
        case let value? where (1...65_535).contains(value): port = value
        default: return nil
        }
        self.init(trustedDomain: host, port: port)
    }

    /// 网页端的地址。
    var appURL: URL {
        var components = URLComponents()
        components.scheme = "https"
        components.host = "app.\(domain)"
        components.port = port
        components.path = "/"
        return components.url!
    }

    /// 存起来、显示给人看的写法。
    var storedValue: String {
        port.map { "\(domain):\($0)" } ?? domain
    }

    var isStandard: Bool { self == .standard }

    /// 这个地址是不是这台服务器的：基础域名本身或它下面的子域名，端口也要对得上，只认 https。
    func owns(_ url: URL) -> Bool {
        guard url.scheme?.lowercased() == "https", let host = url.host?.lowercased() else { return false }
        return ownsHost(host) && Self.effectivePort(of: url) == (port ?? 443)
    }

    func ownsHost(_ host: String) -> Bool {
        var host = host.lowercased()
        if host.hasSuffix(".") { host.removeLast() }
        return host == domain || host.hasSuffix(".\(domain)")
    }

    /// 网页端那个域名下的地址（`app.<域名>`）。
    func isAppPage(_ url: URL) -> Bool {
        owns(url) && url.host?.lowercased() == "app.\(domain)"
    }

    private static func effectivePort(of url: URL) -> Int {
        url.port ?? 443
    }

    /// 至少两段，每段 1 到 63 个字母、数字或连字符，不以连字符开头结尾，最后一段不是纯数字（不收 IP 地址）。
    private static func isHostname(_ host: String) -> Bool {
        guard host.count <= 253 else { return false }
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2, let last = labels.last, !last.allSatisfy(\.isNumber) else { return false }
        return labels.allSatisfy { label in
            guard (1...63).contains(label.count), label.first != "-", label.last != "-" else { return false }
            return label.allSatisfy { character in
                character.isASCII && (character.isLetter || character.isNumber || character == "-")
            }
        }
    }
}
