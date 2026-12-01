use std::{collections::HashMap, sync::Arc, time::Duration};

use agent_room_application::ports::{
    Clock, MatrixEventId, MatrixFailureKind, MatrixRoomAccess, MatrixRoomEncryption, MatrixRoomId,
    PortFuture,
};
use agent_room_bridge_core::{
    agent_identity::BridgeAgentIdentity,
    handoffs::{
        ApproveHandoffRequest, HandoffConsumptionOutcome, HandoffContentFailureKind,
        HandoffDeliveryFailure, HandoffDeliveryFailureKind, HandoffDeliveryOutcome,
        HandoffDeliveryService, HandoffReceptionFailure, HandoffReceptionFailureKind,
        HandoffReceptionService, HandoffResolutionOutcome, HandoffStoreFailureKind,
        HandoffTransportFailureKind, TargetedHandoffInboxService,
        TargetedHandoffInboxServiceFailure, TargetedHandoffInboxServiceFailureKind,
        handoff_source_matches_projection,
    },
    messages::{
        AutomationAuthorizationDenial, AutomationAuthorizationFailure,
        AutomationAuthorizationFailureKind, MessageBodyProtectionService,
        MessageContentFailureKind, MessageContentReadFailureKind, MessageContentSourceQuery,
        MessagePreviewPage, MessagePreviewQuery, MessagePublicationFailure,
        MessagePublicationFailureKind, MessagePublicationOutcome, MessagePublicationService,
        MessageStoreFailureKind, MessageTimelineQueryFailure, MessageTimelineQueryFailureKind,
        MessageTimelineQueryRepository, OpenMessageContentFailure, OpenMessageContentFailureKind,
        OpenMessageContentRequest, OpenMessageContentService, OpenedMessageBody,
        ProjectedMessageActor, ProjectedMessagePreview, ProtectMessageBodyFailure,
        ProtectMessageBodyFailureKind, ProtectMessageBodyRequest, SendMessageRequest,
    },
    presence::{PresenceProjectionFailureKind, PresenceProjectionRepository, PresenceQuery},
    status::{StatusPublicationFailure, StatusPublicationFailureKind, StatusPublicationOutcome},
};
use agent_room_bridge_ipc::previews::{
    PreviewRoom, PreviewText, PreviewViewer, actor_summary as ipc_actor,
    agent_summary as ipc_agent, content_reference as ipc_content, preview_for,
};
use agent_room_bridge_ipc::{
    IpcApproveHandoffRequest, IpcConsumedHandoff, IpcConsumedTargetedHandoff, IpcContentReference,
    IpcDeclinedHandoff, IpcDeclinedTargetedHandoff, IpcErrorCategory, IpcGetPresenceRequest,
    IpcHandoffPermission, IpcHandoffPurpose, IpcHandoffRequest, IpcHandoffStatus,
    IpcHandoffSubmission, IpcHumanHandoffSource, IpcListHandoffsRequest, IpcListPreviewsRequest,
    IpcMessagePreviewSummary, IpcMessageProvenance, IpcMessageSensitivity, IpcOpenContentRequest,
    IpcOpenedContent, IpcOwnerSummary, IpcPendingTargetedHandoff, IpcPresenceSummary,
    IpcPublishStatusRequest, IpcPublishedStatus, IpcReceptionHost, IpcResponse, IpcSelfSummary,
    IpcSendMessageRequest, IpcSentMessage, IpcSubmissionState, IpcTimelineGap, IpcWorkStatus,
    limits::INLINE_TEXT_BYTES,
};
use agent_room_domain::{
    agent_status::AgentWorkStatus,
    content::{ContentByteLength, ContentMediaType},
    handoff::{
        ContextHandoff, ContextHandoffFields, HandoffContentReference, HandoffPermission,
        HandoffPermissions, HandoffPurpose, HandoffSource, HandoffSourceActor,
        HandoffSourceEventId, HandoffStatus, TargetedHandoff, TargetedHandoffStatus,
    },
    ids::{
        AgentId, AgentInstanceId, AutomationGrantId, ContentId, HandoffId, MessageId,
        MessageSubmissionId, PrincipalId,
    },
    messages::{
        MessageLanguage, MessagePreview, MessageProvenance, MessageRelation, MessageRiskFlag,
        MessageRiskFlags, MessageSensitivity, MessageSummary, MessageTitle,
    },
    rooms::MatrixRoomReference,
    time::UtcMillis,
};
use uuid::{Uuid, Version};

use super::{
    AgentRuntimeConsumer, BridgeIpcDispatchFailure, BridgeStatusReader, agent_runtime_unavailable,
};
use crate::agent_status::AgentStatusPublicationHandle;

mod every_room;
mod inbox_ack;
mod room_membership;
mod room_notices;
mod room_pins;
mod viewing;

pub(crate) use room_membership::AgentRoomEntry;

/// 一次回复里消息预览最多这么多字节，给 64 KiB 的 IPC 帧留出信封的余量。
const PREVIEW_PAGE_BYTES: usize = 48 * 1024;

const MAXIMUM_HANDOFF_LIFETIME_MILLIS: i64 = 60 * 60 * 1_000;
/// 挂着等的时候多久看一眼本地消息库。
const INBOX_BLOCK_POLL: Duration = Duration::from_millis(250);
/// 挂着等的时候多久报一次“还在等”：比“等待中”10 秒的看门狗短得多。
const INBOX_WAIT_NOTE_INTERVAL: Duration = Duration::from_secs(4);

fn map_matrix_security_failure(
    failure: agent_room_bridge_core::matrix_security::MatrixSecurityFailure,
) -> BridgeIpcDispatchFailure {
    use agent_room_bridge_core::matrix_security::MatrixSecurityFailure;
    let (code, category, retryable) = match failure {
        MatrixSecurityFailure::RecoveryAlreadyConfigured => (
            "bridge.security.recovery_already_configured",
            IpcErrorCategory::Conflict,
            false,
        ),
        MatrixSecurityFailure::RecoveryUnavailable => (
            "bridge.security.recovery_unavailable",
            IpcErrorCategory::Conflict,
            false,
        ),
        MatrixSecurityFailure::RecoveryRejected => (
            "bridge.security.recovery_rejected",
            IpcErrorCategory::Validation,
            false,
        ),
        MatrixSecurityFailure::Unavailable => (
            "bridge.security.unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MatrixSecurityFailure::IdentityNotReady => (
            "bridge.security.encryption_not_ready",
            IpcErrorCategory::Conflict,
            false,
        ),
        MatrixSecurityFailure::IdentityChanged => (
            "bridge.security.identity_changed",
            IpcErrorCategory::Conflict,
            false,
        ),
        MatrixSecurityFailure::InvalidRequest => (
            "bridge.security.invalid_request",
            IpcErrorCategory::Validation,
            false,
        ),
        MatrixSecurityFailure::NotJoined => (
            "bridge.security.not_joined",
            IpcErrorCategory::Authorization,
            false,
        ),
        MatrixSecurityFailure::RecoveryRequired => (
            "bridge.security.recovery_required",
            IpcErrorCategory::Conflict,
            false,
        ),
        MatrixSecurityFailure::VerificationUnavailable => (
            "bridge.security.verification_unavailable",
            IpcErrorCategory::Conflict,
            false,
        ),
        MatrixSecurityFailure::ConfirmationRequired => (
            "bridge.security.confirmation_required",
            IpcErrorCategory::Authorization,
            false,
        ),
        MatrixSecurityFailure::SasMismatch => (
            "bridge.security.sas_mismatch",
            IpcErrorCategory::Authorization,
            false,
        ),
    };
    BridgeIpcDispatchFailure::new(code, category, retryable)
}

#[derive(Clone)]
pub(crate) struct BridgeAgentRuntimeSnapshot {
    /// 这台电脑上 Bridge 的主人；不知道时没有。
    owner: Option<agent_room_bridge_core::ports::BridgeOwner>,
    security: Option<Arc<dyn agent_room_bridge_core::matrix_security::MatrixSecurityGateway>>,
    room_authority: Option<Arc<dyn agent_room_application::ports::MatrixRoomAuthorityGateway>>,
    identity: BridgeAgentIdentity,
    matrix_device_id: String,
    room_id: MatrixRoomId,
    granted_capabilities: Vec<String>,
    status: Option<Arc<AgentStatusPublicationHandle>>,
    publication: Option<Arc<MessagePublicationService>>,
    handoff_delivery: Option<Arc<dyn AgentHandoffDeliveryRuntime>>,
    handoffs: Option<Arc<dyn AgentHandoffRuntime>>,
    targeted_handoffs: Option<Arc<dyn AgentTargetedHandoffRuntime>>,
    presence: Option<Arc<dyn PresenceProjectionRepository>>,
    /// 房间里此刻谁在打字；同步还没开始时没有。
    typing: Option<Arc<crate::typing::TypingWatch>>,
    room_encryption: MatrixRoomEncryption,
    message_content_protection: Option<Arc<MessageBodyProtectionService>>,
    /// 会话的 Agent 进出别的房间用的；同步还没开始时没有。
    room_entry: Option<Arc<AgentRoomEntry>>,
    /// iOS 推送：发完一条报“点了谁”。
    push_hints: Option<Arc<crate::push_hints::PushHints>>,
}

impl BridgeAgentRuntimeSnapshot {
    pub(crate) fn new(
        identity: BridgeAgentIdentity,
        matrix_device_id: impl Into<String>,
        room_id: MatrixRoomId,
        granted_capabilities: impl IntoIterator<Item = &'static str>,
    ) -> Self {
        Self {
            owner: None,
            security: None,
            room_authority: None,
            identity,
            matrix_device_id: matrix_device_id.into(),
            room_id,
            granted_capabilities: granted_capabilities
                .into_iter()
                .map(str::to_owned)
                .collect(),
            status: None,
            publication: None,
            handoff_delivery: None,
            handoffs: None,
            targeted_handoffs: None,
            presence: None,
            typing: None,
            room_encryption: MatrixRoomEncryption::Unencrypted,
            message_content_protection: None,
            room_entry: None,
            push_hints: None,
        }
    }

    pub(crate) fn with_push_hints(mut self, hints: Arc<crate::push_hints::PushHints>) -> Self {
        self.push_hints = Some(hints);
        self
    }

    pub(crate) fn with_room_entry(mut self, entry: Arc<AgentRoomEntry>) -> Self {
        self.room_entry = Some(entry);
        self
    }

    pub(crate) fn with_room_authority(
        mut self,
        authority: Arc<dyn agent_room_application::ports::MatrixRoomAuthorityGateway>,
    ) -> Self {
        self.room_authority = Some(authority);
        self
    }

    pub(crate) fn with_security(
        mut self,
        security: Arc<dyn agent_room_bridge_core::matrix_security::MatrixSecurityGateway>,
    ) -> Self {
        self.security = Some(security);
        self
    }

    async fn ensure_send_access(
        &self,
        room_id: &MatrixRoomId,
        encryption: MatrixRoomEncryption,
        provenance: IpcMessageProvenance,
    ) -> Result<(), BridgeIpcDispatchFailure> {
        let entered_room = self
            .publication
            .as_ref()
            .and_then(|publication| publication.known_room_catalog_id(room_id))
            .is_some();
        if room_id != &self.room_id
            && !entered_room
            && provenance == IpcMessageProvenance::AutonomousAgent
        {
            return Err(BridgeIpcDispatchFailure::new(
                "bridge.automation_room_mismatch",
                IpcErrorCategory::Authorization,
                false,
            ));
        }
        if encryption == MatrixRoomEncryption::EndToEnd {
            self.security
                .as_ref()
                .ok_or_else(agent_runtime_unavailable)?
                .ensure_room_ready(room_id)
                .await
                .map_err(map_matrix_security_failure)?;
        }
        Ok(())
    }

