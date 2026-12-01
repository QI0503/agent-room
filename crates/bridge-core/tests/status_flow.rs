use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI64, Ordering},
};

use agent_room_application::ports::{
    Clock, DeviceSignature, MatrixEventId, MatrixFailure, MatrixFailureKind, MatrixOperation,
    MatrixResult, MatrixRoomId, MatrixStateEvent, PortFuture,
};
use agent_room_bridge_core::{
    ports::{
        AgentStatusStatePublisher, BridgeCredentialResult, DeviceSigningIdentity,
        StatusEventIdentifierFactory,
    },
    status::{
        AgentStatusIdentity, AgentStatusIntent, AgentStatusLeasePolicy,
        AgentStatusPublicationDependencies, AgentStatusPublicationService, AgentStatusRoomTarget,
        HostAgentState, StatusPublicationFailureKind, StatusPublicationOutcome,
        StatusPublicationReason,
    },
};
use agent_room_domain::{
    agent_status::{
        AgentStatusDetails, AgentStatusVisibility, AgentTaskProgress, AgentTaskSummary,
        AgentWorkStatus,
    },
    devices::DevicePublicSigningKey,
    ids::{AgentId, AgentInstanceId},
    time::{DurationMillis, UtcMillis},
};
use serde_json::Value;
use uuid::Uuid;

const STATUS_SCHEMA: &str =
    include_str!("../../../packages/protocol/schema/v1/agent-room.schema.json");

struct 测试时钟(AtomicI64);

impl 测试时钟 {
    fn new(value: i64) -> Self {
        Self(AtomicI64::new(value))
    }

    fn set(&self, value: UtcMillis) {
        self.0.store(value.value(), Ordering::SeqCst);
    }
}

impl Clock for 测试时钟 {
    fn now(&self) -> UtcMillis {
        UtcMillis::new(self.0.load(Ordering::SeqCst)).expect("测试时间有效")
    }
}

struct 测试签名身份 {
    messages: Mutex<Vec<Vec<u8>>>,
}

impl DeviceSigningIdentity for 测试签名身份 {
    fn public_key(&self) -> BridgeCredentialResult<DevicePublicSigningKey> {
        Ok(DevicePublicSigningKey::new(vec![8; 32]).expect("测试公钥有效"))
    }

    fn sign(&self, message: &[u8]) -> BridgeCredentialResult<DeviceSignature> {
        self.messages
            .lock()
            .expect("签名记录锁可用")
            .push(message.to_vec());
        Ok(DeviceSignature::new(vec![9; 64]).expect("测试签名有效"))
    }
}

#[derive(Default)]
struct 记录状态发布器 {
    events: Mutex<Vec<(MatrixRoomId, MatrixStateEvent)>>,
    fail_next: AtomicBool,
}

impl AgentStatusStatePublisher for 记录状态发布器 {
    fn publish<'a>(
        &'a self,
        room_id: &'a MatrixRoomId,
        event: &'a MatrixStateEvent,
    ) -> PortFuture<'a, MatrixResult<MatrixEventId>> {
        if self.fail_next.swap(false, Ordering::SeqCst) {
            return Box::pin(async {
                Err(MatrixFailure::new(
                    MatrixOperation::SendStateEvent,
                    MatrixFailureKind::DependencyUnavailable,
                ))
            });
        }
        self.events
            .lock()
            .expect("事件记录锁可用")
            .push((room_id.clone(), event.clone()));
        Box::pin(async {
            MatrixEventId::new("$status:matrix.test").map_err(|_| {
                MatrixFailure::new(
                    MatrixOperation::SendStateEvent,
                    MatrixFailureKind::InvalidResponse,
                )
            })
        })
    }
}

struct 版本七标识工厂;

impl StatusEventIdentifierFactory for 版本七标识工厂 {
    fn event_id(&self) -> Uuid {
        Uuid::now_v7()
    }

    fn correlation_id(&self) -> Uuid {
        Uuid::now_v7()
    }
}

