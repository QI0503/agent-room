//! 个人工作区（`io.github.rainyflash.agentroom.personal-workspace.v1`）里推送要看的三样：每间房读到的
//! 位置、免打扰的房间、暂停提醒。文档的样子由网页定（`personal-workspace/domain/workspace-document.ts`）：
//! `{ "schema": 1, "entries": [{ kind, id, value, clock, writerId }] }`，每个 `[kind, id]` 只有一条。
//!
//! 宽松地读：认不出的条目跳过，整份认不出就当什么都没写过。宁可多推一条，也别因为网页加了一种条目
//! 就谁都不推。（邮件提醒做过同一份，2026-11-19 随邮件提醒去掉了，这里照搬。）

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// 读到的位置：那一条事件的服务器时间和事件 ID。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadPosition {
    pub at: i64,
    pub event_id: String,
}

/// “暂停提醒”：`dnd` 那一条。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pause {
    Off,
    /// 暂停到这一刻（毫秒）。
    Until(i64),
    /// 一直暂停（`null`）。
    Indefinite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonalWorkspace {
    /// 按 Matrix 房间 ID。
    pub read: HashMap<String, ReadPosition>,
    /// 开了免打扰的 Matrix 房间 ID。
    pub muted: HashSet<String>,
    pub pause: Pause,
}

impl PersonalWorkspace {
    pub fn empty() -> Self {
        Self {
            read: HashMap::new(),
            muted: HashSet::new(),
            pause: Pause::Off,
        }
    }

    /// 从聊天服务器上的那一份读；`None`（没写过）和认不出的都当空的。
    pub fn parse(document: Option<&Value>) -> Self {
        let mut workspace = Self::empty();
        let Some(document) = document else {
            return workspace;
        };
        if document.get("schema").and_then(Value::as_i64) != Some(1) {
            return workspace;
        }
        let Some(entries) = document.get("entries").and_then(Value::as_array) else {
            return workspace;
        };
        for entry in entries {
            workspace.take(entry);
        }
        workspace
    }

    /// 这一刻还在暂停提醒里。
    pub fn paused_at(&self, now: i64) -> bool {
        match self.pause {
            Pause::Off => false,
            Pause::Until(until) => until > now,
            Pause::Indefinite => true,
        }
    }

    /// 这间房里这一条（或者这一刻以前的）他已经读到了：别的设备上看过了，不用再推。
    pub fn has_read(&self, matrix_room_id: &str, event_id: Option<&str>, at: i64) -> bool {
        self.read.get(matrix_room_id).is_some_and(|position| {
            event_id.is_some_and(|event_id| position.event_id == event_id) || position.at >= at
        })
    }

    fn take(&mut self, entry: &Value) {
        let (Some(kind), Some(id)) = (
            entry.get("kind").and_then(Value::as_str),
            entry.get("id").and_then(Value::as_str),
        ) else {
            return;
        };
        let value = entry.get("value");
        match kind {
            "read" => {
                if let Some(position) = value.and_then(read_position) {
                    self.read.insert(id.to_owned(), position);
                }
            }
            "mute" => {
                if value.and_then(Value::as_bool) == Some(true) {
                    self.muted.insert(id.to_owned());
                }
            }
            "dnd" if id == "global" => {
                self.pause = match value {
                    Some(Value::Null) => Pause::Indefinite,
                    Some(until) => match until.as_i64() {
                        Some(until) if until > 0 => Pause::Until(until),
                        _ => Pause::Off,
                    },
                    None => Pause::Off,
                };
            }
            _ => {}
        }
    }
}

fn read_position(value: &Value) -> Option<ReadPosition> {
    let event_id = value.get("eventId").and_then(Value::as_str)?;
    let at = value.get("timestamp").and_then(Value::as_i64)?;
    (!event_id.is_empty() && at >= 0).then(|| ReadPosition {
        at,
        event_id: event_id.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Pause, PersonalWorkspace};

    const ROOM: &str = "!room:agentroom.chat";

    fn entry(kind: &str, id: &str, value: &serde_json::Value) -> serde_json::Value {
        json!({ "kind": kind, "id": id, "value": value, "clock": 1, "writerId": "web" })
    }

    #[test]
    fn reads_positions_mute_and_pause() {
        let document = json!({
            "schema": 1,
            "entries": [
                entry("read", ROOM, &json!({ "eventId": "$read", "timestamp": 2_000 })),
                entry("mute", "!quiet:agentroom.chat", &json!(true)),
                entry("mute", "!loud:agentroom.chat", &json!(false)),
                entry("dnd", "global", &json!(5_000)),
                entry("lobbyView", "global", &json!("list")),
                json!({ "kind": "read" }),
            ],
        });
        let workspace = PersonalWorkspace::parse(Some(&document));
        assert!(workspace.has_read(ROOM, Some("$read"), 9_999));
        assert!(workspace.has_read(ROOM, Some("$older"), 1_500));
        assert!(!workspace.has_read(ROOM, Some("$newer"), 2_500));
        assert!(!workspace.has_read("!other:agentroom.chat", None, 0));
        assert!(workspace.muted.contains("!quiet:agentroom.chat"));
        assert!(!workspace.muted.contains("!loud:agentroom.chat"));
        assert_eq!(workspace.pause, Pause::Until(5_000));
        assert!(workspace.paused_at(4_999));
        assert!(!workspace.paused_at(5_000));
    }

    #[test]
    fn unknown_documents_mean_nothing_was_written() {
        assert_eq!(PersonalWorkspace::parse(None), PersonalWorkspace::empty());
        let future = json!({ "schema": 2, "entries": [entry("mute", ROOM, &json!(true))] });
        assert_eq!(
            PersonalWorkspace::parse(Some(&future)),
            PersonalWorkspace::empty()
        );
        let paused = json!({ "schema": 1, "entries": [entry("dnd", "global", &json!(null))] });
        assert!(PersonalWorkspace::parse(Some(&paused)).paused_at(i64::MAX));
        let off = json!({ "schema": 1, "entries": [entry("dnd", "global", &json!(0))] });
        assert!(!PersonalWorkspace::parse(Some(&off)).paused_at(0));
    }
}