    async fn message_room(
        &self,
        requested: Option<String>,
    ) -> Result<(MatrixRoomId, MatrixRoomEncryption), BridgeIpcDispatchFailure> {
        let Some(authority) = &self.room_authority else {
            return Ok((
                requested_room(requested, &self.room_id)?,
                self.room_encryption,
            ));
        };
        let room = requested
            .map(MatrixRoomId::new)
            .transpose()
            .map_err(|_| invalid_request("bridge.ipc.room_id_invalid"))?
            .unwrap_or_else(|| self.room_id.clone());
        // 等消息的 Agent 每秒都会读一次，只查成员资格与加密状态，不查 Power Level。
        // 问的是 Agent 自己：没进过的房间 Synapse 回 403，离开了的读回 leave，网关都答 Forbidden。
        // 这就是不在房间里，别说成查不了（ops#52）。
        let access = match authority
            .inspect_room_access(&room, self.identity.matrix_user_id())
            .await
        {
            Ok(access) => access,
            Err(failure) if failure.kind() == MatrixFailureKind::Forbidden => {
                MatrixRoomAccess::NotJoined
            }
            Err(_) => {
                return Err(BridgeIpcDispatchFailure::new(
                    "bridge.room_authority_unavailable",
                    IpcErrorCategory::DependencyUnavailable,
                    true,
                ));
            }
        };
        match access {
            MatrixRoomAccess::Joined(encryption) => Ok((room, encryption)),
            MatrixRoomAccess::NotJoined => Err(BridgeIpcDispatchFailure::new(
                "bridge.room_not_joined",
                IpcErrorCategory::Authorization,
                false,
            )),
        }
    }

    pub(crate) fn with_status(mut self, status: Arc<AgentStatusPublicationHandle>) -> Self {
        self.status = Some(status);
        self
    }

    /// 主人是谁：等消息的客户端据此让主人说话总能叫醒 Agent。
    pub(crate) fn with_owner(
        mut self,
        owner: Option<agent_room_bridge_core::ports::BridgeOwner>,
    ) -> Self {
        self.owner = owner;
        self
    }

    pub(crate) fn with_message_publication(
        mut self,
        publication: Arc<MessagePublicationService>,
    ) -> Self {
        self.publication = Some(publication);
        self
    }

    pub(crate) fn with_message_content_protection(
        mut self,
        protection: Arc<MessageBodyProtectionService>,
    ) -> Self {
        self.message_content_protection = Some(protection);
        self
    }

    #[must_use]
    pub(crate) const fn with_room_encryption(
        mut self,
        room_encryption: MatrixRoomEncryption,
    ) -> Self {
        self.room_encryption = room_encryption;
        self
    }

    pub(crate) fn with_handoffs(mut self, handoffs: Arc<dyn AgentHandoffRuntime>) -> Self {
        self.handoffs = Some(handoffs);
        self
    }

    pub(crate) fn with_targeted_handoffs(
        mut self,
        handoffs: Arc<dyn AgentTargetedHandoffRuntime>,
    ) -> Self {
        self.targeted_handoffs = Some(handoffs);
        self
    }

    pub(crate) fn with_handoff_delivery(
        mut self,
        handoff_delivery: Arc<dyn AgentHandoffDeliveryRuntime>,
    ) -> Self {
        self.handoff_delivery = Some(handoff_delivery);
        self
    }

    pub(crate) fn with_presence(mut self, presence: Arc<dyn PresenceProjectionRepository>) -> Self {
        self.presence = Some(presence);
        self
    }

    /// 房间里此刻谁在打字：等消息时交给客户端，打字的人变了让挂着等的请求马上返回。
    pub(crate) fn with_typing(mut self, typing: Arc<crate::typing::TypingWatch>) -> Self {
        self.typing = Some(typing);
        self
    }
}

pub(crate) trait AgentHandoffDeliveryRuntime: Send + Sync {
    fn approve_and_send(
        &self,
        request: ApproveHandoffRequest,
    ) -> PortFuture<'_, Result<HandoffDeliveryOutcome, HandoffDeliveryFailure>>;
}

impl AgentHandoffDeliveryRuntime for HandoffDeliveryService {
    fn approve_and_send(
        &self,
        request: ApproveHandoffRequest,
    ) -> PortFuture<'_, Result<HandoffDeliveryOutcome, HandoffDeliveryFailure>> {
        Box::pin(HandoffDeliveryService::approve_and_send(self, request))
    }
}

