use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use agent_room_application::ports::PortFuture;
use agent_room_bridge_core::{
    onboarding::ControlPlaneOnboardingFailureKind,
    room_directory::{
        AccessibleRoom, AccessibleRoomKind, AccessibleRoomMembership,
        ControlPlaneRoomDirectoryGateway, PublicRoomListing, RoomDirectoryFailure,
        RoomDirectoryFailureKind,
    },
};
use agent_room_bridge_ipc::{
    IpcErrorCategory, IpcHostSessionState, IpcHostSessionSummary, IpcListPublicRoomsRequest,
    IpcMethod, IpcOpenHostSessionRequest, IpcParentRoom, IpcPublicRoom, IpcPublicRoomJoinMode,
    IpcResponse, IpcRoomKind, IpcRoomMembership, IpcRoomSummary, IpcSelfSummary, IpcSessionRoom,
};
use agent_room_domain::{
    ids::{AgentId, AgentInstanceId, RoomCatalogId},
    room_listing::RoomJoinMode,
};
use tokio::{
    sync::{Mutex, RwLock, watch},
    task::{JoinHandle, JoinSet},
    time::Instant,
};
use uuid::Uuid;

use crate::ipc::{BridgeIpcDispatchFailure, BridgeIpcDispatchFuture, BridgeIpcRequestHandler};

mod invitation;
mod join_codes;
mod project_rooms;
mod room_management;
mod room_moderation;
pub(crate) use invitation::InvitationSlot;
pub(crate) use join_codes::JoinCodeAccess;
pub(crate) use project_rooms::ProjectRoomAccess;
pub(crate) use room_management::RoomManagementAccess;
use room_moderation::{ModerationScope, RoomRef};

const MAX_HOST_SESSIONS: usize = 16;
const IDLE_LIFETIME: Duration = Duration::from_mins(15);
/// 诊断里每个会话最多列这么多房间。
const MAX_DIAGNOSED_ROOMS: usize = 200;

/// 工厂负责资源组合；注册表只处理绑定、并发分派和关闭次序。
pub(crate) trait HostSessionFactory: Send + Sync {
    fn prepare(
        &self,
        request: IpcOpenHostSessionRequest,
        shutdown: watch::Receiver<bool>,
    ) -> PortFuture<'_, Result<PreparedHostSession, BridgeIpcDispatchFailure>>;
}

pub(crate) struct PreparedHostSession {
    pub(crate) handler: Arc<dyn BridgeIpcRequestHandler>,
    pub(crate) run: PortFuture<'static, ()>,
}

enum SessionPhase {
    Starting,
    Running(Arc<dyn BridgeIpcRequestHandler>),
    Failed(BridgeIpcDispatchFailure),
    Closed,
}

