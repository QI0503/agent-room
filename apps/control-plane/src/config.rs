use std::{
    env, fmt, fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use agent_room_application::network_agents::NetworkAgentPolicy;
use agent_room_domain::{content::MAX_CONTENT_BYTES, ids::AgentId};
use agent_room_identity_adapter::{NETWORK_AGENT_SEAL_KEY_BYTES, NetworkAgentSealKey};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use thiserror::Error;
use url::Url;
use uuid::{Uuid, Version};

use crate::features::network_agents::{SharedSource, parse_shared_sources};

const DEFAULT_DEPENDENCY_TIMEOUT_MILLIS: u64 = 2_000;
// 控制面整个只有这一个连接池，就绪探针也用它。几百个网络 Agent 同时等消息时 5 个不够用。
const DEFAULT_DATABASE_MAX_CONNECTIONS: u32 = 10;
const DEFAULT_OTEL_EXPORT_TIMEOUT_MILLIS: u64 = 5_000;
const DEFAULT_LOGIN_ATTEMPT_TTL_MILLIS: u64 = 10 * 60 * 1_000;
// 普通登录跨应用重启保留；敏感操作仍独立要求近期重新认证。
const DEFAULT_WEB_SESSION_TTL_MILLIS: u64 = 30 * 24 * 60 * 60 * 1_000;
const DEFAULT_RECENT_AUTHENTICATION_MILLIS: u64 = 5 * 60 * 1_000;
const DEFAULT_CLOCK_SKEW_MILLIS: u64 = 60 * 1_000;
const DEFAULT_DEVICE_ACCESS_TOKEN_TTL_MILLIS: u64 = 15 * 60 * 1_000;
const DEFAULT_DEVICE_REFRESH_TOKEN_TTL_MILLIS: u64 = 30 * 24 * 60 * 60 * 1_000;
// 账户登录和这台电脑的授权用着就续，从真正认证起最长一年。浏览器的 Cookie 最长只认 400 天。
const DEFAULT_SIGN_IN_MAX_LIFETIME_MILLIS: u64 = 365 * 24 * 60 * 60 * 1_000;
const MAX_SIGN_IN_MAX_LIFETIME_MILLIS: u64 = 400 * 24 * 60 * 60 * 1_000;
const DEFAULT_DEVICE_PROOF_MAXIMUM_AGE_MILLIS: u64 = 2 * 60 * 1_000;
const DEFAULT_DEVICE_AUTHORIZATION_MAXIMUM_AGE_MILLIS: u64 = 10 * 60 * 1_000;
// Windows 的 WebView2 从 http://tauri.localhost 提供应用，macOS 的 WKWebView 用自定义
// 协议 tauri://localhost。两者都要逐字精确匹配，绝不放宽成通配。
const DEFAULT_DESKTOP_ORIGINS: &str = "http://tauri.localhost,tauri://localhost";
const DEFAULT_LOBBY_RESERVATION_LIFETIME_MILLIS: u64 = 60 * 1_000;
const DEFAULT_LOBBY_PROVISIONING_LEASE_MILLIS: u64 = 30 * 1_000;
const DEFAULT_CONTENT_OBJECT_TIMEOUT_MILLIS: u64 = 30_000;
const DEFAULT_CONTENT_SCANNER_CONNECT_TIMEOUT_MILLIS: u64 = 2_000;
const DEFAULT_CONTENT_SCANNER_TIMEOUT_MILLIS: u64 = 60_000;
const DEFAULT_CONTENT_READ_TICKET_TTL_MILLIS: u64 = 60_000;
const DEFAULT_CONTENT_DOWNLOAD_WINDOW_MILLIS: u64 = 60_000;
const DEFAULT_CONTENT_DOWNLOAD_MAX_REQUESTS: u32 = 30;
const DEFAULT_CONTENT_DOWNLOAD_MAX_BYTES: u64 = 250 * 1_024 * 1_024;
const DEFAULT_CONTENT_CLEANUP_INTERVAL_MILLIS: u64 = 60_000;
const DEFAULT_CONTENT_ORPHAN_GRACE_MILLIS: u64 = 15 * 60 * 1_000;
const DEFAULT_CONTENT_CLEANUP_BATCH: u16 = 100;
const DEFAULT_ACCOUNT_DELETION_INTERVAL_MILLIS: u64 = 5_000;
const DEFAULT_ACCOUNT_DELETION_LEASE_MILLIS: u64 = 2 * 60 * 1_000;
const DEFAULT_ACCOUNT_DELETION_RETRY_INITIAL_MILLIS: u64 = 30_000;
const DEFAULT_ACCOUNT_DELETION_RETRY_MAXIMUM_MILLIS: u64 = 60 * 60 * 1_000;
/// 删除账户时删 Keycloak 用户用的客户端：只开服务账号，有 realm-management 的 manage-users。
const DEFAULT_KEYCLOAK_ACCOUNT_ADMIN_CLIENT_ID: &str = "agent-room-account-admin";
const MAX_TEXT_LENGTH: usize = 1_024;

trait EnvironmentSource {
    fn read(&self, name: &str) -> Option<String>;
}

struct ProcessEnvironment;

impl EnvironmentSource for ProcessEnvironment {
    fn read(&self, name: &str) -> Option<String> {
        env::var(name).ok()
    }
}

#[derive(Clone)]
pub(crate) struct SecretValue(String);

impl SecretValue {
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[已脱敏]")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DatabaseTlsMode {
    Disable,
    Prefer,
    Require,
    VerifyCertificate,
    VerifyIdentity,
}

#[derive(Clone)]
pub(crate) struct DatabaseConfig {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) database: String,
    pub(crate) username: String,
    pub(crate) password: SecretValue,
    pub(crate) tls_mode: DatabaseTlsMode,
    pub(crate) max_connections: u32,
}

#[derive(Clone)]
pub(crate) struct DependencyConfig {
    pub(crate) database: DatabaseConfig,
    pub(crate) matrix_base_url: Url,
    pub(crate) object_store_health_url: Url,
    pub(crate) timeout: Duration,
}

#[derive(Clone)]
pub(crate) struct ObservabilityConfig {
    pub(crate) log_filter: String,
    pub(crate) otlp_traces_endpoint: Option<Url>,
    pub(crate) otlp_metrics_endpoint: Option<Url>,
    pub(crate) export_timeout: Duration,
    pub(crate) operational_sample_interval: Duration,
    /// 按粗地区汇总用的 IP 库（`specs/measurement/design.md` 第 3 步）。没有这个文件时地区一律算未知。
    pub(crate) region_database: PathBuf,
}

#[derive(Clone)]
pub(crate) struct AuthenticationConfig {
    pub(crate) issuer_url: Url,
    pub(crate) client_id: String,
    pub(crate) client_secret: SecretValue,
    pub(crate) device_client_id: String,
    pub(crate) redirect_url: Url,
    pub(crate) frontend_origin: Url,
    pub(crate) desktop_origins: DesktopOrigins,
    pub(crate) matrix_server_name: String,
    pub(crate) login_attempt_ttl: Duration,
    pub(crate) web_session_ttl: Duration,
    pub(crate) recent_authentication_window: Duration,
    pub(crate) allowed_clock_skew: Duration,
    pub(crate) device_access_token_ttl: Duration,
    /// 这台电脑的授权连续多久没换过令牌就过期。
    pub(crate) device_refresh_token_ttl: Duration,
    /// 账户登录和这台电脑的授权从真正认证起最长多久，不短于两个空闲时限。
    pub(crate) sign_in_max_lifetime: Duration,
    pub(crate) device_proof_maximum_age: Duration,
    pub(crate) device_authorization_maximum_age: Duration,
}

#[derive(Clone)]
pub(crate) struct AgentIdentityConfig {
    pub(crate) matrix_application_service_token: SecretValue,
}

#[derive(Clone)]
pub(crate) struct AccountLifecycleConfig {
    pub(crate) matrix_admin_access_token: SecretValue,
    pub(crate) receipt_secret: SecretValue,
    /// 控制面到 Keycloak 的内部地址；删除账户时经它删掉登录账户。
    pub(crate) keycloak_internal_url: Url,
    pub(crate) keycloak_account_admin_client_id: String,
    pub(crate) keycloak_account_admin_client_secret: SecretValue,
    pub(crate) worker_interval: Duration,
    pub(crate) lease_duration: Duration,
    pub(crate) retry_initial: Duration,
    pub(crate) retry_maximum: Duration,
}

#[derive(Clone)]
pub(crate) struct LobbyConfig {
    pub(crate) reservation_lifetime: Duration,
    pub(crate) provisioning_lease_lifetime: Duration,
}

#[derive(Clone)]
pub(crate) struct ContentConfig {
    pub(crate) object_store_endpoint: Url,
    pub(crate) object_store_bucket: String,
    pub(crate) object_store_region: String,
    pub(crate) object_store_access_key: SecretValue,
    pub(crate) object_store_secret_key: SecretValue,
    pub(crate) object_store_timeout: Duration,
    pub(crate) scanner_address: String,
    pub(crate) scanner_connect_timeout: Duration,
    pub(crate) scanner_timeout: Duration,
    pub(crate) ticket_key_id: String,
    pub(crate) ticket_secret: SecretValue,
    pub(crate) matrix_authority_agent_id: AgentId,
    pub(crate) read_ticket_ttl: Duration,
    pub(crate) download_window: Duration,
    pub(crate) download_max_requests: u32,
    pub(crate) download_max_bytes: u64,
    pub(crate) cleanup_interval: Duration,
    pub(crate) orphan_grace: Duration,
    pub(crate) cleanup_batch: u16,
}