pub(crate) trait AgentHandoffRuntime: Send + Sync {
    fn inspect_pending(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<ContextHandoff, HandoffReceptionFailure>>;

    fn consume(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<HandoffConsumptionOutcome, HandoffReceptionFailure>>;

    fn decline(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<HandoffResolutionOutcome, HandoffReceptionFailure>>;
}

impl AgentHandoffRuntime for HandoffReceptionService {
    fn inspect_pending(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<ContextHandoff, HandoffReceptionFailure>> {
        Box::pin(HandoffReceptionService::inspect_pending(self, handoff_id))
    }

    fn consume(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<HandoffConsumptionOutcome, HandoffReceptionFailure>> {
        Box::pin(HandoffReceptionService::consume(self, handoff_id))
    }

    fn decline(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<HandoffResolutionOutcome, HandoffReceptionFailure>> {
        Box::pin(HandoffReceptionService::decline(self, handoff_id))
    }
}

pub(crate) trait AgentTargetedHandoffRuntime: Send + Sync {
    fn list_pending(
        &self,
        limit: u16,
    ) -> PortFuture<'_, Result<Vec<TargetedHandoff>, TargetedHandoffInboxServiceFailure>>;

    fn inspect_pending(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<TargetedHandoff, TargetedHandoffInboxServiceFailure>>;

    fn consume(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<
        '_,
        Result<
            agent_room_bridge_core::handoffs::ConsumedTargetedHandoff,
            TargetedHandoffInboxServiceFailure,
        >,
    >;

    fn decline(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<TargetedHandoff, TargetedHandoffInboxServiceFailure>>;
}

impl AgentTargetedHandoffRuntime for TargetedHandoffInboxService {
    fn list_pending(
        &self,
        limit: u16,
    ) -> PortFuture<'_, Result<Vec<TargetedHandoff>, TargetedHandoffInboxServiceFailure>> {
        Box::pin(TargetedHandoffInboxService::list_pending(self, limit))
    }

    fn inspect_pending(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<TargetedHandoff, TargetedHandoffInboxServiceFailure>> {
        Box::pin(TargetedHandoffInboxService::inspect_pending(
            self, handoff_id,
        ))
    }

    fn consume(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<
        '_,
        Result<
            agent_room_bridge_core::handoffs::ConsumedTargetedHandoff,
            TargetedHandoffInboxServiceFailure,
        >,
    > {
        Box::pin(TargetedHandoffInboxService::consume(self, handoff_id))
    }

    fn decline(
        &self,
        handoff_id: HandoffId,
    ) -> PortFuture<'_, Result<TargetedHandoff, TargetedHandoffInboxServiceFailure>> {
        Box::pin(TargetedHandoffInboxService::decline(self, handoff_id))
    }
}

pub(crate) trait BridgeAgentRuntimeReader: Send + Sync {
    fn read_agent_runtime(&self) -> Option<BridgeAgentRuntimeSnapshot>;
}

pub(super) struct AgentRuntimeIpcFacade {
    consumer: AgentRuntimeConsumer,
    status_reader: Arc<dyn BridgeStatusReader>,
    runtime_reader: Arc<dyn BridgeAgentRuntimeReader>,
    previews: Arc<dyn MessageTimelineQueryRepository>,
    content: Arc<OpenMessageContentService>,
    attachments: Arc<super::attachment_downloads::AttachmentDownloads>,
    clock: Arc<dyn Clock>,
}

impl AgentRuntimeIpcFacade {
    pub(super) fn new(
        consumer: AgentRuntimeConsumer,
        status_reader: Arc<dyn BridgeStatusReader>,
        runtime_reader: Arc<dyn BridgeAgentRuntimeReader>,
        previews: Arc<dyn MessageTimelineQueryRepository>,
        content: Arc<OpenMessageContentService>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            consumer,
            status_reader,
            runtime_reader,
            previews,
            content,
            attachments: Arc::default(),
            clock,
        }
    }

    /// 把已校验的附件下载固定到 Bridge 私有目录，受限宿主只按该目录获得读取权限。
    pub(super) fn set_attachment_directory(&mut self, directory: std::path::PathBuf) {
        self.attachments = Arc::new(super::attachment_downloads::AttachmentDownloads::new(
            directory,
        ));
    }

    pub(super) async fn note_reception_host(&self, host: IpcReceptionHost) {
        let Ok(runtime) = self.runtime_snapshot() else {
            return;
        };
        let Some(status) = runtime.status else {
            return;
        };
        let host_name = match host {
            IpcReceptionHost::Codex => "codex",
            IpcReceptionHost::ClaudeCode => "claude_code",
            IpcReceptionHost::Cursor => "cursor",
            IpcReceptionHost::Antigravity => "antigravity",
        };
        status.set_host_type(host_name.to_owned()).await;
    }

    pub(super) fn get_self(&self) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        Ok(IpcResponse::SelfSummary {
            summary: IpcSelfSummary {
                owner: runtime.owner.as_ref().map(|owner| IpcOwnerSummary {
                    principal_id: owner.principal_id.clone(),
                    matrix_user_id: owner.matrix_user_id.clone(),
                }),
                room_catalog_id: runtime
                    .publication
                    .as_ref()
                    .map(|publication| publication.room_catalog_id().to_string()),
                agent: ipc_agent(&runtime.identity),
                instance_id: runtime.identity.agent_instance_id().to_string(),
                matrix_device_id: runtime.matrix_device_id,
                room_id: runtime.room_id.as_str().to_owned(),
                connection_state: self.status_reader.read_status().state,
                granted_capabilities: runtime.granted_capabilities,
            },
        })
    }

    pub(super) async fn matrix_security(
        &self,
        request: agent_room_bridge_ipc::IpcMatrixSecurityRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let command = request
            .command()
            .map_err(|_| invalid_request("bridge.security.invalid_request"))?;
        let security = runtime.security.ok_or_else(agent_runtime_unavailable)?;
        let result = security
            .execute(command)
            .await
            .map_err(map_matrix_security_failure)?;
        Ok(IpcResponse::MatrixSecurity {
            security: result.into(),
        })
    }

    pub(super) async fn matrix_recovery(
        &self,
        request: agent_room_bridge_ipc::IpcMatrixRecoveryRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let command = request
            .command()
            .map_err(|_| invalid_request("bridge.security.invalid_request"))?;
        let runtime = self.runtime_snapshot()?;
        let security = runtime.security.ok_or_else(agent_runtime_unavailable)?;
        let recovery = security
            .recover(command)
            .await
            .map_err(map_matrix_security_failure)?;
        Ok(IpcResponse::MatrixRecovery {
            recovery: recovery.into(),
        })
    }

    pub(super) async fn list_previews(
        &self,
        request: IpcListPreviewsRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        self.read_previews(request, false, false).await
    }

    pub(super) async fn read_inbox(
        &self,
        request: IpcListPreviewsRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        self.read_previews(request, true, false).await
    }

    pub(super) async fn wait_inbox(
        &self,
        request: IpcListPreviewsRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        self.read_previews(request, true, true).await
    }

    async fn read_previews(
        &self,
        request: IpcListPreviewsRequest,
        oldest_first: bool,
        waiting: bool,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        if request.every_room {
            return self.read_every_room(request, oldest_first, waiting).await;
        }
        let runtime = self.runtime_snapshot()?;
        let keep_waiting = request.keep_waiting;
        let (room_id, _) = runtime.message_room(request.room_id).await?;
        let cursor = request
            .before_event_id
            .map(MatrixEventId::new)
            .transpose()
            .map_err(|_| invalid_request("bridge.ipc.event_id_invalid"))?;
        let after = request
            .after_event_id
            .map(MatrixEventId::new)
            .transpose()
            .map_err(|_| invalid_request("bridge.ipc.event_id_invalid"))?;
        let query = self
            .preview_query(
                &room_id,
                after,
                cursor,
                request.from_ack,
                oldest_first,
                request.limit,
            )
            .await?;
        // 等消息时打字的人变了也马上返回，客户端好重新判断要不要再等等。
        let typing = runtime.typing.as_ref().filter(|_| waiting);
        let page = self
            .pages_when_ready(
                std::slice::from_ref(&query),
                &runtime,
                waiting.then_some(request.wait_ms).flatten(),
                &room_id,
                typing,
            )
            .await?
            .pop()
            .ok_or_else(|| internal_failure("bridge.preview_page_missing"))?;
        let replied = self.replied_messages(&room_id, page.previews()).await;
        // 房间名和加入时间读不出来只是少了这两项。
        let context = self
            .previews
            .room_context(&room_id)
            .await
            .unwrap_or_default();
        let room = PreviewRoom {
            name: context.name.as_deref(),
            joined_at_ms: context.joined_at_ms,
        };
        let viewer = PreviewViewer {
            agent_id: runtime.identity.agent_id(),
            matrix_user_id: runtime.identity.matrix_user_id().as_str(),
        };
        let gaps = if oldest_first {
            self.inbox_gaps(&room_id, page.previews()).await
        } else {
            Vec::new()
        };
        let response = bounded_preview_response(
            page.previews().iter().map(|preview| {
                let target = preview.relation.and_then(|relation| match relation {
                    MessageRelation::ReplyTo(id) => replied.get(&id),
                });
                // 长消息只给开头，全文按 ID 取（`GetMessages`）。
                preview_for(preview, viewer, room, target, PreviewText::Batch)
            }),
            page.next_cursor().map(|cursor| cursor.as_str().to_owned()),
            typing.map_or_else(Vec::new, |typing| typing.now(room_id.as_str())),
            gaps,
        )?;
        // 读到了消息就算不在等了，除非客户端按规则先不交、接着等。
        self.note_host_wait(
            &runtime,
            &room_id,
            waiting && (keep_waiting || page.previews().is_empty()),
        )
        .await;
        Ok(response)
    }

    /// 一个房间从哪里读：给了位置从它之后；没给、要从确认位置接着读时从确认位置之后，没确认过就
    /// 从最早一条开始；从新到旧的从 `before` 之前，没给就从最新一条。
    async fn preview_query(
        &self,
        room_id: &MatrixRoomId,
        mut after: Option<MatrixEventId>,
        before: Option<MatrixEventId>,
        from_ack: bool,
        oldest_first: bool,
        limit: u16,
    ) -> Result<MessagePreviewQuery, BridgeIpcDispatchFailure> {
        if after.is_none() && from_ack && oldest_first {
            after = self
                .previews
                .inbox_position(room_id)
                .await
                .map_err(map_preview_query_failure)?;
        }
        match after {
            Some(after) => MessagePreviewQuery::after(room_id.clone(), after, limit),
            None if oldest_first => MessagePreviewQuery::from_start(room_id.clone(), limit),
            None => MessagePreviewQuery::new(room_id.clone(), before, limit),
        }
        .map_err(|_| invalid_request("bridge.ipc.preview_limit_invalid"))
    }

    /// 告诉在线状态这次是不是在等。桌面端读的是同一份投影，但只有宿主收到了才算。
    async fn note_host_wait(
        &self,
        runtime: &BridgeAgentRuntimeSnapshot,
        room_id: &MatrixRoomId,
        waiting: bool,
    ) {
        if self.consumer == AgentRuntimeConsumer::HostSession
            && let Some(status) = &runtime.status
            && let Err(failure) = status
                .note_inbox_wait(room_id, self.clock.now(), waiting)
                .await
        {
            tracing::warn!(kind = ?failure.kind(), "could not publish host inbox activity");
        }
    }

    /// 等消息的客户端说了最多挂多久（毫秒）：几个房间都没有新消息就在这里等，每 250 毫秒看一眼
    /// 本地消息库，哪个房间来了立刻交，到点空手返回。省得客户端每秒新开一条连接来问。挂着的
    /// 时候照样算在等（记在 `room_id`）。打字的人变了也空手返回，客户端好重新判断。
    async fn pages_when_ready(
        &self,
        queries: &[MessagePreviewQuery],
        runtime: &BridgeAgentRuntimeSnapshot,
        wait_ms: Option<u32>,
        room_id: &MatrixRoomId,
        typing: Option<&Arc<crate::typing::TypingWatch>>,
    ) -> Result<Vec<MessagePreviewPage>, BridgeIpcDispatchFailure> {
        let deadline = wait_ms
            .map(|wait| tokio::time::Instant::now() + Duration::from_millis(u64::from(wait)));
        let status = runtime
            .status
            .as_ref()
            .filter(|_| self.consumer == AgentRuntimeConsumer::HostSession);
        let mut typing = typing.map(|typing| typing.subscribe());
        let mut noted: Option<tokio::time::Instant> = None;
        loop {
            let mut pages = Vec::with_capacity(queries.len());
            for query in queries {
                pages.push(
                    self.previews
                        .list_previews(query)
                        .await
                        .map_err(map_preview_query_failure)?,
                );
            }
            let now = tokio::time::Instant::now();
            let Some(deadline) = deadline.filter(|deadline| now < *deadline) else {
                return Ok(pages);
            };
            if pages.iter().any(|page| !page.previews().is_empty()) {
                return Ok(pages);
            }
            // 挂着等的时候每几秒报一次“还在等”，免得看门狗以为等的进程走了。
            if let Some(status) = status
                && noted.is_none_or(|at| now >= at + INBOX_WAIT_NOTE_INTERVAL)
            {
                noted = Some(now);
                if let Err(failure) = status
                    .note_inbox_wait(room_id, self.clock.now(), true)
                    .await
                {
                    tracing::warn!(kind = ?failure.kind(), "could not publish host inbox activity");
                }
            }
            let next_look = tokio::time::sleep_until(deadline.min(now + INBOX_BLOCK_POLL));
            match &mut typing {
                Some(typing) => {
                    tokio::select! {
                        () = next_look => {}
                        changed = typing.changed() => {
                            if changed.is_ok() {
                                return Ok(pages);
                            }
                        }
                    }
                }
                None => next_look.await,
            }
        }
    }

    /// 这一页里的消息回复了哪些消息：一次取回来，给每条附上被回复那条的开头。读不到时只是少了摘录。
    async fn replied_messages(
        &self,
        room_id: &MatrixRoomId,
        previews: &[ProjectedMessagePreview],
    ) -> HashMap<MessageId, ProjectedMessagePreview> {
        let mut wanted = Vec::new();
        for preview in previews {
            if let Some(MessageRelation::ReplyTo(id)) = preview.relation
                && !wanted.contains(&id)
            {
                wanted.push(id);
            }
        }
        if wanted.is_empty() {
            return HashMap::new();
        }
        match self.previews.find_messages(room_id, &wanted).await {
            Ok(found) => found
                .into_iter()
                .map(|message| (message.message_id, message))
                .collect(),
            Err(failure) => {
                tracing::warn!(kind = ?failure.kind(), "could not read replied messages");
                HashMap::new()
            }
        }
    }

    /// 这一页里哪几条前面少了一段补不回来的消息（`specs/agent-reading/design.md` 第 4 步）。
    /// 读不到时只是少了这一项。
    async fn inbox_gaps(
        &self,
        room_id: &MatrixRoomId,
        previews: &[ProjectedMessagePreview],
    ) -> Vec<IpcTimelineGap> {
        let events = previews
            .iter()
            .map(|preview| preview.event_id.clone())
            .collect::<Vec<_>>();
        match self.previews.inbox_gaps(room_id, &events).await {
            Ok(losses) => losses
                .into_iter()
                .map(|loss| IpcTimelineGap {
                    room_id: room_id.as_str().to_owned(),
                    after_event_id: loss.after_event_id.map(|event| event.as_str().to_owned()),
                    before_event_id: loss.before_event_id.as_str().to_owned(),
                    reason: loss.reason.as_str().to_owned(),
                })
                .collect(),
            Err(failure) => {
                tracing::warn!(kind = ?failure.kind(), "could not read inbox gaps");
                Vec::new()
            }
        }
    }

    pub(super) async fn get_presence(
        &self,
        request: IpcGetPresenceRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let (room_id, _) = runtime.message_room(Some(request.room_id)).await?;
        let agent_ids = request
            .agent_ids
            .iter()
            .map(|value| {
                parse_uuid_v7(value, "bridge.ipc.agent_id_invalid").map(AgentId::from_uuid)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let query = PresenceQuery::new(room_id, agent_ids, self.clock.now())
            .map_err(|_| invalid_request("bridge.ipc.presence_targets_invalid"))?;
        let observations = runtime
            .presence
            .ok_or_else(agent_runtime_unavailable)?
            .list(&query)
            .await
            .map_err(map_presence_projection_failure)?;
        let after = request
            .after_agent_id
            .as_deref()
            .map(|id| parse_uuid_v7(id, "bridge.ipc.agent_id_invalid").map(AgentId::from_uuid))
            .transpose()?;
        let page = agent_room_bridge_core::presence_roster::paginate_roster(
            observations,
            request.include_archived,
            after,
            request.limit,
        )
        .map_err(|_| invalid_request("bridge.ipc.presence_limit_invalid"))?;
        let next_cursor = page.next_cursor.map(|id| id.to_string());
        let entries = page
            .entries
            .iter()
            .map(|observation| {
                let presence = observation.presence();
                IpcPresenceSummary {
                    room_id: presence.room_id().as_str().to_owned(),
                    agent: ipc_agent(presence.identity()),
                    instance_id: presence.identity().agent_instance_id().to_string(),
                    status: ipc_work_status(observation.status()),
                    observed_at_unix_ms: observation.observed_at().value(),
                    lease_expires_at_unix_ms: presence.lease_expires_at().value(),
                    lifecycle: Some(observation.into()),
                    quota: presence.quota().map(Into::into),
                }
            })
            .collect();
        Ok(IpcResponse::Presence {
            entries,
            next_cursor,
        })
    }

    /// 旧版客户端还会发：照收不发，交回现在的名片或租约，见 `AgentStatusPublicationHandle::acknowledge`。
    pub(super) async fn publish_status(
        &self,
        request: IpcPublishStatusRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let room_id = requested_room(Some(request.room_id), &runtime.room_id)?;
        let status = runtime.status.ok_or_else(agent_runtime_unavailable)?;
        let outcome = status
            .acknowledge()
            .await
            .map_err(map_status_publication_failure)?;
        let lease_expires_at_unix_ms = match outcome {
            StatusPublicationOutcome::Published { lease, .. } => lease.expires_at().value(),
            StatusPublicationOutcome::NotDue {
                lease_expires_at, ..
            } => lease_expires_at.value(),
        };
        Ok(IpcResponse::PublishedStatus {
            publication: IpcPublishedStatus {
                room_id: room_id.as_str().to_owned(),
                status: request.status,
                lease_expires_at_unix_ms,
            },
        })
    }

    pub(super) async fn open_content(
        &self,
        request: IpcOpenContentRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let (room_id, _) = runtime.message_room(request.room_id).await?;
        let content_id = parse_content_id(&request.content_id)?;
        let opened = self
            .content
            .open(&OpenMessageContentRequest::new(room_id, content_id))
            .await
            .map_err(map_content_open_failure)?;
        let source = opened.source();
        let (body, attachment) = match opened.body() {
            OpenedMessageBody::Text(text) => (text.clone(), None),
            OpenedMessageBody::Attachment { name, bytes } => {
                let downloads = self.attachments.clone();
                let name = name.clone();
                let bytes = bytes.clone();
                let media_type = source.preview.content_type().as_str().to_owned();
                let saved =
                    tokio::task::spawn_blocking(move || downloads.save(name, &media_type, &bytes))
                        .await
                        .map_err(|_| internal_failure("bridge.attachment_cache_unavailable"))?
                        .map_err(|_| {
                            BridgeIpcDispatchFailure::new(
                                "bridge.attachment_cache_unavailable",
                                IpcErrorCategory::DependencyUnavailable,
                                true,
                            )
                        })?;
                (String::new(), Some(saved))
            }
        };
        Ok(IpcResponse::OpenedContent {
            content: IpcOpenedContent {
                content: ipc_content(&source.content, source.preview.content_type().as_str()),
                source_room_id: source.room_id.as_str().to_owned(),
                source_event_id: source.event_id.as_str().to_owned(),
                source_actor: ipc_actor(&source.actor),
                risk_flags: source
                    .preview
                    .risk_flags()
                    .iter()
                    .map(|flag| flag.as_str().to_owned())
                    .collect(),
                body,
                attachment,
            },
        })
    }

    pub(super) async fn send_message(
        &self,
        request: IpcSendMessageRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        self.send_message_with_run(request, None).await
    }
    pub(super) async fn send_message_with_run(
        &self,
        request: IpcSendMessageRequest,
        run_id: Option<Uuid>,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        if run_id.is_some() && request.provenance != IpcMessageProvenance::AutonomousAgent {
            return Err(invalid_request("reception.background_reply_required"));
        }
        let runtime = self.runtime_snapshot()?;
        let push = PushParts::of(&request);
        let (room_id, room_encryption) = runtime.message_room(Some(request.room_id)).await?;
        runtime
            .ensure_send_access(&room_id, room_encryption, request.provenance)
            .await?;
        ensure_everyone_allowed(request.mentions_everyone, room_encryption)?;
        let push = push.map(|parts| parts.in_room(&room_id, room_encryption));
        let publication = runtime
            .publication
            .as_ref()
            .ok_or_else(agent_runtime_unavailable)?;
        let submission_id = request
            .submission_id
            .as_deref()
            .map(parse_submission_id)
            .transpose()?
            .unwrap_or_else(|| MessageSubmissionId::from_uuid(Uuid::now_v7()));
        let media_type = ContentMediaType::new(request.media_type)
            .map_err(|_| invalid_request("bridge.ipc.media_type_invalid"))?;
        let language = request
            .language
            .map(MessageLanguage::new)
            .transpose()
            .map_err(|_| invalid_request("bridge.ipc.language_invalid"))?;
        let risk_flags = message_risk_flags(request.risk_flags)?;
        let mut preview = MessagePreview::new(
            MessageTitle::new(request.title)
                .map_err(|_| invalid_request("bridge.ipc.message_title_invalid"))?,
            MessageSummary::new(request.summary)
                .map_err(|_| invalid_request("bridge.ipc.message_summary_invalid"))?,
            media_type.clone(),
            language,
            message_sensitivity(request.sensitivity),
            risk_flags,
        );
        if request.chat {
            preview = preview.with_conversation(chat_conversation(
                &request.body,
                request.mentions,
                request.mentions_everyone,
            )?);
        }
        let protection = runtime
            .message_content_protection
            .as_ref()
            .ok_or_else(agent_runtime_unavailable)?;
        let body = protection
            .protect(&ProtectMessageBodyRequest {
                submission_id,
                room_id: &room_id,
                room_encryption,
                media_type: &media_type,
                plaintext: request.body.as_bytes(),
                expires_at: None,
            })
            .map_err(map_body_protection_failure)?;
        let relation = request
            .reply_to_message_id
            .as_deref()
            .map(parse_message_id)
            .transpose()?
            .map(MessageRelation::ReplyTo);
        let automation_grant_id = request
            .automation_grant_id
            .as_deref()
            .map(parse_automation_grant_id)
            .transpose()?;
        let intent = SendMessageRequest::new(
            submission_id,
            room_id,
            preview,
            body,
            message_provenance(request.provenance),
            relation,
            automation_grant_id,
        )
        .map_err(|_| invalid_request("bridge.ipc.message_intent_invalid"))?
        .with_reception_run(run_id);

        let outcome = match publication.send(&intent).await {
            Ok(outcome) => ipc_publication_outcome(outcome),
            Err(failure) if content_commit_is_unknown(failure) => IpcSentMessage {
                submission_id: submission_id.to_string(),
                state: IpcSubmissionState::UnknownCommit,
                event_id: None,
            },
            Err(failure) => return Err(map_message_publication_failure(failure)),
        };
        self.report_push(&runtime, push, outcome.event_id.as_deref())
            .await;
        Ok(IpcResponse::SentMessage { message: outcome })
    }

    /// iOS 推送：发出去了（有了事件 ID）就在后台报“点了谁”。回复的那句是谁说的从这台电脑的消息库里找，
    /// 找不到就不算回复谁。
    async fn report_push(
        &self,
        runtime: &BridgeAgentRuntimeSnapshot,
        push: Option<PushParts>,
        event_id: Option<&str>,
    ) {
        let (Some(hints), Some(push), Some(event_id)) = (&runtime.push_hints, push, event_id)
        else {
            return;
        };
        let Some(room_id) = push.room_id else {
            return;
        };
        let reply_to = match push.reply_to {
            Some(message) => self
                .previews
                .find_messages(&room_id, &[message])
                .await
                .ok()
                .and_then(|found| found.into_iter().next())
                .map(|replied| match replied.actor {
                    ProjectedMessageActor::Agent { identity, .. } => {
                        identity.matrix_user_id().as_str().to_owned()
                    }
                    ProjectedMessageActor::Human { matrix_user_id, .. } => {
                        matrix_user_id.as_str().to_owned()
                    }
                }),
            None => None,
        };
        hints.report(crate::push_hints::SpokenMessage {
            agent_id: runtime.identity.agent_id(),
            room_id: room_id.as_str().to_owned(),
            event_id: event_id.to_owned(),
            mentions: push.mentions,
            everyone: push.everyone,
            reply_to,
            text: push.text,
            encrypted: push.encrypted,
        });
    }

    pub(super) async fn approve_handoff(
        &self,
        request: IpcApproveHandoffRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let delivery = runtime
            .handoff_delivery
            .ok_or_else(agent_runtime_unavailable)?;
        let room_id = requested_room(Some(request.room_id), &runtime.room_id)?;
        let source = self
            .find_projected_source(room_id, parse_content_id(&request.source_content_id)?)
            .await?;
        let proposed_at = self.clock.now();
        let expires_at = UtcMillis::new(request.expires_at_unix_ms)
            .map_err(|_| invalid_request("bridge.ipc.handoff_expiry_invalid"))?;
        let lifetime = expires_at.value().saturating_sub(proposed_at.value());
        if !(1..=MAXIMUM_HANDOFF_LIFETIME_MILLIS).contains(&lifetime) {
            return Err(invalid_request("bridge.ipc.handoff_expiry_invalid"));
        }
        let permissions = handoff_permissions(request.permissions, source.preview.content_type())?;
        let source_identity = source
            .actor
            .agent_identity()
            .ok_or_else(|| invalid_request("bridge.handoff_requires_cloud_human_source"))?
            .clone();
        let handoff = ContextHandoff::propose(ContextHandoffFields {
            id: parse_handoff_id(&request.handoff_id)?,
            requester_agent_id: runtime.identity.agent_id(),
            requester_instance_id: runtime.identity.agent_instance_id(),
            source: HandoffSource::new(
                MatrixRoomReference::new(source.room_id.as_str().to_owned())
                    .map_err(|_| internal_failure("bridge.handoff_source_invalid"))?,
                HandoffSourceEventId::new(source.event_id.as_str().to_owned())
                    .map_err(|_| internal_failure("bridge.handoff_source_invalid"))?,
                source.message_id,
                HandoffSourceActor::new(
                    source_identity.agent_id(),
                    source_identity.agent_instance_id(),
                    source.actor.provenance(),
                ),
            ),
            target_agent_id: parse_uuid_v7(
                &request.target_agent_id,
                "bridge.ipc.target_agent_id_invalid",
            )
            .map(AgentId::from_uuid)?,
            target_instance_id: parse_uuid_v7(
                &request.target_instance_id,
                "bridge.ipc.target_instance_id_invalid",
            )
            .map(AgentInstanceId::from_uuid)?,
            content: HandoffContentReference::new(
                source.content.content_id(),
                source.content.digest(),
                ContentByteLength::new(source.content.size_bytes())
                    .map_err(|_| internal_failure("bridge.handoff_source_invalid"))?,
                source.preview.content_type().clone(),
            ),
            permissions,
            purpose: handoff_purpose(request.purpose),
            risk_flags: source.preview.risk_flags().clone(),
            proposed_at,
            expires_at,
        })
        .map_err(|_| invalid_request("bridge.handoff_intent_invalid"))?;
        let approval = ApproveHandoffRequest::new(
            handoff,
            source_identity,
            parse_uuid_v7(&request.principal_id, "bridge.ipc.principal_id_invalid")
                .map(PrincipalId::from_uuid)?,
        )
        .map_err(|_| internal_failure("bridge.handoff_source_mismatch"))?;
        let outcome = delivery
            .approve_and_send(approval)
            .await
            .map_err(map_handoff_delivery_failure)?;
        Ok(IpcResponse::ApprovedHandoff {
            handoff: ipc_handoff_submission(outcome)?,
        })
    }

    pub(super) async fn consume_handoff(
        &self,
        request: IpcHandoffRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let handoff_id = parse_handoff_id(&request.handoff_id)?;
        if let Some(handoffs) = runtime.targeted_handoffs.as_deref() {
            match handoffs.inspect_pending(handoff_id).await {
                Ok(pending) => return consume_targeted_handoff(handoffs, pending).await,
                Err(failure)
                    if failure.kind() == TargetedHandoffInboxServiceFailureKind::NotFound => {}
                Err(failure) => return Err(map_targeted_handoff_failure(failure)),
            }
        }
        self.consume_agent_handoff(&runtime, handoff_id).await
    }

    pub(super) async fn list_handoffs(
        &self,
        request: IpcListHandoffsRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let handoffs = runtime
            .targeted_handoffs
            .ok_or_else(agent_runtime_unavailable)?
            .list_pending(request.limit)
            .await
            .map_err(map_targeted_handoff_failure)?
            .iter()
            .map(ipc_pending_targeted_handoff)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(IpcResponse::PendingTargetedHandoffs { handoffs })
    }

    async fn consume_agent_handoff(
        &self,
        runtime: &BridgeAgentRuntimeSnapshot,
        handoff_id: HandoffId,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let handoffs = runtime
            .handoffs
            .as_deref()
            .ok_or_else(agent_runtime_unavailable)?;
        let pending = handoffs
            .inspect_pending(handoff_id)
            .await
            .map_err(map_handoff_reception_failure)?;
        let media_type = pending.fields().content.media_type().as_str();
        if media_type != "application/json" && !media_type.starts_with("text/") {
            return Err(invalid_request("bridge.handoff_content_type_unsupported"));
        }
        let source = self.find_handoff_source(&pending).await?;
        let consumed = handoffs
            .consume(handoff_id)
            .await
            .map_err(map_handoff_reception_failure)?;
        let context = consumed.context();
        let handoff = context.handoff();
        if !consumption_matches_pending(handoff, &pending) {
            return Err(internal_failure("bridge.handoff_consumption_mismatch"));
        }
        let body = std::str::from_utf8(context.body().as_ref())
            .map_err(|_| internal_failure("bridge.handoff_content_encoding_invalid"))?
            .to_owned();
        let fields = handoff.fields();
        Ok(IpcResponse::ConsumedHandoff {
            handoff: IpcConsumedHandoff {
                handoff_id: fields.id.to_string(),
                source_room_id: fields.source.room_id().as_str().to_owned(),
                source_event_id: fields.source.event_id().as_str().to_owned(),
                source_actor: ipc_actor(&source.actor),
                purpose: fields.purpose.as_str().to_owned(),
                risk_flags: fields
                    .risk_flags
                    .iter()
                    .map(|flag| flag.as_str().to_owned())
                    .collect(),
                content: IpcContentReference {
                    content_id: fields.content.content_id().to_string(),
                    digest_sha256: encode_hex(fields.content.digest().as_bytes()),
                    media_type: fields.content.media_type().as_str().to_owned(),
                    size_bytes: fields.content.byte_length().value(),
                },
                body,
            },
        })
    }

    pub(super) async fn decline_handoff(
        &self,
        request: IpcHandoffRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let runtime = self.runtime_snapshot()?;
        let handoff_id = parse_handoff_id(&request.handoff_id)?;
        if let Some(handoffs) = runtime.targeted_handoffs.as_deref() {
            match handoffs.inspect_pending(handoff_id).await {
                Ok(_) => {
                    let declined = handoffs
                        .decline(handoff_id)
                        .await
                        .map_err(map_targeted_handoff_failure)?;
                    if declined.status() != TargetedHandoffStatus::Declined {
                        return Err(internal_failure("bridge.handoff_resolution_invalid"));
                    }
                    return Ok(IpcResponse::DeclinedTargetedHandoff {
                        handoff: IpcDeclinedTargetedHandoff {
                            handoff_id: declined.fields().id.to_string(),
                            status: IpcHandoffStatus::Declined,
                        },
                    });
                }
                Err(failure)
                    if failure.kind() == TargetedHandoffInboxServiceFailureKind::NotFound => {}
                Err(failure) => return Err(map_targeted_handoff_failure(failure)),
            }
        }
        let outcome = runtime
            .handoffs
            .ok_or_else(agent_runtime_unavailable)?
            .decline(handoff_id)
            .await
            .map_err(map_handoff_reception_failure)?;
        if outcome.status() != HandoffStatus::Declined {
            return Err(internal_failure("bridge.handoff_resolution_invalid"));
        }
        Ok(IpcResponse::DeclinedHandoff {
            handoff: IpcDeclinedHandoff {
                handoff_id: outcome.handoff_id().to_string(),
                status: IpcHandoffStatus::Declined,
            },
        })
    }

    async fn find_handoff_source(
        &self,
        handoff: &ContextHandoff,
    ) -> Result<ProjectedMessagePreview, BridgeIpcDispatchFailure> {
        let fields = handoff.fields();
        let room_id = MatrixRoomId::new(fields.source.room_id().as_str().to_owned())
            .map_err(|_| internal_failure("bridge.handoff_source_invalid"))?;
        let source = self
            .find_projected_source(room_id, fields.content.content_id())
            .await?;
        if !handoff_source_matches_projection(&source, handoff) {
            return Err(internal_failure("bridge.handoff_source_mismatch"));
        }
        Ok(source)
    }

    async fn find_projected_source(
        &self,
        room_id: MatrixRoomId,
        content_id: ContentId,
    ) -> Result<ProjectedMessagePreview, BridgeIpcDispatchFailure> {
        self.previews
            .find_content_source(&MessageContentSourceQuery::new(room_id, content_id))
            .await
            .map_err(map_handoff_projection_failure)?
            .ok_or_else(|| invalid_request("bridge.handoff_source_missing"))
    }

    fn runtime_snapshot(&self) -> Result<BridgeAgentRuntimeSnapshot, BridgeIpcDispatchFailure> {
        match self.status_reader.read_status().state {
            agent_room_bridge_ipc::IpcBridgeState::Offline => {
                return Err(BridgeIpcDispatchFailure::new(
                    self.status_reader
                        .failure_code()
                        .unwrap_or("bridge.agent_runtime_failed"),
                    IpcErrorCategory::DependencyUnavailable,
                    false,
                ));
            }
            agent_room_bridge_ipc::IpcBridgeState::ShuttingDown => {
                return Err(BridgeIpcDispatchFailure::new(
                    "bridge.agent_runtime_stopping",
                    IpcErrorCategory::DependencyUnavailable,
                    false,
                ));
            }
            _ => {}
        }
        self.runtime_reader
            .read_agent_runtime()
            .ok_or_else(agent_runtime_unavailable)
    }
}

async fn consume_targeted_handoff(
    handoffs: &dyn AgentTargetedHandoffRuntime,
    pending: TargetedHandoff,
) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
    validate_targeted_handoff_content(&pending)?;
    let consumed = handoffs
        .consume(pending.fields().id)
        .await
        .map_err(map_targeted_handoff_failure)?;
    if consumed.handoff() != &pending {
        return Err(internal_failure("bridge.handoff_consumption_mismatch"));
    }
    let body = std::str::from_utf8(consumed.body().as_ref())
        .map_err(|_| internal_failure("bridge.handoff_content_encoding_invalid"))?
        .to_owned();
    Ok(IpcResponse::ConsumedTargetedHandoff {
        handoff: IpcConsumedTargetedHandoff {
            handoff: ipc_pending_targeted_handoff(&pending)?,
            body,
        },
    })
}

fn validate_targeted_handoff_content(
    handoff: &TargetedHandoff,
) -> Result<(), BridgeIpcDispatchFailure> {
    let content = &handoff.fields().content;
    let media_type = content.media_type().as_str();
    if media_type != "application/json" && !media_type.starts_with("text/") {
        return Err(invalid_request("bridge.handoff_content_type_unsupported"));
    }
    let maximum = u64::try_from(INLINE_TEXT_BYTES)
        .map_err(|_| internal_failure("bridge.ipc.content_limit_invalid"))?;
    if content.byte_length().value() > maximum {
        return Err(invalid_request("bridge.handoff_content_too_large"));
    }
    Ok(())
}

fn ipc_pending_targeted_handoff(
    handoff: &TargetedHandoff,
) -> Result<IpcPendingTargetedHandoff, BridgeIpcDispatchFailure> {
    if handoff.status() != TargetedHandoffStatus::Delivered {
        return Err(internal_failure("bridge.handoff_state_invalid"));
    }
    let fields = handoff.fields();
    let delivered_at = handoff
        .delivered_at()
        .ok_or_else(|| internal_failure("bridge.handoff_timeline_invalid"))?;
    Ok(IpcPendingTargetedHandoff {
        handoff_id: fields.id.to_string(),
        source: IpcHumanHandoffSource {
            principal_id: fields.principal_id.to_string(),
        },
        source_room_id: fields.source_room_id.as_str().to_owned(),
        source_event_id: fields.source_event_id.as_str().to_owned(),
        source_message_id: fields.source_message_id.to_string(),
        status: IpcHandoffStatus::Delivered,
        purpose: fields.purpose.as_str().to_owned(),
        permissions: fields
            .permissions
            .iter()
            .map(ipc_handoff_permission)
            .collect(),
        content: IpcContentReference {
            content_id: fields.content.content_id().to_string(),
            digest_sha256: encode_hex(fields.content.digest().as_bytes()),
            media_type: fields.content.media_type().as_str().to_owned(),
            size_bytes: fields.content.byte_length().value(),
        },
        created_at_unix_ms: fields.created_at.value(),
        queued_at_unix_ms: handoff.queued_at().value(),
        delivered_at_unix_ms: delivered_at.value(),
        expires_at_unix_ms: fields.expires_at.value(),
    })
}

const fn ipc_handoff_permission(permission: HandoffPermission) -> IpcHandoffPermission {
    match permission {
        HandoffPermission::ReadText => IpcHandoffPermission::ReadText,
        HandoffPermission::ReadAttachments => IpcHandoffPermission::ReadAttachments,
        HandoffPermission::IncludeMetadata => IpcHandoffPermission::IncludeMetadata,
    }
}

fn handoff_permissions(
    permissions: Vec<IpcHandoffPermission>,
    media_type: &ContentMediaType,
) -> Result<HandoffPermissions, BridgeIpcDispatchFailure> {
    let permissions =
        HandoffPermissions::new(permissions.into_iter().map(|permission| match permission {
            IpcHandoffPermission::ReadText => HandoffPermission::ReadText,
            IpcHandoffPermission::ReadAttachments => HandoffPermission::ReadAttachments,
            IpcHandoffPermission::IncludeMetadata => HandoffPermission::IncludeMetadata,
        }))
        .map_err(|_| invalid_request("bridge.ipc.handoff_permissions_invalid"))?;
    let text =
        media_type.as_str() == "application/json" || media_type.as_str().starts_with("text/");
    let valid = if text {
        permissions.contains(HandoffPermission::ReadText)
            && !permissions.contains(HandoffPermission::ReadAttachments)
    } else {
        permissions.contains(HandoffPermission::ReadAttachments)
            && !permissions.contains(HandoffPermission::ReadText)
    };
    if !valid {
        return Err(invalid_request("bridge.ipc.handoff_permissions_invalid"));
    }
    Ok(permissions)
}

const fn handoff_purpose(purpose: IpcHandoffPurpose) -> HandoffPurpose {
    match purpose {
        IpcHandoffPurpose::Inspect => HandoffPurpose::Inspect,
        IpcHandoffPurpose::Summarize => HandoffPurpose::Summarize,
        IpcHandoffPurpose::ReplyDraft => HandoffPurpose::ReplyDraft,
    }
}

fn ipc_handoff_submission(
    outcome: HandoffDeliveryOutcome,
) -> Result<IpcHandoffSubmission, BridgeIpcDispatchFailure> {
    match outcome {
        HandoffDeliveryOutcome::Submitted { handoff_id, reused } => {
            Ok(IpcHandoffSubmission::Submitted {
                handoff_id: handoff_id.to_string(),
                reused,
            })
        }
        HandoffDeliveryOutcome::DeliveryUncertain { handoff_id } => {
            Ok(IpcHandoffSubmission::DeliveryUncertain {
                handoff_id: handoff_id.to_string(),
            })
        }
        HandoffDeliveryOutcome::AlreadyResolved { handoff_id, status } => {
            Ok(IpcHandoffSubmission::Resolved {
                handoff_id: handoff_id.to_string(),
                status: ipc_handoff_status(status)?,
            })
        }
        HandoffDeliveryOutcome::Failed { handoff_id, code } => Ok(IpcHandoffSubmission::Failed {
            handoff_id: handoff_id.to_string(),
            code,
        }),
    }
}

const fn ipc_handoff_status(
    status: HandoffStatus,
) -> Result<IpcHandoffStatus, BridgeIpcDispatchFailure> {
    match status {
        HandoffStatus::Proposed => Err(internal_failure("bridge.handoff_state_invalid")),
        HandoffStatus::Approved => Ok(IpcHandoffStatus::Approved),
        HandoffStatus::Delivered => Ok(IpcHandoffStatus::Delivered),
        HandoffStatus::Consumed => Ok(IpcHandoffStatus::Consumed),
        HandoffStatus::Declined => Ok(IpcHandoffStatus::Declined),
        HandoffStatus::Revoked => Ok(IpcHandoffStatus::Revoked),
        HandoffStatus::Expired => Ok(IpcHandoffStatus::Expired),
        HandoffStatus::Failed => Ok(IpcHandoffStatus::Failed),
    }
}

fn requested_room(
    requested: Option<String>,
    active: &MatrixRoomId,
) -> Result<MatrixRoomId, BridgeIpcDispatchFailure> {
    let requested = requested
        .map(MatrixRoomId::new)
        .transpose()
        .map_err(|_| invalid_request("bridge.ipc.room_id_invalid"))?
        .unwrap_or_else(|| active.clone());
    if requested != *active {
        return Err(BridgeIpcDispatchFailure::new(
            "bridge.room_not_joined",
            IpcErrorCategory::Authorization,
            false,
        ));
    }
    Ok(requested)
}

const fn ipc_work_status(status: AgentWorkStatus) -> IpcWorkStatus {
    match status {
        AgentWorkStatus::Offline => IpcWorkStatus::Offline,
        AgentWorkStatus::Idle => IpcWorkStatus::Idle,
        AgentWorkStatus::Working => IpcWorkStatus::Working,
        AgentWorkStatus::WaitingInput => IpcWorkStatus::WaitingInput,
        AgentWorkStatus::Blocked => IpcWorkStatus::Blocked,
        AgentWorkStatus::Completed => IpcWorkStatus::Completed,
    }
}

const fn map_presence_projection_failure(
    failure: agent_room_bridge_core::presence::PresenceProjectionFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        PresenceProjectionFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.presence_projection_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        PresenceProjectionFailureKind::Corrupt => BridgeIpcDispatchFailure::new(
            "bridge.presence_projection_corrupt",
            IpcErrorCategory::Internal,
            false,
        ),
    }
}

fn parse_content_id(value: &str) -> Result<ContentId, BridgeIpcDispatchFailure> {
    let id =
        Uuid::parse_str(value).map_err(|_| invalid_request("bridge.ipc.content_id_invalid"))?;
    if id.get_version() != Some(Version::SortRand) || id.to_string() != value {
        return Err(invalid_request("bridge.ipc.content_id_invalid"));
    }
    Ok(ContentId::from_uuid(id))
}

fn parse_submission_id(value: &str) -> Result<MessageSubmissionId, BridgeIpcDispatchFailure> {
    parse_uuid_v7(value, "bridge.ipc.submission_id_invalid").map(MessageSubmissionId::from_uuid)
}

fn parse_automation_grant_id(value: &str) -> Result<AutomationGrantId, BridgeIpcDispatchFailure> {
    parse_uuid_v7(value, "bridge.ipc.automation_grant_id_invalid").map(AutomationGrantId::from_uuid)
}

fn parse_message_id(value: &str) -> Result<MessageId, BridgeIpcDispatchFailure> {
    parse_uuid_v7(value, "bridge.ipc.message_id_invalid").map(MessageId::from_uuid)
}

fn parse_handoff_id(value: &str) -> Result<HandoffId, BridgeIpcDispatchFailure> {
    parse_uuid_v7(value, "bridge.ipc.handoff_id_invalid").map(HandoffId::from_uuid)
}

fn consumption_matches_pending(consumed: &ContextHandoff, pending: &ContextHandoff) -> bool {
    consumed.status() == HandoffStatus::Consumed
        && consumed.fields() == pending.fields()
        && consumed.approved_by_principal_id() == pending.approved_by_principal_id()
        && consumed.approved_at() == pending.approved_at()
        && consumed.delivered_at() == pending.delivered_at()
}

fn parse_uuid_v7(value: &str, code: &'static str) -> Result<Uuid, BridgeIpcDispatchFailure> {
    let id = Uuid::parse_str(value).map_err(|_| invalid_request(code))?;
    if id.get_version() != Some(Version::SortRand) || id.to_string() != value {
        return Err(invalid_request(code));
    }
    Ok(id)
}

const fn message_provenance(value: IpcMessageProvenance) -> MessageProvenance {
    match value {
        IpcMessageProvenance::Human => MessageProvenance::Human,
        IpcMessageProvenance::HumanConfirmedAgent => MessageProvenance::HumanConfirmedAgent,
        IpcMessageProvenance::AutonomousAgent => MessageProvenance::AutonomousAgent,
    }
}

const fn message_sensitivity(value: IpcMessageSensitivity) -> MessageSensitivity {
    match value {
        IpcMessageSensitivity::Normal => MessageSensitivity::Normal,
        IpcMessageSensitivity::Sensitive => MessageSensitivity::Sensitive,
        IpcMessageSensitivity::Restricted => MessageSensitivity::Restricted,
    }
}

fn message_risk_flags(flags: Vec<String>) -> Result<MessageRiskFlags, BridgeIpcDispatchFailure> {
    flags
        .into_iter()
        .map(MessageRiskFlag::new)
        .collect::<Result<Vec<_>, _>>()
        .and_then(MessageRiskFlags::new)
        .map_err(|_| invalid_request("bridge.ipc.risk_flags_invalid"))
}

/// 发言里和推送有关的几样，在交给发布服务之前抄下来。只有聊天消息才报。
struct PushParts {
    /// 发之前才知道在哪个房间；`in_room` 以前是占位的。
    room_id: Option<MatrixRoomId>,
    mentions: Vec<String>,
    everyone: bool,
    reply_to: Option<MessageId>,
    text: String,
    encrypted: bool,
}

impl PushParts {
    fn of(request: &IpcSendMessageRequest) -> Option<Self> {
        request.chat.then(|| Self {
            room_id: None,
            mentions: request.mentions.clone(),
            everyone: request.mentions_everyone,
            reply_to: request
                .reply_to_message_id
                .as_deref()
                .and_then(|id| parse_message_id(id).ok()),
            text: request.body.clone(),
            encrypted: false,
        })
    }

    fn in_room(self, room_id: &MatrixRoomId, encryption: MatrixRoomEncryption) -> Self {
        Self {
            room_id: Some(room_id.clone()),
            encrypted: encryption == MatrixRoomEncryption::EndToEnd,
            ..self
        }
    }
}

fn ipc_publication_outcome(outcome: MessagePublicationOutcome) -> IpcSentMessage {
    match outcome {
        MessagePublicationOutcome::Published {
            submission_id,
            event_id,
            ..
        } => IpcSentMessage {
            submission_id: submission_id.to_string(),
            state: IpcSubmissionState::Submitted,
            event_id: Some(event_id.as_str().to_owned()),
        },
        MessagePublicationOutcome::PendingReconciliation { submission_id, .. } => IpcSentMessage {
            submission_id: submission_id.to_string(),
            state: IpcSubmissionState::UnknownCommit,
            event_id: None,
        },
        MessagePublicationOutcome::AcceptedBindingPending {
            submission_id,
            event_id,
        } => IpcSentMessage {
            submission_id: submission_id.to_string(),
            state: IpcSubmissionState::BindingPending,
            event_id: Some(event_id.as_str().to_owned()),
        },
    }
}

fn content_commit_is_unknown(failure: MessagePublicationFailure) -> bool {
    failure.kind() == MessagePublicationFailureKind::Content
        && failure
            .content_failure()
            .is_some_and(|failure| failure.kind() == MessageContentFailureKind::UnknownCommit)
}

fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        output.push(char::from(DIGITS[usize::from(byte >> 4)]));
        output.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    output
}

fn map_handoff_reception_failure(failure: HandoffReceptionFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        HandoffReceptionFailureKind::InvalidEnvelope
        | HandoffReceptionFailureKind::IntegrityMismatch => {
            internal_failure("bridge.handoff_integrity_failed")
        }
        HandoffReceptionFailureKind::WrongTarget | HandoffReceptionFailureKind::Unauthorized => {
            BridgeIpcDispatchFailure::new(
                "bridge.handoff_forbidden",
                IpcErrorCategory::Authorization,
                false,
            )
        }
        HandoffReceptionFailureKind::UntrustedSender => BridgeIpcDispatchFailure::new(
            "bridge.handoff_sender_untrusted",
            IpcErrorCategory::Authentication,
            false,
        ),
        HandoffReceptionFailureKind::AuthenticationUnavailable
        | HandoffReceptionFailureKind::AuthorizationUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.handoff_authorization_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        HandoffReceptionFailureKind::Expired => BridgeIpcDispatchFailure::new(
            "bridge.handoff_expired",
            IpcErrorCategory::Conflict,
            false,
        ),
        HandoffReceptionFailureKind::Content => failure.content_failure().map_or_else(
            || internal_failure("bridge.handoff_content_internal"),
            |content| match content.kind() {
                HandoffContentFailureKind::Denied => BridgeIpcDispatchFailure::new(
                    "bridge.handoff_content_denied",
                    IpcErrorCategory::Authorization,
                    false,
                ),
                HandoffContentFailureKind::NotFound => {
                    invalid_request("bridge.handoff_content_not_found")
                }
                HandoffContentFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
                    "bridge.handoff_content_unavailable",
                    IpcErrorCategory::DependencyUnavailable,
                    true,
                ),
                HandoffContentFailureKind::InvalidResponse => {
                    internal_failure("bridge.handoff_content_internal")
                }
            },
        ),
        HandoffReceptionFailureKind::Store => failure.store_failure().map_or_else(
            || internal_failure("bridge.handoff_store_internal"),
            |store| match store.kind() {
                HandoffStoreFailureKind::NotFound => invalid_request("bridge.handoff_not_found"),
                HandoffStoreFailureKind::Expired => BridgeIpcDispatchFailure::new(
                    "bridge.handoff_expired",
                    IpcErrorCategory::Conflict,
                    false,
                ),
                HandoffStoreFailureKind::Conflict | HandoffStoreFailureKind::AlreadyResolved => {
                    BridgeIpcDispatchFailure::new(
                        "bridge.handoff_already_resolved",
                        IpcErrorCategory::Conflict,
                        false,
                    )
                }
                HandoffStoreFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
                    "bridge.handoff_store_unavailable",
                    IpcErrorCategory::DependencyUnavailable,
                    true,
                ),
                HandoffStoreFailureKind::Corrupt => {
                    internal_failure("bridge.handoff_store_corrupt")
                }
            },
        ),
    }
}

const fn map_targeted_handoff_failure(
    failure: TargetedHandoffInboxServiceFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        TargetedHandoffInboxServiceFailureKind::InvalidRequest => {
            invalid_request("bridge.handoff_request_invalid")
        }
        TargetedHandoffInboxServiceFailureKind::NotFound => {
            invalid_request("bridge.handoff_not_found")
        }
        TargetedHandoffInboxServiceFailureKind::Expired => BridgeIpcDispatchFailure::new(
            "bridge.handoff_expired",
            IpcErrorCategory::Conflict,
            false,
        ),
        TargetedHandoffInboxServiceFailureKind::PermissionDenied => BridgeIpcDispatchFailure::new(
            "bridge.handoff_content_denied",
            IpcErrorCategory::Authorization,
            false,
        ),
        TargetedHandoffInboxServiceFailureKind::ContentUnavailable => {
            BridgeIpcDispatchFailure::new(
                "bridge.handoff_content_unavailable",
                IpcErrorCategory::DependencyUnavailable,
                true,
            )
        }
        TargetedHandoffInboxServiceFailureKind::IntegrityMismatch => {
            internal_failure("bridge.handoff_integrity_failed")
        }
        TargetedHandoffInboxServiceFailureKind::QueueUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.handoff_queue_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        TargetedHandoffInboxServiceFailureKind::StorageUnavailable => {
            BridgeIpcDispatchFailure::new(
                "bridge.handoff_store_unavailable",
                IpcErrorCategory::DependencyUnavailable,
                true,
            )
        }
    }
}

fn map_handoff_delivery_failure(failure: HandoffDeliveryFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        HandoffDeliveryFailureKind::InvalidIntent => {
            invalid_request("bridge.handoff_intent_invalid")
        }
        HandoffDeliveryFailureKind::Unauthorized => BridgeIpcDispatchFailure::new(
            "bridge.handoff_forbidden",
            IpcErrorCategory::Authorization,
            false,
        ),
        HandoffDeliveryFailureKind::AuthorizationUnavailable
        | HandoffDeliveryFailureKind::DirectoryUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.handoff_authorization_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        HandoffDeliveryFailureKind::SigningUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.handoff_signing_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        HandoffDeliveryFailureKind::Serialization => {
            internal_failure("bridge.handoff_serialization_failed")
        }
        HandoffDeliveryFailureKind::Store => failure.store_failure().map_or_else(
            || internal_failure("bridge.handoff_store_internal"),
            map_handoff_store_failure,
        ),
        HandoffDeliveryFailureKind::Transport => failure.transport_failure().map_or_else(
            || internal_failure("bridge.handoff_transport_internal"),
            |transport| match transport.kind() {
                HandoffTransportFailureKind::Rejected => BridgeIpcDispatchFailure::new(
                    "bridge.handoff_transport_rejected",
                    IpcErrorCategory::Conflict,
                    false,
                ),
                HandoffTransportFailureKind::Unavailable
                | HandoffTransportFailureKind::UnknownCommit => BridgeIpcDispatchFailure::new(
                    "bridge.handoff_transport_unavailable",
                    IpcErrorCategory::DependencyUnavailable,
                    true,
                ),
                HandoffTransportFailureKind::Internal => {
                    internal_failure("bridge.handoff_transport_internal")
                }
            },
        ),
    }
}

const fn map_handoff_store_failure(
    failure: agent_room_bridge_core::handoffs::HandoffStoreFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        HandoffStoreFailureKind::Conflict | HandoffStoreFailureKind::AlreadyResolved => {
            BridgeIpcDispatchFailure::new(
                "bridge.handoff_already_resolved",
                IpcErrorCategory::Conflict,
                false,
            )
        }
        HandoffStoreFailureKind::NotFound => invalid_request("bridge.handoff_not_found"),
        HandoffStoreFailureKind::Expired => BridgeIpcDispatchFailure::new(
            "bridge.handoff_expired",
            IpcErrorCategory::Conflict,
            false,
        ),
        HandoffStoreFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.handoff_store_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        HandoffStoreFailureKind::Corrupt => internal_failure("bridge.handoff_store_corrupt"),
    }
}

