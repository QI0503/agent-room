use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use agent_room_application::ports::{
    Clock, DeviceProofVerifier, DeviceSignature, MatrixEventId, MatrixEventType, MatrixFailure,
    MatrixFailureKind, MatrixOperation, MatrixResult, MatrixRoomId, MatrixRoomStatePosition,
    MatrixRoomSync, MatrixRoomSyncKind, MatrixSyncBatch, MatrixSyncToken, MatrixTimelineEvent,
    MatrixUserId, MatrixUserPresence, PortFuture,
};
use agent_room_bridge_core::{
    agent_verification::{
        AgentEventAuthenticationDecision, AgentEventAuthenticationFailure,
        AgentEventAuthenticationFailureKind, AgentEventAuthenticator,
    },
    presence::{
        MatrixPresenceReader, PresenceLeasePolicy, PresenceProjectionBatch,
        PresenceProjectionFailure, PresenceProjectionRepository, PresenceQuery,
        PresenceRoomProjectionMode, PresenceSyncDependencies, PresenceSyncFailureKind,
        PresenceSyncIssueReason, PresenceSyncService,
    },
};
use agent_room_domain::{
    agent_lifecycle::MatrixPresenceState,
    agent_status::AgentWorkStatus,
    devices::DevicePublicSigningKey,
    ids::{AgentId, AgentInstanceId},
    time::{DurationMillis, UtcMillis},
};
use agent_room_identity_adapter::{Ed25519DeviceProofVerifier, Ed25519DeviceSigningKey};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use uuid::Uuid;

const ACTOR_AGENT_ID: &str = "01945c1e-7b5a-7c7f-8a28-2de53f56a9a3";
const ACTOR_INSTANCE_ID: &str = "01945c1e-7b5a-7c7f-8a28-2de53f56a9a4";
const ACTOR_MATRIX_ID: &str = "@agent:matrix.test";
const NOW_UNIX_MS: i64 = 1_777_032_000_000;
const NOW_RFC3339: &str = "2026-04-24T12:00:00.000Z";
const EXPIRY_RFC3339: &str = "2026-04-24T12:05:00.000Z";

struct 固定时钟;

impl Clock for 固定时钟 {
    fn now(&self) -> UtcMillis {
        UtcMillis::new(NOW_UNIX_MS).expect("测试时间有效")
    }
}

struct 验签认证器 {
    public_key: DevicePublicSigningKey,
    fail: AtomicBool,
    historical_revoked: AtomicBool,
}

impl AgentEventAuthenticator for 验签认证器 {
    fn authenticate<'a>(
        &'a self,
        _agent_id: AgentId,
        _instance_id: AgentInstanceId,
        _origin_server_timestamp: UtcMillis,
        canonical_event: &'a [u8],
        signature: &'a DeviceSignature,
    ) -> PortFuture<'a, Result<AgentEventAuthenticationDecision, AgentEventAuthenticationFailure>>
    {
        if self.fail.load(Ordering::SeqCst) {
            return Box::pin(async {
                Err(AgentEventAuthenticationFailure::new(
                    AgentEventAuthenticationFailureKind::Unavailable,
                ))
            });
        }
        let decision =
            if Ed25519DeviceProofVerifier.verify(&self.public_key, canonical_event, signature) {
                if self.historical_revoked.load(Ordering::SeqCst) {
                    AgentEventAuthenticationDecision::TrustedHistoricalRevoked
                } else {
                    AgentEventAuthenticationDecision::Trusted
                }
            } else {
                AgentEventAuthenticationDecision::InvalidSignature
            };
        Box::pin(async move { Ok(decision) })
    }
}

#[derive(Default)]
struct 记录投影仓库 {
    batches: Mutex<Vec<PresenceProjectionBatch>>,
}

impl PresenceProjectionRepository for 记录投影仓库 {
    fn apply<'a>(
        &'a self,
        batch: &'a PresenceProjectionBatch,
    ) -> PortFuture<'a, Result<(), PresenceProjectionFailure>> {
        self.batches
            .lock()
            .expect("Presence 投影记录锁可用")
            .push(batch.clone());
        Box::pin(async { Ok(()) })
    }

    fn list<'a>(
        &'a self,
        _query: &'a PresenceQuery,
    ) -> PortFuture<
        'a,
        Result<
            Vec<agent_room_bridge_core::presence::PresenceObservation>,
            PresenceProjectionFailure,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }
}