struct HostSession {
    id: String,
    request: IpcOpenHostSessionRequest,
    phase: RwLock<SessionPhase>,
    closing: AtomicBool,
    activity: Mutex<Instant>,
    evidence: Mutex<HostCallEvidence>,
    reception_run: Mutex<Option<Uuid>>,
    /// 读锁覆盖完整业务调用；关闭拿写锁后才能释放身份与存储。
    calls: RwLock<()>,
    shutdown: watch::Sender<bool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct HostCallEvidence {
    inbox_read: Option<Instant>,
    message_received: Option<Instant>,
    message_sent: Option<Instant>,
    reception_offer: Option<agent_room_bridge_ipc::IpcReceptionOffer>,
    /// 开会话以后用 `EnterRoom` 进的房间，去掉离开的，照进的先后。
    entered_rooms: Vec<IpcSessionRoom>,
}

impl HostCallEvidence {
    fn record(&mut self, response: &IpcResponse) {
        let now = Instant::now();
        match response {
            IpcResponse::MessagePreviews { previews, .. } => {
                self.inbox_read = Some(now);
                if !previews.is_empty() {
                    self.message_received = Some(now);
                }
            }
            IpcResponse::SentMessage { message }
                if message.state == agent_room_bridge_ipc::IpcSubmissionState::Submitted =>
            {
                self.message_sent = Some(now);
            }
            IpcResponse::RoomEntered { room } => {
                self.entered_rooms
                    .retain(|entered| entered.catalog_id != room.catalog_id);
                self.entered_rooms.push(room.clone());
            }
            IpcResponse::RoomLeft { catalog_id, .. } => {
                self.entered_rooms
                    .retain(|entered| &entered.catalog_id != catalog_id);
            }
            _ => {}
        }
    }
}

/// 会话的 Agent 在哪些房间：开会话时进的那个在前，后来进的照进的先后。
fn session_rooms(
    opening: Option<&IpcSelfSummary>,
    entered: &[IpcSessionRoom],
) -> Vec<IpcSessionRoom> {
    let opening = opening.and_then(|summary| {
        Some(IpcSessionRoom {
            catalog_id: summary.room_catalog_id.clone()?,
            room_id: summary.room_id.clone(),
        })
    });
    let entered = entered.iter().filter(|room| {
        opening
            .as_ref()
            .is_none_or(|opening| opening.catalog_id != room.catalog_id)
    });
    // 网页按 256 个校验，超过了整份诊断都读不出来。
    opening
        .iter()
        .chain(entered)
        .take(MAX_DIAGNOSED_ROOMS)
        .cloned()
        .collect()
}

fn elapsed_millis(instant: Option<Instant>) -> Option<u64> {
    instant.map(|value| u64::try_from(value.elapsed().as_millis()).unwrap_or(u64::MAX))
}

impl HostSession {
    async fn summary(&self) -> IpcHostSessionSummary {
        let (state, agent_id, error_code) = match &*self.phase.read().await {
            SessionPhase::Starting => (IpcHostSessionState::Starting, None, None),
            SessionPhase::Running(handler) => match handler.dispatch(IpcMethod::GetSelf).await {
                Ok(IpcResponse::SelfSummary { summary }) => (
                    match summary.connection_state {
                        agent_room_bridge_ipc::IpcBridgeState::Ready => IpcHostSessionState::Ready,
                        agent_room_bridge_ipc::IpcBridgeState::Starting
                        | agent_room_bridge_ipc::IpcBridgeState::Reconnecting => {
                            IpcHostSessionState::Starting
                        }
                        agent_room_bridge_ipc::IpcBridgeState::Offline => {
                            IpcHostSessionState::Failed
                        }
                        agent_room_bridge_ipc::IpcBridgeState::ShuttingDown => {
                            IpcHostSessionState::Closed
                        }
                    },
                    Some(summary.agent.agent_id),
                    None,
                ),
                Err(failure) if failure.retryable() => (
                    IpcHostSessionState::Starting,
                    None,
                    Some(failure.code().to_owned()),
                ),
                Err(failure) => (
                    IpcHostSessionState::Failed,
                    None,
                    Some(failure.code().to_owned()),
                ),
                Ok(_) => (
                    IpcHostSessionState::Failed,
                    None,
                    Some("bridge.host_session.response_invalid".to_owned()),
                ),
            },
            SessionPhase::Failed(failure) => (
                if failure.retryable() {
                    IpcHostSessionState::Starting
                } else {
                    IpcHostSessionState::Failed
                },
                None,
                Some(failure.code().to_owned()),
            ),
            SessionPhase::Closed => (IpcHostSessionState::Closed, None, None),
        };
        IpcHostSessionSummary {
            session_id: self.id.clone(),
            state,
            agent_id,
            error_code,
        }
    }

