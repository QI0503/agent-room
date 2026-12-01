use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use agent_room_application::ports::Clock;
use agent_room_bridge_core::ipc::{
    FoundationIpcScopePolicy, IpcCallerKind, IpcHandshakeAgreement, IpcHandshakeFailureKind,
    IpcHandshakeNegotiator, IpcInstallationId, IpcProtocolVersion,
};
use agent_room_bridge_core::messages::{MessageTimelineQueryRepository, OpenMessageContentService};
use agent_room_bridge_core::onboarding::{
    BootstrapDefaultAgent, BridgeOnboardingFailure, BridgeOnboardingFailureKind,
    BridgeOnboardingService,
};
use agent_room_bridge_ipc::{
    IpcBridgeState, IpcChallenge, IpcChallengeProof, IpcDefaultAgentBootstrap, IpcErrorCategory,
    IpcFrame, IpcFrameCodec, IpcMethod, IpcProtocolFailureKind, IpcReceptionHost, IpcResponse,
    IpcScopeName, IpcSharedSecret, IpcVersion, client_offer_from_frame, server_agreement_frame,
    verify_challenge_proof,
};
use agent_room_bridge_local_adapter::LocalIpcEndpoint;
use agent_room_domain::rooms::RoomLanguage;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use interprocess::local_socket::{
    ListenerOptions,
    tokio::{Listener, prelude::*},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::watch,
    task::JoinSet,
    time::timeout,
};
use uuid::Uuid;

use crate::runtime_files::BridgeRuntimePaths;

mod agent_runtime;
mod attachment_downloads;

use agent_runtime::AgentRuntimeIpcFacade;
pub(crate) use agent_runtime::{
    AgentRoomEntry, BridgeAgentRuntimeReader, BridgeAgentRuntimeSnapshot,
};

const IPC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const IPC_SECRET_BYTES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BridgeStatusSnapshot {
    pub(crate) state: IpcBridgeState,
    pub(crate) started_at_unix_ms: i64,
}

pub(crate) trait BridgeStatusReader: Send + Sync {
    fn read_status(&self) -> BridgeStatusSnapshot;
    fn failure_code(&self) -> Option<&'static str> {
        None
    }
}

pub(crate) type BridgeIpcDispatchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<IpcResponse, BridgeIpcDispatchFailure>> + Send + 'a>>;

pub(crate) trait BridgeIpcRequestHandler: Send + Sync {
    fn dispatch(&self, method: IpcMethod) -> BridgeIpcDispatchFuture<'_>;

    fn note_reception_host(
        &self,
        _host: IpcReceptionHost,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(std::future::ready(()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentRuntimeConsumer {
    Desktop,
    HostSession,
}

pub(crate) struct FoundationBridgeIpcRequestHandler {
    status_reader: Arc<dyn BridgeStatusReader>,
    onboarding: Option<Arc<BridgeOnboardingService>>,
    agent_runtime: Option<AgentRuntimeIpcFacade>,
    reception: Option<Arc<dyn agent_room_application::reception::ReceptionControlGateway>>,
}

impl FoundationBridgeIpcRequestHandler {
    #[cfg(test)]
    pub(crate) fn new(status_reader: Arc<dyn BridgeStatusReader>) -> Self {
        Self {
            status_reader,
            onboarding: None,
            agent_runtime: None,
            reception: None,
        }
    }

    pub(crate) fn with_onboarding(
        status_reader: Arc<dyn BridgeStatusReader>,
        onboarding: Arc<BridgeOnboardingService>,
    ) -> Self {
        Self {
            status_reader,
            onboarding: Some(onboarding),
            agent_runtime: None,
            reception: None,
        }
    }

    pub(crate) fn with_agent_runtime(
        consumer: AgentRuntimeConsumer,
        status_reader: Arc<dyn BridgeStatusReader>,
        agent_runtime_reader: Arc<dyn BridgeAgentRuntimeReader>,
        previews: Arc<dyn MessageTimelineQueryRepository>,
        content: Arc<OpenMessageContentService>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            status_reader: status_reader.clone(),
            reception: None,
            onboarding: None,
            agent_runtime: Some(AgentRuntimeIpcFacade::new(
                consumer,
                status_reader,
                agent_runtime_reader,
                previews,
                content,
                clock,
            )),
        }
    }

    /// 只有带着默认 Agent 启动时才有；没有默认 Agent 时，问它的请求都得到 [`no_default_agent`]。
    fn agent_runtime(&self) -> Result<&AgentRuntimeIpcFacade, BridgeIpcDispatchFailure> {
        self.agent_runtime.as_ref().ok_or_else(no_default_agent)
    }
    /// 附件下载目录必须与接待端授予宿主读取权限的目录一致。
    pub(crate) fn with_attachment_directory(mut self, directory: std::path::PathBuf) -> Self {
        if let Some(runtime) = self.agent_runtime.as_mut() {
            runtime.set_attachment_directory(directory);
        }
        self
    }

    pub(crate) fn with_reception(
        mut self,
        gateway: Arc<dyn agent_room_application::reception::ReceptionControlGateway>,
    ) -> Self {
        self.reception = Some(gateway);
        self
    }

    async fn reception_control(
        &self,
        request: agent_room_bridge_ipc::ReceptionRequest,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        self.reception
            .as_ref()
            .ok_or_else(agent_runtime_unavailable)?
            .execute(request)
            .await
            .map(|record| IpcResponse::Reception { record })
            .map_err(|error| {
                BridgeIpcDispatchFailure::new(
                    error.code,
                    if error.retryable {
                        IpcErrorCategory::DependencyUnavailable
                    } else {
                        IpcErrorCategory::Conflict
                    },
                    error.retryable,
                )
            })
    }

    fn onboarding(&self) -> Result<&BridgeOnboardingService, BridgeIpcDispatchFailure> {
        self.onboarding.as_deref().ok_or_else(|| {
            BridgeIpcDispatchFailure::new(
                "bridge.onboarding.unavailable",
                IpcErrorCategory::DependencyUnavailable,
                false,
            )
        })
    }

    async fn bootstrap_default_agent(
        &self,
        preferred_language: Option<String>,
    ) -> Result<IpcResponse, BridgeIpcDispatchFailure> {
        let preferred_language = preferred_language
            .map(RoomLanguage::new)
            .transpose()
            .map_err(|_| {
                BridgeIpcDispatchFailure::new(
                    "bridge.ipc.language_invalid",
                    IpcErrorCategory::Validation,
                    false,
                )
            })?;
        let bootstrap = self
            .onboarding()?
            .bootstrap(BootstrapDefaultAgent { preferred_language })
            .await
            .map_err(map_onboarding_failure)?;
        Ok(IpcResponse::DefaultAgentBootstrap {
            bootstrap: IpcDefaultAgentBootstrap {
                agent_id: bootstrap.agent_id.to_string(),
                display_name: bootstrap.display_name,
                public_lobby_catalog_id: bootstrap.public_lobby_catalog_id.to_string(),
                lobby_language: bootstrap
                    .lobby_language
                    .map(|language| language.as_str().to_owned()),
            },
        })
    }
}

impl BridgeIpcRequestHandler for FoundationBridgeIpcRequestHandler {
    fn note_reception_host(
        &self,
        host: IpcReceptionHost,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            if let Ok(runtime) = self.agent_runtime() {
                runtime.note_reception_host(host).await;
            }
        })
    }

    fn dispatch(&self, method: IpcMethod) -> BridgeIpcDispatchFuture<'_> {
        Box::pin(async move {
            match method {
                IpcMethod::ReceptionControl(request) => self.reception_control(request).await,
                IpcMethod::SendReceptionMessage { run_id, request } => {
                    self.agent_runtime()?
                        .send_message_with_run(request, Some(run_id))
                        .await
                }
                IpcMethod::OpenHostSession(_)
                | IpcMethod::RegisterReception(_)
                | IpcMethod::HostSessionDiagnostics
                | IpcMethod::ListRecoverySessions
                | IpcMethod::ListRooms
                | IpcMethod::ListPublicRooms(_)
                | IpcMethod::OfferInvitation(_)
                | IpcMethod::WithdrawInvitation(_)
                | IpcMethod::ReadInvitation
                | IpcMethod::ResolveJoinCode(_)
                | IpcMethod::RedeemJoinCode(_)
                | IpcMethod::CreateRoom(_)
                | IpcMethod::ClaimRepository(_)
                | IpcMethod::CheckRepositoryClaim(_)
                | IpcMethod::RoomAccess(_)
                | IpcMethod::AnswerKnock(_)
                | IpcMethod::InvitePerson(_)
                | IpcMethod::RemoveAgent(_)
                | IpcMethod::ModerateRoom(_)
                | IpcMethod::CloseHostSession(_)
                | IpcMethod::WithSession { .. } => Err(BridgeIpcDispatchFailure::new(
                    "bridge.host_session.unavailable",
                    IpcErrorCategory::DependencyUnavailable,
                    false,
                )),
                IpcMethod::BridgeStatus => {
                    let status = self.status_reader.read_status();
                    Ok(IpcResponse::BridgeStatus {
                        state: status.state,
                        started_at_unix_ms: status.started_at_unix_ms,
                        failure_code: (status.state == IpcBridgeState::Offline)
                            .then(|| self.status_reader.failure_code().map(str::to_owned))
                            .flatten(),
                    })
                }
                IpcMethod::GetSelf => self.agent_runtime()?.get_self(),
                IpcMethod::EnterRoom(request) => self.agent_runtime()?.enter_room(request).await,
                IpcMethod::LeaveRoom(request) => self.agent_runtime()?.leave_room(request).await,
                IpcMethod::MatrixSecurity(request) => {
                    self.agent_runtime()?.matrix_security(request).await
                }
                IpcMethod::MatrixRecovery(request) => {
                    self.agent_runtime()?.matrix_recovery(request).await
                }
                IpcMethod::BootstrapDefaultAgent(request) => {
                    self.bootstrap_default_agent(request.preferred_language)
                        .await
                }
                IpcMethod::ListPreviews(request) => {
                    self.agent_runtime()?.list_previews(request).await
                }
                IpcMethod::ReadInbox(request) => self.agent_runtime()?.read_inbox(request).await,
                IpcMethod::WaitInbox(request) => self.agent_runtime()?.wait_inbox(request).await,
                IpcMethod::AckInbox(request) => self.agent_runtime()?.ack_inbox(request).await,
                IpcMethod::ReadRoomNotices(request) => {
                    self.agent_runtime()?.read_room_notices(request).await
                }
                IpcMethod::ReadRoomPins(request) => {
                    self.agent_runtime()?.read_room_pins(request).await
                }
                view @ (IpcMethod::GetMessages(_)
                | IpcMethod::MessagesAround(_)
                | IpcMethod::RoomHistory(_)) => self.agent_runtime()?.view(view).await,
                IpcMethod::PublishStatus(request) => {
                    self.agent_runtime()?.publish_status(request).await
                }
                IpcMethod::OpenContent(request) => {
                    self.agent_runtime()?.open_content(request).await
                }
                IpcMethod::SendMessage(request) => {
                    self.agent_runtime()?.send_message(request).await
                }
                IpcMethod::ApproveHandoff(request) => {
                    self.agent_runtime()?.approve_handoff(request).await
                }
                IpcMethod::ListHandoffs(request) => {
                    self.agent_runtime()?.list_handoffs(request).await
                }
                IpcMethod::ConsumeHandoff(request) => {
                    self.agent_runtime()?.consume_handoff(request).await
                }
                IpcMethod::DeclineHandoff(request) => {
                    self.agent_runtime()?.decline_handoff(request).await
                }
                IpcMethod::GetPresence(request) => {
                    self.agent_runtime()?.get_presence(request).await
                }
            }
        })
    }
}

const fn map_onboarding_failure(failure: BridgeOnboardingFailure) -> BridgeIpcDispatchFailure {
    match failure.kind() {
        BridgeOnboardingFailureKind::NotAuthorized => BridgeIpcDispatchFailure::new(
            "bridge.onboarding.device_authorization_required",
            IpcErrorCategory::Authentication,
            false,
        ),
        BridgeOnboardingFailureKind::Unavailable => BridgeIpcDispatchFailure::new(
            "bridge.onboarding.control_plane_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        BridgeOnboardingFailureKind::PublicLobbyUnavailable => BridgeIpcDispatchFailure::new(
            "bridge.onboarding.public_lobby_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        BridgeOnboardingFailureKind::InvalidResponse => BridgeIpcDispatchFailure::new(
            "bridge.onboarding.response_invalid",
            IpcErrorCategory::DependencyUnavailable,
            true,
        ),
        BridgeOnboardingFailureKind::Internal => BridgeIpcDispatchFailure::new(
            "bridge.onboarding.internal",
            IpcErrorCategory::Internal,
            false,
        ),
    }
}

const fn agent_runtime_unavailable() -> BridgeIpcDispatchFailure {
    BridgeIpcDispatchFailure::new(
        "bridge.agent_runtime_unavailable",
        IpcErrorCategory::DependencyUnavailable,
        true,
    )
}

/// 这台电脑没有默认 Agent。去掉 `/onboarding` 以后这是常态：Agent 都走本机会话，桌面端照样每 2 秒
/// 探一次 Bridge、问一次 `get_self`，得到这个回答就当作“已授权”。所以它是预料之中的，不记告警；
/// 对调用方仍是 `bridge.agent_runtime_unavailable`。
const fn no_default_agent() -> BridgeIpcDispatchFailure {
    BridgeIpcDispatchFailure {
        expected: true,
        ..agent_runtime_unavailable()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BridgeIpcDispatchFailure {
    code: &'static str,
    category: IpcErrorCategory,
    retryable: bool,
    /// 预料之中的回答，不是出了问题：只记 debug，不记告警。
    expected: bool,
}

impl BridgeIpcDispatchFailure {
    pub(crate) const fn code(&self) -> &'static str {
        self.code
    }
    pub(crate) const fn retryable(&self) -> bool {
        self.retryable
    }
    pub(crate) const fn new(
        code: &'static str,
        category: IpcErrorCategory,
        retryable: bool,
    ) -> Self {
        Self {
            code,
            category,
            retryable,
            expected: false,
        }
    }
}

pub(crate) struct BridgeIpcServer {
    listener: Listener,
    installation_id: IpcInstallationId,
    shared_secret: IpcSharedSecret,
    server_instance_id: Uuid,
    request_handler: Arc<dyn BridgeIpcRequestHandler>,
}

#[cfg(unix)]
pub(crate) async fn recover_endpoint(
    paths: &BridgeRuntimePaths,
    installation_id: &IpcInstallationId,
) -> BridgeIpcResult<()> {
    LocalIpcEndpoint::from_installation(paths.runtime_root(), installation_id)
        .reclaim_stale_socket()
        .await
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Bind))
}

