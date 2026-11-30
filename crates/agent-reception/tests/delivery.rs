use agent_room_agent_client::{BridgeToolClient, BridgeToolFuture, reception::ReceptionCheckpoint};
use agent_room_agent_reception::*;
use agent_room_bridge_ipc::*;
use serde_json::json;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[path = "delivery/ownership.rs"]
mod ownership;

#[derive(Clone)]
struct Bridge {
    identity: String,
    source: IpcMessagePreviewSummary,
    /// 排在 source 前面、一起到的消息。
    before: Arc<Mutex<Vec<IpcMessagePreviewSummary>>>,
    /// 房间列表里这个房间是不是私人房间。
    private_room: bool,
    replies: Arc<Mutex<Vec<IpcMessagePreviewSummary>>>,
    /// 按 ID 取时给出的整条消息（全文）。
    whole: Arc<Mutex<Vec<IpcMessagePreviewSummary>>>,
    reception: Arc<Mutex<Option<ReceptionRecord>>>,
    outcome: Arc<Mutex<Reply>>,
    sent: Arc<Mutex<Vec<IpcSendMessageRequest>>>,
    /// 在 Bridge 上确认过的位置。
    acks: Arc<Mutex<Vec<String>>>,
    /// 接收端替宿主打开过的内容。
    opened: Arc<Mutex<Vec<String>>>,
}
impl Bridge {
    fn acknowledge(&self, event_id: String) -> IpcResponse {
        self.acks.lock().unwrap().push(event_id.clone());
        IpcResponse::InboxAcknowledged {
            room_id: "!room:test".into(),
            event_id,
            acknowledged: true,
            pending: 0,
        }
    }

    fn publish(&self, request: &IpcSendMessageRequest, outcome: Reply) {
        if matches!(outcome, Reply::Missing) {
            return;
        }
        let mut message = self.source.clone();
        message.message_id = request.submission_id.clone().unwrap();
        message.event_id = "$reply".into();
        message.reply_to_message_id = Some(if matches!(outcome, Reply::WrongRelation) {
            uuid::Uuid::now_v7().to_string()
        } else {
            self.source.message_id.clone()
        });
        message.actor = IpcActorSummary::Agent {
            agent: IpcAgentSummary {
                agent_id: if matches!(outcome, Reply::WrongAgent) {
                    uuid::Uuid::now_v7().to_string()
                } else {
                    self.identity.clone()
                },
                display_name: "Receiver".into(),
                matrix_user_id: "@agent:test".into(),
                avatar_url: None,
            },
            instance_id: self.identity.clone(),
            provenance: IpcMessageProvenance::AutonomousAgent,
        };
        self.replies.lock().unwrap().push(message);
    }

    /// 按 ID 取：给出备好的整条消息，没备的放进 missing。
    fn lookup(&self, ids: &[String]) -> IpcResponse {
        let whole = self.whole.lock().unwrap();
        let found = |id: &String| whole.iter().find(|message| message.event_id == *id);
        IpcResponse::Messages {
            messages: ids.iter().filter_map(found).cloned().collect(),
            missing: ids
                .iter()
                .filter(|id| found(id).is_none())
                .cloned()
                .collect(),
            more: Vec::new(),
        }
    }

    fn host_session(&self, state: IpcHostSessionState) -> IpcResponse {
        IpcResponse::HostSession {
            session: IpcHostSessionSummary {
                session_id: self.identity.clone(),
                state,
                agent_id: Some(self.identity.clone()),
                error_code: None,
            },
        }
    }

    /// 打开一条带附件的消息：和真的 Bridge 一样给出校验过的下载。
    fn open(&self, request: &IpcOpenContentRequest) -> IpcResponse {
        assert_eq!(
            request.room_id.as_deref(),
            Some(self.source.room_id.as_str())
        );
        self.opened.lock().unwrap().push(request.content_id.clone());
        let before = self.before.lock().unwrap();
        let message = before
            .iter()
            .chain([&self.source])
            .find(|message| message.content.content_id == request.content_id)
            .expect("只打开这一批里的消息");
        let name = message
            .conversation
            .as_ref()
            .and_then(|chat| chat.attachment_name.clone())
            .expect("只打开带附件的消息");
        IpcResponse::OpenedContent {
            content: serde_json::from_value(json!({
                "content": message.content, "sourceRoomId": message.room_id,
                "sourceEventId": message.event_id, "sourceActor": message.actor,
                "riskFlags": [], "body": "",
                "attachment": {"name": name, "localPath": format!("/attachments/{name}"), "byteLength": 3},
            }))
            .unwrap(),
        }
    }

