//! iOS 推送要在 Synapse 上做的几样事（`specs/ios-app/push.md`“整体怎么走”“Synapse 上的设置”）：
//! 以应用服务冒充本服务器上的人（`?user_id=`），读一条事件、读房间里此刻的人、读他的个人工作区，
//! 替他登记和删 pusher，设好“提到我”的推送规则。冒充本地的人靠应用服务注册里覆盖本地用户的
//! 非独占命名空间（ADR 0011）。
//!
//! 结果只分两种：读不到、不许读的当“没有”（`None`、空列表；删 pusher 时当已经删好）；聊天服务器
//! 用不了（不通、超时、5xx、429、令牌不对、回答不对）报 [`PushMatrixUnavailable`]。

use std::{collections::BTreeSet, fmt};

use agent_room_application::ports::{
    MatrixEventId, MatrixOperation, MatrixPusher, MatrixRoomId, MatrixUserId, PortFuture,
    PushEventFacts, PushMatrixGateway, PushMatrixUnavailable,
};
use reqwest::{Method, StatusCode};
use serde::{
    Deserialize, Deserializer,
    de::{DeserializeOwned, IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Value, json};

use crate::{
    MAX_RESPONSE_BYTES, MatrixApplicationServiceProvisioner, decode_json, decode_matrix_error,
    read_body_within, rooms::endpoint_with_segments,
};

/// 个人工作区在 account data 里的类型，和网页写的是同一份。
const PERSONAL_WORKSPACE_TYPE: &str = "io.github.rainyflash.agentroom.personal-workspace.v1";

/// 登记 pusher 时给的应用名，人在别的 Matrix 客户端的“通知设备”里看得到。
const PUSHER_APP_DISPLAY_NAME: &str = "Agent Room";

const PUSHER_PROFILE_TAG: &str = "agent-room";

/// “提到我”推送规则的 ID。以 `.` 开头的是服务器的默认规则，自己加的不能那样起名。
const MENTION_RULE_ID: &str = "io.github.rainyflash.agentroom.mention";

/// 不加密的房间里 Agent Room 的消息类型（`message.preview.v1`、`v2`）。
const MENTION_EVENT_TYPES: &str = "io.github.rainyflash.agentroom.message.preview.*";

/// 点了谁在事件里的位置：`content.preview.conversation.mentions`（见 Bridge 的 `messages/wire.rs`）。
///
/// 推送规则的 `key` 按规范是用 `.` 连起来的一层层字段，字段名本身带 `.` 的才要写成 `\.`。
/// 照 Synapse 1.159 的源码核对过：`_flatten_dict`（`synapse/push/bulk_push_rule_evaluator.py`）把字段
/// 名里的 `.` 转成 `\.`、再用 `.` 把各层连起来，数组只留字符串、数字这类简单值；Rust 写的
/// `KnownCondition::EventPropertyContains`（`rust/src/push/mod.rs`，`kind` 就是稳定的
/// `event_property_contains`，不用开实验开关）在拉平后的这个数组里找完全相同的值。这四层字段名都不带
/// `.`，所以直接这样写就对。
const MENTIONS_KEY: &str = "content.preview.conversation.mentions";

/// pusher 和推送规则都是账户上的设置。出错一律报 [`PushMatrixUnavailable`]，这里的 operation 只给
/// 共用的读回答、拼地址的函数用。
const PUSHER_OPERATION: MatrixOperation = MatrixOperation::SetAccountData;

/// 读一条事件时最多收多少字节：一条事件最大 64 KiB，再留出 `unsigned` 的余量（和置顶一样）。
const MAX_EVENT_RESPONSE_BYTES: usize = 96 * 1_024;

/// 房间里的人（大厅分片可能有几千人）和个人工作区（最多一万条）可能很大，最多收 4 MiB。
const MAX_LARGE_RESPONSE_BYTES: usize = 4 * 1_024 * 1_024;

#[derive(Deserialize)]
struct EventFacts {
    sender: String,
    origin_server_ts: i64,
}

#[derive(Deserialize)]
struct JoinedMembers {
    #[serde(deserialize_with = "member_ids")]
    joined: BTreeSet<String>,
}

/// `joined` 是“Matrix ID → 头像和昵称”，只把 ID 读出来，头像和昵称跳过不存。
fn member_ids<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeSet<String>, D::Error> {
    struct Ids;

    impl<'de> Visitor<'de> for Ids {
        type Value = BTreeSet<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("Matrix ID 到资料的表")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut ids = BTreeSet::new();
            while let Some((id, IgnoredAny)) = map.next_entry::<String, IgnoredAny>()? {
                ids.insert(id);
            }
            Ok(ids)
        }
    }

    deserializer.deserialize_map(Ids)
}

