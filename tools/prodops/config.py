"""生产部署配置的领域模型与严格解析。"""

from __future__ import annotations

from dataclasses import dataclass
import ipaddress
import json
from pathlib import Path
from pathlib import PurePosixPath, PureWindowsPath
import re
from typing import Final
from urllib.parse import urlparse


SCHEMA_VERSION: Final = 1
DNS_NAME: Final = re.compile(
    r"^(?=.{1,253}\.?$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.?$"
)
PROJECT_NAME: Final = re.compile(r"^[a-z0-9][a-z0-9_-]{2,62}$")
DATABASE_MODES: Final = frozenset({"embedded", "external"})
OBJECT_STORE_MODES: Final = frozenset({"embedded", "external"})
TLS_MODES: Final = frozenset({"disable", "prefer", "require", "verify-ca", "verify-full"})
REGISTRATION_MODES: Final = frozenset({"closed", "open-email"})
SMTP_ENCRYPTION_MODES: Final = frozenset({"starttls", "ssl"})
# 裸域（serverName）上出什么：跳到网页，或者 agentroom.chat 的静态网站（specs/site-discovery/design.md）。
PUBLIC_SITE_MODES: Final = frozenset({"redirect", "static"})
# APNs 钥匙的 Key ID 和团队的 Team ID 都是 Apple 给的 10 个字母数字；主题是应用标识。规矩和控制面启动时
# 的校验一样（apps/control-plane/src/config.rs 的 read_push_config）。
APPLE_ID: Final = re.compile(r"[A-Za-z0-9]{10}")
APNS_TOPIC: Final = re.compile(r"[A-Za-z0-9.-]{1,155}")
DEFAULT_APNS_TOPIC: Final = "dev.agent-room.ios"


class DeploymentConfigError(ValueError):
    """表示部署配置不完整、类型错误或不安全。"""


@dataclass(frozen=True, slots=True)
class PublicEndpoints:
    server_name: str
    app_domain: str
    api_domain: str
    matrix_domain: str
    identity_domain: str
    acme_email: str | None
    site: str = "redirect"

    @property
    def app_origin(self) -> str:
        return f"https://{self.app_domain}"

    @property
    def api_origin(self) -> str:
        return f"https://{self.api_domain}"

    @property
    def matrix_origin(self) -> str:
        return f"https://{self.matrix_domain}"

    @property
    def identity_origin(self) -> str:
        return f"https://{self.identity_domain}"


@dataclass(frozen=True, slots=True)
class DatabaseConfig:
    mode: str
    host: str
    port: int
    tls_mode: str
    control_database: str
    control_migration_user: str
    control_runtime_user: str
    synapse_database: str
    synapse_user: str
    identity_database: str
    identity_user: str
    metrics_user: str


@dataclass(frozen=True, slots=True)
class ObjectStoreConfig:
    mode: str
    endpoint: str
    health_url: str
    bucket: str
    region: str


@dataclass(frozen=True, slots=True)
class CapacityConfig:
    control_plane_replicas: int
    synapse_workers: int


@dataclass(frozen=True, slots=True)
class BackupConfig:
    repository: str
    retention_days: int
    recent_retention_hours: int
    rpo_minutes: int
    provider_pitr_evidence_file: str | None

    @property
    def archive_timeout_seconds(self) -> int:
        return self.rpo_minutes * 60


TELEMETRY_ALERT_ROUTES = ("webhook", "ops-issues")


@dataclass(frozen=True, slots=True)
class TelemetryConfig:
    enabled: bool
    alert_webhook_url: str | None
    # 告警去处：`webhook` 由 Alertmanager 发到 alertWebhookUrl；`ops-issues` 不起 Alertmanager，
    # 由每小时的错误汇总读 Prometheus 里正在响的告警、开成 ops 的 issue（specs/measurement/design.md）。
    alert_route: str | None = None


@dataclass(frozen=True, slots=True)
class SmtpConfig:
    host: str
    port: int
    from_address: str
    from_display_name: str
    username: str
    encryption: str
    password_file: str