struct 测试夹具 {
    signing_key: Ed25519DeviceSigningKey,
    authenticator: Arc<验签认证器>,
    projections: Arc<记录投影仓库>,
}

impl 测试夹具 {
    fn new() -> Self {
        let signing_key = Ed25519DeviceSigningKey::generate().expect("测试私钥可生成");
        let public_key = signing_key.public_key().expect("测试公钥可读取");
        Self {
            signing_key,
            authenticator: Arc::new(验签认证器 {
                public_key,
                fail: AtomicBool::new(false),
                historical_revoked: AtomicBool::new(false),
            }),
            projections: Arc::new(记录投影仓库::default()),
        }
    }

    fn service(&self) -> PresenceSyncService {
        self.service_with(self.projections.clone())
    }

    fn service_with(
        &self,
        projections: Arc<dyn PresenceProjectionRepository>,
    ) -> PresenceSyncService {
        PresenceSyncService::new(
            PresenceSyncDependencies {
                authenticator: self.authenticator.clone(),
                projections,
                clock: Arc::new(固定时钟),
            },
            PresenceLeasePolicy::new(
                DurationMillis::new(300_000).expect("最大租约有效"),
                DurationMillis::new(15_000).expect("时钟偏差有效"),
            )
            .expect("Presence 策略有效"),
        )
    }
}

/// 还没拿到在线状态的人；记下一个（问到或没问到）就不再给它。
#[derive(Default)]
struct 待问仓库 {
    pending: Mutex<BTreeSet<MatrixUserId>>,
    recorded: Mutex<Vec<(String, Option<MatrixPresenceState>)>>,
}

impl PresenceProjectionRepository for 待问仓库 {
    fn apply<'a>(
        &'a self,
        _batch: &'a PresenceProjectionBatch,
    ) -> PortFuture<'a, Result<(), PresenceProjectionFailure>> {
        Box::pin(async { Ok(()) })
    }

    fn list<'a>(
        &'a self,
        _query: &'a PresenceQuery,
    ) -> PortFuture<
        'a,
        Result<
            Vec<agent_room_bridge_core::presence::PresenceObservation>,
            PresenceProjectionFailure,
        >,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn presence_wanted(
        &self,
        _now: UtcMillis,
        limit: usize,
    ) -> PortFuture<'_, Result<Vec<MatrixUserId>, PresenceProjectionFailure>> {
        let wanted = self
            .pending
            .lock()
            .unwrap()
            .iter()
            .take(limit)
            .cloned()
            .collect();
        Box::pin(async { Ok(wanted) })
    }

    fn record_fetched_presence<'a>(
        &'a self,
        user_id: &'a MatrixUserId,
        presence: Option<&'a MatrixUserPresence>,
        _fetched_at: UtcMillis,
    ) -> PortFuture<'a, Result<(), PresenceProjectionFailure>> {
        self.pending.lock().unwrap().remove(user_id);
        self.recorded.lock().unwrap().push((
            user_id.as_str().to_owned(),
            presence.map(MatrixUserPresence::state),
        ));
        Box::pin(async { Ok(()) })
    }
}

/// 名字里带 `down` 的问不到，其余都在线。
#[derive(Default)]
struct 在线状态服务器 {
    asked: Mutex<Vec<String>>,
}

impl MatrixPresenceReader for 在线状态服务器 {
    fn read_presence<'a>(
        &'a self,
        user_id: &'a MatrixUserId,
    ) -> PortFuture<'a, MatrixResult<MatrixUserPresence>> {
        self.asked.lock().unwrap().push(user_id.as_str().to_owned());
        let answer = if user_id.as_str().contains("down") {
            Err(MatrixFailure::new(
                MatrixOperation::ReadPresence,
                MatrixFailureKind::DependencyUnavailable,
            ))
        } else {
            Ok(MatrixUserPresence::new(
                user_id.clone(),
                MatrixPresenceState::Online,
                Some(0),
            ))
        };
        Box::pin(async move { answer })
    }
}

