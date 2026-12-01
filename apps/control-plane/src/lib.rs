mod account_deletion;
mod agent_matrix_device_retry;
mod agent_room_departures;
mod apns;
mod client_address;
mod config;
mod content_cleanup;
mod content_runtime;
mod correlation;
mod error;
mod features;
mod github_reader;
mod join_request_cleanup;
mod moderation_expiry;
mod network_agent_cleanup;
mod network_gateway;
mod observability;
mod operational_metrics;
mod project_room_checks;
mod public_room_activity;
mod public_watch;
mod push_delivery;
mod request_regions;
mod room_excerpt_cleanup;
mod runtime;
mod shutdown;
mod sub_room_auto_archive;
mod sub_room_sync;
mod telemetry_metrics;

use std::{error::Error, fmt, sync::Arc, time::Duration};

use agent_room_a2a_adapter::{
    AgentCardNormalizer, HttpsDocumentClient, PinnedHttpsClient, PinnedHttpsClientConfiguration,
    RemoteAgentCardSource, SystemDnsResolver,
};
use agent_room_application::{
    account_encryption::{AccountEncryptionDependencies, AccountEncryptionService},
    account_lifecycle::{
        AccountDeletionWorker, AccountDeletionWorkerDependencies, AccountLifecycleDependencies,
        AccountLifecycleService,
    },
    agent_cards::{AgentCardDependencies, AgentCardService},
    agent_instance_management::{
        AgentInstanceManagementDependencies, AgentInstanceManagementService,
    },
    agent_instance_verification::{
        AgentInstanceVerificationDependencies, AgentInstanceVerificationService,
    },
    agent_lobbies::{AgentLobbyEntryDependencies, AgentLobbyEntryService},
    agent_matrix_device_retry::{
        AgentMatrixDeviceRetryDependencies, AgentMatrixDeviceRetryService,
    },
    agent_room_departures::{AgentRoomDepartureDependencies, AgentRoomDepartureService},
    agent_room_placements::{AgentRoomPlacementDependencies, AgentRoomPlacementService},
    agents::{AgentManagementDependencies, AgentManagementService},
    authentication::{AuthenticationDependencies, AuthenticationPolicy, AuthenticationService},
    automation::{AutomationDependencies, AutomationService},
    desktop_matrix_sessions::DesktopMatrixSessionService,
    devices::{
        DeviceAuthorizationDependencies, DeviceAuthorizationPolicy, DeviceAuthorizationService,
    },
    direct_sessions::{DirectSessionDependencies, DirectSessionService},
    handoffs::{
        HandoffAccessDependencies, HandoffAccessService, TargetedHandoffDependencies,
        TargetedHandoffPolicy, TargetedHandoffService,
    },
    health::ReadinessService,
    lobby_observation::PublicLobbyObservationService,
    moderation::{
        AgentModerationDependencies, AgentModerationService, ModerationDependencies,
        ModerationService,
    },
    network_agents::{NetworkAgentDependencies, NetworkAgentService},
    ports::{
        ApnsGateway, ContentMembershipAuthorizer, MatrixAgentLocalpart, MatrixRoomAuthorityGateway,
        MatrixUserId, NetworkSourceWeights, OidcResult, PortFuture, SecretValue, SignInAccount,
        SignInSessionTermination, UniformSourceWeights,
    },
    private_rooms::{
        OwnerHandoverDependencies, OwnerHandoverService, PrivateRoomAgentAccessDependencies,
        PrivateRoomAgentAccessService, PrivateRoomDependencies, PrivateRoomDescriptionDependencies,
        PrivateRoomDescriptionService, PrivateRoomInviteLinkDependencies,
        PrivateRoomInviteLinkService, PrivateRoomListingDependencies, PrivateRoomListingService,
        PrivateRoomNoticeDependencies, PrivateRoomNoticeService, PrivateRoomPinsDependencies,
        PrivateRoomPinsService, PrivateRoomService, PublicRoomJoinDependencies,
        PublicRoomJoinService, PublicRoomPlatformHoldDependencies, PublicRoomPlatformHoldService,
        RoomModerationGrantDependencies, RoomModerationGrantService, RoomStateWriteLimit,
    },
    project_rooms::{ProjectRoomDependencies, ProjectRoomService, RepositoryRoomPageService},
    public_lobby_entry::{PublicLobbyEntryDependencies, PublicLobbyEntryService},
    public_room_activity::{PublicRoomActivityDependencies, PublicRoomActivityService},
    public_room_directory::{PublicRoomDirectoryDependencies, PublicRoomDirectoryService},
    push::{PushDependencies, PushService, PushSettings, PushUseCases},
    room_excerpts::{RoomExcerptCleanupService, RoomExcerptDependencies, RoomExcerptService},
    room_live::{RoomLiveViewDependencies, RoomLiveViewService},
    rooms::{
        LobbyJoinPolicy, LobbyProvisioningDependencies, LobbyProvisioningOperation,
        LobbyProvisioningPolicy, LobbyProvisioningService,
    },
    sign_out_elsewhere::{SignOutElsewhereDependencies, SignOutElsewhereService},
    sub_room_auto_archive::{SubRoomAutoArchiveDependencies, SubRoomAutoArchiveService},
};
use agent_room_domain::time::{DurationMillis, SlidingLifetime};
use agent_room_identity_adapter::{
    AesGcmAccountEncryptionKeySealer, AesGcmJoinCodeSealer, AesGcmNetworkAgentSealer,
    DiscoveredOidcDeviceGrant, DiscoveredOidcGateway, Ed25519AgentInstanceSignatureVerifier,
    Ed25519DeviceProofVerifier, Ed25519NetworkAgentKeyFactory, HmacAccountDeletionReceiptIssuer,
    KeycloakAccountRemovalConfig, KeycloakSignInAccountRemoval, NetworkAgentSealKey,
    NetworkSourceDigester, OidcAdapterConfig, OidcDeviceGrantConfig, SecureSecretFactory,
};
use agent_room_matrix_provisioning_adapter::{
    MatrixAgentSessionClient, MatrixApplicationServiceConfiguration,
    MatrixApplicationServiceProvisioner, SynapseAccountLifecycleConfiguration,
    SynapseAccountLifecycleGateway,
};
use agent_room_message_crypto_adapter::PushPreviewCrypto;
use agent_room_postgres_adapter::PostgresRepositories;
use axum::{
    Router,
    http::{HeaderName, HeaderValue, Method, header},
    middleware,
    routing::get,
};
use tokio::net::TcpListener;
use tower_http::cors::{AllowOrigin, CorsLayer};

use config::{
    AccountLifecycleConfig, AuthenticationConfig, ControlPlaneConfig, DesktopOrigins, LobbyConfig,
};
use features::accounts::AccountHttpState;
use features::agent_cards::{AgentCardHttpDependencies, AgentCardHttpState};
use features::agent_instances::{AgentInstanceHttpState, AgentInstanceHttpStateDependencies};
use features::agent_rooms::{AgentRoomHttpDependencies, AgentRoomHttpState};
use features::agents::{AgentHttpDependencies, AgentHttpState};
use features::authentication::AuthenticationHttpState;
use features::automation::{AutomationHttpDependencies, AutomationHttpState};
use features::devices::{DeviceHttpDependencies, DeviceHttpState};
use features::direct_sessions::DirectSessionHttpState;
use features::handoffs::{HandoffHttpDependencies, HandoffHttpState};
use features::health::HealthRuntime;
use features::lobbies::{LobbyHttpDependencies, LobbyHttpState};
use features::moderation::ModerationHttpState;
use features::private_room_agents::{PrivateRoomAgentHttpDependencies, PrivateRoomAgentHttpState};
use features::private_rooms::{PrivateRoomHttpDependencies, PrivateRoomHttpState};
use features::telemetry::FrontendTelemetryHttpState;
use observability::Observability;
use runtime::SystemRuntime;
use telemetry_metrics::TelemetryMetrics;

pub(crate) const SERVICE_NAME: &str = "agent-room-control-plane";
pub(crate) const SERVICE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
pub(crate) struct AppState {
    readiness: Arc<ReadinessService>,
    metrics: TelemetryMetrics,
}

struct IdentityRuntime {
    routes: Router,
    /// 不用 Cookie 的公开接口（网络 Agent），合并在带凭据的 CORS 之外。
    open_routes: Router,
    content_cleanup: content_cleanup::ContentCleanupWorker,
    account_deletion: account_deletion::AccountDeletionRuntime,
    operational_metrics: operational_metrics::OperationalMetricsRuntime,
    moderation_expiry: moderation_expiry::ModerationExpiryWorker,
    /// 撤销电脑以后让它的 Agent 离开房间，撤销的请求里没做成的由它接着做。
    agent_room_departures: agent_room_departures::AgentRoomDepartureWorker,
    /// 撤销以后 Matrix 设备没注销成的，由它接着试。
    matrix_device_retry: agent_matrix_device_retry::AgentMatrixDeviceRetryWorker,
    /// 申请进公开房间的记录：不公开了的作废、处理完 30 天的删掉。
    join_request_cleanup: join_request_cleanup::JoinRequestCleanupWorker,
    /// 发现页的“最近有人说话”：每 5 分钟读一次每间公开房间最新一条消息的时间。
    public_room_activity: public_room_activity::PublicRoomActivityWorker,
    /// 父房间变了以后，子房间在聊天服务器上跟着做：请求里没做成的、来不及做的由它补上。
    sub_room_sync: sub_room_sync::SubRoomSyncWorker,
    /// 30 天没人说话的子房间每小时一轮自动归档。
    sub_room_auto_archive: sub_room_auto_archive::SubRoomAutoArchiveWorker,
    /// 项目房间的认领每分钟一轮：作废过期的，核对该核对的。
    project_room_checks: project_room_checks::ProjectRoomCheckWorker,
    /// 分享的一段对话每天清一次：过了保留期的、房间没在放实况的。
    room_excerpt_cleanup: room_excerpt_cleanup::RoomExcerptCleanupWorker,
    /// 只在网络 Agent 总开关打开时运行。
    network_agent_cleanup: Option<network_agent_cleanup::NetworkAgentCleanupWorker>,
    /// iOS 推送：每半秒把到点的推出去。只在部署开了推送时运行。
    push_delivery: Option<push_delivery::PushDeliveryWorker>,
}

struct AgentFeatureHttpStates {
    roster: features::agent_roster::AgentRosterHttpState,
    agent_rooms: AgentRoomHttpState,
    room_people: features::room_people::RoomPeopleHttpState,
    room_role_changes: features::room_role_changes::RoomRoleChangeHttpState,
    room_invites: features::private_room_invites::PrivateRoomInviteHttpState,
    room_listing: features::private_room_listing::PrivateRoomListingHttpState,
    room_live_views: features::room_live_view::RoomLiveViewHttpState,
    room_excerpts: features::room_excerpts::RoomExcerptHttpState,
    room_descriptions: features::private_room_description::PrivateRoomDescriptionHttpState,
    room_state: RoomStateHttpStates,
    room_moderation_grants: features::room_moderation_grants::RoomModerationGrantHttpState,
    agent_moderation: features::agent_moderation::AgentModerationHttpState,
    room_holds: features::public_room_platform_hold::PublicRoomPlatformHoldHttpState,
    room_joins: features::public_room_join::PublicRoomJoinHttpState,
    public_rooms: features::public_rooms::PublicRoomsHttpState,
    share_page: features::share_page::SharePageHttpState,
    agents: AgentHttpState,
    instances: AgentInstanceHttpState,
    cards: AgentCardHttpState,
    handoffs: HandoffHttpState,
    lobbies: LobbyHttpState,
    public_watch: features::public_watch::PublicWatchHttpState,
    private_rooms: PrivateRoomHttpState,
    private_room_agents: PrivateRoomAgentHttpState,
    direct_sessions: DirectSessionHttpState,
    automation: AutomationHttpState,
    moderation: ModerationHttpState,
}

struct AgentIdentityHttpStates {
    agents: AgentHttpState,
    instances: AgentInstanceHttpState,
    cards: AgentCardHttpState,
}

struct AgentCollaborationHttpStates {
    roster: features::agent_roster::AgentRosterHttpState,
    handoffs: HandoffHttpState,
    lobbies: LobbyHttpState,
    private_rooms: PrivateRoomHttpState,
    private_room_agents: PrivateRoomAgentHttpState,
    direct_sessions: DirectSessionHttpState,
    automation: AutomationHttpState,
    moderation: ModerationHttpState,
}

struct AgentFeatureDependencies {
    repositories: Arc<PostgresRepositories>,
    system_runtime: Arc<SystemRuntime>,
    secrets: Arc<SecureSecretFactory>,
    matrix_identities: Arc<MatrixApplicationServiceProvisioner>,
    authentication: Arc<AuthenticationService>,
    devices: Arc<DeviceAuthorizationService>,
    matrix_authority: Arc<dyn MatrixRoomAuthorityGateway>,
    content_authorizer: Arc<dyn ContentMembershipAuthorizer>,
    content: Arc<dyn agent_room_application::content::ContentUseCases>,
    public_rooms: PublicRoomShared,
    /// iOS 推送：网络 Agent 发完消息由控制面自己报“点了谁”。
    push: Arc<dyn PushUseCases>,
}

/// 发现页、分享页和网络 Agent 找公开房间共用的目录和限流。
#[derive(Clone)]
struct PublicRoomShared {
    /// 每间房的在线人数留 60 秒，几处一起用。
    directory: Arc<PublicRoomDirectoryService>,
    /// 不要登录的这几处合起来按来源限流。
    limits: Arc<features::anonymous_limits::AnonymousLimiter>,
}

fn build_public_room_shared(
    config: &ControlPlaneConfig,
    repositories: &Arc<PostgresRepositories>,
    matrix_identities: &Arc<MatrixApplicationServiceProvisioner>,
    system_runtime: &Arc<SystemRuntime>,
) -> PublicRoomShared {
    PublicRoomShared {
        directory: Arc::new(PublicRoomDirectoryService::new(
            PublicRoomDirectoryDependencies {
                directory: repositories.clone(),
                presence: matrix_identities.clone(),
                clock: system_runtime.clone(),
            },
        )),
        limits: Arc::new(features::anonymous_limits::AnonymousLimiter::new(
            config.network_agents.shared_sources.clone(),
            system_runtime.clone(),
        )),
    }
}