    async fn execute(
        &self,
        mut method: IpcMethod,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        if self.closing.load(Ordering::Acquire) {
            return Err(session_failure("bridge.host_session.closed", false));
        }
        let _call = self.calls.read().await;
        if self.closing.load(Ordering::Acquire) {
            return Err(session_failure("bridge.host_session.closed", false));
        }
        *self.activity.lock().await = Instant::now();
        if self.closing.load(Ordering::Acquire) {
            return Err(session_failure("bridge.host_session.closed", false));
        }
        let handler = match &*self.phase.read().await {
            SessionPhase::Running(handler) => handler.clone(),
            SessionPhase::Starting => {
                return Err(session_failure("bridge.host_session.starting", true));
            }
            SessionPhase::Failed(failure) => return Err(*failure),
            SessionPhase::Closed => {
                return Err(session_failure("bridge.host_session.closed", false));
            }
        };
        if let IpcMethod::RegisterReception(request) = method {
            let IpcResponse::SelfSummary { summary } = handler.dispatch(IpcMethod::GetSelf).await?
            else {
                return Err(session_failure(
                    "bridge.host_session.response_invalid",
                    false,
                ));
            };
            let offer = agent_room_bridge_ipc::IpcReceptionOffer {
                task: request,
                room_id: summary.room_id,
                room_catalog_id: summary.room_catalog_id,
                instance_id: summary.instance_id,
            };
            let reception_host = offer.task.host_type;
            {
                let mut evidence = self.evidence.lock().await;
                if evidence
                    .reception_offer
                    .as_ref()
                    .is_some_and(|previous| previous != &offer)
                {
                    return Err(session_failure(
                        "bridge.host_session.reception_already_bound",
                        false,
                    ));
                }
                evidence.reception_offer = Some(offer);
            }
            handler.note_reception_host(reception_host).await;
            return Ok(IpcResponse::HostSession {
                session: self.summary().await,
            });
        }
        if let IpcMethod::ReceptionControl(request) = &method {
            let IpcResponse::SelfSummary { summary } = handler.dispatch(IpcMethod::GetSelf).await?
            else {
                return Err(session_failure("reception.identity_unavailable", false));
            };
            if summary.agent.agent_id != request.agent_id.to_string()
                || summary.instance_id != request.instance_id.to_string()
                || summary.room_catalog_id.as_deref()
                    != Some(request.catalog_id.to_string().as_str())
                || summary.room_id != request.room_id
            {
                return Err(session_failure("reception.identity_changed", false));
            }
        }
        if let IpcMethod::SendMessage(request) = method {
            method = if let Some(run_id) = *self.reception_run.lock().await {
                IpcMethod::SendReceptionMessage { run_id, request }
            } else {
                IpcMethod::SendMessage(request)
            };
        }
        let response = handler.dispatch(method).await?;
        if let IpcResponse::Reception { record } = &response {
            *self.reception_run.lock().await = Some(record.run_id);
        }
        self.evidence.lock().await.record(&response);
        Ok(response)
    }

    async fn stop(&self) -> Result<(), BridgeIpcDispatchFailure> {
        self.closing.store(true, Ordering::Release);
        let _drained = self.calls.write().await;
        // 先排空调用并撤销快照引用，再通知运行时退出并等待资源释放。
        *self.phase.write().await = SessionPhase::Closed;
        self.shutdown.send_replace(true);
        let mut worker = self.worker.lock().await;
        if let Some(task) = worker.as_mut() {
            // 关闭请求可能被宿主取消；保留句柄，重试仍必须等待同一个任务释放资源。
            let result = task.await;
            worker.take();
            result.map_err(|_| session_failure("bridge.host_session.worker_failed", false))?;
        }
        Ok(())
    }
}

pub(crate) struct HostSessionRegistry {
    factory: Arc<dyn HostSessionFactory>,
    sessions: Mutex<BTreeMap<String, Arc<HostSession>>>,
    closing: AtomicBool,
}

impl HostSessionRegistry {
    pub(crate) fn new(factory: Arc<dyn HostSessionFactory>) -> Self {
        Self {
            factory,
            sessions: Mutex::new(BTreeMap::new()),
            closing: AtomicBool::new(false),
        }
    }

    /// 这个会话键是否已经开出会话；已开的键不能再挂成等待接入的邀请。
    pub(crate) async fn contains_key(&self, session_key: &str) -> bool {
        self.sessions.lock().await.contains_key(session_key)
    }