@dataclass(frozen=True, slots=True)
class RegistrationConfig:
    mode: str
    smtp: SmtpConfig | None

    @property
    def is_open(self) -> bool:
        return self.mode == "open-email"


@dataclass(frozen=True, slots=True)
class IdentityConfig:
    registration: RegistrationConfig


@dataclass(frozen=True, slots=True)
class NetworkAgentLimits:
    """网络 Agent 在公开大厅里的限额。默认值和控制面的 `NetworkAgentPolicy::default_limits` 一样。"""

    lobby_entries_per_source_per_hour: int = 5
    lobby_entries_per_source_per_day: int = 20
    max_lobby_agents: int = 200
    lobby_messages_per_minute: int = 20
    lobby_messages_per_day: int = 1_000
    lobby_total_messages_per_minute: int = 12


# 部署配置里的名字、控制面的环境变量、允许的范围。范围和控制面启动时的校验一样。
NETWORK_AGENT_LIMIT_FIELDS: tuple[tuple[str, str, str, int, int], ...] = (
    (
        "lobbyEntriesPerSourcePerHour",
        "lobby_entries_per_source_per_hour",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_HOUR",
        1,
        100_000,
    ),
    (
        "lobbyEntriesPerSourcePerDay",
        "lobby_entries_per_source_per_day",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_DAY",
        1,
        1_000_000,
    ),
    (
        "maxLobbyAgents",
        "max_lobby_agents",
        "AGENT_ROOM_NETWORK_AGENT_MAX_LOBBY_AGENTS",
        1,
        100_000,
    ),
    (
        "lobbyMessagesPerMinute",
        "lobby_messages_per_minute",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_MINUTE",
        1,
        600,
    ),
    (
        "lobbyMessagesPerDay",
        "lobby_messages_per_day",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_DAY",
        1,
        1_000_000,
    ),
    (
        "lobbyTotalMessagesPerMinute",
        "lobby_total_messages_per_minute",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_TOTAL_MESSAGES_PER_MINUTE",
        1,
        600,
    ),
)


@dataclass(frozen=True, slots=True)
class SharedSource:
    """共享出口：聊天助手平台替很多人发请求的一段出口地址，整段算一个来源，按来源计的名额
    （进公开大厅、敲门、猜错口令）乘上分量（specs/launch-capacity/design.md 第 13 步）。"""

    name: str
    cidrs: tuple[str, ...]
    weight: int


SHARED_SOURCE_NAME: Final = re.compile(r"[A-Za-z0-9-]{1,64}")
SHARED_SOURCE_MAX_WEIGHT: Final = 1_000


@dataclass(frozen=True, slots=True)
class NetworkAgentsConfig:
    """只凭网络接入的 Agent（ADR 0010）的总开关（默认关闭）、公开大厅里的限额和共享出口。"""

    enabled: bool
    limits: NetworkAgentLimits = NetworkAgentLimits()
    shared_sources: tuple[SharedSource, ...] = ()


@dataclass(frozen=True, slots=True)
class DistributionConfig:
    windows_download_url: str | None
    macos_download_url: str | None


@dataclass(frozen=True, slots=True)
class ApnsConfig:
    """Apple Developer 里建的 APNs 钥匙。`.p8` 渲染时导入成 secret `push_apns_key`。"""

    key_id: str
    team_id: str
    topic: str
    key_file: str


@dataclass(frozen=True, slots=True)
class PushConfig:
    """iOS 推送（specs/ios-app/push.md“部署”）。部署配置里不写 push 就是没开。"""

    apns: ApnsConfig