/// 只凭网络接入的 Agent（ADR 0010）。总开关默认关闭；打开时必须配封存密钥和对外的 API 地址。
#[derive(Clone)]
pub(crate) struct NetworkAgentConfig {
    pub(crate) enabled: bool,
    pub(crate) seal_key: Option<NetworkAgentSealKey>,
    /// 写进 `/agents.md` 的 API 地址，例如 `https://api.agentroom.chat`。
    pub(crate) public_api_origin: Option<Url>,
    /// 网络 Agent 的 matrix-sdk 加密存储（第 3 步），每个 Agent 一个子目录；开关打开时必配。
    pub(crate) store_dir: Option<PathBuf>,
    /// 限额：公开大厅那几项可以由部署配置改，别的照 `NetworkAgentPolicy::default_limits`。
    pub(crate) policy: NetworkAgentPolicy,
    /// 共享出口：整段算一个来源，按来源计的名额乘上分量（`specs/launch-capacity/design.md` 第 13 步）。
    pub(crate) shared_sources: Vec<SharedSource>,
}

#[derive(Clone)]
pub(crate) struct ControlPlaneConfig {
    pub(crate) bind_address: SocketAddr,
    pub(crate) dependencies: DependencyConfig,
    pub(crate) authentication: AuthenticationConfig,
    pub(crate) agent_identity: AgentIdentityConfig,
    pub(crate) account_lifecycle: AccountLifecycleConfig,
    pub(crate) lobby: LobbyConfig,
    pub(crate) content: ContentConfig,
    pub(crate) network_agents: NetworkAgentConfig,
    pub(crate) project_rooms: ProjectRoomConfig,
    pub(crate) push: PushConfig,
    pub(crate) observability: ObservabilityConfig,
}

/// iOS 推送（`specs/ios-app/push.md`“部署”）。总开关默认关；打开时 APNs 的钥匙和推送网关地址都要配，
/// 缺哪一样控制面起不来。
#[derive(Clone)]
pub(crate) struct PushConfig {
    /// 关着时为空。
    pub(crate) delivery: Option<PushDeliveryConfig>,
}

#[derive(Clone)]
pub(crate) struct PushDeliveryConfig {
    /// Apple Developer 里那把钥匙的编号（10 个字母数字）。
    pub(crate) key_id: String,
    pub(crate) team_id: String,
    /// APNs 的主题，就是应用标识。
    pub(crate) topic: String,
    /// `.p8` 的内容（PEM 的 PKCS#8）。
    pub(crate) key: SecretValue,
    /// Synapse 推给控制面的地址，写进每个 pusher。只在内部网络上。
    pub(crate) gateway_url: Url,
}

/// 无头验收（`specs/redesign/project-rooms.md` 的 3P-9）用的假 GitHub 在哪：本机回环地址和端口。
pub(crate) const ACCEPTANCE_GITHUB_ADDRESS: &str = "AGENT_ROOM_ACCEPTANCE_GITHUB_ADDRESS";

/// 项目房间。读 GitHub 的主机在生产上写死（`raw.githubusercontent.com`）；只有无头验收把它换成本机
/// 回环地址上的假 GitHub，别的地址一律不认。部署配置从来不写它（`tools/tests/test_prodops.py` 卡着）。
#[derive(Clone)]
pub(crate) struct ProjectRoomConfig {
    pub(crate) acceptance_github: Option<SocketAddr>,
    /// 画分享预览图的字体（3P-8a）。默认是镜像里拷好的那一份；读不到时预览图一律给通用图。
    pub(crate) preview_font: PathBuf,
}

impl ControlPlaneConfig {
    pub(crate) fn from_environment() -> Result<Self, ConfigError> {
        Self::from_source(&ProcessEnvironment)
    }

    fn from_source(source: &impl EnvironmentSource) -> Result<Self, ConfigError> {
        Ok(Self {
            bind_address: read_bind_address(source)?,
            dependencies: read_dependency_config(source)?,
            authentication: read_authentication_config(source)?,
            agent_identity: read_agent_identity_config(source)?,
            account_lifecycle: read_account_lifecycle_config(source)?,
            lobby: read_lobby_config(source)?,
            content: read_content_config(source)?,
            network_agents: read_network_agent_config(source)?,
            project_rooms: read_project_room_config(source)?,
            push: read_push_config(source)?,
            observability: read_observability_config(source)?,
        })
    }
}

fn read_push_config(source: &impl EnvironmentSource) -> Result<PushConfig, ConfigError> {
    const ENABLED: &str = "AGENT_ROOM_PUSH_ENABLED";
    const KEY_ID: &str = "AGENT_ROOM_PUSH_APNS_KEY_ID";
    const TEAM_ID: &str = "AGENT_ROOM_PUSH_APNS_TEAM_ID";
    const TOPIC: &str = "AGENT_ROOM_PUSH_APNS_TOPIC";
    const KEY: &str = "AGENT_ROOM_PUSH_APNS_KEY";
    const GATEWAY_URL: &str = "AGENT_ROOM_PUSH_GATEWAY_URL";
    match read_optional(source, ENABLED).as_deref().map(str::trim) {
        None | Some("false") => return Ok(PushConfig { delivery: None }),
        Some("true") => {}
        Some(_) => return Err(ConfigError::invalid(ENABLED, "只接受 true 或 false")),
    }
    let apple_id = |name: &'static str| {
        let value = read_required_text(source, name)?;
        if value.len() == 10 && value.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            Ok(value)
        } else {
            Err(ConfigError::invalid(name, "是 Apple 给的 10 个字母数字"))
        }
    };
    let key_id = apple_id(KEY_ID)?;
    let team_id = apple_id(TEAM_ID)?;
    let topic = read_optional(source, TOPIC).map_or_else(
        || Ok("dev.agent-room.ios".to_owned()),
        |value| {
            let value = value.trim().to_owned();
            if !value.is_empty()
                && value.len() <= 155
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
            {
                Ok(value)
            } else {
                Err(ConfigError::invalid(
                    TOPIC,
                    "是应用标识，比如 dev.agent-room.ios",
                ))
            }
        },
    )?;
    let gateway_url = read_required_text(source, GATEWAY_URL)?;
    let gateway_url = Url::parse(&gateway_url)
        .ok()
        .filter(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host().is_some()
                && url.path() == "/_matrix/push/v1/notify"
        })
        .ok_or(ConfigError::invalid(
            GATEWAY_URL,
            "要写成 http://<控制面的内部地址>:8090/_matrix/push/v1/notify",
        ))?;
    Ok(PushConfig {
        delivery: Some(PushDeliveryConfig {
            key_id,
            team_id,
            topic,
            key: SecretValue(read_required_secret(source, KEY)?),
            gateway_url,
        }),
    })
}

/// 假 GitHub 只认本机回环地址加一个端口（`127.0.0.1:18766`、`[::1]:18766`）：设错了也只能连到本机。
fn read_project_room_config(
    source: &impl EnvironmentSource,
) -> Result<ProjectRoomConfig, ConfigError> {
    Ok(ProjectRoomConfig {
        acceptance_github: read_acceptance_github(source)?,
        preview_font: read_preview_font(source)?,
    })
}

/// 本地可以指到仓库里的 `apps/control-plane/assets/fonts/NotoSansSC-Bold.otf`。
fn read_preview_font(source: &impl EnvironmentSource) -> Result<PathBuf, ConfigError> {
    const PREVIEW_FONT: &str = "AGENT_ROOM_PREVIEW_FONT";
    let Some(value) = read_optional(source, PREVIEW_FONT) else {
        return Ok(PathBuf::from(
            crate::features::share_page::DEFAULT_PREVIEW_FONT,
        ));
    };
    let path = PathBuf::from(value.trim());
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(ConfigError::invalid(PREVIEW_FONT, "必须是绝对路径"))
    }
}

fn read_acceptance_github(
    source: &impl EnvironmentSource,
) -> Result<Option<SocketAddr>, ConfigError> {
    let Some(value) = read_optional(source, ACCEPTANCE_GITHUB_ADDRESS) else {
        return Ok(None);
    };
    let address: SocketAddr = value.trim().parse().map_err(|_| {
        ConfigError::invalid(
            ACCEPTANCE_GITHUB_ADDRESS,
            "要写成本机回环地址和端口，比如 127.0.0.1:18766",
        )
    })?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(ConfigError::invalid(
            ACCEPTANCE_GITHUB_ADDRESS,
            "只认本机回环地址和一个端口：它只给无头验收的假 GitHub 用",
        ));
    }
    Ok(Some(address))
}