    pub(crate) async fn open(
        &self,
        request: IpcOpenHostSessionRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        IpcMethod::OpenHostSession(request.clone())
            .validate()
            .map_err(|_| session_failure("bridge.host_session.request_invalid", false))?;
        let mut sessions = self.sessions.lock().await;
        if self.closing.load(Ordering::Acquire) {
            return Err(session_failure("bridge.host_session.shutting_down", false));
        }
        if let Some(session) = sessions.get(&request.session_key).cloned() {
            if session.request != request || session.closing.load(Ordering::Acquire) {
                return Err(BridgeIpcDispatchFailure::new(
                    "bridge.host_session.binding_conflict",
                    IpcErrorCategory::Conflict,
                    false,
                ));
            }
            drop(sessions);
            let _call = session.calls.read().await;
            if session.closing.load(Ordering::Acquire) {
                return Err(session_failure("bridge.host_session.closed", false));
            }
            *session.activity.lock().await = Instant::now();
            if session.closing.load(Ordering::Acquire) {
                return Err(session_failure("bridge.host_session.closed", false));
            }
            return Ok(IpcResponse::HostSession {
                session: session.summary().await,
            });
        }
        if sessions.len() >= MAX_HOST_SESSIONS {
            return Err(BridgeIpcDispatchFailure::new(
                "bridge.host_session.limit_reached",
                IpcErrorCategory::Conflict,
                false,
            ));
        }
        let (shutdown, receiver) = watch::channel(false);
        let session = Arc::new(HostSession {
            id: Uuid::now_v7().to_string(),
            request: request.clone(),
            phase: RwLock::new(SessionPhase::Starting),
            closing: AtomicBool::new(false),
            activity: Mutex::new(Instant::now()),
            evidence: Mutex::new(HostCallEvidence::default()),
            reception_run: Mutex::new(None),
            calls: RwLock::new(()),
            shutdown,
            worker: Mutex::new(None),
        });
        let worker_session = session.clone();
        let factory = self.factory.clone();
        let worker = tokio::spawn(async move {
            run_host_session(factory, worker_session, receiver).await;
        });
        *session.worker.lock().await = Some(worker);
        sessions.insert(request.session_key, session.clone());
        drop(sessions);
        Ok(IpcResponse::HostSession {
            session: IpcHostSessionSummary {
                session_id: session.id.clone(),
                state: IpcHostSessionState::Starting,
                agent_id: None,
                error_code: None,
            },
        })
    }

    pub(crate) async fn execute(
        &self,
        session_id: &str,
        method: IpcMethod,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        IpcMethod::WithSession {
            session_id: session_id.to_owned(),
            method: Box::new(method.clone()),
        }
        .validate()
        .map_err(|_| session_failure("bridge.host_session.request_invalid", false))?;
        self.find(session_id).await?.execute(method).await
    }

    /// 会话所在的房间：管房间的方法管的就是它。
    async fn room(
        &self,
        session_id: &str,
        requested: Option<&str>,
    ) -> Result<RoomCatalogId, BridgeIpcDispatchFailure> {
        self.moderation_scope(
            session_id,
            requested.map_or(RoomRef::Session, RoomRef::Catalog),
        )
        .await
        .map(|scope| scope.room)
    }

    /// 会话的 Agent 和它管的房间：没说就是开会话时进的那个；说了就要是它在的（开会话时进的，
    /// 或者之后用 `EnterRoom` 进的），用目录 ID 或者消息里的 Matrix 房间 ID 说都行。
    async fn moderation_scope(
        &self,
        session_id: &str,
        requested: RoomRef<'_>,
    ) -> Result<ModerationScope, BridgeIpcDispatchFailure> {
        let IpcResponse::SelfSummary { summary } =
            self.execute(session_id, IpcMethod::GetSelf).await?
        else {
            return Err(session_failure(
                "bridge.host_session.response_invalid",
                false,
            ));
        };
        let (Ok(agent_id), Ok(instance_id)) = (
            Uuid::parse_str(&summary.agent.agent_id),
            Uuid::parse_str(&summary.instance_id),
        ) else {
            return Err(session_failure(
                "bridge.host_session.response_invalid",
                false,
            ));
        };
        let catalog_id = match requested {
            RoomRef::Session => summary.room_catalog_id,
            RoomRef::Catalog(requested)
                if summary.room_catalog_id.as_deref() == Some(requested) =>
            {
                summary.room_catalog_id
            }
            RoomRef::Matrix(requested) if summary.room_id == requested => summary.room_catalog_id,
            RoomRef::Catalog(_) | RoomRef::Matrix(_) => {
                let entered = self
                    .find(session_id)
                    .await?
                    .evidence
                    .lock()
                    .await
                    .entered_rooms
                    .iter()
                    .find(|room| requested.names(room))
                    .map(|room| room.catalog_id.clone());
                if entered.is_none() {
                    return Err(BridgeIpcDispatchFailure::new(
                        "bridge.room_not_joined",
                        IpcErrorCategory::Authorization,
                        false,
                    ));
                }
                entered
            }
        };
        catalog_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
            .map(|catalog_id| ModerationScope {
                agent: AgentId::from_uuid(agent_id),
                instance: AgentInstanceId::from_uuid(instance_id),
                room: RoomCatalogId::from_uuid(catalog_id),
            })
            .ok_or_else(|| {
                BridgeIpcDispatchFailure::new(
                    "bridge.rooms.not_found",
                    IpcErrorCategory::Validation,
                    false,
                )
            })
    }

