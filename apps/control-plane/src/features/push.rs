//! iOS 推送的接口（`specs/ios-app/push.md`“接口”）。
//!
//! 网页（浏览器、桌面端、iOS 外壳里的网页）要有效登录、核对 Origin：
//!
//! - `GET /push/config` → `{ available }`：部署开没开推送。
//! - `PUT`、`DELETE /push/devices/{installationId}`：iOS 外壳里的网页登记、注销这台手机。
//! - `POST /push/hints`、`POST /push/hints/{hintId}/texts`：发完一条消息报“点了谁”，再交每台手机封存好的
//!   正文。
//!
//! 本机 Bridge 用设备签名的另一组地址（`/devices/current/push/hints…`），正文多带 `agentId`，用例核对这个
//! Agent 属于这台电脑的账户。
//!
//! Synapse 的推送网关接口 `POST /_matrix/push/v1/notify` 不要登录：只在内部网络上（API 域名上 Caddy 回
//! 404），认不出的 `pushkey` 一律回 `rejected`。`pushkey` 是控制面生成的随机值，只有 Synapse 知道。
//!
//! 回答都是新的，网页 `.strict()` 校验，别往里加字段。

use std::sync::Arc;

use agent_room_application::{
    authentication::{AuthenticatedPrincipal, AuthenticationRequirement, AuthenticationUseCases},
    devices::DeviceAuthorizationUseCases,
    ports::SecretFactory,
    push::{
        ForgetPushDevice, GatewayNotification, PushFailure, PushFailureKind, PushHintAccepted,
        PushHintRequest, PushHintSender, PushTextsRequest, PushUseCases, RegisterPushDevice,
    },
};
use agent_room_domain::ids::{AgentId, PushDeviceId, PushHintId, PushInstallationId};
use agent_room_protocol_conformance::generated::ErrorCategory;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Extension, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use axum_extra::extract::CookieJar;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    correlation::CorrelationId,
    error::ApiError,
    features::{
        authentication::{TrustedOrigins, authenticate_session, no_store, origin_matches},
        devices::authenticate_signed_device_request,
    },
};

/// 登记一台手机、报一条提示都很小；交正文最多 50 台手机，每台 3200 个字符以内。
const MAX_BODY_BYTES: usize = 16 * 1_024;
const MAX_TEXTS_BODY_BYTES: usize = 200 * 1_024;
/// Synapse 交来的一条通知带着整个事件（不加密房间里的消息正文），事件最大 64 KiB。
const MAX_NOTIFY_BODY_BYTES: usize = 96 * 1_024;
const DEVICE_HINTS: &str = "/devices/current/push/hints";
/// 太频繁时请发送方隔多久再报（一分钟的窗口）。
const RATE_LIMIT_RETRY_SECONDS: &str = "60";

#[derive(Clone)]
pub(crate) struct PushHttpState {
    push: Arc<dyn PushUseCases>,
    authentication: Arc<dyn AuthenticationUseCases>,
    devices: Arc<dyn DeviceAuthorizationUseCases>,
    secrets: Arc<dyn SecretFactory>,
    trusted_origins: TrustedOrigins,
}

impl PushHttpState {
    pub(crate) fn new(
        push: Arc<dyn PushUseCases>,
        authentication: Arc<dyn AuthenticationUseCases>,
        devices: Arc<dyn DeviceAuthorizationUseCases>,
        secrets: Arc<dyn SecretFactory>,
        frontend_origin: &url::Url,
        desktop_origins: &crate::config::DesktopOrigins,
    ) -> Self {
        Self {
            push,
            authentication,
            devices,
            secrets,
            trusted_origins: TrustedOrigins::new(frontend_origin, desktop_origins),
        }
    }
}

/// 网页和 Bridge 的接口，挂在带凭据的 CORS 里面。
pub(crate) fn router(state: PushHttpState) -> Router {
    Router::new()
        .route("/push/config", get(config))
        .route(
            "/push/devices/{installation_id}",
            put(register).delete(forget),
        )
        .route("/push/hints", post(hint))
        .route(DEVICE_HINTS, post(device_hint))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .merge(
            Router::new()
                .route("/push/hints/{hint_id}/texts", post(texts))
                .route(
                    "/devices/current/push/hints/{hint_id}/texts",
                    post(device_texts),
                )
                .layer(DefaultBodyLimit::max(MAX_TEXTS_BODY_BYTES)),
        )
        .with_state(state)
}

/// Synapse 的推送网关接口：不带凭据，不挂 CORS。
pub(crate) fn gateway_router(push: Arc<dyn PushUseCases>) -> Router {
    Router::new()
        .route("/_matrix/push/v1/notify", post(notify))
        .layer(DefaultBodyLimit::max(MAX_NOTIFY_BODY_BYTES))
        .with_state(push)
}

