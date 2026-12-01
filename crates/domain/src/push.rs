//! 推送（`specs/ios-app/push.md`）：推送设备登记的几样值、一条消息算“找”谁、通知上的正文怎么截。
//!
//! 服务器在加密房间里看不出一条消息点了谁，“找谁”由发送方报（提到的人、回复的人、@所有人），
//! 这里只照房间里此刻的人把报上来的筛一遍；私聊的对方由服务器自己认。

use std::collections::BTreeMap;

use crate::{DomainError, DomainResult};

/// 预览公钥：65 字节的 P-256 未压缩点（`04` 开头）。在不在曲线上由封存的那一层再验。
pub const PUSH_PREVIEW_KEY_BYTES: usize = 65;
/// 通知上的正文最多多少个字符（含截断时补的“…”）。
pub const PUSH_TEXT_MAX_CHARS: usize = 280;
/// 一次“找你”最多给多少台设备封存正文：APNs 的负载有上限，@所有人也不能拖垮一次请求。
pub const PUSH_HINT_MAX_DEVICES: usize = 50;
/// APNs 设备令牌：十六进制，现在是 64 个字符，苹果说过会变长。
const APNS_TOKEN_MIN_CHARS: usize = 64;
const APNS_TOKEN_MAX_CHARS: usize = 200;
const LOCALE_MAX_CHARS: usize = 35;
const DEVICE_NAME_MAX_CHARS: usize = 64;

/// APNs 的两个环境：Xcode 直接装的调试版用沙盒，TestFlight 和 App Store 的用正式环境。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApnsEnvironment {
    Sandbox,
    Production,
}

impl ApnsEnvironment {
    /// # Errors
    ///
    /// 不是 `sandbox`、`production` 时返回校验错误。
    pub fn parse(value: &str) -> DomainResult<Self> {
        match value {
            "sandbox" => Ok(Self::Sandbox),
            "production" => Ok(Self::Production),
            _ => Err(invalid("apnsEnvironment", "unknown")),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sandbox => "sandbox",
            Self::Production => "production",
        }
    }
}

/// APNs 设备令牌，存成小写十六进制。日志、调试输出里不显示。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ApnsToken(String);

impl ApnsToken {
    /// # Errors
    ///
    /// 不是 64 到 200 个十六进制字符（偶数个）时返回校验错误。
    pub fn parse(value: &str) -> DomainResult<Self> {
        let length = value.len();
        if !(APNS_TOKEN_MIN_CHARS..=APNS_TOKEN_MAX_CHARS).contains(&length)
            || !length.is_multiple_of(2)
            || !value.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(invalid("apnsToken", "hex"));
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for ApnsToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ApnsToken([已隐藏])")
    }
}

/// 手机的预览公钥。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PushPreviewKey([u8; PUSH_PREVIEW_KEY_BYTES]);

impl PushPreviewKey {
    /// # Errors
    ///
    /// 不是 65 字节、不以 `04` 开头时返回校验错误。
    pub fn from_bytes(bytes: &[u8]) -> DomainResult<Self> {
        let bytes: [u8; PUSH_PREVIEW_KEY_BYTES] = bytes
            .try_into()
            .map_err(|_| invalid("previewKey", "length"))?;
        if bytes[0] != 0x04 {
            return Err(invalid("previewKey", "uncompressed"));
        }
        Ok(Self(bytes))
    }

    pub const fn as_bytes(&self) -> &[u8; PUSH_PREVIEW_KEY_BYTES] {
        &self.0
    }
}

impl std::fmt::Debug for PushPreviewKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PushPreviewKey(…)")
    }
}

/// 手机登记的语言，只用来挑通知扩展解不开时那几句字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushLocale(String);

