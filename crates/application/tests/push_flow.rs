//! iOS 推送（`specs/ios-app/push.md`）：登记设备时替本人登记 pusher 和“提到我”的规则；发送方报“找你”，
//! 只推给房间里此刻在的人、等正文最多 6 秒；免打扰、暂停提醒、读过的不推；Synapse 交来的加密房间
//! 消息按房间合并、不响，报过“找你”的不重复；私聊只推对方；APNs 说令牌没了就删设备。

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, AtomicU64, Ordering},
    },
};

use agent_room_application::{
    authentication::AuthenticatedPrincipal,
    ports::{
        ApnsGateway, ApnsOutcome, ApnsRequest, ApnsUrgency, Clock, IdentifierFactory, MatrixPusher,
        PortFuture, PushDeviceRecord, PushDeviceRegistration, PushDeviceSaved, PushDeviceStore,
        PushDirectory, PushEventFacts, PushMatrixGateway, PushMatrixUnavailable, PushPreviewSealer,
        PushRoom, PushRoomKind, PushSealFailure, SealedPushPreview,
    },
    push::{
        ForgetPushDevice, GatewayNotification, PushDependencies, PushFailureKind, PushHintRequest,
        PushHintSender, PushService, PushSettings, PushTextsRequest, PushUseCases,
        RegisterPushDevice,
    },
};
use agent_room_domain::{
    DomainResult,
    ids::{
        AdapterBindingId, AgentCardSnapshotId, AgentId, AgentInstanceId, AutomationGrantId,
        ContentId, DeviceAccessTokenId, DeviceId, DeviceRefreshTokenId, DeviceTokenFamilyId,
        HandoffId, LoginAttemptId, PrincipalId, PushDeviceId, PushInstallationId, RoomCatalogId,
        RoomInstanceId, RoomReservationId, WebSessionId,
    },
    time::UtcMillis,
};
use serde_json::{Value, json};
use uuid::Uuid;

const NOW: i64 = 1_790_000_000_000;
const ROOM: &str = "!room:agentroom.chat";
const DIRECT: &str = "!direct:agentroom.chat";
const ANN: &str = "@ann:agentroom.chat";
const BOB: &str = "@bob:agentroom.chat";
const AGENT: &str = "@_agent_codex:agentroom.chat";
const GATEWAY: &str = "http://10.231.218.2:8090/_matrix/push/v1/notify";

#[tokio::test]
async fn 登记设备时替本人登记_pusher_和提到我的规则() {
    let fixture = Fixture::new();
    let id = fixture
        .service
        .register_device(registration(ANN, 1, "production"))
        .await
        .expect("能登记");
    assert_eq!(fixture.devices.all().len(), 1);
    assert_eq!(fixture.devices.all()[0].id, id);
    let pushers = fixture.matrix.pushers();
    assert_eq!(pushers.len(), 1);
    assert_eq!(pushers[0].0, ANN);
    assert_eq!(pushers[0].1, "dev.agent-room.ios");
    assert_eq!(pushers[0].3, GATEWAY);
    assert_eq!(fixture.matrix.rules(), vec![ANN.to_owned()]);

    // 同一次安装换到 Bob：Ann 那一条让出来，她在 Synapse 上的 pusher 删掉。
    fixture
        .service
        .register_device(registration(BOB, 1, "sandbox"))
        .await
        .expect("换账号也能登记");
    assert_eq!(fixture.devices.all().len(), 1);
    assert_eq!(fixture.devices.all()[0].matrix_user_id, BOB);
    assert_eq!(fixture.matrix.removed_pushers(), vec![ANN.to_owned()]);
    assert_eq!(
        fixture.matrix.pushers().last().map(|p| p.1.clone()),
        Some("dev.agent-room.ios.sandbox".to_owned())
    );

    fixture
        .service
        .forget_device(ForgetPushDevice {
            actor: principal(BOB),
            installation_id: installation(1),
        })
        .await
        .expect("能删");
    assert!(fixture.devices.all().is_empty());
}