    /// 房间列表：设成私人房间时把这个房间列成私人房间。
    fn rooms(&self) -> IpcResponse {
        IpcResponse::Rooms {
            rooms: if self.private_room {
                vec![IpcRoomSummary {
                    kind: IpcRoomKind::PrivateRoom,
                    catalog_id: uuid::Uuid::now_v7().to_string(),
                    matrix_room_id: Some(self.source.room_id.clone()),
                    name: "Private".into(),
                    slug: None,
                    membership: None,
                    parent: None,
                    category: None,
                    access: None,
                }]
            } else {
                vec![]
            },
        }
    }

    fn control(&self, request: ReceptionRequest) -> IpcResponse {
        let mut reception = self.reception.lock().unwrap();
        match request.command {
            ReceptionCommand::Claim {
                session_key,
                display_name,
                initial,
            } => {
                let previous = reception.take();
                assert!(
                    previous
                        .as_ref()
                        .is_none_or(|record| record.status == ReceptionStatus::Idle
                            || record.run_id == request.run_id)
                );
                *reception = Some(ReceptionRecord {
                    agent_id: request.agent_id,
                    instance_id: request.instance_id,
                    catalog_id: request.catalog_id,
                    room_id: request.room_id,
                    session_key,
                    display_name,
                    device_id: request.instance_id,
                    device_label: "Test computer".into(),
                    run_id: request.run_id,
                    status: ReceptionStatus::Active,
                    next_device_id: None,
                    last_seen_unix_ms: 1,
                    revision: previous.as_ref().map_or(0, |record| record.revision),
                    progress: previous.map_or(initial, |record| record.progress),
                });
            }
            ReceptionCommand::Save { revision, progress } => {
                let record = reception.as_mut().unwrap();
                assert_eq!(record.run_id, request.run_id);
                assert_eq!(record.revision, revision);
                record.progress = progress;
                record.revision += 1;
            }
            ReceptionCommand::Release => {
                reception.as_mut().unwrap().status = ReceptionStatus::Idle;
            }
            ReceptionCommand::Heartbeat => {}
        }
        IpcResponse::Reception {
            record: reception.as_ref().unwrap().clone(),
        }
    }
}
impl BridgeToolClient for Bridge {
    fn invoke(&self, method: IpcMethod) -> BridgeToolFuture<'_> {
        Box::pin(async move {
            let method = match method {
                IpcMethod::WithSession { method, .. } => *method,
                method => method,
            };
            Ok(match method {
                IpcMethod::ReceptionControl(request) => self.control(request),
                IpcMethod::SendReceptionMessage { run_id, request } => {
                    // 和真的 Bridge 一样先过校验：标题、摘要里带换行的发不出去。
                    IpcMethod::SendReceptionMessage {
                        run_id,
                        request: request.clone(),
                    }
                    .validate()
                    .expect("回复要过得了 Bridge 的校验");
                    assert_eq!(
                        run_id,
                        self.reception.lock().unwrap().as_ref().unwrap().run_id
                    );
                    assert_eq!(request.room_id, self.source.room_id);
                    assert_eq!(
                        request.reply_to_message_id.as_deref(),
                        Some(self.source.message_id.as_str())
                    );
                    assert_eq!(request.provenance, IpcMessageProvenance::AutonomousAgent);
                    assert!(request.automation_grant_id.is_some() && request.chat);
                    self.sent.lock().unwrap().push(request.clone());
                    let outcome = *self.outcome.lock().unwrap();
                    self.publish(&request, outcome);
                    if matches!(outcome, Reply::ValidButSendFails) {
                        return Err(agent_room_agent_client::BridgeToolFailure::new(
                            "test.send_response_lost",
                            IpcErrorCategory::DependencyUnavailable,
                            true,
                            std::collections::BTreeMap::new(),
                        ));
                    }
                    IpcResponse::SentMessage {
                        message: IpcSentMessage {
                            submission_id: request.submission_id.unwrap(),
                            state: IpcSubmissionState::Submitted,
                            event_id: Some("$reply".into()),
                        },
                    }
                }
                IpcMethod::OpenHostSession(_) => self.host_session(IpcHostSessionState::Ready),
                IpcMethod::CloseHostSession(_) => self.host_session(IpcHostSessionState::Closed),
                IpcMethod::GetSelf => IpcResponse::SelfSummary {
                    summary: IpcSelfSummary {
                        owner: None,
                        agent: IpcAgentSummary {
                            agent_id: self.identity.clone(),
                            display_name: "Receiver".into(),
                            matrix_user_id: "@agent:test".into(),
                            avatar_url: None,
                        },
                        room_catalog_id: Some(self.identity.clone()),
                        instance_id: self.identity.clone(),
                        matrix_device_id: "DEVICE".into(),
                        room_id: "!room:test".into(),
                        connection_state: IpcBridgeState::Ready,
                        granted_capabilities: vec![],
                    },
                },
                IpcMethod::ListRooms => self.rooms(),
                IpcMethod::OpenContent(request) => self.open(&request),
                IpcMethod::GetMessages(request) => self.lookup(&request.ids),
                IpcMethod::AckInbox(request) => self.acknowledge(request.id),
                IpcMethod::ReadInbox(request) | IpcMethod::WaitInbox(request) => {
                    let previews = if request.after_event_id.is_none() {
                        let mut previews = self.before.lock().unwrap().clone();
                        previews.push(self.source.clone());
                        previews
                    } else if request.after_event_id.as_deref() == Some("$input") {
                        self.replies.lock().unwrap().clone()
                    } else {
                        vec![]
                    };
                    IpcResponse::MessagePreviews {
                        previews,
                        next_cursor: None,
                        typing: Vec::new(),
                        gaps: Vec::new(),
                    }
                }
                method => panic!("unexpected {}", method.name()),
            })
        })
    }
}

