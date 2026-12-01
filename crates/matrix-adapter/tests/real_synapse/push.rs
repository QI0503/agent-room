//! iOS 推送（`specs/ios-app/push.md`）：控制面以应用服务冒充本地的人，在 Synapse 上登记、删 pusher，
//! 设“提到我”的推送规则，读事件、房间里的人和个人工作区。冒充本地的人要求应用服务注册里有覆盖本地
//! 用户的非独占命名空间（`tools/dev-infra.ps1`）。

use std::time::Duration;

use agent_room_application::ports::{
    MatrixHumanSessionIssuer, MatrixPusher, MatrixUserId, PushMatrixGateway, SecretValue,
};
use agent_room_matrix_provisioning_adapter::{
    MatrixApplicationServiceConfiguration, MatrixApplicationServiceProvisioner,
};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::time::sleep;

use super::{TEST_REQUEST_TIMEOUT, required_environment, unique_value};

const APP_ID: &str = "dev.agent-room.ios.sandbox";
/// Synapse 要求推送网关的路径是这个；没有通知要推，它不会真的去连。
const GATEWAY_URL: &str = "http://127.0.0.1:9/_matrix/push/v1/notify";
const PREVIEW_EVENT_TYPE: &str = "io.github.rainyflash.agentroom.message.preview.v2";
const MENTION_RULE_ID: &str = "io.github.rainyflash.agentroom.mention";
const PERSONAL_WORKSPACE_TYPE: &str = "io.github.rainyflash.agentroom.personal-workspace.v1";

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_应用服务替人登记和删_pusher() {
    let homeserver = Homeserver::from_environment();
    let person = homeserver.person().await;
    let pushkey = unique_value("pushkey");
    let pusher = MatrixPusher {
        user_id: &person.id,
        app_id: APP_ID,
        pushkey: &pushkey,
        gateway_url: GATEWAY_URL,
        lang: "zh-CN",
        device_display_name: "验收 iPhone",
    };

    let gateway = &homeserver.provisioner;
    gateway.set_pusher(pusher).await.expect("替人登记 pusher");
    gateway.set_pusher(pusher).await.expect("再登记一遍也行");
    let pushers = homeserver.pushers(&person).await;
    assert_eq!(pushers.len(), 1, "同一个 pushkey 只有一条：{pushers:?}");
    let registered = &pushers[0];
    assert_eq!(registered["kind"], "http");
    assert_eq!(registered["app_id"], APP_ID);
    assert_eq!(registered["pushkey"], pushkey.as_str());
    assert_eq!(registered["app_display_name"], "Agent Room");
    assert_eq!(registered["device_display_name"], "验收 iPhone");
    assert_eq!(registered["profile_tag"], "agent-room");
    assert_eq!(registered["lang"], "zh-CN");
    assert_eq!(
        registered["data"],
        json!({ "url": GATEWAY_URL }),
        "不设 format"
    );

    gateway
        .remove_pusher(&person.id, APP_ID, &pushkey)
        .await
        .expect("替人删 pusher");
    assert!(homeserver.pushers(&person).await.is_empty(), "删掉了");
    gateway
        .remove_pusher(&person.id, APP_ID, &pushkey)
        .await
        .expect("已经没有了也算删好");
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_提到我的推送规则设几遍都只有一条_点了他的消息才算通知() {
    let homeserver = Homeserver::from_environment();
    let person = homeserver.person().await;
    let sender = homeserver.person().await;
    let gateway = &homeserver.provisioner;

    gateway
        .ensure_mention_rule(&person.id)
        .await
        .expect("设好提到我的推送规则");
    gateway
        .ensure_mention_rule(&person.id)
        .await
        .expect("再设一遍也行");
    let rules = homeserver
        .call(
            Method::GET,
            "/_matrix/client/v3/pushrules/",
            &person.token,
            None,
        )
        .await;
    let ours: Vec<&Value> = rules["global"]["override"]
        .as_array()
        .expect("有 override 规则")
        .iter()
        .filter(|rule| rule["rule_id"] == MENTION_RULE_ID)
        .collect();
    assert_eq!(ours.len(), 1, "只有一条：{rules}");
    assert_eq!(ours[0]["enabled"], true);
    assert_eq!(ours[0]["actions"], json!(["notify"]));

    // 不加密的房间里，点了他的那条交给推送（记成通知），点了别人的不算：证明 `key` 的写法 Synapse 认。
    let room = homeserver.shared_room(&person, &sender).await;
    let elsewhere = homeserver
        .send(&sender, &room, &preview("找别人", &sender.id))
        .await;
    let mentioned = homeserver
        .send(&sender, &room, &preview("找你", &person.id))
        .await;
    let notified = homeserver.wait_for_notification(&person, &mentioned).await;
    assert!(
        !notified.contains(&elsewhere),
        "没点他的那条不该通知：{notified:?}"
    );
}

#[tokio::test]
#[ignore = "需要由 tools/matrix.py 提供真实 Synapse Application Service 配置"]
async fn 真实_synapse_应用服务替人读事件_房间里的人和个人工作区() {
    let homeserver = Homeserver::from_environment();
    let person = homeserver.person().await;
    let sender = homeserver.person().await;
    let outsider = homeserver.person().await;
    let room = homeserver.shared_room(&person, &sender).await;
    let event_id = homeserver
        .send(&sender, &room, &preview("你好", &person.id))
        .await;
    let gateway = &homeserver.provisioner;

    let facts = gateway
        .event_facts(&sender.id, &room, &event_id)
        .await
        .expect("聊天服务器用得了")
        .expect("发送方读得到自己发的");
    assert_eq!(facts.sender, sender.id);
    assert!(facts.origin_server_ts > 0);
    assert_eq!(
        gateway.event_facts(&outsider.id, &room, &event_id).await,
        Ok(None),
        "不在房间的人读不到"
    );
    assert_eq!(
        gateway
            .event_facts(&sender.id, &room, "$no-such-event")
            .await,
        Ok(None),
        "没有这条"
    );

    let mut members = gateway
        .joined_members(&sender.id, &room)
        .await
        .expect("读得到房间里的人");
    members.sort();
    let mut expected = vec![person.id.clone(), sender.id.clone()];
    expected.sort();
    assert_eq!(members, expected);
    // Synapse 对应用服务冒充的请求不查这个人在不在房间，适配器自己补上。
    assert_eq!(
        gateway.joined_members(&outsider.id, &room).await,
        Ok(Vec::new()),
        "不在房间的人读不到"
    );

    assert_eq!(
        gateway.personal_workspace(&person.id).await,
        Ok(None),
        "还没写过"
    );
    let document = json!({
        "schema": 1,
        "entries": [{ "kind": "dnd", "id": "dnd", "value": null, "clock": 1, "writerId": "web" }],
    });
    let path = format!(
        "/_matrix/client/v3/user/{}/account_data/{PERSONAL_WORKSPACE_TYPE}",
        person.id
    );
    homeserver
        .call(Method::PUT, &path, &person.token, Some(&document))
        .await;
    assert_eq!(
        gateway.personal_workspace(&person.id).await,
        Ok(Some(document)),
        "读到本人写的那份"
    );
}

/// Agent Room 不加密房间里的一条消息，点了 `mention`。
fn preview(text: &str, mention: &str) -> Value {
    json!({ "preview": { "conversation": { "text": text, "mentions": [mention] } } })
}

struct Person {
    id: String,
    token: String,
}

struct Homeserver {
    base_url: String,
    server: String,
    provisioner: MatrixApplicationServiceProvisioner,
}

impl Homeserver {
    fn from_environment() -> Self {
        let base_url = required_environment("AGENT_ROOM_MATRIX_TEST_BASE_URL");
        let server = required_environment("AGENT_ROOM_MATRIX_TEST_ADMIN_USER")
            .split_once(':')
            .map(|(_, server)| server.to_owned())
            .expect("管理员 Matrix ID 带服务器名");
        let provisioner = MatrixApplicationServiceProvisioner::new(
            MatrixApplicationServiceConfiguration::new(
                &base_url,
                server.clone(),
                SecretValue::new(required_environment(
                    "AGENT_ROOM_MATRIX_TEST_APPSERVICE_TOKEN",
                ))
                .expect("应用服务令牌有效"),
                TEST_REQUEST_TIMEOUT,
            )
            .expect("应用服务配置有效"),
        )
        .expect("应用服务客户端可以建立");
        Self {
            base_url,
            server,
            provisioner,
        }
    }

    /// 一个全新的本地的人：应用服务替他注册并登录（和桌面端一样），拿到他自己的令牌。
    async fn person(&self) -> Person {
        // 和控制面算的一样是 `user-` 开头：不在应用服务的 Agent 独占命名空间里。
        let localpart = unique_value("user").replace('_', "-");
        let user = MatrixUserId::new(format!("@{localpart}:{}", self.server)).expect("用户有效");
        let session = self
            .provisioner
            .issue_human_session(&user, "推送验收")
            .await
            .expect("应用服务替人注册并登录");
        Person {
            id: user.as_str().to_owned(),
            token: session.access_token().expose().to_owned(),
        }
    }

    /// 以这个人自己的令牌调客户端接口，要求成功，回 JSON。
    async fn call(&self, method: Method, path: &str, token: &str, body: Option<&Value>) -> Value {
        let request = reqwest::Client::new()
            .request(
                method,
                format!("{}{path}", self.base_url.trim_end_matches('/')),
            )
            .bearer_auth(token);
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let response = request.send().await.expect("聊天服务器连得上");
        let status = response.status();
        let answer: Value = response.json().await.expect("回答是 JSON");
        assert!(status.is_success(), "{path} 回了 {status}：{answer}");
        answer
    }

    async fn pushers(&self, person: &Person) -> Vec<Value> {
        self.call(
            Method::GET,
            "/_matrix/client/v3/pushers",
            &person.token,
            None,
        )
        .await["pushers"]
            .as_array()
            .expect("pusher 列表")
            .clone()
    }

    /// `owner` 建一间不加密的房间，邀请 `guest` 进来。
    async fn shared_room(&self, owner: &Person, guest: &Person) -> String {
        let created = self
            .call(
                Method::POST,
                "/_matrix/client/v3/createRoom",
                &owner.token,
                Some(&json!({
                    "preset": "private_chat",
                    "room_version": "11",
                    "invite": [guest.id],
                })),
            )
            .await;
        let room = created["room_id"].as_str().expect("房间 ID").to_owned();
        self.call(
            Method::POST,
            &format!("/_matrix/client/v3/join/{room}"),
            &guest.token,
            Some(&json!({})),
        )
        .await;
        room
    }

    async fn send(&self, from: &Person, room: &str, content: &Value) -> String {
        let path = format!(
            "/_matrix/client/v3/rooms/{room}/send/{PREVIEW_EVENT_TYPE}/{}",
            unique_value("txn")
        );
        self.call(Method::PUT, &path, &from.token, Some(content))
            .await["event_id"]
            .as_str()
            .expect("事件 ID")
            .to_owned()
    }

    /// 等 `event_id` 出现在这个人的通知里（Synapse 存事件时就算好了，这里只留一点余量），回全部通知的
    /// 事件 ID。
    async fn wait_for_notification(&self, person: &Person, event_id: &str) -> Vec<String> {
        for _ in 0..20 {
            let answer = self
                .call(
                    Method::GET,
                    "/_matrix/client/v3/notifications",
                    &person.token,
                    None,
                )
                .await;
            let notified: Vec<String> = answer["notifications"]
                .as_array()
                .expect("通知列表")
                .iter()
                .filter_map(|notification| notification["event"]["event_id"].as_str())
                .map(str::to_owned)
                .collect();
            if notified.iter().any(|id| id == event_id) {
                return notified;
            }
            sleep(Duration::from_millis(250)).await;
        }
        panic!("点了他的消息 {event_id} 没有记成通知");
    }
}
