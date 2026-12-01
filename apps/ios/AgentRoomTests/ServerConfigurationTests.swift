import Foundation
import Testing

@testable import AgentRoom

struct ServerConfigurationTests {
    @Test(arguments: [
        ("agentroom.chat", "agentroom.chat", nil as Int?),
        ("  AgentRoom.Chat \n", "agentroom.chat", nil),
        ("app.agentroom.chat", "agentroom.chat", nil),
        ("https://app.room.example.com/rooms?x=1#y", "room.example.com", nil),
        ("room.example.com:8443", "room.example.com", 8443),
        ("https://room.example.com:443", "room.example.com", nil),
        ("agentroom.chat.", "agentroom.chat", nil),
    ])
    func readsTheWaysPeopleWriteIt(input: String, domain: String, port: Int?) throws {
        let server = try #require(ServerConfiguration(validating: input))
        #expect(server.domain == domain)
        #expect(server.port == port)
    }

    @Test(arguments: [
        "",
        "   ",
        "http://agentroom.chat",
        "ftp://agentroom.chat",
        "localhost",
        "app.",
        "192.168.1.10",
        "-bad.example.com",
        "bad-.example.com",
        "under_score.example.com",
        "user:secret@agentroom.chat",
        "agentroom.chat:0",
        "agentroom.chat:70000",
    ])
    func refusesWhatItCannotOpen(input: String) {
        #expect(ServerConfiguration(validating: input) == nil)
    }

    @Test func opensTheWebAppSubdomain() throws {
        #expect(ServerConfiguration.standard.appURL.absoluteString == "https://app.agentroom.chat/")
        let custom = try #require(ServerConfiguration(validating: "room.example.com:8443"))
        #expect(custom.appURL.absoluteString == "https://app.room.example.com:8443/")
        #expect(custom.storedValue == "room.example.com:8443")
    }

    @Test func ownsTheDomainAndItsSubdomainsOnly() throws {
        let server = ServerConfiguration.standard
        #expect(server.owns(try #require(URL(string: "https://agentroom.chat/r/abc"))))
        #expect(server.owns(try #require(URL(string: "https://id.agentroom.chat/realms/x"))))
        #expect(server.owns(try #require(URL(string: "https://APP.agentroom.chat/rooms"))))
        #expect(!server.owns(try #require(URL(string: "http://app.agentroom.chat/"))))
        #expect(!server.owns(try #require(URL(string: "https://evilagentroom.chat/"))))
        #expect(!server.owns(try #require(URL(string: "https://agentroom.chat.evil.example/"))))
        #expect(!server.owns(try #require(URL(string: "https://app.agentroom.chat:8443/"))))
    }

    @Test func checksThePortOfSelfHostedServers() throws {
        let server = try #require(ServerConfiguration(validating: "room.example.com:8443"))
        #expect(server.owns(try #require(URL(string: "https://app.room.example.com:8443/"))))
        #expect(!server.owns(try #require(URL(string: "https://app.room.example.com/"))))
    }
}

struct LastPageTests {
    private let server = ServerConfiguration.standard

    @Test func keepsWebAppPagesWithoutTheFragment() throws {
        let url = try #require(URL(string: "https://app.agentroom.chat/lobby/abc?view=agents#secret"))
        #expect(LastPage.restorable(url, on: server)?.absoluteString == "https://app.agentroom.chat/lobby/abc?view=agents")
    }

    @Test(arguments: [
        "https://id.agentroom.chat/realms/agent-room/protocol/openid-connect/auth",
        "https://agentroom.chat/r/abc",
        "https://app.agentroom.chat/auth/callback",
        "https://app.agentroom.chat/?code=abc&state=xyz",
        "https://app.agentroom.chat/join#invite-secret",
        "https://example.com/",
    ])
    func skipsSignInAndInvitePages(address: String) throws {
        #expect(LastPage.restorable(try #require(URL(string: address)), on: server) == nil)
    }
}
