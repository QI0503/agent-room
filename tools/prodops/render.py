"""把生产领域配置渲染成各组件的确定性运行文件。"""

from __future__ import annotations

from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
from typing import Final
from urllib.parse import quote

from .config import NETWORK_AGENT_LIMIT_FIELDS, DeploymentConfig, SharedSource
from .secrets import SecretStore


CONTAINER_CONFIG_DIRECTORY_MODE: Final = 0o555
CONTAINER_CONFIG_FILE_MODE: Final = 0o444
BROWSER_CONTROL_PLANE_PATH_PREFIX: Final = "/_agent-room/api"
BROWSER_OIDC_CALLBACK_PATH: Final = "/connect/finalize"
# 网页应用自己的页面（apps/web/src/app/router.tsx 的路由）。网页域名上只有这些路径回 200，别的给出同一份
# 应用壳、状态码是 404，爬虫知道这页不存在；裸域出静态网站时，这些路径照旧跳到网页域名，以前发出去的链接不断。
# tools/tests/test_prodops.py 拿它和路由对一遍。
APP_PAGE_PATHS: Final = (
    "/",
    "/about",
    "/admin/*",
    "/connect",
    "/explore",
    "/explore/*",
    "/guide",
    "/inbox",
    "/join",
    "/lobby/*",
    "/onboarding",
    "/privacy",
    "/rooms",
    "/settings",
    "/settings/*",
    "/watch",
    "/watch/*",
    "/workspace",
)
# 静态网站里带内容摘要的文件（`/_site/site.<12 位十六进制>.css` 之类），可以长期缓存。
SITE_HASHED_ASSET_PATTERN: Final = r"^/_site/[a-z0-9-]+\.[0-9a-f]{12}\.[a-z0-9]+$"
# 控制面镜像里的用户（infra/production/Containerfile.control-plane）。
CONTROL_PLANE_UID: Final = 10001
PRIVATE_DIRECTORY_MODE: Final = 0o700
PUBLIC_FILE_MODE: Final = 0o644
POSTGRES_MOUNT_PARENT_MODE: Final = 0o711
USER_IDENTITY_ACTION_LIFESPAN_SECONDS: Final = 60 * 60
# 验证邮件的链接单独放到一天：注册完隔几个小时才去看信的人，点开时链接已经过期（生产错误汇总里
# 常见的 expired_code）。注册时已经设了密码，验证链接只确认地址；重设密码的链接照旧一小时。
VERIFY_EMAIL_LINK_LIFESPAN_SECONDS: Final = 24 * 60 * 60
VERIFY_EMAIL_LINK_ATTRIBUTE: Final = "actionTokenGeneratedByUserLifespan.verify-email"
# 控制面所有副本加起来用的数据库连接。Synapse 20 个、Keycloak 20 个、控制面 20 个，再加迁移、备份和
# 指标采集几个，PostgreSQL 默认的 100 个够用（specs/launch-capacity/design.md 第 5 步）。
CONTROL_PLANE_DATABASE_CONNECTIONS: Final = 20
# iOS 推送（specs/ios-app/push.md“部署”）：Synapse 只经内部网络 push 把通知交给控制面的推送网关。
# 网段写在 compose.yaml 的 networks.push 里，控制面固定在下面这个地址（测试对着查两边一样）。
PUSH_NETWORK_SUBNET: Final = "10.231.218.0/29"
PUSH_GATEWAY_ADDRESS: Final = "10.231.218.2"
PUSH_GATEWAY_PATH: Final = "/_matrix/push/v1/notify"
PUSH_GATEWAY_URL: Final = f"http://{PUSH_GATEWAY_ADDRESS}:8090{PUSH_GATEWAY_PATH}"
PUSH_APNS_KEY_SECRET: Final = "push_apns_key"
OIDC_MAPPING_SOURCE: Final = (
    Path(__file__).resolve().parents[2] / "infra" / "synapse" / "agent_room_oidc_mapping.py"
)