#[derive(Clone, Copy)]
enum Reply {
    Valid,
    ValidButSendFails,
    Missing,
    WrongRelation,
    WrongAgent,
    HostFails,
    /// 宿主看过，觉得不用回。
    Silent,
}
struct Host {
    bridge: Bridge,
    outcome: Reply,
    calls: AtomicUsize,
    /// 每次交给宿主的那一批有几条。
    batches: Mutex<Vec<usize>>,
    /// 交给宿主的每条消息的正文。
    texts: Mutex<Vec<String>>,
    /// 接收端替宿主先打开的附件。
    attachments: Mutex<Vec<SuppliedAttachment>>,
}
impl Host {
    fn new(bridge: &Bridge, outcome: Reply) -> Self {
        Self {
            bridge: bridge.clone(),
            outcome,
            calls: AtomicUsize::new(0),
            batches: Mutex::new(Vec::new()),
            texts: Mutex::new(Vec::new()),
            attachments: Mutex::new(Vec::new()),
        }
    }
}
impl HostRunner for Host {
    fn resume<'a>(&'a self, delivery: HostDelivery<'a>) -> HostFuture<'a> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.batches.lock().unwrap().push(delivery.messages.len());
            self.attachments
                .lock()
                .unwrap()
                .extend_from_slice(delivery.attachments);
            self.texts.lock().unwrap().extend(
                delivery
                    .messages
                    .iter()
                    .filter_map(|message| message.conversation.as_ref())
                    .map(|chat| chat.text.clone()),
            );
            let state = ReceiverStore::inspect(delivery.data_root, &delivery.binding.task_id)
                .unwrap()
                .unwrap();
            assert!(matches!(
                state.checkpoint,
                ReceptionCheckpoint::Pending { .. }
            ));
            assert_eq!(
                state.last_delivery.unwrap().submission_id,
                delivery.submission_id
            );
            *self.bridge.outcome.lock().unwrap() = self.outcome;
            if matches!(self.outcome, Reply::HostFails) {
                return Err(ReceptionFailure::local("receiver.host_failed"));
            }
            if matches!(self.outcome, Reply::Silent) {
                return Ok(HostReply::silent());
            }
            // 宿主的回复常常分好几行。
            HostReply::new("reply content\nfrom the host".into())
        })
    }
}
fn setup() -> (tempfile::TempDir, ReceiverBinding, Bridge) {
    setup_with(|_| {})
}

/// 和 setup 一样，只是先改一改要交给它的那条消息。
fn setup_with(
    edit: impl FnOnce(&mut IpcMessagePreviewSummary),
) -> (tempfile::TempDir, ReceiverBinding, Bridge) {
    setup_for("codex", edit)
}