#[test]
fn 宿主状态完整映射到公开工作状态() {
    let cases = [
        (HostAgentState::Disconnected, AgentWorkStatus::Offline),
        (HostAgentState::Available, AgentWorkStatus::Idle),
        (HostAgentState::Running, AgentWorkStatus::Working),
        (HostAgentState::AwaitingInput, AgentWorkStatus::WaitingInput),
        (HostAgentState::Blocked, AgentWorkStatus::Blocked),
        (HostAgentState::Succeeded, AgentWorkStatus::Completed),
    ];

    for (host, expected) in cases {
        assert_eq!(host.work_status(), expected);
    }
}

#[tokio::test]
async fn 首次发布后重复调用不会制造续租风暴() {
    let fixture = fixture();
    let mut service = fixture.service();
    let target = target(AgentStatusVisibility::Coarse);
    let intent = detailed_intent(HostAgentState::Running, 2_500);

    let first = service
        .publish_if_due(&target, &intent, 0)
        .await
        .expect("首次发布成功");
    let duplicate = service
        .publish_if_due(&target, &intent, u64::MAX)
        .await
        .expect("重复检查成功");

    let StatusPublicationOutcome::Published {
        reason, renew_at, ..
    } = first
    else {
        panic!("首次调用必须发布");
    };
    assert_eq!(reason, StatusPublicationReason::Initial);
    assert_eq!(renew_at, time(106_000));
    assert_eq!(
        duplicate,
        StatusPublicationOutcome::NotDue {
            renew_at: time(106_000),
            lease_expires_at: time(301_000),
        }
    );

    let events = fixture.publisher.events.lock().expect("事件记录锁可用");
    assert_eq!(events.len(), 1);
    let event = &events[0].1;
    assert_eq!(event.state_key().as_str(), instance_id().to_string());
    assert_eq!(event.content()["status"], "working");
    assert_eq!(event.content()["visibility"], "coarse");
    assert!(event.content().get("taskSummary").is_none());
    assert!(event.content().get("startedAt").is_none());
    assert!(event.content().get("progress").is_none());
    assert!(event.content()["signature"].as_str().is_some());
    assert_protocol_event(event.content());

    let mut unsigned = event.content().clone();
    unsigned
        .as_object_mut()
        .expect("事件内容是对象")
        .remove("signature");
    let canonical = serde_jcs::to_vec(&unsigned).expect("载荷可规范化");
    assert_eq!(
        fixture
            .signer
            .messages
            .lock()
            .expect("签名记录锁可用")
            .as_slice(),
        [canonical]
    );
}

#[tokio::test]
async fn 名片只说是谁_不带等待字段_签名盖住整份内容() {
    let fixture = fixture();
    let service = fixture.service();

    service
        .publish_card(&target(AgentStatusVisibility::Detailed))
        .await
        .expect("名片写得进去");

    let events = fixture.publisher.events.lock().expect("事件记录锁可用");
    assert_eq!(events.len(), 1);
    let event = &events[0].1;
    let content = event.content();
    assert_eq!(event.state_key().as_str(), instance_id().to_string());
    assert_eq!(content["liveness"], "presence");
    assert_eq!(content["status"], "idle");
    assert_eq!(
        content["visibility"], "coarse",
        "房间要详细的，名片也不带详情"
    );
    assert_eq!(content["createdAt"], "1970-01-01T00:00:01.000Z");
    assert_eq!(
        content["leaseExpiresAt"], "1970-01-01T00:05:01.000Z",
        "旧版读的一边要的名义租约"
    );
    for absent in [
        "listeningUntil",
        "waitingUntil",
        "lastPolledAt",
        "taskSummary",
        "startedAt",
        "progress",
    ] {
        assert!(content.get(absent).is_none(), "名片不带 {absent}");
    }
    assert_eq!(content["actor"]["agent"]["displayName"], "构建助手");
    assert_protocol_event(content);

    let mut unsigned = content.clone();
    unsigned
        .as_object_mut()
        .expect("事件内容是对象")
        .remove("signature");
    let canonical = serde_jcs::to_vec(&unsigned).expect("载荷可规范化");
    assert_eq!(
        fixture
            .signer
            .messages
            .lock()
            .expect("签名记录锁可用")
            .as_slice(),
        [canonical],
        "签名盖住 liveness"
    );
    drop(events);

    assert_eq!(
        service.card_outcome().expect("名义租约算得出"),
        StatusPublicationOutcome::NotDue {
            renew_at: time(301_000),
            lease_expires_at: time(301_000),
        },
        "旧接口问起来，回从此刻起的名义租约"
    );
}

