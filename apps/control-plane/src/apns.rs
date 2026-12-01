//! 把推送交给苹果（APNs，`specs/ios-app/push.md`“APNs 负载”“部署”）。
//!
//! - 用 Apple Developer 里建的钥匙（`.p8`，ES256）签一张令牌，带在 `authorization: bearer` 上。苹果要求
//!   令牌 20 到 60 分钟换一次，太勤会被限流：这里留 50 分钟，苹果说令牌不对（403）时作废马上换。
//! - 按设备登记的环境选主机：Xcode 直接装的调试版走沙盒，TestFlight 和 App Store 的走正式环境，
//!   同一把钥匙两边都能用。
//! - 只记推没推成和苹果给的原因，不记令牌、负载。

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use agent_room_application::ports::{
    ApnsGateway, ApnsOutcome, ApnsRequest, ApnsUrgency, Clock, PortFuture,
};
use agent_room_domain::push::ApnsEnvironment;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::{StatusCode, header::HeaderValue};
use serde::{Deserialize, Serialize};
use url::Url;

const PRODUCTION_HOST: &str = "https://api.push.apple.com";
const SANDBOX_HOST: &str = "https://api.sandbox.push.apple.com";
/// 一张令牌用多久：苹果要求 20 到 60 分钟之间换。
const TOKEN_LIFETIME: Duration = Duration::from_mins(50);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// 苹果回的错误只有一句 `{"reason": …}`，多读没用。
const MAX_RESPONSE_BYTES: usize = 4 * 1_024;
/// 推不到的时候苹果替我们存多久：找你的留一天，“别的消息”留一小时（过了也没意义）。
const ALERT_EXPIRATION_SECONDS: i64 = 24 * 60 * 60;
const PASSIVE_EXPIRATION_SECONDS: i64 = 60 * 60;
/// `apns-collapse-id` 最多 64 字节。
const MAX_COLLAPSE_ID_BYTES: usize = 64;

/// PEM 的头尾。拆成两段写：仓库的凭据扫描（`tools/check-secrets.mjs`）见到连着的一整句就当成私钥。
const PEM_BEGIN: &str = concat!("-----BEGIN ", "PRIVATE KEY-----");
const PEM_END: &str = concat!("-----END ", "PRIVATE KEY-----");

/// 钥匙读不出来、签不了令牌：控制面起不来。
#[derive(Debug, thiserror::Error)]
pub(crate) enum ApnsSetupError {
    #[error("APNs 钥匙不是 PEM 格式的 PKCS#8（Apple Developer 下载的 .p8）")]
    InvalidKey,
    #[error("APNs 钥匙签不了令牌")]
    SigningFailed,
    #[error("建不起到 APNs 的 HTTP 客户端")]
    Client,
}

pub(crate) struct ApnsSettings {
    pub(crate) key_id: String,
    pub(crate) team_id: String,
    pub(crate) topic: String,
    /// `.p8` 的内容。
    pub(crate) key_pem: String,
}

/// 两个环境的主机；测试里换成本机的假 APNs。
#[derive(Debug, Clone)]
pub(crate) struct ApnsHosts {
    pub(crate) production: Url,
    pub(crate) sandbox: Url,
}

impl ApnsHosts {
    pub(crate) fn apple() -> Result<Self, ApnsSetupError> {
        let parse = |host| Url::parse(host).map_err(|_| ApnsSetupError::Client);
        Ok(Self {
            production: parse(PRODUCTION_HOST)?,
            sandbox: parse(SANDBOX_HOST)?,
        })
    }
}

pub(crate) struct ApnsClient {
    client: reqwest::Client,
    hosts: ApnsHosts,
    key: EncodingKey,
    key_id: String,
    team_id: String,
    topic: HeaderValue,
    clock: Arc<dyn Clock>,
    token: Mutex<Option<(String, Instant)>>,
}

#[derive(Serialize)]
struct Claims<'a> {
    iss: &'a str,
    iat: i64,
}

#[derive(Deserialize)]
struct Rejection {
    reason: Option<String>,
}

impl ApnsClient {
    pub(crate) fn new(
        settings: ApnsSettings,
        hosts: ApnsHosts,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, ApnsSetupError> {
        let key = EncodingKey::from_ec_der(&pem_der(&settings.key_pem)?);
        let topic =
            HeaderValue::from_str(&settings.topic).map_err(|_| ApnsSetupError::InvalidKey)?;
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ApnsSetupError::Client)?;
        let apns = Self {
            client,
            hosts,
            key,
            key_id: settings.key_id,
            team_id: settings.team_id,
            topic,
            clock,
            token: Mutex::new(None),
        };
        // 起来时先签一张：钥匙不对就别起来，免得开着推送却一条也推不出去。
        apns.sign().ok_or(ApnsSetupError::SigningFailed)?;
        Ok(apns)
    }

    fn sign(&self) -> Option<String> {
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(self.key_id.clone());
        let claims = Claims {
            iss: &self.team_id,
            iat: self.clock.now().value() / 1_000,
        };
        jsonwebtoken::encode(&header, &claims, &self.key).ok()
    }