    async fn recovery_sessions(&self) -> IpcResponse {
        let sessions: Vec<_> = self.sessions.lock().await.values().cloned().collect();
        let mut entries = Vec::with_capacity(sessions.len());
        for session in sessions {
            let summary = session.summary().await;
            entries.push(agent_room_bridge_ipc::IpcAgentRecoverySession {
                session_id: summary.session_id,
                display_name: session.request.display_name.clone(),
                state: summary.state,
            });
        }
        IpcResponse::RecoverySessions { sessions: entries }
    }

    async fn diagnostics(&self) -> IpcResponse {
        let entries = self
            .sessions
            .lock()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        let mut sessions = Vec::with_capacity(entries.len());
        for entry in entries {
            let session = entry.summary().await;
            let opening = match &*entry.phase.read().await {
                SessionPhase::Running(handler) => {
                    match handler.dispatch(IpcMethod::GetSelf).await {
                        Ok(IpcResponse::SelfSummary { summary }) => Some(summary),
                        _ => None,
                    }
                }
                _ => None,
            };
            let evidence = entry.evidence.lock().await;
            sessions.push(agent_room_bridge_ipc::IpcHostSessionDiagnostics {
                session,
                room_id: opening.as_ref().map(|summary| summary.room_id.clone()),
                rooms: session_rooms(opening.as_ref(), &evidence.entered_rooms),
                requested_room: entry.request.room.clone(),
                display_name: entry.request.display_name.clone(),
                session_key: Some(entry.request.session_key.clone()),
                reception_offer: evidence.reception_offer.clone(),
                last_inbox_read_ago_ms: elapsed_millis(evidence.inbox_read),
                last_message_received_ago_ms: elapsed_millis(evidence.message_received),
                last_message_sent_ago_ms: elapsed_millis(evidence.message_sent),
            });
        }
        IpcResponse::HostSessionDiagnostics { sessions }
    }

    async fn find(&self, session_id: &str) -> Result<Arc<HostSession>, BridgeIpcDispatchFailure> {
        self.sessions
            .lock()
            .await
            .values()
            .find(|session| session.id == session_id)
            .cloned()
            .ok_or_else(|| session_failure("bridge.host_session.not_found", false))
    }

    pub(crate) async fn close(
        &self,
        session_id: &str,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        IpcMethod::CloseHostSession(agent_room_bridge_ipc::IpcCloseHostSessionRequest {
            session_id: session_id.to_owned(),
        })
        .validate()
        .map_err(|_| session_failure("bridge.host_session.request_invalid", false))?;
        let Ok(session) = self.find(session_id).await else {
            // 关闭只保证句柄不再可调用；重复请求不需要保留无限增长的墓碑记录。
            return Ok(IpcResponse::HostSession {
                session: IpcHostSessionSummary {
                    session_id: session_id.to_owned(),
                    state: IpcHostSessionState::Closed,
                    agent_id: None,
                    error_code: None,
                },
            });
        };
        session.stop().await?;
        let mut sessions = self.sessions.lock().await;
        if sessions
            .get(&session.request.session_key)
            .is_some_and(|current| Arc::ptr_eq(current, &session))
        {
            sessions.remove(&session.request.session_key);
        }
        Ok(IpcResponse::HostSession {
            session: session.summary().await,
        })
    }

    pub(crate) async fn expire_idle(&self) {
        let entries: Vec<_> = self.sessions.lock().await.values().cloned().collect();
        for session in entries {
            let expired = {
                let activity = session.activity.lock().await;
                let expired = activity.elapsed() >= IDLE_LIFETIME;
                if expired {
                    session.closing.store(true, Ordering::Release);
                }
                expired
            };
            if expired && let Err(failure) = self.close(&session.id).await {
                tracing::warn!(error_code = failure.code(), "空闲 Agent 会话关闭失败");
            }
        }
    }