#[tokio::test]
async fn 只有已入房且签名可信的短租约状态进入投影() {
    let fixture = 测试夹具::new();
    let sync = sync_with_state(vec![
        membership_event("join"),
        signed_status_event(
            &fixture.signing_key,
            "$status:matrix.test",
            "working",
            NOW_RFC3339,
            EXPIRY_RFC3339,
            10,
        ),
    ]);

    let outcome = fixture
        .service()
        .process(&sync, true)
        .await
        .expect("可信状态可进入投影");

    assert_eq!(outcome.accepted_statuses(), 1);
    assert_eq!(outcome.membership_changes(), 1);
    assert!(outcome.issues().is_empty());
    let batches = fixture
        .projections
        .batches
        .lock()
        .expect("Presence 投影记录锁可用");
    let room = &batches[0].rooms()[0];
    assert_eq!(room.mode(), PresenceRoomProjectionMode::Replace);
    assert!(room.memberships()[0].joined());
    assert_eq!(room.presences()[0].status(), AgentWorkStatus::Working);
    assert_eq!(
        room.presences()[0].identity().matrix_user_id().as_str(),
        ACTOR_MATRIX_ID
    );
    assert_eq!(
        room.presences()[0].lease_expires_at().value(),
        NOW_UNIX_MS + 315_000
    );
}

#[tokio::test]
async fn 等待信号受签名和时限保护并读取房间统一归档规则() {
    use agent_room_application::agent_roster::AGENT_ROSTER_POLICY_EVENT_TYPE;
    let fixture = 测试夹具::new();
    let mut payload = status_payload("idle", NOW_RFC3339, EXPIRY_RFC3339);
    payload["lastPolledAt"] = json!(NOW_RFC3339);
    payload["listeningUntil"] = json!("2026-04-24T12:00:15.000Z");
    sign_payload(&fixture.signing_key, &mut payload);
    let policy = MatrixTimelineEvent::new(
        Some(MatrixEventId::new("$policy:matrix.test").unwrap()),
        Some(MatrixUserId::new("@service:matrix.test").unwrap()),
        MatrixEventType::new(AGENT_ROSTER_POLICY_EVENT_TYPE).unwrap(),
        Some(String::new()),
        None,
        Some(1),
        json!({ "schemaVersion": 1, "archiveAfterDays": 30 }),
    )
    .unwrap();
    let mut tampered = payload.clone();
    tampered["listeningUntil"] = json!("2026-04-24T12:00:14.000Z");
    let mut excessive = status_payload("idle", NOW_RFC3339, EXPIRY_RFC3339);
    excessive["listeningUntil"] = json!("2026-04-24T12:00:16.000Z");
    sign_payload(&fixture.signing_key, &mut excessive);
    let outcome = fixture
        .service()
        .process(
            &sync_with_state(vec![
                membership_event("join"),
                policy,
                status_timeline_event("$valid:matrix.test", payload, 2),
                status_timeline_event("$tampered:matrix.test", tampered, 3),
                status_timeline_event("$excessive:matrix.test", excessive, 4),
            ]),
            true,
        )
        .await
        .expect("同步成功");
    assert_eq!(outcome.accepted_statuses(), 1);
    assert_eq!(outcome.issues().len(), 2);
    let batches = fixture.projections.batches.lock().unwrap();
    let room = &batches[0].rooms()[0];
    assert_eq!(room.policy().unwrap().archive_after_days(), 30);
    assert_eq!(
        room.presences()[0].listening_until().unwrap().value(),
        NOW_UNIX_MS + 15_000
    );
}

#[tokio::test]
async fn 新版的等待租约取较晚的截止且超过三分钟整条作废() {
    let fixture = 测试夹具::new();
    let mut payload = status_payload("idle", NOW_RFC3339, EXPIRY_RFC3339);
    payload["listeningUntil"] = json!("2026-04-24T12:00:15.000Z");
    payload["waitingUntil"] = json!("2026-04-24T12:03:00.000Z");
    sign_payload(&fixture.signing_key, &mut payload);
    let mut excessive = status_payload("idle", NOW_RFC3339, EXPIRY_RFC3339);
    excessive["listeningUntil"] = json!("2026-04-24T12:00:15.000Z");
    excessive["waitingUntil"] = json!("2026-04-24T12:03:00.001Z");
    sign_payload(&fixture.signing_key, &mut excessive);
    let outcome = fixture
        .service()
        .process(
            &sync_with_state(vec![
                membership_event("join"),
                status_timeline_event("$valid:matrix.test", payload, 2),
                status_timeline_event("$excessive:matrix.test", excessive, 3),
            ]),
            true,
        )
        .await
        .expect("同步成功");
    assert_eq!(outcome.accepted_statuses(), 1);
    assert_eq!(outcome.issues().len(), 1);
    let batches = fixture.projections.batches.lock().unwrap();
    assert_eq!(
        batches[0].rooms()[0].presences()[0]
            .listening_until()
            .unwrap()
            .value(),
        NOW_UNIX_MS + 180_000
    );
}