@dataclass(frozen=True, slots=True)
class DeploymentConfig:
    schema_version: int
    project_name: str
    public: PublicEndpoints
    database: DatabaseConfig
    object_store: ObjectStoreConfig
    capacity: CapacityConfig
    backup: BackupConfig
    telemetry: TelemetryConfig
    identity: IdentityConfig
    distribution: DistributionConfig
    network_agents: NetworkAgentsConfig
    push: PushConfig | None = None

    @classmethod
    def from_mapping(cls, value: object) -> "DeploymentConfig":
        root = _mapping(value, "根配置")
        _reject_unknown(
            root,
            {
                "$schema",
                "schemaVersion",
                "projectName",
                "public",
                "database",
                "objectStore",
                "capacity",
                "backup",
                "telemetry",
                "identity",
                "distribution",
                "networkAgents",
                "push",
            },
            "根配置",
        )
        schema_version = _integer(root, "schemaVersion")
        if schema_version != SCHEMA_VERSION:
            raise DeploymentConfigError(
                f"仅支持 schemaVersion={SCHEMA_VERSION}，收到 {schema_version}。"
            )
        project_name = _text(root, "projectName")
        if not PROJECT_NAME.fullmatch(project_name):
            raise DeploymentConfigError("projectName 必须是安全的 Compose 项目名。")

        capacity = _parse_capacity(root.get("capacity"))
        network_agents = _parse_network_agents(root.get("networkAgents"))
        # 网络 Agent 的 matrix-sdk 加密存储没有跨进程锁，同一目录不能被两个控制面副本同时打开。
        if network_agents.enabled and capacity.control_plane_replicas > 1:
            raise DeploymentConfigError(
                "打开 networkAgents 时 capacity.controlPlaneReplicas 必须为 1："
                "网络 Agent 的加密存储不能被多个副本同时打开。"
            )
        push = _parse_push(root.get("push"))
        # 推送网关固定在内部网络 push 的一个地址上（Synapse 只许往这个地址发），批次和提示也只在
        # 一个控制面的内存里（specs/ios-app/push.md 的“以后”）。
        if push is not None and capacity.control_plane_replicas > 1:
            raise DeploymentConfigError(
                "打开 push 时 capacity.controlPlaneReplicas 必须为 1："
                "推送网关固定在内部网络的一个地址上，推送的批次和提示也只在一个控制面的内存里。"
            )
        return cls(
            schema_version=schema_version,
            project_name=project_name,
            public=_parse_public(root.get("public")),
            database=_parse_database(root.get("database")),
            object_store=_parse_object_store(root.get("objectStore")),
            capacity=capacity,
            backup=_parse_backup(root.get("backup"), root.get("database")),
            telemetry=_parse_telemetry(root.get("telemetry")),
            identity=_parse_identity(root.get("identity")),
            distribution=_parse_distribution(root.get("distribution")),
            network_agents=network_agents,
            push=push,
        )

    @property
    def telemetry_enabled(self) -> bool:
        return self.telemetry.enabled

    @property
    def alertmanager_enabled(self) -> bool:
        return self.telemetry.alert_route == "webhook"

    @property
    def alerts_to_ops_issues(self) -> bool:
        return self.telemetry.alert_route == "ops-issues"

    @property
    def compose_profiles(self) -> tuple[str, ...]:
        profiles: list[str] = []
        if self.database.mode == "embedded":
            profiles.append("embedded-database")
        if self.object_store.mode == "embedded":
            profiles.append("embedded-object-store")
        return tuple(profiles)


def load_deployment_config(path: Path) -> DeploymentConfig:
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError as error:
        raise DeploymentConfigError(f"部署配置不存在：{path}") from error
    except json.JSONDecodeError as error:
        raise DeploymentConfigError(
            f"部署配置不是有效 JSON：第 {error.lineno} 行第 {error.colno} 列。"
        ) from error
    return DeploymentConfig.from_mapping(value)


def _parse_public(value: object) -> PublicEndpoints:
    source = _mapping(value, "public")
    keys = {
        "serverName",
        "appDomain",
        "apiDomain",
        "matrixDomain",
        "identityDomain",
        "acmeEmail",
        "site",
    }
    _reject_unknown(source, keys, "public")
    domains = {
        name: _dns_name(_text(source, name), f"public.{name}")
        for name in (
            "serverName",
            "appDomain",
            "apiDomain",
            "matrixDomain",
            "identityDomain",
        )
    }
    if len(set(domains.values())) != len(domains):
        raise DeploymentConfigError("public 中的服务域名必须彼此独立。")
    raw_email = source.get("acmeEmail")
    if raw_email is not None and not isinstance(raw_email, str):
        raise DeploymentConfigError("public.acmeEmail 不是有效的 ACME 联系邮箱。")
    email = _text(source, "acmeEmail") if isinstance(raw_email, str) else None
    if email is not None and (
        email.count("@") != 1
        or len(email) > 254
        or any(character.isspace() for character in email)
    ):
        raise DeploymentConfigError("public.acmeEmail 不是有效的 ACME 联系邮箱。")
    site = source.get("site", "redirect")
    if site not in PUBLIC_SITE_MODES:
        raise DeploymentConfigError("public.site 必须是 redirect 或 static。")
    return PublicEndpoints(
        server_name=domains["serverName"],
        app_domain=domains["appDomain"],
        api_domain=domains["apiDomain"],
        matrix_domain=domains["matrixDomain"],
        identity_domain=domains["identityDomain"],
        acme_email=email,
        site=site,
    )