#[tokio::test]
async fn 认得出房间里那条是不是自己现在的名片() {
    let fixture = fixture();
    let mut service = fixture.service();
    let lobby = target(AgentStatusVisibility::Coarse);
    service.publish_card(&lobby).await.expect("名片写得进去");
    service
        .publish_if_due(&lobby, &waiting(1_000), 0)
        .await
        .expect("租约写得进去");
    let events = fixture.publisher.events.lock().expect("事件记录锁可用");
    let card = events[0].1.content();
    assert!(service.is_current_card(card));
    assert!(
        !service.is_current_card(events[1].1.content()),
        "旧的租约不是名片"
    );
    let mut renamed = card.clone();
    renamed["actor"]["agent"]["displayName"] = Value::from("改过的名字");
    assert!(!service.is_current_card(&renamed), "改了名要重写");
    let mut other_instance = card.clone();
    other_instance["actor"]["instanceId"] = Value::from("01945c1e-7b5a-7c7f-8a28-2de53f56a9ff");
    assert!(!service.is_current_card(&other_instance));
    assert!(!service.is_current_card(&Value::Null), "读到的不是状态");
}

#[tokio::test]
async fn 实际收件才更新接待时间且后台续租不会伪造接待() {
    let fixture = fixture();
    let mut service = fixture.service();
    let room = target(AgentStatusVisibility::Coarse);
    let intent = AgentStatusIntent::new(HostAgentState::Available, None);
    service
        .publish_if_due(&room, &intent, 0)
        .await
        .expect("连接状态发布成功");
    fixture.clock.set(time(2_000));
    let receiving = intent.with_last_polled_at(Some(time(2_000)));
    service
        .publish_if_due(&room, &receiving, 0)
        .await
        .expect("实际收件发布成功");
    fixture.clock.set(time(3_000));
    service
        .publish_if_due(
            &room,
            &receiving.clone().with_last_polled_at(Some(time(3_000))),
            0,
        )
        .await
        .expect("频繁收件受节流保护");
    fixture.clock.set(time(120_000));
    service
        .publish_if_due(&room, &receiving, 0)
        .await
        .expect("后台续租成功");
    let events = fixture.publisher.events.lock().expect("事件记录锁可用");
    assert_eq!(events.len(), 3);
    assert!(events[0].1.content().get("lastPolledAt").is_none());
    assert_eq!(
        events[1].1.content()["lastPolledAt"],
        "1970-01-01T00:00:02.000Z"
    );
    assert_eq!(
        events[2].1.content()["lastPolledAt"],
        events[1].1.content()["lastPolledAt"]
    );
    assert_protocol_event(events[2].1.content());
}

#[tokio::test]
async fn 拒绝未来的接待证据() {
    let fixture = fixture();
    let mut service = fixture.service();
    let intent = AgentStatusIntent::new(HostAgentState::Available, None)
        .with_last_polled_at(Some(time(2_000)));
    let result = service
        .publish_if_due(&target(AgentStatusVisibility::Coarse), &intent, 0)
        .await;
    assert_eq!(
        result.expect_err("未来时间必须被拒绝").kind(),
        StatusPublicationFailureKind::InvalidIntent
    );
    assert!(
        fixture
            .publisher
            .events
            .lock()
            .expect("事件记录锁可用")
            .is_empty()
    );
}

fn waiting(polled: i64) -> AgentStatusIntent {
    AgentStatusIntent::new(HostAgentState::Available, None)
        .with_last_polled_at(Some(time(polled)))
        .with_waiting(true)
}

