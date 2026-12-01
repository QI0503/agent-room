import SafariServices
import SwiftUI
import UIKit
import WebKit

/// 整个应用就是这一页：一个打开网页端的 `WKWebView`，加上打开前的封面、打不开时的那一页和换服务器。
@MainActor
final class ShellViewController: UIViewController {
    private enum Overlay {
        case cover
        case failure(ConnectionFailure)
    }

    private let store: ServerStore
    private let notifications: NotificationBridge
    private let push: PushRegistrar
    private let files = FileHandoff()
    private var reading: ServerStore.Reading
    private var server: ServerConfiguration
    private var policy: NavigationPolicy { NavigationPolicy(server: server) }
    private lazy var bridge = ScriptBridge(server: server)

    private var webView: WKWebView?
    private var titleObservation: NSKeyValueObservation?
    private var permission = "default"
    private var loadedOnce = false
    /// 点了推送、网页还没开始加载时，先从这一页开始。
    private var pushedStartPage: URL?

    private let bottomFill = UIView()
    private var overlayHost: UIViewController?
    private var coverShowing = false
    private var topColor: EdgeColor?
    private var bottomColor: EdgeColor?
    private var backgroundTask: UIBackgroundTaskIdentifier = .invalid

    init(store: ServerStore, notifications: NotificationBridge, push: PushRegistrar) {
        self.store = store
        self.notifications = notifications
        self.push = push
        let reading = store.read()
        self.reading = reading
        if case let .valid(server) = reading {
            self.server = server
        } else {
            self.server = .standard
        }
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    override var preferredStatusBarStyle: UIStatusBarStyle {
        guard let topColor else { return .default }
        return topColor.prefersLightContent ? .lightContent : .darkContent
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = UIColor(named: "LaunchBackground")
        bottomFill.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(bottomFill)
        NSLayoutConstraint.activate([
            bottomFill.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            bottomFill.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            bottomFill.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            bottomFill.topAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
        ])
        files.presenter = self
        bridge.delegate = self
        notifications.onClick = { [weak self] id in self?.notificationClicked(id) }
        notifications.onOpenPage = { [weak self] path in self?.openPushedPage(path) }
        notifications.deliverPendingPage()
        push.onChange = { [weak self] in self?.announcePushChange() }
        show(.cover)
        Task {
            permission = await notifications.permission()
            start()
        }
    }

    // MARK: - 打开网页

    private func start() {
        guard case .valid = reading else {
            if case let .invalid(value) = reading { show(.failure(.invalidServer(value))) }
            return
        }
        let webView = makeWebView()
        self.webView = webView
        let first = pushedStartPage ?? store.startPage(for: server)
        pushedStartPage = nil
        webView.load(URLRequest(url: first))
    }

    private func makeWebView() -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .default()
        configuration.applicationNameForUserAgent = Self.userAgentSuffix
        configuration.allowsInlineMediaPlayback = true
        configuration.dataDetectorTypes = []
        configuration.userContentController.addScriptMessageHandler(
            WeakScriptMessageHandler(bridge),
            contentWorld: .page,
            name: ScriptBridge.handlerName
        )
        installUserScript(on: configuration.userContentController)

        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.translatesAutoresizingMaskIntoConstraints = false
        webView.navigationDelegate = self
        webView.uiDelegate = self
        // 不开左滑返回：登录走过身份服务和回调地址，滑回去会落在“这次登录没有完成”上；网页自己有返回。
        webView.allowsBackForwardNavigationGestures = false
        webView.allowsLinkPreview = false
        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.backgroundColor = .clear
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        #if DEBUG
            webView.isInspectable = true
        #endif

        view.insertSubview(webView, belowSubview: bottomFill)
        NSLayoutConstraint.activate([
            webView.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor),
            webView.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor),
            webView.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor),
            webView.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
        ])
        titleObservation = webView.observe(\.title, options: [.initial, .new]) { [weak self] webView, _ in
            MainActor.assumeIsolated {
                self?.notifications.updateBadge(fromTitle: webView.title)
            }
        }
        return webView
    }

    /// 脚本里的通知权限是加载时写进去的：权限变了要换一份，之后加载的页面才拿到新的。
    private func installUserScript(on controller: WKUserContentController) {
        controller.removeAllUserScripts()
        controller.addUserScript(
            WKUserScript(
                source: Self.bridgeSource(permission: permission),
                injectionTime: .atDocumentStart,
                forMainFrameOnly: true,
                in: .page
            )
        )
    }

    private func reload() {
        guard let webView else {
            start()
            return
        }
        show(.cover)
        if let url = webView.url, server.owns(url) {
            webView.reload()
        } else {
            webView.load(URLRequest(url: store.startPage(for: server)))
        }
    }

    private func switchServer(to newServer: ServerConfiguration) {
        store.save(newServer)
        reading = .valid(newServer)
        server = newServer
        bridge.server = newServer
        loadedOnce = false
        topColor = nil
        bottomColor = nil
        applyEdgeColors()
        show(.cover)
        if let webView {
            webView.load(URLRequest(url: newServer.appURL))
        } else {
            start()
        }
    }

    // MARK: - 封面和打不开的那一页

    private func show(_ overlay: Overlay?) {
        overlayHost?.willMove(toParent: nil)
        overlayHost?.view.removeFromSuperview()
        overlayHost?.removeFromParent()
        overlayHost = nil
        coverShowing = false
        guard let overlay else { return }
        let host: UIViewController
        switch overlay {
        case .cover:
            host = UIHostingController(rootView: LaunchCoverView())
            coverShowing = true
        case let .failure(failure):
            host = UIHostingController(
                rootView: ConnectionErrorView(
                    failure: failure,
                    retry: { [weak self] in self?.retry() },
                    changeServer: { [weak self] in self?.presentServerSettings() }
                )
            )
        }
        host.view.translatesAutoresizingMaskIntoConstraints = false
        host.view.backgroundColor = UIColor(named: "LaunchBackground")
        addChild(host)
        view.addSubview(host.view)
        NSLayoutConstraint.activate([
            host.view.topAnchor.constraint(equalTo: view.topAnchor),
            host.view.bottomAnchor.constraint(equalTo: view.bottomAnchor),
            host.view.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            host.view.trailingAnchor.constraint(equalTo: view.trailingAnchor),
        ])
        host.didMove(toParent: self)
        overlayHost = host
    }

    private func retry() {
        reading = store.read()
        if case let .valid(current) = reading, current != server {
            switchServer(to: current)
        } else {
            reload()
        }
    }

    private func presentServerSettings() {
        let current: String
        switch reading {
        case let .valid(server): current = server.storedValue
        case let .invalid(value): current = value
        }
        let settings = UIHostingController(
            rootView: ServerSettingsView(
                initialValue: current,
                onSave: { [weak self] server in
                    self?.dismiss(animated: true)
                    self?.switchServer(to: server)
                },
                onCancel: { [weak self] in self?.dismiss(animated: true) }
            )
        )
        present(settings, animated: true)
    }

    // MARK: - 颜色

    private func applyEdgeColors() {
        let fallback = UIColor(named: "LaunchBackground")
        view.backgroundColor = topColor?.uiColor ?? fallback
        bottomFill.backgroundColor = bottomColor?.uiColor ?? topColor?.uiColor ?? fallback
        setNeedsStatusBarAppearanceUpdate()
    }

    // MARK: - 应用前后台

    func sceneBecameActive() {
        notifications.clearDelivered()
        notifications.resetBadge(title: webView?.title)
        Task {
            let latest = await notifications.permission()
            updatePermission(latest)
        }
        let latest = store.read()
        if latest != reading {
            reading = latest
            switch latest {
            case let .valid(server) where server != self.server: switchServer(to: server)
            case let .invalid(value): show(.failure(.invalidServer(value)))
            default: break
            }
        }
        notifications.deliverPendingClick()
    }

    /// 退到后台：记下这一页，再要一段后台时间，让正在同步的消息落下来、该弹的通知弹出来。
    func sceneEnteredBackground() {
        store.rememberPage(webView?.url, on: server)
        guard backgroundTask == .invalid else { return }
        backgroundTask = UIApplication.shared.beginBackgroundTask(withName: "agent-room.sync") { [weak self] in
            MainActor.assumeIsolated { self?.endBackgroundTask() }
        }
    }

    func sceneWillEnterForeground() {
        endBackgroundTask()
    }

    private func endBackgroundTask() {
        guard backgroundTask != .invalid else { return }
        UIApplication.shared.endBackgroundTask(backgroundTask)
        backgroundTask = .invalid
    }

    private func updatePermission(_ value: String) {
        guard value != permission else { return }
        permission = value
        if let controller = webView?.configuration.userContentController { installUserScript(on: controller) }
        webView?.evaluateJavaScript(
            "window.__agentRoomNative?.setNotificationPermission(\(Self.jsonString(value)))",
            in: nil,
            in: .page
        )
    }

    /// 点了推送：在网页里打开那一页（只认这台服务器网页端的页面）。
    private func openPushedPage(_ path: String) {
        guard case .valid = reading, let url = PushedPage.url(forPath: path, on: server) else { return }
        guard let webView else {
            pushedStartPage = url
            return
        }
        // 打不开的那一页还挡着时换回封面，加载好了封面自己撤掉。
        if overlayHost != nil, !coverShowing { show(.cover) }
        webView.load(URLRequest(url: url))
    }

    /// APNs 令牌变了：页面上发 `agentroom:push-changed`，网页重新登记。页面还没加载好就等它加载好。
    private func announcePushChange() {
        guard loadedOnce, let webView, push.takeChange() else { return }
        webView.evaluateJavaScript(
            "window.dispatchEvent(new Event('agentroom:push-changed'))",
            in: nil,
            in: .page
        )
    }

    private func notificationClicked(_ id: String) {
        guard let webView, loadedOnce else { return }
        webView.evaluateJavaScript(
            "window.__agentRoomNative?.notificationClicked(\(Self.jsonString(id)))",
            in: nil,
            in: .page
        )
    }

    // MARK: - 打开外面的地址

    private func perform(_ decision: NavigationDecision) {
        switch decision {
        case let .openInBrowser(url):
            openInBrowser(url)
        case let .openInSystem(url):
            UIApplication.shared.open(url)
        case .allow, .download, .cancel:
            break
        }
    }

    private func openInBrowser(_ url: URL) {
        guard ["http", "https"].contains(url.scheme?.lowercased() ?? "") else { return }
        let safari = SFSafariViewController(url: url)
        safari.dismissButtonStyle = .close
        var top: UIViewController = self
        while let presented = top.presentedViewController { top = presented }
        top.present(safari, animated: true)
    }

    // MARK: - 注入的脚本

    private static let userAgentSuffix: String = {
        let system = UIDevice.current.systemVersion.split(separator: ".").prefix(2).joined(separator: ".")
        return "Version/\(system) Mobile/15E148 Safari/604.1 AgentRoomiOS/\(appVersion)"
    }()

    private static var appVersion: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0"
    }

    private static let bridgeTemplate: String = {
        guard
            let url = Bundle.main.url(forResource: "NativeBridge", withExtension: "js"),
            let source = try? String(contentsOf: url, encoding: .utf8)
        else { fatalError("NativeBridge.js is missing from the app bundle") }
        return source
    }()

    private static func bridgeSource(permission: String) -> String {
        #if DEBUG
            let debug = "true"
        #else
            let debug = "false"
        #endif
        return bridgeTemplate
            .replacingOccurrences(of: "__AGENT_ROOM_VERSION__", with: jsonString(appVersion))
            .replacingOccurrences(of: "__AGENT_ROOM_PERMISSION__", with: jsonString(permission))
            .replacingOccurrences(of: "__AGENT_ROOM_DEBUG__", with: debug)
    }

    private static func jsonString(_ value: String) -> String {
        guard
            let data = try? JSONSerialization.data(withJSONObject: [value]),
            let array = String(data: data, encoding: .utf8)
        else { return "\"\"" }
        return String(array.dropFirst().dropLast())
    }
}

