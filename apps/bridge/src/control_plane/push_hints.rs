//! iOS 推送（`specs/ios-app/push.md` 的 P6）：本机 Agent 发完一条，经控制面
//! `/devices/current/push/hints` 下的设备签名路由报“点了谁”，再把每台手机封存好的正文交上去。签名对着
//! 请求原样的方法、路径和正文，正文里带 `agentId`，控制面核对它属于这台电脑的账户。

use std::sync::Arc;

use agent_room_application::ports::PortFuture;
use agent_room_bridge_core::session::ControlPlaneRequestAuthorizer;
use agent_room_domain::ids::AgentId;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use url::Url;

use super::{
    ControlPlaneHttpConfig, ControlPlaneHttpConfigurationError, configured_client,
    read_limited_response_body, signed_request_headers,
};

const HINTS: &str = "/devices/current/push/hints";
/// 控制面一次最多回这么多台手机。
const MAX_RECIPIENTS: usize = 50;

/// 发完的一条里和推送有关的几样。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushHintReport {
    pub agent_id: AgentId,
    pub room_id: String,
    pub event_id: String,
    pub mentions: Vec<String>,
    pub everyone: bool,
    /// 回复的那句是谁说的（Matrix ID）。
    pub reply_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushHintRecipient {
    pub device_id: String,
    /// 65 字节的未压缩 P-256 点。
    pub preview_key: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PushHintAnswer {
    /// 没有要封存正文的手机时为空。
    pub hint_id: Option<String>,
    pub recipients: Vec<PushHintRecipient>,
}

/// 报不成：只少一条推送，调用方记一条调试日志就算了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushHintFailure {
    /// 没授权、连不上、超时、控制面回错误。
    Unavailable,
    /// 控制面回的不像样。
    InvalidResponse,
}

pub trait ControlPlanePushHints: Send + Sync {
    fn hint<'a>(
        &'a self,
        report: &'a PushHintReport,
    ) -> PortFuture<'a, Result<PushHintAnswer, PushHintFailure>>;

    /// `texts` 是（设备 ID，封存好的正文）。
    fn texts<'a>(
        &'a self,
        agent_id: AgentId,
        hint_id: &'a str,
        texts: &'a [(String, String)],
    ) -> PortFuture<'a, Result<(), PushHintFailure>>;
}

pub struct ReqwestControlPlanePushHints {
    client: Client,
    base_url: Url,
    authorizer: Arc<dyn ControlPlaneRequestAuthorizer>,
}

impl ReqwestControlPlanePushHints {
    /// 创建按设备签名报推送提示的 HTTP 网关。
    ///
    /// # Errors
    ///
    /// 控制面地址、明文传输边界、超时或 HTTP 客户端配置无效时返回错误。
    pub fn new(
        config: &ControlPlaneHttpConfig,
        authorizer: Arc<dyn ControlPlaneRequestAuthorizer>,
    ) -> Result<Self, ControlPlaneHttpConfigurationError> {
        let (client, base_url) = configured_client(config)?;
        Ok(Self {
            client,
            base_url,
            authorizer,
        })
    }