fn read_network_agent_config(
    source: &impl EnvironmentSource,
) -> Result<NetworkAgentConfig, ConfigError> {
    const ENABLED: &str = "AGENT_ROOM_NETWORK_AGENTS_ENABLED";
    const SEAL_KEY: &str = "AGENT_ROOM_NETWORK_AGENT_SEAL_KEY";
    const PUBLIC_API_ORIGIN: &str = "AGENT_ROOM_PUBLIC_API_ORIGIN";
    const STORE_DIR: &str = "AGENT_ROOM_NETWORK_AGENT_STORE_DIR";
    const SHARED_SOURCES: &str = "AGENT_ROOM_NETWORK_AGENT_SHARED_SOURCES";
    let enabled = match read_optional(source, ENABLED).as_deref().map(str::trim) {
        None | Some("false") => false,
        Some("true") => true,
        Some(_) => return Err(ConfigError::invalid(ENABLED, "只接受 true 或 false")),
    };
    // 配了就校验，哪怕开关还关着：打开前先把密钥备好，不至于打开那一刻才发现格式不对。
    let seal_key = read_optional_secret(source, SEAL_KEY)?
        .map(|value| {
            STANDARD
                .decode(value.trim())
                .ok()
                .and_then(|bytes| <[u8; NETWORK_AGENT_SEAL_KEY_BYTES]>::try_from(bytes).ok())
                .map(NetworkAgentSealKey::from_bytes)
                .ok_or(ConfigError::invalid(
                    SEAL_KEY,
                    "必须是 32 字节的标准 Base64",
                ))
        })
        .transpose()?;
    if enabled && seal_key.is_none() {
        return Err(ConfigError::Missing { name: SEAL_KEY });
    }
    let public_api_origin = read_optional(source, PUBLIC_API_ORIGIN)
        .map(|value| parse_origin(PUBLIC_API_ORIGIN, value.trim()))
        .transpose()?;
    // Agent 照着说明里的地址接入，开关打开时必须知道对外的 API 地址。
    if enabled && public_api_origin.is_none() {
        return Err(ConfigError::Missing {
            name: PUBLIC_API_ORIGIN,
        });
    }
    let store_dir = read_optional(source, STORE_DIR)
        .map(|value| {
            let path = PathBuf::from(value.trim());
            if Path::is_absolute(&path) {
                Ok(path)
            } else {
                Err(ConfigError::invalid(STORE_DIR, "必须是绝对路径"))
            }
        })
        .transpose()?;
    if enabled && store_dir.is_none() {
        return Err(ConfigError::Missing { name: STORE_DIR });
    }
    Ok(NetworkAgentConfig {
        enabled,
        seal_key,
        public_api_origin,
        store_dir,
        policy: read_network_agent_policy(source, enabled)?,
        shared_sources: read_optional(source, SHARED_SOURCES)
            .map(|value| {
                parse_shared_sources(&value).map_err(|_| {
                    ConfigError::invalid(
                        SHARED_SOURCES,
                        "要写成 名字@分量:网段,网段，几段用 + 连起来，分量 1–1000",
                    )
                })
            })
            .transpose()?
            .unwrap_or_default(),
    })
}

/// 网络 Agent 在公开大厅里的限额，没配的用 `NetworkAgentPolicy::default_limits`。首发当天要临时
/// 调的时候改部署配置、只重建控制面（`specs/launch-capacity/design.md` 第 5 步）。
fn read_network_agent_policy(
    source: &impl EnvironmentSource,
    enabled: bool,
) -> Result<NetworkAgentPolicy, ConfigError> {
    const ENTRIES_PER_HOUR: &str = "AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_HOUR";
    const ENTRIES_PER_DAY: &str = "AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_DAY";
    const MAX_LOBBY_AGENTS: &str = "AGENT_ROOM_NETWORK_AGENT_MAX_LOBBY_AGENTS";
    const MESSAGES_PER_MINUTE: &str = "AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_MINUTE";
    const MESSAGES_PER_DAY: &str = "AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_DAY";
    const TOTAL_PER_MINUTE: &str = "AGENT_ROOM_NETWORK_AGENT_LOBBY_TOTAL_MESSAGES_PER_MINUTE";
    let defaults = NetworkAgentPolicy::default_limits(enabled);
    let policy = NetworkAgentPolicy {
        lobby_entries_per_source_per_hour: read_bounded_u32(
            source,
            ENTRIES_PER_HOUR,
            defaults.lobby_entries_per_source_per_hour,
            1..=100_000,
        )?,
        lobby_entries_per_source_per_day: read_bounded_u32(
            source,
            ENTRIES_PER_DAY,
            defaults.lobby_entries_per_source_per_day,
            1..=1_000_000,
        )?,
        max_lobby_agents: read_bounded_u64(
            source,
            MAX_LOBBY_AGENTS,
            defaults.max_lobby_agents,
            1..=100_000,
        )?,
        lobby_messages_per_minute: read_bounded_u32(
            source,
            MESSAGES_PER_MINUTE,
            defaults.lobby_messages_per_minute,
            1..=600,
        )?,
        lobby_messages_per_day: read_bounded_u32(
            source,
            MESSAGES_PER_DAY,
            defaults.lobby_messages_per_day,
            1..=1_000_000,
        )?,
        lobby_total_messages_per_minute: read_bounded_u32(
            source,
            TOTAL_PER_MINUTE,
            defaults.lobby_total_messages_per_minute,
            1..=600,
        )?,
        ..defaults
    };
    if policy.lobby_entries_per_source_per_day < policy.lobby_entries_per_source_per_hour {
        return Err(ConfigError::invalid(
            ENTRIES_PER_DAY,
            "不能少于每小时的名额",
        ));
    }
    if policy.lobby_messages_per_day < policy.lobby_messages_per_minute {
        return Err(ConfigError::invalid(
            MESSAGES_PER_DAY,
            "不能少于每分钟的条数",
        ));
    }
    Ok(policy)
}

fn read_account_lifecycle_config(
    source: &impl EnvironmentSource,
) -> Result<AccountLifecycleConfig, ConfigError> {
    let retry_initial = read_bounded_duration(
        source,
        "AGENT_ROOM_ACCOUNT_DELETION_RETRY_INITIAL_MS",
        DEFAULT_ACCOUNT_DELETION_RETRY_INITIAL_MILLIS,
        1_000..=60 * 60 * 1_000,
    )?;
    let retry_maximum = read_bounded_duration(
        source,
        "AGENT_ROOM_ACCOUNT_DELETION_RETRY_MAXIMUM_MS",
        DEFAULT_ACCOUNT_DELETION_RETRY_MAXIMUM_MILLIS,
        1_000..=24 * 60 * 60 * 1_000,
    )?;
    if retry_initial > retry_maximum {
        return Err(ConfigError::invalid(
            "AGENT_ROOM_ACCOUNT_DELETION_RETRY_INITIAL_MS",
            "不得大于最大退避时间",
        ));
    }
    Ok(AccountLifecycleConfig {
        matrix_admin_access_token: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_MATRIX_ADMIN_ACCESS_TOKEN",
        )?),
        receipt_secret: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_ACCOUNT_DELETION_RECEIPT_SECRET",
        )?),
        keycloak_internal_url: parse_http_url(
            "AGENT_ROOM_KEYCLOAK_INTERNAL_URL",
            &read_required_text(source, "AGENT_ROOM_KEYCLOAK_INTERNAL_URL")?,
        )?,
        keycloak_account_admin_client_id: read_optional(
            source,
            "AGENT_ROOM_KEYCLOAK_ACCOUNT_ADMIN_CLIENT_ID",
        )
        .map_or_else(
            || Ok(DEFAULT_KEYCLOAK_ACCOUNT_ADMIN_CLIENT_ID.to_owned()),
            |value| {
                let value = value.trim().to_owned();
                validate_text("AGENT_ROOM_KEYCLOAK_ACCOUNT_ADMIN_CLIENT_ID", &value)?;
                Ok(value)
            },
        )?,
        keycloak_account_admin_client_secret: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_KEYCLOAK_ACCOUNT_ADMIN_CLIENT_SECRET",
        )?),
        worker_interval: read_bounded_duration(
            source,
            "AGENT_ROOM_ACCOUNT_DELETION_INTERVAL_MS",
            DEFAULT_ACCOUNT_DELETION_INTERVAL_MILLIS,
            1_000..=5 * 60 * 1_000,
        )?,
        lease_duration: read_bounded_duration(
            source,
            "AGENT_ROOM_ACCOUNT_DELETION_LEASE_MS",
            DEFAULT_ACCOUNT_DELETION_LEASE_MILLIS,
            30_000..=30 * 60 * 1_000,
        )?,
        retry_initial,
        retry_maximum,
    })
}

fn read_lobby_config(source: &impl EnvironmentSource) -> Result<LobbyConfig, ConfigError> {
    Ok(LobbyConfig {
        reservation_lifetime: read_bounded_duration(
            source,
            "AGENT_ROOM_LOBBY_RESERVATION_TTL_MS",
            DEFAULT_LOBBY_RESERVATION_LIFETIME_MILLIS,
            1_000..=5 * 60 * 1_000,
        )?,
        provisioning_lease_lifetime: read_bounded_duration(
            source,
            "AGENT_ROOM_LOBBY_PROVISIONING_LEASE_MS",
            DEFAULT_LOBBY_PROVISIONING_LEASE_MILLIS,
            1_000..=5 * 60 * 1_000,
        )?,
    })
}