// MARK: - WKNavigationDelegate

extension ShellViewController: WKNavigationDelegate {
    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        preferences: WKWebpagePreferences,
        decisionHandler: @escaping @MainActor @Sendable (WKNavigationActionPolicy, WKWebpagePreferences) -> Void
    ) {
        let decision = policy.decide(
            url: navigationAction.request.url,
            targetsMainFrame: navigationAction.targetFrame?.isMainFrame ?? true,
            shouldPerformDownload: navigationAction.shouldPerformDownload
        )
        switch decision {
        case .allow:
            decisionHandler(.allow, preferences)
        case .download:
            decisionHandler(.download, preferences)
        case .openInBrowser, .openInSystem, .cancel:
            // 主框架要去外面就替它在 Safari 页里开；子框架（嵌在页面里的）只有人点了才开，
            // 不让页面里嵌的东西自己拉起电话、短信。
            let mainFrame = navigationAction.targetFrame?.isMainFrame ?? true
            if mainFrame || navigationAction.navigationType == .linkActivated {
                perform(decision)
            }
            decisionHandler(.cancel, preferences)
        }
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationResponse: WKNavigationResponse,
        decisionHandler: @escaping @MainActor @Sendable (WKNavigationResponsePolicy) -> Void
    ) {
        if !navigationResponse.canShowMIMEType || Self.isAttachment(navigationResponse.response) {
            decisionHandler(.download)
        } else {
            decisionHandler(.allow)
        }
    }

    func webView(_ webView: WKWebView, navigationAction: WKNavigationAction, didBecome download: WKDownload) {
        download.delegate = files
    }

    func webView(_ webView: WKWebView, navigationResponse: WKNavigationResponse, didBecome download: WKDownload) {
        download.delegate = files
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        loadedOnce = true
        if coverShowing { show(nil) }
        notifications.deliverPendingClick()
        announcePushChange()
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) {
        handleFailure(error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) {
        handleFailure(error)
    }

    /// 系统内存紧张时会收掉网页进程，留下白屏：重新加载。
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        reload()
    }

    private func handleFailure(_ error: any Error) {
        let error = error as NSError
        // 被策略拦下、变成下载、换了一次加载都不算打不开。
        let ignored: [(String, Int)] = [
            (NSURLErrorDomain, NSURLErrorCancelled),
            ("WebKitErrorDomain", 102),
            ("WebKitErrorDomain", 204),
        ]
        guard !ignored.contains(where: { $0.0 == error.domain && $0.1 == error.code }) else { return }
        // 网页已经开着、人在用时，后来的加载失败交给网页自己说（它有离线提示）；
        // 封面还挡着（第一次打开、重新加载）就换成打不开的那一页，别让封面一直挂着。
        guard coverShowing || !loadedOnce else { return }
        show(.failure(.unreachable(error.localizedDescription)))
    }

    private static func isAttachment(_ response: URLResponse) -> Bool {
        guard let http = response as? HTTPURLResponse,
              let disposition = http.value(forHTTPHeaderField: "Content-Disposition")
        else { return false }
        return disposition.lowercased().hasPrefix("attachment")
    }
}

