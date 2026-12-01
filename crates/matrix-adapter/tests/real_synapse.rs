use std::{env, future::pending, num::NonZeroU16, time::Duration};

use agent_room_application::ports::{
    DirectMatrixRoomCreation, DirectSessionMatrixProvisioner, MatrixAcceptedEvent,
    MatrixAgentDeviceSessionRequest, MatrixAgentIdentityProvisioner, MatrixAgentLocalpart,
    MatrixAgentUserRegistration, MatrixClientFactory, MatrixConnection, MatrixCreateRoom,
    MatrixDeviceId, MatrixEvent, MatrixEventId, MatrixEventType, MatrixFailure, MatrixFailureKind,
    MatrixGateway, MatrixLogin, MatrixReceipt, MatrixReceiptKind, MatrixRecoveryAction,
    MatrixRetryPolicy, MatrixRoomAccess, MatrixRoomAliasLocalpart, MatrixRoomId, MatrixRoomKind,
    MatrixRoomPowerProfile, MatrixRoomPreset, MatrixRoomSync, MatrixRoomSyncKind,
    MatrixRoomVisibility, MatrixStateEvent, MatrixStateKey, MatrixSyncBatch, MatrixSyncRequest,
    MatrixSyncToken, MatrixTimelineEvent, MatrixTransactionId, MatrixUserId,
    ModerationEffectGateway, ModerationEffectTarget, PrivateMatrixMembership,
    PrivateMatrixRoomCreation, PrivateMatrixSpeakingAssignment, PrivateRoomMatrixGateway,
    PrivateRoomMatrixProvisioner, RoomProvisioningGateway, SecretValue,
};
use agent_room_bridge_core::matrix_security::MatrixSecurityCommand;
use agent_room_domain::{
    ids::{AgentId, AgentInstanceId, ModerationActionId, PrincipalId, RoomCatalogId},
    moderation::{
        ModerationAction, ModerationActionKind, ModerationReason, ModerationTarget,
        ModerationTargetKind,
    },
    rooms::RoomCatalogKind,
    time::{DurationMillis, UtcMillis},
};
use agent_room_matrix_adapter::{
    MatrixRoomProvisioningAdapter, MatrixSdkClientFactory, MatrixSdkConfiguration,
    MatrixSdkHandoffConnection, MatrixSdkStoreConfiguration,
};
use agent_room_matrix_provisioning_adapter::{
    MatrixApplicationServiceConfiguration, MatrixApplicationServiceProvisioner,
};
use serde_json::json;
use tokio::{net::TcpListener, task::JoinHandle, time::sleep, time::timeout};
use uuid::Uuid;

const TEST_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const TEST_SYNC_TIMEOUT_MILLIS: u64 = 100;

#[path = "real_synapse/agent_room_leave.rs"]
mod agent_room_leave;
#[path = "real_synapse/cross_signing_upload.rs"]
mod cross_signing_upload;
#[path = "real_synapse/human_session.rs"]
mod human_session;
#[path = "real_synapse/moderation_expiry.rs"]
mod moderation_expiry;
#[path = "real_synapse/owner_handover.rs"]
mod owner_handover;
#[path = "real_synapse/owner_identity.rs"]
mod owner_identity;
#[path = "real_synapse/presence.rs"]
mod presence;
#[path = "real_synapse/private_room_unban.rs"]
mod private_room_unban;
#[path = "real_synapse/public_lobby_moderation.rs"]
mod public_lobby_moderation;
#[path = "real_synapse/push.rs"]
mod push;
#[path = "real_synapse/recovery.rs"]
mod recovery;
#[path = "real_synapse/room_keys.rs"]
mod room_keys;
#[path = "real_synapse/sub_rooms.rs"]
mod sub_rooms;