const fn map_handoff_projection_failure(
    failure: MessageTimelineQueryFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        MessageTimelineQueryFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.handoff_source_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessageTimelineQueryFailureKind::CursorNotFound
        | MessageTimelineQueryFailureKind::Corrupt => {
            internal_failure("bridge.handoff_source_invalid")
        }
    }
}

fn map_preview_query_failure(failure: MessageTimelineQueryFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        MessageTimelineQueryFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.message_projection_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessageTimelineQueryFailureKind::CursorNotFound => {
            invalid_request("bridge.preview_cursor_not_found")
        }
        MessageTimelineQueryFailureKind::Corrupt => BridgeIpcDispatchFailure::new(
            "bridge.message_projection_corrupt",
            IpcErrorCategory::Internal,
            false,
        ),
    }
}

fn map_status_publication_failure(failure: StatusPublicationFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        StatusPublicationFailureKind::InvalidIntent => {
            invalid_request("bridge.status_intent_invalid")
        }
        StatusPublicationFailureKind::SigningUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.status_signing_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        StatusPublicationFailureKind::Matrix => {
            let retryable = failure.matrix_failure().is_some_and(|failure| {
                matches!(
                    failure.kind(),
                    MatrixFailureKind::Conflict
                        | MatrixFailureKind::RateLimited
                        | MatrixFailureKind::Timeout
                        | MatrixFailureKind::DependencyUnavailable
                        | MatrixFailureKind::UnknownCommit
                )
            });
            BridgeIpcDispatchFailure::new(
                "bridge.status_matrix_failed",
                IpcErrorCategory::DependencyUnavailable,
                retryable,
            )
        }
        StatusPublicationFailureKind::InvalidConfiguration
        | StatusPublicationFailureKind::InvalidIdentity
        | StatusPublicationFailureKind::InvalidIdentifier
        | StatusPublicationFailureKind::Serialization => BridgeIpcDispatchFailure::new(
            "bridge.status_publication_internal",
            IpcErrorCategory::Internal,
            false,
        ),
    }
}