/// 从进程环境启动控制平面，并在终止信号后释放数据库与遥测资源。
///
/// # Errors
///
/// 配置、监听端口、依赖初始化、遥测初始化或 HTTP 服务失败时返回脱敏启动错误。
pub async fn run() -> Result<(), StartupError> {
    let config = ControlPlaneConfig::from_environment()
        .map_err(|error| StartupError::new("startup.invalid_config", error.to_string()))?;
    let listener = TcpListener::bind(config.bind_address)
        .await
        .map_err(|error| {
            StartupError::new(
                "startup.bind_failed",
                format!("监听地址绑定失败：{:?}", error.kind()),
            )
        })?;
    let observability = Observability::install(&config.observability)
        .map_err(|error| StartupError::new("startup.telemetry_failed", error.to_string()))?;
    let runtime = match HealthRuntime::initialize(&config.dependencies) {
        Ok(runtime) => runtime,
        Err(error) => {
            observability.shutdown();
            return Err(StartupError::new(
                "startup.dependencies_failed",
                error.to_string(),
            ));
        }
    };
    let metrics = observability.metrics();
    let regions =
        request_regions::RegionUsage::open(&config.observability.region_database, metrics.clone());
    let identity_runtime = match build_identity_router(&config, &runtime, metrics.clone()).await {
        Ok(runtime) => runtime,
        Err(error) => {
            runtime.shutdown().await;
            observability.shutdown();
            return Err(error);
        }
    };
    let IdentityRuntime {
        routes,
        open_routes,
        content_cleanup,
        account_deletion,
        operational_metrics,
        moderation_expiry,
        agent_room_departures,
        matrix_device_retry,
        join_request_cleanup,
        public_room_activity,
        sub_room_sync,
        sub_room_auto_archive,
        project_room_checks,
        room_excerpt_cleanup,
        network_agent_cleanup,
        push_delivery,
    } = identity_runtime;
    let app = build_router(
        runtime.readiness.clone(),
        routes,
        open_routes,
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
        metrics,
        regions,
    )?;

    tracing::info!(
        service = SERVICE_NAME,
        version = SERVICE_VERSION,
        bind_address = %config.bind_address,
        "控制平面已启动"
    );
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown::signal())
        .await;

    content_cleanup.shutdown().await;
    account_deletion.shutdown().await;
    operational_metrics.shutdown().await;
    moderation_expiry.shutdown().await;
    agent_room_departures.shutdown().await;
    matrix_device_retry.shutdown().await;
    join_request_cleanup.shutdown().await;
    public_room_activity.shutdown().await;
    sub_room_sync.shutdown().await;
    sub_room_auto_archive.shutdown().await;
    project_room_checks.shutdown().await;
    room_excerpt_cleanup.shutdown().await;
    if let Some(worker) = network_agent_cleanup {
        worker.shutdown().await;
    }
    if let Some(worker) = push_delivery {
        worker.shutdown().await;
    }
    runtime.shutdown().await;
    observability.shutdown();
    result.map_err(|error| {
        StartupError::new(
            "runtime.server_failed",
            format!("HTTP 服务异常结束：{:?}", error.kind()),
        )
    })
}

fn build_router(
    readiness: Arc<ReadinessService>,
    feature_routes: Router,
    open_routes: Router,
    frontend_origin: &url::Url,
    desktop_origins: &DesktopOrigins,
    metrics: TelemetryMetrics,
    regions: request_regions::RegionUsage,
) -> Result<Router, StartupError> {
    let origins = std::iter::once(frontend_origin.origin().ascii_serialization())
        .chain(desktop_origins.values().iter().cloned())
        .map(|origin| HeaderValue::from_str(&origin))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| {
            StartupError::new(
                "startup.invalid_authentication_config",
                "可信 Origin 无法转换为安全 HTTP 头".to_owned(),
            )
        })?;
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_credentials(true)
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            HeaderName::from_static("idempotency-key"),
            HeaderName::from_static("x-agent-room-content-byte-length"),
            HeaderName::from_static("x-agent-room-content-sha256"),
            HeaderName::from_static("x-agent-room-device-id"),
            HeaderName::from_static("x-agent-room-proof-issued-at"),
            HeaderName::from_static("x-agent-room-proof-nonce"),
            HeaderName::from_static("x-agent-room-proof-signature"),
        ])
        .expose_headers([
            header::CACHE_CONTROL,
            header::RETRY_AFTER,
            HeaderName::from_static("content-digest"),
            HeaderName::from_static(correlation::CORRELATION_ID_HEADER),
        ]);

    Ok(Router::new()
        .route("/health/live", get(features::health::live))
        .route("/health/ready", get(features::health::ready))
        .route("/capabilities", get(features::capabilities::get))
        .fallback(error::not_found)
        .method_not_allowed_fallback(error::method_not_allowed)
        .with_state(AppState {
            readiness,
            metrics: metrics.clone(),
        })
        .merge(feature_routes)
        .layer(cors)
        // 这些路由自带不带凭据、允许任何来源的 CORS，不能套上面那层。
        .merge(open_routes)
        .layer(middleware::from_fn_with_state(
            regions,
            request_regions::attach,
        ))
        .layer(middleware::from_fn_with_state(
            metrics,
            telemetry_metrics::record_http_request,
        ))
        .layer(middleware::from_fn(correlation::attach)))
}

async fn build_identity_router(
    config: &ControlPlaneConfig,
    runtime: &HealthRuntime,
    metrics: TelemetryMetrics,
) -> Result<IdentityRuntime, StartupError> {
    let authentication_config = &config.authentication;
    let request_timeout = config.dependencies.timeout;
    let repositories = Arc::new(PostgresRepositories::new(runtime.pool().clone()));
    let system_runtime = Arc::new(SystemRuntime);
    let secrets = Arc::new(SecureSecretFactory);
    let matrix_identities = build_matrix_identity_provisioner(config, request_timeout)?;
    let (service, device_oidc) = build_authentication_runtime(
        config,
        request_timeout,
        &repositories,
        &system_runtime,
        &secrets,
    )?;
    let DeviceRuntime {
        devices,
        state: device_state,
        departures,
    } = build_device_runtime(
        authentication_config,
        &repositories,
        &system_runtime,
        &matrix_identities,
        device_oidc,
        &service,
    )?;
    let content_runtime::ContentRuntime {
        routes: content_routes,
        cleanup: content_cleanup,
        matrix_authority,
        authorizer: content_authorizer,
        use_cases: content_use_cases,
    } = content_runtime::initialize(content_runtime::ContentRuntimeDependencies {
        config: &config.content,
        matrix_base_url: config.dependencies.matrix_base_url.as_str(),
        matrix_request_timeout: request_timeout,
        repositories: repositories.clone(),
        system_runtime: system_runtime.clone(),
        authentication: service.clone(),
        devices: devices.clone(),
        secrets: secrets.clone(),
        matrix_identities: matrix_identities.clone(),
        frontend_origin: &authentication_config.frontend_origin,
        desktop_origins: &authentication_config.desktop_origins,
    })
    .await?;
    let (account_lifecycle, account_deletion) = build_account_features(
        config,
        request_timeout,
        &repositories,
        &matrix_identities,
        &system_runtime,
    )?;
    let operational_metrics = start_operational_metrics(config, &repositories, metrics.clone())?;
    let public_rooms =
        build_public_room_shared(config, &repositories, &matrix_identities, &system_runtime);
    let agent_dependencies = AgentFeatureDependencies {
        push: build_push(config, &repositories, &matrix_identities, &system_runtime)?,
        repositories: repositories.clone(),
        system_runtime: system_runtime.clone(),
        secrets: secrets.clone(),
        matrix_identities,
        authentication: service.clone(),
        devices: devices.clone(),
        matrix_authority,
        content_authorizer,
        content: content_use_cases,
        public_rooms,
    };
    let (network_agents, agent_features) =
        build_agent_routes(config, request_timeout, &agent_dependencies)?;
    let (project_routes, project_room_checks) = build_project_rooms(config, &agent_dependencies)?;
    let base_routes = content_routes.merge(project_routes);
    let routes = compose_identity_routes(
        build_authentication_http_state(&service, &system_runtime, authentication_config)?,
        build_frontend_telemetry_state(config, service.clone(), metrics.clone()),
        build_account_http_state(config, account_lifecycle, service.clone()),
        device_state,
        agent_features,
        personal_routes(config, &agent_dependencies, base_routes)?,
    );
    Ok(IdentityRuntime {
        routes,
        open_routes: network_agents.routes,
        content_cleanup,
        account_deletion,
        operational_metrics,
        moderation_expiry: start_moderation_expiry(config, &agent_dependencies)?,
        agent_room_departures: agent_room_departures::AgentRoomDepartureWorker::start(departures),
        matrix_device_retry: start_matrix_device_retry(&agent_dependencies),
        join_request_cleanup: start_join_request_cleanup(config, &agent_dependencies)?,
        public_room_activity: start_public_room_activity(&agent_dependencies),
        sub_room_sync: start_sub_room_sync(config, &agent_dependencies)?,
        sub_room_auto_archive: start_sub_room_auto_archive(config, &agent_dependencies)?,
        project_room_checks,
        room_excerpt_cleanup: start_room_excerpt_cleanup(&agent_dependencies),
        network_agent_cleanup: network_agents.cleanup,
        push_delivery: start_push_delivery(&agent_dependencies),
    })
}

/// 推送的后台：只在部署开了推送时运行。
fn start_push_delivery(
    dependencies: &AgentFeatureDependencies,
) -> Option<push_delivery::PushDeliveryWorker> {
    dependencies
        .push
        .available()
        .then(|| push_delivery::PushDeliveryWorker::start(dependencies.push.clone()))
}

/// iOS 推送（`specs/ios-app/push.md`）。没开时照样建一个关着的服务：接口回“没开”，网关回认不出。
fn build_push(
    config: &ControlPlaneConfig,
    repositories: &Arc<PostgresRepositories>,
    matrix_identities: &Arc<MatrixApplicationServiceProvisioner>,
    system_runtime: &Arc<SystemRuntime>,
) -> Result<Arc<dyn PushUseCases>, StartupError> {
    let (settings, apns): (PushSettings, Arc<dyn ApnsGateway>) = match &config.push.delivery {
        None => (PushSettings::disabled(), Arc::new(apns::ApnsDisabled)),
        Some(delivery) => {
            let invalid = |error: apns::ApnsSetupError| {
                StartupError::new("startup.invalid_push_config", error.to_string())
            };
            let client = apns::ApnsClient::new(
                apns::ApnsSettings {
                    key_id: delivery.key_id.clone(),
                    team_id: delivery.team_id.clone(),
                    topic: delivery.topic.clone(),
                    key_pem: delivery.key.expose().to_owned(),
                },
                apns::ApnsHosts::apple().map_err(invalid)?,
                system_runtime.clone(),
            )
            .map_err(invalid)?;
            (
                PushSettings {
                    enabled: true,
                    app_id: delivery.topic.clone(),
                    gateway_url: delivery.gateway_url.to_string(),
                },
                Arc::new(client),
            )
        }
    };
    Ok(Arc::new(PushService::new(PushDependencies {
        settings,
        devices: repositories.clone(),
        directory: repositories.clone(),
        matrix: matrix_identities.clone(),
        sealer: Arc::new(PushPreviewCrypto),
        apns,
        clock: system_runtime.clone(),
        ids: system_runtime.clone(),
    })))
}

/// 不登录也能看公开大厅（specs/public-lobby-watch/design.md）。跟着网络 Agent 的总开关走：
/// 关着时路由照样挂上，统一回答“没开放”。
fn public_watch_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<features::public_watch::PublicWatchHttpState, StartupError> {
    let watch = public_watch::PublicWatch::new(public_watch::PublicWatchDependencies {
        enabled: config.network_agents.enabled,
        directory: dependencies.repositories.clone(),
        shards: dependencies.repositories.clone(),
        reader: dependencies.matrix_identities.clone(),
        verification: dependencies.repositories.clone(),
        signatures: Arc::new(Ed25519AgentInstanceSignatureVerifier),
        network_agents: dependencies.repositories.clone(),
        secrets: dependencies.secrets.clone(),
        clock: dependencies.system_runtime.clone(),
    })
    .map_err(|_| {
        StartupError::new(
            "startup.entropy_unavailable",
            "无法生成围观公开大厅用的随机盐".to_owned(),
        )
    })?;
    Ok(features::public_watch::PublicWatchHttpState {
        watch: Arc::new(watch),
    })
}

/// 分享页放的实况（`specs/redesign/project-rooms.md` 的 3P-6a）。和围观公开大厅一样以应用服务读房间，
/// 在线数用分享页卡片上那一份目录。
fn room_live_watch(
    dependencies: &AgentFeatureDependencies,
    directory: Arc<PublicRoomDirectoryService>,
) -> Result<Arc<public_watch::RoomLiveWatch>, StartupError> {
    public_watch::RoomLiveWatch::new(public_watch::RoomLiveWatchDependencies {
        rooms: dependencies.repositories.clone(),
        directory,
        people: dependencies.repositories.clone(),
        reader: dependencies.matrix_identities.clone(),
        verification: dependencies.repositories.clone(),
        signatures: Arc::new(Ed25519AgentInstanceSignatureVerifier),
        network_agents: dependencies.repositories.clone(),
        secrets: dependencies.secrets.clone(),
        clock: dependencies.system_runtime.clone(),
    })
    .map(Arc::new)
    .map_err(|_| {
        StartupError::new(
            "startup.entropy_unavailable",
            "无法生成分享页实况用的随机盐".to_owned(),
        )
    })
}