#[tokio::test]
async fn 网络断线和超时被映射为不同的可恢复错误() {
    let closing = ClosingServer::start().await;
    // 断线分类使用宽松请求期限，避免 CI 调度延迟先触发超时。
    // 后面的无响应端点单独验证短请求期限。
    let disconnected = factory(closing.url(), TEST_REQUEST_TIMEOUT, 3);
    let failure = timeout(
        TEST_REQUEST_TIMEOUT + Duration::from_secs(5),
        disconnected.login(&login("nobody", "not-a-secret")),
    )
    .await
    .expect("断线探测必须在外层预算内结束")
    .expect_err("受控端点必须关闭连接");
    assert_eq!(failure.kind(), MatrixFailureKind::DependencyUnavailable);

    let hanging = HangingServer::start().await;
    let stalled = factory(hanging.url(), Duration::from_millis(100), 3);
    let failure = timeout(
        Duration::from_secs(2),
        stalled.login(&login("nobody", "not-a-secret")),
    )
    .await
    .expect("适配器超时必须先于外层预算")
    .expect_err("无响应端点必须触发超时");
    assert_eq!(failure.kind(), MatrixFailureKind::Timeout);
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse 测试账号"]
async fn 真实_synapse_支持房间生命周期_幂等发送_回执和回填() {
    let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
    let developer_user = required_environment("AGENT_ROOM_MATRIX_TEST_ADMIN_USER");
    let developer_password = required_environment("AGENT_ROOM_MATRIX_TEST_ADMIN_PASSWORD");
    let agent_user = required_environment("AGENT_ROOM_MATRIX_TEST_AGENT_USER");
    let agent_password = required_environment("AGENT_ROOM_MATRIX_TEST_AGENT_PASSWORD");
    let factory = factory(&base_url, TEST_REQUEST_TIMEOUT, 3);
    let developer_store = tempfile::tempdir().expect("独立设备 Store 目录");
    let developer_factory = MatrixSdkClientFactory::with_encrypted_sqlite(
        configuration(&base_url, TEST_REQUEST_TIMEOUT, 3),
        MatrixSdkStoreConfiguration::encrypted_sqlite(
            developer_store.path(),
            SecretValue::new(unique_value("store-key")).expect("Store 口令"),
        )
        .expect("加密 Store 配置"),
    );
    let scenario = prepare_room(
        &factory,
        &developer_factory,
        &developer_user,
        &developer_password,
        &agent_user,
        &agent_password,
    )
    .await;
    let message_flow = verify_message_flow(&scenario).await;
    verify_receipt_and_leave(&scenario, message_flow).await;
    verify_space_alias(
        &factory,
        &scenario.developer,
        &login(&developer_user, &developer_password),
    )
    .await;
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_可幂等建立独立_agent_用户和设备会话() {
    let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
    let application_service_token = required_environment("AGENT_ROOM_MATRIX_TEST_APPSERVICE_TOKEN");
    let configuration = MatrixApplicationServiceConfiguration::new(
        &base_url,
        "matrix.agent-room.localhost",
        SecretValue::new(application_service_token).expect("Application Service Token 有效"),
        TEST_REQUEST_TIMEOUT,
    )
    .expect("Application Service 配置有效");
    let provisioner =
        MatrixApplicationServiceProvisioner::new(configuration).expect("适配器可初始化");
    let agent_id = AgentId::from_uuid(Uuid::now_v7());
    let registration =
        MatrixAgentUserRegistration::new(MatrixAgentLocalpart::from_agent_id(agent_id));

    let first = provisioner
        .ensure_user(&registration)
        .await
        .expect("首次创建 Agent 用户成功");
    let repeated = provisioner
        .ensure_user(&registration)
        .await
        .expect("重复创建对账为同一用户");
    assert_eq!(first, repeated);
    let device_id =
        MatrixDeviceId::new(format!("AR_{}", Uuid::now_v7().simple())).expect("设备标识有效");
    let request = MatrixAgentDeviceSessionRequest::new(
        first.clone(),
        device_id.clone(),
        "Agent Room 真实验收实例".to_owned(),
    )
    .expect("设备会话请求有效");
    let session = provisioner
        .issue_device_session(&request)
        .await
        .expect("可签发 Agent 设备会话");
    assert_eq!(session.metadata().user_id(), &first);
    assert_eq!(session.metadata().device_id(), &device_id);

    let connection = factory(&base_url, TEST_REQUEST_TIMEOUT, 3)
        .restore(&session)
        .await
        .expect("新会话必须能由 Matrix SDK 恢复");
    let batch = sync(connection.gateway(), None).await;
    assert!(!batch.next_batch().as_str().is_empty());
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse 私人房间配置"]
async fn 真实_synapse_执行私人房间邀请发言移除封禁和归档硬边界() {
    let scenario = prepare_private_room_scenario().await;
    verify_private_room_speaking_boundary(&scenario).await;
    verify_private_room_governance_boundary(&scenario).await;
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse 直接会话配置"]
async fn 真实_synapse_幂等建立直接会话并接受私有已读回执() {
    let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
    let application_service_token = required_environment("AGENT_ROOM_MATRIX_TEST_APPSERVICE_TOKEN");
    let provisioner = application_service_provisioner(&base_url, application_service_token);
    let factory = factory(&base_url, TEST_REQUEST_TIMEOUT, 5);
    let creator = managed_user(&provisioner, &factory).await;
    let peer = managed_user(&provisioner, &factory).await;
    let creator_user_id = creator.session().metadata().user_id().clone();
    let peer_user_id = peer.session().metadata().user_id().clone();
    let creation = direct_room_creation(&creator_user_id, &peer_user_id);

    let room_id = DirectSessionMatrixProvisioner::create(&provisioner, &creation)
        .await
        .expect("受管 Agent 必须能代表自己创建直接会话");
    let repeated = DirectSessionMatrixProvisioner::create(&provisioner, &creation)
        .await
        .expect("重复发起必须按稳定别名复用直接会话");
    assert_eq!(repeated, room_id);
    assert_direct_account_data(&base_url, &creator, &peer_user_id, &room_id).await;

    sync_until_room(creator.gateway(), &room_id, MatrixRoomSyncKind::Joined).await;
    sync_until_room(peer.gateway(), &room_id, MatrixRoomSyncKind::Invited).await;
    join_with_retry(peer.gateway(), &room_id).await;
    sync_until_room(peer.gateway(), &room_id, MatrixRoomSyncKind::Joined).await;
    let accepted = send_with_retry(
        creator.gateway(),
        &room_id,
        &message_event(unique_value("direct"), "直接会话真实消息"),
    )
    .await;
    peer.gateway()
        .send_receipt(
            &room_id,
            &MatrixReceipt::new(MatrixReceiptKind::PrivateRead, accepted.event_id().clone()),
        )
        .await
        .expect("直接会话必须接受私有已读回执");
    leave_with_retry(peer.gateway(), &room_id).await;
    leave_with_retry(creator.gateway(), &room_id).await;
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_对方后建立身份时发送前刷新设备签名() {
    let (early, late, room_id) = stale_device_view_room().await;
    establish_identity(&late).await;
    // 先入场的一方不再同步就直接发送：发送前的刷新让它看到后来者已签名，不再扣下房间密钥。
    early
        .security_gateway_handle()
        .ensure_room_ready(&room_id)
        .await
        .expect("发送前必须能刷新参与者的设备与身份");
    let sent = send_with_retry(
        early.matrix().gateway(),
        &room_id,
        &message_event(unique_value("refreshed-send"), "后来者签名之后的消息"),
    )
    .await;
    let received = sync_until_event(late.matrix().gateway(), &room_id, sent.event_id()).await;
    assert_eq!(
        received.event_type().as_str(),
        "io.github.rainyflash.agentroom.message.preview.v1",
        "后来者必须拿到房间密钥并解开这条消息"
    );
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_对方后建立身份时收到的消息刷新后可信() {
    let (early, late, room_id) = stale_device_view_room().await;
    establish_identity(&late).await;
    late.security_gateway_handle()
        .ensure_room_ready(&room_id)
        .await
        .expect("后来者建立身份后可以发送");
    let sent = send_with_retry(
        late.matrix().gateway(),
        &room_id,
        &message_event(
            unique_value("refreshed-receive"),
            "后来者签名之后发出的消息",
        ),
    )
    .await;
    // 先入场的一方本机缓存还停在后来者签名之前；收信时刷新发送者，不能把它当作未签名设备隔离。
    let received = sync_until_event(early.matrix().gateway(), &room_id, sent.event_id()).await;
    assert!(received.end_to_end_encrypted());
    assert!(
        received.end_to_end_sender_trusted(),
        "发送设备已由其主人签名，本机缓存过时不能让消息被隔离"
    );
}

/// 说过话以后有人经服务器进了房间，本机没同步就接着说：发送前要重新拉成员名单，新来的人才分得到
/// 房间密钥。网络 Agent 只在等消息时同步，在它建的房间里放行敲门后马上说话就是这样（2026-10-12
/// 无头验收里，放进来的网络 Agent 一直解不开房主的消息）。
#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_说过话以后有人进来_没同步就发言也给他房间密钥() {
    let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
    let provisioner = application_service_provisioner(
        &base_url,
        required_environment("AGENT_ROOM_MATRIX_TEST_APPSERVICE_TOKEN"),
    );
    let factory = factory(&base_url, TEST_REQUEST_TIMEOUT, 5);
    let speaker = managed_device(&provisioner, &factory).await;
    establish_identity(&speaker).await;
    let member = managed_device(&provisioner, &factory).await;
    establish_identity(&member).await;
    let speaker_user = speaker.matrix().session().metadata().user_id().clone();
    let member_user = member.matrix().session().metadata().user_id().clone();
    let room_id = PrivateRoomMatrixProvisioner::create(
        &provisioner,
        &private_room_creation(&speaker_user, &member_user),
    )
    .await
    .expect("Application Service 必须能创建私人房间");
    join_with_retry(speaker.matrix().gateway(), &room_id).await;
    join_with_retry(member.matrix().gateway(), &room_id).await;
    provisioner
        .set_speaking_batch(
            &room_id,
            &[PrivateMatrixSpeakingAssignment::new(speaker_user, true)],
        )
        .await
        .expect("说话的一方应获得发言能力");
    sync_until_room(
        speaker.matrix().gateway(),
        &room_id,
        MatrixRoomSyncKind::Joined,
    )
    .await;
    // 先说一句：成员名单拉过了，房间密钥只给了当时在房间里的人。
    speaker
        .security_gateway_handle()
        .ensure_room_ready(&room_id)
        .await
        .expect("说话的一方可以发送");
    let first = send_with_retry(
        speaker.matrix().gateway(),
        &room_id,
        &message_event(unique_value("before-newcomer"), "新来的人进来之前的消息"),
    )
    .await;
    // 名单没变时接着说，用同一把房间密钥：以前发送前每次整份重拉成员，SDK 每次都换一把（#435 以后）。
    let second = send_ready(&speaker, &room_id, "名单没变时的第二句").await;
    assert_eq!(
        encrypted_event_session_id(&base_url, speaker.matrix(), &room_id, first.event_id()).await,
        encrypted_event_session_id(&base_url, speaker.matrix(), &room_id, second.event_id()).await,
        "成员没变时接连两句要用同一把房间密钥"
    );

    // 新来的人由服务器邀请后自己加入；说话的一方不再同步，看不到这次加入。
    let newcomer = managed_device(&provisioner, &factory).await;
    establish_identity(&newcomer).await;
    let newcomer_user = newcomer.matrix().session().metadata().user_id().clone();
    PrivateRoomMatrixGateway::invite(&provisioner, &room_id, &newcomer_user)
        .await
        .expect("可以邀请新来的人");
    join_with_retry(newcomer.matrix().gateway(), &room_id).await;

    let sent = send_ready(&speaker, &room_id, "新来的人进来以后的消息").await;
    let received = sync_until_event(newcomer.matrix().gateway(), &room_id, sent.event_id()).await;
    assert_eq!(
        received.event_type().as_str(),
        "io.github.rainyflash.agentroom.message.preview.v1",
        "新来的人必须拿到房间密钥并解开这条消息"
    );
}

/// 先入场的一方已有加密身份，并在后来者建立身份之前查询过它的设备（此时未签名）。
///
/// 复现 Alpha 46 上 Agent 之间互相收不到消息的顺序：对方后来才建立身份，本机缓存却一直停在签名之前。
#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_退出时叫醒进行中的长轮询同步() {
    let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
    let provisioner = application_service_provisioner(
        &base_url,
        required_environment("AGENT_ROOM_MATRIX_TEST_APPSERVICE_TOKEN"),
    );
    let factory = factory(&base_url, TEST_REQUEST_TIMEOUT, 5);
    let device = managed_device(&provisioner, &factory).await;
    let gateway = device.matrix().gateway();
    // 先同步一次拿到游标；之后没有新东西，下一次同步会一直挂到超时。
    let since = sync(gateway, None).await.next_batch().clone();
    let long_poll = MatrixSyncRequest::new(
        Some(since),
        DurationMillis::new(30_000).expect("同步超时有效"),
        false,
    )
    .expect("同步请求有效");
    let started = tokio::time::Instant::now();

    let (synced, woken) = tokio::join!(gateway.sync_once(&long_poll), async {
        sleep(Duration::from_secs(1)).await;
        gateway.wake_sync().await
    });

    woken.expect("给自己发 to-device 消息必须成功");
    synced.expect("被叫醒的同步照常返回");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "长轮询应在叫醒后马上返回，实际用了 {:?}",
        started.elapsed()
    );
}

async fn stale_device_view_room() -> (
    MatrixSdkHandoffConnection,
    MatrixSdkHandoffConnection,
    MatrixRoomId,
) {
    let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
    let provisioner = application_service_provisioner(
        &base_url,
        required_environment("AGENT_ROOM_MATRIX_TEST_APPSERVICE_TOKEN"),
    );
    let factory = factory(&base_url, TEST_REQUEST_TIMEOUT, 5);
    let early = managed_device(&provisioner, &factory).await;
    establish_identity(&early).await;
    let late = managed_device(&provisioner, &factory).await;
    let early_user = early.matrix().session().metadata().user_id().clone();
    let late_user = late.matrix().session().metadata().user_id().clone();
    let room_id = PrivateRoomMatrixProvisioner::create(
        &provisioner,
        &private_room_creation(&early_user, &late_user),
    )
    .await
    .expect("Application Service 必须能创建私人房间");
    join_with_retry(early.matrix().gateway(), &room_id).await;
    join_with_retry(late.matrix().gateway(), &room_id).await;
    provisioner
        .set_speaking_batch(
            &room_id,
            &[
                PrivateMatrixSpeakingAssignment::new(early_user, true),
                PrivateMatrixSpeakingAssignment::new(late_user, true),
            ],
        )
        .await
        .expect("双方都应获得发言能力");
    sync_until_room(
        early.matrix().gateway(),
        &room_id,
        MatrixRoomSyncKind::Joined,
    )
    .await;
    // 此时查询到的后来者设备还没有签名，对它扣下房间密钥是对的。
    early
        .security_gateway_handle()
        .ensure_room_ready(&room_id)
        .await
        .expect("先入场的一方可以发送");
    send_with_retry(
        early.matrix().gateway(),
        &room_id,
        &message_event(unique_value("before-late-identity"), "后来者签名之前的消息"),
    )
    .await;
    (early, late, room_id)
}

async fn managed_device(
    provisioner: &MatrixApplicationServiceProvisioner,
    factory: &MatrixSdkClientFactory,
) -> MatrixSdkHandoffConnection {
    let user_id = provisioner
        .ensure_user(&MatrixAgentUserRegistration::new(
            MatrixAgentLocalpart::from_agent_id(AgentId::from_uuid(Uuid::now_v7())),
        ))
        .await
        .expect("可建立隔离的验收用户");
    let request = MatrixAgentDeviceSessionRequest::new(
        user_id,
        MatrixDeviceId::new(format!("AR_{}", Uuid::now_v7().simple())).expect("设备标识有效"),
        "身份刷新验收设备".to_owned(),
    )
    .expect("验收设备会话请求有效");
    let session = provisioner
        .issue_device_session(&request)
        .await
        .expect("可签发验收会话");
    factory
        .restore_with_handoffs(&session)
        .await
        .expect("验收会话可恢复")
}

async fn establish_identity(connection: &MatrixSdkHandoffConnection) {
    connection
        .security_gateway_handle()
        .execute(MatrixSecurityCommand::EstablishIdentity)
        .await
        .expect("全新账户必须能建立加密身份");
}

/// 同步直到指定事件出现。事件只在它到达的那一批里出现一次，出现时解不开就不会再解。
async fn sync_until_event(
    gateway: &dyn MatrixGateway,
    room_id: &MatrixRoomId,
    event_id: &MatrixEventId,
) -> MatrixTimelineEvent {
    let mut since = None;
    for _ in 0..20 {
        let batch = sync(gateway, since).await;
        if let Some(event) = batch
            .rooms()
            .iter()
            .filter(|room| room.room_id() == room_id)
            .flat_map(|room| room.timeline().iter())
            .find(|event| event.event_id() == Some(event_id))
        {
            return event.clone();
        }
        since = Some(batch.next_batch().clone());
    }
    panic!("同步结果始终缺少事件 {}", event_id.as_str())
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse 治理配置"]
async fn 真实_synapse_治理隐藏和禁言均可撤销() {
    let scenario = prepare_private_room_scenario().await;
    scenario
        .provisioner
        .set_speaking_batch(
            &scenario.room_id,
            &[
                PrivateMatrixSpeakingAssignment::new(scenario.owner_user_id.clone(), true),
                PrivateMatrixSpeakingAssignment::new(scenario.member_user_id.clone(), true),
            ],
        )
        .await
        .expect("治理验收前应授予双方发言能力");

    let accepted = send_with_retry(
        scenario.member.gateway(),
        &scenario.room_id,
        &message_event(unique_value("moderation-hide"), "仅用于治理隐藏验收"),
    )
    .await;
    let hide_target =
        ModerationTarget::new(ModerationTargetKind::Event, accepted.event_id().as_str())
            .expect("隐藏目标有效");
    let hide_action = moderation_action(ModerationActionKind::Hide, hide_target.clone());
    let hide_effect = ModerationEffectTarget {
        matrix_room_id: scenario.room_id.clone(),
        room_kind: RoomCatalogKind::PrivateRoom,
        target: hide_target,
        target_matrix_user_id: None,
        target_agent_matrix_user_ids: Vec::new(),
    };
    ModerationEffectGateway::apply(&scenario.provisioner, &hide_action, &hide_effect)
        .await
        .expect("真实 Synapse 应接受隐藏状态");
    assert!(
        read_moderation_hidden(&scenario, accepted.event_id()).await,
        "隐藏状态必须在 Matrix 中可见"
    );
    ModerationEffectGateway::reverse(&scenario.provisioner, &hide_action, &hide_effect)
        .await
        .expect("真实 Synapse 应接受隐藏撤销");
    assert!(
        !read_moderation_hidden(&scenario, accepted.event_id()).await,
        "撤销后 Matrix 状态必须明确恢复"
    );

    let principal_reference = PrincipalId::from_uuid(Uuid::now_v7()).to_string();
    let mute_target = ModerationTarget::new(ModerationTargetKind::Principal, principal_reference)
        .expect("禁言目标有效");
    let mute_action = moderation_action(ModerationActionKind::Mute, mute_target.clone());
    let mute_effect = ModerationEffectTarget {
        matrix_room_id: scenario.room_id.clone(),
        room_kind: RoomCatalogKind::PrivateRoom,
        target: mute_target,
        target_matrix_user_id: Some(scenario.member_user_id.clone()),
        target_agent_matrix_user_ids: Vec::new(),
    };
    ModerationEffectGateway::apply(&scenario.provisioner, &mute_action, &mute_effect)
        .await
        .expect("真实 Synapse 应执行禁言");
    let denied = scenario
        .member
        .gateway()
        .send_event(
            &scenario.room_id,
            &message_event(unique_value("moderation-muted"), "禁言期不得发送"),
        )
        .await
        .expect_err("禁言后 Matrix 必须在服务端拒绝发送");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);
    ModerationEffectGateway::reverse(&scenario.provisioner, &mute_action, &mute_effect)
        .await
        .expect("真实 Synapse 应撤销禁言");
    send_with_retry(
        scenario.member.gateway(),
        &scenario.room_id,
        &message_event(unique_value("moderation-unmuted"), "撤销后可再次发送"),
    )
    .await;
    leave_with_retry(scenario.member.gateway(), &scenario.room_id).await;
    leave_with_retry(scenario.owner.gateway(), &scenario.room_id).await;
}

fn moderation_action(kind: ModerationActionKind, target: ModerationTarget) -> ModerationAction {
    ModerationAction::reserve(
        ModerationActionId::from_uuid(Uuid::now_v7()),
        None,
        PrincipalId::from_uuid(Uuid::now_v7()),
        RoomCatalogId::from_uuid(Uuid::now_v7()),
        kind,
        target,
        ModerationReason::Other,
        UtcMillis::new(1_800_000_000_000).expect("治理验收时间有效"),
        None,
    )
    .expect("治理验收动作有效")
}

async fn read_moderation_hidden(scenario: &PrivateRoomScenario, event_id: &MatrixEventId) -> bool {
    let mut endpoint = reqwest::Url::parse(&scenario.base_url).expect("Matrix 基础地址有效");
    endpoint
        .path_segments_mut()
        .expect("Matrix 基础地址可追加路径")
        .extend([
            "_matrix",
            "client",
            "v3",
            "rooms",
            scenario.room_id.as_str(),
            "state",
            "io.github.rainyflash.agentroom.moderation.notice.v1",
            event_id.as_str(),
        ]);
    reqwest::Client::new()
        .get(endpoint)
        .bearer_auth(scenario.owner.session().access_token().expose())
        .send()
        .await
        .expect("治理状态读取必须返回 HTTP 响应")
        .error_for_status()
        .expect("房间成员应可读取治理状态")
        .json::<serde_json::Value>()
        .await
        .expect("治理状态必须是 JSON")["hidden"]
        .as_bool()
        .expect("治理状态必须包含 hidden 布尔值")
}

fn direct_room_creation(creator: &MatrixUserId, peer: &MatrixUserId) -> DirectMatrixRoomCreation {
    let alias = MatrixRoomAliasLocalpart::new(format!(
        "agent-room-direct-test-{}",
        Uuid::now_v7().simple()
    ))
    .expect("直接会话稳定别名有效");
    let request = MatrixCreateRoom::new(
        Some("Task 26 direct session acceptance".to_owned()),
        Some("真实 Synapse 直接会话边界验收".to_owned()),
        MatrixRoomVisibility::Private,
        MatrixRoomPreset::TrustedPrivateChat,
        true,
        vec![peer.clone()],
    )
    .expect("直接会话建房请求有效")
    .with_end_to_end_encryption()
    .with_alias_localpart(alias.clone());
    DirectMatrixRoomCreation::new(request, alias, creator.clone(), peer.clone())
        .expect("直接会话约束有效")
}

async fn assert_direct_account_data(
    base_url: &str,
    creator: &MatrixConnection,
    peer: &MatrixUserId,
    room_id: &MatrixRoomId,
) {
    let mut endpoint = reqwest::Url::parse(base_url).expect("Matrix 基础地址有效");
    endpoint
        .path_segments_mut()
        .expect("Matrix 基础地址可追加路径")
        .extend([
            "_matrix",
            "client",
            "v3",
            "user",
            creator.session().metadata().user_id().as_str(),
            "account_data",
            "m.direct",
        ]);
    let response = reqwest::Client::new()
        .get(endpoint)
        .bearer_auth(creator.session().access_token().expose())
        .send()
        .await
        .expect("可读取直接会话账户数据")
        .error_for_status()
        .expect("直接会话账户数据必须存在")
        .json::<serde_json::Value>()
        .await
        .expect("直接会话账户数据必须是 JSON");
    assert_eq!(response[peer.as_str()], json!([room_id.as_str()]));
}

struct PrivateRoomScenario {
    base_url: String,
    provisioner: MatrixApplicationServiceProvisioner,
    owner: MatrixConnection,
    member: MatrixConnection,
    owner_user_id: MatrixUserId,
    member_user_id: MatrixUserId,
    room_id: MatrixRoomId,
}

async fn prepare_private_room_scenario() -> PrivateRoomScenario {
    let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
    let application_service_token = required_environment("AGENT_ROOM_MATRIX_TEST_APPSERVICE_TOKEN");
    let provisioner = application_service_provisioner(&base_url, application_service_token);
    let factory = factory(&base_url, TEST_REQUEST_TIMEOUT, 5);
    let owner = managed_user(&provisioner, &factory).await;
    let member = managed_user(&provisioner, &factory).await;
    let owner_user_id = owner.session().metadata().user_id().clone();
    let member_user_id = member.session().metadata().user_id().clone();
    let outsider = managed_user(&provisioner, &factory).await;
    let creation = private_room_creation(&owner_user_id, &member_user_id);
    let room_id = PrivateRoomMatrixProvisioner::create(&provisioner, &creation)
        .await
        .expect("Application Service 必须能创建私人房间");
    let reconciled = PrivateRoomMatrixProvisioner::create(&provisioner, &creation)
        .await
        .expect("重复建房必须按稳定别名对账");
    assert_eq!(reconciled, room_id);

    let outsider_failure = outsider
        .gateway()
        .join(&room_id)
        .await
        .expect_err("未受邀用户不得进入私人房间");
    assert_eq!(outsider_failure.kind(), MatrixFailureKind::Forbidden);
    join_with_retry(owner.gateway(), &room_id).await;
    join_with_retry(member.gateway(), &room_id).await;
    assert_eq!(
        provisioner
            .membership(&room_id, &member_user_id)
            .await
            .expect("成员状态可读取"),
        Some(PrivateMatrixMembership::Joined)
    );

    PrivateRoomScenario {
        base_url,
        provisioner,
        owner,
        member,
        owner_user_id,
        member_user_id,
        room_id,
    }
}

fn private_room_creation(
    owner_user_id: &MatrixUserId,
    member_user_id: &MatrixUserId,
) -> PrivateMatrixRoomCreation {
    let alias = MatrixRoomAliasLocalpart::new(format!(
        "agent-room-private-test-{}",
        Uuid::now_v7().simple()
    ))
    .expect("私人房间稳定别名有效");
    let request = MatrixCreateRoom::new(
        Some("Task 25 private room acceptance".to_owned()),
        Some("真实 Synapse 私人房间硬边界验收".to_owned()),
        MatrixRoomVisibility::Private,
        MatrixRoomPreset::PrivateChat,
        false,
        vec![owner_user_id.clone(), member_user_id.clone()],
    )
    .expect("私人房间建房请求有效")
    .with_alias_localpart(alias.clone())
    .with_end_to_end_encryption()
    .with_power_profile(MatrixRoomPowerProfile::ManagedPrivate);
    PrivateMatrixRoomCreation::new(request, alias).expect("受管私人房间请求有效")
}

async fn verify_private_room_speaking_boundary(scenario: &PrivateRoomScenario) {
    let denied = scenario
        .member
        .gateway()
        .send_event(
            &scenario.room_id,
            &message_event(unique_value("private-denied"), "默认查看者不得发言"),
        )
        .await
        .expect_err("未授予发言硬边界时必须拒绝发送");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);
    // Agent 发布状态才算上线；私人房间里它与发言同级。以前建房时漏了这一项，状态落到
    // state_default=100，Agent 即使拿到发言级别也永远上不了线（bridge.agent_status_publication_failed）。
    let status = agent_status_probe();
    let denied = scenario
        .member
        .gateway()
        .send_state_event(&scenario.room_id, &status.with_status("idle"))
        .await
        .expect_err("旁观者不得发布 Agent 状态");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);

    scenario
        .provisioner
        .set_speaking_batch(
            &scenario.room_id,
            &[
                PrivateMatrixSpeakingAssignment::new(scenario.owner_user_id.clone(), true),
                PrivateMatrixSpeakingAssignment::new(scenario.member_user_id.clone(), true),
            ],
        )
        .await
        .expect("发言硬边界可原子合并");
    send_with_retry(
        scenario.member.gateway(),
        &scenario.room_id,
        &message_event(unique_value("private-allowed"), "授权后可发言"),
    )
    .await;
    send_state_with_retry(
        scenario.member.gateway(),
        &scenario.room_id,
        &status.with_status("idle"),
    )
    .await;
    scenario
        .provisioner
        .set_speaking(&scenario.room_id, &scenario.member_user_id, false)
        .await
        .expect("可收回成员发言能力");
    let denied = scenario
        .member
        .gateway()
        .send_event(
            &scenario.room_id,
            &message_event(unique_value("private-revoked"), "撤权后不得发言"),
        )
        .await
        .expect_err("发言能力撤销后必须立即拒绝发送");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);
    // 必须换一个内容：与当前状态完全相同的状态事件会被 Synapse 去重，直接返回已有事件 ID 而
    // 不做权限检查，那样测不到撤权。
    let changed = status.with_status("working");
    let denied = scenario
        .member
        .gateway()
        .send_state_event(&scenario.room_id, &changed)
        .await
        .expect_err("发言能力撤销后也不得再发布 Agent 状态");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);
}