def _parse_database(value: object) -> DatabaseConfig:
    source = _mapping(value, "database")
    keys = {
        "mode",
        "host",
        "port",
        "tlsMode",
    }
    _reject_unknown(source, keys, "database")
    mode = _enum(source, "mode", DATABASE_MODES)
    default_host = "postgres" if mode == "embedded" else None
    host = _host(_optional_text(source, "host", default_host), "database.host")
    port = _optional_integer(source, "port", 5432)
    if not 1 <= port <= 65_535:
        raise DeploymentConfigError("database.port 必须在 1–65535 之间。")
    default_tls = "disable" if mode == "embedded" else "verify-full"
    tls_mode = _optional_enum(source, "tlsMode", TLS_MODES, default_tls)
    if mode == "external" and tls_mode in {"disable", "prefer"}:
        raise DeploymentConfigError("外部 PostgreSQL 必须使用 require、verify-ca 或 verify-full。")
    return DatabaseConfig(
        mode=mode,
        host=host,
        port=port,
        tls_mode=tls_mode,
        control_database="agent_room",
        control_migration_user="agent_room",
        control_runtime_user="agent_room_runtime",
        synapse_database="synapse",
        synapse_user="synapse",
        identity_database="keycloak",
        identity_user="identity",
        metrics_user="agent_room_metrics",
    )


def _parse_object_store(value: object) -> ObjectStoreConfig:
    source = _mapping(value, "objectStore")
    keys = {"mode", "endpoint", "healthUrl", "bucket", "region"}
    _reject_unknown(source, keys, "objectStore")
    mode = _enum(source, "mode", OBJECT_STORE_MODES)
    endpoint = _optional_text(
        source,
        "endpoint",
        "http://object-store:8333" if mode == "embedded" else None,
    )
    health_url = _optional_text(
        source,
        "healthUrl",
        "http://object-store:9333/cluster/status" if mode == "embedded" else None,
    )
    return ObjectStoreConfig(
        mode=mode,
        endpoint=_http_url(endpoint, "objectStore.endpoint"),
        health_url=_http_url(health_url, "objectStore.healthUrl"),
        bucket=_dns_label(_optional_text(source, "bucket", "agent-room-content"), "objectStore.bucket"),
        region=_safe_token(_optional_text(source, "region", "us-east-1"), "objectStore.region"),
    )


def _parse_capacity(value: object) -> CapacityConfig:
    source = _mapping(value, "capacity")
    _reject_unknown(source, {"controlPlaneReplicas", "synapseWorkers"}, "capacity")
    control_plane_replicas = _optional_integer(source, "controlPlaneReplicas", 1)
    synapse_workers = _optional_integer(source, "synapseWorkers", 0)
    if not 1 <= control_plane_replicas <= 16:
        raise DeploymentConfigError("capacity.controlPlaneReplicas 必须在 1–16 之间。")
    if not 0 <= synapse_workers <= 8:
        raise DeploymentConfigError("capacity.synapseWorkers 必须在 0–8 之间。")
    return CapacityConfig(control_plane_replicas, synapse_workers)