/// 分享的一段对话那一页（3P-7a-2）。和实况一样以应用服务读房间。
fn room_excerpt_pages(
    dependencies: &AgentFeatureDependencies,
) -> Arc<public_watch::RoomExcerptPages> {
    Arc::new(public_watch::RoomExcerptPages::new(
        public_watch::RoomExcerptPagesDependencies {
            lookup: dependencies.repositories.clone(),
            people: dependencies.repositories.clone(),
            network_agents: dependencies.repositories.clone(),
            reader: dependencies.matrix_identities.clone(),
            verification: dependencies.repositories.clone(),
            signatures: Arc::new(Ed25519AgentInstanceSignatureVerifier),
            clock: dependencies.system_runtime.clone(),
        },
    ))
}

/// 个人的那几样接口，合到 `base` 上。
fn personal_routes(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
    base: Router,
) -> Result<Router, StartupError> {
    Ok(base
        .merge(features::inbox::router(features::inbox::InboxHttpState {
            repository: dependencies.repositories.clone(),
            authentication: dependencies.authentication.clone(),
        }))
        .merge(features::network_agent_lookup::router(
            features::network_agent_lookup::NetworkAgentLookupHttpState {
                lookup: dependencies.repositories.clone(),
                authentication: dependencies.authentication.clone(),
            },
        ))
        .merge(features::reception::router(
            features::reception::ReceptionHttpState {
                repository: dependencies.repositories.clone(),
                authentication: dependencies.authentication.clone(),
                devices: dependencies.devices.clone(),
                secrets: dependencies.secrets.clone(),
                trusted_origins: features::authentication::TrustedOrigins::new(
                    &config.authentication.frontend_origin,
                    &config.authentication.desktop_origins,
                ),
            },
        ))
        .merge(account_encryption_routes(config, dependencies))
        .merge(desktop_matrix_session_routes(config, dependencies))
        .merge(computer_grant_routes(config, dependencies))
        .merge(features::push::router(features::push::PushHttpState::new(
            dependencies.push.clone(),
            dependencies.authentication.clone(),
            dependencies.devices.clone(),
            dependencies.secrets.clone(),
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        )))
        .merge(sign_out_elsewhere_routes(config, dependencies)?))
}

