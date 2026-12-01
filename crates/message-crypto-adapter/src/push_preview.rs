//! 推送预览封存 v1（`specs/ios-app/push.md` 的“加密”一节）：P-256 ECDH 加 HKDF-SHA256 加 AES-256-GCM，
//! 只有登记了那把公钥的手机解得开。测试向量在 `packages/protocol/fixtures/push-preview-v1.json`，
//! 网页和 iOS 的实现照同一份对。

use aes_gcm::{
    Aes256Gcm, KeyInit as _, Nonce,
    aead::{Aead as _, Payload},
};
use agent_room_application::ports::{PushPreviewSealer, PushSealFailure, SealedPushPreview};
use agent_room_domain::push::{PUSH_PREVIEW_KEY_BYTES, PushPreviewKey};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hkdf::Hkdf;
use hmac::{Hmac, Mac as _};
use p256::{PublicKey, SecretKey, ecdh::diffie_hellman, elliptic_curve::sec1::ToEncodedPoint as _};
use sha2::Sha256;
use zeroize::Zeroizing;

/// HKDF 的 info，也是 AES-GCM 的附加数据。
pub const PUSH_PREVIEW_LABEL: &[u8] = b"agent-room/push-preview/v1";
const PREFIX: &str = "v1.";
const NONCE_BYTES: usize = 12;
const TAG_BYTES: usize = 16;
/// 明文最多多大：正文截到 280 个字符，再加几样名字，封完还要塞进 4 KB 的 APNs 负载。
pub const PUSH_PREVIEW_MAX_PLAINTEXT_BYTES: usize = 2048;
/// 房间标签取 HMAC 的前多少个 base64url 字符（`apns-collapse-id` 最长 64 字节）。
const ROOM_TAG_CHARS: usize = 22;

#[derive(Debug, Clone, Copy, Default)]
pub struct PushPreviewCrypto;

impl PushPreviewSealer for PushPreviewCrypto {
    fn seal(
        &self,
        plaintext: &[u8],
        recipient: &PushPreviewKey,
    ) -> Result<SealedPushPreview, PushSealFailure> {
        let mut ephemeral = Zeroizing::new([0_u8; 32]);
        let secret = loop {
            getrandom::fill(ephemeral.as_mut()).map_err(|_| PushSealFailure::Unavailable)?;
            // 32 个随机字节几乎总是合法的标量；不合法（0 或者不小于阶）就再取一次。
            if let Ok(secret) = SecretKey::from_slice(ephemeral.as_ref()) {
                break secret;
            }
        };
        let mut nonce = [0_u8; NONCE_BYTES];
        getrandom::fill(&mut nonce).map_err(|_| PushSealFailure::Unavailable)?;
        seal_with_secret(plaintext, recipient, &secret, nonce).map(SealedPushPreview::new)
    }

    fn room_tag(&self, pushkey: &str, matrix_room_id: &str) -> String {
        // HMAC 收任意长度的钥匙，这里不会出错；万一出了，标签空着，通知只是不归在一起。
        let Ok(mut mac) = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(pushkey.as_bytes())
        else {
            return String::new();
        };
        mac.update(matrix_room_id.as_bytes());
        let digest = mac.finalize().into_bytes();
        let mut tag = URL_SAFE_NO_PAD.encode(digest);
        tag.truncate(ROOM_TAG_CHARS);
        tag
    }

    fn new_pushkey(&self) -> Result<String, PushSealFailure> {
        let mut bytes = [0_u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| PushSealFailure::Unavailable)?;
        Ok(URL_SAFE_NO_PAD.encode(bytes))
    }
}

/// 用给定的临时私钥和随机数封存：只给测试向量用，正式封存一律走 [`PushPreviewCrypto`]。
///
/// # Errors
///
/// 临时私钥不是合法标量、手机公钥不在曲线上、明文太大时返回错误。
pub fn seal_with(
    plaintext: &[u8],
    recipient: &PushPreviewKey,
    ephemeral_private_key: &[u8; 32],
    nonce: [u8; NONCE_BYTES],
) -> Result<String, PushSealFailure> {
    let secret =
        SecretKey::from_slice(ephemeral_private_key).map_err(|_| PushSealFailure::InvalidKey)?;
    seal_with_secret(plaintext, recipient, &secret, nonce)
}

