import Foundation

/// 页面要去哪儿时怎么办。只看地址，不碰 WebKit，单元测试直接测它。
enum NavigationDecision: Equatable {
    /// 留在应用的网页里。
    case allow
    /// 交给 `WKDownload` 存下来。
    case download
    /// 在应用里的 Safari 页里打开（`SFSafariViewController`）。
    case openInBrowser(URL)
    /// 交给系统（写邮件、打电话）。
    case openInSystem(URL)
    /// 不去。
    case cancel
}

struct NavigationPolicy {
    let server: ServerConfiguration

    /// 交给系统的协议。别的协议一律不开：交给系统等于让一条消息在手机上拉起别的应用。
    private static let systemSchemes: Set<String> = ["mailto", "tel", "sms", "facetime"]

    /// 主框架或子框架要换地址时。
    func decide(url: URL?, targetsMainFrame: Bool, shouldPerformDownload: Bool) -> NavigationDecision {
        guard let url, let scheme = url.scheme?.lowercased() else { return .cancel }
        if shouldPerformDownload { return .download }
        switch scheme {
        case "about":
            return .allow
        case "blob", "data":
            // 主框架换成一份内容只会是人要存它；子框架里的照常显示。
            return targetsMainFrame ? .download : .allow
        case "https", "http":
            guard targetsMainFrame else { return .allow }
            return server.owns(url) ? .allow : .openInBrowser(url)
        default:
            return Self.systemSchemes.contains(scheme) ? .openInSystem(url) : .cancel
        }
    }

    /// 页面要开新窗口时（`target="_blank"`、`window.open`）：网页里没有要在应用里开新窗口的地方，
    /// 网址都在 Safari 页里开，不打断这里的网页。
    func decideNewWindow(url: URL?) -> NavigationDecision {
        guard let url, let scheme = url.scheme?.lowercased() else { return .cancel }
        switch scheme {
        case "https", "http":
            return .openInBrowser(url)
        default:
            return Self.systemSchemes.contains(scheme) ? .openInSystem(url) : .cancel
        }
    }
}