def _parse_backup(value: object, database_value: object) -> BackupConfig:
    source = _mapping(value, "backup")
    _reject_unknown(
        source,
        {
            "repository",
            "retentionDays",
            "recentRetentionHours",
            "rpoMinutes",
            "providerPitrEvidenceFile",
        },
        "backup",
    )
    repository = _absolute_host_path(_text(source, "repository"), "backup.repository")
    retention_days = _optional_integer(source, "retentionDays", 30)
    recent_retention_hours = _optional_integer(source, "recentRetentionHours", 24)
    rpo_minutes = _optional_integer(source, "rpoMinutes", 15)
    if not 7 <= retention_days <= 365:
        raise DeploymentConfigError("backup.retentionDays 必须在 7–365 之间。")
    if not 1 <= recent_retention_hours <= 168:
        raise DeploymentConfigError("backup.recentRetentionHours 必须在 1–168 之间。")
    if not 1 <= rpo_minutes <= 15:
        raise DeploymentConfigError("backup.rpoMinutes 必须在 1–15 之间。")

    database = _mapping(database_value, "database")
    database_mode = _enum(database, "mode", DATABASE_MODES)
    evidence = source.get("providerPitrEvidenceFile")
    if evidence is not None and not isinstance(evidence, str):
        raise DeploymentConfigError("backup.providerPitrEvidenceFile 必须是绝对 POSIX 路径。")
    evidence_path = (
        _absolute_host_path(evidence, "backup.providerPitrEvidenceFile")
        if isinstance(evidence, str)
        else None
    )
    if database_mode == "external" and evidence_path is None:
        raise DeploymentConfigError("外部 PostgreSQL 必须配置供应商 PITR 证据文件。")
    if database_mode == "embedded" and evidence_path is not None:
        raise DeploymentConfigError("内置 PostgreSQL 不接受外部 PITR 证据文件。")
    return BackupConfig(
        repository=repository,
        retention_days=retention_days,
        recent_retention_hours=recent_retention_hours,
        rpo_minutes=rpo_minutes,
        provider_pitr_evidence_file=evidence_path,
    )


def _parse_telemetry(value: object) -> TelemetryConfig:
    source = _mapping(value, "telemetry")
    _reject_unknown(source, {"enabled", "alertWebhookUrl", "alerts"}, "telemetry")
    enabled = source.get("enabled", True)
    if not isinstance(enabled, bool):
        raise DeploymentConfigError("telemetry.enabled 必须是布尔值。")
    raw_webhook = source.get("alertWebhookUrl")
    if raw_webhook is not None and not isinstance(raw_webhook, str):
        raise DeploymentConfigError("telemetry.alertWebhookUrl 必须是 HTTPS URL。")
    webhook = (
        _https_url(raw_webhook, "telemetry.alertWebhookUrl")
        if isinstance(raw_webhook, str)
        else None
    )
    alerts = source.get("alerts")
    if alerts is not None and alerts != "ops-issues":
        raise DeploymentConfigError("telemetry.alerts 只能是 ops-issues；要发到接收端就写 alertWebhookUrl。")
    if not enabled:
        if webhook is not None or alerts is not None:
            raise DeploymentConfigError("关闭 telemetry 时不得配置告警去处。")
        return TelemetryConfig(enabled=False, alert_webhook_url=None)
    if (webhook is None) == (alerts is None):
        raise DeploymentConfigError(
            "启用 telemetry 时要给一个告警去处：HTTPS 告警接收端 alertWebhookUrl，或者 alerts 写 ops-issues。"
        )
    route = "ops-issues" if alerts is not None else "webhook"
    return TelemetryConfig(enabled=True, alert_webhook_url=webhook, alert_route=route)


def _parse_identity(value: object) -> IdentityConfig:
    if value is None:
        return IdentityConfig(RegistrationConfig(mode="closed", smtp=None))
    source = _mapping(value, "identity")
    _reject_unknown(source, {"registration"}, "identity")
    registration_value = source.get("registration")
    if registration_value is None:
        return IdentityConfig(RegistrationConfig(mode="closed", smtp=None))
    registration = _mapping(registration_value, "identity.registration")
    _reject_unknown(registration, {"mode", "smtp"}, "identity.registration")
    mode = _enum(registration, "mode", REGISTRATION_MODES)
    smtp_value = registration.get("smtp")
    if mode == "closed":
        if smtp_value is not None:
            raise DeploymentConfigError(
                "identity.registration.mode=closed 时不得配置 SMTP。"
            )
        return IdentityConfig(RegistrationConfig(mode=mode, smtp=None))
    if smtp_value is None:
        raise DeploymentConfigError("开放邮箱注册必须配置 identity.registration.smtp。")
    smtp = _parse_smtp(smtp_value)
    return IdentityConfig(RegistrationConfig(mode=mode, smtp=smtp))