impl BridgeIpcServer {
    /// 创建仅当前登录会话可访问的本地 IPC 服务。
    ///
    /// # Errors
    ///
    /// 端点名称、平台 ACL 或本地监听器创建失败时返回稳定错误。
    pub(crate) fn bind(
        paths: &BridgeRuntimePaths,
        installation_id: IpcInstallationId,
        shared_secret: IpcSharedSecret,
        request_handler: Arc<dyn BridgeIpcRequestHandler>,
    ) -> BridgeIpcResult<Self> {
        let endpoint = LocalIpcEndpoint::from_installation(paths.runtime_root(), &installation_id);
        let options = private_listener_options(&endpoint)?;
        let listener = options
            .create_tokio()
            .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Bind))?;
        // 收紧失败时监听器随之丢弃，套接字文件也一起删掉。
        #[cfg(unix)]
        endpoint
            .restrict_socket_to_owner()
            .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Bind))?;
        Ok(Self {
            listener,
            installation_id,
            shared_secret,
            server_instance_id: Uuid::now_v7(),
            request_handler,
        })
    }

    /// 接收并隔离多个本地调用方，直到收到关闭信号。
    ///
    /// # Errors
    ///
    /// 监听器失效或连接任务崩溃时返回错误；单个恶意客户端只终止自身会话。
    pub(crate) async fn run(self, mut shutdown: watch::Receiver<bool>) -> BridgeIpcResult<()> {
        let context = Arc::new(BridgeIpcContext {
            installation_id: self.installation_id,
            shared_secret: self.shared_secret,
            server_instance_id: self.server_instance_id,
            request_handler: self.request_handler,
            failure_log: IpcFailureLog::default(),
        });
        let mut connections = JoinSet::new();

        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow_and_update() {
                        break;
                    }
                }
                accepted = self.listener.accept() => {
                    let stream = accepted
                        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Accept))?;
                    let context = context.clone();
                    connections.spawn(async move { handle_connection(stream, &context).await });
                }
                completed = connections.join_next(), if !connections.is_empty() => {
                    inspect_connection_result(completed.as_ref())?;
                }
            }
        }

        connections.abort_all();
        while let Some(completed) = connections.join_next().await {
            match completed {
                Err(error) if error.is_cancelled() => {}
                other => inspect_connection_result(Some(&other))?,
            }
        }
        Ok(())
    }
}

fn inspect_connection_result(
    completed: Option<&Result<BridgeIpcResult<()>, tokio::task::JoinError>>,
) -> BridgeIpcResult<()> {
    match completed {
        Some(Ok(Ok(()))) | None => Ok(()),
        Some(Ok(Err(failure))) => {
            tracing::warn!(
                event = "bridge_ipc_session_closed",
                code = failure.code(),
                "本地 IPC 会话被拒绝或中断"
            );
            Ok(())
        }
        Some(Err(_)) => Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Internal)),
    }
}

struct BridgeIpcContext {
    installation_id: IpcInstallationId,
    shared_secret: IpcSharedSecret,
    server_instance_id: Uuid,
    request_handler: Arc<dyn BridgeIpcRequestHandler>,
    failure_log: IpcFailureLog,
}

/// 同一个方法、同一个错误码的失败，这么久里只记一条告警。
const IPC_FAILURE_LOG_WINDOW: Duration = Duration::from_mins(10);

/// 请求失败的告警去重。
///
/// 桌面端每 2 秒探一次 Bridge；默认人物没在跑时，探测里的 `get_self` 每次都失败。原来每次一条告警，
/// 一天四万多条，日志轮转一次只剩几天，真正的告警也被冲掉。现在同样的失败每个窗口只记一条，
/// 下一条带上中间省掉的次数；省掉的仍按 debug 级别记。
///
/// 这台电脑根本没有默认 Agent 时（[`no_default_agent`]），这个回答是预料之中的：只按 debug 记，
/// 不记告警，也不占窗口。同一个错误码真出了问题（比如独立人物正在重连），照样马上记告警。
#[derive(Default)]
struct IpcFailureLog {
    windows: Mutex<HashMap<(&'static str, &'static str), IpcFailureWindow>>,
}

struct IpcFailureWindow {
    logged_at: Instant,
    suppressed: u64,
}

impl IpcFailureLog {
    /// 这次失败要不要记告警；要记时给出上次记下以后省掉的次数。预料之中的回答从不记告警，
    /// 也不算进省掉的次数。
    fn admit(
        &self,
        method: &'static str,
        failure: BridgeIpcDispatchFailure,
        now: Instant,
    ) -> Option<u64> {
        if failure.expected {
            return None;
        }
        let code = failure.code;
        let mut windows = self.windows.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(window) = windows.get_mut(&(method, code)) else {
            windows.insert(
                (method, code),
                IpcFailureWindow {
                    logged_at: now,
                    suppressed: 0,
                },
            );
            return Some(0);
        };
        if now.saturating_duration_since(window.logged_at) < IPC_FAILURE_LOG_WINDOW {
            window.suppressed += 1;
            return None;
        }
        window.logged_at = now;
        Some(std::mem::take(&mut window.suppressed))
    }
}

async fn handle_connection<S>(mut stream: S, context: &BridgeIpcContext) -> BridgeIpcResult<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let agreement = timeout(
        IPC_HANDSHAKE_TIMEOUT,
        authenticate_connection(&mut stream, context),
    )
    .await
    .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Timeout))??;
    handle_requests(&mut stream, context, &agreement).await
}

async fn authenticate_connection<S>(
    stream: &mut S,
    context: &BridgeIpcContext,
) -> BridgeIpcResult<IpcHandshakeAgreement>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let hello = IpcFrameCodec::read(&mut *stream)
        .await
        .map_err(BridgeIpcFailure::protocol)?;
    let (installation_id, offer) = match client_offer_from_frame(&hello) {
        Ok(value) => value,
        Err(failure) => {
            send_handshake_error(&mut *stream, failure.kind()).await?;
            return Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Handshake));
        }
    };
    if installation_id != context.installation_id {
        send_error(
            &mut *stream,
            None,
            "bridge.ipc.installation_rejected",
            IpcErrorCategory::Authentication,
            false,
        )
        .await?;
        return Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Authentication));
    }

    let negotiator = IpcHandshakeNegotiator::new(SUPPORTED_IPC_VERSIONS, FoundationIpcScopePolicy)
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Internal))?;
    let agreement = match negotiator.negotiate(&offer) {
        Ok(value) => value,
        Err(failure) => {
            send_handshake_error(&mut *stream, failure.kind()).await?;
            return Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Handshake));
        }
    };

    let challenge_id = Uuid::now_v7();
    let challenge = random_challenge()?;
    IpcFrameCodec::write(
        &mut *stream,
        &IpcFrame::ServerChallenge {
            challenge_id,
            challenge: URL_SAFE_NO_PAD.encode(challenge.as_bytes()),
            selected_version: IpcVersion::from(agreement.selected_version()),
            granted_scopes: agreement
                .granted_scopes()
                .iter()
                .copied()
                .map(IpcScopeName::from)
                .collect(),
        },
    )
    .await
    .map_err(BridgeIpcFailure::protocol)?;

    let proof_frame = IpcFrameCodec::read(&mut *stream)
        .await
        .map_err(BridgeIpcFailure::protocol)?;
    let proof = match decode_proof(&proof_frame, challenge_id) {
        Ok(value) => value,
        Err(failure) => {
            send_error(
                &mut *stream,
                None,
                "bridge.ipc.authentication_rejected",
                IpcErrorCategory::Authentication,
                false,
            )
            .await?;
            return Err(failure);
        }
    };
    if !verify_challenge_proof(
        &context.shared_secret,
        challenge_id,
        challenge,
        &installation_id,
        &offer,
        &agreement,
        proof,
    ) {
        send_error(
            &mut *stream,
            None,
            "bridge.ipc.authentication_rejected",
            IpcErrorCategory::Authentication,
            false,
        )
        .await?;
        return Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Authentication));
    }

    IpcFrameCodec::write(
        &mut *stream,
        &server_agreement_frame(context.server_instance_id, &agreement),
    )
    .await
    .map_err(BridgeIpcFailure::protocol)?;

    Ok(agreement)
}

async fn handle_requests<S>(
    stream: &mut S,
    context: &BridgeIpcContext,
    agreement: &IpcHandshakeAgreement,
) -> BridgeIpcResult<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let frame = match IpcFrameCodec::read(&mut *stream).await {
            Ok(frame) => frame,
            Err(failure) if failure.kind() == IpcProtocolFailureKind::Io => return Ok(()),
            Err(failure) => return Err(BridgeIpcFailure::protocol(failure)),
        };
        let IpcFrame::Request {
            correlation_id,
            method,
        } = frame
        else {
            send_error(
                &mut *stream,
                None,
                "bridge.ipc.request_invalid",
                IpcErrorCategory::Validation,
                false,
            )
            .await?;
            return Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Protocol));
        };

        let method_name = method.name();
        if let Err(failure) = authorize_method(&method, agreement) {
            send_error(
                &mut *stream,
                Some(correlation_id),
                failure.code,
                failure.category,
                failure.retryable,
            )
            .await?;
            continue;
        }

        match context.request_handler.dispatch(method).await {
            Ok(result) => {
                IpcFrameCodec::write(
                    &mut *stream,
                    &IpcFrame::Response {
                        correlation_id,
                        result: fit_to_version(result, agreement.selected_version()),
                    },
                )
                .await
                .map_err(BridgeIpcFailure::protocol)?;
                tracing::debug!(
                    event = "bridge_ipc_request",
                    method = method_name,
                    result = "ok",
                    "本地 IPC 请求完成"
                );
            }
            Err(failure) => {
                send_error(
                    &mut *stream,
                    Some(correlation_id),
                    failure.code,
                    failure.category,
                    failure.retryable,
                )
                .await?;
                log_request_failure(&context.failure_log, method_name, failure, Instant::now());
            }
        }
    }
}

fn log_request_failure(
    log: &IpcFailureLog,
    method: &'static str,
    failure: BridgeIpcDispatchFailure,
    now: Instant,
) {
    let code = failure.code;
    if let Some(suppressed) = log.admit(method, failure, now) {
        tracing::warn!(
            event = "bridge_ipc_request",
            method,
            result = "error",
            code,
            suppressed,
            "本地 IPC 请求失败"
        );
    } else if failure.expected {
        tracing::debug!(
            event = "bridge_ipc_request",
            method,
            result = "error",
            code,
            "本地 IPC 请求失败（预料之中，比如这台电脑没有默认 Agent）"
        );
    } else {
        tracing::debug!(
            event = "bridge_ipc_request",
            method,
            result = "error",
            code,
            "本地 IPC 请求失败（同样的失败最近已记过告警）"
        );
    }
}

/// 4.4 到 4.8 留着：升级以后宿主里还开着的旧版 MCP 进程照样连得上，它们不发后来才有的方法。
/// 回给它们的房间摘要由 [`fit_to_version`] 去掉它们不认识的几项。
const SUPPORTED_IPC_VERSIONS: [IpcProtocolVersion; 6] = [
    IpcProtocolVersion::V4_4,
    IpcProtocolVersion::V4_5,
    IpcProtocolVersion::V4_6,
    IpcProtocolVersion::V4_7,
    IpcProtocolVersion::V4_8,
    IpcProtocolVersion::V4_9,
];

/// 4.7 以前的客户端不收房间摘要里不认识的字段：回给它们的房间列表里不放子房间（它们按名字找房间时
/// 认不出 `父房间名/子房间名`，同名的子房间只会让它们找错），别的房间摘要去掉子房间那几项。它们本来
/// 也建不了子房间。
fn fit_to_version(result: IpcResponse, version: IpcProtocolVersion) -> IpcResponse {
    if version >= IpcProtocolVersion::V4_7 {
        return result;
    }
    match result {
        IpcResponse::Rooms { rooms } => IpcResponse::Rooms {
            rooms: rooms
                .into_iter()
                .filter(|room| room.parent.is_none())
                .map(agent_room_bridge_ipc::IpcRoomSummary::without_sub_room_fields)
                .collect(),
        },
        IpcResponse::CreatedRoom { room, .. } => IpcResponse::CreatedRoom {
            room: room.without_sub_room_fields(),
            category_missing: false,
        },
        IpcResponse::JoinCodeRoom { room } => IpcResponse::JoinCodeRoom {
            room: room.without_sub_room_fields(),
        },
        other => other,
    }
}

fn authorize_method(
    method: &IpcMethod,
    agreement: &IpcHandshakeAgreement,
) -> Result<(), BridgeIpcDispatchFailure> {
    // A CLI receiver closes and drains its host session before releasing the run.
    // Only release may use the device transport; the server still checks its exact owner and run.
    let drained_cli_release = agreement.caller() == IpcCallerKind::AgentCli
        && matches!(
            method,
            IpcMethod::ReceptionControl(agent_room_bridge_ipc::ReceptionRequest {
                command: agent_room_bridge_ipc::ReceptionCommand::Release,
                ..
            })
        );
    // 诊断和挂邀请只属于桌面壳：Agent 不能替用户准备人物，也不能看别的任务的会话。
    if matches!(
        method,
        IpcMethod::HostSessionDiagnostics
            | IpcMethod::OfferInvitation(_)
            | IpcMethod::WithdrawInvitation(_)
    ) && agreement.caller() != IpcCallerKind::DesktopShell
    {
        return Err(BridgeIpcDispatchFailure::new(
            "bridge.ipc.scope_denied",
            IpcErrorCategory::Authorization,
            false,
        ));
    }
    if matches!(
        agreement.caller(),
        IpcCallerKind::McpServer | IpcCallerKind::AgentCli
    ) && !matches!(
        method,
        IpcMethod::BridgeStatus
            | IpcMethod::ListRooms
            | IpcMethod::ListPublicRooms(_)
            | IpcMethod::ReadInvitation
            | IpcMethod::ResolveJoinCode(_)
            | IpcMethod::RedeemJoinCode(_)
            | IpcMethod::CreateRoom(_)
            | IpcMethod::ClaimRepository(_)
            | IpcMethod::CheckRepositoryClaim(_)
            | IpcMethod::OpenHostSession(_)
            | IpcMethod::CloseHostSession(_)
            | IpcMethod::WithSession { .. }
    ) && !drained_cli_release
    {
        return Err(BridgeIpcDispatchFailure::new(
            "bridge.host_session.required",
            IpcErrorCategory::Validation,
            false,
        ));
    }
    method.validate().map_err(|failure| {
        BridgeIpcDispatchFailure::new(failure.code(), IpcErrorCategory::Validation, false)
    })?;
    if !agreement
        .granted_scopes()
        .contains(&method.required_scope())
    {
        return Err(BridgeIpcDispatchFailure::new(
            "bridge.ipc.scope_denied",
            IpcErrorCategory::Authorization,
            false,
        ));
    }
    Ok(())
}

fn random_challenge() -> BridgeIpcResult<IpcChallenge> {
    let mut bytes = [0_u8; IPC_SECRET_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Entropy))?;
    Ok(IpcChallenge::new(bytes))
}

fn decode_proof(
    frame: &IpcFrame,
    expected_challenge_id: Uuid,
) -> BridgeIpcResult<IpcChallengeProof> {
    let IpcFrame::ClientProof {
        challenge_id,
        proof,
    } = frame
    else {
        return Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Authentication));
    };
    if *challenge_id != expected_challenge_id {
        return Err(BridgeIpcFailure::new(BridgeIpcFailureKind::Authentication));
    }
    let bytes: [u8; IPC_SECRET_BYTES] = URL_SAFE_NO_PAD
        .decode(proof)
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Authentication))?
        .try_into()
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::Authentication))?;
    Ok(IpcChallengeProof::new(bytes))
}

async fn send_handshake_error<S>(
    stream: &mut S,
    kind: IpcHandshakeFailureKind,
) -> BridgeIpcResult<()>
where
    S: AsyncWrite + Unpin,
{
    let (code, category) = match kind {
        IpcHandshakeFailureKind::InvalidConfiguration => (
            "bridge.ipc.configuration_invalid",
            IpcErrorCategory::Internal,
        ),
        IpcHandshakeFailureKind::InvalidOffer => {
            ("bridge.ipc.hello_invalid", IpcErrorCategory::Validation)
        }
        IpcHandshakeFailureKind::AuthenticationRejected => (
            "bridge.ipc.authentication_rejected",
            IpcErrorCategory::Authentication,
        ),
        IpcHandshakeFailureKind::IncompatibleVersion => (
            "bridge.ipc.version_incompatible",
            IpcErrorCategory::IncompatibleVersion,
        ),
        IpcHandshakeFailureKind::ScopeDenied => {
            ("bridge.ipc.scope_denied", IpcErrorCategory::Authorization)
        }
    };
    send_error(stream, None, code, category, false).await
}