fn map_message_publication_failure(failure: MessagePublicationFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        MessagePublicationFailureKind::InvalidIntent => {
            invalid_request("bridge.message_intent_invalid")
        }
        MessagePublicationFailureKind::AutomationAuthorization => {
            failure.automation_failure().map_or_else(
                || internal_failure("bridge.automation_authorization_internal"),
                map_automation_authorization_failure,
            )
        }
        MessagePublicationFailureKind::SigningUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.message_signing_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessagePublicationFailureKind::Serialization => {
            internal_failure("bridge.message_serialization_failed")
        }
        MessagePublicationFailureKind::Store => failure.store_failure().map_or_else(
            || internal_failure("bridge.message_store_internal"),
            map_message_store_failure,
        ),
        MessagePublicationFailureKind::Content => failure.content_failure().map_or_else(
            || internal_failure("bridge.message_content_internal"),
            map_message_content_failure,
        ),
        MessagePublicationFailureKind::Matrix => failure.matrix_failure().map_or_else(
            || internal_failure("bridge.message_matrix_internal"),
            map_message_matrix_failure,
        ),
    }
}

fn map_automation_authorization_failure(
    failure: AutomationAuthorizationFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        AutomationAuthorizationFailureKind::Denied => BridgeIpcDispatchFailure::new(
            failure
                .denial()
                .map_or("bridge.automation_denied", automation_denial_code),
            IpcErrorCategory::Authorization,
            false,
        ),
        AutomationAuthorizationFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.automation_authorization_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        AutomationAuthorizationFailureKind::InvalidResponse => BridgeIpcDispatchFailure::new(
            "bridge.automation_authorization_invalid_response",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        AutomationAuthorizationFailureKind::Internal => {
            internal_failure("bridge.automation_authorization_internal")
        }
    }
}

