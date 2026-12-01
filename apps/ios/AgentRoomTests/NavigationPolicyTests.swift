import Foundation
import Testing

@testable import AgentRoom

struct NavigationPolicyTests {
    private let policy = NavigationPolicy(server: .standard)

    private func decide(_ address: String, mainFrame: Bool = true, download: Bool = false) -> NavigationDecision {
        policy.decide(url: URL(string: address), targetsMainFrame: mainFrame, shouldPerformDownload: download)
    }

    @Test(arguments: [
        "https://app.agentroom.chat/rooms",
        "https://id.agentroom.chat/realms/agent-room/login-actions/authenticate",
        "https://matrix.agentroom.chat/_matrix/client/v3/login/sso/redirect",
        "https://agentroom.chat/r/abc",
        "about:blank",
    ])
    func staysInTheAppOnItsOwnServer(address: String) {
        #expect(decide(address) == .allow)
    }

    @Test func opensOtherSitesInSafari() throws {
        let url = try #require(URL(string: "https://github.com/rainyflash/agent-room"))
        #expect(decide(url.absoluteString) == .openInBrowser(url))
        let insecure = try #require(URL(string: "http://app.agentroom.chat/"))
        #expect(decide(insecure.absoluteString) == .openInBrowser(insecure))
    }

    @Test func letsSubframesLoad() {
        #expect(decide("https://example.com/embed", mainFrame: false) == .allow)
        #expect(decide("blob:https://app.agentroom.chat/1", mainFrame: false) == .allow)
    }

    @Test func downloadsFilesThePageSaves() {
        #expect(decide("blob:https://app.agentroom.chat/1234") == .download)
        #expect(decide("data:text/plain;base64,aGk=") == .download)
        #expect(decide("https://app.agentroom.chat/file", download: true) == .download)
    }

    @Test func handsMailAndPhoneToTheSystem() throws {
        let mail = try #require(URL(string: "mailto:someone@example.com"))
        #expect(decide(mail.absoluteString) == .openInSystem(mail))
        let phone = try #require(URL(string: "tel:+10000000000"))
        #expect(decide(phone.absoluteString) == .openInSystem(phone))
    }

    @Test(arguments: ["javascript:alert(1)", "agent-room://auth/callback", "itms-apps://example", "file:///etc/hosts"])
    func refusesOtherSchemes(address: String) {
        #expect(decide(address) == .cancel)
        #expect(policy.decideNewWindow(url: URL(string: address)) == .cancel)
    }

    @Test func opensEveryNewWindowInSafari() throws {
        let guide = try #require(URL(string: "https://agentroom.chat/guides/"))
        #expect(policy.decideNewWindow(url: guide) == .openInBrowser(guide))
        let external = try #require(URL(string: "https://example.com/"))
        #expect(policy.decideNewWindow(url: external) == .openInBrowser(external))
        #expect(policy.decideNewWindow(url: nil) == .cancel)
    }
}
