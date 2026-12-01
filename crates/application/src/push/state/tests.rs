use std::collections::{HashMap, HashSet};

use agent_room_domain::{
    ids::{PrincipalId, PushDeviceId, PushHintId, PushInstallationId, RoomCatalogId},
    push::{ApnsEnvironment, ApnsToken, PushKind, PushLocale, PushPreviewKey, PushReason},
};
use uuid::Uuid;

use super::{
    ACTIVITY_INTERVAL_MS, Arrival, BATCH_DELAY_MS, DeliveryText, HINTS_PER_MINUTE, HintRecipient,
    PendingHint, PushState,
};
use crate::ports::{PushDeviceRecord, PushRoom, PushRoomKind, SealedPushPreview};

const ROOM: &str = "!room:s";

fn device(user: &str, seed: u128) -> PushDeviceRecord {
    let mut key = [0_u8; 65];
    key[0] = 4;
    PushDeviceRecord {
        id: PushDeviceId::from_uuid(Uuid::from_u128(seed)),
        principal_id: PrincipalId::from_uuid(Uuid::from_u128(seed + 1)),
        matrix_user_id: user.to_owned(),
        installation_id: PushInstallationId::from_uuid(Uuid::from_u128(seed + 2)),
        app_id: "dev.agent-room.ios".to_owned(),
        environment: ApnsEnvironment::Production,
        token: ApnsToken::parse(&"ab".repeat(32)).expect("token"),
        preview_key: PushPreviewKey::from_bytes(&key).expect("key"),
        pushkey: format!("pushkey-{seed:032}"),
        locale: PushLocale::parse("zh-CN").expect("locale"),
        device_name: None,
    }
}

fn room() -> PushRoom {
    PushRoom {
        catalog_id: RoomCatalogId::from_uuid(Uuid::from_u128(7)),
        matrix_room_id: ROOM.to_owned(),
        name: "房间".to_owned(),
        parent_name: None,
        encrypted: true,
        kind: PushRoomKind::Room,
    }
}

fn hint(ann: &PushDeviceRecord, due: i64) -> PendingHint {
    PendingHint {
        sender: "@bob:s".to_owned(),
        sender_name: "Bob".to_owned(),
        room: room(),
        event_id: "$evt".to_owned(),
        event_at: 1_000,
        recipients: vec![HintRecipient {
            device: ann.clone(),
            reason: PushReason::Mention,
        }],
        texts: HashMap::new(),
        due,
    }
}

fn sealed(tag: &str) -> SealedPushPreview {
    SealedPushPreview::new(format!("v1.{tag}"))
}

#[test]
fn a_hint_waits_for_its_text_then_goes_out_with_it() {
    let ann = device("@ann:s", 10);
    let mut state = PushState::default();
    let id = PushHintId::from_uuid(Uuid::from_u128(99));
    assert!(state.hold_hint(id, hint(&ann, 7_000)));
    assert!(state.take_due(1_500).is_empty());
    assert!(!state.attach_texts(id, "@mallory:s", vec![(ann.id, sealed("x"))], 2_000));
    let stranger = PushDeviceId::from_uuid(Uuid::from_u128(1234));
    assert!(state.attach_texts(
        id,
        "@bob:s",
        vec![(ann.id, sealed("text")), (stranger, sealed("other"))],
        2_000
    ));
    let due = state.take_due(2_000);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].kind, PushKind::Mention);
    assert!(matches!(&due[0].text, DeliveryText::Sealed(text) if text.as_str() == "v1.text"));
    assert!(!state.attach_texts(id, "@bob:s", vec![], 2_500));
}

#[test]
fn a_hint_without_text_still_goes_out_when_the_wait_is_over() {
    let ann = device("@ann:s", 10);
    let mut state = PushState::default();
    let id = PushHintId::from_uuid(Uuid::from_u128(99));
    assert!(state.hold_hint(id, hint(&ann, 7_000)));
    let due = state.take_due(7_000);
    assert_eq!(due.len(), 1);
    assert!(matches!(due[0].text, DeliveryText::None));
}

#[test]
fn encrypted_messages_are_batched_per_room_and_skip_the_ones_that_found_him() {
    let ann = device("@ann:s", 10);
    let mut state = PushState::default();
    for event in ["$1", "$2", "$3"] {
        state.arrive(
            ann.clone(),
            room(),
            Arrival::Encrypted {
                event_id: event.to_owned(),
            },
            0,
        );
    }
    state.note_addressed(ROOM, "$2", HashSet::from(["@ann:s".to_owned()]), 100);
    assert!(state.take_due(BATCH_DELAY_MS - 1).is_empty());
    let due = state.take_due(BATCH_DELAY_MS);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].kind, PushKind::Activity);
    assert_eq!(due[0].count, Some(2));
}

#[test]
fn a_room_is_pushed_at_most_once_every_two_minutes() {
    let ann = device("@ann:s", 10);
    let mut state = PushState::default();
    let arrive = |state: &mut PushState, event: &str, now| {
        state.arrive(
            ann.clone(),
            room(),
            Arrival::Encrypted {
                event_id: event.to_owned(),
            },
            now,
        );
    };
    arrive(&mut state, "$1", 0);
    assert_eq!(state.take_due(BATCH_DELAY_MS).len(), 1);
    arrive(&mut state, "$2", 20_000);
    arrive(&mut state, "$3", 25_000);
    assert!(state.take_due(20_000 + BATCH_DELAY_MS).is_empty());
    let later = BATCH_DELAY_MS + ACTIVITY_INTERVAL_MS;
    let due = state.take_due(later);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].count, Some(2));
}

#[test]
fn a_mention_from_an_old_client_goes_out_unless_the_sender_reported_it() {
    let ann = device("@ann:s", 10);
    let mut state = PushState::default();
    for event in ["$old", "$new"] {
        state.arrive(
            ann.clone(),
            room(),
            Arrival::Mention {
                event_id: event.to_owned(),
                sender_name: Some("Bob".to_owned()),
                text: Some("hi".to_owned()),
            },
            0,
        );
    }
    state.note_addressed(ROOM, "$new", HashSet::from(["@ann:s".to_owned()]), 100);
    let due = state.take_due(BATCH_DELAY_MS);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].event_id.as_deref(), Some("$old"));
    assert!(matches!(&due[0].text, DeliveryText::Plain(text) if text == "hi"));
}

#[test]
fn invites_go_out_right_away() {
    let ann = device("@ann:s", 10);
    let mut state = PushState::default();
    state.arrive(
        ann,
        room(),
        Arrival::Invite {
            sender_name: Some("Bob".to_owned()),
        },
        0,
    );
    let due = state.take_due(0);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].kind, PushKind::Invite);
}

#[test]
fn senders_are_limited_per_minute() {
    let mut state = PushState::default();
    for _ in 0..HINTS_PER_MINUTE {
        assert!(state.allow_hint("@bob:s", 0));
    }
    assert!(!state.allow_hint("@bob:s", 59_999));
    assert!(state.allow_hint("@ann:s", 59_999));
    assert!(state.allow_hint("@bob:s", 60_000));
}
