use std::{collections::BTreeMap, sync::Arc, time::Duration};

use agent_room_application::ports::{
    MatrixPusher, PushEventFacts, PushMatrixGateway, PushMatrixUnavailable, SecretValue,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, Uri, header::AUTHORIZATION},
    response::{IntoResponse, Response},
};
use serde_json::{Map, Value, json};
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};

use super::MAX_EVENT_RESPONSE_BYTES;
use crate::{MatrixApplicationServiceConfiguration, MatrixApplicationServiceProvisioner};

const AS_TOKEN: &str = "as-token-for-tests";
const SERVER: &str = "matrix.agent-room.localhost";
const HUMAN: &str = "@user-0123456789abcdef0123456789abcdef:matrix.agent-room.localhost";
const AGENT: &str = "@_agent_01945c1e7b5a7c7f8a282de53f56a9a3:matrix.agent-room.localhost";
const ROOM: &str = "!room0123:matrix.agent-room.localhost";
const EVENT: &str = "$event0123456789abcdef_-";
const APP_ID: &str = "dev.agent-room.ios.sandbox";
const PUSHKEY: &str = "pushkey-0123456789abcdef";
const GATEWAY_URL: &str = "http://10.231.218.2:8090/_matrix/push/v1/notify";

/// 假的 Synapse 收到的一个请求。
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    method: String,
    path: String,
    /// 冒充谁（`?user_id=`）。
    user_id: Option<String>,
    /// 带的是不是应用服务的令牌。
    as_token: bool,
    body: Option<Value>,
}

#[derive(Clone)]
enum Reply {
    Json(StatusCode, Value),
    Text(StatusCode, &'static str),
}

impl Reply {
    fn ok(value: Value) -> Self {
        Self::Json(StatusCode::OK, value)
    }

    fn error(status: StatusCode, errcode: &str) -> Self {
        Self::Json(status, json!({ "errcode": errcode, "error": "test" }))
    }
}

/// 假的 Synapse：每个请求都照 `reply` 回，记下收到了什么。
struct Synapse {
    reply: Reply,
    seen: Vec<Seen>,
}

type Shared = Arc<Mutex<Synapse>>;

struct FakeSynapse {
    url: String,
    state: Shared,
    task: JoinHandle<()>,
}

impl FakeSynapse {
    async fn start(reply: Reply) -> Self {
        let state = Arc::new(Mutex::new(Synapse {
            reply,
            seen: Vec::new(),
        }));
        let app = Router::new().fallback(handle).with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("测试端口可用");
        let address = listener.local_addr().expect("测试地址有效");
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.expect("测试服务可运行");
        });
        Self {
            url: format!("http://{address}"),
            state,
            task,
        }
    }

    async fn answer_with(&self, reply: Reply) {
        self.state.lock().await.reply = reply;
    }

    async fn seen(&self) -> Vec<Seen> {
        self.state.lock().await.seen.clone()
    }

    fn gateway(&self) -> MatrixApplicationServiceProvisioner {
        provisioner(&self.url)
    }
}

impl Drop for FakeSynapse {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handle(
    State(state): State<Shared>,
    method: Method,
    uri: Uri,
    Query(query): Query<BTreeMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut synapse = state.lock().await;
    synapse.seen.push(Seen {
        method: method.to_string(),
        path: uri.path().to_owned(),
        user_id: query.get("user_id").cloned(),
        as_token: headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            == Some(format!("Bearer {AS_TOKEN}").as_str()),
        body: (!body.is_empty()).then(|| serde_json::from_slice(&body).expect("请求体是 JSON")),
    });
    match &synapse.reply {
        Reply::Json(status, value) => (*status, Json(value.clone())).into_response(),
        Reply::Text(status, text) => (*status, *text).into_response(),
    }
}

fn provisioner(url: &str) -> MatrixApplicationServiceProvisioner {
    MatrixApplicationServiceProvisioner::new(
        MatrixApplicationServiceConfiguration::new(
            url,
            SERVER.to_owned(),
            SecretValue::new(AS_TOKEN.to_owned()).expect("令牌有效"),
            Duration::from_secs(5),
        )
        .expect("配置有效"),
    )
    .expect("客户端有效")
}

fn get(path: &str, user: &str) -> Seen {
    Seen {
        method: "GET".to_owned(),
        path: path.to_owned(),
        user_id: Some(user.to_owned()),
        as_token: true,
        body: None,
    }
}

fn send(method: &str, path: &str, user: &str, body: Value) -> Seen {
    Seen {
        method: method.to_owned(),
        path: path.to_owned(),
        user_id: Some(user.to_owned()),
        as_token: true,
        body: Some(body),
    }
}

fn pusher(user_id: &str) -> MatrixPusher<'_> {
    MatrixPusher {
        user_id,
        app_id: APP_ID,
        pushkey: PUSHKEY,
        gateway_url: GATEWAY_URL,
        lang: "zh-CN",
        device_display_name: "我的 iPhone",
    }
}

