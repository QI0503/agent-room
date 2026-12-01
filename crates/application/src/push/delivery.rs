//! 到点的推出去：先看免打扰、暂停提醒、读到的位置，再封存“谁、在哪”，带上正文，交给 APNs。

use agent_room_domain::push::PushKind;
use futures_util::{StreamExt as _, stream};

use super::{
    PersonalWorkspace, PushRound, PushService,
    payload::{PushContext, apns_payload, text_plaintext},
    state::{Delivery, DeliveryText},
};
use crate::ports::{ApnsOutcome, ApnsRequest, ApnsUrgency, SealedPushPreview};

/// 个人工作区读一次用多久：读到的位置会变，不能留太久。
const WORKSPACE_TTL_MS: i64 = 15_000;
const MAX_CACHED_WORKSPACES: usize = 5_000;
/// 一轮里同时发几条。
const CONCURRENT_DELIVERIES: usize = 8;

enum Outcome {
    Delivered,
    Skipped,
    Failed,
    Unregistered,
}

impl PushService {
    pub(super) async fn flush_internal(&self) -> PushRound {
        let now = self.now();
        let due = self.state().take_due(now);
        let mut round = PushRound::default();
        if due.is_empty() {
            return round;
        }
        let outcomes: Vec<Outcome> = stream::iter(due)
            .map(|delivery| self.deliver(delivery, now))
            .buffer_unordered(CONCURRENT_DELIVERIES)
            .collect()
            .await;
        for outcome in outcomes {
            match outcome {
                Outcome::Delivered => round.delivered += 1,
                Outcome::Skipped => round.skipped += 1,
                Outcome::Failed => round.failed += 1,
                Outcome::Unregistered => round.unregistered += 1,
            }
        }
        round
    }

    async fn deliver(&self, delivery: Delivery, now: i64) -> Outcome {
        let workspace = self.workspace(&delivery.device.matrix_user_id, now).await;
        if should_skip(&workspace, &delivery, now) {
            return Outcome::Skipped;
        }
        let Some((context, text)) = self.seal(&delivery) else {
            return Outcome::Failed;
        };
        let tag = self
            .sealer
            .room_tag(&delivery.device.pushkey, &delivery.room.matrix_room_id);
        let alerts = delivery.kind.alerts();
        let request = ApnsRequest {
            token: delivery.device.token.clone(),
            environment: delivery.device.environment,
            urgency: if alerts {
                ApnsUrgency::Alert
            } else {
                ApnsUrgency::Passive
            },
            collapse_id: (!alerts && !tag.is_empty()).then(|| tag.clone()),
            payload: apns_payload(
                delivery.kind,
                delivery.device.locale.language(),
                &tag,
                &context,
                text.as_ref(),
            ),
        };
        match self.apns.send(&request).await {
            ApnsOutcome::Delivered => Outcome::Delivered,
            ApnsOutcome::Unregistered => {
                self.unregister(&delivery).await;
                Outcome::Unregistered
            }
            ApnsOutcome::Rejected | ApnsOutcome::Unavailable => Outcome::Failed,
        }
    }

    /// 封存“谁、在哪”，再按情况封存正文（服务器读得到的那种）。
    fn seal(&self, delivery: &Delivery) -> Option<(SealedPushPreview, Option<SealedPushPreview>)> {
        let key = &delivery.device.preview_key;
        let context = PushContext {
            kind: delivery.kind,
            event_id: delivery.event_id.as_deref(),
            sender: delivery.sender_name.as_deref(),
            room: &delivery.room,
            count: delivery.count,
        };
        let sealed_context = self.sealer.seal(&context.plaintext(), key).ok()?;
        let text = match &delivery.text {
            DeliveryText::None => None,
            DeliveryText::Sealed(sealed) => Some(sealed.clone()),
            DeliveryText::Plain(text) => delivery
                .event_id
                .as_deref()
                .and_then(|event_id| self.sealer.seal(&text_plaintext(event_id, text), key).ok()),
        };
        Some((sealed_context, text))
    }

    /// APNs 说令牌没了：删这台设备和它在 Synapse 上的 pusher。
    async fn unregister(&self, delivery: &Delivery) {
        let device = &delivery.device;
        if self
            .devices
            .remove_push_device_by_id(device.id)
            .await
            .is_ok()
        {
            let _ = self
                .matrix
                .remove_pusher(
                    &device.matrix_user_id,
                    &self.settings.pusher_app_id(device.environment),
                    &device.pushkey,
                )
                .await;
        }
    }

    /// 读个人工作区，留 15 秒。读不到当什么都没写过：宁可多推一条。
    async fn workspace(&self, user: &str, now: i64) -> PersonalWorkspace {
        if let Some((workspace, at)) = self.cached_workspaces().get(user)
            && now - at < WORKSPACE_TTL_MS
        {
            return workspace.clone();
        }
        let Ok(document) = self.matrix.personal_workspace(user).await else {
            return PersonalWorkspace::empty();
        };
        let workspace = PersonalWorkspace::parse(document.as_ref());
        let mut cache = self.cached_workspaces();
        if cache.len() >= MAX_CACHED_WORKSPACES {
            cache.retain(|_, (_, at)| now - *at < WORKSPACE_TTL_MS);
        }
        cache.insert(user.to_owned(), (workspace.clone(), now));
        workspace
    }

    fn cached_workspaces(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, (PersonalWorkspace, i64)>>
    {
        self.workspaces
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// 暂停提醒、开了免打扰、已经在别的设备上读到了，都不推。邀请不看读到的位置（房间里还没有他）。
fn should_skip(workspace: &PersonalWorkspace, delivery: &Delivery, now: i64) -> bool {
    if workspace.paused_at(now) || workspace.muted.contains(&delivery.room.matrix_room_id) {
        return true;
    }
    delivery.kind != PushKind::Invite
        && workspace.has_read(
            &delivery.room.matrix_room_id,
            delivery.event_id.as_deref(),
            delivery.event_at,
        )
}