/// 同一个 Agent 实例的状态事件；状态键固定，内容可以换。
struct AgentStatusProbe {
    state_key: MatrixStateKey,
}

impl AgentStatusProbe {
    fn with_status(&self, status: &str) -> MatrixStateEvent {
        MatrixStateEvent::new(
            MatrixEventType::new("io.github.rainyflash.agentroom.agent.status.v1")
                .expect("事件类型有效"),
            self.state_key.clone(),
            json!({ "schemaVersion": "1.0", "status": status }),
        )
        .expect("测试状态事件有效")
    }
}

fn agent_status_probe() -> AgentStatusProbe {
    AgentStatusProbe {
        state_key: MatrixStateKey::from_agent_instance_id(AgentInstanceId::from_uuid(
            Uuid::now_v7(),
        )),
    }
}

async fn verify_private_room_governance_boundary(scenario: &PrivateRoomScenario) {
    verify_removal_rotates_encryption(scenario).await;
    let denied = scenario
        .member
        .gateway()
        .send_event(
            &scenario.room_id,
            &message_event(unique_value("private-kicked"), "移除后不得发送"),
        )
        .await
        .expect_err("被移除成员不得继续写入房间");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);

    scenario
        .provisioner
        .ban(&scenario.room_id, &scenario.member_user_id)
        .await
        .expect("可封禁已移除成员");
    assert_eq!(
        scenario
            .provisioner
            .membership(&scenario.room_id, &scenario.member_user_id)
            .await
            .expect("封禁后成员状态可读取"),
        Some(PrivateMatrixMembership::Banned)
    );
    let denied = scenario
        .member
        .gateway()
        .join(&scenario.room_id)
        .await
        .expect_err("封禁成员不得重新加入");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);
    scenario
        .provisioner
        .archive(&scenario.room_id)
        .await
        .expect("归档必须收紧 Matrix 发言策略");
    let denied = scenario
        .owner
        .gateway()
        .send_event(
            &scenario.room_id,
            &message_event(unique_value("private-archived"), "归档后普通房主也不得发言"),
        )
        .await
        .expect_err("归档后非服务管理员必须进入只读状态");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);
}