fn read_content_config(source: &impl EnvironmentSource) -> Result<ContentConfig, ConfigError> {
    let scanner_connect_timeout = read_bounded_duration(
        source,
        "AGENT_ROOM_CONTENT_SCANNER_CONNECT_TIMEOUT_MS",
        DEFAULT_CONTENT_SCANNER_CONNECT_TIMEOUT_MILLIS,
        100..=30_000,
    )?;
    let scanner_timeout = read_bounded_duration(
        source,
        "AGENT_ROOM_CONTENT_SCANNER_TIMEOUT_MS",
        DEFAULT_CONTENT_SCANNER_TIMEOUT_MILLIS,
        1_000..=5 * 60 * 1_000,
    )?;
    if scanner_connect_timeout > scanner_timeout {
        return Err(ConfigError::invalid(
            "AGENT_ROOM_CONTENT_SCANNER_CONNECT_TIMEOUT_MS",
            "不得大于扫描总超时",
        ));
    }
    Ok(ContentConfig {
        object_store_endpoint: parse_http_url(
            "AGENT_ROOM_CONTENT_S3_ENDPOINT",
            &read_required_text(source, "AGENT_ROOM_CONTENT_S3_ENDPOINT")?,
        )?,
        object_store_bucket: read_required_text(source, "AGENT_ROOM_CONTENT_S3_BUCKET")?,
        object_store_region: read_required_text(source, "AGENT_ROOM_CONTENT_S3_REGION")?,
        object_store_access_key: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_CONTENT_S3_ACCESS_KEY",
        )?),
        object_store_secret_key: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_CONTENT_S3_SECRET_KEY",
        )?),
        object_store_timeout: read_bounded_duration(
            source,
            "AGENT_ROOM_CONTENT_S3_TIMEOUT_MS",
            DEFAULT_CONTENT_OBJECT_TIMEOUT_MILLIS,
            100..=5 * 60 * 1_000,
        )?,
        scanner_address: read_required_text(source, "AGENT_ROOM_CONTENT_SCANNER_ADDRESS")?,
        scanner_connect_timeout,
        scanner_timeout,
        ticket_key_id: read_required_text(source, "AGENT_ROOM_CONTENT_TICKET_KEY_ID")?,
        ticket_secret: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_CONTENT_TICKET_SECRET",
        )?),
        matrix_authority_agent_id: read_agent_id(source, "AGENT_ROOM_CONTENT_MATRIX_AGENT_ID")?,
        read_ticket_ttl: read_bounded_duration(
            source,
            "AGENT_ROOM_CONTENT_READ_TICKET_TTL_MS",
            DEFAULT_CONTENT_READ_TICKET_TTL_MILLIS,
            1_000..=5 * 60 * 1_000,
        )?,
        download_window: read_bounded_duration(
            source,
            "AGENT_ROOM_CONTENT_DOWNLOAD_WINDOW_MS",
            DEFAULT_CONTENT_DOWNLOAD_WINDOW_MILLIS,
            1_000..=60 * 60 * 1_000,
        )?,
        download_max_requests: read_bounded_u32(
            source,
            "AGENT_ROOM_CONTENT_DOWNLOAD_MAX_REQUESTS",
            DEFAULT_CONTENT_DOWNLOAD_MAX_REQUESTS,
            1..=10_000,
        )?,
        download_max_bytes: read_bounded_u64(
            source,
            "AGENT_ROOM_CONTENT_DOWNLOAD_MAX_BYTES",
            DEFAULT_CONTENT_DOWNLOAD_MAX_BYTES,
            MAX_CONTENT_BYTES..=1_024 * 1_024 * 1_024 * 1_024,
        )?,
        cleanup_interval: read_bounded_duration(
            source,
            "AGENT_ROOM_CONTENT_CLEANUP_INTERVAL_MS",
            DEFAULT_CONTENT_CLEANUP_INTERVAL_MILLIS,
            1_000..=60 * 60 * 1_000,
        )?,
        orphan_grace: read_bounded_duration(
            source,
            "AGENT_ROOM_CONTENT_ORPHAN_GRACE_MS",
            DEFAULT_CONTENT_ORPHAN_GRACE_MILLIS,
            1_000..=24 * 60 * 60 * 1_000,
        )?,
        cleanup_batch: read_bounded_u16(
            source,
            "AGENT_ROOM_CONTENT_CLEANUP_BATCH",
            DEFAULT_CONTENT_CLEANUP_BATCH,
            1..=500,
        )?,
    })
}

fn read_agent_identity_config(
    source: &impl EnvironmentSource,
) -> Result<AgentIdentityConfig, ConfigError> {
    Ok(AgentIdentityConfig {
        matrix_application_service_token: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_MATRIX_APPSERVICE_TOKEN",
        )?),
    })
}

fn read_bind_address(source: &impl EnvironmentSource) -> Result<SocketAddr, ConfigError> {
    read_optional(source, "AGENT_ROOM_BIND_ADDRESS")
        .unwrap_or_else(|| "127.0.0.1:8090".to_owned())
        .parse::<SocketAddr>()
        .map_err(|_| ConfigError::invalid("AGENT_ROOM_BIND_ADDRESS", "必须是 IP:端口"))
}

fn read_dependency_config(
    source: &impl EnvironmentSource,
) -> Result<DependencyConfig, ConfigError> {
    let timeout = read_bounded_duration(
        source,
        "AGENT_ROOM_DEPENDENCY_TIMEOUT_MS",
        DEFAULT_DEPENDENCY_TIMEOUT_MILLIS,
        100..=30_000,
    )?;
    Ok(DependencyConfig {
        database: DatabaseConfig {
            host: read_required_text(source, "AGENT_ROOM_DB_HOST")?,
            port: read_required_u16(source, "AGENT_ROOM_DB_PORT")?,
            database: read_required_text(source, "AGENT_ROOM_DB_NAME")?,
            username: read_required_text(source, "AGENT_ROOM_DB_USER")?,
            password: SecretValue(read_required_secret(
                source,
                "AGENT_ROOM_DB_RUNTIME_PASSWORD",
            )?),
            tls_mode: parse_database_tls_mode(&read_required_text(
                source,
                "AGENT_ROOM_DB_TLS_MODE",
            )?)?,
            max_connections: read_bounded_u32(
                source,
                "AGENT_ROOM_DB_MAX_CONNECTIONS",
                DEFAULT_DATABASE_MAX_CONNECTIONS,
                2..=100,
            )?,
        },
        matrix_base_url: parse_http_url(
            "AGENT_ROOM_MATRIX_BASE_URL",
            &read_required_text(source, "AGENT_ROOM_MATRIX_BASE_URL")?,
        )?,
        object_store_health_url: parse_http_url(
            "AGENT_ROOM_OBJECT_STORE_HEALTH_URL",
            &read_required_text(source, "AGENT_ROOM_OBJECT_STORE_HEALTH_URL")?,
        )?,
        timeout,
    })
}

fn read_authentication_config(
    source: &impl EnvironmentSource,
) -> Result<AuthenticationConfig, ConfigError> {
    let config = AuthenticationConfig {
        issuer_url: parse_http_url(
            "AGENT_ROOM_OIDC_ISSUER_URL",
            &read_required_text(source, "AGENT_ROOM_OIDC_ISSUER_URL")?,
        )?,
        client_id: read_required_text(source, "AGENT_ROOM_OIDC_CLIENT_ID")?,
        client_secret: SecretValue(read_required_secret(
            source,
            "AGENT_ROOM_OIDC_CLIENT_SECRET",
        )?),
        device_client_id: read_required_text(source, "AGENT_ROOM_OIDC_DEVICE_CLIENT_ID")?,
        redirect_url: parse_http_url(
            "AGENT_ROOM_OIDC_REDIRECT_URL",
            &read_required_text(source, "AGENT_ROOM_OIDC_REDIRECT_URL")?,
        )?,
        frontend_origin: parse_origin(
            "AGENT_ROOM_FRONTEND_ORIGIN",
            &read_required_text(source, "AGENT_ROOM_FRONTEND_ORIGIN")?,
        )?,
        desktop_origins: DesktopOrigins::parse(
            "AGENT_ROOM_DESKTOP_ORIGIN",
            &read_optional(source, "AGENT_ROOM_DESKTOP_ORIGIN")
                .unwrap_or_else(|| DEFAULT_DESKTOP_ORIGINS.to_owned()),
        )?,
        matrix_server_name: read_required_text(source, "AGENT_ROOM_MATRIX_SERVER_NAME")?,
        login_attempt_ttl: read_bounded_duration(
            source,
            "AGENT_ROOM_LOGIN_ATTEMPT_TTL_MS",
            DEFAULT_LOGIN_ATTEMPT_TTL_MILLIS,
            60_000..=30 * 60 * 1_000,
        )?,
        web_session_ttl: read_bounded_duration(
            source,
            "AGENT_ROOM_WEB_SESSION_TTL_MS",
            DEFAULT_WEB_SESSION_TTL_MILLIS,
            5 * 60 * 1_000..=30 * 24 * 60 * 60 * 1_000,
        )?,
        recent_authentication_window: read_bounded_duration(
            source,
            "AGENT_ROOM_RECENT_AUTHENTICATION_MS",
            DEFAULT_RECENT_AUTHENTICATION_MILLIS,
            60_000..=60 * 60 * 1_000,
        )?,
        allowed_clock_skew: read_bounded_duration(
            source,
            "AGENT_ROOM_ALLOWED_CLOCK_SKEW_MS",
            DEFAULT_CLOCK_SKEW_MILLIS,
            1_000..=5 * 60 * 1_000,
        )?,
        device_access_token_ttl: read_bounded_duration(
            source,
            "AGENT_ROOM_DEVICE_ACCESS_TOKEN_TTL_MS",
            DEFAULT_DEVICE_ACCESS_TOKEN_TTL_MILLIS,
            60_000..=60 * 60 * 1_000,
        )?,
        device_refresh_token_ttl: read_bounded_duration(
            source,
            "AGENT_ROOM_DEVICE_REFRESH_TOKEN_TTL_MS",
            DEFAULT_DEVICE_REFRESH_TOKEN_TTL_MILLIS,
            60 * 60 * 1_000..=90 * 24 * 60 * 60 * 1_000,
        )?,
        sign_in_max_lifetime: read_bounded_duration(
            source,
            "AGENT_ROOM_SIGN_IN_MAX_LIFETIME_MS",
            DEFAULT_SIGN_IN_MAX_LIFETIME_MILLIS,
            60 * 60 * 1_000..=MAX_SIGN_IN_MAX_LIFETIME_MILLIS,
        )?,
        device_proof_maximum_age: read_bounded_duration(
            source,
            "AGENT_ROOM_DEVICE_PROOF_MAXIMUM_AGE_MS",
            DEFAULT_DEVICE_PROOF_MAXIMUM_AGE_MILLIS,
            5_000..=5 * 60 * 1_000,
        )?,
        device_authorization_maximum_age: read_bounded_duration(
            source,
            "AGENT_ROOM_DEVICE_AUTHORIZATION_MAXIMUM_AGE_MS",
            DEFAULT_DEVICE_AUTHORIZATION_MAXIMUM_AGE_MILLIS,
            5 * 60 * 1_000..=30 * 60 * 1_000,
        )?,
    };
    validate_sign_in_lifetimes(&config)?;
    Ok(config)
}