impl PushLocale {
    /// # Errors
    ///
    /// 空的、太长、带字母数字和 `-`、`_` 以外的字符时返回校验错误。
    pub fn parse(value: &str) -> DomainResult<Self> {
        if value.is_empty()
            || value.len() > LOCALE_MAX_CHARS
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(invalid("locale", "format"));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn language(&self) -> PushLanguage {
        if self
            .0
            .get(..2)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("zh"))
        {
            PushLanguage::Chinese
        } else {
            PushLanguage::English
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushLanguage {
    Chinese,
    English,
}

/// 设备名（`iPhone`、`iPad`），给人在设置里认是哪一台。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushDeviceName(String);

impl PushDeviceName {
    /// # Errors
    ///
    /// 去掉首尾空白后是空的、超过 64 个字符、带控制字符时返回校验错误。
    pub fn parse(value: &str) -> DomainResult<Self> {
        let trimmed = value.trim();
        if trimmed.is_empty()
            || trimmed.chars().count() > DEVICE_NAME_MAX_CHARS
            || trimmed.chars().any(char::is_control)
        {
            return Err(invalid("deviceName", "format"));
        }
        Ok(Self(trimmed.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 一条消息为什么算找这个人。同一个人占好几样时取排在前面的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PushReason {
    Direct,
    Mention,
    Reply,
    Everyone,
}

/// 通知是哪一种，写进服务器封存的那一份（`kind`），手机照它拼字。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PushKind {
    Mention,
    Reply,
    Everyone,
    Direct,
    Activity,
    Invite,
}

impl PushKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mention => "mention",
            Self::Reply => "reply",
            Self::Everyone => "everyone",
            Self::Direct => "direct",
            Self::Activity => "activity",
            Self::Invite => "invite",
        }
    }

    /// 找你、邀请会响；合并的别的消息不响。
    pub const fn alerts(self) -> bool {
        !matches!(self, Self::Activity)
    }

    /// 通知扩展解不开时显示的那一句：不带名字和房间。
    pub const fn fallback_body(self, language: PushLanguage) -> &'static str {
        match (self, language) {
            (Self::Activity, PushLanguage::Chinese) => "房间里有新消息",
            (Self::Activity, PushLanguage::English) => "New messages in a room",
            (Self::Invite, PushLanguage::Chinese) => "有人邀请你进房间",
            (Self::Invite, PushLanguage::English) => "You're invited to a room",
            (_, PushLanguage::Chinese) => "有人找你",
            (_, PushLanguage::English) => "Someone is asking for you",
        }
    }
}

impl From<PushReason> for PushKind {
    fn from(reason: PushReason) -> Self {
        match reason {
            PushReason::Direct => Self::Direct,
            PushReason::Mention => Self::Mention,
            PushReason::Reply => Self::Reply,
            PushReason::Everyone => Self::Everyone,
        }
    }
}

/// 发送方报上来的“这条点了谁”，加上服务器自己知道的房间情况。
#[derive(Debug, Clone, Copy)]
pub struct PushAddressing<'a> {
    /// 发送方的 Matrix ID：自己发的不推给自己。
    pub sender: &'a str,
    pub mentions: &'a [String],
    pub everyone: bool,
    pub reply_to: Option<&'a str>,
    /// 私聊的对方（服务器按房间认）；不是私聊时为空。
    pub direct_peer: Option<&'a str>,
    /// 此刻在房间里的人（Matrix ID）。不在这里面的一律不推。
    pub members: &'a [String],
    /// 房间是不是端到端加密的：@所有人只在加密的房间里算（和网页、Bridge 收消息时一样）。
    pub encrypted: bool,
}

/// 照报上来的和房间里此刻的人，算出这条消息找谁、为什么，按 Matrix ID 排好。
///
/// 私聊只算对方。房间里不在的人、发送方自己一律去掉：报的是发送方说的，服务器只信房间里有谁。
pub fn addressed_people(addressing: &PushAddressing<'_>) -> Vec<(String, PushReason)> {
    let mut found: BTreeMap<&str, PushReason> = BTreeMap::new();
    let mut note = |user: &'_ str, reason: PushReason| {
        if user == addressing.sender {
            return;
        }
        let Some(member) = addressing
            .members
            .iter()
            .find(|member| member.as_str() == user)
        else {
            return;
        };
        let entry = found.entry(member.as_str()).or_insert(reason);
        if reason < *entry {
            *entry = reason;
        }
    };
    if let Some(peer) = addressing.direct_peer {
        note(peer, PushReason::Direct);
        return collect(found);
    }
    for mention in addressing.mentions {
        note(mention, PushReason::Mention);
    }
    if let Some(reply_to) = addressing.reply_to {
        note(reply_to, PushReason::Reply);
    }
    if addressing.everyone && addressing.encrypted {
        for member in addressing.members {
            note(member, PushReason::Everyone);
        }
    }
    collect(found)
}

fn collect(found: BTreeMap<&str, PushReason>) -> Vec<(String, PushReason)> {
    found
        .into_iter()
        .map(|(user, reason)| (user.to_owned(), reason))
        .collect()
}

/// 通知上的正文：去掉首尾空白，超过 280 个字符的截到 279 个再补“…”。
pub fn push_text(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= PUSH_TEXT_MAX_CHARS {
        return trimmed.to_owned();
    }
    let mut shortened: String = trimmed.chars().take(PUSH_TEXT_MAX_CHARS - 1).collect();
    shortened.push('…');
    shortened
}

fn invalid(field: &'static str, reason: &'static str) -> DomainError {
    DomainError::Validation { field, reason }
}

#[cfg(test)]
mod tests {
    use super::{
        ApnsEnvironment, ApnsToken, PUSH_TEXT_MAX_CHARS, PushAddressing, PushDeviceName, PushKind,
        PushLanguage, PushLocale, PushPreviewKey, PushReason, addressed_people, push_text,
    };