impl MatrixApplicationServiceProvisioner {
    /// 只冒充本服务器上的用户（人和 Agent 都算）；别的服务器的人应用服务本来也冒充不了。
    fn push_user(&self, user_id: &str, operation: MatrixOperation) -> Option<MatrixUserId> {
        let user = MatrixUserId::new(user_id).ok()?;
        self.ensure_local_user(&user, operation).ok()?;
        Some(user)
    }

    /// 以应用服务冒充 `user` 发一个请求，回状态码和回答（最多收 `limit` 字节，多了算回答不对）。
    async fn send_as_push_user(
        &self,
        operation: MatrixOperation,
        method: Method,
        segments: &[&str],
        user: &MatrixUserId,
        body: Option<&Value>,
        limit: usize,
    ) -> Result<(StatusCode, Vec<u8>), PushMatrixUnavailable> {
        let mut endpoint = endpoint_with_segments(&self.homeserver_url, segments, operation)
            .map_err(|_| PushMatrixUnavailable)?;
        endpoint
            .query_pairs_mut()
            .append_pair("user_id", user.as_str());
        let request = self
            .client
            .request(method, endpoint)
            .bearer_auth(self.access_token.expose());
        let request = match body {
            Some(body) => request.json(body),
            None => request,
        };
        let response = request.send().await.map_err(|_| PushMatrixUnavailable)?;
        let status = response.status();
        let body = read_body_within(response, operation, limit)
            .await
            .map_err(|_| PushMatrixUnavailable)?;
        Ok((status, body))
    }

    async fn read_push_event_facts(
        &self,
        as_user: &str,
        matrix_room_id: &str,
        event_id: &str,
    ) -> Result<Option<PushEventFacts>, PushMatrixUnavailable> {
        let operation = MatrixOperation::ReadRoomEvent;
        let (Some(user), Ok(room), Ok(event)) = (
            self.push_user(as_user, operation),
            MatrixRoomId::new(matrix_room_id),
            MatrixEventId::new(event_id),
        ) else {
            return Ok(None);
        };
        let segments = [
            "_matrix",
            "client",
            "v3",
            "rooms",
            room.as_str(),
            "event",
            event.as_str(),
        ];
        let (status, body) = self
            .send_as_push_user(
                operation,
                Method::GET,
                &segments,
                &user,
                None,
                MAX_EVENT_RESPONSE_BYTES,
            )
            .await?;
        let Some(body) = answer(status, body, operation, not_visible)? else {
            return Ok(None);
        };
        let facts: EventFacts = decode(&body, operation)?;
        Ok(Some(PushEventFacts {
            sender: facts.sender,
            origin_server_ts: facts.origin_server_ts,
        }))
    }

    async fn read_push_joined_members(
        &self,
        as_user: &str,
        matrix_room_id: &str,
    ) -> Result<Vec<String>, PushMatrixUnavailable> {
        let operation = MatrixOperation::InspectMembership;
        let (Some(user), Ok(room)) = (
            self.push_user(as_user, operation),
            MatrixRoomId::new(matrix_room_id),
        ) else {
            return Ok(Vec::new());
        };
        let segments = [
            "_matrix",
            "client",
            "v3",
            "rooms",
            room.as_str(),
            "joined_members",
        ];
        let (status, body) = self
            .send_as_push_user(
                operation,
                Method::GET,
                &segments,
                &user,
                None,
                MAX_LARGE_RESPONSE_BYTES,
            )
            .await?;
        let Some(body) = answer(status, body, operation, not_visible)? else {
            return Ok(Vec::new());
        };
        let members: JoinedMembers = decode(&body, operation)?;
        // 冒充的请求在 Synapse 看来是应用服务发的：它不查 `as_user` 在不在房间，房间里只要有应用服务
        // 命名空间里的人就回全部成员（1.159 的 `MessageHandler.get_joined_members`）。我们的命名空间
        // 覆盖所有本地用户，等于谁都读得到，所以这里补上普通请求的那道检查：`as_user` 此刻不在房间里，
        // 当不许读。
        if !members.joined.contains(user.as_str()) {
            return Ok(Vec::new());
        }
        Ok(members.joined.into_iter().collect())
    }