#[tokio::test]
async fn 不收别的应用和认不出的设备_没开推送时说没开() {
    let fixture = Fixture::new();
    let mut wrong_app = registration(ANN, 1, "production");
    wrong_app.app_id = "com.example.other".to_owned();
    assert_eq!(
        fixture
            .service
            .register_device(wrong_app)
            .await
            .map_err(|failure| failure.kind),
        Err(PushFailureKind::InvalidRequest)
    );
    let mut wrong_key = registration(ANN, 1, "production");
    wrong_key.preview_key[0] = 2;
    assert_eq!(
        fixture
            .service
            .register_device(wrong_key)
            .await
            .map_err(|failure| failure.kind),
        Err(PushFailureKind::InvalidRequest)
    );

    let disabled = Fixture::with_settings(PushSettings::disabled());
    assert!(!disabled.service.available());
    assert_eq!(
        disabled
            .service
            .register_device(registration(ANN, 1, "production"))
            .await
            .map_err(|failure| failure.kind),
        Err(PushFailureKind::Unavailable)
    );
    let accepted = disabled
        .service
        .hint(hint(BOB, "$evt", &[ANN]))
        .await
        .expect("没开时报了也不出错");
    assert!(accepted.hint_id.is_none());
}

#[tokio::test]
async fn 提到你的消息带着正文推_只推房间里的人() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    fixture.register(BOB, 2).await;
    fixture.matrix.add_event("$evt", BOB, NOW - 1_000);

    let accepted = fixture
        .service
        .hint(hint(BOB, "$evt", &[ANN, "@ghost:agentroom.chat", BOB]))
        .await
        .expect("能报");
    assert_eq!(
        accepted.recipients.len(),
        1,
        "只有 Ann：不在房间的、发送方自己都不算"
    );
    let hint_id = accepted.hint_id.expect("要交正文");
    fixture
        .service
        .attach_texts(PushTextsRequest {
            sender: PushHintSender::Person {
                matrix_user_id: BOB.to_owned(),
            },
            hint_id,
            texts: vec![(accepted.recipients[0].device_id, sealed_text("正文"))],
        })
        .await
        .expect("能交正文");

    let round = fixture.service.flush_due().await;
    assert_eq!(round.delivered, 1);
    let sent = fixture.apns.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].urgency, ApnsUrgency::Alert);
    assert!(sent[0].collapse_id.is_none());
    let context = opened(&sent[0].payload["ar"]["c"]);
    assert_eq!(context["kind"], "mention");
    assert_eq!(context["sender"], "Bob");
    assert_eq!(context["room"], "备份改造");
    assert_eq!(sent[0].payload["ar"]["t"], sealed_text("正文"));
    assert_eq!(sent[0].payload["aps"]["alert"]["body"], "有人找你");
}

#[tokio::test]
async fn 同一条报两次只推一次() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    fixture.matrix.add_event("$evt", BOB, NOW - 1_000);
    let first = fixture
        .service
        .hint(hint(BOB, "$evt", &[ANN]))
        .await
        .expect("能报");
    assert_eq!(first.recipients.len(), 1);
    let again = fixture
        .service
        .hint(hint(BOB, "$evt", &[ANN]))
        .await
        .expect("再报一次也不出错");
    assert!(again.hint_id.is_none());
    assert!(again.recipients.is_empty());
    fixture.clock.advance(6_000);
    assert_eq!(fixture.service.flush_due().await.delivered, 1);
}

#[tokio::test]
async fn 正文没来_等满六秒只带谁和在哪推() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    fixture.matrix.add_event("$evt", BOB, NOW - 1_000);
    let accepted = fixture
        .service
        .hint(hint(BOB, "$evt", &[ANN]))
        .await
        .expect("能报");
    assert_eq!(fixture.service.flush_due().await.delivered, 0);
    fixture.clock.advance(6_000);
    assert_eq!(fixture.service.flush_due().await.delivered, 1);
    assert!(fixture.apns.sent()[0].payload["ar"].get("t").is_none());
    let late = fixture
        .service
        .attach_texts(PushTextsRequest {
            sender: PushHintSender::Person {
                matrix_user_id: BOB.to_owned(),
            },
            hint_id: accepted.hint_id.expect("提示"),
            texts: vec![],
        })
        .await;
    assert_eq!(
        late.map_err(|failure| failure.kind),
        Err(PushFailureKind::HintExpired)
    );
}