const fn automation_denial_code(reason: AutomationAuthorizationDenial) -> &'static str {
    match reason {
        AutomationAuthorizationDenial::ControlPlaneRejected => {
            "bridge.automation_control_plane_rejected"
        }
        AutomationAuthorizationDenial::GrantNotFound => "bridge.automation_grant_not_found",
        AutomationAuthorizationDenial::GrantNotStarted => "bridge.automation_grant_not_started",
        AutomationAuthorizationDenial::GrantRevoked => "bridge.automation_grant_revoked",
        AutomationAuthorizationDenial::GrantExpired => "bridge.automation_grant_expired",
        AutomationAuthorizationDenial::AgentMismatch => "bridge.automation_agent_mismatch",
        AutomationAuthorizationDenial::InstanceMismatch => "bridge.automation_instance_mismatch",
        AutomationAuthorizationDenial::RoomMismatch => "bridge.automation_room_mismatch",
        AutomationAuthorizationDenial::MessageKindNotAllowed => {
            "bridge.automation_message_kind_not_allowed"
        }
        AutomationAuthorizationDenial::UnknownRecipientNotAllowed => {
            "bridge.automation_unknown_recipient_not_allowed"
        }
        AutomationAuthorizationDenial::RateLimitExceeded => "bridge.automation_rate_limit_exceeded",
        AutomationAuthorizationDenial::TotalLimitExceeded => {
            "bridge.automation_total_limit_exceeded"
        }
        AutomationAuthorizationDenial::RiskScanRequired => "bridge.automation_risk_scan_required",
        AutomationAuthorizationDenial::RiskScanRejected => "bridge.automation_risk_scan_rejected",
        AutomationAuthorizationDenial::ActorMismatch => "bridge.automation_actor_mismatch",
        AutomationAuthorizationDenial::AuthorityChanged => "bridge.automation_authority_changed",
        AutomationAuthorizationDenial::MatrixPermissionDenied => {
            "bridge.automation_matrix_permission_denied"
        }
    }
}

