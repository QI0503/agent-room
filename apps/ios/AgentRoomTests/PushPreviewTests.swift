import CryptoKit
import Foundation
import Testing

@testable import AgentRoom

/// `packages/protocol/fixtures/push-preview-v1.json`：Node 的 WebCrypto 算的，Rust、网页、iOS 都要对得上。
struct PushPreviewVectors: Decodable {
    struct Recipient: Decodable {
        let privateKey: String
        let publicKey: String
    }

    struct Case: Decodable {
        let name: String
        let ephemeralPrivateKey: String
        let ephemeralPublicKey: String
        let nonce: String
        let plaintext: String
        let sealed: String
    }

    struct Tampered: Decodable {
        let name: String
        let sealed: String
    }

    let label: String
    let recipient: Recipient
    let cases: [Case]
    let tampered: [Tampered]

    static func load() throws -> PushPreviewVectors {
        let url = try #require(
            Bundle(for: FixtureBundle.self).url(forResource: "push-preview-v1", withExtension: "json")
        )
        return try JSONDecoder().decode(PushPreviewVectors.self, from: Data(contentsOf: url))
    }

    func recipientKey() throws -> P256.KeyAgreement.PrivateKey {
        try P256.KeyAgreement.PrivateKey(rawRepresentation: try #require(Data(hex: recipient.privateKey)))
    }
}

final class FixtureBundle {}

extension Data {
    init?(hex: String) {
        guard hex.count.isMultiple(of: 2) else { return nil }
        var bytes: [UInt8] = []
        var index = hex.startIndex
        while index < hex.endIndex {
            let next = hex.index(index, offsetBy: 2)
            guard let byte = UInt8(hex[index..<next], radix: 16) else { return nil }
            bytes.append(byte)
            index = next
        }
        self.init(bytes)
    }
}

struct PushPreviewTests {
    @Test func usesTheSameLabelAsTheVectors() throws {
        #expect(String(decoding: PushPreview.label, as: UTF8.self) == (try PushPreviewVectors.load()).label)
    }

    @Test func derivesTheRegisteredPublicKey() throws {
        let vectors = try PushPreviewVectors.load()
        let key = try vectors.recipientKey()
        #expect(PushPreview.publicKeyText(key.publicKey) == vectors.recipient.publicKey)
        #expect(key.publicKey.x963Representation.count == 65)
        #expect(!vectors.recipient.publicKey.contains("="))
    }

    @Test func opensEveryVector() throws {
        let vectors = try PushPreviewVectors.load()
        let key = try vectors.recipientKey()
        #expect(vectors.cases.count >= 2)
        for vector in vectors.cases {
            let plaintext = try PushPreview.open(vector.sealed, with: key)
            #expect(String(decoding: plaintext, as: UTF8.self) == vector.plaintext, "\(vector.name)")
        }
    }

    @Test func sealsExactlyLikeTheVectors() throws {
        let vectors = try PushPreviewVectors.load()
        let recipient = try vectors.recipientKey().publicKey
        for vector in vectors.cases {
            let ephemeral = try P256.KeyAgreement.PrivateKey(
                rawRepresentation: try #require(Data(hex: vector.ephemeralPrivateKey))
            )
            #expect(PushPreview.publicKeyText(ephemeral.publicKey) == vector.ephemeralPublicKey, "\(vector.name)")
            let nonce = try AES.GCM.Nonce(data: try #require(Data(hex: vector.nonce)))
            let sealed = try PushPreview.seal(Data(vector.plaintext.utf8), to: recipient, ephemeral: ephemeral, nonce: nonce)
            #expect(sealed == vector.sealed, "\(vector.name)")
        }
    }

    @Test func refusesEveryTamperedValue() throws {
        let vectors = try PushPreviewVectors.load()
        let key = try vectors.recipientKey()
        #expect(vectors.tampered.count >= 4)
        for vector in vectors.tampered {
            #expect(throws: PushPreview.Failure.self, "\(vector.name)") {
                try PushPreview.open(vector.sealed, with: key)
            }
        }
    }

    @Test func saysWhyItCannotOpen() throws {
        let vectors = try PushPreviewVectors.load()
        let key = try vectors.recipientKey()
        let byName = Dictionary(uniqueKeysWithValues: vectors.tampered.map { ($0.name, $0.sealed) })
        #expect(throws: PushPreview.Failure.authentication) {
            try PushPreview.open(try #require(byName["last tag byte flipped"]), with: key)
        }
        #expect(throws: PushPreview.Failure.version) {
            try PushPreview.open(try #require(byName["unknown version"]), with: key)
        }
        #expect(throws: PushPreview.Failure.tooShort) {
            try PushPreview.open(try #require(byName["too short"]), with: key)
        }
        #expect(throws: PushPreview.Failure.ephemeralKey) {
            try PushPreview.open(try #require(byName["ephemeral key not uncompressed"]), with: key)
        }
    }

    @Test func roundTripsWithFreshKeysAndRefusesOtherPhones() throws {
        let phone = P256.KeyAgreement.PrivateKey()
        let other = P256.KeyAgreement.PrivateKey()
        let sealed = try PushPreview.seal(Data("hello 你好".utf8), to: phone.publicKey)
        #expect(sealed.hasPrefix("v1."))
        #expect(String(decoding: try PushPreview.open(sealed, with: phone), as: UTF8.self) == "hello 你好")
        #expect(throws: PushPreview.Failure.authentication) {
            try PushPreview.open(sealed, with: other)
        }
        // 每次封出来都不一样（临时钥匙和 nonce 是随机的）。
        #expect(try PushPreview.seal(Data("hello".utf8), to: phone.publicKey) != PushPreview.seal(Data("hello".utf8), to: phone.publicKey))
    }

    @Test(arguments: ["", "v1.", "v1.===", "v1.AB$C", "v1.A", "V1.AAAA", " v1.AAAA", "v1.AAAA\n"])
    func refusesJunk(sealed: String) {
        #expect(throws: PushPreview.Failure.self) {
            try PushPreview.open(sealed, with: P256.KeyAgreement.PrivateKey())
        }
    }

    @Test func refusesPaddedOrOversizedValues() throws {
        let phone = P256.KeyAgreement.PrivateKey()
        let sealed = try PushPreview.seal(Data("x".utf8), to: phone.publicKey)
        #expect(throws: PushPreview.Failure.encoding) {
            try PushPreview.open(sealed + "=", with: phone)
        }
        #expect(throws: PushPreview.Failure.version) {
            try PushPreview.open("v1." + String(repeating: "A", count: PushPreview.maxSealedLength), with: phone)
        }
    }

    @Test func base64URLHasNoPaddingAndUsesTheURLAlphabet() {
        let data = Data([0xFB, 0xFF, 0xBF, 0x00])
        #expect(Base64URL.encode(data) == "-_-_AA")
        #expect(Base64URL.decode("-_-_AA") == data)
        #expect(Base64URL.decode("+/+/AA") == nil)
        #expect(Base64URL.decode("-_-_AA==") == nil)
    }
}