#[tokio::test]
async fn 报的事件对不上就不推() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    fixture.matrix.add_event("$someone-else", ANN, NOW - 1_000);
    fixture.matrix.add_event("$old", BOB, NOW - 10 * 60_000);
    for event in ["$someone-else", "$old", "$missing"] {
        assert_eq!(
            fixture
                .service
                .hint(hint(BOB, event, &[ANN]))
                .await
                .map_err(|failure| failure.kind),
            Err(PushFailureKind::HintRejected),
            "{event}"
        );
    }
    let stranger = PushHintRequest {
        sender: PushHintSender::Agent {
            principal_id: principal_id(ANN),
            agent_id: AgentId::from_uuid(Uuid::from_u128(77)),
        },
        ..hint(BOB, "$evt", &[ANN])
    };
    assert_eq!(
        fixture
            .service
            .hint(stranger)
            .await
            .map_err(|failure| failure.kind),
        Err(PushFailureKind::Forbidden)
    );
}

#[tokio::test]
async fn 免打扰_暂停提醒_已经读过的都不推() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    for (event, workspace) in [
        ("$muted", workspace_entry("mute", ROOM, &json!(true))),
        ("$paused", workspace_entry("dnd", "global", &json!(null))),
        (
            "$read",
            workspace_entry(
                "read",
                ROOM,
                &json!({ "eventId": "$read", "timestamp": NOW }),
            ),
        ),
    ] {
        fixture.matrix.set_workspace(ANN, workspace);
        fixture.clock.advance(20_000);
        fixture
            .matrix
            .add_event(event, BOB, fixture.clock.at() - 1_000);
        fixture
            .service
            .announce(hint(BOB, event, &[ANN]), None)
            .await
            .expect("能报");
        let round = fixture.service.flush_due().await;
        assert_eq!((round.delivered, round.skipped), (0, 1), "{event}");
    }
    assert!(fixture.apns.sent().is_empty());
}

#[tokio::test]
async fn 私聊里_agent_说的每一句都推给人() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    fixture.matrix.add_event("$dm", AGENT, NOW - 500);
    fixture
        .service
        .announce(
            PushHintRequest {
                matrix_room_id: DIRECT.to_owned(),
                ..hint(AGENT, "$dm", &[])
            },
            Some("跑完了".to_owned()),
        )
        .await
        .expect("能报");
    assert_eq!(fixture.service.flush_due().await.delivered, 1);
    let sent = &fixture.apns.sent()[0];
    let context = opened(&sent.payload["ar"]["c"]);
    assert_eq!(context["kind"], "direct");
    assert_eq!(context["sender"], "Codex #2316");
    assert!(
        context["path"]
            .as_str()
            .is_some_and(|path| path.contains("?direct=")),
        "{context}"
    );
    let text = opened(&sent.payload["ar"]["t"]);
    assert_eq!(text, json!({ "v": 1, "eventId": "$dm", "text": "跑完了" }));
}

#[tokio::test]
async fn synapse_交来的加密消息按房间合并_不响_找过你的不算() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    let pushkey = fixture.devices.all()[0].pushkey.clone();
    for event in ["$1", "$2", "$3"] {
        let rejected = fixture
            .service
            .gateway_notify(encrypted(event, &pushkey))
            .await;
        assert!(rejected.is_empty());
    }
    fixture.matrix.add_event("$2", BOB, NOW - 100);
    fixture
        .service
        .announce(hint(BOB, "$2", &[ANN]), None)
        .await
        .expect("能报");
    let round = fixture.service.flush_due().await;
    assert_eq!(round.delivered, 1, "找你的那一条马上推");
    fixture.clock.advance(10_000);
    assert_eq!(fixture.service.flush_due().await.delivered, 1);
    let sent = fixture.apns.sent();
    let activity = &sent[1];
    assert_eq!(activity.urgency, ApnsUrgency::Passive);
    assert!(activity.collapse_id.is_some());
    assert!(activity.payload["aps"].get("sound").is_none());
    let context = opened(&activity.payload["ar"]["c"]);
    assert_eq!(context["kind"], "activity");
    assert_eq!(context["count"], 2);

    let rejected = fixture
        .service
        .gateway_notify(encrypted("$4", "unknown-pushkey"))
        .await;
    assert_eq!(rejected, vec!["unknown-pushkey".to_owned()]);
}