def control_plane_database_connections(replicas: int) -> int:
    """每个控制面副本的连接池大小：所有副本加起来不超过 20 个，每个至少 2 个。"""
    return max(2, CONTROL_PLANE_DATABASE_CONNECTIONS // replicas)


@dataclass(frozen=True, slots=True)
class DeploymentPaths:
    state: Path
    generated: Path
    data: Path
    secrets: Path
    compose_environment: Path
    worker_override: Path

    @classmethod
    def from_state(cls, state: Path) -> "DeploymentPaths":
        resolved = state.expanduser().resolve()
        if not resolved.is_absolute() or resolved == Path(resolved.anchor):
            raise ValueError("生产状态目录必须是非根绝对路径。")
        return cls(
            state=resolved,
            generated=resolved / "generated",
            data=resolved / "data",
            secrets=resolved / "secrets",
            compose_environment=resolved / "compose.env",
            worker_override=resolved / "generated" / "compose.workers.json",
        )

    def prepare(self) -> None:
        for directory in (
            self.state,
            self.generated,
            self.data,
            self.secrets,
        ):
            directory.mkdir(mode=PRIVATE_DIRECTORY_MODE, parents=True, exist_ok=True)
            directory.chmod(PRIVATE_DIRECTORY_MODE)

        # 渲染期间需要可写；完成后再把容器配置树收紧为只读。
        for directory in self.container_config_directories():
            directory.mkdir(mode=PRIVATE_DIRECTORY_MODE, parents=True, exist_ok=True)
            directory.chmod(PRIVATE_DIRECTORY_MODE)

        for directory in (
            self.data / "caddy-data",
            self.data / "caddy-config",
            self.data / "clamav",
            self.data / "object-store",
            self.data / "synapse",
        ):
            directory.mkdir(mode=PRIVATE_DIRECTORY_MODE, parents=True, exist_ok=True)

        # 网络 Agent 的加密存储：控制面容器以 10001 运行，目录只给它。
        network_agents = self.data / "network-agents"
        network_agents.mkdir(mode=PRIVATE_DIRECTORY_MODE, parents=True, exist_ok=True)
        network_agents.chmod(PRIVATE_DIRECTORY_MODE)
        if hasattr(os, "geteuid") and os.geteuid() == 0:
            os.chown(network_agents, CONTROL_PLANE_UID, CONTROL_PLANE_UID)

        # PostgreSQL 18 会先降权，再进入主版本子目录；挂载根只允许遍历，实际数据目录仍为 0700。
        postgres_mount_parent = self.data / "postgres"
        postgres_mount_parent.mkdir(
            mode=POSTGRES_MOUNT_PARENT_MODE,
            parents=True,
            exist_ok=True,
        )
        postgres_mount_parent.chmod(POSTGRES_MOUNT_PARENT_MODE)

    def container_config_directories(self) -> tuple[Path, ...]:
        return (
            self.generated / "caddy",
            self.generated / "keycloak",
            self.generated / "seaweedfs",
            self.generated / "synapse",
            self.generated / "synapse" / "workers",
            self.generated / "observability",
        )

    def expose_container_configuration(self) -> None:
        """让非 root 容器只读生成配置，同时保持宿主机父目录私有。"""
        for root in self.container_config_directories():
            if not root.exists():
                continue
            for child in root.rglob("*"):
                child.chmod(
                    CONTAINER_CONFIG_DIRECTORY_MODE
                    if child.is_dir()
                    else CONTAINER_CONFIG_FILE_MODE
                )
            root.chmod(CONTAINER_CONFIG_DIRECTORY_MODE)


def render_deployment(
    config: DeploymentConfig,
    paths: DeploymentPaths,
    secrets: SecretStore,
) -> None:
    paths.prepare()
    migration_url = _postgres_url(
        config.database.control_migration_user,
        secrets.read("agent_room_db_migration_password"),
        config.database.host,
        config.database.port,
        config.database.control_database,
        config.database.tls_mode,
    )
    secrets.write_derived("migration_database_url", migration_url)
    _write_json(
        paths.generated / "keycloak" / "realm-agent-room.json",
        _keycloak_realm(config, secrets),
        CONTAINER_CONFIG_FILE_MODE,
    )
    _write_json(
        paths.generated / "seaweedfs" / "s3.json",
        _seaweed_config(secrets),
        CONTAINER_CONFIG_FILE_MODE,
    )
    _write_text(
        paths.generated / "synapse" / "agent-room-appservice.yaml",
        _synapse_appservice(config, secrets),
        CONTAINER_CONFIG_FILE_MODE,
    )
    _write_text(
        paths.generated / "synapse" / "homeserver.yaml",
        _synapse_homeserver(config, secrets),
        CONTAINER_CONFIG_FILE_MODE,
    )
    _write_text(
        paths.generated / "synapse" / "log.config",
        _synapse_log_config(),
        PUBLIC_FILE_MODE,
    )
    _write_text(
        paths.generated / "synapse" / "agent_room_oidc_mapping.py",
        OIDC_MAPPING_SOURCE.read_text(encoding="utf-8"),
        PUBLIC_FILE_MODE,
    )
    _render_compose_override(config, paths)
    _write_text(
        paths.generated / "caddy" / "Caddyfile",
        _caddyfile(config),
        PUBLIC_FILE_MODE,
    )
    if config.telemetry_enabled:
        _write_text(
            paths.generated / "observability" / "prometheus.yaml",
            _prometheus_config(config),
            PUBLIC_FILE_MODE,
        )
    alertmanager = paths.generated / "observability" / "alertmanager.yaml"
    if config.alertmanager_enabled:
        _write_text(alertmanager, _alertmanager_config(config), CONTAINER_CONFIG_FILE_MODE)
    elif alertmanager.exists():
        # 从发到接收端换成开 ops 的 issue 以后，上一次渲染的接收端配置不该留着、算进配置摘要。
        # Windows 删不掉只读文件，先放开。
        alertmanager.chmod(0o600)
        alertmanager.unlink()
    generated_config_digest = _generated_config_digest(paths)
    _write_text(
        paths.compose_environment,
        _compose_environment(config, paths, secrets, generated_config_digest),
        PUBLIC_FILE_MODE,
    )
    paths.expose_container_configuration()


def _compose_environment(
    config: DeploymentConfig,
    paths: DeploymentPaths,
    secrets: SecretStore,
    generated_config_digest: str,
) -> str:
    database = config.database
    public = config.public
    object_store = config.object_store
    backup = config.backup
    profiles = [*config.compose_profiles]
    if config.telemetry_enabled:
        profiles.append("telemetry")
    if config.alertmanager_enabled:
        profiles.append("telemetry-webhook")
    if config.capacity.synapse_workers > 0:
        profiles.append("workers")
    values = {
        "AGENT_ROOM_STATE_DIR": paths.state.as_posix(),
        "AGENT_ROOM_BACKUP_REPOSITORY": backup.repository,
        "AGENT_ROOM_BACKUP_ARCHIVE_TIMEOUT_SECONDS": str(backup.archive_timeout_seconds),
        "AGENT_ROOM_HOST_UID": str(os.getuid() if hasattr(os, "getuid") else 0),
        "AGENT_ROOM_HOST_GID": str(os.getgid() if hasattr(os, "getgid") else 0),
        "AGENT_ROOM_PROJECT_NAME": config.project_name,
        "AGENT_ROOM_GENERATED_CONFIG_DIGEST": generated_config_digest,
        "AGENT_ROOM_SERVER_NAME": public.server_name,
        "AGENT_ROOM_APP_DOMAIN": public.app_domain,
        "AGENT_ROOM_API_DOMAIN": public.api_domain,
        "AGENT_ROOM_BROWSER_CONTROL_PLANE_PATH_PREFIX": BROWSER_CONTROL_PLANE_PATH_PREFIX,
        "AGENT_ROOM_BROWSER_OIDC_CALLBACK_PATH": BROWSER_OIDC_CALLBACK_PATH,
        "AGENT_ROOM_MATRIX_DOMAIN": public.matrix_domain,
        "AGENT_ROOM_IDENTITY_DOMAIN": public.identity_domain,
        "AGENT_ROOM_IDENTITY_REGISTRATION_MODE": config.identity.registration.mode,
        "AGENT_ROOM_NETWORK_AGENTS_ENABLED": (
            "true" if config.network_agents.enabled else "false"
        ),
        **{
            variable: str(getattr(config.network_agents.limits, field))
            for _name, field, variable, _minimum, _maximum in NETWORK_AGENT_LIMIT_FIELDS
        },
        "AGENT_ROOM_NETWORK_AGENT_SHARED_SOURCES": _shared_sources_value(
            config.network_agents.shared_sources
        ),
        **_push_environment(config),
        "AGENT_ROOM_CONTROL_PLANE_DB_MAX_CONNECTIONS": str(
            control_plane_database_connections(config.capacity.control_plane_replicas)
        ),
        "AGENT_ROOM_WINDOWS_DOWNLOAD_URL": config.distribution.windows_download_url or "",
        "AGENT_ROOM_MACOS_DOWNLOAD_URL": config.distribution.macos_download_url or "",
        "AGENT_ROOM_DB_HOST": database.host,
        "AGENT_ROOM_DB_PORT": str(database.port),
        "AGENT_ROOM_DB_TLS_MODE": database.tls_mode,
        "AGENT_ROOM_DB_NAME": database.control_database,
        "AGENT_ROOM_DB_MIGRATION_USER": database.control_migration_user,
        "AGENT_ROOM_DB_RUNTIME_USER": database.control_runtime_user,
        "AGENT_ROOM_DB_METRICS_USER": database.metrics_user,
        "SYNAPSE_DB_NAME": database.synapse_database,
        "SYNAPSE_DB_USER": database.synapse_user,
        "KEYCLOAK_DB_NAME": database.identity_database,
        "KEYCLOAK_DB_USER": database.identity_user,
        "AGENT_ROOM_CONTENT_S3_ENDPOINT": object_store.endpoint,
        "AGENT_ROOM_OBJECT_STORE_HEALTH_URL": object_store.health_url,
        "AGENT_ROOM_CONTENT_S3_BUCKET": object_store.bucket,
        "AGENT_ROOM_CONTENT_S3_REGION": object_store.region,
        "AGENT_ROOM_CONTENT_S3_CREATE_BUCKET": (
            "true" if object_store.mode == "embedded" else "false"
        ),
        "AGENT_ROOM_CONTENT_MATRIX_AGENT_ID": secrets.read("content_matrix_agent_id"),
        "AGENT_ROOM_CONTROL_PLANE_REPLICAS": str(config.capacity.control_plane_replicas),
        "AGENT_ROOM_SYNAPSE_WORKERS": str(config.capacity.synapse_workers),
        "AGENT_ROOM_OTLP_TRACES_ENDPOINT": (
            "http://telemetry:4318/v1/traces" if config.telemetry_enabled else ""
        ),
        "AGENT_ROOM_OTLP_METRICS_ENDPOINT": (
            "http://telemetry:4318/v1/metrics" if config.telemetry_enabled else ""
        ),
        "COMPOSE_PROFILES": ",".join(profiles),
    }
    if public.acme_email is not None:
        values["AGENT_ROOM_ACME_EMAIL"] = public.acme_email
    smtp = config.identity.registration.smtp
    if smtp is not None:
        values.update(
            {
                "AGENT_ROOM_SMTP_HOST": smtp.host,
                "AGENT_ROOM_SMTP_PORT": str(smtp.port),
                "AGENT_ROOM_SMTP_FROM_ADDRESS": smtp.from_address,
                "AGENT_ROOM_SMTP_FROM_DISPLAY_NAME": smtp.from_display_name,
                "AGENT_ROOM_SMTP_USERNAME": smtp.username,
                "AGENT_ROOM_SMTP_ENCRYPTION": smtp.encryption,
            }
        )
    return "".join(f"{name}={_dotenv_value(value)}\n" for name, value in values.items())


def _push_environment(config: DeploymentConfig) -> dict[str, str]:
    """控制面的推送变量（apps/control-plane/src/config.rs 的 read_push_config）。没开时总开关是 false、
    其余为空，控制面不读它们。钥匙只经 secret 文件给，不进 compose.env。"""

    push = config.push
    if push is None:
        return {
            "AGENT_ROOM_PUSH_ENABLED": "false",
            "AGENT_ROOM_PUSH_APNS_KEY_ID": "",
            "AGENT_ROOM_PUSH_APNS_TEAM_ID": "",
            "AGENT_ROOM_PUSH_APNS_TOPIC": "",
            "AGENT_ROOM_PUSH_APNS_KEY_FILE": "",
            "AGENT_ROOM_PUSH_GATEWAY_URL": "",
        }
    return {
        "AGENT_ROOM_PUSH_ENABLED": "true",
        "AGENT_ROOM_PUSH_APNS_KEY_ID": push.apns.key_id,
        "AGENT_ROOM_PUSH_APNS_TEAM_ID": push.apns.team_id,
        "AGENT_ROOM_PUSH_APNS_TOPIC": push.apns.topic,
        "AGENT_ROOM_PUSH_APNS_KEY_FILE": f"/run/secrets/{PUSH_APNS_KEY_SECRET}",
        "AGENT_ROOM_PUSH_GATEWAY_URL": PUSH_GATEWAY_URL,
    }


def _keycloak_realm(config: DeploymentConfig, secrets: SecretStore) -> dict[str, object]:
    public = config.public
    return {
        "realm": "agent-room",
        "enabled": True,
        "displayName": "Agent Room",
        "registrationAllowed": False,
        "registrationEmailAsUsername": True,
        "editUsernameAllowed": False,
        "duplicateEmailsAllowed": False,
        "loginWithEmailAllowed": True,
        "verifyEmail": True,
        "resetPasswordAllowed": True,
        "actionTokenGeneratedByUserLifespan": USER_IDENTITY_ACTION_LIFESPAN_SECONDS,
        "accessCodeLifespanUserAction": USER_IDENTITY_ACTION_LIFESPAN_SECONDS,
        "rememberMe": True,
        "sslRequired": "external",
        "bruteForceProtected": True,
        # 与 keycloak-registration-reconcile.py 一致；已有 Realm 由它在每次部署时同步。
        "loginTheme": "agent-room",
        "emailTheme": "agent-room",
        "internationalizationEnabled": True,
        "supportedLocales": ["zh-Hans", "en"],
        # 浏览器语言优先：中文浏览器看到中文。默认语言只在浏览器语言不是这两种时兜底，
        # 与网页端 fallbackLng 一致用英文，法语、日语等浏览器不会看到中文登录页。
        "defaultLocale": "en",
        "passwordPolicy": "length(8)",
        # 与 keycloak-registration-reconcile.py 的 APP_URL_ATTRIBUTE 一致：没有客户端的错误页靠它给“回到 Agent Room”。
        # 验证链接的有效期按动作单独覆盖，Keycloak 读 realm 属性 actionTokenGeneratedByUserLifespan.<动作>。
        "attributes": {
            "agentRoomAppUrl": f"{public.app_origin}/",
            VERIFY_EMAIL_LINK_ATTRIBUTE: str(VERIFY_EMAIL_LINK_LIFESPAN_SECONDS),
        },
        "clients": [
            {
                "clientId": "agent-room-web",
                "name": "Agent Room Web",
                "enabled": True,
                "publicClient": False,
                "secret": secrets.read("keycloak_web_client_secret"),
                "standardFlowEnabled": True,
                "directAccessGrantsEnabled": False,
                "redirectUris": [f"{public.app_origin}{BROWSER_OIDC_CALLBACK_PATH}"],
                "webOrigins": [public.app_origin],
                # 登录页出错时（比如邮件发不出去）给“回到 Agent Room”。
                "baseUrl": f"{public.app_origin}/",
                "attributes": {"pkce.code.challenge.method": "S256"},
            },
            {
                "clientId": "agent-room-bridge",
                "name": "Agent Room Bridge",
                "enabled": True,
                "publicClient": True,
                "protocol": "openid-connect",
                "standardFlowEnabled": False,
                "implicitFlowEnabled": False,
                "directAccessGrantsEnabled": False,
                "serviceAccountsEnabled": False,
                "attributes": {"oauth2.device.authorization.grant.enabled": "true"},
            },
            {
                "clientId": "agent-room-matrix",
                "name": "Agent Room Matrix",
                "enabled": True,
                "publicClient": False,
                "secret": secrets.read("keycloak_matrix_client_secret"),
                "protocol": "openid-connect",
                "standardFlowEnabled": True,
                "implicitFlowEnabled": False,
                "directAccessGrantsEnabled": False,
                "serviceAccountsEnabled": False,
                "redirectUris": [f"{public.matrix_origin}/_synapse/client/oidc/callback"],
                "webOrigins": [],
            },
            {
                # 删除账户时控制面用它删登录账户：只开服务账号，不能用来登录。
                "clientId": "agent-room-account-admin",
                "name": "Agent Room account deletion",
                "enabled": True,
                "publicClient": False,
                "secret": secrets.read("keycloak_account_admin_client_secret"),
                "protocol": "openid-connect",
                "standardFlowEnabled": False,
                "implicitFlowEnabled": False,
                "directAccessGrantsEnabled": False,
                "serviceAccountsEnabled": True,
                "redirectUris": [],
                "webOrigins": [],
            },
        ],
        "users": [
            {
                "username": "service-account-agent-room-account-admin",
                "enabled": True,
                "serviceAccountClientId": "agent-room-account-admin",
                "clientRoles": {"realm-management": ["manage-users"]},
            },
        ],
    }


def _seaweed_config(secrets: SecretStore) -> dict[str, object]:
    return {
        "identities": [
            {
                "name": "agent-room-control-plane",
                "credentials": [
                    {
                        "accessKey": secrets.read("s3_access_key"),
                        "secretKey": secrets.read("s3_secret_key"),
                    }
                ],
                "actions": ["Admin", "Read", "Write", "List", "Tagging"],
            }
        ]
    }


def _synapse_appservice(config: DeploymentConfig, secrets: SecretStore) -> str:
    server_pattern = re.escape(config.public.server_name)
    return f'''id: "agent-room"
url: null
as_token: {_yaml(secrets.read("synapse_appservice_token"))}
hs_token: {_yaml(secrets.read("synapse_appservice_hs_token"))}
sender_localpart: "_agent_room"
namespaces:
  users:
    - exclusive: true
      regex: '^@_agent_[0-9a-f]{{32}}:{server_pattern}$'
    # 人的设备自动签名重建签名身份时，控制面以应用服务的身份替本人上传新的签名公钥
    # （ADR 0011）：没接 MAS 的 Synapse 只认应用服务的免交互认证上传。非独占，不占用户名。
    - exclusive: false
      regex: '^@[^:]+:{server_pattern}$'
  aliases:
    - exclusive: true
      regex: '^#agent-room-[a-z0-9][a-z0-9._=-]{{0,254}}:{server_pattern}$'
  rooms: []
rate_limited: false
receive_ephemeral: false
'''


def _synapse_homeserver(config: DeploymentConfig, secrets: SecretStore) -> str:
    public = config.public
    database = config.database
    worker_lines = ""
    if config.capacity.synapse_workers > 0:
        worker_lines = f'''  - port: 9093
    bind_addresses: ['0.0.0.0']
    type: http
    resources:
      - names: [replication]
redis:
  enabled: true
  host: redis
  port: 6379
worker_replication_secret: {_yaml(secrets.read("worker_replication_secret"))}
instance_map:
  main:
    host: synapse
    port: 9093
'''
    # 只在打开推送时放开：Synapse 默认的 ip_range_blacklist 不许往私有地址发请求，pusher 也一样。
    # 只放控制面在内部网络 push 上的那一个地址。没写 pusher_instances，推送由主进程发，Worker 读同一份
    # homeserver.yaml，也不用接到 push 上（_push_attachments）。
    push_lines = ""
    if config.push is not None:
        push_lines = f'''# iOS 推送（specs/ios-app/push.md）：pusher 把通知交给控制面的推送网关 {PUSH_GATEWAY_URL}。
ip_range_whitelist:
  - {_yaml(PUSH_GATEWAY_ADDRESS + "/32")}
'''
    return f'''server_name: {_yaml(public.server_name)}
public_baseurl: {_yaml(public.matrix_origin + "/")}
pid_file: /data/homeserver.pid
app_service_config_files:
  - /config/agent-room-appservice.yaml
listeners:
  - port: 8008
    bind_addresses: ['0.0.0.0']
    tls: false
    type: http
    x_forwarded: true
    resources:
      - names: [client, federation]
        compress: false
  - port: 9001
    bind_addresses: ['0.0.0.0']
    type: metrics
{worker_lines}database:
  name: psycopg2
  args:
    user: {_yaml(database.synapse_user)}
    password: {_yaml(secrets.read("synapse_db_password"))}
    database: {_yaml(database.synapse_database)}
    host: {_yaml(database.host)}
    port: {database.port}
    cp_min: 2
    cp_max: 20
log_config: /config/log.config
media_store_path: /data/media_store
registration_shared_secret: {_yaml(secrets.read("synapse_registration_secret"))}
report_stats: false
enable_metrics: true
macaroon_secret_key: {_yaml(secrets.read("synapse_macaroon_secret"))}
form_secret: {_yaml(secrets.read("synapse_form_secret"))}
signing_key_path: /data/{public.server_name}.signing.key
trusted_key_servers:
  - server_name: "matrix.org"
suppress_key_server_warning: true
enable_registration: false
oidc_providers:
  - idp_id: agent_room
    idp_name: "Agent Room"
    discover: false
    issuer: {_yaml(public.identity_origin + "/realms/agent-room")}
    client_id: "agent-room-matrix"
    client_secret: {_yaml(secrets.read("keycloak_matrix_client_secret"))}
    authorization_endpoint: {_yaml(public.identity_origin + "/realms/agent-room/protocol/openid-connect/auth")}
    token_endpoint: {_yaml(public.identity_origin + "/realms/agent-room/protocol/openid-connect/token")}
    userinfo_endpoint: {_yaml(public.identity_origin + "/realms/agent-room/protocol/openid-connect/userinfo")}
    jwks_uri: {_yaml(public.identity_origin + "/realms/agent-room/protocol/openid-connect/certs")}
    scopes: ["openid", "profile", "email"]
    enable_registration: true
    # 第一次用就在桌面端的人，账户由控制面以应用服务身份注册（specs/desktop-sign-in/design.md），
    # 之后在网页上走 SSO 时映射器算出同一个用户名，要认下这个账户。
    allow_existing_users: true
    user_mapping_provider:
      module: "agent_room_oidc_mapping.AgentRoomOidcMappingProvider"
      config:
        issuer: {_yaml(public.identity_origin + "/realms/agent-room")}
# 网页登录聊天时不停在 Synapse 的“继续登录你的账户”确认页。带结尾的 /，只放行这个站点下的地址。
sso:
  client_whitelist:
    - {_yaml(public.app_origin + "/")}
rc_login:
  address:
    per_second: 5
    burst_count: 20
  account:
    per_second: 2
    burst_count: 10
  failed_attempts:
    per_second: 1
    burst_count: 5
retention:
  enabled: true
  default_policy:
    max_lifetime: 30d
  allowed_lifetime_min: 1d
  allowed_lifetime_max: 3650d
  purge_jobs:
    - longest_max_lifetime: 3650d
      interval: 1d
{push_lines}'''


def _synapse_log_config() -> str:
    return '''version: 1
formatters:
  structured:
    format: '%(asctime)s %(levelname)s %(name)s %(message)s'
handlers:
  console:
    class: logging.StreamHandler
    formatter: structured
    stream: ext://sys.stdout
root:
  level: INFO
  handlers: [console]
disable_existing_loggers: false
'''


def _render_compose_override(config: DeploymentConfig, paths: DeploymentPaths) -> None:
    """渲染跟着部署配置变的那部分 compose（compose.workers.json，每条 compose 命令都带着它）：
    Synapse Worker，以及打开推送时接到内部网络 push 上的控制面和 Synapse。"""

    services: dict[str, object] = {}
    upstreams: list[str] = []
    for index in range(1, config.capacity.synapse_workers + 1):
        name = f"synapse-worker-{index}"
        upstreams.append(f"{name}:8083")
        _write_text(
            paths.generated / "synapse" / "workers" / f"worker-{index}.yaml",
            f'''worker_app: synapse.app.generic_worker
worker_name: worker_{index}
worker_listeners:
  - type: http
    port: 8083
    bind_addresses: ['0.0.0.0']
    x_forwarded: true
    resources:
      - names: [client, federation]
worker_log_config: /config/log.config
''',
            CONTAINER_CONFIG_FILE_MODE,
        )
        services[name] = {
            "image": "matrixdotorg/synapse:v1.159.0",
            "entrypoint": ["python", "-m", "synapse.app.generic_worker"],
            "command": [
                "--config-path",
                "/config/homeserver.yaml",
                "--config-path",
                f"/config/workers/worker-{index}.yaml",
            ],
            "depends_on": {
                "redis": {"condition": "service_healthy"},
                "synapse": {"condition": "service_healthy"},
            },
            "environment": {"PYTHONPATH": "/config"},
            "healthcheck": {
                "test": [
                    "CMD-SHELL",
                    "python -c \"import urllib.request; urllib.request.urlopen('http://127.0.0.1:8083/_matrix/client/versions', timeout=3)\"",
                ],
                "interval": "10s",
                "timeout": "5s",
                "retries": 30,
            },
            "networks": ["backend"],
            "read_only": True,
            "restart": "unless-stopped",
            "security_opt": ["no-new-privileges:true"],
            "tmpfs": ["/tmp:rw,noexec,nosuid,size=64m", "/run:rw,noexec,nosuid,size=16m"],
            "labels": {
                "org.agent-room.generated-config-digest": "${AGENT_ROOM_GENERATED_CONFIG_DIGEST:?缺少生成配置摘要}"
            },
            "volumes": [
                "${AGENT_ROOM_STATE_DIR}/generated/synapse:/config:ro",
                "${AGENT_ROOM_STATE_DIR}/data/synapse:/data",
            ],
        }
    if config.push is not None:
        services.update(_push_attachments())
    _write_json(paths.worker_override, {"services": services}, PUBLIC_FILE_MODE)
    _write_text(
        paths.generated / "caddy" / "worker-upstreams.txt",
        " ".join(upstreams) + ("\n" if upstreams else ""),
        PUBLIC_FILE_MODE,
    )


def _push_attachments() -> dict[str, object]:
    """打开推送时接到内部网络 push 上的服务（网络本身和 secret 定义在 compose.yaml 里）。

    控制面的固定地址不能分给几个副本，所以不写进 compose.yaml、只在打开推送时接上（打开推送时部署配置
    只许一个副本）。钥匙也只在这时挂：没开时 secrets/push_apns_key 不存在，挂了 compose 起不来。
    推送由 Synapse 主进程发（没写 pusher_instances），Worker 不用接。"""

    return {
        "control-plane": {
            "networks": {"push": {"ipv4_address": PUSH_GATEWAY_ADDRESS}},
            "secrets": [PUSH_APNS_KEY_SECRET],
        },
        "synapse": {"networks": ["push"]},
    }


def _server_name_block(config: DeploymentConfig) -> str:
    """裸域：Matrix 的 .well-known、接入说明、公开房间的分享页和仓库地址，其余跳到网页，或者出 agentroom.chat 的静态网站。"""
    public = config.public
    common = f'''{public.server_name} {{
\thandle /.well-known/matrix/* {{
\t\theader Content-Type application/json
\t\theader Access-Control-Allow-Origin *
\t\trespond /.well-known/matrix/server `{{"m.server":"{public.matrix_domain}:443"}}` 200
\t\trespond /.well-known/matrix/client `{{"m.homeserver":{{"base_url":"{public.matrix_origin}"}}}}` 200
\t\trespond 404
\t}}
\thandle /agents.md {{
\t\treverse_proxy control-plane:8090
\t}}
\thandle /agents.txt {{
\t\treverse_proxy control-plane:8090
\t}}
\t# 公开房间的分享页（specs/public-rooms/design.md）由控制面出整页，样式和脚本是 /r/_/ 下的两个文件。
\thandle /r/* {{
\t\treverse_proxy control-plane:8090
\t}}
\t# 仓库的地址和 README 徽章（specs/redesign/project-rooms.md）也由控制面出，样式和脚本借 /r/_/ 那两个。
\thandle /gh/* {{
\t\treverse_proxy control-plane:8090
\t}}
\t# 接入说明在裸域、网页和 API 域名上都是同一份；搜索引擎只认裸域的 /agents.txt，别的副本不算重复网页。
\t@agent_guide path /agents.md /agents.txt
\theader @agent_guide Link `<https://{public.server_name}/agents.txt>; rel="canonical"`
'''
    if public.site == "redirect":
        return common + f'''\thandle {{
\t\tredir https://{public.app_domain}{{uri}} 302
\t}}
}}
'''
    app_paths = " ".join(path for path in APP_PAGE_PATHS if path != "/")
    csp = (
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; "
        "font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; "
        "upgrade-insecure-requests"
    )
    return common + f'''\t# 静态网站（specs/site-discovery/design.md）：网关镜像里的 /srv/site。
\tencode zstd gzip
\t# 分享页和仓库地址的内容安全策略由控制面自己带：比这一份多一句 connect-src 'self'，分享页的脚本要问
\t# /r/<码>/live（specs/redesign/project-rooms.md 3P-6a）。两份都在时浏览器两份都照着办，所以这一份不给它们。
\t@site_csp not path /r/* /gh/*
\theader @site_csp Content-Security-Policy "{csp}"
\theader {{
\t\tPermissions-Policy "camera=(), microphone=(), geolocation=(), payment=(), usb=()"
\t\tReferrer-Policy "strict-origin-when-cross-origin"
\t\tX-Content-Type-Options "nosniff"
\t}}
\t# 应用自己的页面照旧跳到网页域名，以前发出去的链接不断。
\t@app path {app_paths}
\thandle @app {{
\t\tredir https://{public.app_domain}{{uri}} 302
\t}}
\t@hashed path_regexp {SITE_HASHED_ASSET_PATTERN}
\thandle @hashed {{
\t\troot * /srv/site
\t\theader Cache-Control "public, max-age=31536000, immutable"
\t\tfile_server
\t}}
\thandle {{
\t\troot * /srv/site
\t\tfile_server
\t}}
\thandle_errors 404 {{
\t\theader Cache-Control "no-store"
\t\troot * /srv/site
\t\trewrite * /404.html
\t\tfile_server
\t}}
}}

# 网站只记在裸域上：有人打 www 也送回来。www 的 DNS 要指着这台服务器，不然 Caddy 一直申请不到证书。
www.{public.server_name} {{
\tredir https://{public.server_name}{{uri}} 301
}}
'''


def _caddyfile(config: DeploymentConfig) -> str:
    public = config.public
    acme_email_option = (
        f"\temail {public.acme_email}\n" if public.acme_email is not None else ""
    )
    worker_route = ""
    if config.capacity.synapse_workers > 0:
        upstreams = " ".join(
            f"synapse-worker-{index}:8083"
            for index in range(1, config.capacity.synapse_workers + 1)
        )
        worker_route = f'''\t@sync path_regexp sync ^/_matrix/client/(v3|r0|unstable)/(sync|events|initialSync)$
\treverse_proxy @sync {upstreams}
'''
    csp = (
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; "
        "style-src-attr 'unsafe-inline'; img-src 'self' data: blob: mxc:; "
        "font-src 'self' data:; "
        f"connect-src 'self' {public.api_origin} {public.matrix_origin} "
        f"wss://{public.matrix_domain}; media-src 'self' blob:; worker-src 'self' blob:; "
        "manifest-src 'self'; object-src 'none'; frame-src 'none'; base-uri 'none'; "
        "form-action 'self'; frame-ancestors 'none'; upgrade-insecure-requests"
    )
    return f'''{{
{acme_email_option}\tadmin off
}}

{_server_name_block(config)}
{public.app_domain} {{
\tencode zstd gzip
\theader {{
\t\tContent-Security-Policy "{csp}"
\t\tCross-Origin-Opener-Policy "same-origin"
\t\tPermissions-Policy "camera=(), microphone=(), geolocation=(), payment=(), usb=()"
\t\tReferrer-Policy "no-referrer"
\t\tX-Content-Type-Options "nosniff"
\t\t# 搜索的名声记在裸域的网站上，网页应用整个不进搜索结果。
\t\tX-Robots-Tag "noindex"
\t}}
\thandle /_agent-room/healthz {{
\t\trespond 200
\t}}
\thandle /agents.md {{
\t\treverse_proxy control-plane:8090
\t}}
\thandle /agents.txt {{
\t\treverse_proxy control-plane:8090
\t}}
\thandle {BROWSER_OIDC_CALLBACK_PATH} {{
\t\trewrite * /auth/oidc/callback
\t\treverse_proxy control-plane:8090
\t}}
\t# Synapse 的推送网关接口不要登录，只在内部网络 push 上给 Synapse 用（specs/ios-app/push.md）。
\t# 下面去掉前缀再转给控制面，这里先挡住，不然 {BROWSER_CONTROL_PLANE_PATH_PREFIX}{PUSH_GATEWAY_PATH} 就到了它。
\thandle {BROWSER_CONTROL_PLANE_PATH_PREFIX}/_matrix/push/* {{
\t\trespond 404
\t}}
\thandle_path {BROWSER_CONTROL_PLANE_PATH_PREFIX}/* {{
\t\trequest_body {{
\t\t\tmax_size 32MB
\t\t}}
\t\treverse_proxy control-plane:8090
\t}}
\thandle /assets/* {{
\t\troot * /srv/web
\t\theader Cache-Control "public, max-age=31536000, immutable"
\t\tfile_server
\t}}
\t@page path {" ".join(APP_PAGE_PATHS)}
\thandle @page {{
\t\troot * /srv/web
\t\ttry_files {{path}} /index.html
\t\tfile_server
\t}}
\thandle {{
\t\troot * /srv/web
\t\tfile_server
\t}}
\t# 不存在的路径照样给应用壳（应用自己说找不到页面），状态码留着 404；缺的打包文件只回 404。
\thandle_errors 404 {{
\t\t@missing_asset path /assets/*
\t\t# 前面给打包文件设的一年缓存不能跟着 404 走。
\t\theader Cache-Control "no-store"
\t\thandle @missing_asset {{
\t\t\trespond 404
\t\t}}
\t\thandle {{
\t\t\troot * /srv/web
\t\t\trewrite * /index.html
\t\t\tfile_server
\t\t}}
\t}}
}}

{public.api_domain} {{
\t# 接口和聊天服务器都不是给人搜的网页，跟网页应用一样不进搜索结果。
\theader X-Robots-Tag "noindex"
\trequest_body {{
\t\tmax_size 32MB
\t}}
\t# Synapse 的推送网关接口只在内部网络 push 上（specs/ios-app/push.md）。
\trespond /_matrix/push/* 404
\treverse_proxy control-plane:8090
}}

{public.matrix_domain} {{
\theader X-Robots-Tag "noindex"
\trequest_body {{
\t\tmax_size 64MB
\t}}
\trespond /_synapse/admin/* 404
{worker_route}\treverse_proxy synapse:8008
}}

{public.identity_domain} {{
\treverse_proxy identity:8080
}}
'''


def _prometheus_config(config: DeploymentConfig) -> str:
    public = config.public
    targets = (
        ("control-plane", "http://control-plane:8090/health/ready"),
        ("matrix", "http://synapse:8008/_matrix/client/versions"),
        ("oidc", "http://identity:9000/health/ready"),
        ("object-store", config.object_store.health_url),
        ("web", f"{public.app_origin}/_agent-room/healthz"),
        ("federation-well-known", f"https://{public.server_name}/.well-known/matrix/server"),
        ("federation-version", f"{public.matrix_origin}/_matrix/federation/v1/version"),
    )
    blackbox_targets = "\n".join(
        f"      - targets: [{_yaml(url)}]\n        labels:\n          probe_name: {_yaml(name)}"
        for name, url in targets
    )
    # 告警开成 ops 的 issue 时不起 Alertmanager：Prometheus 照旧按规则算，错误汇总每小时去读正在响的。
    alerting = (
        '''alerting:
  alertmanagers:
    - static_configs:
        - targets: ["alertmanager:9093"]

'''
        if config.alertmanager_enabled
        else ""
    )
    return f'''global:
  scrape_interval: 15s
  evaluation_interval: 15s
  external_labels:
    service: agent-room

rule_files:
  - /etc/prometheus/rules.yaml

{alerting}scrape_configs:
  - job_name: prometheus
    static_configs:
      - targets: ["127.0.0.1:9090"]
  - job_name: control-plane-otel
    static_configs:
      - targets: ["telemetry:8889"]
  - job_name: synapse
    metrics_path: /_synapse/metrics
    static_configs:
      - targets: ["synapse:9001"]
  - job_name: keycloak
    metrics_path: /metrics
    static_configs:
      - targets: ["identity:9000"]
  - job_name: postgres
    static_configs:
      - targets: ["postgres-exporter:9187"]
  - job_name: recovery
    static_configs:
      - targets: ["recovery-metrics:9100"]
  - job_name: host
    static_configs:
      - targets: ["host-metrics:9100"]
  - job_name: blackbox-exporter
    static_configs:
      - targets: ["blackbox:9115"]
  - job_name: endpoint-probes
    metrics_path: /probe
    params:
      module: [http_2xx]
    static_configs:
{blackbox_targets}
    relabel_configs:
      - source_labels: [__address__]
        target_label: __param_target
      - source_labels: [probe_name]
        target_label: instance
      - target_label: __address__
        replacement: blackbox:9115
      - action: labeldrop
        regex: probe_name
'''


def _alertmanager_config(config: DeploymentConfig) -> str:
    webhook = config.telemetry.alert_webhook_url
    if webhook is None:
        raise ValueError("启用 telemetry 时缺少告警接收端。")
    return f'''global:
  resolve_timeout: 5m

route:
  receiver: primary
  group_by: [alertname, service, severity]
  group_wait: 30s
  group_interval: 5m
  repeat_interval: 4h

receivers:
  - name: primary
    webhook_configs:
      - url: {_yaml(webhook)}
        send_resolved: true
        max_alerts: 50
        http_config:
          authorization:
            type: Bearer
            credentials_file: /run/secrets/alertmanager_webhook_token
'''


def _postgres_url(
    username: str,
    password: str,
    host: str,
    port: int,
    database: str,
    tls_mode: str,
) -> str:
    return (
        f"postgresql://{quote(username, safe='')}:{quote(password, safe='')}"
        f"@{host}:{port}/{quote(database, safe='')}?sslmode={quote(tls_mode, safe='')}"
    )


def _yaml(value: str) -> str:
    return json.dumps(value, ensure_ascii=False)


def _shared_sources_value(sources: tuple[SharedSource, ...]) -> str:
    """控制面认的写法：`名字@分量:网段,网段`，几段用 `+` 连起来。只用 `_dotenv_value` 不加引号的
    字符，免得经过 Compose 的引号处理。"""
    return "+".join(
        f"{source.name}@{source.weight}:{','.join(source.cidrs)}" for source in sources
    )


def _dotenv_value(value: str) -> str:
    if re.fullmatch(r"[A-Za-z0-9_./:@,+-]*", value):
        return value
    return json.dumps(value, ensure_ascii=False)


def _generated_config_digest(paths: DeploymentPaths) -> str:
    """为全部挂载配置生成稳定摘要，驱动 Compose 在内容变化时重建服务。"""
    digest = hashlib.sha256()
    files = sorted(
        {
            child
            for root in paths.container_config_directories()
            for child in root.rglob("*")
            if child.is_file()
        },
        key=lambda child: child.relative_to(paths.generated).as_posix(),
    )
    for path in files:
        relative = path.relative_to(paths.generated).as_posix().encode("utf-8")
        content = path.read_bytes()
        digest.update(len(relative).to_bytes(4, "big"))
        digest.update(relative)
        digest.update(len(content).to_bytes(8, "big"))
        digest.update(content)
    return digest.hexdigest()


def _write_json(path: Path, value: object, mode: int) -> None:
    _write_text(path, json.dumps(value, ensure_ascii=False, indent=2) + "\n", mode)


def _write_text(path: Path, content: str, mode: int) -> None:
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    encoded = content.encode("utf-8")
    if path.exists() and path.read_bytes() == encoded:
        path.chmod(mode)
        return

    temporary = path.with_suffix(path.suffix + ".tmp")
    if temporary.exists():
        temporary.chmod(0o600)
        temporary.unlink()
    try:
        temporary.write_text(content, encoding="utf-8", newline="\n")
        temporary.chmod(mode)
        # Windows 不允许替换只读目标；目录仍私有，替换完成后立即恢复目标权限。
        if path.exists():
            path.chmod(0o600)
        os.replace(temporary, path)
    finally:
        if temporary.exists():
            temporary.chmod(0o600)
            temporary.unlink()
        if path.exists():
            path.chmod(mode)
