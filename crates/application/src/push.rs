//! iOS 推送（`specs/ios-app/push.md`）。
//!
//! - 登记：iOS 应用里的网页把 APNs 令牌和预览公钥交上来，这里存设备、以应用服务替本人在 Synapse 上
//!   登记 pusher 和“提到我”的推送规则。
//! - 找你的消息：发送方报“这条点了谁”，这里核对事件和房间里的人，回要封存正文的设备，等正文（最多
//!   6 秒）再推。
//! - 别的消息、邀请：Synapse 经 pusher 交来，加密房间里的同一间房合并成一条不响的，邀请马上推。
//! - 推之前看免打扰、暂停提醒、读到的位置（个人工作区），推的时候服务器只封存“谁、在哪”。
//!
//! 等着的提示、合并中的批次都在内存里（[`state`]），由控制面每半秒调一次 [`PushUseCases::flush_due`]。

mod delivery;
mod payload;
mod state;
mod workspace;

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use agent_room_domain::{
    ids::{AgentId, PrincipalId, PushDeviceId, PushHintId, PushInstallationId},
    push::{
        ApnsEnvironment, ApnsToken, PUSH_HINT_MAX_DEVICES, PushAddressing, PushDeviceName,
        PushLocale, PushPreviewKey, addressed_people,
    },
};
pub use payload::{PushContext, room_path, text_plaintext};
pub use workspace::{Pause, PersonalWorkspace, ReadPosition};

use crate::{
    authentication::AuthenticatedPrincipal,
    ports::{
        ApnsGateway, Clock, IdentifierFactory, MatrixPusher, PortFuture, PushDeviceRegistration,
        PushDeviceStore, PushDirectory, PushMatrixGateway, PushPreviewSealer, PushRoom,
        PushRoomKind, SealedPushPreview,
    },
};

use self::state::{Arrival, HINT_TEXT_WAIT_MS, HintRecipient, PendingHint, PushState};

/// 发送方报的事件最多多旧：太旧的不再推（重放、补报都没意义）。
const HINT_EVENT_MAX_AGE_MS: i64 = 5 * 60_000;
/// 平台只认 `ios`。
const PLATFORM_IOS: &str = "ios";
/// Agent Room 消息事件的类型前缀：不加密的房间里 Synapse 只因为“提到我”的规则交来这一种。
pub const MESSAGE_EVENT_PREFIX: &str = "io.github.rainyflash.agentroom.message.preview.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushSettings {
    pub enabled: bool,
    /// APNs 的主题，也就是应用标识（`dev.agent-room.ios`）。
    pub app_id: String,
    /// Synapse 推给控制面的地址（`…/_matrix/push/v1/notify`）。
    pub gateway_url: String,
}

