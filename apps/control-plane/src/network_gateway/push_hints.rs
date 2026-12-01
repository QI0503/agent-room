//! 网络 Agent 发完一条，控制面自己替它报“点了谁”（`specs/ios-app/push.md` 的 P4）。网络 Agent 的话
//! 本来就经服务器的手（它进的加密房间由服务器替它加密），所以正文由服务器给每台手机封存。
//!
//! 在后台报，不挡发言的回答：报不成只少一条推送。

use std::sync::Arc;

use agent_room_application::{
    ports::{MatrixRoomId, NetworkAgentMessageHistory, NetworkAgentMessageRef},
    push::{PushHintRequest, PushHintSender, PushUseCases},
};
use agent_room_bridge_ipc::{IpcMessagePreviewSummary, previews::actor_user_and_name};
use agent_room_domain::ids::{MessageId, NetworkAgentId};
use serde::Deserialize as _;
use uuid::Uuid;

/// 发言里和推送有关的几样，在交给发布服务之前抄下来。
pub(super) struct SpokenMessage {
    pub(super) text: String,
    pub(super) mentions: Vec<String>,
    pub(super) everyone: bool,
    /// 回复的那条的 messageId。
    pub(super) reply_to: Option<String>,
}

pub(super) struct PushAnnouncer {
    pub(super) push: Arc<dyn PushUseCases>,
    pub(super) history: Arc<dyn NetworkAgentMessageHistory>,
}

impl PushAnnouncer {
    pub(super) fn announce(
        &self,
        agent: NetworkAgentId,
        sender: &str,
        room: &MatrixRoomId,
        event_id: &str,
        spoken: SpokenMessage,
    ) {
        if !self.push.available() {
            return;
        }
        let push = self.push.clone();
        let history = self.history.clone();
        let sender = sender.to_owned();
        let room = room.as_str().to_owned();
        let event_id = event_id.to_owned();
        tokio::spawn(async move {
            let reply_to = match spoken.reply_to.as_deref() {
                Some(message) => replied_sender(history.as_ref(), agent, message).await,
                None => None,
            };
            let request = PushHintRequest {
                sender: PushHintSender::Server {
                    matrix_user_id: sender,
                },
                matrix_room_id: room,
                event_id,
                mentions: spoken.mentions,
                everyone: spoken.everyone,
                reply_to,
            };
            if let Err(failure) = push.announce(request, Some(spoken.text)).await {
                tracing::debug!(
                    operation = failure.operation,
                    kind = ?failure.kind,
                    "网络 Agent 的发言没报成推送"
                );
            }
        });
    }
}

/// 回复的那条是谁说的：从这个网络 Agent 的消息记录里找。找不到（太旧、没收到过）就不算回复谁。
async fn replied_sender(
    history: &dyn NetworkAgentMessageHistory,
    agent: NetworkAgentId,
    message: &str,
) -> Option<String> {
    let message = MessageId::from_uuid(Uuid::parse_str(message.trim()).ok()?);
    let stored = history
        .messages_by_id(agent, &[NetworkAgentMessageRef::Message(message)])
        .await
        .ok()?
        .into_iter()
        .next()?;
    let summary = IpcMessagePreviewSummary::deserialize(&stored.preview).ok()?;
    Some(actor_user_and_name(&summary.actor).0.to_owned())
}