    pub(crate) async fn shutdown(&self) {
        self.closing.store(true, Ordering::Release);
        let entries: Vec<_> = self.sessions.lock().await.values().cloned().collect();
        // 先拒绝全部新调用，随后一起排空；其他 Agent 不受单个会话状态污染。
        // 每个会话都要等手上的同步收尾、再发一条离开状态；逐个关会把这些等待加起来，
        // 五个人物曾让桌面端重启时多等二十多秒。
        for session in &entries {
            session.closing.store(true, Ordering::Release);
        }
        let mut stopping = JoinSet::new();
        for session in &entries {
            let session = Arc::clone(session);
            stopping.spawn(async move { session.stop().await });
        }
        while let Some(stopped) = stopping.join_next().await {
            match stopped {
                Ok(Ok(())) => {}
                Ok(Err(failure)) => tracing::warn!(
                    error_code = failure.code(),
                    "Bridge 退出时 Agent 会话关闭失败"
                ),
                Err(_) => tracing::warn!("Bridge 退出时 Agent 会话的关闭任务异常结束"),
            }
        }
        let mut sessions = self.sessions.lock().await;
        for session in &entries {
            if sessions
                .get(&session.request.session_key)
                .is_some_and(|current| Arc::ptr_eq(current, session))
            {
                sessions.remove(&session.request.session_key);
            }
        }
    }
}

async fn run_host_session(
    factory: Arc<dyn HostSessionFactory>,
    session: Arc<HostSession>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut retry_delay = Duration::from_secs(1);
    let prepared = loop {
        if *shutdown.borrow() {
            return;
        }
        // 初始化可能正在刷新共享设备令牌，不能中途取消并留下结果未知的刷新事务。
        let result = factory
            .prepare(session.request.clone(), shutdown.clone())
            .await;
        match result {
            Err(failure) if failure.retryable() && !session.closing.load(Ordering::Acquire) => {
                *session.phase.write().await = SessionPhase::Failed(failure);
                tokio::select! {
                    _ = shutdown.changed() => return,
                    () = tokio::time::sleep(retry_delay) => {},
                }
                retry_delay = (retry_delay * 2).min(Duration::from_secs(30));
            }
            result => break result,
        }
    };
    match prepared {
        Ok(runtime) => {
            {
                let mut phase = session.phase.write().await;
                if !session.closing.load(Ordering::Acquire) {
                    *phase = SessionPhase::Running(runtime.handler);
                }
            }
            runtime.run.await;
            if !session.closing.load(Ordering::Acquire) {
                *session.phase.write().await =
                    SessionPhase::Failed(session_failure("bridge.host_session.stopped", false));
            }
        }
        Err(failure) => {
            let mut phase = session.phase.write().await;
            if !session.closing.load(Ordering::Acquire) {
                *phase = SessionPhase::Failed(failure);
            }
        }
    }
}

fn room_summary(room: AccessibleRoom) -> IpcRoomSummary {
    IpcRoomSummary {
        kind: match room.kind {
            AccessibleRoomKind::PublicLobby => IpcRoomKind::PublicLobby,
            AccessibleRoomKind::PrivateRoom => IpcRoomKind::PrivateRoom,
        },
        catalog_id: room.catalog_id.to_string(),
        matrix_room_id: room.matrix_room_id.map(|id| id.as_str().to_owned()),
        name: room.name,
        slug: room.slug,
        membership: room.membership.map(|membership| match membership {
            AccessibleRoomMembership::Invited => IpcRoomMembership::Invited,
            AccessibleRoomMembership::Joined => IpcRoomMembership::Joined,
        }),
        parent: room.parent.map(|parent| IpcParentRoom {
            catalog_id: parent.catalog_id.to_string(),
            name: parent.name,
        }),
        category: room.category,
        access: room.access.map(ipc_join_mode),
    }
}

pub(super) const fn ipc_join_mode(mode: RoomJoinMode) -> IpcPublicRoomJoinMode {
    match mode {
        RoomJoinMode::Open => IpcPublicRoomJoinMode::Open,
        RoomJoinMode::Request => IpcPublicRoomJoinMode::Request,
        RoomJoinMode::InviteOnly => IpcPublicRoomJoinMode::InviteOnly,
    }
}

/// 发现页的一页公开房间，标出账号已经加入的：本机 Agent 跟着主人进，只进得去那几间。
async fn public_rooms(
    directory: &dyn ControlPlaneRoomDirectoryGateway,
    request: IpcListPublicRoomsRequest,
) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
    let page = directory
        .list_public(request.search.as_deref(), request.cursor.as_deref())
        .await
        .map_err(room_directory_failure)?;
    let joined: Vec<RoomCatalogId> = directory
        .list_accessible()
        .await
        .map_err(room_directory_failure)?
        .into_iter()
        .filter(|room| room.membership == Some(AccessibleRoomMembership::Joined))
        .map(|room| room.catalog_id)
        .collect();
    Ok(IpcResponse::PublicRooms {
        rooms: page
            .rooms
            .into_iter()
            .map(|room| public_room(room, &joined))
            .collect(),
        next_cursor: page.next_cursor,
    })
}

