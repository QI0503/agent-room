//! 推送在内存里攒着的几样：等正文的提示、一条消息找了谁、每台设备每间房合并中的“别的消息”和上一次推的
//! 时间、Synapse 交来的不加密房间里的提到你、发送方的频率。都有上限，到点就扔，一个控制面副本。

use std::collections::{HashMap, HashSet};

use agent_room_domain::{
    ids::{PushDeviceId, PushHintId},
    push::{PushKind, PushReason},
};

use crate::ports::{PushDeviceRecord, PushRoom, SealedPushPreview};

/// 发送方报完“找你”以后等正文多久。
pub const HINT_TEXT_WAIT_MS: i64 = 6_000;
/// 一条消息找了谁，记多久：Synapse 交来的同一条在这段时间里不再当“别的消息”推。
pub const ADDRESSED_MEMORY_MS: i64 = 60_000;
/// Synapse 交来的先攒多久再推：等发送方报“找你”。
pub const BATCH_DELAY_MS: i64 = 10_000;
/// 同一台设备、同一间房的“别的消息”最多多久推一次。
pub const ACTIVITY_INTERVAL_MS: i64 = 120_000;
/// 一个发送方一分钟最多报多少次。
pub const HINTS_PER_MINUTE: u32 = 120;
const RATE_WINDOW_MS: i64 = 60_000;
/// Synapse 交来的通知不带事件的时间，按收到的时间往前算一点：读到的位置记的是事件的服务器时间，
/// 刚读到这一条时也要算读过。
const ARRIVAL_SKEW_MS: i64 = 2_000;
const MAX_HINTS: usize = 2_000;
const MAX_ADDRESSED: usize = 50_000;
const MAX_BATCHES: usize = 20_000;
const MAX_LATE: usize = 20_000;

/// 一台设备要推的一条“找你”。
#[derive(Debug, Clone)]
pub struct HintRecipient {
    pub device: PushDeviceRecord,
    pub reason: PushReason,
}

#[derive(Debug, Clone)]
pub struct PendingHint {
    pub sender: String,
    pub sender_name: String,
    pub room: PushRoom,
    pub event_id: String,
    pub event_at: i64,
    pub recipients: Vec<HintRecipient>,
    pub texts: HashMap<PushDeviceId, SealedPushPreview>,
    pub due: i64,
}

/// 到点该推的一条。
#[derive(Debug, Clone)]
pub struct Delivery {
    pub device: PushDeviceRecord,
    pub room: PushRoom,
    pub kind: PushKind,
    pub event_id: Option<String>,
    /// 读到的位置在这一刻以后就不推了。
    pub event_at: i64,
    pub sender_name: Option<String>,
    pub count: Option<u32>,
    pub text: DeliveryText,
}

#[derive(Debug, Clone)]
pub enum DeliveryText {
    None,
    /// 发送方封存好的。
    Sealed(SealedPushPreview),
    /// 服务器读得到的（不加密的房间、网络 Agent），推之前由服务器封存。
    Plain(String),
}

/// Synapse 交来、还在攒着的“别的消息”。
#[derive(Debug, Clone)]
struct ActivityBatch {
    device: PushDeviceRecord,
    room: PushRoom,
    events: Vec<String>,
    latest_at: i64,
    due: i64,
}

/// Synapse 交来的不加密房间里提到你的：等一会儿，发送方报过的就不再推。
#[derive(Debug, Clone)]
struct LateMention {
    device: PushDeviceRecord,
    room: PushRoom,
    event_id: String,
    at: i64,
    sender_name: Option<String>,
    text: Option<String>,
    due: i64,
}

/// Synapse 交来的一条。
#[derive(Debug, Clone)]
pub enum Arrival {
    /// 加密房间里的一条：先攒着。
    Encrypted { event_id: String },
    /// 不加密房间里提到他的一条。
    Mention {
        event_id: String,
        sender_name: Option<String>,
        text: Option<String>,
    },
    /// 邀请他进房间。
    Invite { sender_name: Option<String> },
}