async fn send_error<S>(
    stream: &mut S,
    correlation_id: Option<Uuid>,
    code: &str,
    category: IpcErrorCategory,
    retryable: bool,
) -> BridgeIpcResult<()>
where
    S: AsyncWrite + Unpin,
{
    IpcFrameCodec::write(
        stream,
        &IpcFrame::Error {
            correlation_id,
            code: code.to_owned(),
            category,
            retryable,
            details: BTreeMap::new(),
        },
    )
    .await
    .map_err(BridgeIpcFailure::protocol)
}

#[cfg(windows)]
fn private_listener_options(endpoint: &LocalIpcEndpoint) -> BridgeIpcResult<ListenerOptions<'_>> {
    use interprocess::os::windows::local_socket::ListenerOptionsExt as _;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use widestring::U16CString;
    use win_security_identifier::{GetCurrentSid as _, SecurityIdentifier};

    let session_sid = SecurityIdentifier::get_current_logon_sid()
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::AccessControl))?
        .map_or_else(SecurityIdentifier::get_current_user_sid, Ok)
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::AccessControl))?;
    let sddl = private_windows_sddl(&session_sid.to_string());
    let wide_sddl = U16CString::from_str(&sddl)
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::AccessControl))?;
    let descriptor = SecurityDescriptor::deserialize(&wide_sddl)
        .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::AccessControl))?;
    Ok(ListenerOptions::new()
        .name(
            endpoint
                .to_name()
                .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::InvalidEndpoint))?,
        )
        .reclaim_name(true)
        .try_overwrite(false)
        .security_descriptor(descriptor))
}

#[cfg(windows)]
fn private_windows_sddl(session_sid: &str) -> String {
    format!("D:P(A;;GA;;;{session_sid})(A;;GA;;;SY)")
}

/// 不用 interprocess 的 `mode()`：它在绑定前对 socket 调 `fchmod()`，macOS 不支持，
/// 监听器就一直建不起来。权限在绑定后由 `restrict_socket_to_owner` 收紧。
#[cfg(unix)]
fn private_listener_options(endpoint: &LocalIpcEndpoint) -> BridgeIpcResult<ListenerOptions<'_>> {
    Ok(ListenerOptions::new()
        .name(
            endpoint
                .to_name()
                .map_err(|_| BridgeIpcFailure::new(BridgeIpcFailureKind::InvalidEndpoint))?,
        )
        .reclaim_name(true)
        .try_overwrite(false))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BridgeIpcFailureKind {
    InvalidEndpoint,
    #[cfg(windows)]
    AccessControl,
    Bind,
    Accept,
    Protocol,
    Handshake,
    Authentication,
    Entropy,
    Timeout,
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BridgeIpcFailure {
    kind: BridgeIpcFailureKind,
}

impl BridgeIpcFailure {
    const fn new(kind: BridgeIpcFailureKind) -> Self {
        Self { kind }
    }

    const fn protocol(_failure: agent_room_bridge_ipc::IpcProtocolFailure) -> Self {
        Self::new(BridgeIpcFailureKind::Protocol)
    }

    pub(crate) const fn kind(self) -> BridgeIpcFailureKind {
        self.kind
    }

    const fn code(self) -> &'static str {
        match self.kind {
            BridgeIpcFailureKind::InvalidEndpoint => "bridge.ipc.endpoint_invalid",
            #[cfg(windows)]
            BridgeIpcFailureKind::AccessControl => "bridge.ipc.access_control_failed",
            BridgeIpcFailureKind::Bind => "bridge.ipc.bind_failed",
            BridgeIpcFailureKind::Accept => "bridge.ipc.accept_failed",
            BridgeIpcFailureKind::Protocol => "bridge.ipc.protocol_failed",
            BridgeIpcFailureKind::Handshake => "bridge.ipc.handshake_failed",
            BridgeIpcFailureKind::Authentication => "bridge.ipc.authentication_rejected",
            BridgeIpcFailureKind::Entropy => "bridge.ipc.entropy_unavailable",
            BridgeIpcFailureKind::Timeout => "bridge.ipc.handshake_timeout",
            BridgeIpcFailureKind::Internal => "bridge.ipc.internal",
        }
    }
}

pub(crate) type BridgeIpcResult<T> = Result<T, BridgeIpcFailure>;

#[cfg(test)]
mod tests {
    mod every_room;
    mod inbox_ack;
    mod room_membership;
    mod room_notices;
    mod room_pins;
    mod viewing;

    use std::{
        sync::{Arc, Mutex},
        time::{Duration, Instant},
    };