fn event(sender: &str, body: &str) -> Value {
    json!({
        "event_id": EVENT,
        "room_id": ROOM,
        "type": "io.github.rainyflash.agentroom.message.preview.v2",
        "sender": sender,
        "origin_server_ts": 1_790_000_000_000_i64,
        "content": { "body": body },
        "unsigned": { "age": 12 },
    })
}

#[tokio::test]
async fn 读事件_冒充发送方_回谁发的和服务器时间() {
    for sender in [HUMAN, AGENT] {
        let synapse = FakeSynapse::start(Reply::ok(event(sender, "你好"))).await;

        let facts = synapse.gateway().event_facts(sender, ROOM, EVENT).await;

        assert_eq!(
            facts,
            Ok(Some(PushEventFacts {
                sender: sender.to_owned(),
                origin_server_ts: 1_790_000_000_000,
            }))
        );
        assert_eq!(
            synapse.seen().await,
            [get(
                &format!("/_matrix/client/v3/rooms/{ROOM}/event/{EVENT}"),
                sender
            )]
        );
    }
}

#[tokio::test]
async fn 一条事件比普通回答大也读得下_再大就不读() {
    let synapse = FakeSynapse::start(Reply::ok(event(HUMAN, &"长".repeat(20_000)))).await;
    let gateway = synapse.gateway();
    assert!(
        matches!(gateway.event_facts(HUMAN, ROOM, EVENT).await, Ok(Some(_))),
        "60 KB 的事件读得下"
    );

    synapse
        .answer_with(Reply::ok(event(
            HUMAN,
            &"x".repeat(MAX_EVENT_RESPONSE_BYTES),
        )))
        .await;
    assert_eq!(
        gateway.event_facts(HUMAN, ROOM, EVENT).await,
        Err(PushMatrixUnavailable)
    );
}

#[tokio::test]
async fn 不在房间或者没有这条事件_当读不到() {
    for reply in [
        Reply::error(StatusCode::NOT_FOUND, "M_NOT_FOUND"),
        Reply::error(StatusCode::FORBIDDEN, "M_FORBIDDEN"),
    ] {
        let synapse = FakeSynapse::start(reply).await;
        let gateway = synapse.gateway();

        assert_eq!(gateway.event_facts(HUMAN, ROOM, EVENT).await, Ok(None));
        assert_eq!(gateway.joined_members(HUMAN, ROOM).await, Ok(Vec::new()));
        assert_eq!(synapse.seen().await.len(), 2);
    }
}

#[tokio::test]
async fn 读房间里此刻的人_只要_id() {
    let synapse = FakeSynapse::start(Reply::ok(json!({ "joined": {
        HUMAN: { "display_name": "人", "avatar_url": null },
        AGENT: { "display_name": "Agent", "avatar_url": "mxc://matrix.agent-room.localhost/a" },
    }})))
    .await;

    let members = synapse.gateway().joined_members(HUMAN, ROOM).await;

    assert_eq!(members, Ok(vec![AGENT.to_owned(), HUMAN.to_owned()]));
    assert_eq!(
        synapse.seen().await,
        [get(
            &format!("/_matrix/client/v3/rooms/{ROOM}/joined_members"),
            HUMAN
        )]
    );
}

#[tokio::test]
async fn 冒充的人不在房间里_当不许读() {
    // Synapse 对应用服务冒充的请求不查这个人在不在房间，由适配器补上。
    let synapse = FakeSynapse::start(Reply::ok(json!({ "joined": { AGENT: {} } }))).await;

    assert_eq!(
        synapse.gateway().joined_members(HUMAN, ROOM).await,
        Ok(Vec::new())
    );
}