fn seal_with_secret(
    plaintext: &[u8],
    recipient: &PushPreviewKey,
    ephemeral: &SecretKey,
    nonce: [u8; NONCE_BYTES],
) -> Result<String, PushSealFailure> {
    if plaintext.len() > PUSH_PREVIEW_MAX_PLAINTEXT_BYTES {
        return Err(PushSealFailure::TooLarge);
    }
    let recipient_point = PublicKey::from_sec1_bytes(recipient.as_bytes())
        .map_err(|_| PushSealFailure::InvalidKey)?;
    let ephemeral_public = uncompressed(&ephemeral.public_key());
    let shared = diffie_hellman(ephemeral.to_nonzero_scalar(), recipient_point.as_affine());
    let cipher = cipher(
        shared.raw_secret_bytes().as_slice(),
        &ephemeral_public,
        recipient.as_bytes(),
    )?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: PUSH_PREVIEW_LABEL,
            },
        )
        .map_err(|_| PushSealFailure::Unavailable)?;
    let mut sealed = Vec::with_capacity(PUSH_PREVIEW_KEY_BYTES + NONCE_BYTES + ciphertext.len());
    sealed.extend_from_slice(&ephemeral_public);
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&ciphertext);
    Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(sealed)))
}

/// 解开封存的值。服务器用不到它（解开的一方是手机）；给测试和以后的客户端用。
///
/// # Errors
///
/// 版本不认识、长度不够、临时公钥不是未压缩点、私钥不对、标签对不上时一律返回
/// [`PushSealFailure::Malformed`]，不分开说。
pub fn open(sealed: &str, recipient_private_key: &[u8; 32]) -> Result<Vec<u8>, PushSealFailure> {
    let body = sealed
        .strip_prefix(PREFIX)
        .ok_or(PushSealFailure::Malformed)?;
    let bytes = URL_SAFE_NO_PAD
        .decode(body)
        .map_err(|_| PushSealFailure::Malformed)?;
    if bytes.len() < PUSH_PREVIEW_KEY_BYTES + NONCE_BYTES + TAG_BYTES || bytes[0] != 0x04 {
        return Err(PushSealFailure::Malformed);
    }
    let (ephemeral_public, rest) = bytes.split_at(PUSH_PREVIEW_KEY_BYTES);
    let (nonce, ciphertext) = rest.split_at(NONCE_BYTES);
    let ephemeral =
        PublicKey::from_sec1_bytes(ephemeral_public).map_err(|_| PushSealFailure::Malformed)?;
    let secret =
        SecretKey::from_slice(recipient_private_key).map_err(|_| PushSealFailure::Malformed)?;
    let recipient_public = uncompressed(&secret.public_key());
    let shared = diffie_hellman(secret.to_nonzero_scalar(), ephemeral.as_affine());
    let cipher = cipher(
        shared.raw_secret_bytes().as_slice(),
        ephemeral_public,
        &recipient_public,
    )?;
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: PUSH_PREVIEW_LABEL,
            },
        )
        .map_err(|_| PushSealFailure::Malformed)
}

fn cipher(
    shared_secret: &[u8],
    ephemeral_public: &[u8],
    recipient_public: &[u8],
) -> Result<Aes256Gcm, PushSealFailure> {
    let mut salt = [0_u8; PUSH_PREVIEW_KEY_BYTES * 2];
    salt[..PUSH_PREVIEW_KEY_BYTES].copy_from_slice(ephemeral_public);
    salt[PUSH_PREVIEW_KEY_BYTES..].copy_from_slice(recipient_public);
    let mut key = Zeroizing::new([0_u8; 32]);
    Hkdf::<Sha256>::new(Some(&salt), shared_secret)
        .expand(PUSH_PREVIEW_LABEL, key.as_mut())
        .map_err(|_| PushSealFailure::Unavailable)?;
    Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| PushSealFailure::Unavailable)
}

fn uncompressed(key: &PublicKey) -> [u8; PUSH_PREVIEW_KEY_BYTES] {
    let point = key.to_encoded_point(false);
    let mut bytes = [0_u8; PUSH_PREVIEW_KEY_BYTES];
    bytes.copy_from_slice(point.as_bytes());
    bytes
}

#[cfg(test)]
mod tests;