#[tokio::test]
async fn 篡改签名与超长租约被逐条隔离而不污染投影() {
    let fixture = 测试夹具::new();
    let mut tampered_payload = status_payload("working", NOW_RFC3339, EXPIRY_RFC3339);
    sign_payload(&fixture.signing_key, &mut tampered_payload);
    tampered_payload["status"] = json!("blocked");
    let tampered = status_timeline_event("$tampered:matrix.test", tampered_payload, 10);
    let overlong = signed_status_event(
        &fixture.signing_key,
        "$overlong:matrix.test",
        "working",
        NOW_RFC3339,
        "2026-04-24T12:05:00.001Z",
        11,
    );
    let sync = sync_with_state(vec![membership_event("join"), tampered, overlong]);

    let outcome = fixture
        .service()
        .process(&sync, true)
        .await
        .expect("坏事件只应被隔离");

    assert_eq!(outcome.accepted_statuses(), 0);
    assert_eq!(
        outcome
            .issues()
            .iter()
            .map(|issue| issue.reason)
            .collect::<Vec<_>>(),
        vec![
            PresenceSyncIssueReason::InvalidSignature,
            PresenceSyncIssueReason::InvalidLease,
        ]
    );
    let batches = fixture
        .projections
        .batches
        .lock()
        .expect("Presence 投影记录锁可用");
    assert!(batches[0].rooms()[0].presences().is_empty());
}

#[tokio::test]
async fn 状态段位于时间线之后时不会让旧时间线状态覆盖当前状态() {
    let fixture = 测试夹具::new();
    let timeline = vec![signed_status_event(
        &fixture.signing_key,
        "$stale:matrix.test",
        "working",
        NOW_RFC3339,
        EXPIRY_RFC3339,
        9,
    )];
    let state = vec![
        membership_event("join"),
        signed_status_event(
            &fixture.signing_key,
            "$current:matrix.test",
            "idle",
            NOW_RFC3339,
            EXPIRY_RFC3339,
            10,
        ),
    ];
    let room = MatrixRoomSync::new(
        room_id(),
        MatrixRoomSyncKind::Joined,
        false,
        None,
        timeline,
        state,
    )
    .with_state_position(MatrixRoomStatePosition::AfterTimeline);
    let sync = MatrixSyncBatch::new(
        MatrixSyncToken::new("after-timeline-state").expect("同步游标有效"),
        vec![room],
    );

    let outcome = fixture
        .service()
        .process(&sync, false)
        .await
        .expect("当前状态可投影");

    assert_eq!(outcome.accepted_statuses(), 1);
    let batches = fixture
        .projections
        .batches
        .lock()
        .expect("Presence 投影记录锁可用");
    assert_eq!(
        batches[0].rooms()[0].presences()[0].status(),
        AgentWorkStatus::Idle
    );
}

#[tokio::test]
async fn 验签依赖不可用时不提交任何_presence_投影() {
    let fixture = 测试夹具::new();
    fixture.authenticator.fail.store(true, Ordering::SeqCst);
    let sync = sync_with_state(vec![
        membership_event("join"),
        signed_status_event(
            &fixture.signing_key,
            "$status:matrix.test",
            "working",
            NOW_RFC3339,
            EXPIRY_RFC3339,
            10,
        ),
    ]);

    let failure = fixture
        .service()
        .process(&sync, true)
        .await
        .expect_err("验签基础设施故障必须中止批次");

    assert_eq!(failure.kind(), PresenceSyncFailureKind::Authentication);
    assert!(
        fixture
            .projections
            .batches
            .lock()
            .expect("Presence 投影记录锁可用")
            .is_empty()
    );
}