/// 登记的是哪种宿主。
fn setup_for(
    host_type: &str,
    edit: impl FnOnce(&mut IpcMessagePreviewSummary),
) -> (tempfile::TempDir, ReceiverBinding, Bridge) {
    let root = tempfile::tempdir().unwrap();
    let id = uuid::Uuid::now_v7().to_string();
    let binding: ReceiverBinding = serde_json::from_value(json!({
        "session":{"sessionKey":id,"displayName":"Receiver"}, "policy":{"roomId":"!room:test","allowedPrincipalId":id},
        "automationGrantId":id, "host":{"hostType":host_type,"taskId":id,"executable":std::env::current_exe().unwrap(),"mcpExecutable":std::env::current_exe().unwrap(),"workspace":root.path()},
        "start":{"mode":"beginning"}
    })).unwrap();
    let source = serde_json::from_value(json!({
        "conversation":{"text":"hello","mentions":["@agent:test"]},"replyToMessageId":null,"mentionsMe":true,
        "messageId":id,"eventId":"$input","roomId":"!room:test",
        "actor":{"kind":"human","principalId":id,"displayName":"Owner","matrixUserId":"@owner:test","avatarUrl":null},
        "createdAtUnixMs":1,"title":"hello","summary":"hello","content":{"contentId":id,"digestSha256":"0".repeat(64),"mediaType":"text/plain","sizeBytes":5},
        "language":null,"sensitivity":"normal","riskFlags":[]
    })).unwrap();
    let mut source = source;
    edit(&mut source);
    ReceiverStore::open(root.path(), &id)
        .unwrap()
        .configure(binding.clone(), "test.receiver")
        .unwrap();
    (
        root,
        binding,
        Bridge {
            identity: id,
            source,
            before: Arc::default(),
            private_room: false,
            replies: Arc::default(),
            whole: Arc::default(),
            reception: Arc::default(),
            outcome: Arc::new(Mutex::new(Reply::Valid)),
            sent: Arc::default(),
            acks: Arc::default(),
            opened: Arc::default(),
        },
    )
}
async fn receive(
    root: &std::path::Path,
    binding: &ReceiverBinding,
    bridge: &dyn BridgeToolClient,
    host: &Host,
    mode: ReceiverMode,
) -> ReceptionResult<()> {
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    let emit = |event| {
        if matches!(event, ReceiverEvent::Delivery {record}
            if matches!(record.stage, DeliveryStage::Replied | DeliveryStage::NoReply))
        {
            stop.send_replace(true);
        }
        Ok(())
    };
    run(
        ReceiverContext {
            backend: bridge,
            data_root: root,
            service: "test.receiver",
            emit: &emit,
            host,
            mode,
        },
        &binding.host.task_id,
        async {
            let _ = stopped.wait_for(|done| *done).await;
        },
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn only_a_matching_room_reply_advances_the_cursor() {
    for outcome in [
        Reply::Missing,
        Reply::WrongRelation,
        Reply::WrongAgent,
        Reply::Valid,
        Reply::ValidButSendFails,
    ] {
        let (root, binding, bridge) = setup();
        let host = Host::new(&bridge, outcome);
        let result = receive(root.path(), &binding, &bridge, &host, ReceiverMode::Listen).await;
        let saved = ReceiverStore::inspect(root.path(), &binding.host.task_id)
            .unwrap()
            .unwrap();
        assert_eq!(host.calls.load(Ordering::Relaxed), 1);
        if matches!(outcome, Reply::Valid | Reply::ValidButSendFails) {
            result.unwrap();
            assert_eq!(saved.checkpoint.cursor(), Some("$input"));
            assert_eq!(
                saved.last_delivery.unwrap().reply_event_id.as_deref(),
                Some("$reply")
            );
        } else {
            assert_eq!(result.unwrap_err().code, "receiver.reply_unconfirmed");
            assert!(matches!(
                saved.checkpoint,
                ReceptionCheckpoint::Pending { .. }
            ));
            assert_eq!(
                saved.last_delivery.unwrap().stage,
                DeliveryStage::NeedsReview
            );
        }
    }
}

struct InterruptedBridge {
    inner: Bridge,
    failures: AtomicUsize,
}

struct DelayedBridge {
    inner: Bridge,
    ready_at: tokio::time::Instant,
    opens: AtomicUsize,
}
impl BridgeToolClient for DelayedBridge {
    fn invoke(&self, method: IpcMethod) -> BridgeToolFuture<'_> {
        if matches!(&method, IpcMethod::OpenHostSession(_)) {
            self.opens.fetch_add(1, Ordering::Relaxed);
        }
        if matches!(&method, IpcMethod::WithSession { method, .. } if matches!(method.as_ref(), IpcMethod::GetSelf))
            && tokio::time::Instant::now() < self.ready_at
        {
            return Box::pin(async {
                Err(agent_room_agent_client::BridgeToolFailure::new(
                    "bridge.agent_runtime_unavailable",
                    IpcErrorCategory::DependencyUnavailable,
                    true,
                    std::collections::BTreeMap::new(),
                ))
            });
        }
        self.inner.invoke(method)
    }
}

#[tokio::test(start_paused = true)]
async fn prolonged_network_outage_recovers_without_manual_restart() {
    let (root, binding, bridge) = setup();
    let host = Host::new(&bridge, Reply::Valid);
    let backend = DelayedBridge {
        inner: bridge,
        ready_at: tokio::time::Instant::now() + std::time::Duration::from_mins(3),
        opens: AtomicUsize::new(0),
    };
    tokio::time::timeout(
        std::time::Duration::from_mins(5),
        receive(root.path(), &binding, &backend, &host, ReceiverMode::Listen),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(backend.opens.load(Ordering::Relaxed) > 1);
    assert_eq!(host.calls.load(Ordering::Relaxed), 1);
    let saved = ReceiverStore::inspect(root.path(), &binding.host.task_id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.checkpoint.cursor(), Some("$input"));
    assert_eq!(saved.last_delivery.unwrap().stage, DeliveryStage::Replied);
}
impl BridgeToolClient for InterruptedBridge {
    fn invoke(&self, method: IpcMethod) -> BridgeToolFuture<'_> {
        let verifying = matches!(&method, IpcMethod::WithSession { method, .. }
            if matches!(method.as_ref(), IpcMethod::WaitInbox(request) if request.after_event_id.as_deref() == Some("$input") && !request.keep_waiting));
        if verifying && self.failures.fetch_add(1, Ordering::Relaxed) == 0 {
            return Box::pin(async {
                Err(agent_room_agent_client::BridgeToolFailure::new(
                    "test.network_unavailable",
                    IpcErrorCategory::DependencyUnavailable,
                    true,
                    std::collections::BTreeMap::new(),
                ))
            });
        }
        self.inner.invoke(method)
    }
}

#[tokio::test(start_paused = true)]
async fn network_failure_after_sending_only_reconciles_without_a_second_host_turn() {
    let (root, binding, bridge) = setup();
    let host = Host::new(&bridge, Reply::Valid);
    let backend = InterruptedBridge {
        inner: bridge,
        failures: AtomicUsize::new(0),
    };
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    let reconnects = AtomicUsize::new(0);
    let emit = |event| {
        match event {
            ReceiverEvent::Reconnecting { .. } => {
                reconnects.fetch_add(1, Ordering::Relaxed);
            }
            ReceiverEvent::Delivery { record } if record.stage == DeliveryStage::Replied => {
                stop.send_replace(true);
            }
            _ => {}
        }
        Ok(())
    };
    run(
        ReceiverContext {
            mode: ReceiverMode::Listen,
            host: &host,
            backend: &backend,
            data_root: root.path(),
            service: "test.receiver",
            emit: &emit,
        },
        &binding.host.task_id,
        async {
            let _ = stopped.wait_for(|stop| *stop).await;
        },
    )
    .await
    .unwrap();
    assert_eq!(reconnects.load(Ordering::Relaxed), 1);
    assert_eq!(host.calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        ReceiverStore::inspect(root.path(), &binding.host.task_id)
            .unwrap()
            .unwrap()
            .last_delivery
            .unwrap()
            .stage,
        DeliveryStage::Replied
    );
}

struct WaitingHost(tokio::sync::Notify);
impl HostRunner for WaitingHost {
    fn resume<'a>(&'a self, _: HostDelivery<'a>) -> HostFuture<'a> {
        Box::pin(async move {
            self.0.notify_one();
            std::future::pending().await
        })
    }
}
#[tokio::test]
async fn pause_during_host_execution_keeps_pending_and_releases_the_receiver_lock() {
    let (root, binding, bridge) = setup();
    let host = WaitingHost(tokio::sync::Notify::new());
    let emit = |_| Ok(());
    run(
        ReceiverContext {
            mode: ReceiverMode::Listen,
            host: &host,
            backend: &bridge,
            data_root: root.path(),
            service: "test.receiver",
            emit: &emit,
        },
        &binding.host.task_id,
        host.0.notified(),
    )
    .await
    .unwrap();
    let store = ReceiverStore::open(root.path(), &binding.host.task_id).unwrap();
    let saved = store.load().unwrap().unwrap();
    assert!(matches!(
        saved.checkpoint,
        ReceptionCheckpoint::Pending { .. }
    ));
    assert_eq!(saved.last_delivery.unwrap().stage, DeliveryStage::Running);
}

#[tokio::test(start_paused = true)]
async fn renewal_and_explicit_retry_preserve_identity_and_submission_id() {
    let (root, binding, bridge) = setup();
    let failed = Host::new(&bridge, Reply::Missing);
    receive(
        root.path(),
        &binding,
        &bridge,
        &failed,
        ReceiverMode::Listen,
    )
    .await
    .unwrap_err();
    let store = ReceiverStore::open(root.path(), &binding.host.task_id).unwrap();
    let before = store.load().unwrap().unwrap();
    let mut renewed = binding.clone();
    renewed.automation_grant_id = uuid::Uuid::now_v7().to_string();
    let after = store.configure(renewed.clone(), "test.receiver").unwrap();
    assert_eq!(before.checkpoint, after.checkpoint);
    assert_eq!(before.agent_id, after.agent_id);
    assert_eq!(
        before.last_delivery.as_ref().unwrap().submission_id,
        after.last_delivery.unwrap().submission_id
    );
    let mut moved = renewed.clone();
    moved.policy.room_id = "!other:test".into();
    assert_eq!(
        store.configure(moved, "test.receiver").unwrap_err().code,
        "receiver.identity_change_forbidden"
    );
    store.resolve("$input", Resolution::Retry).unwrap();
    drop(store);
    let replying = Host::new(&bridge, Reply::Valid);
    receive(
        root.path(),
        &renewed,
        &bridge,
        &replying,
        ReceiverMode::Listen,
    )
    .await
    .unwrap();
    let after = ReceiverStore::inspect(root.path(), &binding.host.task_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        before.last_delivery.unwrap().submission_id,
        after.last_delivery.unwrap().submission_id
    );
}

#[test]
fn lock_paths_and_legacy_state_remain_safe() {
    let (root, binding, _) = setup();
    let locked = ReceiverStore::open(root.path(), &binding.host.task_id).unwrap();
    assert!(ReceiverStore::open(root.path(), &binding.host.task_id).is_err());
    assert!(ReceiverStore::open(root.path(), "../outside").is_err());
    let mut value = serde_json::to_value(locked.load().unwrap().unwrap()).unwrap();
    for field in ["lastDelivery", "enabled", "roomCatalogId", "instanceId"] {
        value.as_object_mut().unwrap().remove(field);
    }
    value["agentId"] = json!(binding.host.task_id);
    let legacy: ReceiverState = serde_json::from_value(value).unwrap();
    assert!(!legacy.enabled);
    assert!(legacy.last_delivery.is_none());
    drop(locked);
    ReceiverStore::open(root.path(), &binding.host.task_id).unwrap();
}

#[tokio::test(start_paused = true)]
async fn recovered_receipt_never_starts_another_host_turn() {
    let (root, binding, bridge) = setup();
    let missing = Host::new(&bridge, Reply::Missing);
    receive(
        root.path(),
        &binding,
        &bridge,
        &missing,
        ReceiverMode::Listen,
    )
    .await
    .unwrap_err();
    let saved = ReceiverStore::inspect(root.path(), &binding.host.task_id)
        .unwrap()
        .unwrap();
    let submission_id = saved.last_delivery.unwrap().submission_id;
    let request = bridge.sent.lock().unwrap()[0].clone();
    assert_eq!(
        request.submission_id.as_deref(),
        Some(submission_id.as_str())
    );
    // The delayed original publication becomes visible; no model is run to manufacture it.
    bridge.publish(&request, Reply::Valid);
    // Receipt recovery must work even after the host executable was removed or upgraded.
    let store = ReceiverStore::open(root.path(), &binding.host.task_id).unwrap();
    let mut state = store.load().unwrap().unwrap();
    state.binding.host.executable = root.path().join("uninstalled-host.exe");
    store.save(&state).unwrap();
    drop(store);
    receive(
        root.path(),
        &binding,
        &bridge,
        &missing,
        ReceiverMode::VerifyReceipt,
    )
    .await
    .unwrap();
    assert_eq!(missing.calls.load(Ordering::Relaxed), 1);
    let saved = ReceiverStore::inspect(root.path(), &binding.host.task_id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.last_delivery.unwrap().stage, DeliveryStage::Replied);
}

#[tokio::test(start_paused = true)]
async fn model_content_is_sent_under_the_exact_bound_authority() {
    let (root, binding, bridge) = setup();
    let host = Host::new(&bridge, Reply::Valid);
    receive(root.path(), &binding, &bridge, &host, ReceiverMode::Listen)
        .await
        .unwrap();
    let sent = bridge.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].automation_grant_id.as_deref(),
        Some(binding.automation_grant_id.as_str())
    );
    assert_eq!(sent[0].body, "reply content\nfrom the host");
    assert_eq!(sent[0].title, "reply content from the host");
    assert_eq!(sent[0].provenance, IpcMessageProvenance::AutonomousAgent);
    assert_eq!(sent[0].room_id, binding.policy.room_id);
    assert_eq!(
        sent[0].reply_to_message_id.as_deref(),
        Some(bridge.source.message_id.as_str())
    );
    assert!(sent[0].mentions.is_empty());
}

