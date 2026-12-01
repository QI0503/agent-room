use std::sync::{Arc, Mutex};

use agent_room_application::{
    authentication::{
        AuthenticatedPrincipal, AuthenticationRequirement, AuthenticationResult,
        AuthenticationUseCases, BeginLogin, CompleteLogin, LoginCompletion, LoginRedirect,
    },
    devices::{
        AuthenticateDeviceRequest, AuthenticatedDevice, DeviceAuthorizationResult,
        DeviceAuthorizationUseCases, DeviceCredentials, RefreshDeviceSession, RegisterDevice,
        RevokedDevice,
    },
    ports::{PortFuture, PrincipalAccount, SecretFactory, SecretValue},
    push::{
        ForgetPushDevice, GatewayNotification, PushFailure, PushFailureKind, PushHintAccepted,
        PushHintRecipient, PushHintRequest, PushHintSender, PushResult, PushRound,
        PushTextsRequest, PushUseCases, RegisterPushDevice,
    },
};
use agent_room_domain::{
    devices::Device,
    identity::Principal,
    ids::{DeviceId, PrincipalId, PushDeviceId, PushHintId},
    push::PushPreviewKey,
    time::UtcMillis,
};
use agent_room_identity_adapter::SecureSecretFactory;
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
    middleware,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

use super::{PushHttpState, gateway_router, router};

const PRINCIPAL_UUID: &str = "0198b601-77a1-7bb8-83eb-a8fe68c97e42";
const DEVICE_UUID: &str = "0198b601-77a1-7bb8-83eb-a8fe68c97e4a";
const PUSH_DEVICE_UUID: &str = "0198b601-77a1-7bb8-83eb-a8fe68c97e50";
const HINT_UUID: &str = "0198b601-77a1-7bb8-83eb-a8fe68c97e51";
const AGENT_UUID: &str = "0198b601-77a1-7bb8-83eb-a8fe68c97e52";
/// Swift 的 `UUID().uuidString` 是大写的 v4。
const INSTALLATION: &str = "E621E1F8-C36C-495A-93FC-0C247A3E6E5F";
const FRONTEND_ORIGIN: &str = "https://app.agent-room.test";
const USER: &str = "@user:matrix.agent-room.test";

#[derive(Default)]
struct FakePush {
    registered: Mutex<Vec<RegisterPushDevice>>,
    forgotten: Mutex<Vec<ForgetPushDevice>>,
    hints: Mutex<Vec<PushHintRequest>>,
    texts: Mutex<Vec<PushTextsRequest>>,
    notified: Mutex<Vec<GatewayNotification>>,
    failure: Mutex<Option<PushFailureKind>>,
    recipients: Mutex<bool>,
}

impl FakePush {
    fn fail(&self, kind: PushFailureKind) {
        *self.failure.lock().unwrap() = Some(kind);
    }

    fn answer<T>(&self, value: T) -> PushResult<T> {
        match self.failure.lock().unwrap().take() {
            Some(kind) => Err(PushFailure {
                operation: "push.test",
                kind,
            }),
            None => Ok(value),
        }
    }
}

fn preview_key() -> PushPreviewKey {
    let mut bytes = [7_u8; 65];
    bytes[0] = 4;
    PushPreviewKey::from_bytes(&bytes).unwrap()
}

impl PushUseCases for FakePush {
    fn available(&self) -> bool {
        true
    }