impl PushSettings {
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            app_id: "dev.agent-room.ios".to_owned(),
            gateway_url: String::new(),
        }
    }

    /// Synapse 上 pusher 的 `app_id`：沙盒环境另起一个，免得和正式环境的同一台手机撞上。
    fn pusher_app_id(&self, environment: ApnsEnvironment) -> String {
        match environment {
            ApnsEnvironment::Production => self.app_id.clone(),
            ApnsEnvironment::Sandbox => format!("{}.sandbox", self.app_id),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushFailureKind {
    /// 部署没开推送。
    Unavailable,
    InvalidRequest,
    Forbidden,
    /// 报的事件对不上（找不到、不是这个发送方发的、太旧）。
    HintRejected,
    /// 提示过期了（正文来晚了），推送已经只带“谁、在哪”发出去了。
    HintExpired,
    RateLimited,
    /// 库或聊天服务器用不了。
    Dependency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushFailure {
    pub operation: &'static str,
    pub kind: PushFailureKind,
}

impl PushFailure {
    const fn new(operation: &'static str, kind: PushFailureKind) -> Self {
        Self { operation, kind }
    }
}

pub type PushResult<T> = Result<T, PushFailure>;

#[derive(Debug, Clone)]
pub struct RegisterPushDevice {
    pub actor: AuthenticatedPrincipal,
    pub installation_id: PushInstallationId,
    pub platform: String,
    pub app_id: String,
    pub environment: String,
    pub token: String,
    pub preview_key: Vec<u8>,
    pub locale: String,
    pub device_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ForgetPushDevice {
    pub actor: AuthenticatedPrincipal,
    pub installation_id: PushInstallationId,
}

/// 谁在报“找你”。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushHintSender {
    /// 网页上的人。
    Person { matrix_user_id: String },
    /// Bridge 替这个账户下的一个本机 Agent 报。
    Agent {
        principal_id: PrincipalId,
        agent_id: AgentId,
    },
    /// 控制面自己（网络 Agent）。
    Server { matrix_user_id: String },
}

#[derive(Debug, Clone)]
pub struct PushHintRequest {
    pub sender: PushHintSender,
    pub matrix_room_id: String,
    pub event_id: String,
    pub mentions: Vec<String>,
    pub everyone: bool,
    pub reply_to: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushHintRecipient {
    pub device_id: PushDeviceId,
    pub preview_key: PushPreviewKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushHintAccepted {
    /// 没有要封存正文的设备时为空：发送方不用再交正文。
    pub hint_id: Option<PushHintId>,
    pub recipients: Vec<PushHintRecipient>,
}

#[derive(Debug, Clone)]
pub struct PushTextsRequest {
    pub sender: PushHintSender,
    pub hint_id: PushHintId,
    pub texts: Vec<(PushDeviceId, String)>,
}

/// Synapse 推送网关接口交来的一条通知里用得到的几样（控制面的 HTTP 层从 JSON 里取出来）。
#[derive(Debug, Clone, Default)]
pub struct GatewayNotification {
    pub event_id: Option<String>,
    pub room_id: Option<String>,
    pub event_type: Option<String>,
    pub sender: Option<String>,
    pub sender_display_name: Option<String>,
    pub membership: Option<String>,
    pub user_is_target: bool,
    /// 不加密的 Agent Room 消息的正文（`preview.conversation.text`）。
    pub text: Option<String>,
    pub pushkeys: Vec<String>,
}

/// 一轮推了多少：控制面拿去记日志和指标，不带名字和房间。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PushRound {
    pub delivered: u32,
    pub skipped: u32,
    pub failed: u32,
    pub unregistered: u32,
}

pub trait PushUseCases: Send + Sync {
    fn available(&self) -> bool;

    fn register_device(
        &self,
        request: RegisterPushDevice,
    ) -> PortFuture<'_, PushResult<PushDeviceId>>;

    fn forget_device(&self, request: ForgetPushDevice) -> PortFuture<'_, PushResult<()>>;

    /// 发送方报“这条点了谁”。
    fn hint(&self, request: PushHintRequest) -> PortFuture<'_, PushResult<PushHintAccepted>>;

    /// 发送方交来每台设备封存好的正文。
    fn attach_texts(&self, request: PushTextsRequest) -> PortFuture<'_, PushResult<()>>;

    /// 控制面自己发的消息（网络 Agent）：报完就由服务器封存正文推。
    fn announce(
        &self,
        request: PushHintRequest,
        text: Option<String>,
    ) -> PortFuture<'_, PushResult<()>>;

    /// Synapse 交来的一条；回认不出的 `pushkey`，Synapse 会删掉那些 pusher。
    fn gateway_notify(&self, notification: GatewayNotification) -> PortFuture<'_, Vec<String>>;

    /// 到点的都推出去。
    fn flush_due(&self) -> PortFuture<'_, PushRound>;
}

pub struct PushDependencies {
    pub settings: PushSettings,
    pub devices: Arc<dyn PushDeviceStore>,
    pub directory: Arc<dyn PushDirectory>,
    pub matrix: Arc<dyn PushMatrixGateway>,
    pub sealer: Arc<dyn PushPreviewSealer>,
    pub apns: Arc<dyn ApnsGateway>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdentifierFactory>,
}

pub struct PushService {
    settings: PushSettings,
    devices: Arc<dyn PushDeviceStore>,
    directory: Arc<dyn PushDirectory>,
    matrix: Arc<dyn PushMatrixGateway>,
    sealer: Arc<dyn PushPreviewSealer>,
    apns: Arc<dyn ApnsGateway>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdentifierFactory>,
    state: Mutex<PushState>,
    workspaces: Mutex<HashMap<String, (PersonalWorkspace, i64)>>,
}

impl PushService {
    pub fn new(dependencies: PushDependencies) -> Self {
        Self {
            settings: dependencies.settings,
            devices: dependencies.devices,
            directory: dependencies.directory,
            matrix: dependencies.matrix,
            sealer: dependencies.sealer,
            apns: dependencies.apns,
            clock: dependencies.clock,
            ids: dependencies.ids,
            state: Mutex::new(PushState::default()),
            workspaces: Mutex::new(HashMap::new()),
        }
    }

    fn new_hint_id(&self) -> PushHintId {
        PushHintId::from_uuid(self.ids.room_catalog_id().as_uuid())
    }

    fn now(&self) -> i64 {
        self.clock.now().value()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, PushState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn require_enabled(&self, operation: &'static str) -> PushResult<()> {
        if self.settings.enabled {
            Ok(())
        } else {
            Err(PushFailure::new(operation, PushFailureKind::Unavailable))
        }
    }

    async fn register_internal(&self, request: RegisterPushDevice) -> PushResult<PushDeviceId> {
        const OPERATION: &str = "push.register";
        self.require_enabled(OPERATION)?;
        let invalid = || PushFailure::new(OPERATION, PushFailureKind::InvalidRequest);
        if request.platform != PLATFORM_IOS || request.app_id != self.settings.app_id {
            return Err(invalid());
        }
        let environment = ApnsEnvironment::parse(&request.environment).map_err(|_| invalid())?;
        let token = ApnsToken::parse(&request.token).map_err(|_| invalid())?;
        let preview_key =
            PushPreviewKey::from_bytes(&request.preview_key).map_err(|_| invalid())?;
        let locale = PushLocale::parse(&request.locale).map_err(|_| invalid())?;
        let device_name = request
            .device_name
            .as_deref()
            .map(PushDeviceName::parse)
            .transpose()
            .map_err(|_| invalid())?;
        let pushkey = self
            .sealer
            .new_pushkey()
            .map_err(|_| PushFailure::new(OPERATION, PushFailureKind::Dependency))?;
        let saved = self
            .devices
            .save_push_device(PushDeviceRegistration {
                id: PushDeviceId::from_uuid(self.ids.room_catalog_id().as_uuid()),
                principal_id: request.actor.principal_id,
                installation_id: request.installation_id,
                app_id: self.settings.app_id.clone(),
                environment,
                token,
                preview_key,
                pushkey,
                locale,
                device_name,
                now: self.clock.now(),
            })
            .await
            .map_err(|_| PushFailure::new(OPERATION, PushFailureKind::Dependency))?;
        for displaced in &saved.displaced {
            // 让出来的旧登记：删不掉的由 Synapse 推过来时回 rejected 再删。
            let _ = self
                .matrix
                .remove_pusher(
                    &displaced.matrix_user_id,
                    &self.settings.pusher_app_id(displaced.environment),
                    &displaced.pushkey,
                )
                .await;
        }
        let device = &saved.device;
        let app_id = self.settings.pusher_app_id(device.environment);
        let pusher = MatrixPusher {
            user_id: &device.matrix_user_id,
            app_id: &app_id,
            pushkey: &device.pushkey,
            gateway_url: &self.settings.gateway_url,
            lang: device.locale.as_str(),
            device_display_name: device
                .device_name
                .as_ref()
                .map_or("iPhone", PushDeviceName::as_str),
        };
        self.matrix
            .set_pusher(pusher)
            .await
            .map_err(|_| PushFailure::new(OPERATION, PushFailureKind::Dependency))?;
        self.matrix
            .ensure_mention_rule(&device.matrix_user_id)
            .await
            .map_err(|_| PushFailure::new(OPERATION, PushFailureKind::Dependency))?;
        Ok(device.id)
    }

    async fn forget_internal(&self, request: ForgetPushDevice) -> PushResult<()> {
        const OPERATION: &str = "push.forget";
        let removed = self
            .devices
            .remove_push_device(request.actor.principal_id, request.installation_id)
            .await
            .map_err(|_| PushFailure::new(OPERATION, PushFailureKind::Dependency))?;
        if let Some(device) = removed {
            let _ = self
                .matrix
                .remove_pusher(
                    &device.matrix_user_id,
                    &self.settings.pusher_app_id(device.environment),
                    &device.pushkey,
                )
                .await;
        }
        Ok(())
    }

    async fn sender_matrix_user(
        &self,
        sender: &PushHintSender,
        operation: &'static str,
    ) -> PushResult<String> {
        match sender {
            PushHintSender::Person { matrix_user_id }
            | PushHintSender::Server { matrix_user_id } => Ok(matrix_user_id.clone()),
            PushHintSender::Agent {
                principal_id,
                agent_id,
            } => self
                .directory
                .owned_agent_matrix_user(*principal_id, *agent_id)
                .await
                .map_err(|_| PushFailure::new(operation, PushFailureKind::Dependency))?
                .ok_or_else(|| PushFailure::new(operation, PushFailureKind::Forbidden)),
        }
    }

    /// 核对事件、算出找谁、记下来，回要推的设备（还没推）。
    async fn resolve_hint(
        &self,
        request: &PushHintRequest,
        operation: &'static str,
    ) -> PushResult<Option<PendingHint>> {
        let dependency = |_| PushFailure::new(operation, PushFailureKind::Dependency);
        let rejected = || PushFailure::new(operation, PushFailureKind::HintRejected);
        let sender = self.sender_matrix_user(&request.sender, operation).await?;
        let now = self.now();
        if !self.state().allow_hint(&sender, now) {
            return Err(PushFailure::new(operation, PushFailureKind::RateLimited));
        }
        let room = self
            .directory
            .push_room(&request.matrix_room_id)
            .await
            .map_err(|_| PushFailure::new(operation, PushFailureKind::Dependency))?
            .ok_or_else(rejected)?;
        let facts = self
            .matrix
            .event_facts(&sender, &request.matrix_room_id, &request.event_id)
            .await
            .map_err(dependency)?
            .ok_or_else(rejected)?;
        if facts.sender != sender || now - facts.origin_server_ts > HINT_EVENT_MAX_AGE_MS {
            return Err(rejected());
        }
        // 同一条报过了（网页发到一半刷新了页面会再报一次）：不再推第二遍。
        if self
            .state()
            .was_hinted(&request.matrix_room_id, &request.event_id)
        {
            return Ok(None);
        }
        let members = self
            .matrix
            .joined_members(&sender, &request.matrix_room_id)
            .await
            .map_err(dependency)?;
        let addressed = addressed_people(&PushAddressing {
            sender: &sender,
            mentions: &request.mentions,
            everyone: request.everyone,
            reply_to: request.reply_to.as_deref(),
            direct_peer: direct_peer(&room, &sender),
            members: &members,
            encrypted: room.encrypted,
        });
        let users: Vec<String> = addressed.iter().map(|(user, _)| user.clone()).collect();
        self.state().note_addressed(
            &request.matrix_room_id,
            &request.event_id,
            users.iter().cloned().collect::<HashSet<_>>(),
            now,
        );
        if users.is_empty() {
            return Ok(None);
        }
        let devices = self
            .devices
            .push_devices_for_users(&users, PUSH_HINT_MAX_DEVICES)
            .await
            .map_err(|_| PushFailure::new(operation, PushFailureKind::Dependency))?;
        if devices.is_empty() {
            return Ok(None);
        }
        let reasons: HashMap<String, _> = addressed.into_iter().collect();
        let recipients = devices
            .into_iter()
            .filter_map(|device| {
                reasons
                    .get(&device.matrix_user_id)
                    .map(|reason| HintRecipient {
                        reason: *reason,
                        device,
                    })
            })
            .collect();
        let sender_name = self
            .directory
            .push_sender_name(&sender)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| localpart(&sender));
        Ok(Some(PendingHint {
            sender,
            sender_name,
            room,
            event_id: request.event_id.clone(),
            event_at: facts.origin_server_ts,
            recipients,
            texts: HashMap::new(),
            due: now + HINT_TEXT_WAIT_MS,
        }))
    }

    async fn hint_internal(&self, request: PushHintRequest) -> PushResult<PushHintAccepted> {
        const OPERATION: &str = "push.hint";
        let nothing = PushHintAccepted {
            hint_id: None,
            recipients: Vec::new(),
        };
        if !self.settings.enabled {
            return Ok(nothing);
        }
        let Some(hint) = self.resolve_hint(&request, OPERATION).await? else {
            return Ok(nothing);
        };
        let recipients = hint
            .recipients
            .iter()
            .map(|recipient| PushHintRecipient {
                device_id: recipient.device.id,
                preview_key: recipient.device.preview_key.clone(),
            })
            .collect();
        let id = self.new_hint_id();
        if !self.state().hold_hint(id, hint) {
            return Err(PushFailure::new(OPERATION, PushFailureKind::Dependency));
        }
        Ok(PushHintAccepted {
            hint_id: Some(id),
            recipients,
        })
    }

    async fn attach_internal(&self, request: PushTextsRequest) -> PushResult<()> {
        const OPERATION: &str = "push.texts";
        self.require_enabled(OPERATION)?;
        let sender = self.sender_matrix_user(&request.sender, OPERATION).await?;
        let mut texts = Vec::with_capacity(request.texts.len());
        for (device, sealed) in request.texts {
            let sealed = SealedPushPreview::parse(&sealed)
                .ok_or_else(|| PushFailure::new(OPERATION, PushFailureKind::InvalidRequest))?;
            texts.push((device, sealed));
        }
        let now = self.now();
        if self
            .state()
            .attach_texts(request.hint_id, &sender, texts, now)
        {
            Ok(())
        } else {
            Err(PushFailure::new(OPERATION, PushFailureKind::HintExpired))
        }
    }

    async fn announce_internal(
        &self,
        request: PushHintRequest,
        text: Option<String>,
    ) -> PushResult<()> {
        const OPERATION: &str = "push.announce";
        if !self.settings.enabled {
            return Ok(());
        }
        let Some(mut hint) = self.resolve_hint(&request, OPERATION).await? else {
            return Ok(());
        };
        if let Some(text) = text {
            let plaintext = text_plaintext(&hint.event_id, &text);
            for recipient in &hint.recipients {
                if let Ok(sealed) = self.sealer.seal(&plaintext, &recipient.device.preview_key) {
                    hint.texts.insert(recipient.device.id, sealed);
                }
            }
        }
        hint.due = self.now();
        let id = self.new_hint_id();
        if self.state().hold_hint(id, hint) {
            Ok(())
        } else {
            Err(PushFailure::new(OPERATION, PushFailureKind::Dependency))
        }
    }

    async fn notify_internal(&self, notification: GatewayNotification) -> Vec<String> {
        let mut rejected = Vec::new();
        let (Some(room_id), Some(event_type)) = (
            notification.room_id.as_deref(),
            notification.event_type.as_deref(),
        ) else {
            return rejected;
        };
        let mut room: Option<PushRoom> = None;
        for pushkey in &notification.pushkeys {
            let device = match self.devices.push_device_by_pushkey(pushkey).await {
                Ok(Some(device)) => device,
                Ok(None) => {
                    rejected.push(pushkey.clone());
                    continue;
                }
                Err(_) => continue,
            };
            let Some(arrival) = arrival(&notification, event_type, &device.matrix_user_id) else {
                continue;
            };
            if room.is_none() {
                room = self.directory.push_room(room_id).await.ok().flatten();
            }
            let Some(room) = room.clone() else {
                return rejected;
            };
            let now = self.now();
            self.state().arrive(device, room, arrival, now);
        }
        rejected
    }
}

/// Synapse 交来的这一条对这个人算什么；不推的回 `None`。
fn arrival(notification: &GatewayNotification, event_type: &str, user: &str) -> Option<Arrival> {
    let event_id = notification.event_id.clone();
    if event_type == "m.room.encrypted" {
        return Some(Arrival::Encrypted {
            event_id: event_id?,
        });
    }
    if event_type.starts_with(MESSAGE_EVENT_PREFIX) {
        if notification.sender.as_deref() == Some(user) {
            return None;
        }
        return Some(Arrival::Mention {
            event_id: event_id?,
            sender_name: notification.sender_display_name.clone(),
            text: notification.text.clone(),
        });
    }
    if event_type == "m.room.member"
        && notification.membership.as_deref() == Some("invite")
        && notification.user_is_target
    {
        return Some(Arrival::Invite {
            sender_name: notification.sender_display_name.clone(),
        });
    }
    None
}

/// 私聊的对方：人发的找 Agent，Agent 发的找人。不是私聊、发送方不在这一对里回 `None`。
fn direct_peer<'a>(room: &'a PushRoom, sender: &str) -> Option<&'a str> {
    match &room.kind {
        PushRoomKind::Direct { person, agent } if sender == person => Some(agent),
        PushRoomKind::Direct { person, agent } if sender == agent => Some(person),
        _ => None,
    }
}

fn localpart(matrix_user_id: &str) -> String {
    matrix_user_id
        .trim_start_matches('@')
        .split(':')
        .next()
        .unwrap_or(matrix_user_id)
        .to_owned()
}

impl PushUseCases for PushService {
    fn available(&self) -> bool {
        self.settings.enabled
    }

    fn register_device(
        &self,
        request: RegisterPushDevice,
    ) -> PortFuture<'_, PushResult<PushDeviceId>> {
        Box::pin(self.register_internal(request))
    }

    fn forget_device(&self, request: ForgetPushDevice) -> PortFuture<'_, PushResult<()>> {
        Box::pin(self.forget_internal(request))
    }

    fn hint(&self, request: PushHintRequest) -> PortFuture<'_, PushResult<PushHintAccepted>> {
        Box::pin(self.hint_internal(request))
    }

    fn attach_texts(&self, request: PushTextsRequest) -> PortFuture<'_, PushResult<()>> {
        Box::pin(self.attach_internal(request))
    }

    fn announce(
        &self,
        request: PushHintRequest,
        text: Option<String>,
    ) -> PortFuture<'_, PushResult<()>> {
        Box::pin(self.announce_internal(request, text))
    }

    fn gateway_notify(&self, notification: GatewayNotification) -> PortFuture<'_, Vec<String>> {
        Box::pin(self.notify_internal(notification))
    }

    fn flush_due(&self) -> PortFuture<'_, PushRound> {
        Box::pin(self.flush_internal())
    }
}