#[tokio::test]
async fn 等待开始结束各发一次且等待期间只跟着续租() {
    let fixture = fixture();
    let mut service = fixture.service();
    let room = target(AgentStatusVisibility::Coarse);
    service
        .publish_if_due(&room, &waiting(1_000), 0)
        .await
        .expect("开始等待");
    // 等待中的 Agent 每秒轮询一次：以前每 5 秒重发一条，现在一条也不发。
    for second in 2..=105 {
        fixture.clock.set(time(second * 1_000));
        service
            .publish_if_due(&room, &waiting(second * 1_000), 0)
            .await
            .expect("等待中的轮询");
    }
    fixture.clock.set(time(106_000));
    service
        .publish_if_due(&room, &waiting(106_000), 0)
        .await
        .expect("续租带上等待");
    fixture.clock.set(time(107_000));
    let resumed = AgentStatusIntent::new(HostAgentState::Available, None)
        .with_last_polled_at(Some(time(107_000)));
    service
        .publish_if_due(&room, &resumed, 0)
        .await
        .expect("结束等待");
    fixture.clock.set(time(300_000));
    service
        .publish_if_due(&room, &resumed, 0)
        .await
        .expect("后台续租");
    let events = fixture.publisher.events.lock().expect("events lock");
    assert_eq!(events.len(), 4);
    // 旧版读取方只认 15 秒的 `listeningUntil`；新版读 3 分钟的 `waitingUntil`。
    assert_eq!(
        events[0].1.content()["listeningUntil"],
        "1970-01-01T00:00:16.000Z"
    );
    assert_eq!(
        events[0].1.content()["waitingUntil"],
        "1970-01-01T00:03:01.000Z"
    );
    assert_eq!(
        events[1].1.content()["waitingUntil"],
        "1970-01-01T00:04:46.000Z"
    );
    for (_, event) in &events[2..] {
        assert!(event.content()["listeningUntil"].is_null());
        assert!(event.content().get("waitingUntil").is_none());
    }
    for (_, event) in events.iter() {
        assert_protocol_event(event.content());
    }
}

#[tokio::test]
async fn 续租来得晚时等待信号快到期也会先续一条() {
    let fixture = fixture();
    let mut service = fixture.service();
    let room = target(AgentStatusVisibility::Coarse);
    // 抖动取最大：续租要到 136 秒，而等待信号 181 秒到期，剩 1 分钟时就得续上。
    service
        .publish_if_due(&room, &waiting(1_000), 30_000)
        .await
        .expect("开始等待");
    fixture.clock.set(time(120_000));
    let not_yet = service
        .publish_if_due(&room, &waiting(120_000), 0)
        .await
        .expect("还剩一分多钟");
    assert!(matches!(not_yet, StatusPublicationOutcome::NotDue { .. }));
    fixture.clock.set(time(121_000));
    let renewed = service
        .publish_if_due(&room, &waiting(121_000), 0)
        .await
        .expect("剩一分钟时续上");
    assert_published_reason(&renewed, StatusPublicationReason::Renewal);
    let events = fixture.publisher.events.lock().expect("events lock");
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1].1.content()["waitingUntil"],
        "1970-01-01T00:05:01.000Z"
    );
}

#[tokio::test]
async fn 没在等待时最近读取隔一分钟才单独发一条() {
    let fixture = fixture();
    let mut service = fixture.service();
    let room = target(AgentStatusVisibility::Coarse);
    let read_at = |polled: i64| {
        AgentStatusIntent::new(HostAgentState::Available, None)
            .with_last_polled_at(Some(time(polled)))
    };
    service
        .publish_if_due(&room, &read_at(1_000), 0)
        .await
        .expect("首次发布");
    fixture.clock.set(time(60_000));
    service
        .publish_if_due(&room, &read_at(60_000), 0)
        .await
        .expect("不到一分钟");
    fixture.clock.set(time(61_000));
    service
        .publish_if_due(&room, &read_at(61_000), 0)
        .await
        .expect("满一分钟");
    let events = fixture.publisher.events.lock().expect("events lock");
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[1].1.content()["lastPolledAt"],
        "1970-01-01T00:01:01.000Z"
    );
}

