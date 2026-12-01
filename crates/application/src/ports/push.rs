//! 推送的端口（`specs/ios-app/push.md`）：封存、存设备、认房间和人、替本人在聊天服务器上登记、发到 APNs。

use agent_room_domain::{
    DomainResult,
    ids::{AgentId, PrincipalId, PushDeviceId, PushInstallationId, RoomCatalogId},
    push::{ApnsEnvironment, ApnsToken, PushDeviceName, PushLocale, PushPreviewKey},
    time::UtcMillis,
};
use serde_json::Value;

use super::PortFuture;

/// 封存好的值（`v1.` 加 base64url），只有那台手机解得开。
#[derive(Clone, PartialEq, Eq)]
pub struct SealedPushPreview(String);

/// 封存的值最长多少个字符：明文最多 2 KB，封完再按 base64url 放大。
pub const SEALED_PUSH_PREVIEW_MAX_CHARS: usize = 3200;

impl SealedPushPreview {
    pub const fn new(value: String) -> Self {
        Self(value)
    }

    /// 发送方交上来的：只看样子（`v1.` 开头、base64url、不太长），解不解得开只有手机知道。
    pub fn parse(value: &str) -> Option<Self> {
        let body = value.strip_prefix("v1.")?;
        (value.len() <= SEALED_PUSH_PREVIEW_MAX_CHARS
            && body.len() >= 128
            && body
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'))
        .then(|| Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SealedPushPreview {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SealedPushPreview(…)")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushSealFailure {
    /// 手机的公钥不在曲线上。
    InvalidKey,
    TooLarge,
    Malformed,
    /// 随机源或密码库用不了。
    Unavailable,
}

pub trait PushPreviewSealer: Send + Sync {
    /// 封存给一台手机。
    ///
    /// # Errors
    ///
    /// 公钥不在曲线上、明文太大、随机源用不了时返回错误。
    fn seal(
        &self,
        plaintext: &[u8],
        recipient: &PushPreviewKey,
    ) -> Result<SealedPushPreview, PushSealFailure>;

    /// 房间标签：`thread-id` 和 `apns-collapse-id` 用它，苹果看不出是哪间房。
    fn room_tag(&self, pushkey: &str, matrix_room_id: &str) -> String;

    /// 给一台新设备的 `pushkey`：随机、猜不到。
    ///
    /// # Errors
    ///
    /// 随机源用不了时返回错误。
    fn new_pushkey(&self) -> Result<String, PushSealFailure>;
}

/// 登记或更新一台推送设备。同一个安装编号原来登记在别的账户下的、同一个 APNs 令牌原来登记在别处的，
/// 存的时候一起删掉（见 [`PushDeviceSaved::displaced`]）。
#[derive(Debug, Clone)]
pub struct PushDeviceRegistration {
    /// 这一行还没有时用的 ID；已经有了照旧。
    pub id: PushDeviceId,
    pub principal_id: PrincipalId,
    pub installation_id: PushInstallationId,
    pub app_id: String,
    pub environment: ApnsEnvironment,
    pub token: ApnsToken,
    pub preview_key: PushPreviewKey,
    /// 这一行还没有时用的 `pushkey`；已经有了照旧，Synapse 上的 pusher 不用换。
    pub pushkey: String,
    pub locale: PushLocale,
    pub device_name: Option<PushDeviceName>,
    pub now: UtcMillis,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushDeviceRecord {
    pub id: PushDeviceId,
    pub principal_id: PrincipalId,
    /// 账户的 Matrix ID：替本人登记 pusher、核对房间成员都按它。
    pub matrix_user_id: String,
    pub installation_id: PushInstallationId,
    pub app_id: String,
    pub environment: ApnsEnvironment,
    pub token: ApnsToken,
    pub preview_key: PushPreviewKey,
    pub pushkey: String,
    pub locale: PushLocale,
    pub device_name: Option<PushDeviceName>,
}

#[derive(Debug, Clone)]
pub struct PushDeviceSaved {
    pub device: PushDeviceRecord,
    /// 给这台设备让出来、已经删掉的旧登记：它们在 Synapse 上的 pusher 要删。
    pub displaced: Vec<PushDeviceRecord>,
}

pub trait PushDeviceStore: Send + Sync {
    fn save_push_device(
        &self,
        registration: PushDeviceRegistration,
    ) -> PortFuture<'_, DomainResult<PushDeviceSaved>>;

    /// 本人退出登录时删；回删掉的那一行（没有回 `None`）。
    fn remove_push_device(
        &self,
        principal_id: PrincipalId,
        installation_id: PushInstallationId,
    ) -> PortFuture<'_, DomainResult<Option<PushDeviceRecord>>>;

    /// APNs 说令牌没了时删。
    fn remove_push_device_by_id(&self, id: PushDeviceId) -> PortFuture<'_, DomainResult<()>>;

    /// 这些人（Matrix ID）的推送设备，只算还在用的账户，最多 `limit` 台。
    fn push_devices_for_users<'a>(
        &'a self,
        matrix_user_ids: &'a [String],
        limit: usize,
    ) -> PortFuture<'a, DomainResult<Vec<PushDeviceRecord>>>;

    fn push_device_by_pushkey<'a>(
        &'a self,
        pushkey: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<PushDeviceRecord>>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushRoomKind {
    /// 公共大厅的一个分片。
    Lobby,
    /// 私人房间、公开房间、子房间。
    Room,
    /// 私聊：人和他找的 Agent。
    Direct { person: String, agent: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRoom {
    pub catalog_id: RoomCatalogId,
    pub matrix_room_id: String,
    pub name: String,
    /// 子房间的父房间名。
    pub parent_name: Option<String>,
    pub encrypted: bool,
    pub kind: PushRoomKind,
}

pub trait PushDirectory: Send + Sync {
    /// 按 Matrix 房间 ID 认房间；不是 Agent Room 的房间（或者已经删了）回 `None`。
    fn push_room<'a>(
        &'a self,
        matrix_room_id: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<PushRoom>>>;

    /// 通知上写的名字：人用他的昵称，Agent 用带编号的名字。
    fn push_sender_name<'a>(
        &'a self,
        matrix_user_id: &'a str,
    ) -> PortFuture<'a, DomainResult<Option<String>>>;

    /// 这个 Agent 属于这个账户时回它的 Matrix ID：Bridge 替它报“找你”之前核对。
    fn owned_agent_matrix_user(
        &self,
        principal_id: PrincipalId,
        agent_id: AgentId,
    ) -> PortFuture<'_, DomainResult<Option<String>>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushEventFacts {
    pub sender: String,
    pub origin_server_ts: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct MatrixPusher<'a> {
    pub user_id: &'a str,
    pub app_id: &'a str,
    pub pushkey: &'a str,
    pub gateway_url: &'a str,
    pub lang: &'a str,
    pub device_display_name: &'a str,
}

/// 聊天服务器一时用不了（不通、超时、5xx）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushMatrixUnavailable;

pub trait PushMatrixGateway: Send + Sync {
    /// 以应用服务替 `as_user` 读一条事件；读不到（不在房间、没有这条）回 `None`。
    fn event_facts<'a>(
        &'a self,
        as_user: &'a str,
        matrix_room_id: &'a str,
        event_id: &'a str,
    ) -> PortFuture<'a, Result<Option<PushEventFacts>, PushMatrixUnavailable>>;

    /// 以应用服务替 `as_user` 读房间里此刻已加入的人。
    fn joined_members<'a>(
        &'a self,
        as_user: &'a str,
        matrix_room_id: &'a str,
    ) -> PortFuture<'a, Result<Vec<String>, PushMatrixUnavailable>>;

    /// 替本人读个人工作区（`io.github.rainyflash.agentroom.personal-workspace.v1`），没写过回 `None`。
    fn personal_workspace<'a>(
        &'a self,
        user_id: &'a str,
    ) -> PortFuture<'a, Result<Option<Value>, PushMatrixUnavailable>>;

    fn set_pusher<'a>(
        &'a self,
        pusher: MatrixPusher<'a>,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>>;

    fn remove_pusher<'a>(
        &'a self,
        user_id: &'a str,
        app_id: &'a str,
        pushkey: &'a str,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>>;

    /// 设好“提到我”的推送规则（不加密的房间里点了他名字的消息交给推送网关）。做几遍都一样。
    fn ensure_mention_rule<'a>(
        &'a self,
        user_id: &'a str,
    ) -> PortFuture<'a, Result<(), PushMatrixUnavailable>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApnsUrgency {
    /// 响、弹横幅，`apns-priority: 10`。
    Alert,
    /// 不响，只放进通知中心，`apns-priority: 5`。
    Passive,
}

#[derive(Debug, Clone)]
pub struct ApnsRequest {
    pub token: ApnsToken,
    pub environment: ApnsEnvironment,
    pub urgency: ApnsUrgency,
    pub collapse_id: Option<String>,
    /// 整个负载（`aps` 和 `ar`），不超过 4 KB。
    pub payload: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApnsOutcome {
    Delivered,
    /// 令牌没了（410、`BadDeviceToken`、`Unregistered`）：删掉这台设备。
    Unregistered,
    /// 苹果拒了这一条（负载、主题不对），重试也没用。
    Rejected,
    /// 不通、超时、5xx、钥匙出问题：这一条算没推成。
    Unavailable,
}

pub trait ApnsGateway: Send + Sync {
    fn send<'a>(&'a self, request: &'a ApnsRequest) -> PortFuture<'a, ApnsOutcome>;
}