    /// 留着的令牌没过期就接着用，过期了重签。
    fn bearer(&self) -> Option<String> {
        let mut cached = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((token, signed_at)) = cached.as_ref()
            && signed_at.elapsed() < TOKEN_LIFETIME
        {
            return Some(token.clone());
        }
        let token = self.sign()?;
        *cached = Some((token.clone(), Instant::now()));
        Some(token)
    }

    fn forget_bearer(&self) {
        *self.token.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn endpoint(&self, request: &ApnsRequest) -> Option<Url> {
        let host = match request.environment {
            ApnsEnvironment::Production => &self.hosts.production,
            ApnsEnvironment::Sandbox => &self.hosts.sandbox,
        };
        host.join(&format!("/3/device/{}", request.token.as_str()))
            .ok()
    }

    async fn send_internal(&self, request: &ApnsRequest) -> ApnsOutcome {
        let (Some(endpoint), Some(bearer)) = (self.endpoint(request), self.bearer()) else {
            return ApnsOutcome::Unavailable;
        };
        let (priority, expires_in) = match request.urgency {
            ApnsUrgency::Alert => ("10", ALERT_EXPIRATION_SECONDS),
            ApnsUrgency::Passive => ("5", PASSIVE_EXPIRATION_SECONDS),
        };
        let mut call = self
            .client
            .post(endpoint)
            .bearer_auth(bearer)
            .header("apns-push-type", "alert")
            .header("apns-topic", self.topic.clone())
            .header("apns-priority", priority)
            .header(
                "apns-expiration",
                (self.clock.now().value() / 1_000 + expires_in).to_string(),
            )
            .json(&request.payload);
        if let Some(collapse) = request
            .collapse_id
            .as_deref()
            .filter(|id| !id.is_empty() && id.len() <= MAX_COLLAPSE_ID_BYTES)
        {
            call = call.header("apns-collapse-id", collapse);
        }
        let response = match call.send().await {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(
                    timeout = error.is_timeout(),
                    connect = error.is_connect(),
                    "推送没交给 APNs：连不上或超时"
                );
                return ApnsOutcome::Unavailable;
            }
        };
        let status = response.status();
        if status.is_success() {
            return ApnsOutcome::Delivered;
        }
        let reason = rejection_reason(response).await;
        let outcome = outcome_for(status, reason.as_deref());
        if status == StatusCode::FORBIDDEN {
            // 令牌不对或过期：作废，下一条重签。
            self.forget_bearer();
        }
        if outcome != ApnsOutcome::Unregistered {
            tracing::warn!(
                status = status.as_u16(),
                reason = reason.as_deref().unwrap_or("-"),
                "APNs 没收这条推送"
            );
        }
        outcome
    }
}

impl ApnsGateway for ApnsClient {
    fn send<'a>(&'a self, request: &'a ApnsRequest) -> PortFuture<'a, ApnsOutcome> {
        Box::pin(self.send_internal(request))
    }
}

/// 没开推送时用它：一条也不发。推送服务关着时本来就不会走到这里。
pub(crate) struct ApnsDisabled;

impl ApnsGateway for ApnsDisabled {
    fn send<'a>(&'a self, _request: &'a ApnsRequest) -> PortFuture<'a, ApnsOutcome> {
        Box::pin(async { ApnsOutcome::Unavailable })
    }
}

/// 苹果的错误原因（`reason`）：读不出来就是 `None`。
async fn rejection_reason(response: reqwest::Response) -> Option<String> {
    let body = response.bytes().await.ok()?;
    if body.len() > MAX_RESPONSE_BYTES {
        return None;
    }
    serde_json::from_slice::<Rejection>(&body)
        .ok()
        .and_then(|rejection| rejection.reason)
        .filter(|reason| {
            reason.len() <= 64 && reason.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

/// 苹果的回答怎么算：令牌没了的删设备；苹果那边忙、我们的令牌不对的算这次没推成；别的算这一条被拒。
fn outcome_for(status: StatusCode, reason: Option<&str>) -> ApnsOutcome {
    match (status, reason) {
        (StatusCode::GONE, _)
        | (
            StatusCode::BAD_REQUEST,
            Some("BadDeviceToken" | "DeviceTokenNotForTopic" | "Unregistered"),
        ) => ApnsOutcome::Unregistered,
        (StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS, _) => ApnsOutcome::Unavailable,
        (status, _) if status.is_server_error() => ApnsOutcome::Unavailable,
        _ => ApnsOutcome::Rejected,
    }
}

/// `.p8` 是 PEM 包着的 PKCS#8：去掉头尾两行，中间的 Base64 就是 DER。
fn pem_der(pem: &str) -> Result<Vec<u8>, ApnsSetupError> {
    let pem = pem.trim();
    let body = pem
        .strip_prefix(PEM_BEGIN)
        .and_then(|rest| rest.strip_suffix(PEM_END))
        .ok_or(ApnsSetupError::InvalidKey)?;
    let base64: String = body.split_whitespace().collect();
    STANDARD
        .decode(base64)
        .map_err(|_| ApnsSetupError::InvalidKey)
}

#[cfg(test)]
mod tests;
