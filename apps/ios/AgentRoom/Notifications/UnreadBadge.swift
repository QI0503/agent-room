import Foundation

/// 网页把“对话在眼前、窗口却不在前台时来的条数”写在标题前面（`use-unread-title.ts`：`(3) Agent Room`，
/// 超过 99 写 `(99+)`）。外壳照它设应用图标的角标。
enum UnreadBadge {
    static func count(inTitle title: String?) -> Int {
        guard let title, title.hasPrefix("("), let close = title.firstIndex(of: ")") else { return 0 }
        var inside = title[title.index(after: title.startIndex)..<close]
        if inside.hasSuffix("+") { inside = inside.dropLast() }
        guard !inside.isEmpty, inside.count <= 4, inside.allSatisfy(\.isASCII), let value = Int(inside) else {
            return 0
        }
        let rest = title[title.index(after: close)...]
        guard rest.hasPrefix(" ") else { return 0 }
        return max(value, 0)
    }
}