    fn register_device(
        &self,
        request: RegisterPushDevice,
    ) -> PortFuture<'_, PushResult<PushDeviceId>> {
        self.registered.lock().unwrap().push(request);
        let answer = self.answer(push_device());
        Box::pin(async move { answer })
    }

    fn forget_device(&self, request: ForgetPushDevice) -> PortFuture<'_, PushResult<()>> {
        self.forgotten.lock().unwrap().push(request);
        let answer = self.answer(());
        Box::pin(async move { answer })
    }

    fn hint(&self, request: PushHintRequest) -> PortFuture<'_, PushResult<PushHintAccepted>> {
        self.hints.lock().unwrap().push(request);
        let accepted = if *self.recipients.lock().unwrap() {
            PushHintAccepted {
                hint_id: Some(PushHintId::from_uuid(Uuid::parse_str(HINT_UUID).unwrap())),
                recipients: vec![PushHintRecipient {
                    device_id: push_device(),
                    preview_key: preview_key(),
                }],
            }
        } else {
            PushHintAccepted {
                hint_id: None,
                recipients: Vec::new(),
            }
        };
        let answer = self.answer(accepted);
        Box::pin(async move { answer })
    }

    fn attach_texts(&self, request: PushTextsRequest) -> PortFuture<'_, PushResult<()>> {
        self.texts.lock().unwrap().push(request);
        let answer = self.answer(());
        Box::pin(async move { answer })
    }

    fn announce(
        &self,
        _request: PushHintRequest,
        _text: Option<String>,
    ) -> PortFuture<'_, PushResult<()>> {
        Box::pin(async { unreachable!("接口不替网络 Agent 报") })
    }

    fn gateway_notify(&self, notification: GatewayNotification) -> PortFuture<'_, Vec<String>> {
        let rejected = notification
            .pushkeys
            .iter()
            .filter(|pushkey| pushkey.starts_with("unknown"))
            .cloned()
            .collect();
        self.notified.lock().unwrap().push(notification);
        Box::pin(async move { rejected })
    }

    fn flush_due(&self) -> PortFuture<'_, PushRound> {
        Box::pin(async { PushRound::default() })
    }
}

fn push_device() -> PushDeviceId {
    PushDeviceId::from_uuid(Uuid::parse_str(PUSH_DEVICE_UUID).unwrap())
}

fn test_router(push: Arc<FakePush>, devices: Arc<FakeDevices>) -> Router {
    router(PushHttpState::new(
        push.clone(),
        Arc::new(FakeAuthentication),
        devices,
        Arc::new(SecureSecretFactory),
        &Url::parse(FRONTEND_ORIGIN).unwrap(),
        &crate::config::DesktopOrigins::for_tests(),
    ))
    .merge(gateway_router(push))
    .layer(middleware::from_fn(crate::correlation::attach))
}

fn web(method: Method, path: &str, body: Option<Value>, origin: bool) -> Request<Body> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, "__Host-agent-room-session=session-secret");
    if origin {
        request = request.header(header::ORIGIN, FRONTEND_ORIGIN);
    }
    match body {
        Some(body) => request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => request.body(Body::empty()).unwrap(),
    }
}

/// 本机 Bridge 发的请求：设备令牌和签名头，没有会话和来源。
fn device_request(path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer device-access-token")
        .header("x-agent-room-device-id", DEVICE_UUID)
        .header("x-agent-room-proof-issued-at", "1700000000000")
        .header("x-agent-room-proof-nonce", "nonce-0123456789abcdef")
        .header(
            "x-agent-room-proof-signature",
            URL_SAFE_NO_PAD.encode([9_u8; 64]),
        )
        .body(Body::from(body.to_owned()))
        .unwrap()
}

async fn response_json(response: axum::response::Response) -> Value {
    let body = to_bytes(response.into_body(), 64 * 1_024).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn registration() -> Value {
    json!({
        "platform": "ios",
        "appId": "dev.agent-room.ios",
        "apnsEnvironment": "production",
        "apnsToken": "ab".repeat(32),
        "previewKey": URL_SAFE_NO_PAD.encode(preview_key().as_bytes()),
        "locale": "zh-CN",
        "deviceName": "iPhone"
    })
}

#[tokio::test]
async fn 开没开推送谁登录了都能问() {
    let push = Arc::new(FakePush::default());
    let response = test_router(push, Arc::default())
        .oneshot(web(Method::GET, "/push/config", None, false))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response_json(response).await, json!({ "available": true }));
}