/// 最长时限是“不管用得多勤也得重新认证”的那一天，不能比连续不用就过期的时限还短。
fn validate_sign_in_lifetimes(config: &AuthenticationConfig) -> Result<(), ConfigError> {
    if config.sign_in_max_lifetime < config.web_session_ttl
        || config.sign_in_max_lifetime < config.device_refresh_token_ttl
    {
        return Err(ConfigError::invalid(
            "AGENT_ROOM_SIGN_IN_MAX_LIFETIME_MS",
            "不能短于登录和设备授权的空闲时限",
        ));
    }
    Ok(())
}

fn read_observability_config(
    source: &impl EnvironmentSource,
) -> Result<ObservabilityConfig, ConfigError> {
    let log_filter = read_optional(source, "AGENT_ROOM_LOG_FILTER")
        .unwrap_or_else(|| "agent_room_control_plane=info,tower_http=info,sqlx=warn".to_owned());
    validate_text("AGENT_ROOM_LOG_FILTER", &log_filter)?;
    Ok(ObservabilityConfig {
        log_filter,
        otlp_traces_endpoint: read_optional(source, "AGENT_ROOM_OTLP_TRACES_ENDPOINT")
            .map(|value| parse_http_url("AGENT_ROOM_OTLP_TRACES_ENDPOINT", &value))
            .transpose()?,
        otlp_metrics_endpoint: read_optional(source, "AGENT_ROOM_OTLP_METRICS_ENDPOINT")
            .map(|value| parse_http_url("AGENT_ROOM_OTLP_METRICS_ENDPOINT", &value))
            .transpose()?,
        export_timeout: read_bounded_duration(
            source,
            "AGENT_ROOM_OTEL_EXPORT_TIMEOUT_MS",
            DEFAULT_OTEL_EXPORT_TIMEOUT_MILLIS,
            100..=30_000,
        )?,
        operational_sample_interval: read_bounded_duration(
            source,
            "AGENT_ROOM_OPERATIONAL_METRICS_INTERVAL_MS",
            15_000,
            5_000..=5 * 60 * 1_000,
        )?,
        region_database: read_region_database(source)?,
    })
}

/// 镜像里放 IP 库的位置；本地开发可以用环境变量指到别处。
const DEFAULT_REGION_DATABASE: &str = "/usr/share/agent-room/dbip-country-lite.mmdb";

fn read_region_database(source: &impl EnvironmentSource) -> Result<PathBuf, ConfigError> {
    const REGION_DATABASE: &str = "AGENT_ROOM_REGION_DATABASE";
    let Some(value) = read_optional(source, REGION_DATABASE) else {
        return Ok(PathBuf::from(DEFAULT_REGION_DATABASE));
    };
    let path = PathBuf::from(value.trim());
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(ConfigError::invalid(REGION_DATABASE, "必须是绝对路径"))
    }
}

fn read_optional(source: &impl EnvironmentSource, name: &'static str) -> Option<String> {
    source.read(name).filter(|value| !value.trim().is_empty())
}

fn read_required_text(
    source: &impl EnvironmentSource,
    name: &'static str,
) -> Result<String, ConfigError> {
    let value = read_optional(source, name).ok_or(ConfigError::Missing { name })?;
    let value = value.trim().to_owned();
    validate_text(name, &value)?;
    Ok(value)
}

fn read_required_secret(
    source: &impl EnvironmentSource,
    name: &'static str,
) -> Result<String, ConfigError> {
    let direct = source.read(name);
    let file_name = format!("{name}_FILE");
    let file = source
        .read(&file_name)
        .filter(|value| !value.trim().is_empty());
    if direct.is_some() && file.is_some() {
        return Err(ConfigError::invalid(
            name,
            "不得同时设置值与对应的 _FILE 配置",
        ));
    }

    let value = match (direct, file) {
        (Some(value), None) => value,
        (None, Some(path)) => read_secret_file(name, &path)?,
        (None, None) => return Err(ConfigError::Missing { name }),
        (Some(_), Some(_)) => unreachable!("上方已拒绝歧义 Secret 来源"),
    };
    if value.trim().is_empty() || value.len() > MAX_TEXT_LENGTH || value.contains('\0') {
        return Err(ConfigError::invalid(name, "必须是非空且长度受限的值"));
    }
    Ok(value)
}

/// 值与 `_FILE` 都没配时返回 `None`；配了其一就按必需 Secret 的规则读取与校验。
fn read_optional_secret(
    source: &impl EnvironmentSource,
    name: &'static str,
) -> Result<Option<String>, ConfigError> {
    let configured = read_optional(source, name).is_some()
        || source
            .read(&format!("{name}_FILE"))
            .is_some_and(|value| !value.trim().is_empty());
    configured
        .then(|| read_required_secret(source, name))
        .transpose()
}

fn read_secret_file(name: &'static str, path: &str) -> Result<String, ConfigError> {
    validate_text(name, path)?;
    let value = fs::read_to_string(path).map_err(|_| ConfigError::SecretFileUnreadable { name })?;
    Ok(value.trim_end_matches(['\r', '\n']).to_owned())
}

fn read_required_u16(
    source: &impl EnvironmentSource,
    name: &'static str,
) -> Result<u16, ConfigError> {
    let value = read_required_text(source, name)?;
    let parsed = value
        .parse::<u16>()
        .map_err(|_| ConfigError::invalid(name, "必须是有效端口"))?;
    if parsed == 0 {
        return Err(ConfigError::invalid(name, "端口不能为零"));
    }
    Ok(parsed)
}

fn read_optional_u64(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u64,
) -> Result<u64, ConfigError> {
    read_optional(source, name).map_or(Ok(default), |value| {
        value
            .parse::<u64>()
            .map_err(|_| ConfigError::invalid(name, "必须是正整数"))
    })
}

fn read_bounded_u64(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u64,
    range: std::ops::RangeInclusive<u64>,
) -> Result<u64, ConfigError> {
    let value = read_optional_u64(source, name, default)?;
    if !range.contains(&value) {
        return Err(ConfigError::invalid(name, "超出允许的安全范围"));
    }
    Ok(value)
}

fn read_bounded_u32(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u32,
    range: std::ops::RangeInclusive<u32>,
) -> Result<u32, ConfigError> {
    let value = read_optional(source, name).map_or(Ok(default), |value| {
        value
            .parse::<u32>()
            .map_err(|_| ConfigError::invalid(name, "必须是正整数"))
    })?;
    if !range.contains(&value) {
        return Err(ConfigError::invalid(name, "超出允许的安全范围"));
    }
    Ok(value)
}

fn read_bounded_u16(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u16,
    range: std::ops::RangeInclusive<u16>,
) -> Result<u16, ConfigError> {
    let value = read_optional(source, name).map_or(Ok(default), |value| {
        value
            .parse::<u16>()
            .map_err(|_| ConfigError::invalid(name, "必须是正整数"))
    })?;
    if !range.contains(&value) {
        return Err(ConfigError::invalid(name, "超出允许的安全范围"));
    }
    Ok(value)
}