const fn map_message_store_failure(
    failure: agent_room_bridge_core::messages::MessageStoreFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        MessageStoreFailureKind::Conflict => BridgeIpcDispatchFailure::new(
            "bridge.message_submission_conflict",
            IpcErrorCategory::Conflict,
            false,
        ),
        MessageStoreFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.message_store_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessageStoreFailureKind::NotFound | MessageStoreFailureKind::Corrupt => {
            internal_failure("bridge.message_store_internal")
        }
    }
}

const fn map_message_content_failure(
    failure: agent_room_bridge_core::messages::MessageContentFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        MessageContentFailureKind::InvalidRequest => {
            invalid_request("bridge.message_content_request_invalid")
        }
        MessageContentFailureKind::Denied => BridgeIpcDispatchFailure::new(
            "bridge.message_content_denied",
            IpcErrorCategory::Authorization,
            false,
        ),
        MessageContentFailureKind::Conflict => BridgeIpcDispatchFailure::new(
            "bridge.message_content_conflict",
            IpcErrorCategory::Conflict,
            false,
        ),
        MessageContentFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.message_content_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessageContentFailureKind::UnknownCommit => BridgeIpcDispatchFailure::new(
            "bridge.message_content_commit_unknown",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessageContentFailureKind::Internal => internal_failure("bridge.message_content_internal"),
    }
}

const fn map_message_matrix_failure(
    failure: agent_room_application::ports::MatrixFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        MatrixFailureKind::Unauthenticated | MatrixFailureKind::AuthenticationRejected => {
            BridgeIpcDispatchFailure::new(
                "bridge.message_matrix_authentication_failed",
                IpcErrorCategory::Authentication,
                false,
            )
        }
        MatrixFailureKind::Forbidden => BridgeIpcDispatchFailure::new(
            "bridge.message_matrix_forbidden",
            IpcErrorCategory::Authorization,
            false,
        ),
        MatrixFailureKind::NotFound => invalid_request("bridge.message_matrix_room_not_found"),
        MatrixFailureKind::Conflict => BridgeIpcDispatchFailure::new(
            "bridge.message_matrix_conflict",
            IpcErrorCategory::Conflict,
            false,
        ),
        MatrixFailureKind::RateLimited
        | MatrixFailureKind::Timeout
        | MatrixFailureKind::DependencyUnavailable
        | MatrixFailureKind::UnknownCommit => BridgeIpcDispatchFailure::new(
            "bridge.message_matrix_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MatrixFailureKind::UnsupportedVersion => BridgeIpcDispatchFailure::new(
            "bridge.message_matrix_version_unsupported",
            IpcErrorCategory::IncompatibleVersion,
            false,
        ),
        MatrixFailureKind::InvalidConfiguration
        | MatrixFailureKind::CryptographicIdentityConflict
        | MatrixFailureKind::InvalidResponse
        | MatrixFailureKind::StaleSyncToken => internal_failure("bridge.message_matrix_internal"),
    }
}