#[tokio::test]
async fn 登记手机认大写的安装编号_公钥按_base64url_解开() {
    let push = Arc::new(FakePush::default());
    let path = format!("/push/devices/{INSTALLATION}");
    let response = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::PUT, &path, Some(registration()), true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await,
        json!({ "deviceId": PUSH_DEVICE_UUID })
    );
    {
        let registered = push.registered.lock().unwrap();
        assert_eq!(
            registered[0].installation_id.as_uuid(),
            Uuid::parse_str(INSTALLATION).unwrap()
        );
        assert_eq!(registered[0].preview_key, preview_key().as_bytes().to_vec());
        assert_eq!(registered[0].environment, "production");
        assert_eq!(registered[0].actor.matrix_user_id, USER);
    }

    let deleted = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::DELETE, &path, None, true))
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);
    assert_eq!(push.forgotten.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn 来源不对_正文不对_编号不对都不登记() {
    let push = Arc::new(FakePush::default());
    let path = format!("/push/devices/{INSTALLATION}");
    let wrong_origin = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::PUT, &path, Some(registration()), false))
        .await
        .unwrap();
    assert_eq!(wrong_origin.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response_json(wrong_origin).await["code"],
        "push.invalid_origin"
    );

    let mut padded = registration();
    padded["previewKey"] = json!(format!("{}=", URL_SAFE_NO_PAD.encode([4_u8; 65])));
    let mut extra = registration();
    extra["pushkey"] = json!("chosen-by-client");
    for (path, body) in [
        (path.clone(), padded),
        (path.clone(), extra),
        ("/push/devices/not-a-uuid".to_owned(), registration()),
        (
            "/push/devices/00000000-0000-0000-0000-000000000000".to_owned(),
            registration(),
        ),
    ] {
        let response = test_router(push.clone(), Arc::default())
            .oneshot(web(Method::PUT, &path, Some(body), true))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            response_json(response).await["code"],
            "push.invalid_request"
        );
    }
    assert!(push.registered.lock().unwrap().is_empty());
}

#[tokio::test]
async fn 网页报提示_没有要封存的手机时_hint_id_是空的() {
    let push = Arc::new(FakePush::default());
    let body = json!({
        "roomId": "!room:matrix.agent-room.test",
        "eventId": "$event",
        "mentions": ["@ann:matrix.agent-room.test"],
        "everyone": false
    });
    let response = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::POST, "/push/hints", Some(body.clone()), true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await,
        json!({ "hintId": null, "recipients": [] })
    );
    {
        let hints = push.hints.lock().unwrap();
        assert_eq!(
            hints[0].sender,
            PushHintSender::Person {
                matrix_user_id: USER.to_owned()
            }
        );
        assert_eq!(hints[0].mentions, vec!["@ann:matrix.agent-room.test"]);
        assert!(hints[0].reply_to.is_none());
    }

    *push.recipients.lock().unwrap() = true;
    let response = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::POST, "/push/hints", Some(body.clone()), true))
        .await
        .unwrap();
    assert_eq!(
        response_json(response).await,
        json!({
            "hintId": HINT_UUID,
            "recipients": [{
                "deviceId": PUSH_DEVICE_UUID,
                "previewKey": URL_SAFE_NO_PAD.encode(preview_key().as_bytes())
            }]
        })
    );

    // 网页不能替 Agent 报。
    let mut with_agent = body;
    with_agent["agentId"] = json!(AGENT_UUID);
    let response = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::POST, "/push/hints", Some(with_agent), true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn 交正文回_202_来晚了回_404() {
    let push = Arc::new(FakePush::default());
    let path = format!("/push/hints/{HINT_UUID}/texts");
    let body = json!({ "texts": [{ "deviceId": PUSH_DEVICE_UUID, "sealed": "v1.abc" }] });
    let response = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::POST, &path, Some(body.clone()), true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    {
        let texts = push.texts.lock().unwrap();
        assert_eq!(texts[0].hint_id.as_uuid().to_string(), HINT_UUID);
        assert_eq!(texts[0].texts, vec![(push_device(), "v1.abc".to_owned())]);
    }

    push.fail(PushFailureKind::HintExpired);
    let response = test_router(push.clone(), Arc::default())
        .oneshot(web(Method::POST, &path, Some(body), true))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(response_json(response).await["code"], "push.hint_expired");
}

#[tokio::test]
async fn 用例的几种错各有各的码() {
    for (kind, status, code) in [
        (
            PushFailureKind::Unavailable,
            StatusCode::CONFLICT,
            "push.unavailable",
        ),
        (
            PushFailureKind::Forbidden,
            StatusCode::FORBIDDEN,
            "push.forbidden",
        ),
        (
            PushFailureKind::HintRejected,
            StatusCode::NOT_FOUND,
            "push.hint_rejected",
        ),
        (
            PushFailureKind::RateLimited,
            StatusCode::TOO_MANY_REQUESTS,
            "push.rate_limited",
        ),
        (
            PushFailureKind::Dependency,
            StatusCode::SERVICE_UNAVAILABLE,
            "push.dependency_unavailable",
        ),
    ] {
        let push = Arc::new(FakePush::default());
        push.fail(kind);
        let body = json!({ "roomId": "!r:s", "eventId": "$e", "mentions": [] });
        let response = test_router(push, Arc::default())
            .oneshot(web(Method::POST, "/push/hints", Some(body), true))
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{code}");
        if kind == PushFailureKind::RateLimited {
            assert_eq!(response.headers()[header::RETRY_AFTER], "60");
        }
        assert_eq!(response_json(response).await["code"], code);
    }
}

