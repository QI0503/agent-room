//! iOS 推送（`specs/ios-app/push.md` 的 P6）：本机 Agent 发完一条，在后台报“点了谁”，再给控制面回来的
//! 每台手机封存正文（`{"v":1,"eventId":…,"text":…}`，只有那台手机解得开）。
//!
//! 报不成只少一条推送，不挡发言、不报错，只记调试日志。不加密的房间里没点名、没回复的不报：Synapse
//! 自己会把点了名的交给推送网关，别的不推。加密的房间（私人房间、子房间、私聊）都报：私聊里 Agent 说的
//! 每一句都推给人，Bridge 不知道这间是不是私聊，由控制面判断。

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};

use agent_room_application::{ports::PushPreviewSealer, push::text_plaintext};
use agent_room_bridge::control_plane::push_hints::{
    ControlPlanePushHints, PushHintFailure, PushHintReport,
};
use agent_room_domain::{ids::AgentId, push::PushPreviewKey};
use agent_room_message_crypto_adapter::PushPreviewCrypto;

/// 记着最近报过的几条：同一条不报两遍（发布服务重试时可能又回同一个事件）。
const REMEMBERED_EVENTS: usize = 256;

/// 发完的一条。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpokenMessage {
    pub(crate) agent_id: AgentId,
    pub(crate) room_id: String,
    pub(crate) event_id: String,
    pub(crate) mentions: Vec<String>,
    pub(crate) everyone: bool,
    /// 回复的那句是谁说的（Matrix ID）。
    pub(crate) reply_to: Option<String>,
    pub(crate) text: String,
    pub(crate) encrypted: bool,
}

impl SpokenMessage {
    fn worth_reporting(&self) -> bool {
        self.encrypted || self.everyone || self.reply_to.is_some() || !self.mentions.is_empty()
    }
}

pub(crate) struct PushHints {
    gateway: Arc<dyn ControlPlanePushHints>,
    sealer: Arc<dyn PushPreviewSealer>,
    reported: Mutex<VecDeque<String>>,
}

impl PushHints {
    pub(crate) fn new(gateway: Arc<dyn ControlPlanePushHints>) -> Self {
        Self::with_sealer(gateway, Arc::new(PushPreviewCrypto))
    }

    fn with_sealer(
        gateway: Arc<dyn ControlPlanePushHints>,
        sealer: Arc<dyn PushPreviewSealer>,
    ) -> Self {
        Self {
            gateway,
            sealer,
            reported: Mutex::new(VecDeque::new()),
        }
    }

    /// 在后台报，马上返回。
    pub(crate) fn report(self: &Arc<Self>, spoken: SpokenMessage) {
        if !spoken.worth_reporting() || !self.remember(&spoken.event_id) {
            return;
        }
        let hints = self.clone();
        tokio::spawn(async move {
            if let Err(failure) = hints.report_now(spoken).await {
                tracing::debug!(?failure, "这一条没报成推送");
            }
        });
    }

    /// 第一次见到这条回 `true`。
    fn remember(&self, event_id: &str) -> bool {
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        if reported.iter().any(|seen| seen == event_id) {
            return false;
        }
        if reported.len() >= REMEMBERED_EVENTS {
            reported.pop_front();
        }
        reported.push_back(event_id.to_owned());
        true
    }

    async fn report_now(&self, spoken: SpokenMessage) -> Result<(), PushHintFailure> {
        let report = PushHintReport {
            agent_id: spoken.agent_id,
            room_id: spoken.room_id,
            event_id: spoken.event_id,
            mentions: spoken.mentions,
            everyone: spoken.everyone,
            reply_to: spoken.reply_to,
        };
        let answer = self.gateway.hint(&report).await?;
        let Some(hint_id) = answer.hint_id else {
            return Ok(());
        };
        let plaintext = text_plaintext(&report.event_id, &spoken.text);
        let texts: Vec<(String, String)> = answer
            .recipients
            .into_iter()
            .filter_map(|recipient| {
                // 这一台的公钥不对就不带正文，它照样收到“谁、在哪”。
                let key = PushPreviewKey::from_bytes(&recipient.preview_key).ok()?;
                let sealed = self.sealer.seal(&plaintext, &key).ok()?;
                Some((recipient.device_id, sealed.as_str().to_owned()))
            })
            .collect();
        if texts.is_empty() {
            return Ok(());
        }
        self.gateway.texts(report.agent_id, &hint_id, &texts).await
    }
}

#[cfg(test)]
mod tests;
