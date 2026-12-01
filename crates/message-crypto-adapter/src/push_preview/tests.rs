use agent_room_application::ports::{PushPreviewSealer as _, SealedPushPreview};
use agent_room_domain::push::PushPreviewKey;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;

use super::{PUSH_PREVIEW_MAX_PLAINTEXT_BYTES, PushPreviewCrypto, open, seal_with};
use agent_room_application::ports::PushSealFailure;

/// 网页、iOS 和这里共用的测试向量（Node 的 `WebCrypto` 算的）。
const VECTORS: &str = include_str!("../../../../packages/protocol/fixtures/push-preview-v1.json");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("测试向量是合法的 JSON")
}

fn hex32(value: &Value) -> [u8; 32] {
    let text = value.as_str().expect("十六进制字符串");
    let mut bytes = [0_u8; 32];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).expect("十六进制");
    }
    bytes
}

fn hex12(value: &Value) -> [u8; 12] {
    let text = value.as_str().expect("十六进制字符串");
    let mut bytes = [0_u8; 12];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).expect("十六进制");
    }
    bytes
}

fn recipient(vectors: &Value) -> (PushPreviewKey, [u8; 32]) {
    let public = URL_SAFE_NO_PAD
        .decode(vectors["recipient"]["publicKey"].as_str().expect("公钥"))
        .expect("base64url");
    (
        PushPreviewKey::from_bytes(&public).expect("65 字节的未压缩点"),
        hex32(&vectors["recipient"]["privateKey"]),
    )
}

#[test]
fn opens_every_vector_and_seals_the_same_bytes() {
    let vectors = vectors();
    let (public, private) = recipient(&vectors);
    let cases = vectors["cases"].as_array().expect("cases");
    assert!(!cases.is_empty());
    for case in cases {
        let plaintext = case["plaintext"].as_str().expect("明文");
        let sealed = case["sealed"].as_str().expect("封存的值");
        assert_eq!(
            open(sealed, &private).expect("解得开"),
            plaintext.as_bytes(),
            "{}",
            case["name"]
        );
        let resealed = seal_with(
            plaintext.as_bytes(),
            &public,
            &hex32(&case["ephemeralPrivateKey"]),
            hex12(&case["nonce"]),
        )
        .expect("封得出");
        assert_eq!(resealed, sealed, "{}", case["name"]);
    }
}

#[test]
fn refuses_every_tampered_value() {
    let vectors = vectors();
    let (_, private) = recipient(&vectors);
    for case in vectors["tampered"].as_array().expect("tampered") {
        let sealed = case["sealed"].as_str().expect("封存的值");
        assert_eq!(
            open(sealed, &private),
            Err(PushSealFailure::Malformed),
            "{}",
            case["name"]
        );
    }
}

#[test]
fn random_seals_differ_and_only_the_right_key_opens_them() {
    let vectors = vectors();
    let (public, private) = recipient(&vectors);
    let crypto = PushPreviewCrypto;
    let first = crypto.seal(b"{\"v\":1}", &public).expect("封得出");
    let second = crypto.seal(b"{\"v\":1}", &public).expect("封得出");
    assert_ne!(first, second);
    assert_eq!(
        open(first.as_str(), &private).expect("解得开"),
        b"{\"v\":1}"
    );
    let mut other = private;
    other[31] ^= 1;
    assert_eq!(
        open(first.as_str(), &other),
        Err(PushSealFailure::Malformed)
    );
    assert!(SealedPushPreview::parse(first.as_str()).is_some());
}

#[test]
fn refuses_keys_off_the_curve_and_oversized_text() {
    let vectors = vectors();
    let (public, _) = recipient(&vectors);
    let mut off_curve = *public.as_bytes();
    off_curve[64] ^= 1;
    let off_curve = PushPreviewKey::from_bytes(&off_curve).expect("样子对");
    assert_eq!(
        PushPreviewCrypto.seal(b"{}", &off_curve),
        Err(PushSealFailure::InvalidKey)
    );
    let large = vec![b'a'; PUSH_PREVIEW_MAX_PLAINTEXT_BYTES + 1];
    assert_eq!(
        PushPreviewCrypto.seal(&large, &public),
        Err(PushSealFailure::TooLarge)
    );
}

#[test]
fn room_tags_are_stable_per_device_and_hide_the_room() {
    let crypto = PushPreviewCrypto;
    let tag = crypto.room_tag("device-a", "!room:agentroom.chat");
    assert_eq!(tag.len(), 22);
    assert_eq!(tag, crypto.room_tag("device-a", "!room:agentroom.chat"));
    assert_ne!(tag, crypto.room_tag("device-b", "!room:agentroom.chat"));
    assert_ne!(tag, crypto.room_tag("device-a", "!other:agentroom.chat"));
    assert!(!tag.contains("room"));
    let pushkey = crypto.new_pushkey().expect("随机源");
    assert_eq!(pushkey.len(), 43);
    assert_ne!(pushkey, crypto.new_pushkey().expect("随机源"));
}
