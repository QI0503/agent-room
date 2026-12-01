import CryptoKit
import Foundation

/// 服务器封存的“谁、在哪”（`c`，specs/ios-app/push.md 的“两种明文”）。
/// 字段都查类型、查长度；认不出的字段不管（以后加字段时旧版应用照样解得开）。
struct PushContext: Equatable, Sendable {
    enum Kind: String, Sendable, CaseIterable {
        case mention, reply, everyone, direct, activity, invite

        /// 一条一条推的（找你的那几种）：要事件号、要说话的人。
        var isMessage: Bool {
            switch self {
            case .mention, .reply, .everyone, .direct: true
            case .activity, .invite: false
            }
        }
    }

    static let maxJSONBytes = 4_096
    static let maxNameLength = 200
    static let maxPathLength = 2_048
    static let maxCount = 1_000_000

    let kind: Kind
    let eventId: String?
    let sender: String?
    let room: String
    let parent: String?
    let count: Int?
    let path: String

    init?(json: Data) {
        guard json.count <= Self.maxJSONBytes, let raw = try? JSONDecoder().decode(Raw.self, from: json) else {
            return nil
        }
        guard raw.v == 1, let kind = Kind(rawValue: raw.kind), let path = PushField.path(raw.path) else { return nil }

        let eventId: String?
        switch raw.eventId {
        case nil: eventId = nil
        case let value?:
            guard let valid = PushField.eventID(value) else { return nil }
            eventId = valid
        }
        guard let sender = PushField.optionalName(raw.sender),
              let room = PushField.optionalName(raw.room),
              let parent = PushField.optionalName(raw.parent)
        else { return nil }

        switch kind {
        case .mention, .reply, .everyone, .direct:
            guard eventId != nil, sender.value != nil else { return nil }
            if kind != .direct, room.value == nil { return nil }
        case .activity:
            guard eventId == nil, room.value != nil, let count = raw.count, (1...Self.maxCount).contains(count) else {
                return nil
            }
        case .invite:
            guard sender.value != nil, room.value != nil else { return nil }
        }

        self.kind = kind
        self.eventId = eventId
        self.sender = sender.value
        self.room = room.value ?? ""
        self.parent = parent.value
        self.count = kind == .activity ? raw.count : nil
        self.path = path
    }

    private struct Raw: Decodable {
        let v: Int
        let kind: String
        let eventId: String?
        let sender: String?
        let room: String?
        let parent: String?
        let count: Int?
        let path: String
    }
}

/// 发送方封存的正文（`t`）。手机只认 `eventId` 和 `c` 一样的。
struct PushText: Equatable, Sendable {
    static let maxJSONBytes = 4_096
    /// 发送方截到 280 个字符再加“…”。各家数“字符”的办法不一样（UTF-16、Unicode 标量），按标量数最宽。
    static let maxScalars = 281

    let eventId: String
    let text: String

    init?(json: Data) {
        guard json.count <= Self.maxJSONBytes, let raw = try? JSONDecoder().decode(Raw.self, from: json) else {
            return nil
        }
        guard raw.v == 1, let eventId = PushField.eventID(raw.eventId), raw.text.unicodeScalars.count <= Self.maxScalars
        else { return nil }
        self.eventId = eventId
        self.text = raw.text
    }

    private struct Raw: Decodable {
        let v: Int
        let eventId: String
        let text: String
    }
}

/// 通知上显示的标题和正文（specs/ios-app/push.md 的那张表）。
struct PushAlert: Equatable, Sendable {
    let title: String
    let body: String

    init(title: String, body: String) {
        self.title = title
        self.body = body
    }

    init(context: PushContext, text: PushText?, copy: PushCopy) {
        let sender = context.sender.flatMap(PushField.oneLine)
        let room = Self.roomLabel(context)
        switch context.kind {
        case .mention, .reply, .everyone:
            title = Self.joined([sender, room])
        case .direct:
            title = Self.joined([sender])
        case .activity, .invite:
            title = Self.joined([room])
        }
        // 有 `t`、而且是这一条的，正文就是它。
        if let text, let eventId = context.eventId, text.eventId == eventId, let body = PushField.body(text.text) {
            self.body = body
        } else {
            body = copy.fallback(for: context, sender: sender ?? "")
        }
    }

    /// 子房间写“父房间 / 子房间”。
    static func roomLabel(_ context: PushContext) -> String? {
        guard let room = PushField.oneLine(context.room) else { return nil }
        guard let parent = context.parent.flatMap(PushField.oneLine) else { return room }
        return "\(parent) / \(room)"
    }

    private static func joined(_ parts: [String?]) -> String {
        let present = parts.compactMap { $0 }
        return present.isEmpty ? "Agent Room" : present.joined(separator: " · ")
    }
}

/// 没有 `t` 时的那几句。字在通知扩展的 `Push.xcstrings` 里（中英文），这里只管挑哪一句。
struct PushCopy {
    static let table = "Push"
    let bundle: Bundle
    /// 单复数按读出来的那种语言算（“1 new message”），别按系统地区：地区是日文、法文时也是英文的字。
    let locale: Locale