#[derive(Serialize)]
struct ConfigResponse {
    available: bool,
}

async fn config(State(state): State<PushHttpState>) -> Response {
    no_store(
        Json(ConfigResponse {
            available: state.push.available(),
        })
        .into_response(),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RegisterBody {
    platform: String,
    app_id: String,
    apns_environment: String,
    apns_token: String,
    preview_key: String,
    locale: String,
    #[serde(default)]
    device_name: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RegisteredResponse {
    device_id: Uuid,
}

async fn register(
    State(state): State<PushHttpState>,
    Extension(correlation_id): Extension<CorrelationId>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    let actor = match person(&state, &headers, &jar, correlation_id).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let (Some(installation_id), Ok(body)) = (
        installation_id(&installation),
        serde_json::from_slice::<RegisterBody>(&body),
    ) else {
        return invalid(correlation_id);
    };
    let Ok(preview_key) = URL_SAFE_NO_PAD.decode(body.preview_key.as_bytes()) else {
        return invalid(correlation_id);
    };
    let result = state
        .push
        .register_device(RegisterPushDevice {
            actor,
            installation_id,
            platform: body.platform,
            app_id: body.app_id,
            environment: body.apns_environment,
            token: body.apns_token,
            preview_key,
            locale: body.locale,
            device_name: body.device_name,
        })
        .await;
    match result {
        Ok(device_id) => no_store(
            Json(RegisteredResponse {
                device_id: device_id.as_uuid(),
            })
            .into_response(),
        ),
        Err(failure) => failure_response(&failure, correlation_id),
    }
}

async fn forget(
    State(state): State<PushHttpState>,
    Extension(correlation_id): Extension<CorrelationId>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    jar: CookieJar,
) -> Response {
    let actor = match person(&state, &headers, &jar, correlation_id).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Some(installation_id) = installation_id(&installation) else {
        return invalid(correlation_id);
    };
    match state
        .push
        .forget_device(ForgetPushDevice {
            actor,
            installation_id,
        })
        .await
    {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(failure) => failure_response(&failure, correlation_id),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HintBody {
    room_id: String,
    event_id: String,
    #[serde(default)]
    mentions: Vec<String>,
    #[serde(default)]
    everyone: bool,
    #[serde(default)]
    reply_to: Option<String>,
    /// 只有 Bridge 带：替哪个本机 Agent 报。
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HintResponse {
    /// 没有要封存正文的手机时为空。
    hint_id: Option<Uuid>,
    recipients: Vec<RecipientResponse>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecipientResponse {
    device_id: Uuid,
    preview_key: String,
}

impl From<PushHintAccepted> for HintResponse {
    fn from(accepted: PushHintAccepted) -> Self {
        Self {
            hint_id: accepted.hint_id.map(PushHintId::as_uuid),
            recipients: accepted
                .recipients
                .into_iter()
                .map(|recipient| RecipientResponse {
                    device_id: recipient.device_id.as_uuid(),
                    preview_key: URL_SAFE_NO_PAD.encode(recipient.preview_key.as_bytes()),
                })
                .collect(),
        }
    }
}

async fn hint(
    State(state): State<PushHttpState>,
    Extension(correlation_id): Extension<CorrelationId>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    let actor = match person(&state, &headers, &jar, correlation_id).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Ok(body) = serde_json::from_slice::<HintBody>(&body) else {
        return invalid(correlation_id);
    };
    if body.agent_id.is_some() {
        return invalid(correlation_id);
    }
    let sender = PushHintSender::Person {
        matrix_user_id: actor.matrix_user_id,
    };
    hint_as(&state, sender, body, correlation_id).await
}

async fn device_hint(
    State(state): State<PushHttpState>,
    Extension(correlation_id): Extension<CorrelationId>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal_id = match device(&state, &headers, DEVICE_HINTS, &body, correlation_id).await {
        Ok(principal_id) => principal_id,
        Err(response) => return response,
    };
    let Ok(body) = serde_json::from_slice::<HintBody>(&body) else {
        return invalid(correlation_id);
    };
    let Some(agent_id) = body.agent_id.as_deref().and_then(agent_id) else {
        return invalid(correlation_id);
    };
    let sender = PushHintSender::Agent {
        principal_id,
        agent_id,
    };
    hint_as(&state, sender, body, correlation_id).await
}

async fn hint_as(
    state: &PushHttpState,
    sender: PushHintSender,
    body: HintBody,
    correlation_id: CorrelationId,
) -> Response {
    let result = state
        .push
        .hint(PushHintRequest {
            sender,
            matrix_room_id: body.room_id,
            event_id: body.event_id,
            mentions: body.mentions,
            everyone: body.everyone,
            reply_to: body.reply_to,
        })
        .await;
    match result {
        Ok(accepted) => no_store(Json(HintResponse::from(accepted)).into_response()),
        Err(failure) => failure_response(&failure, correlation_id),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TextsBody {
    texts: Vec<SealedText>,
    /// 只有 Bridge 带，和报提示时的一样。
    #[serde(default)]
    agent_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SealedText {
    device_id: String,
    sealed: String,
}

async fn texts(
    State(state): State<PushHttpState>,
    Extension(correlation_id): Extension<CorrelationId>,
    Path(hint): Path<String>,
    headers: HeaderMap,
    jar: CookieJar,
    body: Bytes,
) -> Response {
    let actor = match person(&state, &headers, &jar, correlation_id).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let Ok(body) = serde_json::from_slice::<TextsBody>(&body) else {
        return invalid(correlation_id);
    };
    if body.agent_id.is_some() {
        return invalid(correlation_id);
    }
    let sender = PushHintSender::Person {
        matrix_user_id: actor.matrix_user_id,
    };
    texts_as(&state, sender, &hint, body, correlation_id).await
}

async fn device_texts(
    State(state): State<PushHttpState>,
    Extension(correlation_id): Extension<CorrelationId>,
    Path(hint): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let target = format!("{DEVICE_HINTS}/{hint}/texts");
    let principal_id = match device(&state, &headers, &target, &body, correlation_id).await {
        Ok(principal_id) => principal_id,
        Err(response) => return response,
    };
    let Ok(body) = serde_json::from_slice::<TextsBody>(&body) else {
        return invalid(correlation_id);
    };
    let Some(agent_id) = body.agent_id.as_deref().and_then(agent_id) else {
        return invalid(correlation_id);
    };
    let sender = PushHintSender::Agent {
        principal_id,
        agent_id,
    };
    texts_as(&state, sender, &hint, body, correlation_id).await
}

async fn texts_as(
    state: &PushHttpState,
    sender: PushHintSender,
    hint: &str,
    body: TextsBody,
    correlation_id: CorrelationId,
) -> Response {
    let Some(hint_id) = Uuid::parse_str(hint).ok().map(PushHintId::from_uuid) else {
        return invalid(correlation_id);
    };
    let Some(texts) = body
        .texts
        .into_iter()
        .map(|text| {
            Uuid::parse_str(&text.device_id)
                .ok()
                .map(|id| (PushDeviceId::from_uuid(id), text.sealed))
        })
        .collect::<Option<Vec<_>>>()
    else {
        return invalid(correlation_id);
    };
    match state
        .push
        .attach_texts(PushTextsRequest {
            sender,
            hint_id,
            texts,
        })
        .await
    {
        Ok(()) => no_store(StatusCode::ACCEPTED.into_response()),
        Err(failure) => failure_response(&failure, correlation_id),
    }
}

/// Matrix 推送网关接口的请求（只取用得到的几样）。
#[derive(Deserialize)]
struct NotifyBody {
    notification: NotifyNotification,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct NotifyNotification {
    event_id: Option<String>,
    room_id: Option<String>,
    #[serde(rename = "type")]
    event_type: Option<String>,
    sender: Option<String>,
    sender_display_name: Option<String>,
    membership: Option<String>,
    user_is_target: bool,
    content: Option<Value>,
    devices: Vec<NotifyDevice>,
}

#[derive(Deserialize)]
struct NotifyDevice {
    pushkey: String,
}

#[derive(Serialize)]
struct NotifyResponse {
    rejected: Vec<String>,
}

async fn notify(State(push): State<Arc<dyn PushUseCases>>, body: Bytes) -> Response {
    let Ok(NotifyBody { notification }) = serde_json::from_slice::<NotifyBody>(&body) else {
        // 照 Matrix 推送网关接口的规矩回 400，Synapse 会过一会儿重试；格式不对的重试也没用，
        // 但它只来自我们自己的 Synapse。
        return StatusCode::BAD_REQUEST.into_response();
    };
    let text = notification
        .content
        .as_ref()
        .and_then(|content| content.pointer("/preview/conversation/text"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let rejected = push
        .gateway_notify(GatewayNotification {
            event_id: notification.event_id,
            room_id: notification.room_id,
            event_type: notification.event_type,
            sender: notification.sender,
            sender_display_name: notification.sender_display_name,
            membership: notification.membership,
            user_is_target: notification.user_is_target,
            text,
            pushkeys: notification
                .devices
                .into_iter()
                .map(|device| device.pushkey)
                .collect(),
        })
        .await;
    Json(NotifyResponse { rejected }).into_response()
}

async fn person(
    state: &PushHttpState,
    headers: &HeaderMap,
    jar: &CookieJar,
    correlation_id: CorrelationId,
) -> Result<AuthenticatedPrincipal, Response> {
    if !origin_matches(headers, &state.trusted_origins) {
        return Err(no_store(
            ApiError::new(
                StatusCode::FORBIDDEN,
                "push.invalid_origin",
                ErrorCategory::Authorization,
                "推送请求的来源无效。",
                correlation_id,
            )
            .into_response(),
        ));
    }
    authenticate_session(
        state.authentication.as_ref(),
        jar,
        AuthenticationRequirement::ActiveSession,
        correlation_id,
    )
    .await
}

/// 本机 Bridge 的请求：设备令牌加上对方法、路径和正文的签名。都是 `POST`。
async fn device(
    state: &PushHttpState,
    headers: &HeaderMap,
    target: &str,
    body: &Bytes,
    correlation_id: CorrelationId,
) -> Result<agent_room_domain::ids::PrincipalId, Response> {
    let Ok(body) = std::str::from_utf8(body) else {
        return Err(invalid(correlation_id));
    };
    authenticate_signed_device_request(
        state.devices.as_ref(),
        state.secrets.as_ref(),
        headers,
        "POST",
        target,
        body,
        correlation_id,
    )
    .await
    .map(|device| device.account.principal.id())
}

/// 外壳给的安装编号是它第一次启动时生成的 UUID（Swift 的写法是大写），哪个版本都认。
fn installation_id(value: &str) -> Option<PushInstallationId> {
    Uuid::parse_str(value)
        .ok()
        .filter(|uuid| !uuid.is_nil())
        .map(PushInstallationId::from_uuid)
}

fn agent_id(value: &str) -> Option<AgentId> {
    Uuid::parse_str(value).ok().map(AgentId::from_uuid)
}

fn invalid(correlation_id: CorrelationId) -> Response {
    no_store(ApiError::invalid_request("push.invalid_request", correlation_id).into_response())
}

/// 错误码统一以 `push.` 开头，网页认 `push.unavailable`、`push.hint_rejected`、`push.hint_expired`。
fn failure_response(failure: &PushFailure, correlation_id: CorrelationId) -> Response {
    let (status, code, category, message) = match failure.kind {
        PushFailureKind::Unavailable => (
            StatusCode::CONFLICT,
            "push.unavailable",
            ErrorCategory::Conflict,
            "这台服务器没开推送。",
        ),
        PushFailureKind::InvalidRequest => (
            StatusCode::BAD_REQUEST,
            "push.invalid_request",
            ErrorCategory::Validation,
            "推送的请求格式不对。",
        ),
        PushFailureKind::Forbidden => (
            StatusCode::FORBIDDEN,
            "push.forbidden",
            ErrorCategory::Authorization,
            "不能替这个 Agent 报。",
        ),
        PushFailureKind::HintRejected => (
            StatusCode::NOT_FOUND,
            "push.hint_rejected",
            ErrorCategory::Validation,
            "找不到这条消息，或者不是你发的、已经太旧了。",
        ),
        PushFailureKind::HintExpired => (
            StatusCode::NOT_FOUND,
            "push.hint_expired",
            ErrorCategory::Validation,
            "正文来晚了，推送已经发出去了。",
        ),
        PushFailureKind::RateLimited => (
            StatusCode::TOO_MANY_REQUESTS,
            "push.rate_limited",
            ErrorCategory::Transient,
            "报得太频繁了，过一会儿再报。",
        ),
        PushFailureKind::Dependency => (
            StatusCode::SERVICE_UNAVAILABLE,
            "push.dependency_unavailable",
            ErrorCategory::DependencyUnavailable,
            "推送暂时用不了，请稍后再试。",
        ),
    };
    if matches!(
        failure.kind,
        PushFailureKind::Dependency | PushFailureKind::InvalidRequest
    ) {
        tracing::warn!(
            operation = failure.operation,
            kind = ?failure.kind,
            correlation.id = %correlation_id.as_uuid(),
            "推送请求没成"
        );
    }
    let mut response =
        ApiError::new(status, code, category, message, correlation_id).into_response();
    if failure.kind == PushFailureKind::RateLimited {
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from_static(RATE_LIMIT_RETRY_SECONDS),
        );
    }
    no_store(response)
}

#[cfg(test)]
mod tests;