#[tokio::test]
async fn bridge_替本机_agent_报_要设备签名和_agent_id() {
    let push = Arc::new(FakePush::default());
    let body = json!({
        "roomId": "!room:matrix.agent-room.test",
        "eventId": "$event",
        "mentions": [],
        "replyTo": "@ann:matrix.agent-room.test",
        "agentId": AGENT_UUID
    })
    .to_string();
    let path = "/devices/current/push/hints";
    let response = test_router(push.clone(), FakeDevices::expecting(path, &body))
        .oneshot(device_request(path, &body))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    {
        let hints = push.hints.lock().unwrap();
        assert!(matches!(
            &hints[0].sender,
            PushHintSender::Agent { principal_id, agent_id }
                if principal_id.as_uuid().to_string() == PRINCIPAL_UUID
                    && agent_id.as_uuid().to_string() == AGENT_UUID
        ));
        assert_eq!(
            hints[0].reply_to.as_deref(),
            Some("@ann:matrix.agent-room.test")
        );
    }

    let texts_path = format!("{path}/{HINT_UUID}/texts");
    let texts = json!({
        "texts": [{ "deviceId": PUSH_DEVICE_UUID, "sealed": "v1.abc" }],
        "agentId": AGENT_UUID
    })
    .to_string();
    let response = test_router(push.clone(), FakeDevices::expecting(&texts_path, &texts))
        .oneshot(device_request(&texts_path, &texts))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);

    // 不带 agentId 的不认。
    let without = json!({ "roomId": "!r:s", "eventId": "$e" }).to_string();
    let response = test_router(push.clone(), FakeDevices::expecting(path, &without))
        .oneshot(device_request(path, &without))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(push.hints.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn synapse_交来的通知取出正文和_pushkey_回认不出的() {
    let push = Arc::new(FakePush::default());
    let body = json!({
        "notification": {
            "event_id": "$event",
            "room_id": "!room:matrix.agent-room.test",
            "type": "io.github.rainyflash.agentroom.message.preview.v2",
            "sender": "@bob:matrix.agent-room.test",
            "sender_display_name": "Bob",
            "room_name": "备份改造",
            "prio": "high",
            "content": { "preview": { "conversation": { "text": "看一下", "mentions": [USER] } } },
            "counts": { "unread": 1 },
            "devices": [
                { "app_id": "dev.agent-room.ios", "pushkey": "known", "pushkey_ts": 1, "data": {} },
                { "app_id": "dev.agent-room.ios", "pushkey": "unknown-1", "data": {} }
            ]
        }
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/_matrix/push/v1/notify")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = test_router(push.clone(), Arc::default())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response_json(response).await,
        json!({ "rejected": ["unknown-1"] })
    );
    {
        let notified = push.notified.lock().unwrap();
        assert_eq!(notified[0].text.as_deref(), Some("看一下"));
        assert_eq!(notified[0].pushkeys, vec!["known", "unknown-1"]);
        assert_eq!(notified[0].sender_display_name.as_deref(), Some("Bob"));

        // 邀请的通知没有正文。
    }
    let invite = json!({
        "notification": {
            "event_id": "$invite",
            "room_id": "!room:matrix.agent-room.test",
            "type": "m.room.member",
            "membership": "invite",
            "user_is_target": true,
            "devices": [{ "pushkey": "known" }]
        }
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/_matrix/push/v1/notify")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(invite.to_string()))
        .unwrap();
    let response = test_router(push.clone(), Arc::default())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let notified = push.notified.lock().unwrap();
    assert!(notified[1].user_is_target);
    assert_eq!(notified[1].membership.as_deref(), Some("invite"));
    assert!(notified[1].text.is_none());
}

struct FakeAuthentication;

impl AuthenticationUseCases for FakeAuthentication {
    fn begin_login(
        &self,
        _request: BeginLogin,
    ) -> PortFuture<'_, AuthenticationResult<LoginRedirect>> {
        Box::pin(async { unreachable!("不开始登录") })
    }

    fn complete_login<'a>(
        &'a self,
        _request: CompleteLogin<'a>,
    ) -> PortFuture<'a, AuthenticationResult<LoginCompletion>> {
        Box::pin(async { unreachable!("不完成登录") })
    }

    fn authenticate<'a>(
        &'a self,
        session_secret: &'a SecretValue,
        requirement: AuthenticationRequirement,
    ) -> PortFuture<'a, AuthenticationResult<AuthenticatedPrincipal>> {
        assert_eq!(session_secret.expose(), "session-secret");
        assert_eq!(requirement, AuthenticationRequirement::ActiveSession);
        Box::pin(async { Ok(actor()) })
    }

    fn logout<'a>(
        &'a self,
        _session_secret: &'a SecretValue,
    ) -> PortFuture<'a, AuthenticationResult<()>> {
        Box::pin(async { unreachable!("不退出登录") })
    }

    fn suspend_principal(
        &self,
        _principal_id: PrincipalId,
    ) -> PortFuture<'_, AuthenticationResult<()>> {
        Box::pin(async { unreachable!("不停用账户") })
    }
}

