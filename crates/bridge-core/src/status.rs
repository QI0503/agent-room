use std::{collections::BTreeMap, sync::Arc, time::Duration};

use agent_room_application::ports::{
    Clock, MatrixEventId, MatrixEventType, MatrixFailure, MatrixGateway, MatrixRoomId,
    MatrixStateEvent, MatrixStateKey,
};
use agent_room_domain::{
    DomainError,
    agent_lifecycle::{RECEPTION_FRESHNESS_MS, WAITING_LEASE_MS},
    agent_status::{
        AgentStatusDetails, AgentStatusLease, AgentStatusSnapshot, AgentStatusVisibility,
        AgentWorkStatus,
    },
    time::{DurationMillis, UtcMillis},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::{SecondsFormat, TimeZone as _, Utc};
use serde::Serialize;
use serde_json::Value;
use uuid::{Uuid, Version};

use crate::agent_identity::BridgeAgentIdentity;
use crate::ports::{
    AgentStatusStatePublisher, BridgeCredentialFailure, DeviceSigningIdentity,
    StatusEventIdentifierFactory,
};
use crate::presence::{AgentQuotaSummary, same_quota_content};

const STATUS_EVENT_TYPE: &str = "io.github.rainyflash.agentroom.agent.status.v1";
/// 正在等待时，上一条的 `waitingUntil` 剩不到这么久就续发一条。通常续租会先到，这只是保底。
const WAITING_RENEWAL_MARGIN_MS: i64 = 60_000;
/// 没在等待时，最近读取时间至少比上一条晚这么久，才值得单独发一条。
const POLL_REPORT_INTERVAL_MS: i64 = 60_000;
/// 发状态的一方这么久收不到新的等待，就当等待已被取消（例如进程被杀），主动清除等待信号。
pub const WAIT_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAgentState {
    Disconnected,
    Available,
    Running,
    AwaitingInput,
    Blocked,
    Succeeded,
}

impl HostAgentState {
    pub const fn work_status(self) -> AgentWorkStatus {
        match self {
            Self::Disconnected => AgentWorkStatus::Offline,
            Self::Available => AgentWorkStatus::Idle,
            Self::Running => AgentWorkStatus::Working,
            Self::AwaitingInput => AgentWorkStatus::WaitingInput,
            Self::Blocked => AgentWorkStatus::Blocked,
            Self::Succeeded => AgentWorkStatus::Completed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStatusIntent {
    host_state: HostAgentState,
    details: Option<AgentStatusDetails>,
    last_polled_at: Option<UtcMillis>,
    waiting: bool,
    quota: Option<AgentQuotaSummary>,
}

impl AgentStatusIntent {
    pub const fn new(host_state: HostAgentState, details: Option<AgentStatusDetails>) -> Self {
        Self {
            host_state,
            details,
            last_polled_at: None,
            waiting: false,
            quota: None,
        }
    }

    #[must_use]
    pub fn with_quota(mut self, quota: Option<AgentQuotaSummary>) -> Self {
        self.quota = quota;
        self
    }

    pub const fn quota(&self) -> Option<&AgentQuotaSummary> {
        self.quota.as_ref()
    }

    #[must_use]
    pub const fn with_last_polled_at(mut self, value: Option<UtcMillis>) -> Self {
        self.last_polled_at = value;
        self
    }

    pub const fn last_polled_at(&self) -> Option<UtcMillis> {
        self.last_polled_at
    }

    /// Agent 此刻是否阻塞在收件等待里。等待截止由发布服务按发布时间算：`listeningUntil` 加 15 秒
    /// 给旧版读取方，`waitingUntil` 加 3 分钟给新版读取方。清除要靠调用方：等待结束、或
    /// [`WAIT_IDLE_TIMEOUT`] 内没再等时改回 `false`。
    #[must_use]
    pub const fn with_waiting(mut self, waiting: bool) -> Self {
        self.waiting = waiting;
        self
    }

    pub const fn waiting(&self) -> bool {
        self.waiting
    }

    fn snapshot(
        &self,
        visibility: AgentStatusVisibility,
    ) -> Result<AgentStatusSnapshot, DomainError> {
        let details = match visibility {
            AgentStatusVisibility::Coarse => None,
            AgentStatusVisibility::Detailed => self.details.clone(),
        };
        AgentStatusSnapshot::new(self.host_state.work_status(), visibility, details)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentStatusRoomTarget {
    room_id: MatrixRoomId,
    visibility: AgentStatusVisibility,
}

impl AgentStatusRoomTarget {
    pub const fn new(room_id: MatrixRoomId, visibility: AgentStatusVisibility) -> Self {
        Self {
            room_id,
            visibility,
        }
    }

    pub const fn room_id(&self) -> &MatrixRoomId {
        &self.room_id
    }

    pub const fn visibility(&self) -> AgentStatusVisibility {
        self.visibility
    }
}

pub type AgentStatusIdentity = BridgeAgentIdentity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentStatusLeasePolicy {
    lifetime: DurationMillis,
    renewal_interval: DurationMillis,
    renewal_jitter: DurationMillis,
}

impl AgentStatusLeasePolicy {
    /// 创建状态租约及续租抖动策略。
    ///
    /// # Errors
    ///
    /// 抖动不小于基础间隔，或最晚续租时间不早于租约到期时返回错误。
    pub fn new(
        lifetime: DurationMillis,
        renewal_interval: DurationMillis,
        renewal_jitter: DurationMillis,
    ) -> Result<Self, StatusPublicationFailure> {
        let latest_renewal = renewal_interval
            .value()
            .checked_add(renewal_jitter.value())
            .ok_or_else(|| {
                StatusPublicationFailure::new(StatusPublicationFailureKind::InvalidConfiguration)
            })?;
        if renewal_jitter >= renewal_interval || latest_renewal >= lifetime.value() {
            return Err(StatusPublicationFailure::new(
                StatusPublicationFailureKind::InvalidConfiguration,
            ));
        }
        Ok(Self {
            lifetime,
            renewal_interval,
            renewal_jitter,
        })
    }

    fn renewal_delay(self, entropy: u64) -> DurationMillis {
        let minimum = self.renewal_interval.value() - self.renewal_jitter.value();
        let width = self
            .renewal_jitter
            .value()
            .saturating_mul(2)
            .saturating_add(1);
        let delay = minimum.saturating_add(entropy % width);
        DurationMillis::new(delay).expect("续租策略保证延迟非零")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPublicationReason {
    Initial,
    StatusChanged,
    VisibilityChanged,
    Renewal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusPublicationOutcome {
    Published {
        event_id: MatrixEventId,
        reason: StatusPublicationReason,
        lease: AgentStatusLease,
        renew_at: UtcMillis,
    },
    NotDue {
        renew_at: UtcMillis,
        lease_expires_at: UtcMillis,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPublicationFailureKind {
    InvalidConfiguration,
    InvalidIdentity,
    InvalidIntent,
    InvalidIdentifier,
    SigningUnavailable,
    Serialization,
    Matrix,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusPublicationFailure {
    kind: StatusPublicationFailureKind,
    matrix_failure: Option<MatrixFailure>,
}

impl StatusPublicationFailure {
    const fn new(kind: StatusPublicationFailureKind) -> Self {
        Self {
            kind,
            matrix_failure: None,
        }
    }

    /// Matrix 那边没写成。
    pub const fn matrix(failure: MatrixFailure) -> Self {
        Self {
            kind: StatusPublicationFailureKind::Matrix,
            matrix_failure: Some(failure),
        }
    }

    pub const fn kind(self) -> StatusPublicationFailureKind {
        self.kind
    }

    pub const fn matrix_failure(self) -> Option<MatrixFailure> {
        self.matrix_failure
    }
}

pub type StatusPublicationResult<T> = Result<T, StatusPublicationFailure>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PublishedRoomStatus {
    snapshot: AgentStatusSnapshot,
    renew_at: UtcMillis,
    lease_expires_at: UtcMillis,
    last_polled_at: Option<UtcMillis>,
    /// 上一条带的 `waitingUntil`；那时没在等待则为空。
    waiting_until: Option<UtcMillis>,
    quota: Option<AgentQuotaSummary>,
}

impl PublishedRoomStatus {
    /// 同一状态、同一可见性下，这次要不要再发一条。等待期间不再按轮询重发，只跟着续租走。
    fn renewal_due(&self, intent: &AgentStatusIntent, now: UtcMillis) -> bool {
        let waiting_changed = self.waiting_until.is_some() != intent.waiting;
        let waiting_lapsing = intent.waiting
            && self.waiting_until.is_some_and(|until| {
                now.value().saturating_add(WAITING_RENEWAL_MARGIN_MS) >= until.value()
            });
        let polled_later = !intent.waiting
            && intent.last_polled_at.is_some_and(|polled| {
                self.last_polled_at
                    .is_none_or(|old| polled.value() - old.value() >= POLL_REPORT_INTERVAL_MS)
            });
        let quota_changed = !same_quota_content(self.quota.as_ref(), intent.quota.as_ref());
        now >= self.renew_at || waiting_changed || waiting_lapsing || polled_later || quota_changed
    }
}

pub struct AgentStatusPublicationService {
    identity: AgentStatusIdentity,
    signer: Arc<dyn DeviceSigningIdentity>,
    publisher: Arc<dyn AgentStatusStatePublisher>,
    identifiers: Arc<dyn StatusEventIdentifierFactory>,
    clock: Arc<dyn Clock>,
    policy: AgentStatusLeasePolicy,
    published_rooms: BTreeMap<MatrixRoomId, PublishedRoomStatus>,
}

pub struct AgentStatusPublicationDependencies {
    pub identity: AgentStatusIdentity,
    pub signer: Arc<dyn DeviceSigningIdentity>,
    pub publisher: Arc<dyn AgentStatusStatePublisher>,
    pub identifiers: Arc<dyn StatusEventIdentifierFactory>,
    pub clock: Arc<dyn Clock>,
}

impl AgentStatusPublicationService {
    pub fn new(
        dependencies: AgentStatusPublicationDependencies,
        policy: AgentStatusLeasePolicy,
    ) -> Self {
        Self {
            identity: dependencies.identity,
            signer: dependencies.signer,
            publisher: dependencies.publisher,
            identifiers: dependencies.identifiers,
            clock: dependencies.clock,
            policy,
            published_rooms: BTreeMap::new(),
        }
    }

    pub const fn identity(&self) -> &AgentStatusIdentity {
        &self.identity
    }

    /// 在首次发布、状态变化、可见性变化、开始或结束等待、续租到期时写入 Matrix 房间状态。
    ///
    /// # Errors
    ///
    /// 意图、标识、签名、序列化或 Matrix 发布失败时返回稳定错误；失败不会推进续租游标。
    pub async fn publish_if_due(
        &mut self,
        target: &AgentStatusRoomTarget,
        intent: &AgentStatusIntent,
        entropy: u64,
    ) -> StatusPublicationResult<StatusPublicationOutcome> {
        let now = self.clock.now();
        if intent.last_polled_at.is_some_and(|polled| polled > now) {
            return Err(StatusPublicationFailure::new(
                StatusPublicationFailureKind::InvalidIntent,
            ));
        }
        let snapshot = intent.snapshot(target.visibility()).map_err(|_| {
            StatusPublicationFailure::new(StatusPublicationFailureKind::InvalidIntent)
        })?;
        let reason = if let Some(previous) = self.published_rooms.get(target.room_id()) {
            if previous.snapshot.status() != snapshot.status() {
                StatusPublicationReason::StatusChanged
            } else if previous.snapshot.visibility() != snapshot.visibility() {
                StatusPublicationReason::VisibilityChanged
            } else if previous.renewal_due(intent, now) {
                StatusPublicationReason::Renewal
            } else {
                return Ok(StatusPublicationOutcome::NotDue {
                    renew_at: previous.renew_at,
                    lease_expires_at: previous.lease_expires_at,
                });
            }
        } else {
            StatusPublicationReason::Initial
        };
        let lease = AgentStatusLease::issue(
            self.identity.agent_instance_id(),
            snapshot.clone(),
            now,
            self.policy.lifetime,
        )
        .map_err(|_| StatusPublicationFailure::new(StatusPublicationFailureKind::InvalidIntent))?;
        let waiting = intent.waiting.then(|| waiting_window(now)).transpose()?;
        let quota = intent.quota.as_ref();
        let event = self.state_event(&lease, intent.last_polled_at, waiting, quota)?;
        let event_id = self
            .publisher
            .publish(target.room_id(), &event)
            .await
            .map_err(StatusPublicationFailure::matrix)?;
        let renew_at = now
            .checked_add(self.policy.renewal_delay(entropy))
            .map_err(|_| {
                StatusPublicationFailure::new(StatusPublicationFailureKind::InvalidConfiguration)
            })?;
        self.published_rooms.insert(
            target.room_id().clone(),
            PublishedRoomStatus {
                snapshot,
                renew_at,
                lease_expires_at: lease.expires_at(),
                last_polled_at: intent.last_polled_at,
                waiting_until: waiting.map(|window| window.waiting_until),
                quota: intent.quota.clone(),
            },
        );
        Ok(StatusPublicationOutcome::Published {
            event_id,
            reason,
            lease,
            renew_at,
        })
    }

    /// 写一张名片（`liveness: "presence"`）：只说这是哪个 Agent，在不在线、在不在等消息去看
    /// Matrix 的在线状态，不续租。旧版读的一边要的必填项照旧带上：`idle`、`coarse`、从此刻起的
    /// 名义租约（`specs/agent-liveness/design.md`）。
    ///
    /// # Errors
    ///
    /// 标识、签名、序列化或 Matrix 发布失败时返回稳定错误。
    pub async fn publish_card(
        &self,
        target: &AgentStatusRoomTarget,
    ) -> StatusPublicationResult<MatrixEventId> {
        self.publish_card_with_quota(target, None).await
    }

    /// 写一张带可选额度摘要的名片（`liveness: "presence"`）。
    ///
    /// # Errors
    ///
    /// 标识、签名、序列化或 Matrix 发布失败时返回稳定错误。
    pub async fn publish_card_with_quota(
        &self,
        target: &AgentStatusRoomTarget,
        quota: Option<&AgentQuotaSummary>,
    ) -> StatusPublicationResult<MatrixEventId> {
        let snapshot =
            AgentStatusSnapshot::new(AgentWorkStatus::Idle, AgentStatusVisibility::Coarse, None)
                .map_err(|_| {
                    StatusPublicationFailure::new(StatusPublicationFailureKind::InvalidIntent)
                })?;
        let lease = AgentStatusLease::issue(
            self.identity.agent_instance_id(),
            snapshot,
            self.clock.now(),
            self.policy.lifetime,
        )
        .map_err(|_| StatusPublicationFailure::new(StatusPublicationFailureKind::InvalidIntent))?;
        let mut content = self.unsigned_content(&lease, |unsigned| {
            unsigned.quota = quota.cloned();
            Ok(())
        })?;
        let Some(object) = content.as_object_mut() else {
            return Err(StatusPublicationFailure::new(
                StatusPublicationFailureKind::Serialization,
            ));
        };
        // 名片不说在不在等：旧版读到 `listeningUntil` 会当成知道它在不在等。
        object.remove("listeningUntil");
        object.insert("liveness".to_owned(), Value::String("presence".to_owned()));
        let event = self.signed_state_event(content)?;
        self.publisher
            .publish(target.room_id(), &event)
            .await
            .map_err(StatusPublicationFailure::matrix)
    }

    /// 房间里读到的这条状态就是这个实例此刻的名片：是名片，身份（ID、名字、Matrix ID、实例）
    /// 都没变，用不着再写。不验签：能改这条状态的人随时都能再改，验了也挡不住。
    pub fn is_current_card(&self, content: &Value) -> bool {
        let actor = &content["actor"];
        content["liveness"] == "presence"
            && actor["agent"]["agentId"] == self.identity.agent_id().to_string()
            && actor["agent"]["displayName"] == self.identity.display_name()
            && actor["agent"]["matrixUserId"] == self.identity.matrix_user_id().as_str()
            && actor["instanceId"] == self.identity.agent_instance_id().to_string()
    }

    /// 同时核对名片身份与当前额度内容是否一致（忽略仅 `updatedAt` 变化）。
    pub fn is_current_card_with_quota(
        &self,
        content: &Value,
        expected_quota: Option<&AgentQuotaSummary>,
    ) -> bool {
        if !self.is_current_card(content) {
            return false;
        }
        let observed = content
            .get("quota")
            .and_then(|value| serde_json::from_value::<AgentQuotaSummary>(value.clone()).ok());
        same_quota_content(observed.as_ref(), expected_quota)
    }

    /// 名片不续租。还在用旧接口发状态的宿主问起来，就回名义上的租约：从此刻起算。
    ///
    /// # Errors
    ///
    /// 租约时长加上此刻超出时间范围时返回配置错误。
    pub fn card_outcome(&self) -> StatusPublicationResult<StatusPublicationOutcome> {
        let lease_expires_at =
            self.clock
                .now()
                .checked_add(self.policy.lifetime)
                .map_err(|_| {
                    StatusPublicationFailure::new(
                        StatusPublicationFailureKind::InvalidConfiguration,
                    )
                })?;
        Ok(StatusPublicationOutcome::NotDue {
            renew_at: lease_expires_at,
            lease_expires_at,
        })
    }

    fn state_event(
        &self,
        lease: &AgentStatusLease,
        last_polled_at: Option<UtcMillis>,
        waiting: Option<WaitingWindow>,
        quota: Option<&AgentQuotaSummary>,
    ) -> StatusPublicationResult<MatrixStateEvent> {
        let content = self.unsigned_content(lease, |unsigned| {
            unsigned.last_polled_at = last_polled_at.map(rfc3339).transpose()?;
            if let Some(window) = waiting {
                unsigned.listening_until = Some(rfc3339(window.listening_until)?);
                unsigned.waiting_until = Some(rfc3339(window.waiting_until)?);
            }
            unsigned.quota = quota.cloned();
            Ok(())
        })?;
        self.signed_state_event(content)
    }

    /// 还没签名的状态内容，`fill` 补上租约写法才有的等待字段。
    fn unsigned_content(
        &self,
        lease: &AgentStatusLease,
        fill: impl FnOnce(&mut UnsignedStatusEvent<'_>) -> StatusPublicationResult<()>,
    ) -> StatusPublicationResult<Value> {
        let event_id = self.identifiers.event_id();
        let correlation_id = self.identifiers.correlation_id();
        if event_id.get_version() != Some(Version::SortRand)
            || correlation_id.get_version() != Some(Version::SortRand)
        {
            return Err(StatusPublicationFailure::new(
                StatusPublicationFailureKind::InvalidIdentifier,
            ));
        }
        let mut unsigned =
            UnsignedStatusEvent::new(&self.identity, lease, event_id, correlation_id)?;
        fill(&mut unsigned)?;
        serde_json::to_value(unsigned)
            .map_err(|_| StatusPublicationFailure::new(StatusPublicationFailureKind::Serialization))
    }

    fn signed_state_event(&self, mut content: Value) -> StatusPublicationResult<MatrixStateEvent> {
        let canonical = serde_jcs::to_vec(&content).map_err(|_| {
            StatusPublicationFailure::new(StatusPublicationFailureKind::Serialization)
        })?;
        let signature = self.signer.sign(&canonical).map_err(map_signing_failure)?;
        let Some(content_object) = content.as_object_mut() else {
            return Err(StatusPublicationFailure::new(
                StatusPublicationFailureKind::Serialization,
            ));
        };
        content_object.insert(
            "signature".to_owned(),
            Value::String(URL_SAFE_NO_PAD.encode(signature.as_bytes())),
        );
        MatrixStateEvent::new(
            MatrixEventType::new(STATUS_EVENT_TYPE).map_err(|_| {
                StatusPublicationFailure::new(StatusPublicationFailureKind::Serialization)
            })?,
            MatrixStateKey::from_agent_instance_id(self.identity.agent_instance_id()),
            content,
        )
        .map_err(|_| StatusPublicationFailure::new(StatusPublicationFailureKind::Serialization))
    }
}

pub struct MatrixStatusStatePublisher {
    gateway: Arc<dyn MatrixGateway>,
}

impl MatrixStatusStatePublisher {
    pub fn new(gateway: Arc<dyn MatrixGateway>) -> Self {
        Self { gateway }
    }
}

impl AgentStatusStatePublisher for MatrixStatusStatePublisher {
    fn publish<'a>(
        &'a self,
        room_id: &'a MatrixRoomId,
        event: &'a MatrixStateEvent,
    ) -> agent_room_application::ports::PortFuture<
        'a,
        agent_room_application::ports::MatrixResult<MatrixEventId>,
    > {
        self.gateway.send_state_event(room_id, event)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnsignedStatusEvent<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    last_polled_at: Option<String>,
    /// 旧版读取方只认它，最多比发布时间晚 15 秒。没在等待时写 `null`，表示支持等待证据。
    listening_until: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_until: Option<String>,
    schema_version: &'static str,
    event_type: &'static str,
    id: Uuid,
    created_at: String,
    actor: StatusActor<'a>,
    correlation_id: Uuid,
    status: &'static str,
    visibility: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_summary: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<f64>,
    lease_expires_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    quota: Option<AgentQuotaSummary>,
}

impl<'a> UnsignedStatusEvent<'a> {
    fn new(
        identity: &'a AgentStatusIdentity,
        lease: &'a AgentStatusLease,
        event_id: Uuid,
        correlation_id: Uuid,
    ) -> StatusPublicationResult<Self> {
        let details = lease.snapshot().details();
        Ok(Self {
            last_polled_at: None,
            listening_until: None,
            waiting_until: None,
            schema_version: "1.0",
            event_type: STATUS_EVENT_TYPE,
            id: event_id,
            created_at: rfc3339(lease.published_at())?,
            actor: StatusActor {
                agent: StatusAgent {
                    agent_id: identity.agent_id().as_uuid(),
                    display_name: identity.display_name(),
                    matrix_user_id: identity.matrix_user_id().as_str(),
                },
                instance_id: identity.agent_instance_id().as_uuid(),
                provenance: "autonomous_agent",
            },
            correlation_id,
            status: lease.snapshot().status().as_str(),
            visibility: lease.snapshot().visibility().as_str(),
            task_summary: details
                .and_then(AgentStatusDetails::task_summary)
                .map(agent_room_domain::agent_status::AgentTaskSummary::as_str),
            started_at: details
                .and_then(AgentStatusDetails::started_at)
                .map(rfc3339)
                .transpose()?,
            progress: details
                .and_then(AgentStatusDetails::progress)
                .map(agent_room_domain::agent_status::AgentTaskProgress::fraction),
            lease_expires_at: rfc3339(lease.expires_at())?,
            quota: None,
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusActor<'a> {
    agent: StatusAgent<'a>,
    instance_id: Uuid,
    provenance: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusAgent<'a> {
    agent_id: Uuid,
    display_name: &'a str,
    matrix_user_id: &'a str,
}

/// 这一条等待信号的两个截止时间，都从发布时间算起。
#[derive(Debug, Clone, Copy)]
struct WaitingWindow {
    listening_until: UtcMillis,
    waiting_until: UtcMillis,
}

fn waiting_window(published_at: UtcMillis) -> StatusPublicationResult<WaitingWindow> {
    let after = |millis: i64| {
        UtcMillis::new(published_at.value().saturating_add(millis)).map_err(|_| {
            StatusPublicationFailure::new(StatusPublicationFailureKind::InvalidConfiguration)
        })
    };
    Ok(WaitingWindow {
        listening_until: after(RECEPTION_FRESHNESS_MS)?,
        waiting_until: after(WAITING_LEASE_MS)?,
    })
}

fn rfc3339(value: UtcMillis) -> StatusPublicationResult<String> {
    Utc.timestamp_millis_opt(value.value())
        .single()
        .map(|timestamp| timestamp.to_rfc3339_opts(SecondsFormat::Millis, true))
        .ok_or_else(|| StatusPublicationFailure::new(StatusPublicationFailureKind::Serialization))
}

const fn map_signing_failure(_failure: BridgeCredentialFailure) -> StatusPublicationFailure {
    StatusPublicationFailure::new(StatusPublicationFailureKind::SigningUnavailable)
}
