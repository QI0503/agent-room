use std::sync::{Arc, Mutex};

use agent_room_application::ports::PortFuture;
use agent_room_bridge::control_plane::push_hints::{
    ControlPlanePushHints, PushHintAnswer, PushHintFailure, PushHintRecipient, PushHintReport,
};
use agent_room_domain::ids::AgentId;
use agent_room_message_crypto_adapter::push_preview::open;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{PushHints, SpokenMessage};

/// 测试向量里那台手机的私钥（`packages/protocol/fixtures/push-preview-v1.json`）。
const PHONE_SECRET: &str = "c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721";

/// 交上来的正文：提示编号和（设备，封存好的正文）。
type Delivered = (String, Vec<(String, String)>);

#[derive(Default)]
struct FakeGateway {
    reports: Mutex<Vec<PushHintReport>>,
    texts: Mutex<Vec<Delivered>>,
    answer: Mutex<Option<PushHintAnswer>>,
}

impl ControlPlanePushHints for FakeGateway {
    fn hint<'a>(
        &'a self,
        report: &'a PushHintReport,
    ) -> PortFuture<'a, Result<PushHintAnswer, PushHintFailure>> {
        self.reports.lock().unwrap().push(report.clone());
        let answer = self.answer.lock().unwrap().clone().unwrap_or_default();
        Box::pin(async move { Ok(answer) })
    }

    fn texts<'a>(
        &'a self,
        _agent_id: AgentId,
        hint_id: &'a str,
        texts: &'a [(String, String)],
    ) -> PortFuture<'a, Result<(), PushHintFailure>> {
        self.texts
            .lock()
            .unwrap()
            .push((hint_id.to_owned(), texts.to_vec()));
        Box::pin(async { Ok(()) })
    }
}

fn phone_secret() -> [u8; 32] {
    let bytes: Vec<u8> = (0..PHONE_SECRET.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&PHONE_SECRET[index..index + 2], 16).unwrap())
        .collect();
    bytes.try_into().unwrap()
}

fn phone_key() -> Vec<u8> {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../../packages/protocol/fixtures/push-preview-v1.json"
    ))
    .unwrap();
    let key = fixture["recipient"]["publicKey"]
        .as_str()
        .expect("测试向量里有手机的公钥");
    URL_SAFE_NO_PAD.decode(key).unwrap()
}

fn spoken(encrypted: bool, mentions: &[&str]) -> SpokenMessage {
    SpokenMessage {
        agent_id: AgentId::from_uuid(Uuid::from_u128(7)),
        room_id: "!room:agentroom.chat".to_owned(),
        event_id: format!("$event-{encrypted}-{}", mentions.len()),
        mentions: mentions.iter().map(|user| (*user).to_owned()).collect(),
        everyone: false,
        reply_to: None,
        text: "  跑完了，看一下  ".to_owned(),
        encrypted,
    }
}

async fn settle(gateway: &FakeGateway, reports: usize) {
    for _ in 0..200 {
        if gateway.reports.lock().unwrap().len() >= reports {
            break;
        }
        tokio::task::yield_now().await;
    }
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn 报完给每台手机封存正文_只有那台手机解得开() {
    let gateway = Arc::new(FakeGateway::default());
    *gateway.answer.lock().unwrap() = Some(PushHintAnswer {
        hint_id: Some("0198b601-77a1-7bb8-83eb-a8fe68c97e51".to_owned()),
        recipients: vec![
            PushHintRecipient {
                device_id: "phone".to_owned(),
                preview_key: phone_key(),
            },
            PushHintRecipient {
                device_id: "broken".to_owned(),
                preview_key: vec![2; 65],
            },
        ],
    });
    let hints = Arc::new(PushHints::new(gateway.clone()));
    hints.report(spoken(false, &["@ann:agentroom.chat"]));
    settle(&gateway, 1).await;

    let reports = gateway.reports.lock().unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].mentions, vec!["@ann:agentroom.chat"]);
    let texts = gateway.texts.lock().unwrap();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].0, "0198b601-77a1-7bb8-83eb-a8fe68c97e51");
    // 公钥不对的那台不带正文。
    assert_eq!(texts[0].1.len(), 1);
    let (device, sealed) = &texts[0].1[0];
    assert_eq!(device, "phone");
    let opened = open(sealed, &phone_secret()).expect("那台手机解得开");
    let plaintext: Value = serde_json::from_slice(&opened).unwrap();
    assert_eq!(
        plaintext,
        json!({ "v": 1, "eventId": reports[0].event_id, "text": "跑完了，看一下" })
    );
}

#[tokio::test]
async fn 不加密的房间里没点名的不报_加密的都报_同一条只报一次() {
    let gateway = Arc::new(FakeGateway::default());
    let hints = Arc::new(PushHints::new(gateway.clone()));
    hints.report(spoken(false, &[]));
    hints.report(spoken(true, &[]));
    hints.report(spoken(true, &[]));
    settle(&gateway, 1).await;
    let reports = gateway.reports.lock().unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].event_id, "$event-true-0");
    // 没有要封存的手机：不交正文。
    assert!(gateway.texts.lock().unwrap().is_empty());
}