    init(bundle: Bundle, locale: Locale? = nil) {
        self.bundle = bundle
        self.locale = locale ?? Locale(identifier: bundle.preferredLocalizations.first ?? "en")
    }

    func fallback(for context: PushContext, sender: String) -> String {
        switch context.kind {
        case .mention:
            String(localized: "mentioned you", table: Self.table, bundle: bundle, locale: locale)
        case .reply:
            String(localized: "replied to you", table: Self.table, bundle: bundle, locale: locale)
        case .everyone:
            String(localized: "notified everyone in the room", table: Self.table, bundle: bundle, locale: locale)
        case .direct:
            String(localized: "sent you a message", table: Self.table, bundle: bundle, locale: locale)
        case .activity:
            String(localized: "\(context.count ?? 1) new messages", table: Self.table, bundle: bundle, locale: locale)
        case .invite:
            String(localized: "\(sender) invited you to the room", table: Self.table, bundle: bundle, locale: locale)
        }
    }
}

/// APNs 负载里的 `ar`：解开 `c` 和 `t`、拼出标题和正文。哪一步不对都回 nil，通知扩展照原样交出去。
struct PushNotificationPreview: Equatable, Sendable {
    let alert: PushAlert
    let path: String

    init?(payload: [AnyHashable: Any], key: P256.KeyAgreement.PrivateKey, copy: PushCopy) {
        guard
            let fields = payload["ar"] as? [String: Any],
            (fields["v"] as? NSNumber)?.intValue == 1,
            let sealedContext = fields["c"] as? String,
            let contextJSON = try? PushPreview.open(sealedContext, with: key),
            let context = PushContext(json: contextJSON)
        else { return nil }
        let text = (fields["t"] as? String)
            .flatMap { try? PushPreview.open($0, with: key) }
            .flatMap(PushText.init(json:))
        alert = PushAlert(context: context, text: text, copy: copy)
        path = context.path
    }
}

/// 字段的规矩，解 `c`、`t` 和拼字时共用。
enum PushField {
    /// 能不填的字段：`value` 是 nil 就是没填；整个回 nil 是填错了。
    struct Checked<Value> {
        let value: Value?
    }

    /// Matrix 事件号：`$` 开头，不带空白和控制字符，最多 255 字节。
    static func eventID(_ value: String) -> String? {
        guard
            value.hasPrefix("$"),
            (2...255).contains(value.utf8.count),
            value.unicodeScalars.allSatisfy({ !$0.properties.isWhitespace && $0.properties.generalCategory != .control })
        else { return nil }
        return value
    }

    /// 名字（人、Agent、房间）：没有、`null`、空的都当没有；太长的整条不要。
    static func optionalName(_ value: String?) -> Checked<String>? {
        guard let value else { return Checked(value: nil) }
        guard value.count <= PushContext.maxNameLength else { return nil }
        return Checked(value: oneLine(value))
    }

    /// 网页路径：`/` 开头（不是 `//`），不带 `#`、反斜杠、空白和控制字符。点了以后外壳还要再核对一遍是不是这台服务器的网页。
    static func path(_ value: String) -> String? {
        guard
            (1...PushContext.maxPathLength).contains(value.utf8.count),
            value.hasPrefix("/"), !value.hasPrefix("//"),
            value.unicodeScalars.allSatisfy({ scalar in
                scalar.value > 0x20 && scalar.value != 0x7F && scalar != "#" && scalar != "\\"
                    && !scalar.properties.isWhitespace && scalar.properties.generalCategory != .control
            })
        else { return nil }
        return value
    }

    /// 标题里的名字压成一行；空的回 nil。
    static func oneLine(_ value: String) -> String? {
        let scalars = value.unicodeScalars.map { scalar -> Unicode.Scalar in
            isControl(scalar) || scalar.properties.isWhitespace ? " " : scalar
        }
        let line = String(String.UnicodeScalarView(scalars)).trimmingCharacters(in: .whitespaces)
        return line.isEmpty ? nil : line
    }

    /// 正文留着换行，别的控制字符换成空格；空的回 nil。
    static func body(_ value: String) -> String? {
        let normalized = value.replacingOccurrences(of: "\r\n", with: "\n")
        let scalars = normalized.unicodeScalars.map { scalar -> Unicode.Scalar in
            scalar == "\n" || !isControl(scalar) ? scalar : " "
        }
        let text = String(String.UnicodeScalarView(scalars)).trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? nil : text
    }

    /// 控制字符、换行分隔符，和能把一行字倒过来显示的方向控制符（拿来冒充名字）。
    /// 别的格式字符留着：表情里的零宽连接符就是。
    private static func isControl(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.properties.generalCategory {
        case .control, .lineSeparator, .paragraphSeparator: return true
        default: return (0x202A...0x202E).contains(scalar.value) || (0x2066...0x2069).contains(scalar.value)
        }
    }
}
