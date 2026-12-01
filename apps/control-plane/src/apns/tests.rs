use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use agent_room_application::ports::{
    ApnsGateway as _, ApnsOutcome, ApnsRequest, ApnsUrgency, Clock,
};
use agent_room_domain::{
    push::{ApnsEnvironment, ApnsToken},
    time::UtcMillis,
};
use axum::{
    Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde_json::{Value, json};
use url::Url;

use super::{ApnsClient, ApnsHosts, ApnsSettings, ApnsSetupError, PEM_BEGIN, PEM_END, pem_der};

/// 只给测试用的钥匙（`openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256`）。头尾拆开写，见 `super::PEM_BEGIN`。
const TEST_KEY: &str = concat!(
    "-----BEGIN ",
    "PRIVATE KEY-----\n",
    "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgD2anv+0esfIraWrO\n",
    "9dMmGEpm+oZcuCqH3s1jsNRRKKGhRANCAATQ8R6TUbOy89mUi7J5CIAO8znKVKcG\n",
    "xEMoWr0M2Q1QwKwQxJkYi2nmx2zMnvf7ohUUkZuxuZRc4Yzz85Ux8Dbd\n",
    "-----END ",
    "PRIVATE KEY-----\n",
);
/// 上面那把钥匙的公钥坐标（Base64url）。
const TEST_X: &str = "0PEek1GzsvPZlIuyeQiADvM5ylSnBsRDKFq9DNkNUMA";
const TEST_Y: &str = "rBDEmRiLaebHbMye9_uiFRSRm7G5lFzhjPPzlTHwNt0";
const NOW_MS: i64 = 1_790_000_000_000;
const TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

struct FixedClock;

impl Clock for FixedClock {
    fn now(&self) -> UtcMillis {
        UtcMillis::new(NOW_MS).expect("时间")
    }
}

#[derive(Debug, Clone)]
struct Seen {
    host: &'static str,
    device: String,
    headers: HeaderMap,
    body: Value,
}

#[derive(Clone)]
struct FakeApple {
    host: &'static str,
    seen: Arc<Mutex<Vec<Seen>>>,
    reply: Arc<Mutex<(StatusCode, String)>>,
}

async fn receive(
    State(apple): State<FakeApple>,
    Path(device): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    apple.seen.lock().expect("锁").push(Seen {
        host: apple.host,
        device,
        headers,
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
    });
    apple.reply.lock().expect("锁").clone()
}

async fn fake_host(
    host: &'static str,
    seen: Arc<Mutex<Vec<Seen>>>,
    reply: Arc<Mutex<(StatusCode, String)>>,
) -> SocketAddr {
    let app = Router::new()
        .route("/3/device/{device}", post(receive))
        .with_state(FakeApple { host, seen, reply });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("能监听");
    let address = listener.local_addr().expect("地址");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    address
}

struct Harness {
    client: ApnsClient,
    seen: Arc<Mutex<Vec<Seen>>>,
    reply: Arc<Mutex<(StatusCode, String)>>,
}

impl Harness {
    async fn new() -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let reply = Arc::new(Mutex::new((StatusCode::OK, String::new())));
        let production = fake_host("production", seen.clone(), reply.clone()).await;
        let sandbox = fake_host("sandbox", seen.clone(), reply.clone()).await;
        let url = |address: SocketAddr| Url::parse(&format!("http://{address}")).expect("地址");
        let client = ApnsClient::new(
            settings(TEST_KEY),
            ApnsHosts {
                production: url(production),
                sandbox: url(sandbox),
            },
            Arc::new(FixedClock),
        )
        .expect("钥匙能用");
        Self {
            client,
            seen,
            reply,
        }
    }

    fn reply(&self, status: StatusCode, body: &str) {
        *self.reply.lock().expect("锁") = (status, body.to_owned());
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().expect("锁").clone()
    }

    async fn send(&self, request: &ApnsRequest) -> ApnsOutcome {
        self.client.send(request).await
    }
}

fn settings(key: &str) -> ApnsSettings {
    ApnsSettings {
        key_id: "ABC123DEFG".to_owned(),
        team_id: "BU45348SS5".to_owned(),
        topic: "dev.agent-room.ios".to_owned(),
        key_pem: key.to_owned(),
    }
}

fn request(environment: ApnsEnvironment, urgency: ApnsUrgency) -> ApnsRequest {
    ApnsRequest {
        token: ApnsToken::parse(TOKEN).expect("令牌"),
        environment,
        urgency,
        collapse_id: (urgency == ApnsUrgency::Passive).then(|| "room-tag".to_owned()),
        payload: json!({ "aps": { "alert": { "body": "有人找你" } }, "ar": { "v": 1 } }),
    }
}

fn header<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
    seen.headers.get(name).and_then(|value| value.to_str().ok())
}