async fn verify_removal_rotates_encryption(scenario: &PrivateRoomScenario) {
    let before_removal = send_with_retry(
        scenario.owner.gateway(),
        &scenario.room_id,
        &message_event(unique_value("private-before-removal"), "移除前加密消息"),
    )
    .await;
    let previous_session = encrypted_event_session_id(
        &scenario.base_url,
        &scenario.owner,
        &scenario.room_id,
        before_removal.event_id(),
    )
    .await;

    scenario
        .provisioner
        .kick(&scenario.room_id, &scenario.member_user_id)
        .await
        .expect("可从 Matrix 硬边界移除成员");
    assert_eq!(
        scenario
            .provisioner
            .membership(&scenario.room_id, &scenario.member_user_id)
            .await
            .expect("移除后成员状态可读取"),
        Some(PrivateMatrixMembership::Left)
    );
    sync_until_membership(
        scenario.owner.gateway(),
        &scenario.room_id,
        &scenario.member_user_id,
        "leave",
    )
    .await;
    let after_removal = send_with_retry(
        scenario.owner.gateway(),
        &scenario.room_id,
        &message_event(unique_value("private-after-removal"), "移除后加密消息"),
    )
    .await;
    let rotated_session = encrypted_event_session_id(
        &scenario.base_url,
        &scenario.owner,
        &scenario.room_id,
        after_removal.event_id(),
    )
    .await;
    assert_ne!(
        previous_session, rotated_session,
        "成员移除后必须为后续事件创建新的 Megolm 会话"
    );
    assert_removed_member_cannot_read_event(
        &scenario.base_url,
        &scenario.member,
        &scenario.room_id,
        after_removal.event_id(),
    )
    .await;
}