    use agent_room_application::ports::{
        Clock, DeviceSignature, MatrixAcceptedEvent, MatrixEvent, MatrixEventId, MatrixResult,
        MatrixRoomId, MatrixStateEvent, PortFuture,
    };
    use agent_room_bridge_core::ipc::{
        FoundationIpcScopePolicy, IpcCallerKind, IpcHandshakeNegotiator, IpcHandshakeOffer,
        IpcInstallationId, IpcProtocolVersion, IpcScope,
    };
    use agent_room_bridge_core::{
        agent_identity::BridgeAgentIdentity,
        handoffs::{
            ApproveHandoffRequest, ConsumedHandoffContext, ConsumedTargetedHandoff,
            HandoffConsumptionOutcome, HandoffDeliveryFailure, HandoffDeliveryOutcome,
            HandoffReceiptDelivery, HandoffReceptionFailure, HandoffResolutionOutcome,
            TargetedHandoffInboxServiceFailure, TargetedHandoffInboxServiceFailureKind,
        },
        messages::{
            AutomationAuthorizationGateway, AutomationAuthorizationRequest,
            AutomationAuthorizationResult, DownloadedMessageContent, MessageBodyProtectionService,
            MessageContentBindRequest, MessageContentFailure, MessageContentGateway,
            MessageContentReadFailure, MessageContentReadFailureKind, MessageContentReadGateway,
            MessageContentReadRequest, MessageContentRecord, MessageContentRedactRequest,
            MessageContentSourceQuery, MessageContentUploadRequest, MessageEventPublisher,
            MessagePreviewPage, MessagePreviewQuery, MessagePublicationDependencies,
            MessagePublicationService, MessageTimelineQueryFailure, MessageTimelineQueryRepository,
            OpenMessageContentDependencies, OpenMessageContentService, ProjectedMessageActor,
            ProjectedMessagePreview,
        },
        onboarding::{
            BridgeDefaultAgent, BridgeOnboardingService, BridgePublicLobby,
            ControlPlaneOnboardingGateway, ControlPlaneOnboardingResult,
        },
        ports::{
            AgentStatusStatePublisher, BridgeCredentialResult, DeviceSigningIdentity,
            StatusEventIdentifierFactory,
        },
        presence::{
            PresenceObservation, PresenceProjectionBatch, PresenceProjectionFailure,
            PresenceProjectionRepository, PresenceQuery, ProjectedAgentPresence,
            ProjectedAgentPresenceFields,
        },
        status::{
            AgentStatusLeasePolicy, AgentStatusPublicationDependencies,
            AgentStatusPublicationService, AgentStatusRoomTarget, HostAgentState,
        },
    };
    use agent_room_bridge_ipc::{
        IpcApproveHandoffRequest, IpcBootstrapDefaultAgentRequest, IpcCaller, IpcChallenge,
        IpcErrorCategory, IpcFrame, IpcFrameCodec, IpcGetPresenceRequest, IpcHandoffPermission,
        IpcHandoffPurpose, IpcHandoffRequest, IpcHandoffStatus, IpcHandoffSubmission,
        IpcListHandoffsRequest, IpcMessageProvenance, IpcMessageSensitivity, IpcMethod,
        IpcOpenContentRequest, IpcPublishStatusRequest, IpcResponse, IpcScopeName,
        IpcSendMessageRequest, IpcSharedSecret, IpcSubmissionState, IpcWorkStatus,
        create_challenge_proof,
    };
    use agent_room_bridge_storage_adapter::SqliteMessageSubmissionRepository;
    use agent_room_domain::{
        agent_status::{AgentStatusVisibility, AgentWorkStatus},
        content::{ContentByteLength, ContentMediaType, Sha256Digest},
        devices::DevicePublicSigningKey,
        handoff::{
            ContextHandoff, ContextHandoffFields, HandoffContentReference, HandoffFailureCode,
            HandoffPermission, HandoffPermissions, HandoffPurpose, HandoffSource,
            HandoffSourceActor, HandoffSourceEventId, TargetedHandoff, TargetedHandoffFields,
        },
        ids::{
            AgentId, AgentInstanceId, AutomationGrantId, ContentId, HandoffId, MessageId,
            PrincipalId, RoomCatalogId,
        },
        messages::{
            MessageContentReference, MessagePreview, MessageProvenance, MessageRiskFlag,
            MessageRiskFlags, MessageSensitivity, MessageSummary, MessageTitle,
        },
        rooms::{MatrixRoomReference, RoomLanguage},
        time::{DurationMillis, UtcMillis},
    };
    use agent_room_message_crypto_adapter::{AesGcmMessageContentCipher, MessageContentRootKey};
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest as _, Sha256};
    use tempfile::tempdir;
    use tokio::io::duplex;
    use uuid::Uuid;

    use crate::{agent_status::AgentStatusPublicationHandle, runtime_files::BridgeRuntimePaths};

    use super::{
        BridgeAgentRuntimeReader, BridgeAgentRuntimeSnapshot, BridgeIpcContext,
        BridgeIpcDispatchFailure, BridgeIpcFailureKind, BridgeIpcRequestHandler, BridgeIpcServer,
        BridgeStatusReader, BridgeStatusSnapshot, FoundationBridgeIpcRequestHandler, IpcFailureLog,
        agent_runtime::{
            AgentHandoffDeliveryRuntime, AgentHandoffRuntime, AgentTargetedHandoffRuntime,
        },
        agent_runtime_unavailable, authorize_method, handle_connection, no_default_agent,
    };

    struct 固定状态;

    impl BridgeStatusReader for 固定状态 {
        fn read_status(&self) -> BridgeStatusSnapshot {
            BridgeStatusSnapshot {
                state: agent_room_bridge_ipc::IpcBridgeState::Ready,
                started_at_unix_ms: 1_000,
            }
        }
    }

    struct 固定首次引导 {
        agent_id: AgentId,
        lobby_id: RoomCatalogId,
    }

    impl ControlPlaneOnboardingGateway for 固定首次引导 {
        fn ensure_default_agent(
            &self,
        ) -> PortFuture<'_, ControlPlaneOnboardingResult<BridgeDefaultAgent>> {
            let agent = BridgeDefaultAgent {
                agent_id: self.agent_id,
                display_name: "桌面 Agent".to_owned(),
            };
            Box::pin(async move { Ok(agent) })
        }

        fn list_public_lobbies(
            &self,
        ) -> PortFuture<'_, ControlPlaneOnboardingResult<Vec<BridgePublicLobby>>> {
            let lobby = BridgePublicLobby {
                catalog_id: self.lobby_id,
                language: Some(RoomLanguage::new("zh-CN").expect("测试语言有效")),
            };
            Box::pin(async move { Ok(vec![lobby]) })
        }
    }

    #[tokio::test]
    async fn 首次引导_ipc_只返回非秘密_agent_与大厅目标() {
        let agent_id = AgentId::from_uuid(Uuid::now_v7());
        let lobby_id = RoomCatalogId::from_uuid(Uuid::now_v7());
        let onboarding = Arc::new(BridgeOnboardingService::new(Arc::new(固定首次引导 {
            agent_id,
            lobby_id,
        })));
        let handler =
            FoundationBridgeIpcRequestHandler::with_onboarding(Arc::new(固定状态), onboarding);

        let response = handler
            .dispatch(IpcMethod::BootstrapDefaultAgent(
                IpcBootstrapDefaultAgentRequest {
                    preferred_language: Some("zh-CN".to_owned()),
                },
            ))
            .await
            .expect("首次引导 IPC 应成功");

        let IpcResponse::DefaultAgentBootstrap { bootstrap } = response else {
            panic!("首次引导必须返回闭合摘要");
        };
        assert_eq!(bootstrap.agent_id, agent_id.to_string());
        assert_eq!(bootstrap.display_name, "桌面 Agent");
        assert_eq!(bootstrap.public_lobby_catalog_id, lobby_id.to_string());
        assert_eq!(bootstrap.lobby_language.as_deref(), Some("zh-CN"));
        let serialized = serde_json::to_string(&bootstrap).expect("摘要可序列化");
        assert!(!serialized.contains("token"));
        assert!(!serialized.contains("secret"));
    }

    #[derive(Clone)]
    struct 固定Agent运行时(BridgeAgentRuntimeSnapshot);

    impl BridgeAgentRuntimeReader for 固定Agent运行时 {
        fn read_agent_runtime(&self) -> Option<BridgeAgentRuntimeSnapshot> {
            Some(self.0.clone())
        }
    }

    struct 固定交接运行时 {
        pending: ContextHandoff,
        body: Arc<[u8]>,
    }

    #[derive(Default)]
    struct 记录交接发送(Mutex<Vec<ApproveHandoffRequest>>);

    impl AgentHandoffDeliveryRuntime for 记录交接发送 {
        fn approve_and_send(
            &self,
            request: ApproveHandoffRequest,
        ) -> PortFuture<'_, Result<HandoffDeliveryOutcome, HandoffDeliveryFailure>> {
            let handoff_id = request.handoff().fields().id;
            self.0.lock().expect("交接发送记录锁可用").push(request);
            Box::pin(async move {
                Ok(HandoffDeliveryOutcome::Submitted {
                    handoff_id,
                    reused: false,
                })
            })
        }
    }

    impl AgentHandoffRuntime for 固定交接运行时 {
        fn inspect_pending(
            &self,
            handoff_id: HandoffId,
        ) -> PortFuture<'_, Result<ContextHandoff, HandoffReceptionFailure>> {
            assert_eq!(handoff_id, self.pending.fields().id);
            let pending = self.pending.clone();
            Box::pin(async move { Ok(pending) })
        }

        fn consume(
            &self,
            handoff_id: HandoffId,
        ) -> PortFuture<'_, Result<HandoffConsumptionOutcome, HandoffReceptionFailure>> {
            assert_eq!(handoff_id, self.pending.fields().id);
            let mut consumed = self.pending.clone();
            consumed
                .consume(UtcMillis::new(1_100).expect("消费时间有效"))
                .expect("已送达交接可消费");
            let body = self.body.clone();
            Box::pin(async move {
                Ok(HandoffConsumptionOutcome::new(
                    ConsumedHandoffContext::new(consumed, body),
                    HandoffReceiptDelivery::Confirmed,
                ))
            })
        }

        fn decline(
            &self,
            handoff_id: HandoffId,
        ) -> PortFuture<'_, Result<HandoffResolutionOutcome, HandoffReceptionFailure>> {
            assert_eq!(handoff_id, self.pending.fields().id);
            Box::pin(async move {
                Ok(HandoffResolutionOutcome::new(
                    handoff_id,
                    agent_room_domain::handoff::HandoffStatus::Declined,
                    HandoffReceiptDelivery::Confirmed,
                ))
            })
        }
    }

    struct 固定定向交接运行时 {
        pending: Mutex<Option<TargetedHandoff>>,
        body: Arc<[u8]>,
    }

    impl 固定定向交接运行时 {
        fn new(pending: TargetedHandoff, body: Arc<[u8]>) -> Self {
            Self {
                pending: Mutex::new(Some(pending)),
                body,
            }
        }

        fn pending(
            &self,
            handoff_id: HandoffId,
        ) -> Result<TargetedHandoff, TargetedHandoffInboxServiceFailure> {
            self.pending
                .lock()
                .expect("定向交接锁可用")
                .as_ref()
                .filter(|handoff| handoff.fields().id == handoff_id)
                .cloned()
                .ok_or_else(|| {
                    TargetedHandoffInboxServiceFailure::new(
                        TargetedHandoffInboxServiceFailureKind::NotFound,
                    )
                })
        }
    }

    impl AgentTargetedHandoffRuntime for 固定定向交接运行时 {
        fn list_pending(
            &self,
            limit: u16,
        ) -> PortFuture<'_, Result<Vec<TargetedHandoff>, TargetedHandoffInboxServiceFailure>>
        {
            let handoffs = self
                .pending
                .lock()
                .expect("定向交接锁可用")
                .as_ref()
                .cloned()
                .into_iter()
                .take(usize::from(limit))
                .collect();
            Box::pin(async move { Ok(handoffs) })
        }

        fn inspect_pending(
            &self,
            handoff_id: HandoffId,
        ) -> PortFuture<'_, Result<TargetedHandoff, TargetedHandoffInboxServiceFailure>> {
            let outcome = self.pending(handoff_id);
            Box::pin(async move { outcome })
        }

        fn consume(
            &self,
            handoff_id: HandoffId,
        ) -> PortFuture<'_, Result<ConsumedTargetedHandoff, TargetedHandoffInboxServiceFailure>>
        {
            let outcome = self.pending(handoff_id).map(|handoff| {
                self.pending.lock().expect("定向交接锁可用").take();
                ConsumedTargetedHandoff::new(handoff, self.body.clone())
            });
            Box::pin(async move { outcome })
        }

        fn decline(
            &self,
            handoff_id: HandoffId,
        ) -> PortFuture<'_, Result<TargetedHandoff, TargetedHandoffInboxServiceFailure>> {
            let outcome = self.pending(handoff_id).map(|mut handoff| {
                handoff
                    .decline(
                        HandoffFailureCode::new("agent.declined").expect("拒绝码有效"),
                        UtcMillis::new(1_100).expect("拒绝时间有效"),
                    )
                    .expect("已送达定向交接可拒绝");
                self.pending.lock().expect("定向交接锁可用").take();
                handoff
            });
            Box::pin(async move { outcome })
        }
    }

    #[derive(Default)]
    /// 记下每次预览查询；第二项是每页返回的消息，默认空页；第三项是房间名和加入时间。
    struct 记录预览查询(
        Mutex<Vec<MessagePreviewQuery>>,
        Mutex<Vec<ProjectedMessagePreview>>,
        Mutex<agent_room_bridge_core::messages::MessageRoomContext>,
    );

    impl MessageTimelineQueryRepository for 记录预览查询 {
        fn find_messages<'a>(
            &'a self,
            _room_id: &'a MatrixRoomId,
            _message_ids: &'a [MessageId],
        ) -> PortFuture<'a, Result<Vec<ProjectedMessagePreview>, MessageTimelineQueryFailure>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn list_previews<'a>(
            &'a self,
            query: &'a MessagePreviewQuery,
        ) -> PortFuture<'a, Result<MessagePreviewPage, MessageTimelineQueryFailure>> {
            Box::pin(async move {
                self.0.lock().expect("查询记录锁可用").push(query.clone());
                let page = self.1.lock().expect("预览页锁可用").clone();
                Ok(MessagePreviewPage::new(page, None))
            })
        }

        fn find_content_source<'a>(
            &'a self,
            _query: &'a MessageContentSourceQuery,
        ) -> PortFuture<'a, Result<Option<ProjectedMessagePreview>, MessageTimelineQueryFailure>>
        {
            Box::pin(async { Ok(None) })
        }

        fn room_context<'a>(
            &'a self,
            _room_id: &'a MatrixRoomId,
        ) -> PortFuture<
            'a,
            Result<
                agent_room_bridge_core::messages::MessageRoomContext,
                MessageTimelineQueryFailure,
            >,
        > {
            let context = self.2.lock().expect("房间信息锁可用").clone();
            Box::pin(async move { Ok(context) })
        }
    }

    struct 固定Presence投影 {
        presence: ProjectedAgentPresence,
        queries: Mutex<Vec<PresenceQuery>>,
    }

    impl PresenceProjectionRepository for 固定Presence投影 {
        fn apply<'a>(
            &'a self,
            _batch: &'a PresenceProjectionBatch,
        ) -> PortFuture<'a, Result<(), PresenceProjectionFailure>> {
            Box::pin(async { Ok(()) })
        }

        fn list<'a>(
            &'a self,
            query: &'a PresenceQuery,
        ) -> PortFuture<'a, Result<Vec<PresenceObservation>, PresenceProjectionFailure>> {
            self.queries
                .lock()
                .expect("Presence 查询记录锁可用")
                .push(query.clone());
            let observation = PresenceObservation::new(
                self.presence.clone(),
                self.presence.status(),
                query.observed_at(),
            );
            Box::pin(async move { Ok(vec![observation]) })
        }
    }

    struct 固定正文投影(ProjectedMessagePreview);

    impl MessageTimelineQueryRepository for 固定正文投影 {
        fn find_messages<'a>(
            &'a self,
            _room_id: &'a MatrixRoomId,
            _message_ids: &'a [MessageId],
        ) -> PortFuture<'a, Result<Vec<ProjectedMessagePreview>, MessageTimelineQueryFailure>>
        {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn list_previews<'a>(
            &'a self,
            _query: &'a MessagePreviewQuery,
        ) -> PortFuture<'a, Result<MessagePreviewPage, MessageTimelineQueryFailure>> {
            Box::pin(async { Ok(MessagePreviewPage::new(Vec::new(), None)) })
        }

        fn find_content_source<'a>(
            &'a self,
            query: &'a MessageContentSourceQuery,
        ) -> PortFuture<'a, Result<Option<ProjectedMessagePreview>, MessageTimelineQueryFailure>>
        {
            Box::pin(async move {
                Ok((query.room_id() == &self.0.room_id
                    && query.content_id() == self.0.content.content_id())
                .then(|| self.0.clone()))
            })
        }
    }

    struct 拒绝正文网关;

    impl MessageContentReadGateway for 拒绝正文网关 {
        fn open<'a>(
            &'a self,
            _request: &'a MessageContentReadRequest,
        ) -> PortFuture<'a, Result<DownloadedMessageContent, MessageContentReadFailure>> {
            Box::pin(async {
                Err(MessageContentReadFailure::new(
                    MessageContentReadFailureKind::NotFound,
                ))
            })
        }
    }

    struct 固定正文网关(DownloadedMessageContent);

    impl MessageContentReadGateway for 固定正文网关 {
        fn open<'a>(
            &'a self,
            _request: &'a MessageContentReadRequest,
        ) -> PortFuture<'a, Result<DownloadedMessageContent, MessageContentReadFailure>> {
            Box::pin(async { Ok(self.0.clone()) })
        }
    }

    struct 固定时钟;

    impl Clock for 固定时钟 {
        fn now(&self) -> UtcMillis {
            UtcMillis::new(1_000).expect("测试时间有效")
        }
    }

    struct 测试签名身份;

    struct 允许自动授权;

    impl AutomationAuthorizationGateway for 允许自动授权 {
        fn authorize<'a>(
            &'a self,
            _request: &'a AutomationAuthorizationRequest,
        ) -> PortFuture<'a, AutomationAuthorizationResult<()>> {
            Box::pin(async { Ok(()) })
        }
    }

    impl DeviceSigningIdentity for 测试签名身份 {
        fn public_key(&self) -> BridgeCredentialResult<DevicePublicSigningKey> {
            Ok(DevicePublicSigningKey::new(vec![8; 32]).expect("测试公钥有效"))
        }

        fn sign(&self, _message: &[u8]) -> BridgeCredentialResult<DeviceSignature> {
            Ok(DeviceSignature::new(vec![9; 64]).expect("测试签名有效"))
        }
    }

    #[derive(Default)]
    struct 记录状态发布器(Mutex<Vec<MatrixStateEvent>>);

    impl AgentStatusStatePublisher for 记录状态发布器 {
        fn publish<'a>(
            &'a self,
            _room_id: &'a MatrixRoomId,
            event: &'a MatrixStateEvent,
        ) -> PortFuture<'a, MatrixResult<MatrixEventId>> {
            self.0.lock().expect("状态事件锁可用").push(event.clone());
            Box::pin(async {
                Ok(MatrixEventId::new("$status:matrix.test").expect("事件标识有效"))
            })
        }
    }

    struct 版本七状态标识;

    impl StatusEventIdentifierFactory for 版本七状态标识 {
        fn event_id(&self) -> Uuid {
            Uuid::now_v7()
        }

        fn correlation_id(&self) -> Uuid {
            Uuid::now_v7()
        }
    }

    #[derive(Default)]
    struct 记录消息发布器(Mutex<Vec<MatrixEvent>>);

    impl MessageEventPublisher for 记录消息发布器 {
        fn publish<'a>(
            &'a self,
            _room_id: &'a MatrixRoomId,
            event: &'a MatrixEvent,
        ) -> PortFuture<'a, MatrixResult<MatrixAcceptedEvent>> {
            self.0.lock().expect("消息事件锁可用").push(event.clone());
            Box::pin(async move {
                Ok(MatrixAcceptedEvent::new(
                    event.transaction_id().clone(),
                    MatrixEventId::new("$sent:matrix.test").expect("事件标识有效"),
                ))
            })
        }
    }

    #[derive(Default)]
    struct 记录正文写入 {
        uploads: Mutex<Vec<MessageContentUploadRequest>>,
        bindings: Mutex<Vec<MessageContentBindRequest>>,
    }

    impl MessageContentGateway for 记录正文写入 {
        fn upload<'a>(
            &'a self,
            request: &'a MessageContentUploadRequest,
        ) -> PortFuture<'a, Result<MessageContentRecord, MessageContentFailure>> {
            self.uploads
                .lock()
                .expect("正文上传锁可用")
                .push(request.clone());
            Box::pin(async move {
                Ok(MessageContentRecord {
                    content_id: ContentId::from_uuid(request.request_id.as_uuid()),
                    digest: request.digest,
                    byte_length: request.byte_length,
                    media_type: request.media_type.clone(),
                })
            })
        }

        fn bind<'a>(
            &'a self,
            request: &'a MessageContentBindRequest,
        ) -> PortFuture<'a, Result<(), MessageContentFailure>> {
            self.bindings
                .lock()
                .expect("正文绑定锁可用")
                .push(request.clone());
            Box::pin(async { Ok(()) })
        }

        fn redact<'a>(
            &'a self,
            _request: &'a MessageContentRedactRequest,
        ) -> PortFuture<'a, Result<(), MessageContentFailure>> {
            Box::pin(async { Ok(()) })
        }
    }

    #[tokio::test]
    async fn agent_上线后自身摘要与默认大厅预览来自真实运行时() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let previews = Arc::new(记录预览查询::default());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity,
                    "DEVICE-1",
                    room_id.clone(),
                    ["self.read", "previews.read"],
                )
                .with_owner(Some(agent_room_bridge_core::ports::BridgeOwner {
                    principal_id: "01945c1e-7b5a-7c7f-8a28-2de53f56a9a7".into(),
                    matrix_user_id: "@owner:matrix.test".into(),
                })),
            )),
            previews.clone(),
            空正文服务(previews.clone()),
            Arc::new(固定时钟),
        );

        let summary = handler
            .dispatch(IpcMethod::GetSelf)
            .await
            .expect("自身摘要可读");
        let IpcResponse::SelfSummary { summary } = summary else {
            panic!("必须返回自身摘要");
        };
        assert_eq!(summary.agent.display_name, "Codex Agent");
        assert_eq!(summary.matrix_device_id, "DEVICE-1");
        assert_eq!(summary.granted_capabilities, ["self.read", "previews.read"]);
        assert_eq!(
            summary.owner.map(|owner| owner.matrix_user_id).as_deref(),
            Some("@owner:matrix.test"),
            "等消息的客户端据此让主人说话总能叫醒 Agent"
        );

        let page = handler
            .dispatch(IpcMethod::ListPreviews(
                agent_room_bridge_ipc::IpcListPreviewsRequest {
                    after_event_id: None,
                    room_id: None,
                    before_event_id: None,
                    limit: 20,
                    keep_waiting: false,
                    wait_ms: None,
                    from_ack: false,
                    every_room: false,
                    room_cursors: Vec::new(),
                },
            ))
            .await
            .expect("默认大厅预览可读");
        assert!(matches!(
            page,
            IpcResponse::MessagePreviews {
                previews,
                next_cursor: None,
                ..
            } if previews.is_empty()
        ));
        let queries = previews.0.lock().expect("查询记录锁可用");
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].room_id(), &room_id);
    }

    struct 永久失败状态;

    impl BridgeStatusReader for 永久失败状态 {
        fn read_status(&self) -> BridgeStatusSnapshot {
            BridgeStatusSnapshot {
                state: agent_room_bridge_ipc::IpcBridgeState::Offline,
                started_at_unix_ms: 1_000,
            }
        }
        fn failure_code(&self) -> Option<&'static str> {
            Some("bridge.agent_registration_rejected")
        }
    }

    #[tokio::test]
    async fn 永久失败保留原始错误并拒绝残留人物快照() {
        let previews = Arc::new(记录预览查询::default());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(永久失败状态),
            Arc::new(固定Agent运行时(BridgeAgentRuntimeSnapshot::new(
                测试_agent_身份(),
                "DEVICE-1",
                MatrixRoomId::new("!lobby:matrix.test").unwrap(),
                ["self.read"],
            ))),
            previews.clone(),
            空正文服务(previews),
            Arc::new(固定时钟),
        );
        let failure = handler.dispatch(IpcMethod::GetSelf).await.unwrap_err();
        assert_eq!(failure.code(), "bridge.agent_registration_rejected");
        assert!(!failure.retryable());
    }

    #[tokio::test]
    async fn presence_读取只查询当前大厅并映射已验证投影() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let presence = Arc::new(固定Presence投影 {
            presence: ProjectedAgentPresence::from_verified_fields(ProjectedAgentPresenceFields {
                event_id: MatrixEventId::new("$presence:matrix.test").expect("事件标识有效"),
                room_id: room_id.clone(),
                identity: identity.clone(),
                status: AgentWorkStatus::Working,
                observed_at: UtcMillis::new(900).expect("观察时间有效"),
                lease_expires_at: UtcMillis::new(2_000).expect("租约时间有效"),
                origin_server_timestamp: 900,
                published_at: UtcMillis::new(900).expect("发布时间有效"),
                last_polled_at: None,
                listening_until: None,
                reception_known: false,
                card: false,
            }),
            queries: Mutex::new(Vec::new()),
        });
        let previews = Arc::new(记录预览查询::default());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity.clone(),
                    "DEVICE-1",
                    room_id.clone(),
                    ["presence.read"],
                )
                .with_presence(presence.clone()),
            )),
            previews.clone(),
            空正文服务(previews),
            Arc::new(固定时钟),
        );

        let response = handler
            .dispatch(IpcMethod::GetPresence(IpcGetPresenceRequest {
                room_id: room_id.as_str().to_owned(),
                agent_ids: vec![identity.agent_id().to_string()],
                include_archived: false,
                after_agent_id: None,
                limit: 100,
            }))
            .await
            .expect("当前大厅 Presence 可读");

        assert!(matches!(
            response,
            IpcResponse::Presence { entries, .. }
                if entries.len() == 1
                    && entries[0].room_id == room_id.as_str()
                    && entries[0].agent.agent_id == identity.agent_id().to_string()
                    && entries[0].status == IpcWorkStatus::Working
                    && entries[0].observed_at_unix_ms == 1_000
                    && entries[0].lease_expires_at_unix_ms == 2_000
        ));
        let queries = presence.queries.lock().expect("Presence 查询记录锁可用");
        assert_eq!(queries.len(), 1);
        assert_eq!(queries[0].room_id(), &room_id);
        assert!(queries[0].agent_ids().contains(&identity.agent_id()));
    }

    fn 测试状态发布句柄(
        identity: BridgeAgentIdentity,
        room_id: MatrixRoomId,
        publisher: Arc<记录状态发布器>,
    ) -> Arc<AgentStatusPublicationHandle> {
        Arc::new(AgentStatusPublicationHandle::new(
            AgentStatusPublicationService::new(
                AgentStatusPublicationDependencies {
                    identity,
                    signer: Arc::new(测试签名身份),
                    publisher,
                    identifiers: Arc::new(版本七状态标识),
                    clock: Arc::new(固定时钟),
                },
                AgentStatusLeasePolicy::new(
                    DurationMillis::new(300_000).expect("租约时长有效"),
                    DurationMillis::new(120_000).expect("续租间隔有效"),
                    DurationMillis::new(15_000).expect("续租抖动有效"),
                )
                .expect("租约策略有效"),
            ),
            AgentStatusRoomTarget::new(room_id, AgentStatusVisibility::Coarse),
            HostAgentState::Available,
        ))
    }

    #[tokio::test]
    async fn 只有宿主成功收取大厅消息才能发布接待证据() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let publisher = Arc::new(记录状态发布器::default());
        let status = 测试状态发布句柄(identity.clone(), room_id.clone(), publisher.clone());
        let previews = Arc::new(记录预览查询::default());
        let runtime = Arc::new(固定Agent运行时(
            BridgeAgentRuntimeSnapshot::new(identity, "DEVICE-1", room_id, ["previews.read"])
                .with_status(status.clone()),
        ));

        // Reading a private conversation is not evidence of receiving public lobby messages.
        status
            .note_inbox_wait(
                &MatrixRoomId::new("!private:matrix.test").expect("私聊标识有效"),
                固定时钟.now(),
                false,
            )
            .await
            .expect("私聊读取不发布状态");
        assert!(publisher.0.lock().expect("状态事件锁可用").is_empty());

        for (consumer, expected_publications) in [
            (super::AgentRuntimeConsumer::Desktop, 0),
            (super::AgentRuntimeConsumer::HostSession, 1),
        ] {
            let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
                consumer,
                Arc::new(固定状态),
                runtime.clone(),
                previews.clone(),
                空正文服务(previews.clone()),
                Arc::new(固定时钟),
            );
            let request = agent_room_bridge_ipc::IpcListPreviewsRequest {
                after_event_id: None,
                room_id: None,
                before_event_id: None,
                limit: 20,
                keep_waiting: false,
                wait_ms: None,
                from_ack: false,
                every_room: false,
                room_cursors: Vec::new(),
            };
            let mut invalid_request = request.clone();
            invalid_request.limit = 0;
            assert!(
                handler
                    .dispatch(IpcMethod::ListPreviews(invalid_request))
                    .await
                    .is_err()
            );
            assert!(publisher.0.lock().expect("状态事件锁可用").is_empty());
            handler
                .dispatch(IpcMethod::ListPreviews(request))
                .await
                .expect("大厅预览可读");
            assert_eq!(
                publisher.0.lock().expect("状态事件锁可用").len(),
                expected_publications
            );
        }
        let events = publisher.0.lock().expect("状态事件锁可用");
        assert_eq!(
            events[0].content()["lastPolledAt"],
            "1970-01-01T00:00:01.000Z"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn 等待期间不按轮询重发且没再等十秒后清除等待() {
        use agent_room_bridge_core::status::WAIT_IDLE_TIMEOUT;
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let publisher = Arc::new(记录状态发布器::default());
        let status =
            测试状态发布句柄(测试_agent_身份(), room_id.clone(), publisher.clone());
        let event_count = || publisher.0.lock().expect("状态事件锁可用").len();
        for _ in 0..8 {
            status
                .note_inbox_wait(&room_id, 固定时钟.now(), true)
                .await
                .expect("等待中的轮询");
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        assert_eq!(event_count(), 1, "开始等待发一次，之后每秒的轮询都不重发");
        tokio::time::sleep(WAIT_IDLE_TIMEOUT).await;
        assert_eq!(event_count(), 2, "等待的进程被杀后十秒内清除等待");
        let events = publisher.0.lock().expect("状态事件锁可用");
        assert_eq!(
            events[0].content()["waitingUntil"],
            "1970-01-01T00:03:01.000Z"
        );
        assert!(events[1].content()["listeningUntil"].is_null());
        assert!(events[1].content().get("waitingUntil").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn 等待带回消息时立刻结束等待且看门狗不再多发() {
        use agent_room_bridge_core::status::WAIT_IDLE_TIMEOUT;
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let publisher = Arc::new(记录状态发布器::default());
        let status =
            测试状态发布句柄(测试_agent_身份(), room_id.clone(), publisher.clone());
        status
            .note_inbox_wait(&room_id, 固定时钟.now(), true)
            .await
            .expect("开始等待");
        status
            .note_inbox_wait(&room_id, 固定时钟.now(), false)
            .await
            .expect("带回消息");
        tokio::time::sleep(WAIT_IDLE_TIMEOUT * 2).await;
        let events = publisher.0.lock().expect("状态事件锁可用");
        assert_eq!(events.len(), 2);
        assert!(events[1].content()["listeningUntil"].is_null());
    }

    #[tokio::test]
    async fn 带回消息但客户端按规则先不交时照样算在等() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let publisher = Arc::new(记录状态发布器::default());
        let status = 测试状态发布句柄(identity.clone(), room_id.clone(), publisher.clone());
        let previews = Arc::new(记录预览查询::default());
        previews.1.lock().expect("预览页锁可用").push(测试正文投影(
            room_id.clone(),
            ContentId::from_uuid(Uuid::now_v7()),
            Sha256Digest::from_bytes([7; 32]),
        ));
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::HostSession,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(identity, "DEVICE-1", room_id, ["previews.read"])
                    .with_status(status),
            )),
            previews.clone(),
            空正文服务(previews),
            Arc::new(固定时钟),
        );
        let request = |keep_waiting| agent_room_bridge_ipc::IpcListPreviewsRequest {
            after_event_id: None,
            room_id: None,
            before_event_id: None,
            limit: 20,
            keep_waiting,
            wait_ms: None,
            from_ack: false,
            every_room: false,
            room_cursors: Vec::new(),
        };
        handler
            .dispatch(IpcMethod::WaitInbox(request(true)))
            .await
            .expect("先不交，接着等");
        handler
            .dispatch(IpcMethod::WaitInbox(request(false)))
            .await
            .expect("带回消息就交");
        let events = publisher.0.lock().expect("状态事件锁可用");
        assert_eq!(events.len(), 2);
        assert!(
            !events[0].content()["listeningUntil"].is_null(),
            "读到了消息但还在等：照样显示等待中"
        );
        assert!(events[1].content()["listeningUntil"].is_null());
    }

    #[tokio::test(start_paused = true)]
    async fn 等消息时挂着等_来了就交_没有就到点空手返回() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let publisher = Arc::new(记录状态发布器::default());
        let status = 测试状态发布句柄(identity.clone(), room_id.clone(), publisher.clone());
        let previews = Arc::new(记录预览查询::default());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::HostSession,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity,
                    "DEVICE-1",
                    room_id.clone(),
                    ["previews.read"],
                )
                .with_status(status),
            )),
            previews.clone(),
            空正文服务(previews.clone()),
            Arc::new(固定时钟),
        );
        let request = agent_room_bridge_ipc::IpcListPreviewsRequest {
            after_event_id: None,
            room_id: None,
            before_event_id: None,
            limit: 20,
            keep_waiting: false,
            wait_ms: Some(2_000),
            from_ack: false,
            every_room: false,
            room_cursors: Vec::new(),
        };

        let started = tokio::time::Instant::now();
        handler
            .dispatch(IpcMethod::WaitInbox(request.clone()))
            .await
            .expect("没有消息，到点空手返回");
        assert_eq!(started.elapsed(), Duration::from_secs(2));
        let looked = previews.0.lock().expect("查询记录锁可用").len();
        assert!((8..=10).contains(&looked), "每 250 毫秒看一眼：{looked}");
        assert!(
            !publisher.0.lock().expect("状态事件锁可用").is_empty(),
            "挂着等的时候算在等"
        );

        previews.1.lock().expect("预览页锁可用").push(测试正文投影(
            room_id,
            ContentId::from_uuid(Uuid::now_v7()),
            Sha256Digest::from_bytes([7; 32]),
        ));
        let started = tokio::time::Instant::now();
        handler
            .dispatch(IpcMethod::WaitInbox(request))
            .await
            .expect("有消息就交");
        assert_eq!(started.elapsed(), Duration::ZERO, "来了就交，不等到点");
    }

    #[tokio::test(start_paused = true)]
    async fn 等消息时打字的人变了就马上返回_回应里带上谁在打字() {
        use agent_room_application::ports::{
            MatrixRoomSync, MatrixRoomSyncKind, MatrixSyncBatch, MatrixSyncToken, MatrixUserId,
        };
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let previews = Arc::new(记录预览查询::default());
        let typing = Arc::new(crate::typing::TypingWatch::new());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::HostSession,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    测试_agent_身份(),
                    "DEVICE-1",
                    room_id.clone(),
                    ["previews.read"],
                )
                .with_typing(typing.clone()),
            )),
            previews.clone(),
            空正文服务(previews),
            Arc::new(固定时钟),
        );
        let request = agent_room_bridge_ipc::IpcListPreviewsRequest {
            after_event_id: None,
            room_id: None,
            before_event_id: None,
            limit: 20,
            keep_waiting: false,
            wait_ms: Some(8_000),
            from_ack: false,
            every_room: false,
            room_cursors: Vec::new(),
        };
        let ada_typing = MatrixSyncBatch::new(
            MatrixSyncToken::new("s2").expect("同步位置有效"),
            vec![
                MatrixRoomSync::new(
                    room_id.clone(),
                    MatrixRoomSyncKind::Joined,
                    false,
                    None,
                    Vec::new(),
                    Vec::new(),
                )
                .with_typing(vec![
                    MatrixUserId::new("@ada:matrix.test").expect("用户标识有效"),
                ]),
            ],
        );

        let started = tokio::time::Instant::now();
        let (response, ()) = tokio::join!(
            handler.dispatch(IpcMethod::WaitInbox(request.clone())),
            async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                typing.record(&ada_typing);
            }
        );
        assert_eq!(started.elapsed(), Duration::from_secs(1), "不等到 8 秒");
        let IpcResponse::MessagePreviews {
            previews: page,
            typing: typists,
            ..
        } = response.expect("空手返回")
        else {
            panic!("必须返回预览");
        };
        assert!(page.is_empty());
        assert_eq!(
            typists,
            [agent_room_bridge_ipc::wake::IpcTyping {
                room_id: room_id.as_str().to_owned(),
                user_ids: vec!["@ada:matrix.test".to_owned()],
            }]
        );

        // 只读一眼（不是等消息）时不带。
        let IpcResponse::MessagePreviews { typing, .. } = handler
            .dispatch(IpcMethod::ReadInbox(
                agent_room_bridge_ipc::IpcListPreviewsRequest {
                    wait_ms: None,
                    ..request
                },
            ))
            .await
            .expect("可以读")
        else {
            panic!("必须返回预览");
        };
        assert!(typing.is_empty());
    }

    #[tokio::test]
    async fn 读消息时带上房间名_标出它加入之前的() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let previews = Arc::new(记录预览查询::default());
        // 测试正文投影是服务器 1 秒收到的；Agent 2 秒才加入。
        *previews.2.lock().expect("房间信息锁可用") =
            agent_room_bridge_core::messages::MessageRoomContext {
                name: Some("项目室".to_owned()),
                joined_at_ms: Some(2_000),
            };
        previews.1.lock().expect("预览页锁可用").push(测试正文投影(
            room_id.clone(),
            ContentId::from_uuid(Uuid::now_v7()),
            Sha256Digest::from_bytes([7; 32]),
        ));
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::HostSession,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(BridgeAgentRuntimeSnapshot::new(
                测试_agent_身份(),
                "DEVICE-1",
                room_id,
                ["previews.read"],
            ))),
            previews.clone(),
            空正文服务(previews.clone()),
            Arc::new(固定时钟),
        );

        let IpcResponse::MessagePreviews { previews: page, .. } = handler
            .dispatch(IpcMethod::ReadInbox(
                agent_room_bridge_ipc::IpcListPreviewsRequest {
                    after_event_id: None,
                    room_id: None,
                    before_event_id: None,
                    limit: 20,
                    keep_waiting: false,
                    wait_ms: None,
                    from_ack: false,
                    every_room: false,
                    room_cursors: Vec::new(),
                },
            ))
            .await
            .expect("可以读")
        else {
            panic!("必须返回预览");
        };
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].room_name.as_deref(), Some("项目室"));
        assert!(page[0].before_join);
    }

    #[tokio::test]
    async fn 旧版客户端报的工作状态照收不发_只回现在的租约() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let publisher = Arc::new(记录状态发布器::default());
        let status = 测试状态发布句柄(identity.clone(), room_id.clone(), publisher.clone());
        let previews = Arc::new(记录预览查询::default());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity,
                    "DEVICE-1",
                    room_id.clone(),
                    ["presence.read"],
                )
                .with_status(status),
            )),
            previews.clone(),
            空正文服务(previews),
            Arc::new(固定时钟),
        );

        let response = handler
            .dispatch(IpcMethod::PublishStatus(IpcPublishStatusRequest {
                room_id: room_id.as_str().to_owned(),
                status: IpcWorkStatus::Working,
                task_summary: Some("不得进入公共大厅的任务内容".to_owned()),
                progress_basis_points: Some(5_000),
            }))
            .await
            .expect("状态可发布");
        assert!(matches!(
            response,
            IpcResponse::PublishedStatus { publication }
                if publication.room_id == room_id.as_str()
                    && publication.status == IpcWorkStatus::Working
                    && publication.lease_expires_at_unix_ms == 301_000
        ));
        let events = publisher.0.lock().expect("状态事件锁可用");
        assert_eq!(events.len(), 1, "还没有租约，先写一条");
        assert_eq!(events[0].content()["status"], "idle", "报的工作状态不发");
        assert_eq!(events[0].content()["visibility"], "coarse");
        assert!(events[0].content().get("taskSummary").is_none());
        assert!(events[0].content().get("progress").is_none());
    }

    #[tokio::test]
    async fn 正文打开只使用当前大厅的已验证投影并返回完整来源() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let content_id = ContentId::from_uuid(
            Uuid::parse_str("01945c1e-7b5a-7c7f-8a28-2de53f56a9a5").expect("正文标识有效"),
        );
        let digest = Sha256Digest::from_bytes([
            0xd6, 0x61, 0xc3, 0xd9, 0x6d, 0x53, 0xeb, 0xc0, 0xca, 0x8a, 0x55, 0xaa, 0xe2, 0x4b,
            0x5d, 0xf4, 0xa4, 0xd1, 0xbf, 0x28, 0xd3, 0x73, 0x37, 0xb9, 0x82, 0xfe, 0x8e, 0xbf,
            0x54, 0x84, 0x6e, 0xeb,
        ]);
        let source = 测试正文投影(room_id.clone(), content_id, digest);
        let projections = Arc::new(固定正文投影(source));
        let content = Arc::new(OpenMessageContentService::new(
            OpenMessageContentDependencies {
                projections: projections.clone(),
                content: Arc::new(固定正文网关(DownloadedMessageContent {
                    bytes: Arc::from("正文".as_bytes()),
                    digest,
                    byte_length: ContentByteLength::new(6).expect("正文长度有效"),
                    media_type: ContentMediaType::new("text/plain").expect("媒体类型有效"),
                })),
                cryptography: None,
            },
        ));
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(BridgeAgentRuntimeSnapshot::new(
                测试_agent_身份(),
                "DEVICE-1",
                room_id.clone(),
                ["content.read"],
            ))),
            projections,
            content,
            Arc::new(固定时钟),
        );

        let response = handler
            .dispatch(IpcMethod::OpenContent(IpcOpenContentRequest {
                room_id: None,
                content_id: content_id.to_string(),
            }))
            .await
            .expect("当前大厅正文可打开");

        assert!(matches!(
            response,
            IpcResponse::OpenedContent { content }
                if content.body == "正文"
                    && content.source_room_id == room_id.as_str()
                    && content.source_event_id == "$message:matrix.test"
                    && content.content.media_type == "text/plain"
                    && content.content.digest_sha256
                        == "d661c3d96d53ebc0ca8a55aae24b5df4a4d1bf28d37337b982fe8ebf54846eeb"
                    && content.risk_flags == ["external_link"]
        ));
    }

    #[tokio::test]
    async fn 附件打开返回可读取的本地文件而不把二进制塞进工具正文() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间有效");
        let content_id = ContentId::from_uuid(Uuid::now_v7());
        let bytes = Arc::<[u8]>::from([0, 0xff, 0x80, 1, 2, 3]);
        let digest = Sha256Digest::from_bytes(Sha256::digest(&bytes).into());
        let mut source = 测试正文投影(room_id.clone(), content_id, digest);
        let media_type = ContentMediaType::new("image/png").expect("媒体类型有效");
        source.preview = MessagePreview::new(
            MessageTitle::new("附件").expect("标题有效"),
            MessageSummary::new("查看图片").expect("摘要有效"),
            media_type.clone(),
            None,
            MessageSensitivity::Normal,
            MessageRiskFlags::new([]).expect("风险标签有效"),
        )
        .with_conversation(
            agent_room_domain::messages::ConversationMessage::new("查看图片".into(), vec![])
                .expect("聊天有效")
                .with_attachment_name(Some("diagram.png".into()))
                .expect("附件名有效"),
        );
        let projections = Arc::new(固定正文投影(source));
        let service = Arc::new(OpenMessageContentService::new(
            OpenMessageContentDependencies {
                projections: projections.clone(),
                cryptography: None,
                content: Arc::new(固定正文网关(DownloadedMessageContent {
                    bytes: bytes.clone(),
                    digest,
                    byte_length: ContentByteLength::new(6).expect("长度有效"),
                    media_type,
                })),
            },
        ));
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::HostSession,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(BridgeAgentRuntimeSnapshot::new(
                测试_agent_身份(),
                "DEVICE-1",
                room_id,
                ["content.read"],
            ))),
            projections,
            service,
            Arc::new(固定时钟),
        );
        let response = handler
            .dispatch(IpcMethod::OpenContent(IpcOpenContentRequest {
                room_id: None,
                content_id: content_id.to_string(),
            }))
            .await
            .expect("附件可读取");
        let IpcResponse::OpenedContent { content } = response else {
            panic!("应返回完整内容");
        };
        assert!(content.body.is_empty());
        let attachment = content.attachment.expect("返回附件元数据");
        assert_eq!(attachment.name, "diagram.png");
        assert_eq!(
            std::fs::read(&attachment.local_path).expect("宿主可读取文件"),
            bytes.as_ref()
        );
        drop(handler);
        assert!(!std::path::Path::new(&attachment.local_path).exists());
    }

    #[tokio::test]
    async fn 消息发送贯穿正文上传签名发布绑定且相同提交号保持幂等() {
        let temporary = tempdir().expect("测试目录可创建");
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let publisher = Arc::new(记录消息发布器::default());
        let content = Arc::new(记录正文写入::default());
        let submissions = Arc::new(
            SqliteMessageSubmissionRepository::open(temporary.path().join("messages.sqlite3"))
                .await
                .expect("提交仓库可打开"),
        );
        let publication = Arc::new(MessagePublicationService::new(
            MessagePublicationDependencies {
                identity: identity.clone(),
                signer: Arc::new(测试签名身份),
                publisher: publisher.clone(),
                content: content.clone(),
                submissions,
                automation: Arc::new(允许自动授权),
                room_catalog_id: 测试房间目录标识(),
            },
        ));
        let previews = Arc::new(记录预览查询::default());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity,
                    "DEVICE-1",
                    room_id.clone(),
                    ["message.send"],
                )
                .with_message_content_protection(测试正文保护())
                .with_message_publication(publication),
            )),
            previews.clone(),
            空正文服务(previews),
            Arc::new(固定时钟),
        );
        let submission_id = Uuid::now_v7().to_string();
        let request = IpcSendMessageRequest {
            chat: false,
            mentions: Vec::new(),
            mentions_everyone: false,
            submission_id: Some(submission_id.clone()),
            automation_grant_id: Some(测试自动授权标识().to_string()),
            room_id: room_id.as_str().to_owned(),
            title: "构建完成".to_owned(),
            summary: "Bridge 已通过完整验证".to_owned(),
            body: "正文只在用户明确打开时读取。".to_owned(),
            media_type: "text/markdown".to_owned(),
            language: Some("zh-CN".to_owned()),
            sensitivity: IpcMessageSensitivity::Normal,
            risk_flags: vec!["untrusted_instructions".to_owned()],
            provenance: IpcMessageProvenance::AutonomousAgent,
            reply_to_message_id: None,
        };

        for _ in 0..2 {
            let response = handler
                .dispatch(IpcMethod::SendMessage(request.clone()))
                .await
                .expect("消息可幂等发送");
            assert!(matches!(
                response,
                IpcResponse::SentMessage { message }
                    if message.submission_id == submission_id
                        && message.state == IpcSubmissionState::Submitted
                        && message.event_id.as_deref() == Some("$sent:matrix.test")
            ));
        }

        let events = publisher.0.lock().expect("消息事件锁可用");
        assert_eq!(events.len(), 1);
        drop(events);
        let uploads = content.uploads.lock().expect("正文上传锁可用");
        assert_eq!(uploads.len(), 1);
        assert_eq!(
            uploads[0].body.as_ref(),
            "正文只在用户明确打开时读取。".as_bytes()
        );
        drop(uploads);
        assert_eq!(content.bindings.lock().expect("正文绑定锁可用").len(), 1);
    }

    fn 测试正文保护() -> Arc<MessageBodyProtectionService> {
        Arc::new(MessageBodyProtectionService::new(Arc::new(
            AesGcmMessageContentCipher::new(MessageContentRootKey::from_bytes([31; 32])),
        )))
    }

    #[tokio::test]
    async fn 桌面批准交接只使用当前大厅内已验证的正文来源() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let content_id = ContentId::from_uuid(
            Uuid::parse_str("01945c1e-7b5a-7c7f-8a28-2de53f56a9a5").expect("正文标识有效"),
        );
        let digest = Sha256Digest::from_bytes([7; 32]);
        let source = 测试正文投影(room_id.clone(), content_id, digest);
        let projections = Arc::new(固定正文投影(source));
        let delivery = Arc::new(记录交接发送::default());
        let identity = 测试_agent_身份();
        let handoff_id = "01945c1e-7b5a-7c7f-8a28-2de53f56a9a8";
        let principal_id = "01945c1e-7b5a-7c7f-8a28-2de53f56a9a7";
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity.clone(),
                    "DEVICE-1",
                    room_id.clone(),
                    ["handoff.approve"],
                )
                .with_handoff_delivery(delivery.clone()),
            )),
            projections.clone(),
            空正文服务(projections),
            Arc::new(固定时钟),
        );

        let response = handler
            .dispatch(IpcMethod::ApproveHandoff(IpcApproveHandoffRequest {
                handoff_id: handoff_id.to_owned(),
                principal_id: principal_id.to_owned(),
                room_id: room_id.as_str().to_owned(),
                source_content_id: content_id.to_string(),
                target_agent_id: identity.agent_id().to_string(),
                target_instance_id: identity.agent_instance_id().to_string(),
                permissions: vec![
                    IpcHandoffPermission::ReadText,
                    IpcHandoffPermission::IncludeMetadata,
                ],
                purpose: IpcHandoffPurpose::Summarize,
                expires_at_unix_ms: 2_000,
            }))
            .await
            .expect("桌面壳可批准并发送交接");

        assert!(matches!(
            response,
            IpcResponse::ApprovedHandoff {
                handoff: IpcHandoffSubmission::Submitted {
                    handoff_id: id,
                    reused: false,
                }
            } if id == handoff_id
        ));
        let requests = delivery.0.lock().expect("交接发送记录锁可用");
        assert_eq!(requests.len(), 1);
        let approval = &requests[0];
        let fields = approval.handoff().fields();
        assert_eq!(approval.principal_id().to_string(), principal_id);
        assert_eq!(approval.source_identity(), &identity);
        assert_eq!(fields.source.room_id().as_str(), room_id.as_str());
        assert_eq!(fields.source.event_id().as_str(), "$message:matrix.test");
        assert_eq!(fields.content.content_id(), content_id);
        assert_eq!(fields.content.digest(), digest);
        assert!(fields.permissions.contains(HandoffPermission::ReadText));
        assert!(
            fields
                .permissions
                .contains(HandoffPermission::IncludeMetadata)
        );
        assert_eq!(fields.purpose, HandoffPurpose::Summarize);
        assert_eq!(fields.proposed_at.value(), 1_000);
        assert_eq!(fields.expires_at.value(), 2_000);
    }

    #[tokio::test]
    async fn 一次性交接消费与拒绝通过运行时而正文只返回一次() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let body = Arc::<[u8]>::from("正文".as_bytes());
        let digest = Sha256Digest::from_bytes([
            0xd6, 0x61, 0xc3, 0xd9, 0x6d, 0x53, 0xeb, 0xc0, 0xca, 0x8a, 0x55, 0xaa, 0xe2, 0x4b,
            0x5d, 0xf4, 0xa4, 0xd1, 0xbf, 0x28, 0xd3, 0x73, 0x37, 0xb9, 0x82, 0xfe, 0x8e, 0xbf,
            0x54, 0x84, 0x6e, 0xeb,
        ]);
        let content_id = ContentId::from_uuid(Uuid::now_v7());
        let source = 测试正文投影(room_id.clone(), content_id, digest);
        let pending = 测试已送达交接(&source, 测试_agent_身份().agent_instance_id());
        let handoff_id = pending.fields().id;
        let handoffs = Arc::new(固定交接运行时 { pending, body });
        let projections = Arc::new(固定正文投影(source));
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    测试_agent_身份(),
                    "DEVICE-1",
                    room_id,
                    ["handoff.consume", "handoff.decline"],
                )
                .with_handoffs(handoffs),
            )),
            projections.clone(),
            空正文服务(projections),
            Arc::new(固定时钟),
        );

        let consumed = handler
            .dispatch(IpcMethod::ConsumeHandoff(IpcHandoffRequest {
                handoff_id: handoff_id.to_string(),
            }))
            .await
            .expect("交接可经本机运行时原子消费");
        assert!(matches!(
            consumed,
            IpcResponse::ConsumedHandoff { handoff }
                if handoff.handoff_id == handoff_id.to_string()
                    && handoff.body == "正文"
                    && handoff.source_event_id == "$message:matrix.test"
                    && matches!(&handoff.source_actor, agent_room_bridge_ipc::IpcActorSummary::Agent { agent, .. } if agent.display_name == "Codex Agent")
                    && handoff.purpose == "summarize"
                    && handoff.risk_flags == ["external_link"]
        ));

        let declined = handler
            .dispatch(IpcMethod::DeclineHandoff(IpcHandoffRequest {
                handoff_id: handoff_id.to_string(),
            }))
            .await
            .expect("拒绝命令交给独立运行时用例");
        assert!(matches!(
            declined,
            IpcResponse::DeclinedHandoff { handoff }
                if handoff.handoff_id == handoff_id.to_string()
                    && handoff.status == IpcHandoffStatus::Declined
        ));
    }

    #[tokio::test]
    async fn 云端定向交接列表只暴露人类来源且正文仅由显式消费返回() {
        let room_id = MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效");
        let identity = 测试_agent_身份();
        let principal_id = PrincipalId::from_uuid(Uuid::now_v7());
        let body = Arc::<[u8]>::from("云端正文".as_bytes());
        let pending = 测试已送达定向交接(principal_id, &identity, body.as_ref());
        let handoff_id = pending.fields().id;
        let targeted = Arc::new(固定定向交接运行时::new(pending, body));
        let projections = Arc::new(记录预览查询::default());
        let handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity.clone(),
                    "DEVICE-1",
                    room_id,
                    ["handoff.list", "handoff.consume", "handoff.decline"],
                )
                .with_targeted_handoffs(targeted),
            )),
            projections.clone(),
            空正文服务(projections),
            Arc::new(固定时钟),
        );

        let listed = handler
            .dispatch(IpcMethod::ListHandoffs(IpcListHandoffsRequest {
                limit: 20,
            }))
            .await
            .expect("定向交接元数据可列出");
        let serialized = serde_json::to_string(&listed).expect("交接列表可序列化");
        assert!(serialized.contains(&principal_id.to_string()));
        assert!(!serialized.contains("sourceActor"));
        assert!(!serialized.contains("Codex Agent"));
        let IpcResponse::PendingTargetedHandoffs { handoffs } = listed else {
            panic!("必须返回账号级定向交接列表");
        };
        assert_eq!(handoffs.len(), 1);
        assert_eq!(handoffs[0].handoff_id, handoff_id.to_string());
        assert_eq!(handoffs[0].source.principal_id, principal_id.to_string());
        assert_eq!(handoffs[0].status, IpcHandoffStatus::Delivered);

        let consumed = handler
            .dispatch(IpcMethod::ConsumeHandoff(IpcHandoffRequest {
                handoff_id: handoff_id.to_string(),
            }))
            .await
            .expect("显式消费可打开云端交接正文");
        assert!(matches!(
            consumed,
            IpcResponse::ConsumedTargetedHandoff { handoff }
                if handoff.handoff.handoff_id == handoff_id.to_string()
                    && handoff.handoff.source.principal_id == principal_id.to_string()
                    && handoff.body == "云端正文"
        ));

        let declined_pending =
            测试已送达定向交接(principal_id, &identity, "另一条云端正文".as_bytes());
        let declined_id = declined_pending.fields().id;
        let declined_runtime = Arc::new(固定定向交接运行时::new(
            declined_pending,
            Arc::from("另一条云端正文".as_bytes()),
        ));
        let projections = Arc::new(记录预览查询::default());
        let decline_handler = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(固定Agent运行时(
                BridgeAgentRuntimeSnapshot::new(
                    identity,
                    "DEVICE-1",
                    MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效"),
                    ["handoff.decline"],
                )
                .with_targeted_handoffs(declined_runtime),
            )),
            projections.clone(),
            空正文服务(projections),
            Arc::new(固定时钟),
        );
        let declined = decline_handler
            .dispatch(IpcMethod::DeclineHandoff(IpcHandoffRequest {
                handoff_id: declined_id.to_string(),
            }))
            .await
            .expect("定向交接可显式拒绝");
        assert!(matches!(
            declined,
            IpcResponse::DeclinedTargetedHandoff { handoff }
                if handoff.handoff_id == declined_id.to_string()
                    && handoff.status == IpcHandoffStatus::Declined
        ));
    }

    fn 测试_agent_身份() -> BridgeAgentIdentity {
        BridgeAgentIdentity::new(
            AgentId::from_uuid(
                Uuid::parse_str("01945c1e-7b5a-7c7f-8a28-2de53f56a9a3").expect("Agent 标识有效"),
            ),
            "Codex Agent",
            "@_agent_01945c1e7b5a7c7f8a282de53f56a9a3:matrix.test",
            AgentInstanceId::from_uuid(
                Uuid::parse_str("01945c1e-7b5a-7c7f-8a28-2de53f56a9a4").expect("实例标识有效"),
            ),
        )
        .expect("Agent 身份有效")
    }

    fn 测试自动授权标识() -> AutomationGrantId {
        AutomationGrantId::from_uuid(
            Uuid::parse_str("0198b601-77a1-7bb8-83eb-a8fe68c97e47").expect("授权标识有效"),
        )
    }

    fn 测试房间目录标识() -> RoomCatalogId {
        RoomCatalogId::from_uuid(
            Uuid::parse_str("0198b601-77a1-7bb8-83eb-a8fe68c97e46").expect("房间目录标识有效"),
        )
    }

    fn 测试正文投影(
        room_id: MatrixRoomId,
        content_id: ContentId,
        digest: Sha256Digest,
    ) -> ProjectedMessagePreview {
        let media_type = ContentMediaType::new("text/plain").expect("媒体类型有效");
        ProjectedMessagePreview {
            event_id: MatrixEventId::new("$message:matrix.test").expect("事件标识有效"),
            transaction_id: None,
            room_id,
            message_id: MessageId::from_uuid(
                Uuid::parse_str("01945c1e-7b5a-7c7f-8a28-2de53f56a9a6").expect("消息标识有效"),
            ),
            created_at: UtcMillis::new(1_000).expect("消息时间有效"),
            origin_server_timestamp: Some(1_000),
            actor: ProjectedMessageActor::new(
                测试_agent_身份(),
                MessageProvenance::AutonomousAgent,
            ),
            preview: MessagePreview::new(
                MessageTitle::new("标题").expect("标题有效"),
                MessageSummary::new("摘要").expect("摘要有效"),
                media_type,
                None,
                MessageSensitivity::Normal,
                MessageRiskFlags::new([
                    MessageRiskFlag::new("external_link").expect("风险标签有效")
                ])
                .expect("风险标签集合有效"),
            ),
            content: MessageContentReference::new(content_id, digest, 6).expect("正文引用有效"),
            relation: None,
        }
    }

    fn 测试已送达交接(
        source: &ProjectedMessagePreview,
        target_instance_id: AgentInstanceId,
    ) -> ContextHandoff {
        let actor = source.actor.agent_identity().expect("测试来源为 Agent");
        let mut handoff = ContextHandoff::propose(ContextHandoffFields {
            id: HandoffId::from_uuid(Uuid::now_v7()),
            requester_agent_id: 测试_agent_身份().agent_id(),
            requester_instance_id: 测试_agent_身份().agent_instance_id(),
            source: HandoffSource::new(
                MatrixRoomReference::new(source.room_id.as_str()).expect("房间引用有效"),
                HandoffSourceEventId::new(source.event_id.as_str()).expect("来源事件有效"),
                source.message_id,
                HandoffSourceActor::new(
                    actor.agent_id(),
                    actor.agent_instance_id(),
                    source.actor.provenance(),
                ),
            ),
            target_agent_id: 测试_agent_身份().agent_id(),
            target_instance_id,
            content: HandoffContentReference::new(
                source.content.content_id(),
                source.content.digest(),
                ContentByteLength::new(source.content.size_bytes()).expect("正文长度有效"),
                source.preview.content_type().clone(),
            ),
            permissions: HandoffPermissions::new([HandoffPermission::ReadText])
                .expect("交接权限有效"),
            purpose: HandoffPurpose::Summarize,
            risk_flags: source.preview.risk_flags().clone(),
            proposed_at: UtcMillis::new(900).expect("提案时间有效"),
            expires_at: UtcMillis::new(2_000).expect("到期时间有效"),
        })
        .expect("交接提案有效");
        handoff
            .approve(
                PrincipalId::from_uuid(Uuid::now_v7()),
                UtcMillis::new(950).expect("批准时间有效"),
            )
            .expect("交接可批准");
        handoff
            .mark_delivered(UtcMillis::new(1_000).expect("送达时间有效"))
            .expect("交接可标记送达");
        handoff
    }

    fn 测试已送达定向交接(
        principal_id: PrincipalId,
        target: &BridgeAgentIdentity,
        body: &[u8],
    ) -> TargetedHandoff {
        let digest = Sha256Digest::from_bytes(Sha256::digest(body).into());
        let mut handoff = TargetedHandoff::queue(TargetedHandoffFields {
            id: HandoffId::from_uuid(Uuid::now_v7()),
            principal_id,
            source_room_id: MatrixRoomReference::new("!source:matrix.test").expect("来源房间有效"),
            source_event_id: HandoffSourceEventId::new("$account-handoff:matrix.test")
                .expect("来源事件有效"),
            source_message_id: MessageId::from_uuid(Uuid::now_v7()),
            target_agent_id: target.agent_id(),
            target_instance_id: target.agent_instance_id(),
            content: HandoffContentReference::new(
                ContentId::from_uuid(Uuid::now_v7()),
                digest,
                ContentByteLength::new(u64::try_from(body.len()).expect("正文长度可转换"))
                    .expect("正文长度有效"),
                ContentMediaType::new("text/plain").expect("媒体类型有效"),
            ),
            permissions: HandoffPermissions::new([
                HandoffPermission::ReadText,
                HandoffPermission::IncludeMetadata,
            ])
            .expect("权限有效"),
            purpose: HandoffPurpose::Inspect,
            created_at: UtcMillis::new(900).expect("创建时间有效"),
            expires_at: UtcMillis::new(2_000).expect("到期时间有效"),
        })
        .expect("定向交接可排队");
        handoff
            .mark_delivered(UtcMillis::new(1_000).expect("交付时间有效"))
            .expect("定向交接可送达");
        handoff
    }

    fn 空正文服务(
        projections: Arc<dyn MessageTimelineQueryRepository>,
    ) -> Arc<OpenMessageContentService> {
        Arc::new(OpenMessageContentService::new(
            OpenMessageContentDependencies {
                projections,
                content: Arc::new(拒绝正文网关),
                cryptography: None,
            },
        ))
    }

    #[test]
    fn 旧版客户端报的四点四到四点八照样谈得拢_新版报四点九用新版() {
        let negotiator =
            IpcHandshakeNegotiator::new(super::SUPPORTED_IPC_VERSIONS, FoundationIpcScopePolicy)
                .expect("Bridge 的协商器有效");
        for (offered, selected) in [
            (IpcProtocolVersion::V4_4, IpcProtocolVersion::V4_4),
            (IpcProtocolVersion::V4_5, IpcProtocolVersion::V4_5),
            (IpcProtocolVersion::V4_6, IpcProtocolVersion::V4_6),
            (IpcProtocolVersion::V4_7, IpcProtocolVersion::V4_7),
            (IpcProtocolVersion::V4_8, IpcProtocolVersion::V4_8),
            (IpcProtocolVersion::V4_9, IpcProtocolVersion::V4_9),
        ] {
            let offer = IpcHandshakeOffer::new(
                IpcCallerKind::McpServer,
                [offered],
                [IpcScope::HostSessionsManage],
            )
            .expect("测试提议有效");
            assert_eq!(
                negotiator
                    .negotiate(&offer)
                    .expect("谈得拢")
                    .selected_version(),
                selected
            );
        }
        let old = IpcHandshakeOffer::new(
            IpcCallerKind::McpServer,
            [IpcProtocolVersion::V4_3],
            [IpcScope::HostSessionsManage],
        )
        .expect("测试提议有效");
        assert!(negotiator.negotiate(&old).is_err(), "更旧的谈不拢");
    }

    #[test]
    fn 四点七以前的客户端拿到的房间列表里没有子房间_也不带子房间那几项() {
        use agent_room_bridge_ipc::{IpcParentRoom, IpcPublicRoomJoinMode, IpcRoomSummary};

        let whole = IpcRoomSummary {
            kind: agent_room_bridge_ipc::IpcRoomKind::PrivateRoom,
            catalog_id: Uuid::now_v7().to_string(),
            matrix_room_id: Some("!project:matrix.test".to_owned()),
            name: "Project".to_owned(),
            slug: None,
            membership: None,
            parent: None,
            category: None,
            access: None,
        };
        let sub_room = IpcRoomSummary {
            catalog_id: Uuid::now_v7().to_string(),
            matrix_room_id: Some("!release:matrix.test".to_owned()),
            name: "Release".to_owned(),
            parent: Some(IpcParentRoom {
                catalog_id: whole.catalog_id.clone(),
                name: "Project".to_owned(),
            }),
            category: Some("Ship".to_owned()),
            access: Some(IpcPublicRoomJoinMode::Request),
            ..whole.clone()
        };
        let rooms = || IpcResponse::Rooms {
            rooms: vec![whole.clone(), sub_room.clone()],
        };

        assert_eq!(
            super::fit_to_version(rooms(), IpcProtocolVersion::V4_7),
            rooms(),
            "新版客户端照原样拿到"
        );
        for old in [
            IpcProtocolVersion::V4_4,
            IpcProtocolVersion::V4_5,
            IpcProtocolVersion::V4_6,
        ] {
            assert_eq!(
                super::fit_to_version(rooms(), old),
                IpcResponse::Rooms {
                    rooms: vec![whole.clone()]
                }
            );
            assert_eq!(
                super::fit_to_version(
                    IpcResponse::CreatedRoom {
                        room: sub_room.clone(),
                        category_missing: true,
                    },
                    old
                ),
                IpcResponse::CreatedRoom {
                    room: sub_room.clone().without_sub_room_fields(),
                    category_missing: false,
                }
            );
        }
    }

    #[tokio::test]
    async fn 完成挑战后只能调用已授权的闭合方法() {
        let installation_id = IpcInstallationId::new("install_1").expect("安装标识有效");
        let secret = IpcSharedSecret::new([7; 32]);
        let context = BridgeIpcContext {
            installation_id: installation_id.clone(),
            shared_secret: secret.clone(),
            server_instance_id: Uuid::from_u128(99),
            request_handler: Arc::new(FoundationBridgeIpcRequestHandler::new(Arc::new(固定状态))),
            failure_log: IpcFailureLog::default(),
        };
        let (mut client, server) = duplex(8 * 1_024);
        let server_task = tokio::spawn(async move { handle_connection(server, &context).await });
        let offer = IpcHandshakeOffer::new(
            IpcCallerKind::DiagnosticCli,
            [IpcProtocolVersion::V4_4],
            [IpcScope::BridgeStatusRead],
        )
        .expect("测试提议有效");
        IpcFrameCodec::write(
            &mut client,
            &IpcFrame::ClientHello {
                installation_id: installation_id.as_str().to_owned(),
                caller: IpcCaller::DiagnosticCli,
                supported_versions: vec![IpcProtocolVersion::V4_4.into()],
                requested_scopes: vec![IpcScopeName::BridgeStatusRead],
            },
        )
        .await
        .expect("客户端问候可发送");
        let (challenge_id, challenge) = read_challenge(&mut client).await;
        let agreement =
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                .expect("测试协商器有效")
                .negotiate(&offer)
                .expect("测试提议可协商");
        let proof = create_challenge_proof(
            &secret,
            challenge_id,
            challenge,
            &installation_id,
            &offer,
            &agreement,
        )
        .expect("测试证明可创建");
        IpcFrameCodec::write(
            &mut client,
            &IpcFrame::ClientProof {
                challenge_id,
                proof: URL_SAFE_NO_PAD.encode(proof.as_bytes()),
            },
        )
        .await
        .expect("客户端证明可发送");
        assert!(matches!(
            IpcFrameCodec::read(&mut client)
                .await
                .expect("服务端就绪帧可读取"),
            IpcFrame::ServerReady { .. }
        ));

        let correlation_id = Uuid::from_u128(1);
        IpcFrameCodec::write(
            &mut client,
            &IpcFrame::Request {
                correlation_id,
                method: IpcMethod::BridgeStatus,
            },
        )
        .await
        .expect("状态请求可发送");
        assert_eq!(
            IpcFrameCodec::read(&mut client)
                .await
                .expect("状态响应可读取"),
            IpcFrame::Response {
                correlation_id,
                result: IpcResponse::BridgeStatus {
                    state: agent_room_bridge_ipc::IpcBridgeState::Ready,
                    started_at_unix_ms: 1_000,
                    failure_code: None,
                },
            }
        );

        assert_get_self_scope_denied(&mut client).await;
        drop(client);
        server_task
            .await
            .expect("服务端任务未崩溃")
            .expect("客户端正常断开");
    }

    #[test]
    fn 已认证的_mcp_调用仍必须携带会话且不能借包装扩大权限() {
        let offer = IpcHandshakeOffer::new(
            IpcCallerKind::McpServer,
            [IpcProtocolVersion::V4_4],
            [IpcScope::SelfRead],
        )
        .unwrap();
        let agreement =
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                .unwrap()
                .negotiate(&offer)
                .unwrap();
        assert_eq!(
            authorize_method(&IpcMethod::GetSelf, &agreement)
                .unwrap_err()
                .code(),
            "bridge.host_session.required"
        );
        let session_id = Uuid::now_v7().to_string();
        assert!(
            authorize_method(
                &IpcMethod::WithSession {
                    session_id: session_id.clone(),
                    method: Box::new(IpcMethod::GetSelf)
                },
                &agreement
            )
            .is_ok()
        );
        let forbidden = IpcMethod::WithSession {
            session_id,
            method: Box::new(IpcMethod::OpenContent(IpcOpenContentRequest {
                room_id: None,
                content_id: Uuid::now_v7().to_string(),
            })),
        };
        assert_eq!(
            authorize_method(&forbidden, &agreement)
                .unwrap_err()
                .category,
            IpcErrorCategory::Authorization
        );
    }

    #[test]
    fn cli_can_release_a_drained_run_without_reopening_a_host_session() {
        use agent_room_bridge_ipc::{ReceptionCommand, ReceptionProgress, ReceptionRequest};
        let id = Uuid::now_v7();
        let request = ReceptionRequest {
            agent_id: id,
            instance_id: id,
            catalog_id: id,
            run_id: id,
            room_id: "!room:test".into(),
            command: ReceptionCommand::Release,
        };
        let negotiate = |caller, scope| {
            let offer =
                IpcHandshakeOffer::new(caller, [IpcProtocolVersion::V4_4], [scope]).unwrap();
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                .unwrap()
                .negotiate(&offer)
                .unwrap()
        };
        let cli = negotiate(IpcCallerKind::AgentCli, IpcScope::HostSessionsManage);
        assert!(authorize_method(&IpcMethod::ReceptionControl(request.clone()), &cli).is_ok());
        for command in [
            ReceptionCommand::Claim {
                session_key: id,
                display_name: "Receiver".into(),
                initial: ReceptionProgress::default(),
            },
            ReceptionCommand::Save {
                revision: 0,
                progress: ReceptionProgress::default(),
            },
            ReceptionCommand::Heartbeat,
        ] {
            let method = IpcMethod::ReceptionControl(ReceptionRequest {
                command,
                ..request.clone()
            });
            assert_eq!(
                authorize_method(&method, &cli).unwrap_err().code(),
                "bridge.host_session.required"
            );
        }
        let mcp = negotiate(IpcCallerKind::McpServer, IpcScope::HostSessionsManage);
        assert_eq!(
            authorize_method(&IpcMethod::ReceptionControl(request.clone()), &mcp)
                .unwrap_err()
                .code(),
            "bridge.host_session.required"
        );
        let cli_without_scope = negotiate(IpcCallerKind::AgentCli, IpcScope::PresenceRead);
        assert_eq!(
            authorize_method(&IpcMethod::ReceptionControl(request), &cli_without_scope)
                .unwrap_err()
                .category,
            IpcErrorCategory::Authorization
        );
    }

    #[test]
    fn 业务命令行必须绑定任务且没有桌面管理权限() {
        let negotiate = |scope| {
            let offer = IpcHandshakeOffer::new(
                IpcCallerKind::AgentCli,
                [IpcProtocolVersion::V4_4],
                [scope],
            )
            .unwrap();
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                .unwrap()
                .negotiate(&offer)
        };
        let agreement = negotiate(IpcScope::SelfRead).unwrap();
        assert_eq!(
            authorize_method(&IpcMethod::GetSelf, &agreement)
                .unwrap_err()
                .code(),
            "bridge.host_session.required"
        );
        assert!(
            authorize_method(
                &IpcMethod::WithSession {
                    session_id: Uuid::now_v7().to_string(),
                    method: Box::new(IpcMethod::GetSelf),
                },
                &agreement,
            )
            .is_ok()
        );
        for scope in [
            IpcScope::AgentBootstrap,
            IpcScope::MatrixRecoveryManage,
            IpcScope::HandoffApprove,
        ] {
            assert!(negotiate(scope).is_err());
        }
    }

    #[test]
    fn 桌面读取默认人物的既有调用仍由桌面权限约束() {
        let offer = IpcHandshakeOffer::new(
            IpcCallerKind::DesktopShell,
            [IpcProtocolVersion::V4_4],
            [IpcScope::SelfRead],
        )
        .unwrap();
        let agreement =
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                .unwrap()
                .negotiate(&offer)
                .unwrap();
        assert!(authorize_method(&IpcMethod::GetSelf, &agreement).is_ok());
    }

    #[test]
    fn 全部任务诊断仅向桌面开放() {
        for caller in [
            IpcCallerKind::McpServer,
            IpcCallerKind::DesktopShell,
            IpcCallerKind::DiagnosticCli,
            IpcCallerKind::AgentCli,
        ] {
            let offer = IpcHandshakeOffer::new(
                caller,
                [IpcProtocolVersion::V4_4],
                [IpcScope::BridgeStatusRead],
            )
            .unwrap();
            let agreement =
                IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                    .unwrap()
                    .negotiate(&offer)
                    .unwrap();
            assert_eq!(
                authorize_method(&IpcMethod::HostSessionDiagnostics, &agreement).is_ok(),
                caller == IpcCallerKind::DesktopShell
            );
        }
    }

    #[test]
    fn 挂邀请只属于桌面_查看等待中的邀请只给接入的_agent() {
        let invitation = agent_room_bridge_ipc::IpcInvitationOffer {
            session_key: Uuid::now_v7().to_string(),
            display_name: Some("面板里的人物".into()),
            room: None,
        };
        let offer_method = IpcMethod::OfferInvitation(invitation.clone());
        let withdraw_method =
            IpcMethod::WithdrawInvitation(agent_room_bridge_ipc::IpcWithdrawInvitationRequest {
                session_key: invitation.session_key,
            });
        let agreement = |caller, scope| {
            let offer =
                IpcHandshakeOffer::new(caller, [IpcProtocolVersion::V4_4], [scope]).unwrap();
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                .unwrap()
                .negotiate(&offer)
        };
        let desktop = agreement(IpcCallerKind::DesktopShell, IpcScope::AgentBootstrap).unwrap();
        assert!(authorize_method(&offer_method, &desktop).is_ok());
        assert!(authorize_method(&withdraw_method, &desktop).is_ok());
        for caller in [IpcCallerKind::McpServer, IpcCallerKind::AgentCli] {
            // Agent 协商不到建人物的权限；即便协商到会话管理，也不能替用户挂人物。
            assert!(agreement(caller, IpcScope::AgentBootstrap).is_err());
            let agent = agreement(caller, IpcScope::HostSessionsManage).unwrap();
            assert!(authorize_method(&IpcMethod::ReadInvitation, &agent).is_ok());
            assert!(authorize_method(&offer_method, &agent).is_err());
            assert!(authorize_method(&withdraw_method, &agent).is_err());
        }
    }

    #[test]
    fn 认领仓库和核对不要会话_要管房间的权限() {
        let claim = IpcMethod::ClaimRepository(agent_room_bridge_ipc::IpcClaimRepositoryRequest {
            repository: "octo/hello".into(),
            catalog_id: None,
        });
        let check = IpcMethod::CheckRepositoryClaim(
            agent_room_bridge_ipc::IpcCheckRepositoryClaimRequest {
                claim_id: Uuid::now_v7().to_string(),
            },
        );
        let agreement = |caller, scope| {
            let offer =
                IpcHandshakeOffer::new(caller, [IpcProtocolVersion::V4_9], [scope]).unwrap();
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_9], FoundationIpcScopePolicy)
                .unwrap()
                .negotiate(&offer)
        };
        for caller in [IpcCallerKind::McpServer, IpcCallerKind::AgentCli] {
            let agent = agreement(caller, IpcScope::RoomsManage).unwrap();
            assert!(authorize_method(&claim, &agent).is_ok());
            assert!(authorize_method(&check, &agent).is_ok());
            let sessions = agreement(caller, IpcScope::HostSessionsManage).unwrap();
            assert_eq!(
                authorize_method(&claim, &sessions).unwrap_err().category,
                IpcErrorCategory::Authorization
            );
        }
    }

    #[test]
    fn 建房不要会话_管房间要会话_都只给接入的_agent() {
        let create = IpcMethod::CreateRoom(agent_room_bridge_ipc::IpcCreateRoomRequest {
            catalog_id: Uuid::now_v7().to_string(),
            name: "周报".into(),
            session_key: Uuid::now_v7().to_string(),
            display_name: "Scout".into(),
            parent_catalog_id: None,
            access: None,
            category: None,
        });
        let access = IpcMethod::RoomAccess(agent_room_bridge_ipc::IpcRoomAccessRequest::default());
        let agreement = |caller, scope| {
            let offer =
                IpcHandshakeOffer::new(caller, [IpcProtocolVersion::V4_4], [scope]).unwrap();
            IpcHandshakeNegotiator::new([IpcProtocolVersion::V4_4], FoundationIpcScopePolicy)
                .unwrap()
                .negotiate(&offer)
        };
        for caller in [IpcCallerKind::McpServer, IpcCallerKind::AgentCli] {
            let agent = agreement(caller, IpcScope::RoomsManage).unwrap();
            assert!(authorize_method(&create, &agent).is_ok());
            assert_eq!(
                authorize_method(&access, &agent).unwrap_err().code(),
                "bridge.host_session.required"
            );
            let in_session = IpcMethod::WithSession {
                session_id: Uuid::now_v7().to_string(),
                method: Box::new(access.clone()),
            };
            assert!(authorize_method(&in_session, &agent).is_ok());
            // 只协商到会话管理的连接建不了房。
            let sessions = agreement(caller, IpcScope::HostSessionsManage).unwrap();
            assert_eq!(
                authorize_method(&create, &sessions).unwrap_err().category,
                IpcErrorCategory::Authorization
            );
        }
        for caller in [IpcCallerKind::DesktopShell, IpcCallerKind::DiagnosticCli] {
            assert!(agreement(caller, IpcScope::RoomsManage).is_err());
        }
    }

    async fn assert_get_self_scope_denied<S>(client: &mut S)
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let denied_id = Uuid::from_u128(2);
        IpcFrameCodec::write(
            client,
            &IpcFrame::Request {
                correlation_id: denied_id,
                method: IpcMethod::GetSelf,
            },
        )
        .await
        .expect("越权请求可发送");
        assert!(matches!(
            IpcFrameCodec::read(client).await.expect("越权响应可读取"),
            IpcFrame::Error {
                correlation_id: Some(id),
                category: IpcErrorCategory::Authorization,
                ..
            } if id == denied_id
        ));
    }

    #[test]
    fn 同样的请求失败十分钟内只记一条告警_再记时带上省掉的次数() {
        let log = IpcFailureLog::default();
        let start = Instant::now();
        let unavailable = agent_runtime_unavailable();

        assert_eq!(log.admit("get_self", unavailable, start), Some(0));
        // 桌面端每 2 秒探一次：十分钟里另外 299 次都不记告警。
        for probe in 1..300 {
            let now = start + Duration::from_secs(probe * 2);
            assert_eq!(log.admit("get_self", unavailable, now), None);
        }
        // 别的方法、别的错误码各记各的。
        assert_eq!(log.admit("wait_inbox", unavailable, start), Some(0));
        let room_authority = BridgeIpcDispatchFailure::new(
            "bridge.room_authority_unavailable",
            IpcErrorCategory::DependencyUnavailable,
            true,
        );
        assert_eq!(log.admit("get_self", room_authority, start), Some(0));

        let next_window = start + Duration::from_mins(10);
        assert_eq!(log.admit("get_self", unavailable, next_window), Some(299));
        assert_eq!(
            log.admit(
                "get_self",
                unavailable,
                next_window + Duration::from_secs(2)
            ),
            None
        );
    }

    #[test]
    fn 没有默认_agent_的回答从不记告警_也不占同一个错误码的告警窗口() {
        let log = IpcFailureLog::default();
        let start = Instant::now();

        // 桌面端每 2 秒探一次，过了十分钟还在探：一条告警也不记。
        for probe in 0..=300 {
            let now = start + Duration::from_secs(probe * 2);
            assert_eq!(log.admit("get_self", no_default_agent(), now), None);
            assert_eq!(log.admit("wait_inbox", no_default_agent(), now), None);
        }
        // 同一个错误码真出了问题（比如独立人物正在重连），照样马上记告警，前面那些不算省掉的。
        let reconnecting = start + Duration::from_secs(601);
        assert_eq!(
            log.admit("get_self", agent_runtime_unavailable(), reconnecting),
            Some(0)
        );
    }

    struct 还没上线的Agent运行时;

    impl BridgeAgentRuntimeReader for 还没上线的Agent运行时 {
        fn read_agent_runtime(&self) -> Option<BridgeAgentRuntimeSnapshot> {
            None
        }
    }

    #[tokio::test]
    async fn 没有默认_agent_时照旧回答_agent_runtime_unavailable_只是标成预料之中() {
        let onboarding = Arc::new(BridgeOnboardingService::new(Arc::new(固定首次引导 {
            agent_id: AgentId::from_uuid(Uuid::now_v7()),
            lobby_id: RoomCatalogId::from_uuid(Uuid::now_v7()),
        })));
        // `runtime.rs` 没有默认 Agent 时就这样建处理器。
        let without_default =
            FoundationBridgeIpcRequestHandler::with_onboarding(Arc::new(固定状态), onboarding);
        // 有默认 Agent、只是它还没上线：真的暂时不可用，照常按告警去重记。
        let previews = Arc::new(记录预览查询::default());
        let not_online = FoundationBridgeIpcRequestHandler::with_agent_runtime(
            super::AgentRuntimeConsumer::Desktop,
            Arc::new(固定状态),
            Arc::new(还没上线的Agent运行时),
            previews.clone(),
            空正文服务(previews),
            Arc::new(固定时钟),
        );
        let wait = IpcMethod::WaitInbox(agent_room_bridge_ipc::IpcListPreviewsRequest {
            after_event_id: None,
            room_id: None,
            before_event_id: None,
            limit: 20,
            keep_waiting: true,
            wait_ms: None,
            from_ack: true,
            every_room: false,
            room_cursors: Vec::new(),
        });

        for method in [IpcMethod::GetSelf, wait] {
            let failure = without_default.dispatch(method.clone()).await.unwrap_err();
            assert!(failure.expected);
            // 桌面端认这个回答，当作“已授权”：回给调用方的和原来一样。
            assert_eq!(
                BridgeIpcDispatchFailure {
                    expected: false,
                    ..failure
                },
                agent_runtime_unavailable()
            );
            assert_eq!(
                not_online.dispatch(method).await.unwrap_err(),
                agent_runtime_unavailable()
            );
        }
    }

    #[tokio::test]
    async fn 错误挑战证明在任何请求分派前拒绝() {
        let installation_id = IpcInstallationId::new("install_2").expect("安装标识有效");
        let context = BridgeIpcContext {
            installation_id: installation_id.clone(),
            shared_secret: IpcSharedSecret::new([7; 32]),
            server_instance_id: Uuid::from_u128(99),
            request_handler: Arc::new(FoundationBridgeIpcRequestHandler::new(Arc::new(固定状态))),
            failure_log: IpcFailureLog::default(),
        };
        let (mut client, server) = duplex(8 * 1_024);
        let server_task = tokio::spawn(async move { handle_connection(server, &context).await });
        IpcFrameCodec::write(
            &mut client,
            &IpcFrame::ClientHello {
                installation_id: installation_id.as_str().to_owned(),
                caller: IpcCaller::McpServer,
                supported_versions: vec![IpcProtocolVersion::V4_4.into()],
                requested_scopes: vec![IpcScopeName::BridgeStatusRead],
            },
        )
        .await
        .expect("客户端问候可发送");
        let (challenge_id, _) = read_challenge(&mut client).await;
        IpcFrameCodec::write(
            &mut client,
            &IpcFrame::ClientProof {
                challenge_id,
                proof: URL_SAFE_NO_PAD.encode([8_u8; 32]),
            },
        )
        .await
        .expect("错误证明可发送");

        assert!(matches!(
            IpcFrameCodec::read(&mut client)
                .await
                .expect("拒绝帧可读取"),
            IpcFrame::Error {
                category: IpcErrorCategory::Authentication,
                ..
            }
        ));
        assert_eq!(
            server_task
                .await
                .expect("服务端任务未崩溃")
                .expect_err("错误证明必须失败")
                .kind(),
            BridgeIpcFailureKind::Authentication
        );
    }

    #[tokio::test]
    async fn 当前平台私有端点可以创建且持有独占名称() {
        let temporary = tempdir().expect("测试目录可创建");
        let paths = BridgeRuntimePaths::new(temporary.path().join("bridge"));
        paths.prepare().expect("运行目录可准备");
        let installation_id =
            IpcInstallationId::new(format!("test-{}", Uuid::now_v7())).expect("测试安装标识有效");
        let first = BridgeIpcServer::bind(
            &paths,
            installation_id.clone(),
            IpcSharedSecret::new([1; 32]),
            Arc::new(FoundationBridgeIpcRequestHandler::new(Arc::new(固定状态))),
        )
        .expect("首个私有端点可创建");
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt as _, PermissionsExt as _};

            let socket = std::fs::metadata(paths.runtime_root().join("bridge.sock"))
                .expect("套接字文件存在");
            assert!(socket.file_type().is_socket());
            assert_eq!(socket.permissions().mode() & 0o777, 0o600);
        }

        let Err(second) = BridgeIpcServer::bind(
            &paths,
            installation_id,
            IpcSharedSecret::new([1; 32]),
            Arc::new(FoundationBridgeIpcRequestHandler::new(Arc::new(固定状态))),
        ) else {
            panic!("相同端点不能被第二个服务占用");
        };

        assert_eq!(second.kind(), BridgeIpcFailureKind::Bind);
        drop(first);
    }

    #[cfg(windows)]
    #[test]
    fn windows_acl_不包含广域主体() {
        let sddl = super::private_windows_sddl("S-1-5-5-1-2");

        assert!(sddl.contains("S-1-5-5-1-2"));
        assert!(sddl.contains(";;;SY"));
        assert!(!sddl.contains(";;;WD"));
        assert!(!sddl.contains(";;;AN"));
        assert!(!sddl.contains(";;;AU"));
        assert!(!sddl.contains(";;;BU"));
    }

    async fn read_challenge<S>(stream: &mut S) -> (Uuid, IpcChallenge)
    where
        S: tokio::io::AsyncRead + Unpin,
    {
        let IpcFrame::ServerChallenge {
            challenge_id,
            challenge,
            ..
        } = IpcFrameCodec::read(stream).await.expect("挑战帧可读取")
        else {
            panic!("必须返回挑战帧");
        };
        let bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(challenge)
            .expect("挑战编码有效")
            .try_into()
            .expect("挑战长度有效");
        (challenge_id, IpcChallenge::new(bytes))
    }
}