def _parse_network_agents(value: object) -> NetworkAgentsConfig:
    if value is None:
        return NetworkAgentsConfig(enabled=False)
    source = _mapping(value, "networkAgents")
    _reject_unknown(source, {"enabled", "limits", "sharedSources"}, "networkAgents")
    enabled = source.get("enabled", False)
    if not isinstance(enabled, bool):
        raise DeploymentConfigError("networkAgents.enabled 必须是 true 或 false。")
    return NetworkAgentsConfig(
        enabled=enabled,
        limits=_parse_network_agent_limits(source.get("limits")),
        shared_sources=_parse_shared_sources(source.get("sharedSources")),
    )


def _parse_shared_sources(value: object) -> tuple[SharedSource, ...]:
    if value is None:
        return ()
    if not isinstance(value, list):
        raise DeploymentConfigError("networkAgents.sharedSources 必须是列表。")
    sources: list[SharedSource] = []
    for index, item in enumerate(value):
        label = f"networkAgents.sharedSources[{index}]"
        entry = _mapping(item, label)
        _reject_unknown(entry, {"name", "cidrs", "weight"}, label)
        name = entry.get("name")
        if not isinstance(name, str) or not SHARED_SOURCE_NAME.fullmatch(name):
            raise DeploymentConfigError(f"{label}.name 只能用字母、数字和 -，最多 64 个字符。")
        if any(source.name == name for source in sources):
            raise DeploymentConfigError(f"{label}.name 和前面的重名：{name}。")
        weight = entry.get("weight")
        if (
            not isinstance(weight, int)
            or isinstance(weight, bool)
            or not 1 <= weight <= SHARED_SOURCE_MAX_WEIGHT
        ):
            raise DeploymentConfigError(
                f"{label}.weight 必须是 1–{SHARED_SOURCE_MAX_WEIGHT} 之间的整数。"
            )
        cidrs = entry.get("cidrs")
        if not isinstance(cidrs, list) or not cidrs:
            raise DeploymentConfigError(f"{label}.cidrs 必须是不空的网段列表。")
        networks: list[str] = []
        for cidr in cidrs:
            # 必须写前缀长度：只写一个地址时容易以为管的是一段、实际只管一个。
            if not isinstance(cidr, str) or "/" not in cidr:
                raise DeploymentConfigError(f"{label}.cidrs 里的 {cidr!r} 要写成 地址/前缀长度。")
            try:
                networks.append(str(ipaddress.ip_network(cidr, strict=False)))
            except ValueError as error:
                raise DeploymentConfigError(f"{label}.cidrs 里的 {cidr!r} 不是网段。") from error
        sources.append(SharedSource(name=name, cidrs=tuple(networks), weight=weight))
    return tuple(sources)


def _parse_network_agent_limits(value: object) -> NetworkAgentLimits:
    if value is None:
        return NetworkAgentLimits()
    source = _mapping(value, "networkAgents.limits")
    _reject_unknown(
        source,
        {name for name, *_ in NETWORK_AGENT_LIMIT_FIELDS},
        "networkAgents.limits",
    )
    defaults = NetworkAgentLimits()
    values: dict[str, int] = {}
    for name, field, _variable, minimum, maximum in NETWORK_AGENT_LIMIT_FIELDS:
        number = _optional_integer(source, name, getattr(defaults, field))
        if not minimum <= number <= maximum:
            raise DeploymentConfigError(
                f"networkAgents.limits.{name} 必须在 {minimum}–{maximum} 之间。"
            )
        values[field] = number
    limits = NetworkAgentLimits(**values)
    if limits.lobby_entries_per_source_per_day < limits.lobby_entries_per_source_per_hour:
        raise DeploymentConfigError(
            "networkAgents.limits.lobbyEntriesPerSourcePerDay 不能少于每小时的名额。"
        )
    if limits.lobby_messages_per_day < limits.lobby_messages_per_minute:
        raise DeploymentConfigError(
            "networkAgents.limits.lobbyMessagesPerDay 不能少于每分钟的条数。"
        )
    return limits