#[tokio::test]
async fn 找你的按正式环境推_带签好的令牌和主题() {
    let harness = Harness::new().await;
    let outcome = harness
        .send(&request(ApnsEnvironment::Production, ApnsUrgency::Alert))
        .await;
    assert_eq!(outcome, ApnsOutcome::Delivered);
    let seen = harness.seen();
    assert_eq!(seen.len(), 1);
    let call = &seen[0];
    assert_eq!(call.host, "production");
    assert_eq!(call.device, TOKEN);
    assert_eq!(header(call, "apns-topic"), Some("dev.agent-room.ios"));
    assert_eq!(header(call, "apns-push-type"), Some("alert"));
    assert_eq!(header(call, "apns-priority"), Some("10"));
    assert_eq!(header(call, "apns-collapse-id"), None);
    assert_eq!(
        header(call, "apns-expiration"),
        Some((NOW_MS / 1_000 + 24 * 60 * 60).to_string().as_str())
    );
    assert_eq!(call.body["aps"]["alert"]["body"], "有人找你");

    let bearer = header(call, "authorization")
        .and_then(|value| {
            value
                .strip_prefix("bearer ")
                .or(value.strip_prefix("Bearer "))
        })
        .expect("带着令牌");
    let token_header = jsonwebtoken::decode_header(bearer).expect("令牌头");
    assert_eq!(token_header.alg, Algorithm::ES256);
    assert_eq!(token_header.kid.as_deref(), Some("ABC123DEFG"));
    let mut validation = Validation::new(Algorithm::ES256);
    validation.required_spec_claims.clear();
    validation.validate_exp = false;
    let claims = jsonwebtoken::decode::<Value>(
        bearer,
        &DecodingKey::from_ec_components(TEST_X, TEST_Y).expect("公钥"),
        &validation,
    )
    .expect("签名对得上");
    assert_eq!(
        claims.claims,
        json!({ "iss": "BU45348SS5", "iat": NOW_MS / 1_000 })
    );
}

#[tokio::test]
async fn 别的消息按沙盒推_不响_带合并标签() {
    let harness = Harness::new().await;
    let outcome = harness
        .send(&request(ApnsEnvironment::Sandbox, ApnsUrgency::Passive))
        .await;
    assert_eq!(outcome, ApnsOutcome::Delivered);
    let call = &harness.seen()[0];
    assert_eq!(call.host, "sandbox");
    assert_eq!(header(call, "apns-priority"), Some("5"));
    assert_eq!(header(call, "apns-collapse-id"), Some("room-tag"));
    assert_eq!(
        header(call, "apns-expiration"),
        Some((NOW_MS / 1_000 + 60 * 60).to_string().as_str())
    );
}

#[tokio::test]
async fn 苹果的回答按令牌没了_这次没推成_被拒分开() {
    let harness = Harness::new().await;
    let request = request(ApnsEnvironment::Production, ApnsUrgency::Alert);
    for (status, body, expected) in [
        (
            StatusCode::GONE,
            r#"{"reason":"Unregistered"}"#,
            ApnsOutcome::Unregistered,
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"reason":"BadDeviceToken"}"#,
            ApnsOutcome::Unregistered,
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"reason":"DeviceTokenNotForTopic"}"#,
            ApnsOutcome::Unregistered,
        ),
        (
            StatusCode::BAD_REQUEST,
            r#"{"reason":"PayloadTooLarge"}"#,
            ApnsOutcome::Rejected,
        ),
        (
            StatusCode::FORBIDDEN,
            r#"{"reason":"ExpiredProviderToken"}"#,
            ApnsOutcome::Unavailable,
        ),
        (StatusCode::TOO_MANY_REQUESTS, "", ApnsOutcome::Unavailable),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "",
            ApnsOutcome::Unavailable,
        ),
        (StatusCode::BAD_REQUEST, "not json", ApnsOutcome::Rejected),
    ] {
        harness.reply(status, body);
        assert_eq!(harness.send(&request).await, expected, "{status} {body}");
    }
}

#[tokio::test]
async fn 连不上算这次没推成() {
    let unused = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("能监听");
    let address = unused.local_addr().expect("地址");
    drop(unused);
    let url = Url::parse(&format!("http://{address}")).expect("地址");
    let client = ApnsClient::new(
        settings(TEST_KEY),
        ApnsHosts {
            production: url.clone(),
            sandbox: url,
        },
        Arc::new(FixedClock),
    )
    .expect("钥匙能用");
    assert_eq!(
        client
            .send(&request(ApnsEnvironment::Production, ApnsUrgency::Alert))
            .await,
        ApnsOutcome::Unavailable
    );
}

#[test]
fn 钥匙不对时起不来() {
    let hosts = ApnsHosts::apple().expect("主机");
    for key in [
        String::new(),
        "not a key".to_owned(),
        format!("{PEM_BEGIN}\n!!!\n{PEM_END}"),
        // 是 Base64，但不是 P-256 的 PKCS#8。
        format!("{PEM_BEGIN}\nAAAA\n{PEM_END}"),
    ] {
        assert!(
            matches!(
                ApnsClient::new(settings(&key), hosts.clone(), Arc::new(FixedClock)),
                Err(ApnsSetupError::InvalidKey | ApnsSetupError::SigningFailed)
            ),
            "{key}"
        );
    }
    assert!(pem_der(TEST_KEY).is_ok());
}