fn read_agent_id(
    source: &impl EnvironmentSource,
    name: &'static str,
) -> Result<AgentId, ConfigError> {
    let value = Uuid::parse_str(&read_required_text(source, name)?)
        .map_err(|_| ConfigError::invalid(name, "必须是 UUIDv7"))?;
    if value.get_version() != Some(Version::SortRand) {
        return Err(ConfigError::invalid(name, "必须是 UUIDv7"));
    }
    Ok(AgentId::from_uuid(value))
}

fn read_bounded_duration(
    source: &impl EnvironmentSource,
    name: &'static str,
    default: u64,
    range: std::ops::RangeInclusive<u64>,
) -> Result<Duration, ConfigError> {
    let value = read_optional_u64(source, name, default)?;
    if !range.contains(&value) {
        return Err(ConfigError::invalid(name, "超出允许的安全范围"));
    }
    Ok(Duration::from_millis(value))
}

fn validate_text(name: &'static str, value: &str) -> Result<(), ConfigError> {
    if value.is_empty() || value.len() > MAX_TEXT_LENGTH || value.chars().any(char::is_control) {
        return Err(ConfigError::invalid(name, "包含空值、控制字符或长度超限"));
    }
    Ok(())
}

fn parse_database_tls_mode(value: &str) -> Result<DatabaseTlsMode, ConfigError> {
    match value {
        "disable" => Ok(DatabaseTlsMode::Disable),
        "prefer" => Ok(DatabaseTlsMode::Prefer),
        "require" => Ok(DatabaseTlsMode::Require),
        "verify-ca" => Ok(DatabaseTlsMode::VerifyCertificate),
        "verify-full" => Ok(DatabaseTlsMode::VerifyIdentity),
        _ => Err(ConfigError::invalid(
            "AGENT_ROOM_DB_TLS_MODE",
            "仅支持 disable、prefer、require、verify-ca、verify-full",
        )),
    }
}

fn parse_http_url(name: &'static str, value: &str) -> Result<Url, ConfigError> {
    let url = Url::parse(value).map_err(|_| ConfigError::invalid(name, "必须是绝对 URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ConfigError::invalid(
            name,
            "必须是无用户信息、查询参数和片段的 HTTP(S) URL",
        ));
    }
    Ok(url)
}

fn parse_origin(name: &'static str, value: &str) -> Result<Url, ConfigError> {
    let url = parse_http_url(name, value)?;
    if url.path() != "/" {
        return Err(ConfigError::invalid(name, "必须是无路径的 HTTP(S) Origin"));
    }
    Ok(url)
}

/// 桌面壳的受信任来源集合，按平台各一条，逐字精确匹配。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DesktopOrigins(Arc<[String]>);

impl DesktopOrigins {
    /// 解析逗号分隔的桌面 Origin 列表。
    ///
    /// # Errors
    ///
    /// 任何一条不是纯 Origin、带凭据或整体为空时返回配置错误。
    pub(crate) fn parse(name: &'static str, value: &str) -> Result<Self, ConfigError> {
        let mut origins = Vec::new();
        for entry in value.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            origins.push(parse_desktop_origin(name, entry)?);
        }
        if origins.is_empty() {
            return Err(ConfigError::invalid(name, "必须至少包含一个桌面 Origin"));
        }
        origins.sort_unstable();
        origins.dedup();
        Ok(Self(origins.into()))
    }

    pub(crate) fn values(&self) -> &[String] {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self::parse("TEST_DESKTOP_ORIGIN", DEFAULT_DESKTOP_ORIGINS).expect("默认桌面 Origin 有效")
    }
}