    async fn read_push_personal_workspace(
        &self,
        user_id: &str,
    ) -> Result<Option<Value>, PushMatrixUnavailable> {
        let operation = MatrixOperation::ReadAccountData;
        let Some(user) = self.push_user(user_id, operation) else {
            return Ok(None);
        };
        let segments = [
            "_matrix",
            "client",
            "v3",
            "user",
            user.as_str(),
            "account_data",
            PERSONAL_WORKSPACE_TYPE,
        ];
        let (status, body) = self
            .send_as_push_user(
                operation,
                Method::GET,
                &segments,
                &user,
                None,
                MAX_LARGE_RESPONSE_BYTES,
            )
            .await?;
        let Some(body) = answer(status, body, operation, not_written)? else {
            return Ok(None);
        };
        decode(&body, operation).map(Some)
    }

    /// 不设 `format`：Synapse 交过来的通知带 `type`、`sender`、`room_name` 和不加密事件的内容
    /// （推送网关要照内容封存旧版客户端的消息）。`append: false` 让别的账户下同一个 `pushkey` 的登记
    /// 一起删掉。不是本服务器的人登记不了，也只能报 [`PushMatrixUnavailable`]。
    async fn register_pusher(&self, pusher: MatrixPusher<'_>) -> Result<(), PushMatrixUnavailable> {
        let operation = PUSHER_OPERATION;
        let user = self
            .push_user(pusher.user_id, operation)
            .ok_or(PushMatrixUnavailable)?;
        let body = json!({
            "kind": "http",
            "app_id": pusher.app_id,
            "pushkey": pusher.pushkey,
            "app_display_name": PUSHER_APP_DISPLAY_NAME,
            "device_display_name": pusher.device_display_name,
            "profile_tag": PUSHER_PROFILE_TAG,
            "lang": pusher.lang,
            "data": { "url": pusher.gateway_url },
            "append": false,
        });
        self.post_pushers_set(&user, &body, never).await
    }

    /// `kind: null` 就是删。Synapse 删一个没有的 pusher 也回 200；别的服务器的人在我们这里本来就没有
    /// pusher，都当删好了。
    async fn unregister_pusher(
        &self,
        user_id: &str,
        app_id: &str,
        pushkey: &str,
    ) -> Result<(), PushMatrixUnavailable> {
        let Some(user) = self.push_user(user_id, PUSHER_OPERATION) else {
            return Ok(());
        };
        let body = json!({ "kind": null, "app_id": app_id, "pushkey": pushkey });
        self.post_pushers_set(&user, &body, already_gone).await
    }

    async fn post_pushers_set(
        &self,
        user: &MatrixUserId,
        body: &Value,
        absent: fn(StatusCode, &str) -> bool,
    ) -> Result<(), PushMatrixUnavailable> {
        let operation = PUSHER_OPERATION;
        let (status, response) = self
            .send_as_push_user(
                operation,
                Method::POST,
                &["_matrix", "client", "v3", "pushers", "set"],
                user,
                Some(body),
                MAX_RESPONSE_BYTES,
            )
            .await?;
        answer(status, response, operation, absent).map(|_| ())
    }

    /// `PUT` 同一个规则 ID 是整条替换（Synapse 按用户和规则 ID upsert），做几遍都只有一条。
    async fn put_mention_rule(&self, user_id: &str) -> Result<(), PushMatrixUnavailable> {
        let operation = PUSHER_OPERATION;
        let user = self
            .push_user(user_id, operation)
            .ok_or(PushMatrixUnavailable)?;
        let segments = [
            "_matrix",
            "client",
            "v3",
            "pushrules",
            "global",
            "override",
            MENTION_RULE_ID,
        ];
        let body = mention_rule(&user);
        let (status, response) = self
            .send_as_push_user(
                operation,
                Method::PUT,
                &segments,
                &user,
                Some(&body),
                MAX_RESPONSE_BYTES,
            )
            .await?;
        answer(status, response, operation, never).map(|_| ())
    }
}