async fn sync_until_membership(
    gateway: &dyn MatrixGateway,
    room_id: &MatrixRoomId,
    user_id: &MatrixUserId,
    expected_membership: &str,
) {
    let mut since = None;
    for _ in 0..10 {
        let batch = sync(gateway, since).await;
        if batch.rooms().iter().any(|room| {
            room.room_id() == room_id
                && room
                    .state()
                    .iter()
                    .chain(room.timeline().iter())
                    .any(|event| {
                        event.event_type().as_str() == "m.room.member"
                            && event.state_key() == Some(user_id.as_str())
                            && event.content()["membership"] == expected_membership
                    })
        }) {
            return;
        }
        since = Some(batch.next_batch().clone());
    }
    panic!(
        "同步结果始终缺少成员 {} 的 {expected_membership} 状态",
        user_id.as_str()
    );
}

async fn encrypted_event_session_id(
    base_url: &str,
    reader: &MatrixConnection,
    room_id: &MatrixRoomId,
    event_id: &MatrixEventId,
) -> String {
    let response = read_raw_room_event(base_url, reader, room_id, event_id)
        .await
        .error_for_status()
        .expect("房间成员必须能读取自己的加密事件")
        .json::<serde_json::Value>()
        .await
        .expect("Matrix 加密事件必须是 JSON");
    assert_eq!(response["type"], "m.room.encrypted");
    assert_eq!(response["content"]["algorithm"], "m.megolm.v1.aes-sha2");
    response["content"]["session_id"]
        .as_str()
        .expect("Megolm 事件必须包含 session_id")
        .to_owned()
}

async fn assert_removed_member_cannot_read_event(
    base_url: &str,
    removed: &MatrixConnection,
    room_id: &MatrixRoomId,
    event_id: &MatrixEventId,
) {
    let response = read_raw_room_event(base_url, removed, room_id, event_id).await;
    assert!(
        matches!(
            response.status(),
            reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND
        ),
        "被移除成员不得取得或枚举移除后的加密事件，实际状态为 {}",
        response.status()
    );
}

async fn read_raw_room_event(
    base_url: &str,
    reader: &MatrixConnection,
    room_id: &MatrixRoomId,
    event_id: &MatrixEventId,
) -> reqwest::Response {
    let mut endpoint = reqwest::Url::parse(base_url).expect("Matrix 基础地址有效");
    endpoint
        .path_segments_mut()
        .expect("Matrix 基础地址可追加路径")
        .extend([
            "_matrix",
            "client",
            "v3",
            "rooms",
            room_id.as_str(),
            "event",
            event_id.as_str(),
        ]);
    reqwest::Client::new()
        .get(endpoint)
        .bearer_auth(reader.session().access_token().expose())
        .send()
        .await
        .expect("Matrix 原始事件读取请求必须返回 HTTP 响应")
}