#[derive(Debug, Default)]
pub struct PushState {
    hints: HashMap<PushHintId, PendingHint>,
    /// （房间，事件）→ 这条找了谁、记到什么时候。
    addressed: HashMap<(String, String), (HashSet<String>, i64)>,
    batches: HashMap<(PushDeviceId, String), ActivityBatch>,
    last_activity: HashMap<(PushDeviceId, String), i64>,
    late: Vec<LateMention>,
    ready: Vec<Delivery>,
    rates: HashMap<String, (i64, u32)>,
}

impl PushState {
    /// 这个发送方这一分钟还能不能报。
    pub fn allow_hint(&mut self, sender: &str, now: i64) -> bool {
        let entry = self.rates.entry(sender.to_owned()).or_insert((now, 0));
        if now - entry.0 >= RATE_WINDOW_MS {
            *entry = (now, 0);
        }
        if entry.1 >= HINTS_PER_MINUTE {
            return false;
        }
        entry.1 += 1;
        true
    }

    /// 记下这条消息找了谁：Synapse 交来的同一条不再当“别的消息”和“提到你”推。
    pub fn note_addressed(&mut self, room: &str, event: &str, users: HashSet<String>, now: i64) {
        if self.addressed.len() >= MAX_ADDRESSED {
            self.addressed.retain(|_, (_, until)| *until > now);
            if self.addressed.len() >= MAX_ADDRESSED {
                return;
            }
        }
        self.addressed.insert(
            (room.to_owned(), event.to_owned()),
            (users, now + ADDRESSED_MEMORY_MS),
        );
    }

    /// 这条消息已经有人报过“点了谁”。
    pub fn was_hinted(&self, room: &str, event: &str) -> bool {
        self.addressed
            .contains_key(&(room.to_owned(), event.to_owned()))
    }

    fn was_addressed(&self, room: &str, event: &str, user: &str) -> bool {
        self.addressed
            .get(&(room.to_owned(), event.to_owned()))
            .is_some_and(|(users, _)| users.contains(user))
    }

    /// 存一条等正文的提示；满了回 `false`。
    pub fn hold_hint(&mut self, id: PushHintId, hint: PendingHint) -> bool {
        if self.hints.len() >= MAX_HINTS {
            return false;
        }
        self.hints.insert(id, hint);
        true
    }

    /// 发送方交来正文：只认这次回过的设备，交了就该推了。没有这条（过期、发送方不对）回 `false`。
    pub fn attach_texts(
        &mut self,
        id: PushHintId,
        sender: &str,
        texts: Vec<(PushDeviceId, SealedPushPreview)>,
        now: i64,
    ) -> bool {
        let Some(hint) = self.hints.get_mut(&id) else {
            return false;
        };
        if hint.sender != sender {
            return false;
        }
        for (device, sealed) in texts {
            if hint
                .recipients
                .iter()
                .any(|recipient| recipient.device.id == device)
            {
                hint.texts.insert(device, sealed);
            }
        }
        hint.due = now;
        true
    }

    /// Synapse 交来一条：找过他的不管，加密的攒起来，提到他的等一会儿，邀请马上推。
    pub fn arrive(&mut self, device: PushDeviceRecord, room: PushRoom, arrival: Arrival, now: i64) {
        match arrival {
            Arrival::Encrypted { event_id } => {
                if self.was_addressed(&room.matrix_room_id, &event_id, &device.matrix_user_id) {
                    return;
                }
                let key = (device.id, room.matrix_room_id.clone());
                if !self.batches.contains_key(&key) && self.batches.len() >= MAX_BATCHES {
                    return;
                }
                let batch = self.batches.entry(key).or_insert_with(|| ActivityBatch {
                    device,
                    room,
                    events: Vec::new(),
                    latest_at: now - ARRIVAL_SKEW_MS,
                    due: now + BATCH_DELAY_MS,
                });
                if !batch.events.contains(&event_id) {
                    batch.events.push(event_id);
                }
                batch.latest_at = now - ARRIVAL_SKEW_MS;
            }
            Arrival::Mention {
                event_id,
                sender_name,
                text,
            } => {
                if self.late.len() >= MAX_LATE
                    || self.was_addressed(&room.matrix_room_id, &event_id, &device.matrix_user_id)
                {
                    return;
                }
                self.late.push(LateMention {
                    device,
                    room,
                    event_id,
                    at: now - ARRIVAL_SKEW_MS,
                    sender_name,
                    text,
                    due: now + BATCH_DELAY_MS,
                });
            }
            Arrival::Invite { sender_name } => self.ready.push(Delivery {
                device,
                room,
                kind: PushKind::Invite,
                event_id: None,
                event_at: now,
                sender_name,
                count: None,
                text: DeliveryText::None,
            }),
        }
    }