/// 不加密的房间里点了这个人的 Agent Room 消息交给推送网关；只 `notify`，响不响由控制面定。
fn mention_rule(user: &MatrixUserId) -> Value {
    json!({
        "actions": ["notify"],
        "conditions": [
            { "kind": "event_match", "key": "type", "pattern": MENTION_EVENT_TYPES },
            { "kind": "event_property_contains", "key": MENTIONS_KEY, "value": user.as_str() },
        ],
    })
}

/// 2xx 回 `Some(回答)`；`absent` 认下的 Matrix 错误（读不到、不许读）回 `None`；别的（5xx、429、
/// 401、不是 Matrix 错误的回答，比如代理的出错页）都算聊天服务器用不了。
fn answer(
    status: StatusCode,
    body: Vec<u8>,
    operation: MatrixOperation,
    absent: fn(StatusCode, &str) -> bool,
) -> Result<Option<Vec<u8>>, PushMatrixUnavailable> {
    if status.is_success() {
        return Ok(Some(body));
    }
    let error = decode_matrix_error(&body, operation).map_err(|_| PushMatrixUnavailable)?;
    if absent(status, &error.errcode) {
        Ok(None)
    } else {
        Err(PushMatrixUnavailable)
    }
}

fn decode<T: DeserializeOwned>(
    body: &[u8],
    operation: MatrixOperation,
) -> Result<T, PushMatrixUnavailable> {
    decode_json(body, operation).map_err(|_| PushMatrixUnavailable)
}

/// 不在房间、没有这条、看不到：Synapse 回 403 或 404（读事件时它把 403 也改成 404，免得露出有没有
/// 这条）。`M_UNRECOGNIZED` 是服务器不认这个接口，不算。
fn not_visible(status: StatusCode, errcode: &str) -> bool {
    matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND) && errcode != "M_UNRECOGNIZED"
}

/// 没写过这份 account data：Synapse 回 404 `M_NOT_FOUND`。
fn not_written(status: StatusCode, errcode: &str) -> bool {
    status == StatusCode::NOT_FOUND && errcode == "M_NOT_FOUND"
}

/// 要删的 pusher 已经没有了。Synapse 本来回 200，这里防别的实现回 404。
fn already_gone(status: StatusCode, errcode: &str) -> bool {
    status == StatusCode::NOT_FOUND && errcode != "M_UNRECOGNIZED"
}

fn never(_: StatusCode, _: &str) -> bool {
    false
}

impl PushMatrixGateway for MatrixApplicationServiceProvisioner {
    fn event_facts<'a>(
        &'a self,
        as_user: &'a str,
        matrix_room_id: &'a str,
        event_id: &'a str,
    ) -> PortFuture<'a, Result<Option<PushEventFacts>, PushMatrixUnavailable>> {
        Box::pin(self.read_push_event_facts(as_user, matrix_room_id, event_id))
    }

    fn joined_members<'a>(
        &'a self,
        as_user: &'a str,
        matrix_room_id: &'a str,
    ) -> PortFuture<'a, Result<Vec<String>, PushMatrixUnavailable>> {
        Box::pin(self.read_push_joined_members(as_user, matrix_room_id))
    }

    fn personal_workspace<'a>(
        &'a self,
        user_id: &'a str,
    ) -> PortFuture<'a, Result<Option<Value>, PushMatrixUnavailable>> {
        Box::pin(self.read_push_personal_workspace(user_id))
    }

    fn set_pusher<'a>(
        &'a self,
        pusher: MatrixPusher<'a>,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>> {
        Box::pin(self.register_pusher(pusher))
    }

    fn remove_pusher<'a>(
        &'a self,
        user_id: &'a str,
        app_id: &'a str,
        pushkey: &'a str,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>> {
        Box::pin(self.unregister_pusher(user_id, app_id, pushkey))
    }

    fn ensure_mention_rule<'a>(
        &'a self,
        user_id: &'a str,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>> {
        Box::pin(self.put_mention_rule(user_id))
    }
}

#[cfg(test)]
#[path = "push/tests.rs"]
mod tests;
