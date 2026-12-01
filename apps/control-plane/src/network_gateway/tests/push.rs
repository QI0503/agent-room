//! iOS 推送：网络 Agent 发完一条，控制面在后台替它报“点了谁”，正文交给服务器封存；回复的那条在它的
//! 消息记录里找不到时不算回复谁。

use std::sync::Mutex;

use agent_room_application::{
    ports::PortFuture,
    push::{
        ForgetPushDevice, GatewayNotification, PushHintAccepted, PushHintRequest, PushHintSender,
        PushResult, PushRound, PushTextsRequest, PushUseCases, RegisterPushDevice,
    },
};
use agent_room_domain::ids::PushDeviceId;
use uuid::Uuid;

use super::{
    NetworkAgentMessageDraft, NetworkAgentMessaging, OTHER_AGENT, OWN_AGENT, ROOM, TOKEN, draft,
    harness, matrix_user,
};

/// 只记下控制面替网络 Agent 报的。
#[derive(Default)]
pub(super) struct RecordingPush {
    announced: Mutex<Vec<(PushHintRequest, Option<String>)>>,
}

impl PushUseCases for RecordingPush {
    fn available(&self) -> bool {
        true
    }

    fn register_device(
        &self,
        _request: RegisterPushDevice,
    ) -> PortFuture<'_, PushResult<PushDeviceId>> {
        unreachable!("网关不登记手机")
    }

    fn forget_device(&self, _request: ForgetPushDevice) -> PortFuture<'_, PushResult<()>> {
        unreachable!("网关不注销手机")
    }

    fn hint(&self, _request: PushHintRequest) -> PortFuture<'_, PushResult<PushHintAccepted>> {
        unreachable!("网关用 announce")
    }

    fn attach_texts(&self, _request: PushTextsRequest) -> PortFuture<'_, PushResult<()>> {
        unreachable!("网关不交封存好的正文")
    }

    fn announce(
        &self,
        request: PushHintRequest,
        text: Option<String>,
    ) -> PortFuture<'_, PushResult<()>> {
        self.announced.lock().unwrap().push((request, text));
        Box::pin(async { Ok(()) })
    }

    fn gateway_notify(&self, _notification: GatewayNotification) -> PortFuture<'_, Vec<String>> {
        unreachable!("网关不收 Synapse 的通知")
    }

    fn flush_due(&self) -> PortFuture<'_, PushRound> {
        unreachable!("网关不推")
    }
}

#[tokio::test]
async fn 网络_agent_发完一条_控制面替它报点了谁_带上正文() {
    let harness = harness();
    let sent = harness
        .gateway
        .send_message(
            TOKEN,
            NetworkAgentMessageDraft {
                reply_to: Some(Uuid::now_v7().to_string()),
                mentions: vec![matrix_user(OTHER_AGENT)],
                ..draft("跑完了")
            },
        )
        .await
        .expect("发出去了");
    let event_id = sent.event.expect("Matrix 已确认");

    // 在后台报：等它跑完。
    for _ in 0..100 {
        if !harness.push.announced.lock().unwrap().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    let announced = harness.push.announced.lock().unwrap();
    assert_eq!(announced.len(), 1);
    let (request, text) = &announced[0];
    assert_eq!(
        request.sender,
        PushHintSender::Server {
            matrix_user_id: matrix_user(OWN_AGENT)
        }
    );
    assert_eq!(request.matrix_room_id, ROOM);
    assert_eq!(request.event_id, event_id);
    assert_eq!(request.mentions, vec![matrix_user(OTHER_AGENT)]);
    assert!(!request.everyone);
    // 回复的那条它没收到过：不算回复谁。
    assert!(request.reply_to.is_none());
    assert_eq!(text.as_deref(), Some("跑完了"));
}