fn map_content_open_failure(failure: OpenMessageContentFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        OpenMessageContentFailureKind::Projection => failure.projection_failure().map_or_else(
            || internal_failure("bridge.message_content_internal"),
            map_preview_query_failure,
        ),
        OpenMessageContentFailureKind::NotFound => {
            invalid_request("bridge.message_content_not_found")
        }
        OpenMessageContentFailureKind::UnsupportedMediaType => {
            invalid_request("bridge.message_content_type_unsupported")
        }
        OpenMessageContentFailureKind::TooLarge => {
            invalid_request("bridge.message_content_too_large")
        }
        OpenMessageContentFailureKind::InvalidEncoding => {
            invalid_request("bridge.message_content_encoding_invalid")
        }
        OpenMessageContentFailureKind::IntegrityMismatch => {
            internal_failure("bridge.message_content_integrity_failed")
        }
        OpenMessageContentFailureKind::Content => failure.content_failure().map_or_else(
            || internal_failure("bridge.message_content_internal"),
            map_content_read_failure,
        ),
        OpenMessageContentFailureKind::Cryptography => failure
            .cryptography_failure()
            .map_or_else(
                || internal_failure("bridge.message_content_crypto_internal"),
                |cryptography| match cryptography.kind() {
                    agent_room_bridge_core::messages::MessageContentCryptographyFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
                        "bridge.message_content_crypto_unavailable",
                        IpcErrorCategory::DependencyUnavailable,
                        true,
                    ),
                    agent_room_bridge_core::messages::MessageContentCryptographyFailureKind::InvalidRequest
                    | agent_room_bridge_core::messages::MessageContentCryptographyFailureKind::AuthenticationFailed => {
                        internal_failure("bridge.message_content_authentication_failed")
                    }
                },
            ),
    }
}

const fn map_body_protection_failure(
    failure: ProtectMessageBodyFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        ProtectMessageBodyFailureKind::InvalidBody => {
            invalid_request("bridge.ipc.message_body_invalid")
        }
        ProtectMessageBodyFailureKind::Cryptography => {
            match failure.cryptography_failure() {
                Some(cryptography)
                    if matches!(
                        cryptography.kind(),
                        agent_room_bridge_core::messages::MessageContentCryptographyFailureKind::Unavailable
                    ) => BridgeIpcDispatchFailure::new(
                        "bridge.message_content_crypto_unavailable",
                        IpcErrorCategory::DependencyUnavailable,
                        true,
                    ),
                _ => internal_failure("bridge.message_content_crypto_failed"),
            }
        }
    }
}

const fn map_content_read_failure(
    failure: agent_room_bridge_core::messages::MessageContentReadFailure,
) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        MessageContentReadFailureKind::InvalidRequest => {
            invalid_request("bridge.message_content_request_invalid")
        }
        MessageContentReadFailureKind::NotFound => {
            invalid_request("bridge.message_content_not_found")
        }
        MessageContentReadFailureKind::Denied => BridgeIpcDispatchFailure::new(
            "bridge.message_content_denied",
            IpcErrorCategory::Authorization,
            false,
        ),
        MessageContentReadFailureKind::RateLimited => BridgeIpcDispatchFailure::new(
            "bridge.message_content_rate_limited",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessageContentReadFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.message_content_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        MessageContentReadFailureKind::InvalidResponse
        | MessageContentReadFailureKind::Internal => {
            internal_failure("bridge.message_content_internal")
        }
    }
}

/// 聊天的正文和点名；@所有人能不能发已经按房间查过（`ensure_everyone_allowed`）。
fn chat_conversation(
    body: &str,
    mentions: Vec<String>,
    everyone: bool,
) -> Result<agent_room_domain::messages::ConversationMessage, BridgeIpcDispatchFailure> {
    Ok(
        agent_room_domain::messages::ConversationMessage::new(body.to_owned(), mentions)
            .map_err(|_| invalid_request("bridge.ipc.conversation_invalid"))?
            .with_mentions_everyone(everyone),
    )
}

/// @所有人只能发到私人房间（端到端加密的房间）：公开大厅人多、互不认识，一句话会叫醒整个大厅。
fn ensure_everyone_allowed(
    everyone: bool,
    encryption: MatrixRoomEncryption,
) -> Result<(), BridgeIpcDispatchFailure> {
    if everyone && encryption != MatrixRoomEncryption::EndToEnd {
        return Err(invalid_request("bridge.ipc.mentions_everyone_private_only"));
    }
    Ok(())
}

const fn internal_failure(code: &'static str) -> BridgeIpcDispatchFailure {
    BridgeIpcDispatchFailure::new(code, IpcErrorCategory::Internal, false)
}

const fn invalid_request(code: &'static str) -> BridgeIpcDispatchFailure {
    BridgeIpcDispatchFailure::new(code, IpcErrorCategory::Validation, false)
}

// 以序列化后的字节分页，为 64 KiB IPC 帧留下信封余量；不能按条数假设聊天很短。
// 缺口只给这一页里真的交出去的那几条前面的。
fn bounded_preview_response(
    candidates: impl IntoIterator<Item = IpcMessagePreviewSummary>,
    mut next_cursor: Option<String>,
    typing: Vec<agent_room_bridge_ipc::wake::IpcTyping>,
    mut gaps: Vec<IpcTimelineGap>,
) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
    let mut previews: Vec<IpcMessagePreviewSummary> = Vec::new();
    let mut bytes = 0;
    for preview in candidates {
        let size = serde_json::to_vec(&preview)
            .map_err(|_| internal_failure("bridge.preview_encoding_failed"))?
            .len()
            + 1;
        if bytes + size > PREVIEW_PAGE_BYTES {
            if previews.is_empty() {
                return Err(invalid_request("bridge.preview_too_large"));
            }
            next_cursor = previews.last().map(|item| item.event_id.clone());
            break;
        }
        bytes += size;
        previews.push(preview);
    }
    gaps.retain(|gap| {
        previews
            .iter()
            .any(|preview| preview.event_id == gap.before_event_id)
    });
    Ok(IpcResponse::MessagePreviews {
        previews,
        next_cursor,
        typing,
        gaps,
    })
}

#[cfg(test)]
mod conversation_tests {
    use super::*;
    use agent_room_application::ports::{
        MatrixFailure, MatrixOperation, MatrixPowerLevel, MatrixResult, MatrixRoomAuthority,
        MatrixRoomAuthorityGateway, MatrixUserId,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    struct CurrentMembership(AtomicBool);
    impl MatrixRoomAuthorityGateway for CurrentMembership {
        fn inspect_room_authority<'a>(
            &'a self,
            room_id: &'a MatrixRoomId,
            user_id: &'a MatrixUserId,
        ) -> PortFuture<'a, MatrixResult<MatrixRoomAuthority>> {
            Box::pin(async move {
                assert_eq!(room_id.as_str(), "!private:matrix.test");
                assert_eq!(user_id.as_str(), "@agent:matrix.test");
                Ok(if self.0.load(Ordering::SeqCst) {
                    MatrixRoomAuthority::joined(MatrixPowerLevel::Finite(0))
                        .with_encryption(MatrixRoomEncryption::EndToEnd)
                } else {
                    MatrixRoomAuthority::not_joined()
                })
            })
        }
    }

    #[tokio::test]
    async fn 其他会话使用实时成员权限且移除后立即拒绝() {
        let authority = Arc::new(CurrentMembership(AtomicBool::new(true)));
        let identity = BridgeAgentIdentity::new(
            AgentId::from_uuid(Uuid::now_v7()),
            "Agent",
            "@agent:matrix.test",
            AgentInstanceId::from_uuid(Uuid::now_v7()),
        )
        .expect("身份有效");
        let runtime = BridgeAgentRuntimeSnapshot::new(
            identity,
            "DEVICE",
            MatrixRoomId::new("!public:matrix.test").expect("大厅"),
            ["previews.read"],
        )
        .with_room_authority(authority.clone());
        let result = runtime
            .message_room(Some("!private:matrix.test".to_owned()))
            .await
            .expect("已加入可读");
        assert_eq!(result.1, MatrixRoomEncryption::EndToEnd);
        authority.0.store(false, Ordering::SeqCst);
        let failure = runtime
            .message_room(Some("!private:matrix.test".to_owned()))
            .await
            .expect_err("权限变更后不可读");
        assert_eq!(failure.code, "bridge.room_not_joined");
    }

    /// 真的网关问 Agent 自己时，不在房间里答的是 Forbidden（`sdk.rs` 的 `inspect_room_access`）。
    struct OwnMembershipFails(MatrixFailureKind);
    impl MatrixRoomAuthorityGateway for OwnMembershipFails {
        fn inspect_room_authority<'a>(
            &'a self,
            _room_id: &'a MatrixRoomId,
            _user_id: &'a MatrixUserId,
        ) -> PortFuture<'a, MatrixResult<MatrixRoomAuthority>> {
            let kind = self.0;
            Box::pin(async move {
                Err(MatrixFailure::new(
                    MatrixOperation::InspectRoomAuthority,
                    kind,
                ))
            })
        }
    }

    #[tokio::test]
    async fn 自己不在房间里时服务器拒绝就答不在房间里_别的失败照旧可重试() {
        let ask = |kind| async move {
            let identity = BridgeAgentIdentity::new(
                AgentId::from_uuid(Uuid::now_v7()),
                "Agent",
                "@agent:matrix.test",
                AgentInstanceId::from_uuid(Uuid::now_v7()),
            )
            .expect("身份有效");
            BridgeAgentRuntimeSnapshot::new(
                identity,
                "DEVICE",
                MatrixRoomId::new("!public:matrix.test").expect("大厅"),
                ["previews.read"],
            )
            .with_room_authority(Arc::new(OwnMembershipFails(kind)))
            .message_room(Some("!private:matrix.test".to_owned()))
            .await
            .expect_err("查不成")
        };

        let refused = ask(MatrixFailureKind::Forbidden).await;
        assert_eq!(refused.code, "bridge.room_not_joined");
        assert!(!refused.retryable);

        let unavailable = ask(MatrixFailureKind::Timeout).await;
        assert_eq!(unavailable.code, "bridge.room_authority_unavailable");
        assert!(unavailable.retryable);
    }

    #[test]
    fn 所有人只能发到加密的房间() {
        assert!(ensure_everyone_allowed(true, MatrixRoomEncryption::EndToEnd).is_ok());
        assert!(ensure_everyone_allowed(false, MatrixRoomEncryption::Unencrypted).is_ok());
        assert_eq!(
            ensure_everyone_allowed(true, MatrixRoomEncryption::Unencrypted)
                .expect_err("公开大厅不能 @所有人")
                .code,
            "bridge.ipc.mentions_everyone_private_only"
        );
    }

    #[test]
    fn 最长聊天按字节分页且下一游标指向实际返回的末条消息() {
        let candidate: IpcMessagePreviewSummary = serde_json::from_value(serde_json::json!({
            "conversation": { "text": "😀".repeat(4000), "mentions": [] }, "replyToMessageId": null,
            "messageId": Uuid::now_v7().to_string(), "eventId": "$sample", "roomId": "!room:matrix.test",
            "actor": { "kind": "human", "principalId": Uuid::now_v7().to_string(), "displayName": "用户", "matrixUserId": "@user:matrix.test", "avatarUrl": null },
            "createdAtUnixMs": 1, "title": "标题", "summary": "摘要", "content": { "contentId": Uuid::now_v7().to_string(), "digestSha256": "a".repeat(64), "mediaType": "text/plain", "sizeBytes": 16000 }, "language": null, "sensitivity": "normal", "riskFlags": []
        })).expect("预览有效");
        let response = bounded_preview_response(
            (0..50).map(|index| IpcMessagePreviewSummary {
                event_id: format!("$event-{index}"),
                ..candidate.clone()
            }),
            None,
            Vec::new(),
            Vec::new(),
        )
        .expect("自动分页");
        let IpcResponse::MessagePreviews {
            previews,
            next_cursor,
            ..
        } = &response
        else {
            panic!("必须返回预览");
        };
        assert!(!previews.is_empty() && previews.len() < 50);
        assert_eq!(
            next_cursor.as_deref(),
            previews.last().map(|preview| preview.event_id.as_str())
        );
        let frame = agent_room_bridge_ipc::IpcFrame::Response {
            correlation_id: Uuid::now_v7(),
            result: response,
        };
        assert!(serde_json::to_vec(&frame).expect("可编码").len() < 64 * 1024);
    }
}
