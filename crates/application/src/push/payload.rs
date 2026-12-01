//! 推送里的几样东西怎么写（`specs/ios-app/push.md` 的“加密”“APNs 负载”两节）：服务器封存的“谁、在哪”、
//! 正文的明文、点开以后打开的网页路径、APNs 负载。

use agent_room_domain::push::{PushKind, PushLanguage, push_text};
use serde_json::{Value, json};

use crate::ports::{PushRoom, PushRoomKind, SealedPushPreview};

/// 服务器封存给手机的“谁、在哪”（`c`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushContext<'a> {
    pub kind: PushKind,
    pub event_id: Option<&'a str>,
    pub sender: Option<&'a str>,
    pub room: &'a PushRoom,
    pub count: Option<u32>,
}

impl PushContext<'_> {
    pub fn plaintext(&self) -> Vec<u8> {
        json!({
            "v": 1,
            "kind": self.kind.as_str(),
            "eventId": self.event_id,
            "sender": self.sender.map(short_name),
            "room": short_name(&self.room.name),
            "parent": self.room.parent_name.as_deref().map(short_name),
            "count": self.count,
            "path": room_path(self.room),
        })
        .to_string()
        .into_bytes()
    }
}

/// 正文的明文（`t`）。发送方在手机那头封存；网络 Agent 和旧版客户端在不加密房间里提到你的，由服务器封存。
pub fn text_plaintext(event_id: &str, text: &str) -> Vec<u8> {
    json!({ "v": 1, "eventId": event_id, "text": push_text(text) })
        .to_string()
        .into_bytes()
}

/// 点开以后在网页里打开哪一页，和收件箱跳房间的地址一样（`inbox-notice.tsx` 的 `itemTarget`）。
pub fn room_path(room: &PushRoom) -> String {
    let catalog = room.catalog_id.as_uuid();
    let instance = encode_segment(&room.matrix_room_id);
    match room.kind {
        PushRoomKind::Direct { .. } => {
            format!("/lobby/{catalog}/instance/{instance}?direct={catalog}&view=conversation")
        }
        PushRoomKind::Lobby | PushRoomKind::Room => format!("/lobby/{catalog}/instance/{instance}"),
    }
}

/// 整个 APNs 负载：`alert` 是通知扩展解不开时显示的那一句（不带名字），`ar` 里是封存的两段。
pub fn apns_payload(
    kind: PushKind,
    language: PushLanguage,
    room_tag: &str,
    context: &SealedPushPreview,
    text: Option<&SealedPushPreview>,
) -> Value {
    let mut aps = json!({
        "alert": { "title": "Agent Room", "body": kind.fallback_body(language) },
        "mutable-content": 1,
        "interruption-level": if kind.alerts() { "active" } else { "passive" },
    });
    if kind.alerts() {
        aps["sound"] = json!("default");
    }
    if !room_tag.is_empty() {
        aps["thread-id"] = json!(room_tag);
    }
    let mut ar = json!({ "v": 1, "c": context.as_str() });
    if let Some(text) = text {
        ar["t"] = json!(text.as_str());
    }
    json!({ "aps": aps, "ar": ar })
}

/// 名字太长的截一截：通知上只放得下一行，也省负载。
fn short_name(name: &str) -> String {
    const MAX: usize = 80;
    if name.chars().count() <= MAX {
        return name.to_owned();
    }
    let mut shortened: String = name.chars().take(MAX - 1).collect();
    shortened.push('…');
    shortened
}

const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// 照 `encodeURIComponent` 编路径里的一段（Matrix 房间 ID 里有 `:`）。
fn encode_segment(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use agent_room_domain::{
        ids::RoomCatalogId,
        push::{PushKind, PushLanguage},
    };
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::{PushContext, apns_payload, room_path, text_plaintext};
    use crate::ports::{PushRoom, PushRoomKind, SealedPushPreview};

    fn room(kind: PushRoomKind) -> PushRoom {
        PushRoom {
            catalog_id: RoomCatalogId::from_uuid(
                Uuid::parse_str("0196f7e2-5a1b-7c3d-8e4f-0123456789ab").expect("uuid"),
            ),
            matrix_room_id: "!abc:agentroom.chat".to_owned(),
            name: "备份改造".to_owned(),
            parent_name: Some("Agent Room".to_owned()),
            encrypted: true,
            kind,
        }
    }

    #[test]
    fn paths_match_the_web_routes() {
        assert_eq!(
            room_path(&room(PushRoomKind::Room)),
            "/lobby/0196f7e2-5a1b-7c3d-8e4f-0123456789ab/instance/!abc%3Aagentroom.chat"
        );
        assert_eq!(
            room_path(&room(PushRoomKind::Direct {
                person: "@me:s".to_owned(),
                agent: "@a:s".to_owned()
            })),
            "/lobby/0196f7e2-5a1b-7c3d-8e4f-0123456789ab/instance/!abc%3Aagentroom.chat?direct=0196f7e2-5a1b-7c3d-8e4f-0123456789ab&view=conversation"
        );
    }

    #[test]
    fn context_carries_who_and_where_only() {
        let room = room(PushRoomKind::Room);
        let context = PushContext {
            kind: PushKind::Mention,
            event_id: Some("$evt"),
            sender: Some("Codex #2316"),
            room: &room,
            count: None,
        };
        let value: Value = serde_json::from_slice(&context.plaintext()).expect("json");
        assert_eq!(
            value,
            json!({
                "v": 1, "kind": "mention", "eventId": "$evt", "sender": "Codex #2316",
                "room": "备份改造", "parent": "Agent Room", "count": null,
                "path": "/lobby/0196f7e2-5a1b-7c3d-8e4f-0123456789ab/instance/!abc%3Aagentroom.chat",
            })
        );
        let text: Value = serde_json::from_slice(&text_plaintext("$evt", "  hi  ")).expect("json");
        assert_eq!(text, json!({ "v": 1, "eventId": "$evt", "text": "hi" }));
    }

    #[test]
    fn quiet_pushes_have_no_sound() {
        let sealed = SealedPushPreview::new("v1.context".to_owned());
        let text = SealedPushPreview::new("v1.text".to_owned());
        let loud = apns_payload(
            PushKind::Mention,
            PushLanguage::Chinese,
            "tag",
            &sealed,
            Some(&text),
        );
        assert_eq!(loud["aps"]["sound"], "default");
        assert_eq!(loud["aps"]["interruption-level"], "active");
        assert_eq!(loud["aps"]["alert"]["body"], "有人找你");
        assert_eq!(loud["aps"]["mutable-content"], 1);
        assert_eq!(loud["aps"]["thread-id"], "tag");
        assert_eq!(
            loud["ar"],
            json!({ "v": 1, "c": "v1.context", "t": "v1.text" })
        );
        let quiet = apns_payload(PushKind::Activity, PushLanguage::English, "", &sealed, None);
        assert!(quiet["aps"].get("sound").is_none());
        assert!(quiet["aps"].get("thread-id").is_none());
        assert_eq!(quiet["aps"]["interruption-level"], "passive");
        assert_eq!(quiet["ar"], json!({ "v": 1, "c": "v1.context" }));
    }
}