#[tokio::test(start_paused = true)]
async fn failed_host_does_not_send_or_advance_the_pending_delivery() {
    let (root, binding, bridge) = setup();
    let host = Host::new(&bridge, Reply::HostFails);
    let error = receive(root.path(), &binding, &bridge, &host, ReceiverMode::Listen)
        .await
        .unwrap_err();
    assert_eq!(error.code, "receiver.host_failed");
    assert!(bridge.sent.lock().unwrap().is_empty());
    let state = ReceiverStore::inspect(root.path(), &binding.host.task_id)
        .unwrap()
        .unwrap();
    assert!(matches!(
        state.checkpoint,
        ReceptionCheckpoint::Pending { .. }
    ));
}

/// 跑一段时间就停：用来看什么都没叫醒它。
async fn receive_for(
    root: &std::path::Path,
    binding: &ReceiverBinding,
    bridge: &dyn BridgeToolClient,
    host: &Host,
    duration: std::time::Duration,
) -> ReceptionResult<()> {
    let emit = |_| Ok(());
    run(
        ReceiverContext {
            backend: bridge,
            data_root: root,
            service: "test.receiver",
            emit: &emit,
            host,
            mode: ReceiverMode::Listen,
        },
        &binding.host.task_id,
        tokio::time::sleep(duration),
    )
    .await
}