fn application_service_provisioner(
    base_url: &str,
    application_service_token: String,
) -> MatrixApplicationServiceProvisioner {
    let configuration = MatrixApplicationServiceConfiguration::new(
        base_url,
        "matrix.agent-room.localhost",
        SecretValue::new(application_service_token).expect("Application Service Token 有效"),
        TEST_REQUEST_TIMEOUT,
    )
    .expect("Application Service 配置有效");
    MatrixApplicationServiceProvisioner::new(configuration).expect("适配器可初始化")
}

/// 每次建一个全新的受管用户和设备，并建立它的加密身份。
///
/// 加密房间只把房间密钥发给由主人签名的设备。全新账户能自动建立身份；反复用同一个种子账户
/// 登录会得到没有私钥的新设备，只能走恢复，所以加密房间的参与者都用全新账户。
async fn managed_user(
    provisioner: &MatrixApplicationServiceProvisioner,
    factory: &MatrixSdkClientFactory,
) -> MatrixConnection {
    let registration = MatrixAgentUserRegistration::new(MatrixAgentLocalpart::from_agent_id(
        AgentId::from_uuid(Uuid::now_v7()),
    ));
    let user_id = provisioner
        .ensure_user(&registration)
        .await
        .expect("可建立隔离的验收用户");
    let request = MatrixAgentDeviceSessionRequest::new(
        user_id,
        MatrixDeviceId::new(format!("AR_{}", Uuid::now_v7().simple())).expect("设备标识有效"),
        "Task 25 验收设备".to_owned(),
    )
    .expect("验收设备会话请求有效");
    let session = provisioner
        .issue_device_session(&request)
        .await
        .expect("可签发验收会话");
    with_encryption_identity(
        factory
            .restore_with_handoffs(&session)
            .await
            .expect("验收会话可恢复"),
    )
    .await
}

/// 加密房间里的房间密钥只发给由主人签名的设备，发送方自己也要有加密身份。
/// 与 Bridge 让 Agent 上线时自动建立身份一致；不再需要参与者之间核对安全码。
async fn with_encryption_identity(connection: MatrixSdkHandoffConnection) -> MatrixConnection {
    connection
        .security_gateway_handle()
        .execute(MatrixSecurityCommand::EstablishIdentity)
        .await
        .expect("首次使用的账户必须能自动建立加密身份");
    connection.into_parts().0
}

struct RoomScenario {
    developer: MatrixConnection,
    agent: MatrixConnection,
    room_id: MatrixRoomId,
    developer_baseline: MatrixSyncToken,
    agent_baseline: MatrixSyncToken,
}

struct MessageFlowResult {
    event_id: MatrixEventId,
    agent_next_batch: MatrixSyncToken,
}

async fn prepare_room(
    factory: &MatrixSdkClientFactory,
    developer_factory: &MatrixSdkClientFactory,
    developer_user: &str,
    developer_password: &str,
    agent_user: &str,
    agent_password: &str,
) -> RoomScenario {
    let developer = developer_factory
        .login(&login(developer_user, developer_password))
        .await
        .expect("开发者必须能通过标准登录接口认证");
    assert_eq!(
        developer.session().metadata().user_id().as_str(),
        developer_user
    );
    sync(developer.gateway(), None).await;
    let developer_session = developer.session().clone();
    // 恢复设备必须保留它的加密 Store，先退出旧客户端再模拟重新启动。
    drop(developer);
    let developer = developer_factory
        .restore(&developer_session)
        .await
        .expect("访问令牌必须能恢复同一 Matrix 设备会话");
    assert_eq!(developer.session().metadata(), developer_session.metadata());
    let restored_baseline = sync(developer.gateway(), None).await;
    let agent = factory
        .login(&login(agent_user, agent_password))
        .await
        .expect("Agent 必须能通过标准登录接口认证");
    let agent_user_id = MatrixUserId::new(agent_user).expect("种子 Agent 用户 ID 有效");

    let room_id = create_room_with_retry(developer.gateway(), &room_request()).await;
    let denied = agent
        .gateway()
        .join(&room_id)
        .await
        .expect_err("未受邀用户不得加入私有房间");
    assert_eq!(denied.kind(), MatrixFailureKind::Forbidden);

    invite_with_retry(developer.gateway(), &room_id, &agent_user_id).await;
    let invitation = sync(agent.gateway(), None).await;
    assert_room_kind(&invitation, &room_id, MatrixRoomSyncKind::Invited);

    join_with_retry(agent.gateway(), &room_id).await;
    let agent_joined = sync(agent.gateway(), Some(invitation.next_batch().clone())).await;
    assert_room_kind(&agent_joined, &room_id, MatrixRoomSyncKind::Joined);
    let agent_baseline = agent_joined.next_batch().clone();

    let developer_joined = sync(
        developer.gateway(),
        Some(restored_baseline.next_batch().clone()),
    )
    .await;
    assert_room_kind(&developer_joined, &room_id, MatrixRoomSyncKind::Joined);
    let developer_baseline = developer_joined.next_batch().clone();

    RoomScenario {
        developer,
        agent,
        room_id,
        developer_baseline,
        agent_baseline,
    }
}

async fn verify_space_alias(
    factory: &MatrixSdkClientFactory,
    connection: &MatrixConnection,
    observer_login: &MatrixLogin,
) {
    let gateway = connection.gateway();
    let alias =
        MatrixRoomAliasLocalpart::new(format!("sdk-space-test-{}", Uuid::now_v7().simple()))
            .expect("测试 Space 别名有效");
    let request = MatrixCreateRoom::new(
        Some("Agent Room Space 验收".to_owned()),
        Some("仅用于验证 Matrix Space 与确定性别名".to_owned()),
        MatrixRoomVisibility::Private,
        MatrixRoomPreset::PrivateChat,
        false,
        Vec::new(),
    )
    .expect("Space 创建请求有效")
    .with_kind(MatrixRoomKind::Space)
    .with_alias_localpart(alias.clone());
    let room_id = create_room_with_retry(gateway, &request).await;
    let resolved = gateway
        .resolve_room_alias(&alias)
        .await
        .expect("确定性别名必须能解析回 Space");
    assert_eq!(resolved, room_id);

    let child_alias =
        MatrixRoomAliasLocalpart::new(format!("sdk-child-test-{}", Uuid::now_v7().simple()))
            .expect("测试子房间别名有效");
    let child_request = MatrixCreateRoom::new(
        Some("Agent Room Space 子房间验收".to_owned()),
        Some("仅用于验证 m.space.child 状态".to_owned()),
        MatrixRoomVisibility::Private,
        MatrixRoomPreset::PrivateChat,
        false,
        Vec::new(),
    )
    .expect("子房间创建请求有效")
    .with_alias_localpart(child_alias);
    let child_id = create_room_with_retry(gateway, &child_request).await;
    let provisioning = MatrixRoomProvisioningAdapter::new(connection.gateway_handle());
    attach_with_retry(&provisioning, &room_id, &child_id).await;

    // 初始同步观察者使用独立新设备，不能把已有设备令牌装进全新空 Store。
    let observer = factory
        .login(observer_login)
        .await
        .expect("独立新设备必须能从头同步 Space 状态");
    assert_eq!(
        observer.session().metadata().user_id(),
        connection.session().metadata().user_id()
    );
    assert_ne!(
        observer.session().metadata().device_id(),
        connection.session().metadata().device_id()
    );
    let space = sync_until_room(observer.gateway(), &room_id, MatrixRoomSyncKind::Joined).await;
    let creation = space
        .state()
        .iter()
        .find(|event| event.event_type().as_str() == "m.room.create")
        .expect("初次同步必须包含 Space 创建状态");
    assert_eq!(creation.content()["type"], "m.space");
    let child = space
        .state()
        .iter()
        .chain(space.timeline().iter())
        .find(|event| {
            event.event_type().as_str() == "m.space.child"
                && event.state_key() == Some(child_id.as_str())
        })
        .expect("Space 初次同步必须包含子房间状态");
    assert_eq!(child.content()["suggested"], true);
    assert_eq!(
        child.content()["via"],
        json!(["matrix.agent-room.localhost"])
    );
    leave_with_retry(gateway, &child_id).await;
    leave_with_retry(gateway, &room_id).await;
}

