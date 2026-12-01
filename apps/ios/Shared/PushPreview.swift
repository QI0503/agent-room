import CryptoKit
import Foundation

/// 推送预览封存 v1（specs/ios-app/push.md 的“加密：推送预览封存 v1”）。外壳和通知扩展都编进来。
///
/// 封存给一台手机：临时 P-256 钥匙和手机公钥做 ECDH，HKDF-SHA256（盐是两把公钥接起来，info 是标签）
/// 得出 AES-256-GCM 的钥匙，AAD 也是标签。封存的值是 `v1.` 加 base64url(临时公钥 ‖ nonce ‖ 密文和标签)，不带 `=`。
enum PushPreview {
    static let label = Data("agent-room/push-preview/v1".utf8)
    static let prefix = "v1."
    static let publicKeyLength = 65
    static let nonceLength = 12
    static let tagLength = 16
    /// APNs 的负载最多 4 KB，再长的不会是封给我们的，不去解。
    static let maxSealedLength = 8_192

    enum Failure: Error, Equatable {
        /// 认不出版本，或者长得离谱。
        case version
        /// 不是 base64url。
        case encoding
        /// 连临时公钥、nonce、标签都放不下。
        case tooShort
        /// 临时公钥不是未压缩的 P-256 点。
        case ephemeralKey
        /// 标签对不上：改过、封给别人、或者钥匙不对。
        case authentication
    }

    /// 解开。认不出版本、长度不够、临时公钥不对、标签不对，一律当解不开。
    static func open(_ sealed: String, with key: P256.KeyAgreement.PrivateKey) throws(Failure) -> Data {
        guard sealed.utf8.count <= maxSealedLength, sealed.hasPrefix(prefix) else { throw .version }
        guard let bytes = Base64URL.decode(sealed.dropFirst(prefix.count)) else { throw .encoding }
        guard bytes.count >= publicKeyLength + nonceLength + tagLength else { throw .tooShort }
        let ephemeralBytes = Data(bytes.prefix(publicKeyLength))
        guard
            ephemeralBytes.first == 0x04,
            let ephemeral = try? P256.KeyAgreement.PublicKey(x963Representation: ephemeralBytes)
        else { throw .ephemeralKey }
        guard
            let shared = try? key.sharedSecretFromKeyAgreement(with: ephemeral),
            let box = try? AES.GCM.SealedBox(combined: Data(bytes.dropFirst(publicKeyLength)))
        else { throw .authentication }
        let symmetric = derive(shared, ephemeral: ephemeralBytes, recipient: key.publicKey.x963Representation)
        guard let plaintext = try? AES.GCM.open(box, using: symmetric, authenticating: label) else {
            throw .authentication
        }
        return plaintext
    }

    /// 封存给一台手机。临时钥匙和 nonce 平时随机，测试里给定的才封得出和测试向量一模一样的值。
    static func seal(
        _ plaintext: Data,
        to recipient: P256.KeyAgreement.PublicKey,
        ephemeral: P256.KeyAgreement.PrivateKey = P256.KeyAgreement.PrivateKey(),
        nonce: AES.GCM.Nonce = AES.GCM.Nonce()
    ) throws -> String {
        let ephemeralBytes = ephemeral.publicKey.x963Representation
        let shared = try ephemeral.sharedSecretFromKeyAgreement(with: recipient)
        let symmetric = derive(shared, ephemeral: ephemeralBytes, recipient: recipient.x963Representation)
        let box = try AES.GCM.seal(plaintext, using: symmetric, nonce: nonce, authenticating: label)
        guard let combined = box.combined else { throw Failure.tooShort }
        return prefix + Base64URL.encode(ephemeralBytes + combined)
    }

    /// 登记给控制面的公钥：65 字节的未压缩点，base64url 不带 `=`。
    static func publicKeyText(_ key: P256.KeyAgreement.PublicKey) -> String {
        Base64URL.encode(key.x963Representation)
    }

    private static func derive(_ shared: SharedSecret, ephemeral: Data, recipient: Data) -> SymmetricKey {
        shared.hkdfDerivedSymmetricKey(
            using: SHA256.self,
            salt: ephemeral + recipient,
            sharedInfo: label,
            outputByteCount: 32
        )
    }
}

/// base64url，不带 `=`（RFC 4648 第 5 节）。解的时候只认这个字母表，带 `=`、空白、别的字都不要。
enum Base64URL {
    static func encode(_ data: Data) -> String {
        data.base64EncodedString()
            .replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: "=", with: "")
    }

    static func decode(_ text: some StringProtocol) -> Data? {
        guard text.utf8.allSatisfy(isAlphabet) else { return nil }
        var standard = text.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/")
        switch standard.utf8.count % 4 {
        case 0: break
        case 1: return nil
        case let remainder: standard += String(repeating: "=", count: 4 - remainder)
        }
        return Data(base64Encoded: standard)
    }

    private static func isAlphabet(_ byte: UInt8) -> Bool {
        switch byte {
        case UInt8(ascii: "A")...UInt8(ascii: "Z"), UInt8(ascii: "a")...UInt8(ascii: "z"),
             UInt8(ascii: "0")...UInt8(ascii: "9"), UInt8(ascii: "-"), UInt8(ascii: "_"):
            true
        default:
            false
        }
    }
}
