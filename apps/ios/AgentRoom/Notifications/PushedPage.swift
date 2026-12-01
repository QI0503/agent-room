import Foundation

/// 点了推送以后打开哪一页：通知扩展放进 `userInfo["path"]` 的网页路径，拼在 `https://app.<域名>` 后面。
/// 只认这台服务器网页端的页面，规矩和“回到上次的页面”一样（`LastPage.restorable`），另外不许带 `#`。
enum PushedPage {
    static func url(forPath path: String, on server: ServerConfiguration) -> URL? {
        guard
            PushField.path(path) != nil,
            let relative = URLComponents(string: path),
            relative.scheme == nil, relative.host == nil, relative.fragment == nil,
            var components = URLComponents(url: server.appURL, resolvingAgainstBaseURL: false)
        else { return nil }
        components.percentEncodedPath = relative.percentEncodedPath
        components.percentEncodedQuery = relative.percentEncodedQuery
        guard let url = components.url, server.isAppPage(url) else { return nil }
        return LastPage.restorable(url, on: server)
    }
}