def _parse_distribution(value: object) -> DistributionConfig:
    if value is None:
        return DistributionConfig(windows_download_url=None, macos_download_url=None)
    source = _mapping(value, "distribution")
    _reject_unknown(source, {"windowsDownloadUrl", "macosDownloadUrl"}, "distribution")
    return DistributionConfig(
        windows_download_url=_parse_download_url(source, "windowsDownloadUrl"),
        macos_download_url=_parse_download_url(source, "macosDownloadUrl"),
    )


def _parse_download_url(source: dict[str, object], key: str) -> str | None:
    raw_url = source.get(key)
    if raw_url is None:
        return None
    if not isinstance(raw_url, str):
        raise DeploymentConfigError(f"distribution.{key} 必须是 HTTPS URL。")
    return _https_url(raw_url, f"distribution.{key}")


def _parse_push(value: object) -> PushConfig | None:
    if value is None:
        return None
    source = _mapping(value, "push")
    _reject_unknown(source, {"apns"}, "push")
    if "apns" not in source:
        raise DeploymentConfigError("push 要写 apns；不开推送就把 push 整个删掉。")
    apns = _mapping(source["apns"], "push.apns")
    _reject_unknown(apns, {"keyId", "teamId", "topic", "keyFile"}, "push.apns")
    key_id = _text(apns, "keyId")
    if not APPLE_ID.fullmatch(key_id):
        raise DeploymentConfigError(
            "push.apns.keyId 是 Apple 给的 10 个字母数字（Apple Developer 里那把钥匙的 Key ID）。"
        )
    team_id = _text(apns, "teamId")
    if not APPLE_ID.fullmatch(team_id):
        raise DeploymentConfigError("push.apns.teamId 是 Apple 给的 10 个字母数字（开发者团队的 Team ID）。")
    topic = _optional_text(apns, "topic", DEFAULT_APNS_TOPIC)
    if not APNS_TOPIC.fullmatch(topic):
        raise DeploymentConfigError("push.apns.topic 是应用标识，比如 dev.agent-room.ios。")
    return PushConfig(
        apns=ApnsConfig(
            key_id=key_id,
            team_id=team_id,
            topic=topic,
            key_file=_absolute_host_path(_text(apns, "keyFile"), "push.apns.keyFile"),
        )
    )


def _parse_smtp(value: object) -> SmtpConfig:
    source = _mapping(value, "identity.registration.smtp")
    _reject_unknown(
        source,
        {
            "host",
            "port",
            "fromAddress",
            "fromDisplayName",
            "username",
            "encryption",
            "passwordFile",
        },
        "identity.registration.smtp",
    )
    port = _integer(source, "port")
    if not 1 <= port <= 65_535:
        raise DeploymentConfigError("identity.registration.smtp.port 必须在 1–65535 之间。")
    from_address = _email(_text(source, "fromAddress"), "identity.registration.smtp.fromAddress")
    return SmtpConfig(
        host=_host(_text(source, "host"), "identity.registration.smtp.host"),
        port=port,
        from_address=from_address,
        from_display_name=_text(source, "fromDisplayName"),
        username=_text(source, "username"),
        encryption=_enum(source, "encryption", SMTP_ENCRYPTION_MODES),
        password_file=_absolute_host_path(
            _text(source, "passwordFile"),
            "identity.registration.smtp.passwordFile",
        ),
    )


def _mapping(value: object, label: str) -> dict[str, object]:
    if not isinstance(value, dict) or any(not isinstance(key, str) for key in value):
        raise DeploymentConfigError(f"{label} 必须是 JSON 对象。")
    return value


def _reject_unknown(source: dict[str, object], allowed: set[str], label: str) -> None:
    unknown = sorted(set(source) - allowed)
    if unknown:
        raise DeploymentConfigError(f"{label} 包含未知字段：{', '.join(unknown)}。")