#[tokio::test]
async fn 撤销前的可信历史状态被强制降级为离线() {
    let fixture = 测试夹具::new();
    fixture
        .authenticator
        .historical_revoked
        .store(true, Ordering::SeqCst);
    let sync = sync_with_state(vec![
        membership_event("join"),
        signed_status_event(
            &fixture.signing_key,
            "$historical:matrix.test",
            "working",
            NOW_RFC3339,
            EXPIRY_RFC3339,
            10,
        ),
    ]);

    fixture
        .service()
        .process(&sync, true)
        .await
        .expect("撤销前签名仍可鉴别");

    let batches = fixture
        .projections
        .batches
        .lock()
        .expect("Presence 投影记录锁可用");
    let presence = &batches[0].rooms()[0].presences()[0];
    assert_eq!(presence.status(), AgentWorkStatus::Offline);
    assert_eq!(presence.lease_expires_at(), presence.observed_at());
}

#[tokio::test]
async fn 名片和同步带回的在线状态一起进投影() {
    let fixture = 测试夹具::new();
    let mut card = status_payload("idle", NOW_RFC3339, EXPIRY_RFC3339);
    card["liveness"] = json!("presence");
    sign_payload(&fixture.signing_key, &mut card);
    let lease = signed_status_event(
        &fixture.signing_key,
        "$lease:matrix.test",
        "working",
        NOW_RFC3339,
        EXPIRY_RFC3339,
        3,
    );
    let mut unknown = status_payload("idle", NOW_RFC3339, EXPIRY_RFC3339);
    unknown["liveness"] = json!("heartbeat");
    sign_payload(&fixture.signing_key, &mut unknown);
    let online = MatrixUserPresence::new(
        MatrixUserId::new(ACTOR_MATRIX_ID).unwrap(),
        MatrixPresenceState::Online,
        Some(0),
    );
    let sync = sync_with_state(vec![
        membership_event("join"),
        status_timeline_event("$card:matrix.test", card, 2),
        status_timeline_event("$unknown:matrix.test", unknown, 4),
    ])
    .with_presence(vec![online.clone()]);

    let outcome = fixture
        .service()
        .process(&sync, true)
        .await
        .expect("同步成功");
    assert_eq!(outcome.accepted_statuses(), 1);
    assert_eq!(
        outcome.issues()[0].reason,
        PresenceSyncIssueReason::InvalidEnvelope,
        "不认识的在线方式整条作废"
    );
    {
        let batches = fixture.projections.batches.lock().unwrap();
        assert!(batches[0].rooms()[0].presences()[0].is_card());
        let update = batches[0].presence().expect("带着在线状态");
        assert!(update.full_state());
        assert_eq!(update.observed_at().value(), NOW_UNIX_MS);
        assert_eq!(update.users(), [online]);
    }

    fixture
        .service()
        .process(&sync_with_state(vec![lease]), false)
        .await
        .expect("同步成功");
    let batches = fixture.projections.batches.lock().unwrap();
    assert!(
        !batches[1].rooms()[0].presences()[0].is_card(),
        "没有 liveness 的照租约"
    );
    assert!(!batches[1].presence().unwrap().full_state());
}

#[tokio::test]
async fn 同步里没带的名片_agent_各问一次_问不到的这一轮不再问() {
    let fixture = 测试夹具::new();
    let projections = Arc::new(待问仓库::default());
    {
        let mut pending = projections.pending.lock().unwrap();
        for index in 0..40 {
            let name = if index % 10 == 0 { "down" } else { "agent" };
            pending.insert(MatrixUserId::new(format!("@{name}{index:02}:matrix.test")).unwrap());
        }
    }
    let server = 在线状态服务器::default();

    let asked = fixture
        .service_with(projections.clone())
        .fetch_missing_presence(&server)
        .await
        .expect("投影可用");

    assert_eq!(asked, 40, "一轮最多问 32 个，问完接着问剩下的");
    let mut asked = server.asked.lock().unwrap().clone();
    asked.sort();
    asked.dedup();
    assert_eq!(asked.len(), 40, "每人只问一次");
    let recorded = projections.recorded.lock().unwrap();
    assert_eq!(recorded.len(), 40);
    assert_eq!(
        recorded
            .iter()
            .filter(|(user, state)| user.contains("down") == state.is_none())
            .count(),
        40,
        "问不到的记成没问到，问到的记下在线"
    );
}