#[tokio::test]
async fn apns_说令牌没了就删设备和_pusher() {
    let fixture = Fixture::new();
    fixture.register(ANN, 1).await;
    fixture.apns.reply(ApnsOutcome::Unregistered);
    fixture.matrix.add_event("$evt", BOB, NOW - 100);
    fixture
        .service
        .announce(hint(BOB, "$evt", &[ANN]), None)
        .await
        .expect("能报");
    assert_eq!(fixture.service.flush_due().await.unregistered, 1);
    assert!(fixture.devices.all().is_empty());
    assert_eq!(fixture.matrix.removed_pushers(), vec![ANN.to_owned()]);
}

// ---- 夹具 ----

struct Fixture {
    service: PushService,
    clock: Arc<TestClock>,
    devices: Arc<TestDevices>,
    matrix: Arc<TestMatrix>,
    apns: Arc<TestApns>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_settings(PushSettings {
            enabled: true,
            app_id: "dev.agent-room.ios".to_owned(),
            gateway_url: GATEWAY.to_owned(),
        })
    }

    fn with_settings(settings: PushSettings) -> Self {
        let clock = Arc::new(TestClock(AtomicI64::new(NOW)));
        let devices = Arc::new(TestDevices::default());
        let matrix = Arc::new(TestMatrix::default());
        let apns = Arc::new(TestApns::default());
        let service = PushService::new(PushDependencies {
            settings,
            devices: devices.clone(),
            directory: Arc::new(TestDirectory),
            matrix: matrix.clone(),
            sealer: Arc::new(TestSealer::default()),
            apns: apns.clone(),
            clock: clock.clone(),
            ids: Arc::new(TestIds(AtomicU64::new(1_000))),
        });
        Self {
            service,
            clock,
            devices,
            matrix,
            apns,
        }
    }

    async fn register(&self, user: &str, installation: u128) {
        self.service
            .register_device(registration(user, installation, "production"))
            .await
            .expect("能登记");
    }
}

fn principal_id(user: &str) -> PrincipalId {
    let seed = match user {
        ANN => 1,
        BOB => 2,
        _ => 3,
    };
    PrincipalId::from_uuid(Uuid::from_u128(seed))
}

fn principal(user: &str) -> AuthenticatedPrincipal {
    AuthenticatedPrincipal {
        principal_id: principal_id(user),
        matrix_user_id: user.to_owned(),
        display_name: user.to_owned(),
        locale: "zh-CN".to_owned(),
        authenticated_at: UtcMillis::new(NOW).expect("时间"),
        expires_at: UtcMillis::new(NOW + 1).expect("时间"),
        recently_authenticated: true,
    }
}

fn installation(seed: u128) -> PushInstallationId {
    PushInstallationId::from_uuid(Uuid::from_u128(500 + seed))
}

fn registration(user: &str, seed: u128, environment: &str) -> RegisterPushDevice {
    let mut key = vec![4_u8; 65];
    key[1] = u8::try_from(seed).expect("小");
    RegisterPushDevice {
        actor: principal(user),
        installation_id: installation(seed),
        platform: "ios".to_owned(),
        app_id: "dev.agent-room.ios".to_owned(),
        environment: environment.to_owned(),
        token: format!("{seed:02x}").repeat(32),
        preview_key: key,
        locale: "zh-CN".to_owned(),
        device_name: Some("iPhone".to_owned()),
    }
}

fn hint(sender: &str, event: &str, mentions: &[&str]) -> PushHintRequest {
    PushHintRequest {
        sender: PushHintSender::Server {
            matrix_user_id: sender.to_owned(),
        },
        matrix_room_id: ROOM.to_owned(),
        event_id: event.to_owned(),
        mentions: mentions.iter().map(|user| (*user).to_owned()).collect(),
        everyone: false,
        reply_to: None,
    }
}

fn encrypted(event: &str, pushkey: &str) -> GatewayNotification {
    GatewayNotification {
        event_id: Some(event.to_owned()),
        room_id: Some(ROOM.to_owned()),
        event_type: Some("m.room.encrypted".to_owned()),
        sender: Some(BOB.to_owned()),
        pushkeys: vec![pushkey.to_owned()],
        ..GatewayNotification::default()
    }
}

fn sealed_text(text: &str) -> String {
    format!("v1.{}", "t".repeat(128)) + &hex(text)
}

fn hex(text: &str) -> String {
    hex_bytes(text.as_bytes())
}