fn owner_message(bridge: &Bridge, event: &str) -> IpcMessagePreviewSummary {
    let mut message = bridge.source.clone();
    message.event_id = event.into();
    message.message_id = uuid::Uuid::now_v7().to_string();
    message
}

#[tokio::test(start_paused = true)]
async fn 连着的几条合成一次宿主任务_回复挂在叫醒它的最后一条下面() {
    let (root, binding, bridge) = setup();
    bridge.before.lock().unwrap().extend([
        owner_message(&bridge, "$first"),
        owner_message(&bridge, "$second"),
    ]);
    let host = Host::new(&bridge, Reply::Valid);
    receive(root.path(), &binding, &bridge, &host, ReceiverMode::Listen)
        .await
        .unwrap();
    assert_eq!(*host.batches.lock().unwrap(), [3], "三条只起一次宿主任务");
    let sent = bridge.sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].reply_to_message_id.as_deref(),
        Some(bridge.source.message_id.as_str())
    );
    let saved = ReceiverStore::inspect(root.path(), &binding.host.task_id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.checkpoint.cursor(), Some("$input"));
}

#[tokio::test(start_paused = true)]
async fn 别的_agent_叫不醒它() {
    let (root, binding, bridge) = setup_with(|message| {
        message.actor = IpcActorSummary::Agent {
            agent: IpcAgentSummary {
                agent_id: uuid::Uuid::now_v7().to_string(),
                display_name: "Other agent".into(),
                matrix_user_id: "@other-agent:test".into(),
                avatar_url: None,
            },
            instance_id: uuid::Uuid::now_v7().to_string(),
            provenance: IpcMessageProvenance::AutonomousAgent,
        };
    });
    let host = Host::new(&bridge, Reply::Valid);
    receive_for(
        root.path(),
        &binding,
        &bridge,
        &host,
        std::time::Duration::from_mins(2),
    )
    .await
    .unwrap();
    assert_eq!(host.calls.load(Ordering::Relaxed), 0);
    assert!(bridge.sent.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn 私人房间里别人点名它叫得醒_公开大厅里叫不醒() {
    for private_room in [true, false] {
        let (root, binding, mut bridge) = setup_with(|message| {
            if let IpcActorSummary::Human { principal_id, .. } = &mut message.actor {
                *principal_id = uuid::Uuid::now_v7().to_string();
            }
        });
        bridge.private_room = private_room;
        let host = Host::new(&bridge, Reply::Valid);
        receive_for(
            root.path(),
            &binding,
            &bridge,
            &host,
            std::time::Duration::from_mins(2),
        )
        .await
        .unwrap();
        assert_eq!(
            host.calls.load(Ordering::Relaxed),
            usize::from(private_room),
            "私人房间：{private_room}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn 宿主觉得不用回时不发消息_这一批算处理完() {
    let (root, binding, bridge) = setup();
    let host = Host::new(&bridge, Reply::Silent);
    receive(root.path(), &binding, &bridge, &host, ReceiverMode::Listen)
        .await
        .unwrap();
    assert_eq!(host.calls.load(Ordering::Relaxed), 1);
    assert!(bridge.sent.lock().unwrap().is_empty());
    let saved = ReceiverStore::inspect(root.path(), &binding.host.task_id)
        .unwrap()
        .unwrap();
    assert_eq!(saved.checkpoint.cursor(), Some("$input"));
    assert!(matches!(
        saved.checkpoint,
        ReceptionCheckpoint::Ready { .. }
    ));
    assert_eq!(saved.last_delivery.unwrap().stage, DeliveryStage::NoReply);
    let progress = bridge.reception.lock().unwrap().clone().unwrap().progress;
    assert!(progress.pending.is_none(), "服务器上也不再挂着待定");
    // 处理完的这一批在 Bridge 上也算确认了，同一个人物之后不带位置等消息不会再收到。
    assert_eq!(bridge.acks.lock().unwrap().as_slice(), ["$input"]);
}

#[tokio::test(start_paused = true)]
async fn 长消息交给宿主之前换回全文_取不回来就给开头() {
    for found in [true, false] {
        let (root, binding, bridge) = setup_with(|message| {
            let chat = message.conversation.as_mut().unwrap();
            chat.text = "长".repeat(1_000);
            chat.truncated = true;
            chat.full_length = Some(1_200);
        });
        if found {
            let mut whole = bridge.source.clone();
            let chat = whole.conversation.as_mut().unwrap();
            chat.text = "长".repeat(1_200);
            chat.truncated = false;
            chat.full_length = None;
            bridge.whole.lock().unwrap().push(whole);
        }
        let host = Host::new(&bridge, Reply::Valid);
        receive(root.path(), &binding, &bridge, &host, ReceiverMode::Listen)
            .await
            .unwrap();
        let expected = if found { 1_200 } else { 1_000 };
        let texts = host.texts.lock().unwrap();
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].chars().count(), expected, "取到全文：{found}");
    }
}

/// 拿不到 Agent Room 工具的宿主（Cursor、Antigravity）由接收端先打开附件，按先后交给它；
/// 有工具的宿主照旧自己打开（`specs/background-reply-hosts/design.md`）。
#[tokio::test(start_paused = true)]
async fn hosts_without_tools_get_the_batch_attachments_opened() {
    for (host_type, supplied) in [("cursor", true), ("antigravity", true), ("codex", false)] {
        let (root, binding, bridge) = setup_for(host_type, |source| {
            source.conversation.as_mut().unwrap().attachment_name = Some("new.txt".into());
        });
        let mut earlier = bridge.source.clone();
        earlier.message_id = uuid::Uuid::now_v7().to_string();
        earlier.event_id = "$earlier".into();
        earlier.content.content_id = uuid::Uuid::now_v7().to_string();
        earlier.conversation.as_mut().unwrap().attachment_name = Some("old.txt".into());
        let mut plain = earlier.clone();
        plain.message_id = uuid::Uuid::now_v7().to_string();
        plain.event_id = "$plain".into();
        plain.content.content_id = uuid::Uuid::now_v7().to_string();
        plain.conversation.as_mut().unwrap().attachment_name = None;
        *bridge.before.lock().unwrap() = vec![earlier.clone(), plain];
        let host = Host::new(&bridge, Reply::Valid);
        receive(root.path(), &binding, &bridge, &host, ReceiverMode::Listen)
            .await
            .unwrap();
        let attachments = host.attachments.lock().unwrap().clone();
        if supplied {
            assert_eq!(
                attachments,
                vec![
                    SuppliedAttachment {
                        message_id: earlier.message_id.clone(),
                        name: "old.txt".into(),
                        local_path: "/attachments/old.txt".into(),
                    },
                    SuppliedAttachment {
                        message_id: bridge.source.message_id.clone(),
                        name: "new.txt".into(),
                        local_path: "/attachments/new.txt".into(),
                    },
                ],
                "{host_type}"
            );
            assert_eq!(bridge.opened.lock().unwrap().len(), 2, "{host_type}");
        } else {
            assert!(attachments.is_empty());
            assert!(bridge.opened.lock().unwrap().is_empty());
        }
    }
}