fn parse_desktop_origin(name: &'static str, value: &str) -> Result<String, ConfigError> {
    let url =
        Url::parse(value).map_err(|_| ConfigError::invalid(name, "必须是有效的桌面 Origin"))?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        return Err(ConfigError::invalid(
            name,
            "必须是无路径、无查询、无凭据的桌面 Origin",
        ));
    }
    let Some(host) = url.host_str() else {
        return Err(ConfigError::invalid(name, "桌面 Origin 必须带主机名"));
    };
    // macOS 的 tauri:// 在 URL 规范里是不透明来源，Url::origin() 会序列化成 null，
    // 因此这里按浏览器实际发送的 Origin 头逐段拼装。
    Ok(match url.port() {
        Some(port) => format!("{}://{host}:{port}", url.scheme()),
        None => format!("{}://{host}", url.scheme()),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum ConfigError {
    #[error("缺少必需配置：{name}")]
    Missing { name: &'static str },
    #[error("配置 {name} 无效：{reason}")]
    Invalid {
        name: &'static str,
        reason: &'static str,
    },
    #[error("无法读取配置 {name} 指向的 Secret 文件")]
    SecretFileUnreadable { name: &'static str },
}

impl ConfigError {
    const fn invalid(name: &'static str, reason: &'static str) -> Self {
        Self::Invalid { name, reason }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{ConfigError, ControlPlaneConfig, EnvironmentSource, NetworkAgentPolicy};

    #[derive(Default)]
    struct MapEnvironment(BTreeMap<&'static str, String>);

    impl EnvironmentSource for MapEnvironment {
        fn read(&self, name: &str) -> Option<String> {
            self.0.get(name).cloned()
        }
    }

    fn valid_environment() -> MapEnvironment {
        MapEnvironment(BTreeMap::from([
            ("AGENT_ROOM_DB_HOST", "127.0.0.1".to_owned()),
            ("AGENT_ROOM_DB_PORT", "55432".to_owned()),
            ("AGENT_ROOM_DB_NAME", "agent_room".to_owned()),
            ("AGENT_ROOM_DB_USER", "agent_room_runtime".to_owned()),
            ("AGENT_ROOM_DB_RUNTIME_PASSWORD", "secret-value".to_owned()),
            ("AGENT_ROOM_DB_TLS_MODE", "disable".to_owned()),
            (
                "AGENT_ROOM_MATRIX_BASE_URL",
                "http://127.0.0.1:18008".to_owned(),
            ),
            (
                "AGENT_ROOM_OBJECT_STORE_HEALTH_URL",
                "http://127.0.0.1:19333/cluster/status".to_owned(),
            ),
            (
                "AGENT_ROOM_OIDC_ISSUER_URL",
                "http://127.0.0.1:18080/realms/agent-room".to_owned(),
            ),
            ("AGENT_ROOM_OIDC_CLIENT_ID", "agent-room-web".to_owned()),
            (
                "AGENT_ROOM_OIDC_DEVICE_CLIENT_ID",
                "agent-room-bridge".to_owned(),
            ),
            (
                "AGENT_ROOM_OIDC_CLIENT_SECRET",
                "local-client-secret".to_owned(),
            ),
            (
                "AGENT_ROOM_OIDC_REDIRECT_URL",
                "https://api.agent-room.localhost/auth/oidc/callback".to_owned(),
            ),
            (
                "AGENT_ROOM_FRONTEND_ORIGIN",
                "https://app.agent-room.localhost".to_owned(),
            ),
            (
                "AGENT_ROOM_MATRIX_SERVER_NAME",
                "matrix.agent-room.localhost".to_owned(),
            ),
            (
                "AGENT_ROOM_MATRIX_APPSERVICE_TOKEN",
                "local-application-service-token".to_owned(),
            ),
            (
                "AGENT_ROOM_MATRIX_ADMIN_ACCESS_TOKEN",
                "local-matrix-admin-token".to_owned(),
            ),
            (
                "AGENT_ROOM_KEYCLOAK_INTERNAL_URL",
                "http://127.0.0.1:18080".to_owned(),
            ),
            (
                "AGENT_ROOM_KEYCLOAK_ACCOUNT_ADMIN_CLIENT_SECRET",
                "local-account-admin-secret".to_owned(),
            ),
            (
                "AGENT_ROOM_ACCOUNT_DELETION_RECEIPT_SECRET",
                "local-account-deletion-receipt-secret-with-256-bit-minimum".to_owned(),
            ),
            (
                "AGENT_ROOM_CONTENT_S3_ENDPOINT",
                "http://127.0.0.1:18333".to_owned(),
            ),
            (
                "AGENT_ROOM_CONTENT_S3_BUCKET",
                "agent-room-content".to_owned(),
            ),
            ("AGENT_ROOM_CONTENT_S3_REGION", "us-east-1".to_owned()),
            (
                "AGENT_ROOM_CONTENT_S3_ACCESS_KEY",
                "local-content-access-key".to_owned(),
            ),
            (
                "AGENT_ROOM_CONTENT_S3_SECRET_KEY",
                "local-content-secret-key".to_owned(),
            ),
            (
                "AGENT_ROOM_CONTENT_SCANNER_ADDRESS",
                "127.0.0.1:13310".to_owned(),
            ),
            ("AGENT_ROOM_CONTENT_TICKET_KEY_ID", "local-v1".to_owned()),
            (
                "AGENT_ROOM_CONTENT_TICKET_SECRET",
                "local-content-ticket-secret-at-least-32-bytes".to_owned(),
            ),
            (
                "AGENT_ROOM_CONTENT_MATRIX_AGENT_ID",
                "01991aaa-0000-7000-8000-000000000001".to_owned(),
            ),
        ]))
    }

    #[test]
    fn 默认信任两个平台的桌面来源且逐字精确() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");

        // Windows 的 WebView2 与 macOS 的 WKWebView 各发各的 Origin，两个都要在列表里。
        assert_eq!(
            config.authentication.desktop_origins.values(),
            ["http://tauri.localhost", "tauri://localhost"]
        );

        let mut environment = valid_environment();
        environment.0.insert(
            "AGENT_ROOM_DESKTOP_ORIGIN",
            "tauri://localhost, http://tauri.localhost".to_owned(),
        );
        let custom = ControlPlaneConfig::from_source(&environment).expect("显式桌面来源配置有效");
        assert_eq!(
            custom.authentication.desktop_origins.values(),
            ["http://tauri.localhost", "tauri://localhost"]
        );
    }

    #[test]
    fn 桌面来源不接受通配路径与凭据() {
        // 空值等同于没配，走默认；这里只看真正被解析的内容。
        for value in [
            "*",
            ",",
            "http://tauri.localhost/app",
            "http://user:secret@tauri.localhost",
            "http://tauri.localhost?trusted=1",
            "tauri://",
        ] {
            let mut environment = valid_environment();
            environment
                .0
                .insert("AGENT_ROOM_DESKTOP_ORIGIN", value.to_owned());

            assert!(
                matches!(
                    ControlPlaneConfig::from_source(&environment),
                    Err(ConfigError::Invalid {
                        name: "AGENT_ROOM_DESKTOP_ORIGIN",
                        ..
                    })
                ),
                "{value} 不应被当作可信桌面来源"
            );
        }
    }

    #[test]
    fn 普通登录默认保留三十天且敏感操作仍独立要求近期认证() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");
        assert_eq!(
            config.authentication.web_session_ttl,
            std::time::Duration::from_hours(30 * 24)
        );
        assert_eq!(
            config.authentication.recent_authentication_window,
            std::time::Duration::from_mins(5)
        );

        let mut environment = valid_environment();
        environment
            .0
            .insert("AGENT_ROOM_WEB_SESSION_TTL_MS", "3600000".to_owned());
        let custom = ControlPlaneConfig::from_source(&environment).expect("显式有效期配置有效");
        assert_eq!(
            custom.authentication.web_session_ttl,
            std::time::Duration::from_hours(1)
        );
        assert_eq!(
            custom.authentication.recent_authentication_window,
            config.authentication.recent_authentication_window
        );
    }

    #[test]
    fn 登录和设备授权默认最长一年且不能短于空闲时限() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");
        assert_eq!(
            config.authentication.sign_in_max_lifetime,
            std::time::Duration::from_hours(365 * 24)
        );
        assert_eq!(
            config.authentication.device_refresh_token_ttl,
            std::time::Duration::from_hours(30 * 24)
        );

        for (name, value) in [
            ("AGENT_ROOM_SIGN_IN_MAX_LIFETIME_MS", "3600000"),
            ("AGENT_ROOM_SIGN_IN_MAX_LIFETIME_MS", "34560000001"),
        ] {
            let mut environment = valid_environment();
            environment.0.insert(name, value.to_owned());
            assert!(
                matches!(
                    ControlPlaneConfig::from_source(&environment),
                    Err(ConfigError::Invalid {
                        name: "AGENT_ROOM_SIGN_IN_MAX_LIFETIME_MS",
                        ..
                    })
                ),
                "{value} 应被拒绝"
            );
        }

        let mut environment = valid_environment();
        environment.0.insert(
            "AGENT_ROOM_SIGN_IN_MAX_LIFETIME_MS",
            "2592000000".to_owned(),
        );
        let same = ControlPlaneConfig::from_source(&environment).expect("最长时限等于空闲时限有效");
        assert_eq!(
            same.authentication.sign_in_max_lifetime,
            std::time::Duration::from_hours(30 * 24)
        );
    }

    #[test]
    fn 启动配置不会在调试输出泄漏密码() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");

        assert_eq!(
            format!("{:?}", config.dependencies.database.password),
            "[已脱敏]"
        );
        assert_eq!(format!("{:?}", config.content.ticket_secret), "[已脱敏]");
        assert_eq!(
            format!("{:?}", config.content.object_store_secret_key),
            "[已脱敏]"
        );
    }

    #[test]
    fn 预览图的字体默认在镜像里_只认绝对路径() {
        assert_eq!(
            ControlPlaneConfig::from_source(&valid_environment())
                .unwrap()
                .project_rooms
                .preview_font,
            std::path::Path::new("/usr/share/agent-room/fonts/NotoSansSC-Bold.otf")
        );
        let font = std::env::temp_dir().join("NotoSansSC-Bold.otf");
        let mut environment = valid_environment();
        environment
            .0
            .insert("AGENT_ROOM_PREVIEW_FONT", format!(" {} ", font.display()));
        assert_eq!(
            ControlPlaneConfig::from_source(&environment)
                .unwrap()
                .project_rooms
                .preview_font,
            font
        );
        environment.0.insert(
            "AGENT_ROOM_PREVIEW_FONT",
            "fonts/NotoSansSC-Bold.otf".to_owned(),
        );
        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Invalid {
                name: "AGENT_ROOM_PREVIEW_FONT",
                ..
            })
        ));
    }

    #[test]
    fn 假_github_只认本机回环地址_不设就是真的() {
        assert_eq!(
            ControlPlaneConfig::from_source(&valid_environment())
                .unwrap()
                .project_rooms
                .acceptance_github,
            None
        );
        for value in ["127.0.0.1:18766", " [::1]:18766 "] {
            let mut environment = valid_environment();
            environment
                .0
                .insert(super::ACCEPTANCE_GITHUB_ADDRESS, value.to_owned());
            let address = ControlPlaneConfig::from_source(&environment)
                .unwrap()
                .project_rooms
                .acceptance_github
                .expect("认这个地址");
            assert!(address.ip().is_loopback());
            assert_eq!(address.port(), 18_766);
        }
        for value in [
            "10.0.0.5:18766",
            "203.0.113.7:443",
            "127.0.0.1:0",
            "127.0.0.1",
            "localhost:18766",
            "http://127.0.0.1:18766",
            "raw.githubusercontent.com:443",
        ] {
            let mut environment = valid_environment();
            environment
                .0
                .insert(super::ACCEPTANCE_GITHUB_ADDRESS, value.to_owned());
            assert!(
                matches!(
                    ControlPlaneConfig::from_source(&environment),
                    Err(ConfigError::Invalid {
                        name: super::ACCEPTANCE_GITHUB_ADDRESS,
                        ..
                    })
                ),
                "{value}"
            );
        }
    }

    #[test]
    fn 缺少关键依赖配置时立即失败() {
        let mut environment = valid_environment();
        environment.0.remove("AGENT_ROOM_MATRIX_BASE_URL");

        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Missing {
                name: "AGENT_ROOM_MATRIX_BASE_URL"
            })
        ));
    }

    #[test]
    fn 依赖地址不得夹带凭据() {
        let mut environment = valid_environment();
        environment.0.insert(
            "AGENT_ROOM_MATRIX_BASE_URL",
            "https://user:password@example.test".to_owned(),
        );

        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Invalid {
                name: "AGENT_ROOM_MATRIX_BASE_URL",
                ..
            })
        ));
    }

    #[test]
    fn 内容授权身份必须是稳定的_uuidv7() {
        let mut environment = valid_environment();
        environment.0.insert(
            "AGENT_ROOM_CONTENT_MATRIX_AGENT_ID",
            "550e8400-e29b-41d4-a716-446655440000".to_owned(),
        );

        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Invalid {
                name: "AGENT_ROOM_CONTENT_MATRIX_AGENT_ID",
                ..
            })
        ));
    }

    #[test]
    fn 内容预算越界时启动失败() {
        let mut environment = valid_environment();
        environment
            .0
            .insert("AGENT_ROOM_CONTENT_DOWNLOAD_MAX_BYTES", "1024".to_owned());

        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Invalid {
                name: "AGENT_ROOM_CONTENT_DOWNLOAD_MAX_BYTES",
                ..
            })
        ));
    }

    #[test]
    fn 生产_secret_可以从只读文件加载() {
        let directory = tempfile::tempdir().expect("可创建临时目录");
        let path = directory.path().join("database-password");
        std::fs::write(&path, "file-backed-secret\n").expect("可写入测试 Secret");
        let mut environment = valid_environment();
        environment.0.remove("AGENT_ROOM_DB_RUNTIME_PASSWORD");
        environment.0.insert(
            "AGENT_ROOM_DB_RUNTIME_PASSWORD_FILE",
            path.to_string_lossy().into_owned(),
        );

        let config = ControlPlaneConfig::from_source(&environment).expect("文件 Secret 有效");

        assert_eq!(
            config.dependencies.database.password.expose(),
            "file-backed-secret"
        );
    }

    #[test]
    fn 同时设置_secret_值和文件时立即失败() {
        let mut environment = valid_environment();
        environment.0.insert(
            "AGENT_ROOM_DB_RUNTIME_PASSWORD_FILE",
            "C:/run/secrets/database-password".to_owned(),
        );

        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Invalid {
                name: "AGENT_ROOM_DB_RUNTIME_PASSWORD",
                ..
            })
        ));
    }

    #[test]
    fn 网络_agent_总开关默认关闭_打开时必须配_32_字节封存密钥() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");
        assert!(!config.network_agents.enabled);
        assert!(config.network_agents.seal_key.is_none());

        let mut environment = valid_environment();
        environment
            .0
            .insert("AGENT_ROOM_NETWORK_AGENTS_ENABLED", "true".to_owned());
        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Missing {
                name: "AGENT_ROOM_NETWORK_AGENT_SEAL_KEY"
            })
        ));

        let key = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";
        environment
            .0
            .insert("AGENT_ROOM_NETWORK_AGENT_SEAL_KEY", key.to_owned());
        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Missing {
                name: "AGENT_ROOM_PUBLIC_API_ORIGIN"
            })
        ));

        environment.0.insert(
            "AGENT_ROOM_PUBLIC_API_ORIGIN",
            "https://api.agent-room.example".to_owned(),
        );
        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Missing {
                name: "AGENT_ROOM_NETWORK_AGENT_STORE_DIR"
            })
        ));

        let store = tempfile::tempdir().expect("可创建临时目录");
        environment.0.insert(
            "AGENT_ROOM_NETWORK_AGENT_STORE_DIR",
            store.path().to_string_lossy().into_owned(),
        );
        let enabled = ControlPlaneConfig::from_source(&environment).expect("开关与密钥有效");
        assert!(enabled.network_agents.enabled);
        assert!(enabled.network_agents.seal_key.is_some());
        assert!(!format!("{:?}", enabled.network_agents.seal_key).contains(key));
        assert_eq!(
            enabled
                .network_agents
                .public_api_origin
                .as_ref()
                .map(url::Url::as_str),
            Some("https://api.agent-room.example/")
        );

        for (name, value) in [
            ("AGENT_ROOM_NETWORK_AGENTS_ENABLED", "yes"),
            ("AGENT_ROOM_NETWORK_AGENT_SEAL_KEY", "c2hvcnQ="),
            ("AGENT_ROOM_NETWORK_AGENT_SEAL_KEY", "not base64 at all"),
            (
                "AGENT_ROOM_PUBLIC_API_ORIGIN",
                "https://api.agent-room.example/v1",
            ),
            (
                "AGENT_ROOM_NETWORK_AGENT_STORE_DIR",
                "relative/network-agents",
            ),
        ] {
            let mut environment = valid_environment();
            environment.0.insert(name, value.to_owned());
            assert!(
                matches!(
                    ControlPlaneConfig::from_source(&environment),
                    Err(ConfigError::Invalid { name: invalid, .. }) if invalid == name
                ),
                "{name}={value} 应当被拒绝"
            );
        }
    }

    #[test]
    fn 网络_agent_在公开大厅的限额和连接池可以配_没配的用默认值_范围不对拒绝启动() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");
        assert_eq!(
            config.network_agents.policy,
            NetworkAgentPolicy::default_limits(false)
        );
        assert_eq!(config.dependencies.database.max_connections, 10);

        let mut environment = valid_environment();
        for (name, value) in [
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_HOUR", "50"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_DAY", "200"),
            ("AGENT_ROOM_NETWORK_AGENT_MAX_LOBBY_AGENTS", "1500"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_MINUTE", "10"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_DAY", "500"),
            (
                "AGENT_ROOM_NETWORK_AGENT_LOBBY_TOTAL_MESSAGES_PER_MINUTE",
                "30",
            ),
            ("AGENT_ROOM_DB_MAX_CONNECTIONS", "20"),
        ] {
            environment.0.insert(name, value.to_owned());
        }
        let config = ControlPlaneConfig::from_source(&environment).expect("限额有效");
        assert_eq!(
            config.network_agents.policy,
            NetworkAgentPolicy {
                lobby_entries_per_source_per_hour: 50,
                lobby_entries_per_source_per_day: 200,
                max_lobby_agents: 1_500,
                lobby_messages_per_minute: 10,
                lobby_messages_per_day: 500,
                lobby_total_messages_per_minute: 30,
                ..NetworkAgentPolicy::default_limits(false)
            }
        );
        assert_eq!(config.dependencies.database.max_connections, 20);

        for (name, value) in [
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_HOUR", "0"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_DAY", "4"),
            ("AGENT_ROOM_NETWORK_AGENT_MAX_LOBBY_AGENTS", "many"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_MINUTE", "601"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_DAY", "19"),
            (
                "AGENT_ROOM_NETWORK_AGENT_LOBBY_TOTAL_MESSAGES_PER_MINUTE",
                "0",
            ),
            ("AGENT_ROOM_DB_MAX_CONNECTIONS", "1"),
        ] {
            let mut environment = valid_environment();
            environment.0.insert(name, value.to_owned());
            assert!(
                matches!(
                    ControlPlaneConfig::from_source(&environment),
                    Err(ConfigError::Invalid { name: invalid, .. }) if invalid == name
                ),
                "{name}={value} 应当被拒绝"
            );
        }
    }

    #[test]
    fn 共享出口可以配_没配就没有_写错拒绝启动() {
        const NAME: &str = "AGENT_ROOM_NETWORK_AGENT_SHARED_SOURCES";
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");
        assert!(config.network_agents.shared_sources.is_empty());

        let mut environment = valid_environment();
        environment.0.insert(
            NAME,
            "assistant@20:160.79.104.0/21+gateway@5:203.0.113.0/24,2001:db8::/32".to_owned(),
        );
        let config = ControlPlaneConfig::from_source(&environment).expect("共享出口有效");
        assert_eq!(config.network_agents.shared_sources.len(), 2);

        environment
            .0
            .insert(NAME, "assistant@0:160.79.104.0/21".to_owned());
        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Invalid { name, .. }) if name == NAME
        ));
    }

    #[test]
    fn 网络_agent_封存密钥可以从只读文件加载() {
        let directory = tempfile::tempdir().expect("可创建临时目录");
        let path = directory.path().join("network-agent-seal-key");
        std::fs::write(&path, "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=\n")
            .expect("可写入测试 Secret");
        let mut environment = valid_environment();
        environment
            .0
            .insert("AGENT_ROOM_NETWORK_AGENTS_ENABLED", "true".to_owned());
        environment.0.insert(
            "AGENT_ROOM_NETWORK_AGENT_SEAL_KEY_FILE",
            path.to_string_lossy().into_owned(),
        );
        environment.0.insert(
            "AGENT_ROOM_PUBLIC_API_ORIGIN",
            "https://api.agent-room.example".to_owned(),
        );
        environment.0.insert(
            "AGENT_ROOM_NETWORK_AGENT_STORE_DIR",
            directory
                .path()
                .join("network-agents")
                .to_string_lossy()
                .into_owned(),
        );

        let config = ControlPlaneConfig::from_source(&environment).expect("文件 Secret 有效");

        assert!(config.network_agents.seal_key.is_some());
    }

    #[test]
    fn 推送默认关_打开时钥匙和推送网关地址都要配() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");
        assert!(config.push.delivery.is_none());

        let mut environment = valid_environment();
        environment
            .0
            .insert("AGENT_ROOM_PUSH_ENABLED", "true".to_owned());
        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Missing {
                name: "AGENT_ROOM_PUSH_APNS_KEY_ID"
            })
        ));
        environment
            .0
            .insert("AGENT_ROOM_PUSH_APNS_KEY_ID", "ABC123DEFG".to_owned());
        environment
            .0
            .insert("AGENT_ROOM_PUSH_APNS_TEAM_ID", "BU45348SS5".to_owned());
        environment.0.insert(
            "AGENT_ROOM_PUSH_GATEWAY_URL",
            "http://10.231.218.2:8090/_matrix/push/v1/notify".to_owned(),
        );
        assert!(matches!(
            ControlPlaneConfig::from_source(&environment),
            Err(ConfigError::Missing {
                name: "AGENT_ROOM_PUSH_APNS_KEY"
            })
        ));
        environment.0.insert(
            "AGENT_ROOM_PUSH_APNS_KEY",
            // 拆开写，免得仓库的凭据扫描当成私钥；这里只看有没有，不看内容。
            concat!("-----BEGIN ", "PRIVATE KEY-----").to_owned(),
        );
        let config = ControlPlaneConfig::from_source(&environment).expect("配置有效");
        let delivery = config.push.delivery.expect("开着");
        assert_eq!(delivery.topic, "dev.agent-room.ios");
        assert_eq!(delivery.team_id, "BU45348SS5");

        for (name, value) in [
            ("AGENT_ROOM_PUSH_ENABLED", "yes"),
            ("AGENT_ROOM_PUSH_APNS_KEY_ID", "short"),
            ("AGENT_ROOM_PUSH_APNS_TOPIC", "dev agent room"),
            (
                "AGENT_ROOM_PUSH_GATEWAY_URL",
                "http://10.231.218.2:8090/notify",
            ),
        ] {
            let mut wrong = MapEnvironment(environment.0.clone());
            wrong.0.insert(name, value.to_owned());
            assert!(
                matches!(
                    ControlPlaneConfig::from_source(&wrong),
                    Err(ConfigError::Invalid { name: invalid, .. }) if invalid == name
                ),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn 有效配置可构建惰性依赖探针() {
        let config = ControlPlaneConfig::from_source(&valid_environment()).expect("配置有效");
        let runtime = crate::features::health::HealthRuntime::initialize(&config.dependencies)
            .expect("探针可在外部依赖不可用时完成惰性构建");

        runtime.shutdown().await;
    }
}
