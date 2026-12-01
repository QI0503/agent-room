import UIKit
import WebKit

/// 网页要存的文件（`<a download>`）和要分享的东西都交给系统分享面板：人在那里存到“文件”、相册或者发给别人。
/// 文件先放进临时目录，每次启动清一遍。
@MainActor
final class FileHandoff: NSObject {
    weak var presenter: UIViewController?
    private var destinations: [ObjectIdentifier: URL] = [:]

    private static var root: URL {
        FileManager.default.temporaryDirectory.appendingPathComponent("handoff", isDirectory: true)
    }

    static func removeLeftovers() {
        try? FileManager.default.removeItem(at: root)
    }

    /// 分享：写好文件，弹面板，等人分享完或者关掉。回答注入脚本认的 `shared`、`canceled`、`failed`。
    func share(_ payload: SharePayload) async -> String {
        guard presenter != nil else { return "failed" }
        var items: [Any] = []
        if !payload.text.isEmpty { items.append(payload.text) }
        if let url = payload.url { items.append(url) }
        do {
            let folder = try Self.freshFolder()
            for file in payload.files {
                let url = folder.appendingPathComponent(Self.safeFileName(file.name))
                try file.data.write(to: url, options: .completeFileProtection)
                items.append(url)
            }
        } catch {
            return "failed"
        }
        if items.isEmpty, !payload.title.isEmpty { items.append(payload.title) }
        return await present(items) ? "shared" : "canceled"
    }

    @discardableResult
    private func present(_ items: [Any]) async -> Bool {
        guard let presenter, !items.isEmpty else { return false }
        return await withCheckedContinuation { continuation in
            let sheet = UIActivityViewController(activityItems: items, applicationActivities: nil)
            sheet.completionWithItemsHandler = { _, completed, _, _ in
                continuation.resume(returning: completed)
            }
            if let popover = sheet.popoverPresentationController {
                popover.sourceView = presenter.view
                popover.sourceRect = CGRect(x: presenter.view.bounds.midX, y: presenter.view.bounds.midY, width: 1, height: 1)
                popover.permittedArrowDirections = []
            }
            Self.topmost(from: presenter).present(sheet, animated: true)
        }
    }

    private func failed() {
        guard let presenter else { return }
        let alert = UIAlertController(
            title: String(localized: "Couldn't save the file"),
            message: String(localized: "Try again in a moment."),
            preferredStyle: .alert
        )
        alert.addAction(UIAlertAction(title: String(localized: "OK"), style: .default))
        Self.topmost(from: presenter).present(alert, animated: true)
    }

    private static func topmost(from controller: UIViewController) -> UIViewController {
        var top = controller
        while let presented = top.presentedViewController, !presented.isBeingDismissed { top = presented }
        return top
    }

    private static func freshFolder() throws -> URL {
        let folder = root.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        return folder
    }

    /// 文件名只留一层，去掉路径分隔和控制字符，太长的截短。
    nonisolated static func safeFileName(_ name: String) -> String {
        let forbidden = CharacterSet(charactersIn: "/\\:").union(.controlCharacters).union(.newlines)
        var cleaned = String(name.unicodeScalars.filter { !forbidden.contains($0) })
            .trimmingCharacters(in: .whitespacesAndNewlines)
        while cleaned.hasPrefix(".") { cleaned.removeFirst() }
        if cleaned.count > 120 {
            let ext = (cleaned as NSString).pathExtension
            let stem = (cleaned as NSString).deletingPathExtension
            let keep = max(1, 120 - ext.count - 1)
            cleaned = ext.isEmpty || ext.count > 16 ? String(cleaned.prefix(120)) : "\(stem.prefix(keep)).\(ext)"
        }
        return cleaned.isEmpty ? "download" : cleaned
    }
}

extension FileHandoff: WKDownloadDelegate {
    func download(
        _ download: WKDownload,
        decideDestinationUsing response: URLResponse,
        suggestedFilename: String,
        completionHandler: @escaping @MainActor @Sendable (URL?) -> Void
    ) {
        do {
            let url = try Self.freshFolder().appendingPathComponent(Self.safeFileName(suggestedFilename))
            destinations[ObjectIdentifier(download)] = url
            completionHandler(url)
        } catch {
            completionHandler(nil)
        }
    }

    func downloadDidFinish(_ download: WKDownload) {
        guard let url = destinations.removeValue(forKey: ObjectIdentifier(download)) else { return }
        Task { await present([url]) }
    }

    func download(_ download: WKDownload, didFailWithError error: any Error, resumeData: Data?) {
        destinations.removeValue(forKey: ObjectIdentifier(download))
        failed()
    }
}