async fn sync_until_room(
    gateway: &dyn MatrixGateway,
    room_id: &MatrixRoomId,
    kind: MatrixRoomSyncKind,
) -> MatrixRoomSync {
    let mut since = None;
    let mut available = Vec::new();
    for _ in 0..10 {
        let batch = sync(gateway, since).await;
        available.extend(
            batch
                .rooms()
                .iter()
                .map(|room| format!("{}:{:?}", room.room_id().as_str(), room.kind())),
        );
        if let Some(room) = batch
            .rooms()
            .iter()
            .find(|room| room.room_id() == room_id && room.kind() == kind)
        {
            return room.clone();
        }
        since = Some(batch.next_batch().clone());
    }
    panic!(
        "同步结果始终缺少房间 {} 的 {kind:?} 更新；实际房间：{available:?}",
        room_id.as_str()
    )
}

async fn verify_message_flow(scenario: &RoomScenario) -> MessageFlowResult {
    for index in 0..5 {
        let body = format!("历史消息 {index}");
        let event = message_event(unique_value("history"), &body);
        send_with_retry(scenario.developer.gateway(), &scenario.room_id, &event).await;
    }

    let duplicate = message_event(unique_value("stable"), "幂等消息");
    let first = send_with_retry(scenario.developer.gateway(), &scenario.room_id, &duplicate).await;
    let repeated =
        send_with_retry(scenario.developer.gateway(), &scenario.room_id, &duplicate).await;
    assert_eq!(first.event_id(), repeated.event_id());

    let developer_delta = sync(
        scenario.developer.gateway(),
        Some(scenario.developer_baseline.clone()),
    )
    .await;
    let reconciled = developer_delta
        .reconcile_transaction(duplicate.transaction_id())
        .expect("事务映射不得一对多")
        .expect("发送设备同步结果必须包含事务标识");
    assert_eq!(&reconciled, first.event_id());

    let initial_status = status_state_event(1);
    send_state_with_retry(
        scenario.developer.gateway(),
        &scenario.room_id,
        &initial_status,
    )
    .await;
    let current_status = status_state_event(2);
    send_state_with_retry(
        scenario.developer.gateway(),
        &scenario.room_id,
        &current_status,
    )
    .await;

    let agent_delta = sync(
        scenario.agent.gateway(),
        Some(scenario.agent_baseline.clone()),
    )
    .await;
    let room_delta = room_update(&agent_delta, &scenario.room_id, MatrixRoomSyncKind::Joined);
    let status = room_delta
        .timeline()
        .iter()
        .rev()
        .find(|event| {
            event.event_type().as_str() == "io.github.rainyflash.agentroom.agent.status.v1"
                && event.state_key() == Some("instance-test")
        })
        .or_else(|| {
            room_delta.state().iter().find(|event| {
                event.event_type().as_str() == "io.github.rainyflash.agentroom.agent.status.v1"
                    && event.state_key() == Some("instance-test")
            })
        })
        .expect("增量同步必须包含最新状态事件");
    assert_eq!(status.content()["revision"], 2);
    assert!(room_delta.timeline_limited());
    let previous_batch = room_delta
        .previous_batch()
        .cloned()
        .expect("受限时间线必须携带回填游标");
    let backfill = scenario
        .agent
        .gateway()
        .backfill(
            &scenario.room_id,
            &agent_room_application::ports::MatrixBackfillRequest::new(
                previous_batch,
                NonZeroU16::new(20).expect("测试页大小非零"),
            )
            .expect("回填请求有效"),
        )
        .await
        .expect("历史消息必须能通过标准 messages 接口回填");
    assert!(!backfill.events().is_empty());

    MessageFlowResult {
        event_id: first.event_id().clone(),
        agent_next_batch: agent_delta.next_batch().clone(),
    }
}

async fn verify_receipt_and_leave(scenario: &RoomScenario, message_flow: MessageFlowResult) {
    let developer_user_id = scenario.developer.session().metadata().user_id();
    let agent_user_id = scenario.agent.session().metadata().user_id();
    let developer_authority = scenario
        .developer
        .room_authority_gateway()
        .inspect_room_authority(&scenario.room_id, developer_user_id)
        .await
        .expect("创建者权威状态可读取");
    assert!(developer_authority.is_joined());
    assert!(developer_authority.power_level().is_at_least(50));
    let agent_authority = scenario
        .developer
        .room_authority_gateway()
        .inspect_room_authority(&scenario.room_id, agent_user_id)
        .await
        .expect("成员权威状态可读取");
    assert!(agent_authority.is_joined());
    assert!(!agent_authority.power_level().is_at_least(50));
    // 读消息用的轻量查询与完整查询结论一致。
    let agent_access = scenario
        .developer
        .room_authority_gateway()
        .inspect_room_access(&scenario.room_id, agent_user_id)
        .await
        .expect("成员的读写资格可读取");
    assert_eq!(agent_access, MatrixRoomAccess::from(agent_authority));

    scenario
        .agent
        .gateway()
        .send_receipt(
            &scenario.room_id,
            &MatrixReceipt::new(MatrixReceiptKind::Read, message_flow.event_id),
        )
        .await
        .expect("已加入用户必须能发送阅读回执");

    leave_with_retry(scenario.agent.gateway(), &scenario.room_id).await;
    let agent_left = sync(
        scenario.agent.gateway(),
        Some(message_flow.agent_next_batch),
    )
    .await;
    assert_room_kind(&agent_left, &scenario.room_id, MatrixRoomSyncKind::Left);
    let departed_authority = scenario
        .developer
        .room_authority_gateway()
        .inspect_room_authority(&scenario.room_id, agent_user_id)
        .await
        .expect("离房后的权威状态可读取");
    assert!(!departed_authority.is_joined());
    let departed_access = scenario
        .developer
        .room_authority_gateway()
        .inspect_room_access(&scenario.room_id, agent_user_id)
        .await
        .expect("离房后的读写资格可读取");
    assert_eq!(departed_access, MatrixRoomAccess::NotJoined);
    leave_with_retry(scenario.developer.gateway(), &scenario.room_id).await;
    let stale_snapshot = scenario
        .developer
        .room_authority_gateway()
        .inspect_room_authority(&scenario.room_id, agent_user_id)
        .await
        .expect_err("校验者离房后不得把离房快照当作当前状态");
    assert_eq!(stale_snapshot.kind(), MatrixFailureKind::Forbidden);
    let stale_access = scenario
        .developer
        .room_authority_gateway()
        .inspect_room_access(&scenario.room_id, agent_user_id)
        .await
        .expect_err("校验者离房后轻量查询同样拒绝");
    assert_eq!(stale_access.kind(), MatrixFailureKind::Forbidden);
}

fn factory(
    base_url: &str,
    request_timeout: Duration,
    timeline_limit: u16,
) -> MatrixSdkClientFactory {
    MatrixSdkClientFactory::new(configuration(base_url, request_timeout, timeline_limit))
}

fn configuration(
    base_url: &str,
    request_timeout: Duration,
    timeline_limit: u16,
) -> MatrixSdkConfiguration {
    MatrixSdkConfiguration::new(base_url, request_timeout)
        .expect("测试 Homeserver 配置有效")
        .with_sync_timeline_limit(NonZeroU16::new(timeline_limit).expect("时间线上限非零"))
        .expect("时间线上限有效")
}

fn login(user: &str, password: &str) -> MatrixLogin {
    MatrixLogin::new(
        user,
        SecretValue::new(password).expect("测试密码有效"),
        None,
        Some("Agent Room Matrix 验收".to_owned()),
    )
    .expect("测试登录请求有效")
}