#[tokio::test]
async fn 大房间的成员也读得下() {
    let mut joined = Map::new();
    joined.insert(HUMAN.to_owned(), json!({ "display_name": null }));
    for index in 0..5_000 {
        joined.insert(
            format!("@user-{index:032}:{SERVER}"),
            json!({ "display_name": format!("第 {index} 个人"), "avatar_url": null }),
        );
    }
    let synapse = FakeSynapse::start(Reply::ok(json!({ "joined": joined }))).await;

    let members = synapse
        .gateway()
        .joined_members(HUMAN, ROOM)
        .await
        .expect("几百 KB 的成员表读得下");

    assert_eq!(members.len(), 5_001);
}

#[tokio::test]
async fn 读个人工作区_没写过就是没有() {
    let document = json!({
        "schema": 1,
        "entries": [{ "kind": "dnd", "id": "dnd", "value": null, "clock": 1, "writerId": "web" }],
    });
    let synapse = FakeSynapse::start(Reply::ok(document.clone())).await;
    let gateway = synapse.gateway();

    assert_eq!(gateway.personal_workspace(HUMAN).await, Ok(Some(document)));
    synapse
        .answer_with(Reply::error(StatusCode::NOT_FOUND, "M_NOT_FOUND"))
        .await;
    assert_eq!(gateway.personal_workspace(HUMAN).await, Ok(None));

    let path = format!(
        "/_matrix/client/v3/user/{HUMAN}/account_data/io.github.rainyflash.agentroom.personal-workspace.v1"
    );
    assert_eq!(synapse.seen().await, [get(&path, HUMAN), get(&path, HUMAN)]);
}

#[tokio::test]
async fn 替本人登记_pusher_不设_format() {
    let synapse = FakeSynapse::start(Reply::ok(json!({}))).await;

    assert_eq!(synapse.gateway().set_pusher(pusher(HUMAN)).await, Ok(()));

    assert_eq!(
        synapse.seen().await,
        [send(
            "POST",
            "/_matrix/client/v3/pushers/set",
            HUMAN,
            json!({
                "kind": "http",
                "app_id": APP_ID,
                "pushkey": PUSHKEY,
                "app_display_name": "Agent Room",
                "device_display_name": "我的 iPhone",
                "profile_tag": "agent-room",
                "lang": "zh-CN",
                "data": { "url": GATEWAY_URL },
                "append": false,
            })
        )]
    );
}

#[tokio::test]
async fn 删_pusher_已经没有了也算删好() {
    let synapse = FakeSynapse::start(Reply::ok(json!({}))).await;
    let gateway = synapse.gateway();

    assert_eq!(gateway.remove_pusher(HUMAN, APP_ID, PUSHKEY).await, Ok(()));
    synapse
        .answer_with(Reply::error(StatusCode::NOT_FOUND, "M_NOT_FOUND"))
        .await;
    assert_eq!(gateway.remove_pusher(HUMAN, APP_ID, PUSHKEY).await, Ok(()));

    let expected = send(
        "POST",
        "/_matrix/client/v3/pushers/set",
        HUMAN,
        json!({ "kind": null, "app_id": APP_ID, "pushkey": PUSHKEY }),
    );
    assert_eq!(synapse.seen().await, [expected.clone(), expected]);
}

#[tokio::test]
async fn 提到我的推送规则_每次整条写同一个_id() {
    let synapse = FakeSynapse::start(Reply::ok(json!({}))).await;
    let gateway = synapse.gateway();

    assert_eq!(gateway.ensure_mention_rule(HUMAN).await, Ok(()));
    assert_eq!(gateway.ensure_mention_rule(HUMAN).await, Ok(()));

    let expected = send(
        "PUT",
        "/_matrix/client/v3/pushrules/global/override/io.github.rainyflash.agentroom.mention",
        HUMAN,
        json!({
            "actions": ["notify"],
            "conditions": [
                {
                    "kind": "event_match",
                    "key": "type",
                    "pattern": "io.github.rainyflash.agentroom.message.preview.*",
                },
                {
                    "kind": "event_property_contains",
                    "key": "content.preview.conversation.mentions",
                    "value": HUMAN,
                },
            ],
        }),
    );
    assert_eq!(synapse.seen().await, [expected.clone(), expected]);
}