/// 改好密码以后退出别的地方的登录（`specs/change-password/design.md`）。身份服务上的登录没结束成时，
/// 由接口自己记告警，不用退出登录的那句，所以拿的是没包过的那一份。
fn sign_out_elsewhere_routes(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<Router, StartupError> {
    let service = Arc::new(SignOutElsewhereService::new(SignOutElsewhereDependencies {
        sessions: dependencies.repositories.clone(),
        chat_devices: dependencies.matrix_identities.clone(),
        sign_in_sessions: build_sign_in_account_removal(config)?,
        secrets: dependencies.secrets.clone(),
        clock: dependencies.system_runtime.clone(),
    }));
    Ok(features::sign_out_elsewhere::router(
        features::sign_out_elsewhere::SignOutElsewhereHttpState::new(
            service,
            dependencies.authentication.clone(),
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
    ))
}

fn build_authentication_runtime(
    control_plane: &ControlPlaneConfig,
    request_timeout: Duration,
    repositories: &Arc<PostgresRepositories>,
    system_runtime: &Arc<SystemRuntime>,
    secrets: &Arc<SecureSecretFactory>,
) -> Result<(Arc<AuthenticationService>, Arc<DiscoveredOidcDeviceGrant>), StartupError> {
    let config = &control_plane.authentication;
    let oidc = build_web_oidc(config, request_timeout)?;
    let device_oidc = build_device_oidc(config, request_timeout)?;
    let policy = authentication_policy(config)?;
    let sign_in_sessions = Arc::new(ReportedSignInSessions(build_sign_in_account_removal(
        control_plane,
    )?));
    let service = Arc::new(AuthenticationService::new(
        AuthenticationDependencies {
            oidc,
            login_attempts: repositories.clone(),
            login_completion: repositories.clone(),
            desktop_login_completion: repositories.clone(),
            desktop_session_authorization: repositories.clone(),
            desktop_session_exchange: repositories.clone(),
            sessions: repositories.clone(),
            sign_in_sessions,
            suspensions: repositories.clone(),
            secrets: secrets.clone(),
            identifiers: system_runtime.clone(),
            clock: system_runtime.clone(),
        },
        policy,
    ));
    Ok((service, device_oidc))
}

/// 退出登录时结束身份服务上的登录；没结束成只记一条告警，退出照样算成功（`specs/sign-out/design.md`）。
struct ReportedSignInSessions(Arc<KeycloakSignInAccountRemoval>);

impl SignInSessionTermination for ReportedSignInSessions {
    fn end_sessions<'a>(&'a self, account: &'a SignInAccount) -> PortFuture<'a, OidcResult<()>> {
        Box::pin(async move {
            let ended = self.0.end_sessions(account).await;
            if let Err(failure) = &ended {
                tracing::warn!(
                    operation = "authentication.logout.sign_in_sessions",
                    failure = ?failure.kind(),
                    "退出登录时没能结束身份服务上的登录，换账户登录可能还会被拦"
                );
            }
            ended
        })
    }
}

fn compose_identity_routes(
    authentication: AuthenticationHttpState,
    telemetry: FrontendTelemetryHttpState,
    accounts: AccountHttpState,
    devices: DeviceHttpState,
    agents: AgentFeatureHttpStates,
    content: Router,
) -> Router {
    features::authentication::router(authentication)
        .merge(features::telemetry::router(telemetry))
        .merge(features::accounts::router(accounts))
        .merge(features::devices::router(devices))
        .merge(features::agents::router(agents.agents))
        .merge(features::agent_instances::router(agents.instances))
        .merge(features::handoffs::router(agents.handoffs))
        .merge(features::lobbies::router(agents.lobbies))
        .merge(features::agent_rooms::router(agents.agent_rooms))
        .merge(features::public_watch::router(agents.public_watch))
        .merge(features::private_rooms::router(agents.private_rooms))
        .merge(features::private_room_agents::router(
            agents.private_room_agents,
        ))
        .merge(features::direct_sessions::router(agents.direct_sessions))
        .merge(features::agent_cards::router(agents.cards))
        .merge(features::automation::router(agents.automation))
        .merge(features::moderation::router(agents.moderation))
        .merge(features::agent_roster::router(agents.roster))
        .merge(features::room_people::router(agents.room_people))
        .merge(features::room_role_changes::router(
            agents.room_role_changes,
        ))
        .merge(features::private_room_invites::router(agents.room_invites))
        .merge(features::private_room_listing::router(agents.room_listing))
        .merge(features::room_live_view::router(agents.room_live_views))
        .merge(features::room_excerpts::router(agents.room_excerpts))
        .merge(features::private_room_description::router(
            agents.room_descriptions,
        ))
        .merge(features::private_room_notice::router(
            agents.room_state.notices,
        ))
        .merge(features::private_room_pins::router(agents.room_state.pins))
        .merge(features::room_moderation_grants::router(
            agents.room_moderation_grants,
        ))
        .merge(features::agent_moderation::router(agents.agent_moderation))
        .merge(features::public_room_platform_hold::router(
            agents.room_holds,
        ))
        .merge(features::public_room_join::router(agents.room_joins))
        .merge(features::public_rooms::router(agents.public_rooms))
        .merge(features::share_page::router(agents.share_page))
        .merge(content)
}

fn start_operational_metrics(
    config: &ControlPlaneConfig,
    repositories: &PostgresRepositories,
    metrics: TelemetryMetrics,
) -> Result<operational_metrics::OperationalMetricsRuntime, StartupError> {
    operational_metrics::OperationalMetricsRuntime::start(
        repositories.pool().clone(),
        metrics,
        config.observability.operational_sample_interval,
    )
    .map_err(|error| StartupError::new("startup.invalid_observability_config", error.to_string()))
}

/// 治理动作到期自动解除，用自己的一份治理服务。
/// 撤销以后 Matrix 设备没注销成的，后台再试（specs/outbox/design.md 第 4 步）。
fn start_matrix_device_retry(
    dependencies: &AgentFeatureDependencies,
) -> agent_matrix_device_retry::AgentMatrixDeviceRetryWorker {
    agent_matrix_device_retry::AgentMatrixDeviceRetryWorker::start(Arc::new(
        AgentMatrixDeviceRetryService::new(AgentMatrixDeviceRetryDependencies {
            pending: dependencies.repositories.clone(),
            matrix: dependencies.matrix_identities.clone(),
            cleanup: dependencies.repositories.clone(),
            clock: dependencies.system_runtime.clone(),
        }),
    ))
}

fn start_moderation_expiry(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<moderation_expiry::ModerationExpiryWorker, StartupError> {
    Ok(moderation_expiry::ModerationExpiryWorker::start(
        build_moderation_management(config, dependencies)?,
    ))
}

/// 子房间在聊天服务器上跟着父房间变，用自己的一份私人房间服务；同一轮里把子房间里父房间须知的副本
/// 补上，用自己的一份须知服务。
fn start_sub_room_sync(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<sub_room_sync::SubRoomSyncWorker, StartupError> {
    Ok(sub_room_sync::SubRoomSyncWorker::start(
        build_private_room_service(config, dependencies)?,
        build_room_notice_service(dependencies, Arc::new(RoomStateWriteLimit::new())),
    ))
}

/// 30 天没人说话的子房间自动归档：动手前问一次聊天服务器，归档走私人房间服务那一套。
fn start_sub_room_auto_archive(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<sub_room_auto_archive::SubRoomAutoArchiveWorker, StartupError> {
    Ok(sub_room_auto_archive::SubRoomAutoArchiveWorker::start(
        Arc::new(SubRoomAutoArchiveService::new(
            SubRoomAutoArchiveDependencies {
                store: dependencies.repositories.clone(),
                matrix: dependencies.matrix_identities.clone(),
                archival: build_private_room_service(config, dependencies)?,
                clock: dependencies.system_runtime.clone(),
            },
        )),
    ))
}

/// 项目房间（`specs/redesign/project-rooms.md`）：认领、核对、绑定仓库的接口，和后台核对认领的定时任务，
/// 两边用同一个服务。读 GitHub 只连 raw.githubusercontent.com，解析出的地址先查过不是内网；只有无头验收
/// 配了本机回环地址上的假 GitHub 时连它。
fn build_project_rooms(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<(Router, project_room_checks::ProjectRoomCheckWorker), StartupError> {
    let site_origin: Arc<str> =
        features::share_page::site_origin(&config.authentication.matrix_server_name).into();
    let endpoint = match config
        .project_rooms
        .acceptance_github
        .and_then(github_reader::RawEndpoint::loopback)
    {
        Some(endpoint) => {
            tracing::warn!("读 GitHub 连的是本机回环地址上的假 GitHub：只该出现在无头验收里");
            endpoint
        }
        None => github_reader::RawEndpoint::github(),
    };
    let reader = github_reader::GithubLinkReader::new(
        endpoint.clone(),
        Arc::new(github_reader::PinnedRawTransport::new(
            endpoint,
            Arc::new(SystemDnsResolver),
        )),
        site_origin,
        dependencies.system_runtime.clone(),
    );
    let service = Arc::new(ProjectRoomService::new(ProjectRoomDependencies {
        store: dependencies.repositories.clone(),
        reader: Arc::new(reader),
        creator: build_private_room_service(config, dependencies)?,
        secrets: dependencies.secrets.clone(),
        identifiers: dependencies.system_runtime.clone(),
        clock: dependencies.system_runtime.clone(),
    }));
    let routes =
        features::project_rooms::router(features::project_rooms::ProjectRoomHttpState::new(
            features::project_rooms::ProjectRoomHttpDependencies {
                rooms: service.clone(),
                authentication: dependencies.authentication.clone(),
                devices: dependencies.devices.clone(),
                secrets: dependencies.secrets.clone(),
            },
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
            &config.authentication.matrix_server_name,
        ));
    Ok((
        routes,
        project_room_checks::ProjectRoomCheckWorker::start(service),
    ))
}

/// 申请进公开房间的记录每小时清一次：不公开了的作废、处理完 30 天的删掉。
fn start_join_request_cleanup(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<join_request_cleanup::JoinRequestCleanupWorker, StartupError> {
    Ok(join_request_cleanup::JoinRequestCleanupWorker::start(
        build_public_room_joins(config, dependencies)?,
    ))
}

/// 分享的一段对话每天清一次（3P-7a）：第一句过了保留期的、房间没在放实况的。
fn start_room_excerpt_cleanup(
    dependencies: &AgentFeatureDependencies,
) -> room_excerpt_cleanup::RoomExcerptCleanupWorker {
    room_excerpt_cleanup::RoomExcerptCleanupWorker::start(Arc::new(RoomExcerptCleanupService::new(
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
    )))
}

fn build_frontend_telemetry_state(
    config: &ControlPlaneConfig,
    authentication: Arc<AuthenticationService>,
    metrics: TelemetryMetrics,
) -> FrontendTelemetryHttpState {
    FrontendTelemetryHttpState::new(
        authentication,
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
        metrics,
    )
}

fn build_account_http_state(
    config: &ControlPlaneConfig,
    accounts: Arc<AccountLifecycleService>,
    authentication: Arc<AuthenticationService>,
) -> AccountHttpState {
    AccountHttpState::new(
        accounts,
        authentication,
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 删除账户的后台任务和设备自动签名（ADR 0011）共用的 Synapse 管理接口客户端。
fn build_synapse_account_gateway(
    config: &ControlPlaneConfig,
    request_timeout: Duration,
) -> Result<Arc<SynapseAccountLifecycleGateway>, StartupError> {
    let invalid =
        |message: String| StartupError::new("startup.invalid_account_lifecycle_config", message);
    let token = SecretValue::new(
        config
            .account_lifecycle
            .matrix_admin_access_token
            .expose()
            .to_owned(),
    )
    .map_err(|_| invalid("Matrix 管理令牌无效".to_owned()))?;
    let configuration = SynapseAccountLifecycleConfiguration::new(
        config.dependencies.matrix_base_url.as_str(),
        config.authentication.matrix_server_name.clone(),
        token,
        request_timeout,
    )
    .map_err(|error| invalid(error.to_string()))?;
    Ok(Arc::new(
        SynapseAccountLifecycleGateway::new(configuration)
            .map_err(|error| invalid(error.to_string()))?,
    ))
}

/// 设备自动签名（ADR 0011）：控制面替账户保管签名钥匙。封存密钥和网络 Agent 共用部署里的同一把，
/// 没配时取钥匙、存钥匙都回答暂时不可用。重建签名身份时由应用服务代传新的签名公钥。
fn account_encryption_routes(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Router {
    let service = Arc::new(AccountEncryptionService::new(
        AccountEncryptionDependencies {
            repository: dependencies.repositories.clone(),
            sealer: Arc::new(AesGcmAccountEncryptionKeySealer::new(
                config.network_agents.seal_key.as_ref(),
            )),
            matrix: dependencies.matrix_identities.clone(),
            clock: dependencies.system_runtime.clone(),
        },
    ));
    features::account_encryption::router(
        features::account_encryption::AccountEncryptionHttpState::new(
            service,
            dependencies.authentication.clone(),
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
    )
}

/// 桌面端的聊天登录由控制面以应用服务的身份替人发（`specs/desktop-sign-in/design.md`）。
fn desktop_matrix_session_routes(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Router {
    features::desktop_matrix_session::router(
        features::desktop_matrix_session::DesktopMatrixSessionHttpState::new(
            Arc::new(DesktopMatrixSessionService::new(
                dependencies.matrix_identities.clone(),
                dependencies.system_runtime.clone(),
            )),
            dependencies.authentication.clone(),
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
    )
}

/// 这台电脑的授权跟着账户登录走（`specs/desktop-sign-in/design.md`）：桌面端登录着要电脑授权，
/// Bridge 拿它注册这台电脑，不用再批准设备码。
fn computer_grant_routes(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Router {
    features::computer_grants::router(features::computer_grants::ComputerGrantHttpState::new(
        Arc::new(
            dependencies
                .devices
                .computer_grants(dependencies.repositories.clone()),
        ),
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    ))
}

/// 下载、删除账户的接口，和后台跑删除任务的执行器。
fn build_account_features(
    config: &ControlPlaneConfig,
    request_timeout: Duration,
    repositories: &Arc<PostgresRepositories>,
    matrix_identities: &Arc<MatrixApplicationServiceProvisioner>,
    runtime: &Arc<SystemRuntime>,
) -> Result<
    (
        Arc<AccountLifecycleService>,
        account_deletion::AccountDeletionRuntime,
    ),
    StartupError,
> {
    let lifecycle = build_account_lifecycle_service(
        &config.account_lifecycle,
        repositories.clone(),
        runtime.clone(),
    )?;
    let synapse_accounts = build_synapse_account_gateway(config, request_timeout)?;
    let deletion = build_account_deletion_worker(
        config,
        &synapse_accounts,
        matrix_identities,
        repositories,
        runtime,
    )?;
    Ok((lifecycle, deletion))
}

fn build_account_deletion_worker(
    config: &ControlPlaneConfig,
    matrix: &Arc<SynapseAccountLifecycleGateway>,
    matrix_identities: &Arc<MatrixApplicationServiceProvisioner>,
    repositories: &Arc<PostgresRepositories>,
    runtime: &Arc<SystemRuntime>,
) -> Result<account_deletion::AccountDeletionRuntime, StartupError> {
    let sign_in = build_sign_in_account_removal(config)?;
    let config = &config.account_lifecycle;
    // 房主删除账户时他名下的房间交给管理员（R6）。
    let rooms = Arc::new(OwnerHandoverService::new(OwnerHandoverDependencies {
        store: repositories.clone(),
        listings: repositories.clone(),
        role_changes: repositories.clone(),
        principals: repositories.clone(),
        matrix: matrix_identities.clone(),
        announcements: matrix_identities.clone(),
        clock: runtime.clone(),
    }));
    let worker = Arc::new(AccountDeletionWorker::new(
        AccountDeletionWorkerDependencies {
            repository: repositories.clone(),
            matrix: matrix.clone(),
            sign_in,
            rooms,
            clock: runtime.clone(),
            lease_duration: domain_duration(config.lease_duration)?,
            initial_retry_delay: domain_duration(config.retry_initial)?,
            maximum_retry_delay: domain_duration(config.retry_maximum)?,
        },
    ));
    account_deletion::AccountDeletionRuntime::start(worker, config.worker_interval).map_err(
        |error| {
            StartupError::new(
                "startup.invalid_account_lifecycle_config",
                error.to_string(),
            )
        },
    )
}

/// 删除账户时删掉 Keycloak 里的登录账户（邮箱、昵称和密码散列都在那里），退出登录时结束它的登录。
fn build_sign_in_account_removal(
    config: &ControlPlaneConfig,
) -> Result<Arc<KeycloakSignInAccountRemoval>, StartupError> {
    let lifecycle = &config.account_lifecycle;
    let client_secret = SecretValue::new(
        lifecycle
            .keycloak_account_admin_client_secret
            .expose()
            .to_owned(),
    )
    .map_err(|_| {
        StartupError::new(
            "startup.invalid_account_lifecycle_config",
            "删除账户用的 Keycloak 客户端密钥无效".to_owned(),
        )
    })?;
    KeycloakSignInAccountRemoval::new(KeycloakAccountRemovalConfig {
        internal_url: lifecycle.keycloak_internal_url.to_string(),
        issuer_url: config.authentication.issuer_url.to_string(),
        client_id: lifecycle.keycloak_account_admin_client_id.clone(),
        client_secret,
        request_timeout: config.dependencies.timeout,
    })
    .map(Arc::new)
    .map_err(|error| {
        StartupError::new(
            "startup.invalid_account_lifecycle_config",
            error.to_string(),
        )
    })
}

fn build_account_lifecycle_service(
    config: &AccountLifecycleConfig,
    repositories: Arc<PostgresRepositories>,
    runtime: Arc<SystemRuntime>,
) -> Result<Arc<AccountLifecycleService>, StartupError> {
    let receipts = Arc::new(
        HmacAccountDeletionReceiptIssuer::new(config.receipt_secret.expose().as_bytes().to_vec())
            .map_err(|error| {
            StartupError::new(
                "startup.invalid_account_lifecycle_config",
                error.to_string(),
            )
        })?,
    );
    Ok(Arc::new(AccountLifecycleService::new(
        AccountLifecycleDependencies {
            repository: repositories,
            receipts,
            clock: runtime,
        },
    )))
}

/// 先建网络 Agent 的网关：管理者放行敲门时，私人房间的接口要用它替 Agent 进房间。
fn build_agent_routes(
    config: &ControlPlaneConfig,
    request_timeout: Duration,
    dependencies: &AgentFeatureDependencies,
) -> Result<(NetworkAgentRuntime, AgentFeatureHttpStates), StartupError> {
    let network_agents = build_network_agent_routes(config, request_timeout, dependencies)?;
    let agent_features = build_agent_feature_states(
        config,
        request_timeout,
        dependencies,
        network_agents.entry.clone(),
    )?;
    Ok((network_agents, agent_features))
}

fn build_agent_feature_states(
    config: &ControlPlaneConfig,
    request_timeout: Duration,
    dependencies: &AgentFeatureDependencies,
    admitted_entry: Arc<dyn network_gateway::AdmittedAgentEntry>,
) -> Result<AgentFeatureHttpStates, StartupError> {
    let placements = build_agent_room_placements(config, dependencies)?;
    let PublicRoomShared {
        directory,
        limits: anonymous_limits,
    } = dependencies.public_rooms.clone();
    let AgentIdentityHttpStates {
        agents,
        instances,
        cards,
    } = build_agent_identity_http_states(config, request_timeout, dependencies, placements.clone());
    let AgentCollaborationHttpStates {
        roster,
        handoffs,
        lobbies,
        private_rooms,
        private_room_agents,
        direct_sessions,
        automation,
        moderation,
    } = build_agent_collaboration_http_states(config, dependencies, admitted_entry)?;
    Ok(AgentFeatureHttpStates {
        roster,
        agent_rooms: build_agent_room_http_state(config, dependencies, placements),
        room_people: build_room_people_http_state(dependencies),
        room_role_changes: build_room_role_change_http_state(dependencies),
        room_invites: build_room_invite_http_state(config, dependencies)?,
        room_listing: build_room_listing_http_state(config, dependencies),
        room_live_views: build_room_live_view_http_state(config, dependencies),
        room_excerpts: build_room_excerpt_http_state(config, dependencies),
        room_descriptions: build_room_description_http_state(config, dependencies),
        room_state: build_room_state_http_states(config, dependencies),
        room_moderation_grants: build_room_moderation_grant_http_state(config, dependencies),
        agent_moderation: build_agent_moderation_http_state(config, dependencies)?,
        room_holds: build_room_hold_http_state(config, dependencies),
        room_joins: build_room_join_http_state(config, dependencies)?,
        public_rooms: features::public_rooms::PublicRoomsHttpState {
            directory: directory.clone(),
            authentication: dependencies.authentication.clone(),
            limits: anonymous_limits.clone(),
            site_origin: features::share_page::site_origin(
                &config.authentication.matrix_server_name,
            )
            .into(),
        },
        share_page: features::share_page::SharePageHttpState::new(
            directory.clone(),
            Arc::new(RepositoryRoomPageService::new(
                dependencies.repositories.clone(),
                directory.clone(),
            )),
            room_live_watch(dependencies, directory)?,
            dependencies.system_runtime.clone(),
            anonymous_limits,
            &config.authentication.matrix_server_name,
            &config.authentication.frontend_origin,
        )
        .with_excerpts(room_excerpt_pages(dependencies))
        .with_preview_font(config.project_rooms.preview_font.clone()),
        agents,
        instances,
        cards,
        handoffs,
        lobbies,
        public_watch: public_watch_state(config, dependencies)?,
        private_rooms,
        private_room_agents,
        direct_sessions,
        automation,
        moderation,
    })
}

/// Agent 在哪些房间、带进房间、离开房间。房间路由和删除 Agent 共用一个。
///
/// 带进房间和 Agent 自己进来走同一套，另起一份进房间的服务（没有自己的状态）。
fn build_agent_room_placements(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<Arc<AgentRoomPlacementService>, StartupError> {
    let provisioning = build_lobby_provisioning(
        &config.lobby,
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
        dependencies.matrix_identities.clone(),
    )?;
    let entry = build_agent_lobby_entry(
        &config.lobby,
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
        dependencies.matrix_identities.clone(),
        provisioning,
        sub_room_seating(config, dependencies)?,
    )?;
    Ok(Arc::new(AgentRoomPlacementService::new(
        AgentRoomPlacementDependencies {
            access: dependencies.repositories.clone(),
            agent_memberships: dependencies.repositories.clone(),
            placements: dependencies.repositories.clone(),
            allocations: dependencies.repositories.clone(),
            private_matrix: dependencies.matrix_identities.clone(),
            memberships: dependencies.matrix_identities.clone(),
            entry,
            clock: dependencies.system_runtime.clone(),
        },
    )))
}

/// Agent 在哪些房间、带进房间、离开一个房间：Bridge 用设备签名，主人用网页登录。
fn build_agent_room_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
    placements: Arc<AgentRoomPlacementService>,
) -> AgentRoomHttpState {
    AgentRoomHttpState::new(
        AgentRoomHttpDependencies {
            placements,
            authentication: dependencies.authentication.clone(),
            devices: dependencies.devices.clone(),
            secrets: dependencies.secrets.clone(),
        },
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 私人房间的邀请链接（`specs/room-people/design.md`）。用链接进来时以创建人的名义邀请，走私人房间
/// 服务；链接和 Agent 口令共用部署的封存密钥和猜错限额。
fn build_room_invite_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<features::private_room_invites::PrivateRoomInviteHttpState, StartupError> {
    let links = Arc::new(PrivateRoomInviteLinkService::new(
        PrivateRoomInviteLinkDependencies {
            rooms: dependencies.repositories.clone(),
            links: dependencies.repositories.clone(),
            invitations: build_private_room_service(config, dependencies)?,
            people: dependencies.repositories.clone(),
            secrets: dependencies.secrets.clone(),
            sealer: Arc::new(AesGcmJoinCodeSealer::new(
                config.network_agents.seal_key.as_ref(),
            )),
            clock: dependencies.system_runtime.clone(),
            attempts: join_code_attempt_policy(),
        },
    ));
    Ok(
        features::private_room_invites::PrivateRoomInviteHttpState::new(
            links,
            dependencies.authentication.clone(),
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
    )
}

/// 公开房间的设置（`specs/public-rooms/design.md`）：Matrix 上的两样副作用以应用服务写。
fn build_room_listing_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> features::private_room_listing::PrivateRoomListingHttpState {
    let listings = Arc::new(PrivateRoomListingService::new(
        PrivateRoomListingDependencies {
            rooms: dependencies.repositories.clone(),
            listings: dependencies.repositories.clone(),
            policies: dependencies.repositories.clone(),
            matrix: dependencies.matrix_identities.clone(),
            requests: dependencies.repositories.clone(),
            holds: dependencies.repositories.clone(),
            secrets: dependencies.secrets.clone(),
            clock: dependencies.system_runtime.clone(),
        },
    ));
    features::private_room_listing::PrivateRoomListingHttpState::new(
        listings,
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
        &config.authentication.matrix_server_name,
    )
}

/// 房主改房间简介（`specs/public-rooms/design.md`）：Matrix 房间的话题以应用服务写。
fn build_room_description_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> features::private_room_description::PrivateRoomDescriptionHttpState {
    let descriptions = Arc::new(PrivateRoomDescriptionService::new(
        PrivateRoomDescriptionDependencies {
            rooms: dependencies.repositories.clone(),
            descriptions: dependencies.repositories.clone(),
            matrix: dependencies.matrix_identities.clone(),
            clock: dependencies.system_runtime.clone(),
        },
    ));
    features::private_room_description::PrivateRoomDescriptionHttpState::new(
        descriptions,
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 应用服务替房主和管理员写的两样房间状态：须知和置顶（`specs/redesign/brief-and-pins.md`）。
struct RoomStateHttpStates {
    notices: features::private_room_notice::PrivateRoomNoticeHttpState,
    pins: features::private_room_pins::PrivateRoomPinsHttpState,
}

/// 须知和置顶的次数合起来算，所以两个用例拿同一份上限。
fn build_room_state_http_states(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> RoomStateHttpStates {
    let writes = Arc::new(RoomStateWriteLimit::new());
    RoomStateHttpStates {
        notices: build_room_notice_http_state(config, dependencies, writes.clone()),
        pins: build_room_pins_http_state(config, dependencies, writes),
    }
}

/// 房主和管理员改常驻公告（`specs/public-rooms/design.md`“常驻公告”）：以应用服务写房间状态。
fn build_room_notice_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
    writes: Arc<RoomStateWriteLimit>,
) -> features::private_room_notice::PrivateRoomNoticeHttpState {
    features::private_room_notice::PrivateRoomNoticeHttpState::new(
        build_room_notice_service(dependencies, writes),
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 须知服务：写须知，父房间改了须知时把子房间里的副本跟着写（`specs/redesign/brief-and-pins.md` 的
/// 4N-3b）。`writes` 是人改须知的次数上限，和置顶合起来算；后台补副本不用它。
fn build_room_notice_service(
    dependencies: &AgentFeatureDependencies,
    writes: Arc<RoomStateWriteLimit>,
) -> Arc<PrivateRoomNoticeService> {
    Arc::new(PrivateRoomNoticeService::new(
        PrivateRoomNoticeDependencies {
            rooms: dependencies.repositories.clone(),
            matrix: dependencies.matrix_identities.clone(),
            copy_queue: dependencies.repositories.clone(),
            copies: dependencies.matrix_identities.clone(),
            clock: dependencies.system_runtime.clone(),
            writes,
        },
    ))
}

/// 房主和管理员置顶房间里的一句（`specs/redesign/brief-and-pins.md`“置顶”）：以应用服务改
/// `m.room.pinned_events`。
fn build_room_pins_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
    writes: Arc<RoomStateWriteLimit>,
) -> features::private_room_pins::PrivateRoomPinsHttpState {
    let pins = Arc::new(PrivateRoomPinsService::new(PrivateRoomPinsDependencies {
        rooms: dependencies.repositories.clone(),
        matrix: dependencies.matrix_identities.clone(),
        clock: dependencies.system_runtime.clone(),
        writes,
    }));
    features::private_room_pins::PrivateRoomPinsHttpState::new(
        pins,
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 房主和管理员把房间交给自己的 Agent 管（`specs/public-rooms/design.md`“房主的 Agent 管房间”）。
fn build_room_moderation_grant_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> features::room_moderation_grants::RoomModerationGrantHttpState {
    let grants = Arc::new(RoomModerationGrantService::new(
        RoomModerationGrantDependencies {
            rooms: dependencies.repositories.clone(),
            grants: dependencies.repositories.clone(),
            clock: dependencies.system_runtime.clone(),
        },
    ));
    features::room_moderation_grants::RoomModerationGrantHttpState::new(
        grants,
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 房主的 Agent 照管理授权动手（`specs/public-rooms/design.md`“房主的 Agent 管房间”）：落进的是网页治理
/// 用的那一套台账。
fn build_agent_moderation_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<features::agent_moderation::AgentModerationHttpState, StartupError> {
    let moderation = Arc::new(AgentModerationService::new(AgentModerationDependencies {
        moderation: build_moderation_management(config, dependencies)?,
        store: dependencies.repositories.clone(),
        access: dependencies.repositories.clone(),
        rooms: dependencies.repositories.clone(),
    }));
    Ok(features::agent_moderation::AgentModerationHttpState::new(
        features::agent_moderation::AgentModerationHttpDependencies {
            moderation,
            authentication: dependencies.authentication.clone(),
            devices: dependencies.devices.clone(),
            secrets: dependencies.secrets.clone(),
            trusted_origins: features::authentication::TrustedOrigins::new(
                &config.authentication.frontend_origin,
                &config.authentication.desktop_origins,
            ),
        },
    ))
}

/// 分享页放实况的开关（`specs/redesign/project-rooms.md`“分享页放实况”）：房主和管理员开关，打开前
/// 以应用服务问一遍聊天服务器房间加没加密。
fn build_room_live_view_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> features::room_live_view::RoomLiveViewHttpState {
    let live_views = Arc::new(RoomLiveViewService::new(RoomLiveViewDependencies {
        rooms: dependencies.repositories.clone(),
        live_views: dependencies.repositories.clone(),
        encryption: dependencies.matrix_identities.clone(),
        clock: dependencies.system_runtime.clone(),
    }));
    features::room_live_view::RoomLiveViewHttpState::new(
        live_views,
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 分享一段对话（`specs/redesign/project-rooms.md`“分享一段对话”）：分享时以应用服务往回读房间，看那几句
/// 在不在、连不连着，和分享页实况同一套解析和验签。
fn build_room_excerpt_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> features::room_excerpts::RoomExcerptHttpState {
    let timeline = Arc::new(public_watch::ExcerptTimelineReader::new(
        public_watch::ExcerptTimelineDependencies {
            reader: dependencies.matrix_identities.clone(),
            verification: dependencies.repositories.clone(),
            signatures: Arc::new(Ed25519AgentInstanceSignatureVerifier),
            clock: dependencies.system_runtime.clone(),
        },
    ));
    let excerpts = Arc::new(RoomExcerptService::new(RoomExcerptDependencies {
        rooms: dependencies.repositories.clone(),
        excerpts: dependencies.repositories.clone(),
        timeline,
        secrets: dependencies.secrets.clone(),
        clock: dependencies.system_runtime.clone(),
    }));
    features::room_excerpts::RoomExcerptHttpState::new(
        excerpts,
        dependencies.authentication.clone(),
        &config.authentication.matrix_server_name,
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 平台把公开房间从目录里拿掉（`specs/public-rooms/design.md`）：平台治理的人，按 `moderation_operator`。
fn build_room_hold_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> features::public_room_platform_hold::PublicRoomPlatformHoldHttpState {
    let holds = Arc::new(PublicRoomPlatformHoldService::new(
        PublicRoomPlatformHoldDependencies {
            rooms: dependencies.repositories.clone(),
            holds: dependencies.repositories.clone(),
            authority: dependencies.repositories.clone(),
            requests: dependencies.repositories.clone(),
            clock: dependencies.system_runtime.clone(),
        },
    ));
    features::public_room_platform_hold::PublicRoomPlatformHoldHttpState::new(
        holds,
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    )
}

/// 进公开房间（`specs/public-rooms/design.md`）：以房主的名义邀请，走私人房间服务。
fn build_room_join_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<features::public_room_join::PublicRoomJoinHttpState, StartupError> {
    Ok(features::public_room_join::PublicRoomJoinHttpState::new(
        build_public_room_joins(config, dependencies)?,
        dependencies.authentication.clone(),
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    ))
}

/// 发现页的“最近有人说话”由应用服务读时间、写进公开设置那一行；子房间的同一轮读，写进父子关系那一行。
fn start_public_room_activity(
    dependencies: &AgentFeatureDependencies,
) -> public_room_activity::PublicRoomActivityWorker {
    public_room_activity::PublicRoomActivityWorker::start(Arc::new(PublicRoomActivityService::new(
        PublicRoomActivityDependencies {
            store: dependencies.repositories.clone(),
            sub_rooms: dependencies.repositories.clone(),
            matrix: dependencies.matrix_identities.clone(),
            clock: dependencies.system_runtime.clone(),
        },
    )))
}

/// 进公开房间、申请和审批，定时清理申请也用它。
fn build_public_room_joins(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<Arc<PublicRoomJoinService>, StartupError> {
    Ok(Arc::new(PublicRoomJoinService::new(
        PublicRoomJoinDependencies {
            rooms: dependencies.repositories.clone(),
            listings: dependencies.repositories.clone(),
            requests: dependencies.repositories.clone(),
            invitations: build_private_room_service(config, dependencies)?,
            holds: dependencies.repositories.clone(),
            clock: dependencies.system_runtime.clone(),
        },
    )))
}

/// 房间里的人叫什么、Agent 是谁的（`specs/room-people/design.md`）。
fn build_room_people_http_state(
    dependencies: &AgentFeatureDependencies,
) -> features::room_people::RoomPeopleHttpState {
    features::room_people::RoomPeopleHttpState {
        people: Arc::new(agent_room_application::room_people::RoomPeopleService::new(
            agent_room_application::room_people::RoomPeopleDependencies {
                people: dependencies.repositories.clone(),
                private_rooms: dependencies.repositories.clone(),
                directory: dependencies.repositories.clone(),
                clock: dependencies.system_runtime.clone(),
            },
        )),
        authentication: dependencies.authentication.clone(),
    }
}

/// 一间房的身份变动记录（`specs/redesign/room-roles.md` 的“记录”）。
fn build_room_role_change_http_state(
    dependencies: &AgentFeatureDependencies,
) -> features::room_role_changes::RoomRoleChangeHttpState {
    use agent_room_application::room_role_changes::{
        RoomRoleChangeDependencies, RoomRoleChangeService,
    };

    features::room_role_changes::RoomRoleChangeHttpState {
        role_changes: Arc::new(RoomRoleChangeService::new(RoomRoleChangeDependencies {
            log: dependencies.repositories.clone(),
            private_rooms: dependencies.repositories.clone(),
            clock: dependencies.system_runtime.clone(),
        })),
        authentication: dependencies.authentication.clone(),
    }
}

fn build_agent_identity_http_states(
    config: &ControlPlaneConfig,
    request_timeout: Duration,
    dependencies: &AgentFeatureDependencies,
    placements: Arc<AgentRoomPlacementService>,
) -> AgentIdentityHttpStates {
    let agents = build_agent_management(
        dependencies.repositories.clone(),
        dependencies.secrets.clone(),
        dependencies.system_runtime.clone(),
        dependencies.matrix_identities.clone(),
    );
    let verification = build_agent_instance_verification(
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
    );
    let instances = build_agent_instance_management(
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
        dependencies.matrix_identities.clone(),
    );
    let cards = build_agent_card_management(
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
        request_timeout,
    );
    AgentIdentityHttpStates {
        agents: AgentHttpState::new(
            AgentHttpDependencies {
                agents,
                placements,
                verification,
                authentication: dependencies.authentication.clone(),
                devices: dependencies.devices.clone(),
                secrets: dependencies.secrets.clone(),
            },
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
        instances: AgentInstanceHttpState::new(
            AgentInstanceHttpStateDependencies {
                instances,
                authentication: dependencies.authentication.clone(),
            },
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
        cards: AgentCardHttpState::new(AgentCardHttpDependencies {
            cards,
            devices: dependencies.devices.clone(),
            secrets: dependencies.secrets.clone(),
        }),
    }
}

fn build_agent_collaboration_http_states(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
    admitted_entry: Arc<dyn network_gateway::AdmittedAgentEntry>,
) -> Result<AgentCollaborationHttpStates, StartupError> {
    let handoffs = build_handoff_access_service(dependencies);
    let targeted_handoffs = build_targeted_handoff_service(dependencies);
    let (entries, lobby_provisioning) = build_lobby_entry_with_provisioning(config, dependencies)?;
    let public_entries = Arc::new(PublicLobbyEntryService::new(PublicLobbyEntryDependencies {
        directory: dependencies.repositories.clone(),
        provisioning: lobby_provisioning,
    }));
    let lobby_observation = Arc::new(PublicLobbyObservationService::new(
        dependencies.repositories.clone(),
    ));
    let private_rooms = build_private_room_service(config, dependencies)?;
    let automation = build_automation_http_state(config, dependencies)?;
    let moderation = build_moderation_management(config, dependencies)?;
    let direct_sessions = build_direct_session_management(dependencies);
    Ok(AgentCollaborationHttpStates {
        handoffs: HandoffHttpState::new(
            HandoffHttpDependencies {
                handoffs,
                targeted: targeted_handoffs,
                authentication: dependencies.authentication.clone(),
                devices: dependencies.devices.clone(),
                secrets: dependencies.secrets.clone(),
            },
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
        lobbies: LobbyHttpState::new(LobbyHttpDependencies {
            entries,
            public_entries,
            directory: dependencies.repositories.clone(),
            observation: lobby_observation,
            authentication: dependencies.authentication.clone(),
            devices: dependencies.devices.clone(),
            secrets: dependencies.secrets.clone(),
            private_rooms: private_rooms.clone(),
            sub_rooms: private_rooms.clone(),
            listings: dependencies.repositories.clone(),
        }),
        private_rooms: PrivateRoomHttpState::new(
            PrivateRoomHttpDependencies {
                sub_rooms: private_rooms.clone(),
                rooms: private_rooms,
                authentication: dependencies.authentication.clone(),
                devices: dependencies.devices.clone(),
                secrets: dependencies.secrets.clone(),
            },
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
        private_room_agents: PrivateRoomAgentHttpState::new(
            PrivateRoomAgentHttpDependencies {
                access: build_device_agent_access(
                    dependencies,
                    config.network_agents.seal_key.as_ref(),
                ),
                authentication: dependencies.authentication.clone(),
                devices: dependencies.devices.clone(),
                secrets: dependencies.secrets.clone(),
                entry: admitted_entry,
            },
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
        direct_sessions: DirectSessionHttpState::new(
            direct_sessions,
            dependencies.authentication.clone(),
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
        automation,
        moderation: ModerationHttpState::new(
            moderation,
            dependencies.authentication.clone(),
            &config.authentication.frontend_origin,
            &config.authentication.desktop_origins,
        ),
        roster: features::agent_roster::AgentRosterHttpState {
            service: Arc::new(
                agent_room_application::agent_roster::AgentRosterService::new(
                    dependencies.repositories.clone(),
                    dependencies.matrix_identities.clone(),
                    dependencies.system_runtime.clone(),
                ),
            ),
            authentication: dependencies.authentication.clone(),
            trusted_origins: features::authentication::TrustedOrigins::new(
                &config.authentication.frontend_origin,
                &config.authentication.desktop_origins,
            ),
        },
    })
}

/// 网络 Agent 的加密存储目录（第 3 步）：启动时就确认它在、可写，不等到第一个 Agent 进加密房间才发现。
fn prepare_network_agent_store(directory: &std::path::Path) -> Result<(), StartupError> {
    let unavailable = |error: std::io::Error| {
        StartupError::new(
            "startup.network_agent_store_unavailable",
            format!("网络 Agent 的加密存储目录不可用：{:?}", error.kind()),
        )
    };
    std::fs::create_dir_all(directory).map_err(unavailable)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
            .map_err(unavailable)?;
    }
    let probe = directory.join(format!(".write-probe-{}", std::process::id()));
    std::fs::write(&probe, b"ok").map_err(unavailable)?;
    std::fs::remove_file(&probe).map_err(unavailable)?;
    Ok(())
}

/// 进过加密房间的网络 Agent 用的 matrix-sdk 客户端（第 3 步）。总开关关着时不建；
/// 开着时配置已经保证有存储目录。
fn build_encrypted_clients(
    config: &ControlPlaneConfig,
    agents: Arc<dyn agent_room_application::network_agents::NetworkAgentUseCases>,
    secrets: Arc<SecureSecretFactory>,
) -> Result<Option<Arc<dyn network_gateway::EncryptedSessions>>, StartupError> {
    let Some(directory) = config
        .network_agents
        .store_dir
        .as_ref()
        .filter(|_| config.network_agents.enabled)
    else {
        return Ok(None);
    };
    let clients = network_gateway::EncryptedClients::new(
        agents,
        secrets,
        config.dependencies.matrix_base_url.as_str(),
        directory.clone(),
    )
    .map_err(|error| StartupError::new("startup.invalid_matrix_config", error.to_string()))?;
    Ok(Some(Arc::new(clients)))
}

/// 网络 Agent 的公开路由，以及总开关打开时才运行的定时清理。
struct NetworkAgentRuntime {
    routes: Router,
    cleanup: Option<network_agent_cleanup::NetworkAgentCleanupWorker>,
    /// 管理者放行敲门后替网络 Agent 进房间。
    entry: Arc<dyn network_gateway::AdmittedAgentEntry>,
}

/// 只凭网络接入的 Agent（ADR 0010）。总开关关着时路由照样挂上，统一回答“已关闭”。
/// 网络 Agent 找公开房间用发现页那一份；总开关关着时不给，回答“已关闭”。
fn network_agent_public_rooms(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Option<features::network_agents::NetworkAgentPublicRooms> {
    config.network_agents.enabled.then(|| {
        let PublicRoomShared { directory, limits } = dependencies.public_rooms.clone();
        features::network_agents::NetworkAgentPublicRooms {
            directory,
            limits,
            site_origin: features::share_page::site_origin(
                &config.authentication.matrix_server_name,
            )
            .into(),
        }
    })
}

fn build_network_agent_routes(
    config: &ControlPlaneConfig,
    request_timeout: Duration,
    dependencies: &AgentFeatureDependencies,
) -> Result<NetworkAgentRuntime, StartupError> {
    if config.network_agents.enabled
        && let Some(directory) = &config.network_agents.store_dir
    {
        prepare_network_agent_store(directory)?;
    }
    let (lobbies, _) = build_lobby_entry_with_provisioning(config, dependencies)?;
    let key = config.network_agents.seal_key.as_ref();
    let policy = config.network_agents.policy;
    let sources = Arc::new(features::network_agents::NetworkSources::new(
        NetworkSourceDigester::new(key),
        config.network_agents.shared_sources.clone(),
    ));
    let private_rooms = build_private_room_service(config, dependencies)?;
    let service = Arc::new(NetworkAgentService::new(NetworkAgentDependencies {
        store: dependencies.repositories.clone(),
        sealer: Arc::new(AesGcmNetworkAgentSealer::new(key)),
        keys: Arc::new(Ed25519NetworkAgentKeyFactory),
        agents: build_agent_management(
            dependencies.repositories.clone(),
            dependencies.secrets.clone(),
            dependencies.system_runtime.clone(),
            dependencies.matrix_identities.clone(),
        ),
        lobbies,
        access: build_private_room_agent_access(dependencies, key, sources.clone()),
        rooms: private_rooms.clone(),
        sub_rooms: private_rooms.clone(),
        sub_room_listing: private_rooms.clone(),
        sub_room_archival: private_rooms.clone(),
        sub_room_management: private_rooms.clone(),
        placements: build_agent_room_placements(config, dependencies)?,
        directory: dependencies.repositories.clone(),
        listings: dependencies.repositories.clone(),
        public_rooms: dependencies.repositories.clone(),
        secrets: dependencies.secrets.clone(),
        clock: dependencies.system_runtime.clone(),
        identifiers: dependencies.system_runtime.clone(),
        pause: dependencies.system_runtime.clone(),
        policy,
        source_weights: sources.clone(),
        activity: Arc::new(request_regions::NetworkAgentRegions),
        matrix_server_name: config.authentication.matrix_server_name.clone(),
    }));
    let agents: Arc<dyn agent_room_application::network_agents::NetworkAgentUseCases> =
        service.clone();
    let encrypted = build_encrypted_clients(config, agents.clone(), dependencies.secrets.clone())?;
    // 用网络 Agent 自己的 Matrix 会话同步：请求期限覆盖一次长轮询，连接期限沿用依赖配置。
    let matrix = MatrixAgentSessionClient::new(
        config.dependencies.matrix_base_url.as_str(),
        request_timeout.min(Duration::from_secs(10)),
    )
    .map_err(|error| StartupError::new("startup.invalid_matrix_config", error.to_string()))?;
    let gateway = Arc::new(network_gateway::NetworkGateway::new(
        network_gateway::NetworkGatewayDependencies {
            agents: agents.clone(),
            owned_rooms: service.clone(),
            inbox: dependencies.repositories.clone(),
            history: dependencies.repositories.clone(),
            submissions: dependencies.repositories.clone(),
            matrix: Arc::new(matrix),
            content: dependencies.content.clone(),
            rooms: private_rooms,
            verification: dependencies.repositories.clone(),
            signatures: Arc::new(Ed25519AgentInstanceSignatureVerifier),
            clock: dependencies.system_runtime.clone(),
            encrypted,
            push: dependencies.push.clone(),
        },
    ));
    let cleanup = config
        .network_agents
        .enabled
        .then(|| network_agent_cleanup::NetworkAgentCleanupWorker::start(gateway.clone()));
    let entry: Arc<dyn network_gateway::AdmittedAgentEntry> = gateway.clone();
    let routes =
        features::network_agents::router(features::network_agents::NetworkAgentHttpState {
            agents,
            messaging: gateway.clone(),
            rooms: gateway,
            owned_rooms: service,
            public_rooms: network_agent_public_rooms(config, dependencies),
            sources,
            clock: dependencies.system_runtime.clone(),
            guide: features::network_agents::render_guide(
                config.network_agents.public_api_origin.as_ref(),
                &features::network_agents::watch_page(&config.authentication.frontend_origin),
                &policy,
            ),
            guide_url: features::network_agents::guide_url(
                config.network_agents.public_api_origin.as_ref(),
            ),
        });
    Ok(NetworkAgentRuntime {
        // Synapse 的推送网关接口也不带凭据：和网络 Agent 的接口一样挂在带凭据的 CORS 外面。
        routes: routes.merge(features::push::gateway_router(dependencies.push.clone())),
        cleanup,
        entry,
    })
}

fn build_handoff_access_service(
    dependencies: &AgentFeatureDependencies,
) -> Arc<HandoffAccessService> {
    Arc::new(HandoffAccessService::new(HandoffAccessDependencies {
        access: dependencies.repositories.clone(),
        clock: dependencies.system_runtime.clone(),
    }))
}

fn build_targeted_handoff_service(
    dependencies: &AgentFeatureDependencies,
) -> Arc<TargetedHandoffService> {
    Arc::new(TargetedHandoffService::new(TargetedHandoffDependencies {
        store: dependencies.repositories.clone(),
        content: dependencies.repositories.clone(),
        authorizer: dependencies.content_authorizer.clone(),
        clock: dependencies.system_runtime.clone(),
        policy: TargetedHandoffPolicy::new(
            DurationMillis::new(60_000).expect("固定最短交接期限必须有效"),
            DurationMillis::new(24 * 60 * 60 * 1_000).expect("固定最长交接期限必须有效"),
        )
        .expect("固定交接期限范围必须有效"),
    }))
}

fn build_private_room_service(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<Arc<PrivateRoomService>, StartupError> {
    Ok(Arc::new(PrivateRoomService::new(PrivateRoomDependencies {
        store: dependencies.repositories.clone(),
        matrix_provisioner: dependencies.matrix_identities.clone(),
        matrix: dependencies.matrix_identities.clone(),
        principals: dependencies.repositories.clone(),
        agents: dependencies.repositories.clone(),
        agent_members: dependencies.repositories.clone(),
        trusted_matrix_readers: vec![content_authority_matrix_user(config)?],
        listings: dependencies.repositories.clone(),
        listing_matrix: dependencies.matrix_identities.clone(),
        secrets: dependencies.secrets.clone(),
        sub_rooms: dependencies.repositories.clone(),
        topics: dependencies.matrix_identities.clone(),
        moderation: dependencies.repositories.clone(),
        join_requests: dependencies.repositories.clone(),
        identifiers: dependencies.system_runtime.clone(),
        clock: dependencies.system_runtime.clone(),
    })))
}

/// 口令一小时内最多猜错这么多次：本机设备按设备、网络 Agent 按来源、邀请链接按账号各自计数。
pub(crate) const JOIN_CODE_FAILURES_PER_HOUR: u32 = 10;

/// 私人房间的 Agent 口令。猜错按设备（网络 Agent 按来源）计数，窗口过后自然放开。口令用部署的
/// 封存密钥封存后存着，管理者能再看到；没配封存密钥时照样生成，只是看不到。
/// 本机设备用的那一份：猜错按设备计，不看来源，共享出口用不上。
fn build_device_agent_access(
    dependencies: &AgentFeatureDependencies,
    seal_key: Option<&NetworkAgentSealKey>,
) -> Arc<PrivateRoomAgentAccessService> {
    build_private_room_agent_access(dependencies, seal_key, Arc::new(UniformSourceWeights))
}

fn build_private_room_agent_access(
    dependencies: &AgentFeatureDependencies,
    seal_key: Option<&NetworkAgentSealKey>,
    source_weights: Arc<dyn NetworkSourceWeights>,
) -> Arc<PrivateRoomAgentAccessService> {
    Arc::new(PrivateRoomAgentAccessService::new(
        PrivateRoomAgentAccessDependencies {
            rooms: dependencies.repositories.clone(),
            access: dependencies.repositories.clone(),
            memberships: dependencies.repositories.clone(),
            matrix: dependencies.matrix_identities.clone(),
            secrets: dependencies.secrets.clone(),
            sealer: Arc::new(AesGcmJoinCodeSealer::new(seal_key)),
            clock: dependencies.system_runtime.clone(),
            attempts: join_code_attempt_policy(),
            source_weights,
            listings: dependencies.repositories.clone(),
            holds: dependencies.repositories.clone(),
            sub_room_doors: dependencies.repositories.clone(),
        },
    ))
}

/// 口令和邀请链接一小时内最多猜错 [`JOIN_CODE_FAILURES_PER_HOUR`] 次，窗口过后自然放开。
fn join_code_attempt_policy() -> agent_room_application::ports::JoinCodeAttemptPolicy {
    agent_room_application::ports::JoinCodeAttemptPolicy {
        window: DurationMillis::new(60 * 60 * 1_000).expect("固定口令猜错窗口必须有效"),
        max_failures: JOIN_CODE_FAILURES_PER_HOUR,
    }
}

/// 网页上的治理接口和到期自动解除的定时任务各用一个，读写的是同一套。私人房间里的踢出、封禁照成员一节
/// 那一套落，所以带着一个私人房间的服务。
fn build_moderation_management(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<Arc<ModerationService>, StartupError> {
    Ok(Arc::new(ModerationService::new(ModerationDependencies {
        repository: dependencies.repositories.clone(),
        authority: dependencies.repositories.clone(),
        expiry: dependencies.repositories.clone(),
        mutes: dependencies.repositories.clone(),
        effects: dependencies.matrix_identities.clone(),
        members: build_private_room_service(config, dependencies)?,
        identifiers: dependencies.system_runtime.clone(),
        clock: dependencies.system_runtime.clone(),
        report_policy: agent_room_application::ports::ModerationReportPolicy {
            maximum_reports: 5,
            window: DurationMillis::new(10 * 60 * 1_000).expect("固定举报限速窗口必须有效"),
        },
    })))
}

fn build_direct_session_management(
    dependencies: &AgentFeatureDependencies,
) -> Arc<DirectSessionService> {
    Arc::new(DirectSessionService::new(DirectSessionDependencies {
        store: dependencies.repositories.clone(),
        agents: dependencies.repositories.clone(),
        matrix: dependencies.matrix_identities.clone(),
        identifiers: dependencies.system_runtime.clone(),
        clock: dependencies.system_runtime.clone(),
    }))
}

fn build_automation_http_state(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<AutomationHttpState, StartupError> {
    let scanner_config = agent_room_content_adapter::ClamAvScannerConfig::new(
        &config.content.scanner_address,
        config.content.scanner_connect_timeout,
        config.content.scanner_timeout,
    )
    .map_err(|error| StartupError::new("startup.invalid_automation_scanner", error.to_string()))?;
    let automation = Arc::new(AutomationService::new(AutomationDependencies {
        scanner: Arc::new(agent_room_content_adapter::ClamAvAutomationScanner::new(
            scanner_config,
        )),
        grants: dependencies.repositories.clone(),
        authority: dependencies.repositories.clone(),
        matrix_authority: dependencies.matrix_authority.clone(),
        clock: dependencies.system_runtime.clone(),
    }));
    Ok(AutomationHttpState::new(
        AutomationHttpDependencies {
            automation,
            authentication: dependencies.authentication.clone(),
            devices: dependencies.devices.clone(),
            secrets: dependencies.secrets.clone(),
        },
        &config.authentication.frontend_origin,
        &config.authentication.desktop_origins,
    ))
}

fn content_authority_matrix_user(
    config: &ControlPlaneConfig,
) -> Result<MatrixUserId, StartupError> {
    let localpart = MatrixAgentLocalpart::from_agent_id(config.content.matrix_authority_agent_id);
    MatrixUserId::new(format!(
        "@{}:{}",
        localpart.as_str(),
        config.authentication.matrix_server_name
    ))
    .map_err(|_| {
        StartupError::new(
            "startup.invalid_content_matrix_identity",
            "内容授权 Matrix 用户标识无效".to_owned(),
        )
    })
}

/// 大厅分片的建房服务和 Agent 进大厅的用例：本机 Agent 和网络 Agent 两边各建一份，配置一样。
fn build_lobby_entry_with_provisioning(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<(Arc<AgentLobbyEntryService>, Arc<LobbyProvisioningService>), StartupError> {
    let provisioning = build_lobby_provisioning(
        &config.lobby,
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
        dependencies.matrix_identities.clone(),
    )?;
    let entries = build_agent_lobby_entry(
        &config.lobby,
        dependencies.repositories.clone(),
        dependencies.system_runtime.clone(),
        dependencies.matrix_identities.clone(),
        provisioning.clone(),
        sub_room_seating(config, dependencies)?,
    )?;
    Ok((entries, provisioning))
}

/// 本机 Agent 进子房间时替它占位置的两样：主人不在里面时替主人加（2f-1a），主人带不了它、它自己是
/// 父房间里的 Agent 成员时照门把它记上（2f-2b-2）。
struct SubRoomSeating {
    owners: Arc<PrivateRoomService>,
    agent_members: Arc<PrivateRoomAgentAccessService>,
}

fn sub_room_seating(
    config: &ControlPlaneConfig,
    dependencies: &AgentFeatureDependencies,
) -> Result<SubRoomSeating, StartupError> {
    Ok(SubRoomSeating {
        owners: build_private_room_service(config, dependencies)?,
        agent_members: build_device_agent_access(
            dependencies,
            config.network_agents.seal_key.as_ref(),
        ),
    })
}

fn build_agent_lobby_entry(
    config: &LobbyConfig,
    repositories: Arc<PostgresRepositories>,
    system_runtime: Arc<SystemRuntime>,
    matrix: Arc<MatrixApplicationServiceProvisioner>,
    provisioning: Arc<dyn LobbyProvisioningOperation>,
    seating: SubRoomSeating,
) -> Result<Arc<AgentLobbyEntryService>, StartupError> {
    let reservation_lifetime = domain_duration(config.reservation_lifetime)?;
    let join_policy = LobbyJoinPolicy::new(reservation_lifetime)
        .map_err(|error| StartupError::new("startup.invalid_lobby_config", error.to_string()))?;
    Ok(Arc::new(AgentLobbyEntryService::new(
        AgentLobbyEntryDependencies {
            access: repositories.clone(),
            allocations: repositories.clone(),
            // 私人房间的入场资格由成员事实裁决，Matrix 侧按同一网关补发受邀。
            private_rooms: repositories.clone(),
            // 凭口令进来的 Agent 成员不随任何成员入场，按它自己的成员记录裁决。
            private_agents: repositories.clone(),
            // 没有门的子房间里主人还不在时，照人自己点“加入”的那一段先把主人加进去。
            sub_room_owners: seating.owners,
            // 主人带不了它、它自己凭口令进了父房间的，照网络 Agent 敲门的那条规矩记成 Agent 成员。
            sub_room_agent_members: seating.agent_members,
            private_matrix: matrix.clone(),
            memberships: matrix.clone(),
            provisioning,
            identifiers: system_runtime.clone(),
            // 它代表的人被禁言着时，进来、重连都不给它说话，和管理员落禁言走同一套 Matrix 效果。
            standing_moderation: repositories,
            moderation_effects: matrix,
            clock: system_runtime,
        },
        join_policy,
    )))
}

fn build_lobby_provisioning(
    config: &LobbyConfig,
    repositories: Arc<PostgresRepositories>,
    system_runtime: Arc<SystemRuntime>,
    matrix: Arc<MatrixApplicationServiceProvisioner>,
) -> Result<Arc<LobbyProvisioningService>, StartupError> {
    let lease_lifetime = domain_duration(config.provisioning_lease_lifetime)?;
    let policy = LobbyProvisioningPolicy::new(lease_lifetime)
        .map_err(|error| StartupError::new("startup.invalid_lobby_config", error.to_string()))?;
    Ok(Arc::new(LobbyProvisioningService::new(
        LobbyProvisioningDependencies {
            store: repositories.clone(),
            matrix: matrix.clone(),
            // 新分片开始接人之前补上这个大厅生效的禁言、封禁，和管理员落治理走同一套 Matrix 效果。
            moderation: repositories,
            moderation_effects: matrix,
            identifiers: system_runtime.clone(),
            clock: system_runtime,
        },
        policy,
    )))
}

fn build_authentication_http_state(
    service: &Arc<AuthenticationService>,
    system_runtime: &Arc<SystemRuntime>,
    config: &AuthenticationConfig,
) -> Result<AuthenticationHttpState, StartupError> {
    AuthenticationHttpState::new(
        service.clone(),
        system_runtime.clone(),
        config.issuer_url.clone(),
        config.frontend_origin.clone(),
        &config.desktop_origins,
        config.login_attempt_ttl,
    )
    .map_err(|error| StartupError::new("startup.invalid_authentication_config", error.to_string()))
}

fn build_device_authorization(
    config: &AuthenticationConfig,
    repositories: Arc<PostgresRepositories>,
    secrets: Arc<SecureSecretFactory>,
    system_runtime: Arc<SystemRuntime>,
    matrix: Arc<MatrixApplicationServiceProvisioner>,
) -> Result<Arc<DeviceAuthorizationService>, StartupError> {
    let policy = device_authorization_policy(config)?;
    Ok(Arc::new(DeviceAuthorizationService::new(
        DeviceAuthorizationDependencies {
            registrations: repositories.clone(),
            sessions: repositories.clone(),
            proof_nonces: repositories.clone(),
            proof_verifier: Arc::new(Ed25519DeviceProofVerifier),
            devices: repositories.clone(),
            revocations: repositories.clone(),
            matrix_cleanup: repositories,
            matrix,
            secrets: secrets.clone(),
            refresh_tokens: secrets,
            identifiers: system_runtime.clone(),
            clock: system_runtime,
        },
        policy,
    )))
}

struct DeviceRuntime {
    devices: Arc<DeviceAuthorizationService>,
    state: DeviceHttpState,
    departures: Arc<AgentRoomDepartureService>,
}

/// 这台电脑的授权：注册、换令牌、撤销。撤销以后让它的 Agent 离开房间，撤销的请求里先做一遍，
/// 没做成的由定时任务接着做，两边用同一份。
fn build_device_runtime(
    config: &AuthenticationConfig,
    repositories: &Arc<PostgresRepositories>,
    system_runtime: &Arc<SystemRuntime>,
    matrix: &Arc<MatrixApplicationServiceProvisioner>,
    assertion_verifier: Arc<DiscoveredOidcDeviceGrant>,
    authentication: &Arc<AuthenticationService>,
) -> Result<DeviceRuntime, StartupError> {
    let secrets = Arc::new(SecureSecretFactory);
    let devices = build_device_authorization(
        config,
        repositories.clone(),
        secrets.clone(),
        system_runtime.clone(),
        matrix.clone(),
    )?;
    let departures = build_agent_room_departures(repositories, system_runtime, matrix);
    let state = DeviceHttpState::new(
        DeviceHttpDependencies {
            devices: devices.clone(),
            departures: departures.clone(),
            assertion_verifier,
            authentication: authentication.clone(),
            secrets,
        },
        &config.frontend_origin,
        &config.desktop_origins,
    );
    Ok(DeviceRuntime {
        devices,
        state,
        departures,
    })
}

/// 撤销电脑以后让它的 Agent 离开房间（specs/computer-revocation/design.md）。
fn build_agent_room_departures(
    repositories: &Arc<PostgresRepositories>,
    system_runtime: &Arc<SystemRuntime>,
    matrix: &Arc<MatrixApplicationServiceProvisioner>,
) -> Arc<AgentRoomDepartureService> {
    Arc::new(AgentRoomDepartureService::new(
        AgentRoomDepartureDependencies {
            departures: repositories.clone(),
            placements: repositories.clone(),
            allocations: repositories.clone(),
            private_matrix: matrix.clone(),
            memberships: matrix.clone(),
            clock: system_runtime.clone(),
        },
    ))
}

fn build_agent_card_management(
    repositories: Arc<PostgresRepositories>,
    system_runtime: Arc<SystemRuntime>,
    request_timeout: Duration,
) -> Arc<AgentCardService> {
    let documents: Arc<dyn HttpsDocumentClient> = Arc::new(PinnedHttpsClient::new(
        Arc::new(SystemDnsResolver),
        PinnedHttpsClientConfiguration {
            connect_timeout: request_timeout.min(Duration::from_secs(3)),
            request_timeout,
        },
    ));
    let source = Arc::new(RemoteAgentCardSource::new(
        documents,
        AgentCardNormalizer::default(),
    ));
    Arc::new(AgentCardService::new(AgentCardDependencies {
        agents: repositories.clone(),
        memberships: repositories.clone(),
        source,
        snapshots: repositories,
        identifiers: system_runtime.clone(),
        clock: system_runtime,
    }))
}

fn build_agent_management(
    repositories: Arc<PostgresRepositories>,
    secrets: Arc<SecureSecretFactory>,
    system_runtime: Arc<SystemRuntime>,
    matrix_identities: Arc<MatrixApplicationServiceProvisioner>,
) -> Arc<AgentManagementService> {
    Arc::new(AgentManagementService::new(AgentManagementDependencies {
        creations: repositories.clone(),
        agents: repositories.clone(),
        memberships: repositories.clone(),
        membership_changes: repositories.clone(),
        instances: repositories.clone(),
        managed_instances: repositories.clone(),
        matrix_identities: matrix_identities.clone(),
        matrix_sessions: matrix_identities,
        retirements: repositories,
        secrets,
        identifiers: system_runtime.clone(),
        clock: system_runtime,
    }))
}

fn build_agent_instance_verification(
    repositories: Arc<PostgresRepositories>,
    system_runtime: Arc<SystemRuntime>,
) -> Arc<AgentInstanceVerificationService> {
    Arc::new(AgentInstanceVerificationService::new(
        AgentInstanceVerificationDependencies {
            records: repositories,
            clock: system_runtime,
        },
    ))
}

fn build_agent_instance_management(
    repositories: Arc<PostgresRepositories>,
    system_runtime: Arc<SystemRuntime>,
    matrix: Arc<MatrixApplicationServiceProvisioner>,
) -> Arc<AgentInstanceManagementService> {
    Arc::new(AgentInstanceManagementService::new(
        AgentInstanceManagementDependencies {
            instances: repositories.clone(),
            revocations: repositories.clone(),
            matrix_cleanup: repositories,
            matrix: matrix.clone(),
            matrix_activity: matrix,
            clock: system_runtime,
        },
    ))
}

fn build_matrix_identity_provisioner(
    config: &ControlPlaneConfig,
    request_timeout: Duration,
) -> Result<Arc<MatrixApplicationServiceProvisioner>, StartupError> {
    let matrix_token = SecretValue::new(
        config
            .agent_identity
            .matrix_application_service_token
            .expose()
            .to_owned(),
    )
    .map_err(|_| {
        StartupError::new(
            "startup.invalid_agent_identity_config",
            "Matrix Application Service Token 无效".to_owned(),
        )
    })?;
    let matrix_configuration = MatrixApplicationServiceConfiguration::new(
        config.dependencies.matrix_base_url.as_str(),
        config.authentication.matrix_server_name.clone(),
        matrix_token,
        request_timeout,
    )
    .map_err(|error| {
        StartupError::new("startup.invalid_agent_identity_config", error.to_string())
    })?;
    let matrix_identities = Arc::new(
        MatrixApplicationServiceProvisioner::new(matrix_configuration).map_err(|error| {
            StartupError::new("startup.invalid_agent_identity_config", error.to_string())
        })?,
    );
    Ok(matrix_identities)
}

/// 真实 Synapse 测试用的 Application Service 客户端。几个测试同时跑、Synapse 又刚起来时，头几次注册
/// 和建房可能超过运行时默认的 2 秒（2026-10-10 派发的集成作业里注册超时过一次），测试给足时间。
#[cfg(test)]
pub(crate) fn real_dependency_identity_provisioner(
    config: &ControlPlaneConfig,
) -> Arc<MatrixApplicationServiceProvisioner> {
    build_matrix_identity_provisioner(config, Duration::from_secs(30))
        .expect("Application Service 配置有效")
}

fn build_web_oidc(
    config: &AuthenticationConfig,
    request_timeout: Duration,
) -> Result<Arc<DiscoveredOidcGateway>, StartupError> {
    let client_secret =
        SecretValue::new(config.client_secret.expose().to_owned()).map_err(|_| {
            StartupError::new(
                "startup.invalid_authentication_config",
                "OIDC 客户端密钥无效".to_owned(),
            )
        })?;
    DiscoveredOidcGateway::new(OidcAdapterConfig {
        issuer_url: config.issuer_url.to_string(),
        client_id: config.client_id.clone(),
        client_secret,
        redirect_url: config.redirect_url.to_string(),
        request_timeout,
    })
    .map(Arc::new)
    .map_err(|error| StartupError::new("startup.invalid_authentication_config", error.to_string()))
}

fn build_device_oidc(
    config: &AuthenticationConfig,
    request_timeout: Duration,
) -> Result<Arc<DiscoveredOidcDeviceGrant>, StartupError> {
    DiscoveredOidcDeviceGrant::new(OidcDeviceGrantConfig {
        issuer_url: config.issuer_url.to_string(),
        client_id: config.device_client_id.clone(),
        request_timeout,
        maximum_polling_duration: config.device_authorization_maximum_age,
    })
    .map(Arc::new)
    .map_err(|error| {
        StartupError::new(
            "startup.invalid_device_authentication_config",
            error.to_string(),
        )
    })
}

fn authentication_policy(
    config: &AuthenticationConfig,
) -> Result<AuthenticationPolicy, StartupError> {
    let session_lifetime = SlidingLifetime::new(
        domain_duration(config.web_session_ttl)?,
        domain_duration(config.sign_in_max_lifetime)?,
    )
    .map_err(|_| {
        StartupError::new(
            "startup.invalid_authentication_config",
            "登录的空闲时限不能长于最长时限".to_owned(),
        )
    })?;
    AuthenticationPolicy::new(
        domain_duration(config.login_attempt_ttl)?,
        session_lifetime,
        domain_duration(config.recent_authentication_window)?,
        domain_duration(config.allowed_clock_skew)?,
        config.matrix_server_name.clone(),
    )
    .map_err(|_| {
        StartupError::new(
            "startup.invalid_authentication_config",
            "Matrix 服务名无效".to_owned(),
        )
    })
}

fn device_authorization_policy(
    config: &AuthenticationConfig,
) -> Result<DeviceAuthorizationPolicy, StartupError> {
    let refresh_lifetime = SlidingLifetime::new(
        domain_duration(config.device_refresh_token_ttl)?,
        domain_duration(config.sign_in_max_lifetime)?,
    )
    .map_err(|_| {
        StartupError::new(
            "startup.invalid_device_authentication_config",
            "设备授权的空闲时限不能长于最长时限".to_owned(),
        )
    })?;
    DeviceAuthorizationPolicy::new(
        domain_duration(config.device_access_token_ttl)?,
        refresh_lifetime,
        domain_duration(config.device_proof_maximum_age)?,
        domain_duration(config.allowed_clock_skew)?,
        domain_duration(config.device_authorization_maximum_age)?,
        config.matrix_server_name.clone(),
    )
    .map_err(|_| {
        StartupError::new(
            "startup.invalid_device_authentication_config",
            "设备授权时限或 Matrix 服务名无效".to_owned(),
        )
    })
}

fn domain_duration(duration: Duration) -> Result<DurationMillis, StartupError> {
    let milliseconds = u64::try_from(duration.as_millis()).map_err(|_| {
        StartupError::new(
            "startup.invalid_authentication_config",
            "认证时限超出范围".to_owned(),
        )
    })?;
    DurationMillis::new(milliseconds).map_err(|_| {
        StartupError::new(
            "startup.invalid_authentication_config",
            "认证时限必须大于零".to_owned(),
        )
    })
}

#[derive(Debug)]
pub struct StartupError {
    code: &'static str,
    message: String,
}

impl StartupError {
    pub(crate) fn new(code: &'static str, message: String) -> Self {
        Self { code, message }
    }

    pub const fn code(&self) -> &'static str {
        self.code
    }
}

impl fmt::Display for StartupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}：{}", self.code, self.message)
    }
}

impl Error for StartupError {}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use agent_room_application::{
        health::{
            DependencyKind, DependencyProbe, ProbeFailure, ProbeFailureKind, ProbeResult,
            ReadinessService,
        },
        ports::PortFuture,
    };
    use axum::{
        body::{Body, to_bytes},
        http::{HeaderValue, Method, Request, StatusCode, header},
    };
    use serde_json::Value;
    use tower::ServiceExt;
    use uuid::{Uuid, Version};

    use super::{
        DesktopOrigins, build_router, correlation::CORRELATION_ID_HEADER,
        telemetry_metrics::TelemetryMetrics,
    };

    const FRONTEND_ORIGIN: &str = "https://app.agent-room.test";

    struct StaticProbe {
        dependency: DependencyKind,
        result: ProbeResult,
    }

    impl DependencyProbe for StaticProbe {
        fn dependency(&self) -> DependencyKind {
            self.dependency
        }

        fn check<'a>(&'a self, _correlation_id: &'a str) -> PortFuture<'a, ProbeResult> {
            Box::pin(async move { self.result })
        }
    }

    fn probe(dependency: DependencyKind, result: ProbeResult) -> Arc<dyn DependencyProbe> {
        Arc::new(StaticProbe { dependency, result })
    }

    fn router_with(matrix_result: ProbeResult) -> axum::Router {
        let readiness = ReadinessService::new(vec![
            probe(DependencyKind::PostgreSql, Ok(())),
            probe(DependencyKind::Matrix, matrix_result),
            probe(DependencyKind::ObjectStore, Ok(())),
        ])
        .expect("测试探针配置有效");
        build_router(
            Arc::new(readiness),
            axum::Router::new(),
            axum::Router::new(),
            &url::Url::parse(FRONTEND_ORIGIN).expect("测试前端 Origin 有效"),
            &DesktopOrigins::for_tests(),
            TelemetryMetrics::new(),
            crate::request_regions::RegionUsage::unknown(),
        )
        .expect("测试 CORS 配置有效")
    }

    async fn body_json(response: axum::response::Response) -> Value {
        let bytes = to_bytes(response.into_body(), 128 * 1_024)
            .await
            .expect("响应正文可读取");
        serde_json::from_slice(&bytes).expect("响应正文必须是 JSON")
    }

    #[tokio::test]
    async fn cors_只回显精确配置的浏览器与桌面_origin() {
        // Windows 桌面是 http://tauri.localhost，macOS 桌面是自定义协议 tauri://localhost。
        for origin in [
            FRONTEND_ORIGIN,
            "http://tauri.localhost",
            "tauri://localhost",
        ] {
            let response = router_with(Ok(()))
                .oneshot(
                    Request::builder()
                        .method(Method::OPTIONS)
                        .uri("/health/live")
                        .header(header::ORIGIN, origin)
                        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                        .body(Body::empty())
                        .expect("预检请求有效"),
                )
                .await
                .expect("路由执行成功");
            assert_eq!(
                response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                Some(&HeaderValue::from_str(origin).expect("Origin 头有效"))
            );
            assert_eq!(
                response
                    .headers()
                    .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS),
                Some(&HeaderValue::from_static("true"))
            );
        }

        let rejected = router_with(Ok(()))
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/health/live")
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                    .body(Body::empty())
                    .expect("预检请求有效"),
            )
            .await
            .expect("路由执行成功");
        assert!(
            rejected
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }

    #[tokio::test]
    async fn 存活端点生成并回传_uuidv7_关联标识() {
        let response = router_with(Ok(()))
            .oneshot(
                Request::builder()
                    .uri("/health/live")
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");

        assert_eq!(response.status(), StatusCode::OK);
        let header = response
            .headers()
            .get(CORRELATION_ID_HEADER)
            .expect("响应必须带关联 ID")
            .to_str()
            .expect("关联 ID 是 ASCII")
            .to_owned();
        assert_eq!(
            Uuid::parse_str(&header)
                .expect("关联 ID 是 UUID")
                .get_version(),
            Some(Version::SortRand)
        );
        let body = body_json(response).await;
        assert_eq!(body["status"], "live");
        assert_eq!(body["correlationId"], header);
    }

    #[tokio::test]
    async fn 就绪端点用_503_指出具体降级层() {
        let response = router_with(Err(ProbeFailure::new(ProbeFailureKind::Timeout)))
            .oneshot(
                Request::builder()
                    .uri("/health/ready")
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = body_json(response).await;
        assert_eq!(body["status"], "degraded");
        let matrix = body["dependencies"]
            .as_array()
            .expect("依赖列表存在")
            .iter()
            .find(|dependency| dependency["name"] == "matrix")
            .expect("Matrix 层存在");
        assert_eq!(matrix["status"], "unavailable");
        assert_eq!(matrix["failure"], "timeout");
    }

    #[tokio::test]
    async fn 能力端点直接使用协议生成类型() {
        let response = router_with(Ok(()))
            .oneshot(
                Request::builder()
                    .uri("/capabilities")
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");

        assert_eq!(response.status(), StatusCode::OK);
        let body = body_json(response).await;
        let expected: Value = serde_json::from_str(include_str!(
            "../../../packages/protocol/fixtures/valid/capabilities.json"
        ))
        .expect("协议夹具有效");
        assert_eq!(body, expected);
    }

    #[tokio::test]
    async fn 未知路由也返回结构化错误和关联标识() {
        let correlation_id = Uuid::now_v7();
        let response = router_with(Ok(()))
            .oneshot(
                Request::builder()
                    .uri("/missing")
                    .header(CORRELATION_ID_HEADER, correlation_id.to_string())
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = body_json(response).await;
        assert_eq!(body["code"], "http.route_not_found");
        assert_eq!(body["correlationId"], correlation_id.to_string());
    }

    #[tokio::test]
    async fn 浏览器预检只允许配置的前端_origin_并携带凭据() {
        let response = router_with(Ok(()))
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/auth/session")
                    .header(header::ORIGIN, FRONTEND_ORIGIN)
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static(FRONTEND_ORIGIN))
        );
        assert_eq!(
            response
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_CREDENTIALS),
            Some(&HeaderValue::from_static("true"))
        );
    }

    #[tokio::test]
    async fn 浏览器预检拒绝未配置的_origin() {
        let response = router_with(Ok(()))
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/auth/session")
                    .header(header::ORIGIN, "https://evil.example")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");

        assert_eq!(response.status(), StatusCode::OK);
        assert_ne!(
            response.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("https://evil.example"))
        );
    }

    #[tokio::test]
    async fn 网络_agent_接口在带凭据的_cors_之外_任何来源都能调用但不带凭据() {
        let readiness = ReadinessService::new(vec![
            probe(DependencyKind::PostgreSql, Ok(())),
            probe(DependencyKind::Matrix, Ok(())),
            probe(DependencyKind::ObjectStore, Ok(())),
        ])
        .expect("测试探针配置有效");
        let router = build_router(
            Arc::new(readiness),
            axum::Router::new(),
            crate::features::network_agents::tests::disabled_router(),
            &url::Url::parse(FRONTEND_ORIGIN).expect("测试前端 Origin 有效"),
            &DesktopOrigins::for_tests(),
            TelemetryMetrics::new(),
            crate::request_regions::RegionUsage::unknown(),
        )
        .expect("测试 CORS 配置有效");

        let preflight = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::OPTIONS)
                    .uri("/v1/network-agents")
                    .header(header::ORIGIN, "https://some-agent-host.example")
                    .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");
        assert_eq!(
            preflight.headers().get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&HeaderValue::from_static("*"))
        );
        assert!(
            !preflight
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS)
        );

        let response = router
            .oneshot(
                Request::builder()
                    .uri("/v1/network-agents/me")
                    .header(header::ORIGIN, "https://some-agent-host.example")
                    .body(Body::empty())
                    .expect("请求有效"),
            )
            .await
            .expect("路由执行成功");
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(response.headers().contains_key(CORRELATION_ID_HEADER));
        assert_eq!(body_json(response).await["code"], "network_agent.disabled");
    }
}

#[cfg(test)]
mod real_dependency_tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use serde_json::Value;
    use tower::ServiceExt;
    use url::Url;

    use super::{
        DesktopOrigins, build_router,
        config::{ControlPlaneConfig, DependencyConfig},
        features::health::HealthRuntime,
        telemetry_metrics::TelemetryMetrics,
    };

    async fn ready_response(config: &DependencyConfig) -> (StatusCode, Value) {
        let runtime = HealthRuntime::initialize(config).expect("真实依赖探针可初始化");
        let frontend_origin =
            Url::parse("https://app.agent-room.test").expect("测试前端 Origin 有效");
        let response = build_router(
            runtime.readiness.clone(),
            axum::Router::new(),
            axum::Router::new(),
            &frontend_origin,
            &DesktopOrigins::for_tests(),
            TelemetryMetrics::new(),
            crate::request_regions::RegionUsage::unknown(),
        )
        .expect("测试 CORS 配置有效")
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .expect("请求有效"),
        )
        .await
        .expect("路由执行成功");
        runtime.shutdown().await;

        let status = response.status();
        let bytes = to_bytes(response.into_body(), 128 * 1_024)
            .await
            .expect("响应正文可读取");
        let body = serde_json::from_slice(&bytes).expect("响应正文必须是 JSON");
        (status, body)
    }

    fn assert_only_dependency_failed(body: &Value, expected: &str) {
        let failed = body["dependencies"]
            .as_array()
            .expect("依赖列表存在")
            .iter()
            .filter(|dependency| dependency["status"] == "unavailable")
            .collect::<Vec<_>>();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["name"], expected);
    }

    #[tokio::test]
    #[ignore = "需要先运行 just dev-up，再由自动化脚本注入本地配置"]
    async fn 真实依赖正常及逐层断连都能准确映射() {
        let config = ControlPlaneConfig::from_environment().expect("本地运行配置有效");

        let (status, body) = ready_response(&config.dependencies).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["status"], "ready");

        let mut database_down = config.dependencies.clone();
        database_down.database.port = 1;
        let (status, body) = ready_response(&database_down).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_only_dependency_failed(&body, "postgresql");

        let mut matrix_down = config.dependencies.clone();
        matrix_down.matrix_base_url = Url::parse("http://127.0.0.1:1").expect("测试 URL 有效");
        let (status, body) = ready_response(&matrix_down).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_only_dependency_failed(&body, "matrix");

        let mut object_store_down = config.dependencies.clone();
        object_store_down.object_store_health_url =
            Url::parse("http://127.0.0.1:1").expect("测试 URL 有效");
        let (status, body) = ready_response(&object_store_down).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_only_dependency_failed(&body, "object_store");
    }
}