// MARK: - WKUIDelegate

extension ShellViewController: WKUIDelegate {
    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        perform(policy.decideNewWindow(url: navigationAction.request.url))
        return nil
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping @MainActor @Sendable () -> Void
    ) {
        let alert = UIAlertController(title: nil, message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: String(localized: "OK"), style: .default) { _ in completionHandler() })
        presentPanel(alert, otherwise: completionHandler)
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping @MainActor @Sendable (Bool) -> Void
    ) {
        let alert = UIAlertController(title: nil, message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: String(localized: "Cancel"), style: .cancel) { _ in completionHandler(false) })
        alert.addAction(UIAlertAction(title: String(localized: "OK"), style: .default) { _ in completionHandler(true) })
        presentPanel(alert) { completionHandler(false) }
    }

    private func presentPanel(_ alert: UIAlertController, otherwise: () -> Void) {
        guard presentedViewController == nil, view.window != nil else {
            otherwise()
            return
        }
        present(alert, animated: true)
    }
}

// MARK: - ScriptBridgeDelegate

extension ShellViewController: ScriptBridgeDelegate {
    func bridgeRequestsNotificationPermission() async -> String {
        let answer = await notifications.requestPermission()
        updatePermission(answer)
        return answer
    }

    func bridgeShows(_ note: NotificationNote) {
        notifications.show(note)
    }

    func bridgeCloses(notificationID: String, tag: String) {
        notifications.close(id: notificationID, tag: tag)
    }

    func bridgeShares(_ payload: SharePayload) async -> String {
        await files.share(payload)
    }

    func bridgeRegistersPush() async -> PushRegistration {
        let registration = await push.register()
        // 第一次登记会弹系统的“允许通知”，网页里 `Notification.permission` 跟着换。
        updatePermission(await notifications.permission())
        return registration
    }

    func bridgeReports(top: EdgeColor?, bottom: EdgeColor?) {
        guard top != topColor || bottom != bottomColor else { return }
        topColor = top
        bottomColor = bottom
        applyEdgeColors()
    }
}