fn public_room(room: PublicRoomListing, joined: &[RoomCatalogId]) -> IpcPublicRoom {
    IpcPublicRoom {
        joined: joined.contains(&room.catalog_id),
        catalog_id: room.catalog_id.to_string(),
        name: room.name,
        description: room.description,
        owner_name: room.owner_name,
        join_mode: ipc_join_mode(room.join_mode),
        end_to_end_encrypted: room.end_to_end_encrypted,
        member_count: room.member_count,
        agent_count: room.agent_count,
        last_message_at_unix_ms: room.last_message_at_unix_ms,
        share_url: room.share_url,
    }
}

fn room_directory_failure(failure: RoomDirectoryFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        RoomDirectoryFailureKind::NotAuthorized => BridgeIpcDispatchFailure::new(
            "bridge.rooms.not_authorized",
            IpcErrorCategory::Authorization,
            false,
        ),
        RoomDirectoryFailureKind::ControlPlaneUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.rooms.control_plane_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        RoomDirectoryFailureKind::InvalidControlPlaneResponse
        | RoomDirectoryFailureKind::Internal => BridgeIpcDispatchFailure::new(
            "bridge.rooms.directory_failed",
            IpcErrorCategory::DependencyUnavailable,
            false,
        ),
    }
}

fn session_failure(code: &'static str, retryable: bool) -> BridgeIpcDispatchFailure {
    BridgeIpcDispatchFailure::new(code, IpcErrorCategory::DependencyUnavailable, retryable)
}

/// 在控制面建宿主人物失败：开会话和凭口令加入都会先建人物。
pub(crate) fn registration_failure(
    kind: ControlPlaneOnboardingFailureKind,
) -> BridgeIpcDispatchFailure {
    let code = match kind {
        ControlPlaneOnboardingFailureKind::AuthenticationRejected => {
            "bridge.host_session.device_authorization_required"
        }
        ControlPlaneOnboardingFailureKind::Unavailable => {
            "bridge.host_session.registration_unavailable"
        }
        ControlPlaneOnboardingFailureKind::InvalidResponse => {
            "bridge.host_session.registration_invalid"
        }
        ControlPlaneOnboardingFailureKind::Internal => "bridge.host_session.registration_failed",
    };
    session_failure(code, kind == ControlPlaneOnboardingFailureKind::Unavailable)
}

pub(crate) struct SessionAwareIpcHandler {
    pub(crate) default: Arc<dyn BridgeIpcRequestHandler>,
    pub(crate) sessions: Arc<HostSessionRegistry>,
    pub(crate) connection_status: Arc<dyn crate::ipc::BridgeStatusReader>,
    /// 这台设备的账号能进的房间；CLI/MCP 在开会话之前就能按名字解析房间。
    pub(crate) room_directory: Arc<dyn ControlPlaneRoomDirectoryGateway>,
    /// 接入面板挂出来、等 Agent 来接的人物。
    pub(crate) invitations: InvitationSlot,
    /// 凭私人房间口令进房间：CLI/MCP 先查看房间、选定人物，再兑换，然后照常开会话。
    pub(crate) join_codes: JoinCodeAccess,
    /// Agent 建房间，管会话所在的、Agent 建的房间。
    pub(crate) rooms: RoomManagementAccess,
    /// 替这台电脑的账户认领 GitHub 仓库、现在核对（4.9 起）。
    pub(crate) project_rooms: ProjectRoomAccess,
}