#[tokio::test]
async fn 状态与可见性变化立即发布而详情变化等待续租() {
    let fixture = fixture();
    let mut service = fixture.service();
    let coarse = target(AgentStatusVisibility::Coarse);
    let detailed = target(AgentStatusVisibility::Detailed);

    service
        .publish_if_due(&coarse, &detailed_intent(HostAgentState::Running, 1_000), 0)
        .await
        .expect("初始发布成功");
    fixture.clock.set(time(2_000));
    let transition = service
        .publish_if_due(
            &coarse,
            &detailed_intent(HostAgentState::AwaitingInput, 2_000),
            0,
        )
        .await
        .expect("状态转换发布成功");
    assert_published_reason(&transition, StatusPublicationReason::StatusChanged);

    fixture.clock.set(time(3_000));
    let visibility = service
        .publish_if_due(
            &detailed,
            &detailed_intent(HostAgentState::AwaitingInput, 3_000),
            0,
        )
        .await
        .expect("可见性变化发布成功");
    let renew_at = assert_published_reason(&visibility, StatusPublicationReason::VisibilityChanged);

    fixture.clock.set(time(4_000));
    let details_only = service
        .publish_if_due(
            &detailed,
            &detailed_intent(HostAgentState::AwaitingInput, 9_000),
            0,
        )
        .await
        .expect("详情检查成功");
    assert_eq!(
        details_only,
        StatusPublicationOutcome::NotDue {
            renew_at,
            lease_expires_at: time(303_000),
        }
    );

    fixture.clock.set(renew_at);
    let renewal = service
        .publish_if_due(
            &detailed,
            &detailed_intent(HostAgentState::AwaitingInput, 9_000),
            u64::MAX,
        )
        .await
        .expect("到期续租成功");
    assert_published_reason(&renewal, StatusPublicationReason::Renewal);
    let duplicate = service
        .publish_if_due(
            &detailed,
            &detailed_intent(HostAgentState::AwaitingInput, 9_000),
            u64::MAX,
        )
        .await
        .expect("续租后重复检查成功");
    assert!(matches!(duplicate, StatusPublicationOutcome::NotDue { .. }));

    let events = fixture.publisher.events.lock().expect("事件记录锁可用");
    assert_eq!(events.len(), 4);
    let detailed_event = &events[2].1.content();
    assert_eq!(detailed_event["taskSummary"], "正在执行已脱敏任务");
    assert_eq!(detailed_event["progress"], 0.3);
    assert_eq!(events[3].1.content()["progress"], 0.9);
}

#[tokio::test]
async fn 发布失败不会错误推进房间续租游标() {
    let fixture = fixture();
    fixture.publisher.fail_next.store(true, Ordering::SeqCst);
    let mut service = fixture.service();
    let target = target(AgentStatusVisibility::Coarse);
    let intent = AgentStatusIntent::new(HostAgentState::Available, None);

    let failure = service
        .publish_if_due(&target, &intent, 0)
        .await
        .expect_err("Matrix 失败必须上抛");
    assert_eq!(failure.kind(), StatusPublicationFailureKind::Matrix);
    assert_eq!(
        failure.matrix_failure().expect("保留 Matrix 错误").kind(),
        MatrixFailureKind::DependencyUnavailable
    );

    let retry = service
        .publish_if_due(&target, &intent, 0)
        .await
        .expect("确定失败后允许重试");
    assert_published_reason(&retry, StatusPublicationReason::Initial);
    assert_eq!(
        fixture
            .publisher
            .events
            .lock()
            .expect("事件记录锁可用")
            .len(),
        1
    );
}

#[test]
fn 续租策略拒绝可能晚于租约到期的配置() {
    assert!(
        AgentStatusLeasePolicy::new(duration(300_000), duration(290_000), duration(15_000))
            .is_err()
    );
    assert!(
        AgentStatusLeasePolicy::new(duration(300_000), duration(120_000), duration(15_000)).is_ok()
    );
}