    async fn post(&self, target: &str, body: String) -> Result<Vec<u8>, PushHintFailure> {
        let authorized = self
            .authorizer
            .authorize("POST", target, &body)
            .await
            .map_err(|_| PushHintFailure::Unavailable)?;
        let url = self
            .base_url
            .join(target.trim_start_matches('/'))
            .map_err(|_| PushHintFailure::Unavailable)?;
        let request = signed_request_headers(
            self.client
                .post(url)
                .header(reqwest::header::CONTENT_TYPE, "application/json"),
            &authorized,
            "POST",
            target,
        )
        .map_err(|()| PushHintFailure::Unavailable)?;
        let response = request
            .body(body)
            .send()
            .await
            .map_err(|_| PushHintFailure::Unavailable)?;
        if !response.status().is_success() {
            return Err(PushHintFailure::Unavailable);
        }
        read_limited_response_body(response)
            .await
            .map_err(|()| PushHintFailure::InvalidResponse)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HintBody<'a> {
    room_id: &'a str,
    event_id: &'a str,
    mentions: &'a [String],
    everyone: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<&'a str>,
    agent_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HintResponse {
    hint_id: Option<String>,
    recipients: Vec<RecipientResponse>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecipientResponse {
    device_id: String,
    preview_key: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TextsBody<'a> {
    texts: Vec<SealedText<'a>>,
    agent_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SealedText<'a> {
    device_id: &'a str,
    sealed: &'a str,
}

impl ControlPlanePushHints for ReqwestControlPlanePushHints {
    fn hint<'a>(
        &'a self,
        report: &'a PushHintReport,
    ) -> PortFuture<'a, Result<PushHintAnswer, PushHintFailure>> {
        Box::pin(async move {
            let body = serde_json::to_string(&HintBody {
                room_id: &report.room_id,
                event_id: &report.event_id,
                mentions: &report.mentions,
                everyone: report.everyone,
                reply_to: report.reply_to.as_deref(),
                agent_id: report.agent_id.to_string(),
            })
            .map_err(|_| PushHintFailure::InvalidResponse)?;
            let bytes = self.post(HINTS, body).await?;
            parse_answer(&bytes)
        })
    }

    fn texts<'a>(
        &'a self,
        agent_id: AgentId,
        hint_id: &'a str,
        texts: &'a [(String, String)],
    ) -> PortFuture<'a, Result<(), PushHintFailure>> {
        Box::pin(async move {
            if hint_id.is_empty()
                || !hint_id
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            {
                return Err(PushHintFailure::InvalidResponse);
            }
            let body = serde_json::to_string(&TextsBody {
                texts: texts
                    .iter()
                    .map(|(device_id, sealed)| SealedText { device_id, sealed })
                    .collect(),
                agent_id: agent_id.to_string(),
            })
            .map_err(|_| PushHintFailure::InvalidResponse)?;
            self.post(&format!("{HINTS}/{hint_id}/texts"), body)
                .await
                .map(|_| ())
        })
    }
}

fn parse_answer(bytes: &[u8]) -> Result<PushHintAnswer, PushHintFailure> {
    let response: HintResponse =
        serde_json::from_slice(bytes).map_err(|_| PushHintFailure::InvalidResponse)?;
    if response.recipients.len() > MAX_RECIPIENTS {
        return Err(PushHintFailure::InvalidResponse);
    }
    let recipients = response
        .recipients
        .into_iter()
        .map(|recipient| {
            let preview_key = URL_SAFE_NO_PAD
                .decode(recipient.preview_key.as_bytes())
                .ok()
                .filter(|key| key.len() == 65 && key.first() == Some(&0x04))?;
            Some(PushHintRecipient {
                device_id: recipient.device_id,
                preview_key,
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(PushHintFailure::InvalidResponse)?;
    Ok(PushHintAnswer {
        hint_id: response.hint_id,
        recipients,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 回答里的公钥要是_65_字节的未压缩点() {
        let key = URL_SAFE_NO_PAD.encode([4_u8; 65]);
        let answer = parse_answer(
            format!(
                r#"{{"hintId":"0198b601-77a1-7bb8-83eb-a8fe68c97e51","recipients":[{{"deviceId":"d","previewKey":"{key}"}}]}}"#
            )
            .as_bytes(),
        )
        .expect("像样");
        assert_eq!(answer.recipients[0].preview_key, vec![4_u8; 65]);
        assert_eq!(
            parse_answer(br#"{"hintId":null,"recipients":[]}"#),
            Ok(PushHintAnswer::default())
        );
        for wrong in [
            format!(
                r#"{{"hintId":"h","recipients":[{{"deviceId":"d","previewKey":"{}"}}]}}"#,
                URL_SAFE_NO_PAD.encode([2_u8; 65])
            ),
            r#"{"hintId":"h","recipients":[{"deviceId":"d","previewKey":"AAAA"}]}"#.to_owned(),
            r#"{"hintId":"h","recipients":[],"extra":1}"#.to_owned(),
        ] {
            assert_eq!(
                parse_answer(wrong.as_bytes()),
                Err(PushHintFailure::InvalidResponse),
                "{wrong}"
            );
        }
    }
}