    /// 到点的都拿出来：等完正文的提示、攒够了的“别的消息”、没人报过的提到你、邀请。顺带扔掉过期的记录。
    pub fn take_due(&mut self, now: i64) -> Vec<Delivery> {
        let mut due = std::mem::take(&mut self.ready);
        self.take_hints(now, &mut due);
        self.take_late(now, &mut due);
        self.take_batches(now, &mut due);
        self.addressed.retain(|_, (_, until)| *until > now);
        self.rates
            .retain(|_, (start, _)| now - *start < RATE_WINDOW_MS);
        self.last_activity
            .retain(|_, at| now - *at < ACTIVITY_INTERVAL_MS * 5);
        due
    }

    fn take_hints(&mut self, now: i64, due: &mut Vec<Delivery>) {
        let ready: Vec<PushHintId> = self
            .hints
            .iter()
            .filter(|(_, hint)| hint.due <= now)
            .map(|(id, _)| *id)
            .collect();
        for id in ready {
            let Some(mut hint) = self.hints.remove(&id) else {
                continue;
            };
            for recipient in hint.recipients {
                let text = hint
                    .texts
                    .remove(&recipient.device.id)
                    .map_or(DeliveryText::None, DeliveryText::Sealed);
                due.push(Delivery {
                    device: recipient.device,
                    room: hint.room.clone(),
                    kind: recipient.reason.into(),
                    event_id: Some(hint.event_id.clone()),
                    event_at: hint.event_at,
                    sender_name: Some(hint.sender_name.clone()),
                    count: None,
                    text,
                });
            }
        }
    }

    fn take_late(&mut self, now: i64, due: &mut Vec<Delivery>) {
        let (ready, waiting): (Vec<LateMention>, Vec<LateMention>) = std::mem::take(&mut self.late)
            .into_iter()
            .partition(|mention| mention.due <= now);
        self.late = waiting;
        for mention in ready {
            if self.was_addressed(
                &mention.room.matrix_room_id,
                &mention.event_id,
                &mention.device.matrix_user_id,
            ) {
                continue;
            }
            due.push(Delivery {
                device: mention.device,
                room: mention.room,
                kind: PushKind::Mention,
                event_id: Some(mention.event_id),
                event_at: mention.at,
                sender_name: mention.sender_name,
                count: None,
                text: mention.text.map_or(DeliveryText::None, DeliveryText::Plain),
            });
        }
    }

    fn take_batches(&mut self, now: i64, due: &mut Vec<Delivery>) {
        let ready: Vec<(PushDeviceId, String)> = self
            .batches
            .iter()
            .filter(|(_, batch)| batch.due <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in ready {
            let Some(mut batch) = self.batches.remove(&key) else {
                continue;
            };
            let user = batch.device.matrix_user_id.clone();
            let room = batch.room.matrix_room_id.clone();
            batch
                .events
                .retain(|event| !self.was_addressed(&room, event, &user));
            if batch.events.is_empty() {
                continue;
            }
            // 两分钟里推过这间房：接着攒，到点再一起推。
            if let Some(last) = self.last_activity.get(&key)
                && now - last < ACTIVITY_INTERVAL_MS
            {
                batch.due = last + ACTIVITY_INTERVAL_MS;
                self.batches.insert(key, batch);
                continue;
            }
            self.last_activity.insert(key, now);
            due.push(Delivery {
                device: batch.device,
                room: batch.room,
                kind: PushKind::Activity,
                event_id: None,
                event_at: batch.latest_at,
                sender_name: None,
                count: Some(u32::try_from(batch.events.len()).unwrap_or(u32::MAX)),
                text: DeliveryText::None,
            });
        }
    }
}

#[cfg(test)]
mod tests;