#[tokio::test]
async fn 带额度的名片与状态变化通过协议校验() {
    let fixture = fixture();
    let mut service = fixture.service();
    let lobby = target(AgentStatusVisibility::Detailed);
    let quota = agent_room_bridge_core::presence::AgentQuotaSummary {
        label: "5h 59% · 7d 99%".to_owned(),
        summary: "Codex (plus): 5h 59% · 7d 99%".to_owned(),
        remaining_pct: Some(59),
        reset_at: Some("2026-12-01T10:31:48Z".to_owned()),
        updated_at: Some("2026-12-01T07:50:00Z".to_owned()),
        status: "ok".to_owned(),
        source: Some("codex".to_owned()),
    };
    service
        .publish_card_with_quota(&lobby, Some(&quota))
        .await
        .expect("带额度的名片可发布");
    let intent =
        AgentStatusIntent::new(HostAgentState::Available, None).with_quota(Some(quota.clone()));
    service
        .publish_if_due(&lobby, &intent, 0)
        .await
        .expect("带额度的状态可发布");

    let events = fixture.publisher.events.lock().expect("事件记录锁可用");
    assert_eq!(events.len(), 2);
    assert_protocol_event(events[0].1.content());
    assert_protocol_event(events[1].1.content());
    assert!(service.is_current_card_with_quota(events[0].1.content(), Some(&quota)));
    assert!(!service.is_current_card_with_quota(events[0].1.content(), None));
    assert_eq!(events[1].1.content()["quota"]["label"], "5h 59% · 7d 99%");
}

fn assert_published_reason(
    outcome: &StatusPublicationOutcome,
    expected: StatusPublicationReason,
) -> UtcMillis {
    let StatusPublicationOutcome::Published {
        reason, renew_at, ..
    } = outcome
    else {
        panic!("本次调用必须发布");
    };
    assert_eq!(*reason, expected);
    *renew_at
}

fn detailed_intent(state: HostAgentState, basis_points: u16) -> AgentStatusIntent {
    AgentStatusIntent::new(
        state,
        Some(AgentStatusDetails::new(
            Some(AgentTaskSummary::new("正在执行已脱敏任务").expect("摘要有效")),
            Some(time(500)),
            Some(AgentTaskProgress::from_basis_points(basis_points).expect("进度有效")),
        )),
    )
}

fn target(visibility: AgentStatusVisibility) -> AgentStatusRoomTarget {
    AgentStatusRoomTarget::new(
        MatrixRoomId::new("!lobby:matrix.test").expect("房间标识有效"),
        visibility,
    )
}

struct 测试夹具 {
    clock: Arc<测试时钟>,
    signer: Arc<测试签名身份>,
    publisher: Arc<记录状态发布器>,
}

impl 测试夹具 {
    fn service(&self) -> AgentStatusPublicationService {
        AgentStatusPublicationService::new(
            AgentStatusPublicationDependencies {
                identity: AgentStatusIdentity::new(
                    agent_id(),
                    "构建助手",
                    "@build-agent:matrix.test",
                    instance_id(),
                )
                .expect("状态身份有效"),
                signer: self.signer.clone(),
                publisher: self.publisher.clone(),
                identifiers: Arc::new(版本七标识工厂),
                clock: self.clock.clone(),
            },
            AgentStatusLeasePolicy::new(duration(300_000), duration(120_000), duration(15_000))
                .expect("租约策略有效"),
        )
    }
}

fn fixture() -> 测试夹具 {
    测试夹具 {
        clock: Arc::new(测试时钟::new(1_000)),
        signer: Arc::new(测试签名身份 {
            messages: Mutex::new(Vec::new()),
        }),
        publisher: Arc::new(记录状态发布器::default()),
    }
}

fn agent_id() -> AgentId {
    AgentId::from_uuid(Uuid::parse_str("01945c1e-7b5a-7c7f-8a28-2de53f56a9a3").expect("UUID 有效"))
}

fn instance_id() -> AgentInstanceId {
    AgentInstanceId::from_uuid(
        Uuid::parse_str("01945c1e-7b5a-7c7f-8a28-2de53f56a9a4").expect("UUID 有效"),
    )
}

fn duration(value: u64) -> DurationMillis {
    DurationMillis::new(value).expect("测试时长有效")
}

fn time(value: i64) -> UtcMillis {
    UtcMillis::new(value).expect("测试时间有效")
}

fn assert_protocol_event(content: &Value) {
    let schema: Value = serde_json::from_str(STATUS_SCHEMA).expect("协议 Schema 有效");
    let validator = jsonschema::validator_for(&schema).expect("协议 Schema 可编译");
    let errors = validator
        .iter_errors(content)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(errors.is_empty(), "状态事件违反协议：{errors:?}");
}