#[tokio::test]
async fn 只冒充本服务器上的人() {
    let synapse = FakeSynapse::start(Reply::ok(json!({}))).await;
    let gateway = synapse.gateway();

    for other in [
        "@user-0123456789abcdef0123456789abcdef:remote.example",
        "@:matrix.agent-room.localhost",
        "not-a-user",
    ] {
        assert_eq!(gateway.event_facts(other, ROOM, EVENT).await, Ok(None));
        assert_eq!(gateway.joined_members(other, ROOM).await, Ok(Vec::new()));
        assert_eq!(gateway.personal_workspace(other).await, Ok(None));
        assert_eq!(
            gateway.set_pusher(pusher(other)).await,
            Err(PushMatrixUnavailable)
        );
        assert_eq!(gateway.remove_pusher(other, APP_ID, PUSHKEY).await, Ok(()));
        assert_eq!(
            gateway.ensure_mention_rule(other).await,
            Err(PushMatrixUnavailable)
        );
    }
    assert!(synapse.seen().await.is_empty(), "一个请求也不发");
}

#[tokio::test]
async fn 房间或事件_id_不像样_当读不到() {
    let synapse = FakeSynapse::start(Reply::ok(json!({}))).await;
    let gateway = synapse.gateway();

    assert_eq!(gateway.event_facts(HUMAN, "room", EVENT).await, Ok(None));
    assert_eq!(gateway.event_facts(HUMAN, ROOM, "event").await, Ok(None));
    assert_eq!(gateway.joined_members(HUMAN, "room").await, Ok(Vec::new()));
    assert!(synapse.seen().await.is_empty(), "一个请求也不发");
}

#[tokio::test]
async fn 聊天服务器用不了时_每一样都报出来() {
    for reply in [
        Reply::error(StatusCode::INTERNAL_SERVER_ERROR, "M_UNKNOWN"),
        Reply::error(StatusCode::TOO_MANY_REQUESTS, "M_LIMIT_EXCEEDED"),
        Reply::error(StatusCode::UNAUTHORIZED, "M_UNKNOWN_TOKEN"),
        Reply::error(StatusCode::BAD_REQUEST, "M_MISSING_PARAM"),
        // 服务器不认这个接口。
        Reply::error(StatusCode::NOT_FOUND, "M_UNRECOGNIZED"),
        // 不是 Matrix 的错误回答（代理的出错页）。
        Reply::Text(StatusCode::BAD_GATEWAY, "<html>bad gateway</html>"),
        Reply::Text(StatusCode::NOT_FOUND, "<html>not found</html>"),
    ] {
        let synapse = FakeSynapse::start(reply).await;

        assert_all_unavailable(&synapse.gateway()).await;

        assert_eq!(synapse.seen().await.len(), 6, "每一样都发了请求");
    }
}

#[tokio::test]
async fn 连不上时_每一样都报出来() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("测试端口可用");
    let address = listener.local_addr().expect("测试地址有效");
    drop(listener);

    assert_all_unavailable(&provisioner(&format!("http://{address}"))).await;
}

#[tokio::test]
async fn 成功了但回答不对_算用不了() {
    let synapse = FakeSynapse::start(Reply::ok(json!({ "event_id": EVENT }))).await;
    let gateway = synapse.gateway();

    assert_eq!(
        gateway.event_facts(HUMAN, ROOM, EVENT).await,
        Err(PushMatrixUnavailable)
    );
    assert_eq!(
        gateway.joined_members(HUMAN, ROOM).await,
        Err(PushMatrixUnavailable)
    );
    synapse
        .answer_with(Reply::Text(StatusCode::OK, "not json"))
        .await;
    assert_eq!(
        gateway.personal_workspace(HUMAN).await,
        Err(PushMatrixUnavailable)
    );
}

async fn assert_all_unavailable(gateway: &MatrixApplicationServiceProvisioner) {
    assert_eq!(
        gateway.event_facts(HUMAN, ROOM, EVENT).await,
        Err(PushMatrixUnavailable)
    );
    assert_eq!(
        gateway.joined_members(HUMAN, ROOM).await,
        Err(PushMatrixUnavailable)
    );
    assert_eq!(
        gateway.personal_workspace(HUMAN).await,
        Err(PushMatrixUnavailable)
    );
    assert_eq!(
        gateway.set_pusher(pusher(HUMAN)).await,
        Err(PushMatrixUnavailable)
    );
    assert_eq!(
        gateway.remove_pusher(HUMAN, APP_ID, PUSHKEY).await,
        Err(PushMatrixUnavailable)
    );
    assert_eq!(
        gateway.ensure_mention_rule(HUMAN).await,
        Err(PushMatrixUnavailable)
    );
}