fn hex_bytes(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes
        .iter()
        .flat_map(|byte| {
            [
                char::from(DIGITS[usize::from(byte >> 4)]),
                char::from(DIGITS[usize::from(byte & 0x0F)]),
            ]
        })
        .collect()
}

/// 假的封存：`v1.` 加 128 个 `s` 再加明文的十六进制，测试里直接读回来。
fn opened(sealed: &Value) -> Value {
    let body = sealed
        .as_str()
        .and_then(|value| value.strip_prefix(&format!("v1.{}", "s".repeat(128))))
        .expect("服务器封存的");
    let bytes: Vec<u8> = (0..body.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&body[index..index + 2], 16).expect("十六进制"))
        .collect();
    serde_json::from_slice(&bytes).expect("json")
}

fn workspace_entry(kind: &str, id: &str, value: &Value) -> Value {
    json!({ "schema": 1, "entries": [{ "kind": kind, "id": id, "value": value, "clock": 1, "writerId": "web" }] })
}

struct TestClock(AtomicI64);

impl TestClock {
    fn advance(&self, by: i64) {
        self.0.fetch_add(by, Ordering::SeqCst);
    }

    fn at(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

impl Clock for TestClock {
    fn now(&self) -> UtcMillis {
        UtcMillis::new(self.at()).expect("时间")
    }
}

#[derive(Default)]
struct TestDevices(Mutex<Vec<PushDeviceRecord>>);

impl TestDevices {
    fn all(&self) -> Vec<PushDeviceRecord> {
        self.0.lock().expect("锁").clone()
    }
}

impl PushDeviceStore for TestDevices {
    fn save_push_device(
        &self,
        registration: PushDeviceRegistration,
    ) -> PortFuture<'_, DomainResult<PushDeviceSaved>> {
        Box::pin(async move {
            let mut devices = self.0.lock().expect("锁");
            let user = match registration.principal_id {
                id if id == principal_id(ANN) => ANN,
                id if id == principal_id(BOB) => BOB,
                _ => AGENT,
            };
            let existing = devices
                .iter()
                .find(|device| {
                    device.installation_id == registration.installation_id
                        && device.principal_id == registration.principal_id
                })
                .cloned();
            let (displaced, kept): (Vec<_>, Vec<_>) = devices.drain(..).partition(|device| {
                device.installation_id == registration.installation_id
                    || device.token == registration.token
            });
            *devices = kept;
            let displaced = displaced
                .into_iter()
                .filter(|device| Some(device.id) != existing.as_ref().map(|kept| kept.id))
                .collect();
            let device = PushDeviceRecord {
                id: existing.as_ref().map_or(registration.id, |kept| kept.id),
                principal_id: registration.principal_id,
                matrix_user_id: user.to_owned(),
                installation_id: registration.installation_id,
                app_id: registration.app_id,
                environment: registration.environment,
                token: registration.token,
                preview_key: registration.preview_key,
                pushkey: existing.map_or(registration.pushkey, |kept| kept.pushkey),
                locale: registration.locale,
                device_name: registration.device_name,
            };
            devices.push(device.clone());
            Ok(PushDeviceSaved { device, displaced })
        })
    }

    fn remove_push_device(
        &self,
        principal_id: PrincipalId,
        installation_id: PushInstallationId,
    ) -> PortFuture<'_, DomainResult<Option<PushDeviceRecord>>> {
        Box::pin(async move {
            let mut devices = self.0.lock().expect("锁");
            let position = devices.iter().position(|device| {
                device.principal_id == principal_id && device.installation_id == installation_id
            });
            Ok(position.map(|index| devices.remove(index)))
        })
    }

    fn remove_push_device_by_id(&self, id: PushDeviceId) -> PortFuture<'_, DomainResult<()>> {
        Box::pin(async move {
            self.0.lock().expect("锁").retain(|device| device.id != id);
            Ok(())
        })
    }

    fn push_devices_for_users<'a>(
        &'a self,
        matrix_user_ids: &'a [String],
        limit: usize,
    ) -> PortFuture<'a, DomainResult<Vec<PushDeviceRecord>>> {
        Box::pin(async move {
            Ok(self
                .all()
                .into_iter()
                .filter(|device| matrix_user_ids.contains(&device.matrix_user_id))
                .take(limit)
                .collect())
        })
    }

    fn push_device_by_pushkey<'a>(
        &'a self,
        pushkey: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<PushDeviceRecord>>> {
        Box::pin(async move {
            Ok(self
                .all()
                .into_iter()
                .find(|device| device.pushkey == pushkey))
        })
    }
}