    fn members(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    fn addressing<'a>(members: &'a [String], mentions: &'a [String]) -> PushAddressing<'a> {
        PushAddressing {
            sender: "@me:s",
            mentions,
            everyone: false,
            reply_to: None,
            direct_peer: None,
            members,
            encrypted: true,
        }
    }

    #[test]
    fn mentions_and_replies_only_count_people_in_the_room() {
        let members = members(&["@me:s", "@ann:s", "@bob:s"]);
        let mentions = members_of(&["@ann:s", "@ghost:s", "@me:s"]);
        let mut wanted = addressing(&members, &mentions);
        wanted.reply_to = Some("@bob:s");
        assert_eq!(
            addressed_people(&wanted),
            vec![
                ("@ann:s".to_owned(), PushReason::Mention),
                ("@bob:s".to_owned(), PushReason::Reply),
            ]
        );
    }

    #[test]
    fn a_mention_wins_over_a_reply_and_everyone() {
        let members = members(&["@me:s", "@ann:s", "@bob:s"]);
        let mentions = members_of(&["@ann:s"]);
        let mut wanted = addressing(&members, &mentions);
        wanted.reply_to = Some("@ann:s");
        wanted.everyone = true;
        assert_eq!(
            addressed_people(&wanted),
            vec![
                ("@ann:s".to_owned(), PushReason::Mention),
                ("@bob:s".to_owned(), PushReason::Everyone),
            ]
        );
    }

    #[test]
    fn everyone_only_counts_in_encrypted_rooms() {
        let members = members(&["@me:s", "@ann:s"]);
        let mut wanted = addressing(&members, &[]);
        wanted.everyone = true;
        wanted.encrypted = false;
        assert!(addressed_people(&wanted).is_empty());
    }

    #[test]
    fn a_direct_session_only_reaches_the_other_party() {
        let members = members(&["@me:s", "@agent:s"]);
        let mentions = members_of(&["@agent:s"]);
        let mut wanted = addressing(&members, &mentions);
        wanted.direct_peer = Some("@agent:s");
        wanted.everyone = true;
        assert_eq!(
            addressed_people(&wanted),
            vec![("@agent:s".to_owned(), PushReason::Direct)]
        );
        wanted.direct_peer = Some("@me:s");
        assert!(addressed_people(&wanted).is_empty());
    }

    #[test]
    fn push_text_cuts_long_text_with_an_ellipsis() {
        assert_eq!(push_text("  hi \n"), "hi");
        let long = "字".repeat(PUSH_TEXT_MAX_CHARS + 5);
        let shortened = push_text(&long);
        assert_eq!(shortened.chars().count(), PUSH_TEXT_MAX_CHARS);
        assert!(shortened.ends_with('…'));
        let exact = "a".repeat(PUSH_TEXT_MAX_CHARS);
        assert_eq!(push_text(&exact), exact);
    }

    #[test]
    fn device_values_are_checked() {
        assert!(
            ApnsToken::parse(&"AB".repeat(32)).is_ok_and(|token| token.as_str() == "ab".repeat(32))
        );
        assert!(ApnsToken::parse(&"ab".repeat(31)).is_err());
        assert!(ApnsToken::parse(&"zz".repeat(32)).is_err());
        assert!(ApnsToken::parse(&format!("{}a", "ab".repeat(32))).is_err());
        assert_eq!(
            ApnsEnvironment::parse("sandbox").ok(),
            Some(ApnsEnvironment::Sandbox)
        );
        assert!(ApnsEnvironment::parse("prod").is_err());
        let mut key = [0_u8; 65];
        key[0] = 4;
        assert!(PushPreviewKey::from_bytes(&key).is_ok());
        assert!(PushPreviewKey::from_bytes(&key[..64]).is_err());
        key[0] = 2;
        assert!(PushPreviewKey::from_bytes(&key).is_err());
        assert_eq!(
            PushLocale::parse("zh-Hans-CN")
                .map(|locale| locale.language())
                .ok(),
            Some(PushLanguage::Chinese)
        );
        assert_eq!(
            PushLocale::parse("en").map(|locale| locale.language()).ok(),
            Some(PushLanguage::English)
        );
        assert!(PushLocale::parse("zh CN").is_err());
        assert_eq!(
            PushDeviceName::parse(" iPhone ")
                .map(|name| name.as_str().to_owned())
                .ok(),
            Some("iPhone".to_owned())
        );
        assert!(PushDeviceName::parse("a\nb").is_err());
        assert!(format!("{:?}", ApnsToken::parse(&"ab".repeat(32))).contains("已隐藏"));
    }

    #[test]
    fn only_activity_is_quiet() {
        assert!(PushKind::Mention.alerts());
        assert!(PushKind::Invite.alerts());
        assert!(!PushKind::Activity.alerts());
        assert_eq!(PushKind::from(PushReason::Direct), PushKind::Direct);
        assert_eq!(
            PushKind::Activity.fallback_body(PushLanguage::Chinese),
            "房间里有新消息"
        );
    }

    fn members_of(ids: &[&str]) -> Vec<String> {
        members(ids)
    }
}