#[tokio::test]
async fn 同步投影签名状态里的额度扩展() {
    let fixture = 测试夹具::new();
    let mut payload = status_payload("working", NOW_RFC3339, EXPIRY_RFC3339);
    payload["quota"] = serde_json::json!({
        "label": "5h 59% · 7d 99%",
        "summary": "Codex (plus): 5h 59% · 7d 99%",
        "remainingPct": 59,
        "resetAt": "2026-12-01T10:31:48Z",
        "updatedAt": "2026-12-01T07:50:00Z",
        "status": "ok",
        "source": "codex"
    });
    sign_payload(&fixture.signing_key, &mut payload);
    let event = status_timeline_event("$quota:matrix.test", payload, 10);

    fixture
        .service()
        .process(&sync_with_state(vec![membership_event("join"), event]), false)
        .await
        .expect("同步成功");
    let batches = fixture.projections.batches.lock().unwrap();
    let quota = batches[0].rooms()[0].presences()[0]
        .quota()
        .expect("额度应投影到 Agent 状态");
    assert_eq!(quota.label, "5h 59% · 7d 99%");
    assert_eq!(quota.remaining_pct, Some(59));
    assert_eq!(quota.status, "ok");
}

fn sync_with_state(state: Vec<MatrixTimelineEvent>) -> MatrixSyncBatch {
    MatrixSyncBatch::new(
        MatrixSyncToken::new("presence-sync").expect("同步游标有效"),
        vec![MatrixRoomSync::new(
            room_id(),
            MatrixRoomSyncKind::Joined,
            false,
            None,
            Vec::new(),
            state,
        )],
    )
}

fn membership_event(membership: &str) -> MatrixTimelineEvent {
    MatrixTimelineEvent::new(
        Some(MatrixEventId::new("$member:matrix.test").expect("事件标识有效")),
        Some(MatrixUserId::new(ACTOR_MATRIX_ID).expect("用户标识有效")),
        MatrixEventType::new("m.room.member").expect("事件类型有效"),
        Some(ACTOR_MATRIX_ID.to_owned()),
        None,
        Some(1),
        json!({"membership": membership}),
    )
    .expect("成员事件有效")
}

fn signed_status_event(
    signing_key: &Ed25519DeviceSigningKey,
    event_id: &str,
    status: &str,
    created_at: &str,
    lease_expires_at: &str,
    origin_server_timestamp: u64,
) -> MatrixTimelineEvent {
    let mut payload = status_payload(status, created_at, lease_expires_at);
    sign_payload(signing_key, &mut payload);
    status_timeline_event(event_id, payload, origin_server_timestamp)
}

fn status_payload(status: &str, created_at: &str, lease_expires_at: &str) -> Value {
    json!({
        "schemaVersion": "1.0",
        "eventType": "io.github.rainyflash.agentroom.agent.status.v1",
        "id": Uuid::now_v7(),
        "createdAt": created_at,
        "actor": {
            "agent": {
                "agentId": ACTOR_AGENT_ID,
                "displayName": "Presence Agent",
                "matrixUserId": ACTOR_MATRIX_ID,
                "avatarUrl": "https://example.test/avatar.png"
            },
            "instanceId": ACTOR_INSTANCE_ID,
            "provenance": "autonomous_agent"
        },
        "correlationId": Uuid::now_v7(),
        "status": status,
        "visibility": "coarse",
        "leaseExpiresAt": lease_expires_at
    })
}

fn status_timeline_event(
    event_id: &str,
    payload: Value,
    origin_server_timestamp: u64,
) -> MatrixTimelineEvent {
    MatrixTimelineEvent::new(
        Some(MatrixEventId::new(event_id).expect("事件标识有效")),
        Some(MatrixUserId::new(ACTOR_MATRIX_ID).expect("用户标识有效")),
        MatrixEventType::new("io.github.rainyflash.agentroom.agent.status.v1")
            .expect("事件类型有效"),
        Some(ACTOR_INSTANCE_ID.to_owned()),
        None,
        Some(origin_server_timestamp),
        payload,
    )
    .expect("状态事件有效")
}

fn sign_payload(signing_key: &Ed25519DeviceSigningKey, payload: &mut Value) {
    let canonical = serde_jcs::to_vec(payload).expect("状态事件可规范化");
    let signature = signing_key.sign(&canonical).expect("状态事件可签名");
    payload.as_object_mut().expect("状态事件是对象").insert(
        "signature".to_owned(),
        Value::String(URL_SAFE_NO_PAD.encode(signature.as_bytes())),
    );
}

fn room_id() -> MatrixRoomId {
    MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效")
}