struct TestDirectory;

impl PushDirectory for TestDirectory {
    fn push_room<'a>(
        &'a self,
        matrix_room_id: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<PushRoom>>> {
        Box::pin(async move {
            let kind = match matrix_room_id {
                ROOM => PushRoomKind::Room,
                DIRECT => PushRoomKind::Direct {
                    person: ANN.to_owned(),
                    agent: AGENT.to_owned(),
                },
                _ => return Ok(None),
            };
            Ok(Some(PushRoom {
                catalog_id: RoomCatalogId::from_uuid(Uuid::from_u128(9)),
                matrix_room_id: matrix_room_id.to_owned(),
                name: "备份改造".to_owned(),
                parent_name: None,
                encrypted: true,
                kind,
            }))
        })
    }

    fn push_sender_name<'a>(
        &'a self,
        matrix_user_id: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<String>>> {
        Box::pin(async move {
            Ok(match matrix_user_id {
                BOB => Some("Bob".to_owned()),
                AGENT => Some("Codex #2316".to_owned()),
                _ => None,
            })
        })
    }

    fn owned_agent_matrix_user(
        &self,
        _principal_id: PrincipalId,
        _agent_id: AgentId,
    ) -> PortFuture<'_, DomainResult<Option<String>>> {
        Box::pin(async { Ok(None) })
    }
}

#[derive(Default)]
struct TestMatrix {
    events: Mutex<HashMap<String, PushEventFacts>>,
    workspaces: Mutex<HashMap<String, Value>>,
    pushers: Mutex<Vec<(String, String, String, String)>>,
    removed: Mutex<Vec<String>>,
    rules: Mutex<Vec<String>>,
}

impl TestMatrix {
    fn add_event(&self, event: &str, sender: &str, at: i64) {
        self.events.lock().expect("锁").insert(
            event.to_owned(),
            PushEventFacts {
                sender: sender.to_owned(),
                origin_server_ts: at,
            },
        );
    }

    fn set_workspace(&self, user: &str, document: Value) {
        self.workspaces
            .lock()
            .expect("锁")
            .insert(user.to_owned(), document);
    }

    fn pushers(&self) -> Vec<(String, String, String, String)> {
        self.pushers.lock().expect("锁").clone()
    }

    fn removed_pushers(&self) -> Vec<String> {
        self.removed.lock().expect("锁").clone()
    }

    fn rules(&self) -> Vec<String> {
        self.rules.lock().expect("锁").clone()
    }
}