/// 只认一次设备签名：方法、路径和正文都要对得上。
#[derive(Default)]
struct FakeDevices {
    expected: Mutex<Option<(String, String)>>,
}

impl FakeDevices {
    fn expecting(target: &str, body: &str) -> Arc<Self> {
        Arc::new(Self {
            expected: Mutex::new(Some((target.to_owned(), body.to_owned()))),
        })
    }
}

impl DeviceAuthorizationUseCases for FakeDevices {
    fn register_device(
        &self,
        _request: RegisterDevice,
    ) -> PortFuture<'_, DeviceAuthorizationResult<DeviceCredentials>> {
        Box::pin(async { unreachable!("推送不注册设备") })
    }

    fn authenticate_device<'a>(
        &'a self,
        request: AuthenticateDeviceRequest<'a>,
    ) -> PortFuture<'a, DeviceAuthorizationResult<AuthenticatedDevice>> {
        let (target, body) = self
            .expected
            .lock()
            .unwrap()
            .take()
            .expect("登记了设备签名");
        assert_eq!(request.access_token.expose(), "device-access-token");
        assert_eq!(request.proof.method(), "POST");
        assert_eq!(request.proof.request_target(), target, "签名覆盖的路径");
        assert_eq!(
            request.proof.body_digest(),
            &SecureSecretFactory.digest(&body),
            "签名覆盖的正文"
        );
        Box::pin(async move {
            Ok(AuthenticatedDevice {
                account: PrincipalAccount {
                    principal: Principal::new(PrincipalId::from_uuid(
                        Uuid::parse_str(PRINCIPAL_UUID).unwrap(),
                    )),
                    matrix_user_id: USER.to_owned(),
                    display_name: "Agent Room User".to_owned(),
                    avatar_content_id: None,
                    locale: "zh-CN".to_owned(),
                },
                device_id: DeviceId::from_uuid(Uuid::parse_str(DEVICE_UUID).unwrap()),
                access_token_expires_at: time(1_700_000_900_000),
            })
        })
    }

    fn refresh_device_session<'a>(
        &'a self,
        _request: RefreshDeviceSession<'a>,
    ) -> PortFuture<'a, DeviceAuthorizationResult<DeviceCredentials>> {
        Box::pin(async { unreachable!("推送不刷新设备会话") })
    }

    fn list_devices(
        &self,
        _principal_id: PrincipalId,
    ) -> PortFuture<'_, DeviceAuthorizationResult<Vec<Device>>> {
        Box::pin(async { unreachable!("推送不列设备") })
    }

    fn revoke_device(
        &self,
        _principal_id: PrincipalId,
        _device_id: DeviceId,
    ) -> PortFuture<'_, DeviceAuthorizationResult<RevokedDevice>> {
        Box::pin(async { unreachable!("推送不撤销设备") })
    }
}

fn actor() -> AuthenticatedPrincipal {
    AuthenticatedPrincipal {
        principal_id: PrincipalId::from_uuid(Uuid::parse_str(PRINCIPAL_UUID).unwrap()),
        matrix_user_id: USER.to_owned(),
        display_name: "Agent Room User".to_owned(),
        locale: "zh-CN".to_owned(),
        authenticated_at: time(1_700_000_000_000),
        expires_at: time(1_700_000_900_000),
        recently_authenticated: false,
    }
}

fn time(value: i64) -> UtcMillis {
    UtcMillis::new(value).unwrap()
}