fn room_request() -> MatrixCreateRoom {
    MatrixCreateRoom::new(
        Some(format!("Task 11 验收 {}", Uuid::now_v7().simple())),
        Some("仅用于自动化 Matrix 适配器验收".to_owned()),
        MatrixRoomVisibility::Private,
        MatrixRoomPreset::PrivateChat,
        false,
        Vec::new(),
    )
    .expect("测试房间请求有效")
}

fn message_event(transaction_id: String, body: &str) -> MatrixEvent {
    MatrixEvent::new(
        MatrixEventType::new("io.github.rainyflash.agentroom.message.preview.v1")
            .expect("事件类型有效"),
        MatrixTransactionId::new(transaction_id).expect("事务标识有效"),
        json!({
            "schemaVersion": "1.0",
            "body": body,
        }),
    )
    .expect("测试消息有效")
}

fn status_state_event(revision: u8) -> MatrixStateEvent {
    MatrixStateEvent::new(
        MatrixEventType::new("io.github.rainyflash.agentroom.agent.status.v1")
            .expect("事件类型有效"),
        MatrixStateKey::new("instance-test").expect("状态键有效"),
        json!({
            "schemaVersion": "1.0",
            "revision": revision,
        }),
    )
    .expect("测试状态事件有效")
}

/// 像 Bridge 和网关那样发：先 `ensure_room_ready`，再发一句。
async fn send_ready(
    speaker: &MatrixSdkHandoffConnection,
    room_id: &MatrixRoomId,
    body: &str,
) -> MatrixAcceptedEvent {
    speaker
        .security_gateway_handle()
        .ensure_room_ready(room_id)
        .await
        .expect("发送前必须能让成员名单跟上服务器");
    send_with_retry(
        speaker.matrix().gateway(),
        room_id,
        &message_event(unique_value("ready"), body),
    )
    .await
}

async fn send_with_retry(
    gateway: &dyn MatrixGateway,
    room_id: &MatrixRoomId,
    event: &MatrixEvent,
) -> MatrixAcceptedEvent {
    let policy = retry_policy();
    for completed_attempts in 1..=5 {
        match gateway.send_event(room_id, event).await {
            Ok(accepted) => return accepted,
            Err(failure) => wait_for_retry(policy, failure, completed_attempts).await,
        }
    }
    panic!("发送重试次数耗尽")
}

async fn create_room_with_retry(
    gateway: &dyn MatrixGateway,
    request: &MatrixCreateRoom,
) -> MatrixRoomId {
    let policy = retry_policy();
    for completed_attempts in 1..=5 {
        match gateway.create_room(request).await {
            Ok(room_id) => return room_id,
            Err(failure) => wait_for_retry(policy, failure, completed_attempts).await,
        }
    }
    panic!("建房重试次数耗尽")
}

async fn invite_with_retry(
    gateway: &dyn MatrixGateway,
    room_id: &MatrixRoomId,
    user_id: &MatrixUserId,
) {
    let policy = retry_policy();
    for completed_attempts in 1..=5 {
        match gateway.invite(room_id, user_id).await {
            Ok(()) => return,
            Err(failure) => wait_for_retry(policy, failure, completed_attempts).await,
        }
    }
    panic!("邀请重试次数耗尽")
}

async fn join_with_retry(gateway: &dyn MatrixGateway, room_id: &MatrixRoomId) {
    let policy = retry_policy();
    for completed_attempts in 1..=5 {
        match gateway.join(room_id).await {
            Ok(()) => return,
            Err(failure) => wait_for_retry(policy, failure, completed_attempts).await,
        }
    }
    panic!("入房重试次数耗尽")
}

async fn attach_with_retry(
    provisioning: &dyn RoomProvisioningGateway,
    space_id: &MatrixRoomId,
    child_id: &MatrixRoomId,
) {
    let policy = retry_policy();
    for completed_attempts in 1..=5 {
        match provisioning.attach_child(space_id, child_id).await {
            Ok(_) => return,
            Err(failure) => wait_for_retry(policy, failure, completed_attempts).await,
        }
    }
    panic!("Space 挂载重试次数耗尽")
}

async fn send_state_with_retry(
    gateway: &dyn MatrixGateway,
    room_id: &MatrixRoomId,
    event: &MatrixStateEvent,
) -> MatrixEventId {
    let policy = retry_policy();
    for completed_attempts in 1..=5 {
        match gateway.send_state_event(room_id, event).await {
            Ok(event_id) => return event_id,
            Err(failure) => wait_for_retry(policy, failure, completed_attempts).await,
        }
    }
    panic!("状态发送重试次数耗尽")
}

async fn leave_with_retry(gateway: &dyn MatrixGateway, room_id: &MatrixRoomId) {
    let policy = retry_policy();
    for completed_attempts in 1..=5 {
        match gateway.leave(room_id).await {
            Ok(()) => return,
            Err(failure) => wait_for_retry(policy, failure, completed_attempts).await,
        }
    }
    panic!("离房重试次数耗尽")
}

fn retry_policy() -> MatrixRetryPolicy {
    MatrixRetryPolicy::new(
        DurationMillis::new(100).expect("初始退避有效"),
        DurationMillis::new(5_000).expect("最大退避有效"),
        5,
    )
    .expect("重试策略有效")
}

async fn wait_for_retry(
    policy: MatrixRetryPolicy,
    failure: MatrixFailure,
    completed_attempts: u16,
) {
    match policy.recovery(failure, completed_attempts) {
        MatrixRecoveryAction::RetryAfter(delay) => {
            sleep(Duration::from_millis(delay.value())).await;
        }
        action => panic!("操作失败且不可安全重试：{failure:?}，恢复动作 {action:?}"),
    }
}

async fn sync(gateway: &dyn MatrixGateway, since: Option<MatrixSyncToken>) -> MatrixSyncBatch {
    let request = MatrixSyncRequest::new(
        since,
        DurationMillis::new(TEST_SYNC_TIMEOUT_MILLIS).expect("同步超时有效"),
        false,
    )
    .expect("同步请求有效");
    gateway
        .sync_once(&request)
        .await
        .expect("真实 Synapse 同步必须成功")
}

fn assert_room_kind(batch: &MatrixSyncBatch, room_id: &MatrixRoomId, kind: MatrixRoomSyncKind) {
    let _ = room_update(batch, room_id, kind);
}

fn room_update<'a>(
    batch: &'a MatrixSyncBatch,
    room_id: &MatrixRoomId,
    kind: MatrixRoomSyncKind,
) -> &'a MatrixRoomSync {
    let available = batch
        .rooms()
        .iter()
        .map(|room| format!("{}:{:?}", room.room_id().as_str(), room.kind()))
        .collect::<Vec<_>>();
    batch
        .rooms()
        .iter()
        .find(|room| room.room_id() == room_id && room.kind() == kind)
        .unwrap_or_else(|| {
            panic!(
                "同步结果缺少房间 {} 的 {kind:?} 更新；实际房间：{available:?}",
                room_id.as_str()
            )
        })
}

fn unique_value(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::now_v7().simple())
}

fn required_environment(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("缺少真实 Matrix 测试配置 {name}"))
}

struct HangingServer {
    url: String,
    task: JoinHandle<()>,
}

struct ClosingServer(HangingServer);

impl ClosingServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("必须能启动受控断线端点");
        let address = listener.local_addr().expect("回环地址有效");
        let task = tokio::spawn(async move {
            // SDK 可先发现服务器版本，再尝试登录；每次连接都必须立即关闭。
            loop {
                let (socket, _) = listener.accept().await.expect("断线端点必须接受连接");
                drop(socket);
            }
        });
        Self(HangingServer {
            url: format!("http://{address}"),
            task,
        })
    }

    fn url(&self) -> &str {
        self.0.url()
    }
}

impl HangingServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("必须能启动受控超时端点");
        let address = listener.local_addr().expect("回环地址有效");
        let task = tokio::spawn(async move {
            if let Ok((socket, _)) = listener.accept().await {
                let _socket = socket;
                pending::<()>().await;
            }
        });
        Self {
            url: format!("http://{address}"),
            task,
        }
    }

    fn url(&self) -> &str {
        &self.url
    }
}

impl Drop for HangingServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}