impl PushMatrixGateway for TestMatrix {
    fn event_facts<'a>(
        &'a self,
        _as_user: &'a str,
        _matrix_room_id: &'a str,
        event_id: &'a str,
    ) -> PortFuture<'a, Result<Option<PushEventFacts>, PushMatrixUnavailable>> {
        Box::pin(async move { Ok(self.events.lock().expect("锁").get(event_id).cloned()) })
    }

    fn joined_members<'a>(
        &'a self,
        _as_user: &'a str,
        matrix_room_id: &'a str,
    ) -> PortFuture<'a, Result<Vec<String>, PushMatrixUnavailable>> {
        Box::pin(async move {
            Ok(match matrix_room_id {
                DIRECT => vec![ANN.to_owned(), AGENT.to_owned()],
                _ => vec![ANN.to_owned(), BOB.to_owned(), AGENT.to_owned()],
            })
        })
    }

    fn personal_workspace<'a>(
        &'a self,
        user_id: &'a str,
    ) -> PortFuture<'a, Result<Option<Value>, PushMatrixUnavailable>> {
        Box::pin(async move { Ok(self.workspaces.lock().expect("锁").get(user_id).cloned()) })
    }

    fn set_pusher<'a>(
        &'a self,
        pusher: MatrixPusher<'a>,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>> {
        Box::pin(async move {
            self.pushers.lock().expect("锁").push((
                pusher.user_id.to_owned(),
                pusher.app_id.to_owned(),
                pusher.pushkey.to_owned(),
                pusher.gateway_url.to_owned(),
            ));
            Ok(())
        })
    }

    fn remove_pusher<'a>(
        &'a self,
        user_id: &'a str,
        _app_id: &'a str,
        _pushkey: &'a str,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>> {
        Box::pin(async move {
            self.removed.lock().expect("锁").push(user_id.to_owned());
            Ok(())
        })
    }

    fn ensure_mention_rule<'a>(
        &'a self,
        user_id: &'a str,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>> {
        Box::pin(async move {
            let mut rules = self.rules.lock().expect("锁");
            if !rules.iter().any(|rule| rule == user_id) {
                rules.push(user_id.to_owned());
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct TestSealer(AtomicU64);

impl PushPreviewSealer for TestSealer {
    fn seal(
        &self,
        plaintext: &[u8],
        _recipient: &agent_room_domain::push::PushPreviewKey,
    ) -> Result<SealedPushPreview, PushSealFailure> {
        let body = hex_bytes(plaintext);
        Ok(SealedPushPreview::new(format!(
            "v1.{}{body}",
            "s".repeat(128)
        )))
    }

    fn room_tag(&self, pushkey: &str, matrix_room_id: &str) -> String {
        format!("{}{}", pushkey.len(), matrix_room_id.len())
    }

    fn new_pushkey(&self) -> Result<String, PushSealFailure> {
        let next = self.0.fetch_add(1, Ordering::SeqCst);
        Ok(format!("{next:043}"))
    }
}

#[derive(Default)]
struct TestApns {
    sent: Mutex<Vec<ApnsRequest>>,
    reply: Mutex<Option<ApnsOutcome>>,
}

impl TestApns {
    fn sent(&self) -> Vec<ApnsRequest> {
        self.sent.lock().expect("锁").clone()
    }

    fn reply(&self, outcome: ApnsOutcome) {
        *self.reply.lock().expect("锁") = Some(outcome);
    }
}

impl ApnsGateway for TestApns {
    fn send<'a>(&'a self, request: &'a ApnsRequest) -> PortFuture<'a, ApnsOutcome> {
        Box::pin(async move {
            self.sent.lock().expect("锁").push(request.clone());
            self.reply
                .lock()
                .expect("锁")
                .unwrap_or(ApnsOutcome::Delivered)
        })
    }
}

struct TestIds(AtomicU64);

impl TestIds {
    fn next(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst)))
    }
}

impl IdentifierFactory for TestIds {
    fn principal_id(&self) -> PrincipalId {
        PrincipalId::from_uuid(self.next())
    }
    fn login_attempt_id(&self) -> LoginAttemptId {
        LoginAttemptId::from_uuid(self.next())
    }
    fn web_session_id(&self) -> WebSessionId {
        WebSessionId::from_uuid(self.next())
    }
    fn device_id(&self) -> DeviceId {
        DeviceId::from_uuid(self.next())
    }
    fn device_token_family_id(&self) -> DeviceTokenFamilyId {
        DeviceTokenFamilyId::from_uuid(self.next())
    }
    fn device_access_token_id(&self) -> DeviceAccessTokenId {
        DeviceAccessTokenId::from_uuid(self.next())
    }
    fn device_refresh_token_id(&self) -> DeviceRefreshTokenId {
        DeviceRefreshTokenId::from_uuid(self.next())
    }
    fn agent_id(&self) -> AgentId {
        AgentId::from_uuid(self.next())
    }
    fn agent_card_snapshot_id(&self) -> AgentCardSnapshotId {
        AgentCardSnapshotId::from_uuid(self.next())
    }
    fn adapter_binding_id(&self) -> AdapterBindingId {
        AdapterBindingId::from_uuid(self.next())
    }
    fn agent_instance_id(&self) -> AgentInstanceId {
        AgentInstanceId::from_uuid(self.next())
    }
    fn room_catalog_id(&self) -> RoomCatalogId {
        RoomCatalogId::from_uuid(self.next())
    }
    fn room_instance_id(&self) -> RoomInstanceId {
        RoomInstanceId::from_uuid(self.next())
    }
    fn room_reservation_id(&self) -> RoomReservationId {
        RoomReservationId::from_uuid(self.next())
    }
    fn content_id(&self) -> ContentId {
        ContentId::from_uuid(self.next())
    }
    fn handoff_id(&self) -> HandoffId {
        HandoffId::from_uuid(self.next())
    }
    fn automation_grant_id(&self) -> AutomationGrantId {
        AutomationGrantId::from_uuid(self.next())
    }
}