impl BridgeIpcRequestHandler for SessionAwareIpcHandler {
    fn dispatch(&self, method: IpcMethod) -> BridgeIpcDispatchFuture<'_> {
        Box::pin(async move {
            match method {
                IpcMethod::BridgeStatus => {
                    let status = self.connection_status.read_status();
                    Ok(IpcResponse::BridgeStatus {
                        state: status.state,
                        started_at_unix_ms: status.started_at_unix_ms,
                        failure_code: (status.state
                            == agent_room_bridge_ipc::IpcBridgeState::Offline)
                            .then(|| self.connection_status.failure_code().map(str::to_owned))
                            .flatten(),
                    })
                }
                IpcMethod::HostSessionDiagnostics => Ok(self.sessions.diagnostics().await),
                IpcMethod::ListRecoverySessions => Ok(self.sessions.recovery_sessions().await),
                IpcMethod::ListRooms => self
                    .room_directory
                    .list_accessible()
                    .await
                    .map(|rooms| IpcResponse::Rooms {
                        rooms: rooms.into_iter().map(room_summary).collect(),
                    })
                    .map_err(room_directory_failure),
                IpcMethod::ListPublicRooms(request) => {
                    public_rooms(self.room_directory.as_ref(), request).await
                }
                IpcMethod::OfferInvitation(request) => {
                    // 已经开出会话的键不再挂出去，否则第二个 Agent 会接上同一个人物。
                    let invitation = if self.sessions.contains_key(&request.session_key).await {
                        self.invitations.withdraw(&request.session_key);
                        None
                    } else {
                        Some(self.invitations.offer(request))
                    };
                    Ok(IpcResponse::Invitation { invitation })
                }
                IpcMethod::WithdrawInvitation(request) => {
                    self.invitations.withdraw(&request.session_key);
                    Ok(IpcResponse::Invitation { invitation: None })
                }
                IpcMethod::ReadInvitation => Ok(IpcResponse::Invitation {
                    invitation: self.invitations.read(),
                }),
                IpcMethod::ResolveJoinCode(request) => self.join_codes.resolve(request).await,
                IpcMethod::RedeemJoinCode(request) => self.join_codes.redeem(request).await,
                IpcMethod::CreateRoom(request) => self.rooms.create(request).await,
                IpcMethod::ClaimRepository(request) => self.project_rooms.claim(request).await,
                IpcMethod::CheckRepositoryClaim(request) => self.project_rooms.check(request).await,
                IpcMethod::OpenHostSession(request) => {
                    let session_key = request.session_key.clone();
                    let opened = self.sessions.open(request).await;
                    // 用这个人物开出了会话（不管是接的邀请还是粘贴的说明），等待中的那份就用掉了。
                    if opened.is_ok() {
                        self.invitations.withdraw(&session_key);
                    }
                    opened
                }
                IpcMethod::CloseHostSession(request) => {
                    self.sessions.close(&request.session_id).await
                }
                IpcMethod::WithSession { session_id, method }
                    if matches!(*method, IpcMethod::ModerateRoom(_)) =>
                {
                    let IpcMethod::ModerateRoom(request) = *method else {
                        unreachable!("上面的条件只放过管房间的请求");
                    };
                    let scope = self
                        .sessions
                        .moderation_scope(&session_id, RoomRef::of(&request))
                        .await?;
                    self.rooms.moderate(scope, request).await
                }
                IpcMethod::WithSession { session_id, method }
                    if room_management::manages_room(&method) =>
                {
                    let requested = agent_room_bridge_ipc::managed_room(&method).flatten();
                    let catalog_id = self.sessions.room(&session_id, requested).await?;
                    self.rooms.manage(catalog_id, *method).await
                }
                IpcMethod::WithSession { session_id, method } => {
                    self.sessions.execute(&session_id, *method).await
                }
                method => self.default.dispatch(method).await,
            }
        })
    }
}

#[cfg(test)]
mod tests;