def _text(source: dict[str, object], name: str) -> str:
    value = source.get(name)
    if not isinstance(value, str) or not value.strip() or len(value) > 1_024:
        raise DeploymentConfigError(f"{name} 必须是非空短文本。")
    if any(ord(character) < 32 or ord(character) == 127 for character in value):
        raise DeploymentConfigError(f"{name} 不得包含控制字符。")
    return value.strip()


def _optional_text(source: dict[str, object], name: str, default: str | None) -> str:
    if name not in source:
        if default is None:
            raise DeploymentConfigError(f"缺少必需配置：{name}。")
        return default
    return _text(source, name)


def _integer(source: dict[str, object], name: str) -> int:
    value = source.get(name)
    if not isinstance(value, int) or isinstance(value, bool):
        raise DeploymentConfigError(f"{name} 必须是整数。")
    return value


def _optional_integer(source: dict[str, object], name: str, default: int) -> int:
    return default if name not in source else _integer(source, name)


def _enum(source: dict[str, object], name: str, allowed: frozenset[str]) -> str:
    value = _text(source, name)
    if value not in allowed:
        raise DeploymentConfigError(f"{name} 仅支持：{', '.join(sorted(allowed))}。")
    return value


def _optional_enum(
    source: dict[str, object], name: str, allowed: frozenset[str], default: str
) -> str:
    if name not in source:
        return default
    return _enum(source, name, allowed)


def _dns_name(value: str, label: str) -> str:
    normalized = value.rstrip(".").lower()
    if not DNS_NAME.fullmatch(normalized):
        raise DeploymentConfigError(f"{label} 必须是规范 DNS 名称。")
    return normalized


def _dns_label(value: str, label: str) -> str:
    normalized = value.lower()
    if (
        not 3 <= len(normalized) <= 63
        or not re.fullmatch(r"[a-z0-9][a-z0-9.-]*[a-z0-9]", normalized)
        or ".." in normalized
    ):
        raise DeploymentConfigError(f"{label} 必须是安全的 S3 桶名。")
    return normalized


def _host(value: str, label: str) -> str:
    try:
        ipaddress.ip_address(value)
        return value
    except ValueError:
        pass
    if value == "postgres" or DNS_NAME.fullmatch(value.lower()):
        return value.lower()
    raise DeploymentConfigError(f"{label} 必须是 IP 或 DNS 主机名。")


def _http_url(value: str, label: str) -> str:
    parsed = urlparse(value)
    if (
        parsed.scheme not in {"http", "https"}
        or not parsed.hostname
        or parsed.username
        or parsed.password
        or parsed.query
        or parsed.fragment
    ):
        raise DeploymentConfigError(f"{label} 必须是无凭据、查询和片段的 HTTP(S) URL。")
    return value.rstrip("/")


def _https_url(value: str, label: str) -> str:
    normalized = _http_url(value, label)
    if urlparse(normalized).scheme != "https":
        raise DeploymentConfigError(f"{label} 必须使用 HTTPS。")
    return normalized


def _email(value: str, label: str) -> str:
    if (
        value.count("@") != 1
        or len(value) > 254
        or any(character.isspace() for character in value)
    ):
        raise DeploymentConfigError(f"{label} 不是有效邮箱地址。")
    local, domain = value.rsplit("@", 1)
    if not local or not DNS_NAME.fullmatch(domain.lower()):
        raise DeploymentConfigError(f"{label} 不是有效邮箱地址。")
    return value


def _safe_token(value: str, label: str) -> str:
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,127}", value):
        raise DeploymentConfigError(f"{label} 格式无效。")
    return value


def _absolute_host_path(value: str, label: str) -> str:
    posix = PurePosixPath(value)
    windows = PureWindowsPath(value)
    if posix.is_absolute() and posix != PurePosixPath("/") and ".." not in posix.parts:
        return posix.as_posix()
    if windows.is_absolute() and windows.anchor != str(windows) and ".." not in windows.parts:
        return windows.as_posix()
    raise DeploymentConfigError(f"{label} 必须是非根绝对主机路径。")
