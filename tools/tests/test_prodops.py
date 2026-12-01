from __future__ import annotations

import importlib.util
import ipaddress
import json
import os
import base64
import io
from pathlib import Path
import re
import shutil
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from urllib.error import URLError
from urllib.parse import urlparse
import uuid

from tools.prodops.config import (
    NETWORK_AGENT_LIMIT_FIELDS,
    DeploymentConfig,
    DeploymentConfigError,
    NetworkAgentLimits,
    SharedSource,
    load_deployment_config,
)
from tools.prodops.network_agents import NetworkAgentTargetError, disable_statement
from tools.prodops.onboarding_funnel import CHAT_RETENTION
from tools.prodops.render import (
    APP_PAGE_PATHS,
    CONTAINER_CONFIG_DIRECTORY_MODE,
    CONTAINER_CONFIG_FILE_MODE,
    PRIVATE_DIRECTORY_MODE,
    PUSH_GATEWAY_ADDRESS,
    PUSH_GATEWAY_URL,
    PUSH_NETWORK_SUBNET,
    DeploymentPaths,
    _generated_config_digest,
    control_plane_database_connections,
    render_deployment,
)
from tools.prodops.runtime import (
    COMPOSE_FILE,
    ProductionRuntime,
    ProductionRuntimeError,
    TELEMETRY_SERVICES,
    _meets_nominal_memory,
)
from tools.prodops.secrets import (
    CONTAINER_SECRET_FILE_MODE,
    SECRET_DIRECTORY_MODE,
    SECRET_NAMES,
    SecretStore,
    SecretStoreError,
)


ROOT = Path(__file__).resolve().parents[2]
EXAMPLE = ROOT / "infra" / "production" / "deployment.example.json"


def _load_keycloak_reconcile():
    script = ROOT / "infra" / "production" / "keycloak-registration-reconcile.py"
    specification = importlib.util.spec_from_file_location(
        "agent_room_keycloak_registration_reconcile", script
    )
    assert specification is not None and specification.loader is not None
    module = importlib.util.module_from_spec(specification)
    specification.loader.exec_module(module)
    return module
EXTERNAL_EXAMPLE = ROOT / "infra" / "production" / "deployment.external.example.json"
SCHEMA = ROOT / "infra" / "production" / "deployment.schema.json"
# compose.yaml 里必填（`${名字:?说明}`）的变量。发版部署先把生产的源码切到候选，再拿上一版渲染的
# compose.env 做部署前备份（这时故意不重新渲染，留住上一版的配置）；候选新加的必填变量上一版的
# compose.env 里没有，compose 整个起不来。Alpha 73 就停在这里，等定时备份按候选重新渲染了一遍才过。
# 所以新变量先带默认值（`${名字:-值}`），等一版发出去、生产的 compose.env 里有了，再加进这份名单改成必填。
REQUIRED_COMPOSE_VARIABLES = frozenset(
    {
        "AGENT_ROOM_BACKUP_REPOSITORY",
        "AGENT_ROOM_CONTROL_PLANE_DB_MAX_CONNECTIONS",
        "AGENT_ROOM_DB_HOST",
        "AGENT_ROOM_DB_PORT",
        "AGENT_ROOM_GENERATED_CONFIG_DIGEST",
        "AGENT_ROOM_IDENTITY_DOMAIN",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_DAY",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_HOUR",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_DAY",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_MINUTE",
        "AGENT_ROOM_NETWORK_AGENT_LOBBY_TOTAL_MESSAGES_PER_MINUTE",
        "AGENT_ROOM_NETWORK_AGENT_MAX_LOBBY_AGENTS",
        "AGENT_ROOM_PROJECT_NAME",
        "AGENT_ROOM_STATE_DIR",
        "KEYCLOAK_DB_NAME",
        "KEYCLOAK_DB_USER",
    }
)


def write_apns_key(path: Path, *, newline: str = "\n") -> str:
    """写一份假的 .p8（PEM 包着的、像 PKCS#8 的 DER），只许所有者读；回规整以后的内容。"""

    der = bytes([0x30, 0x81, 0x87]) + os.urandom(135)
    body = base64.b64encode(der).decode("ascii")
    lines = ["-----BEGIN PRIVATE KEY-----", *(body[i : i + 64] for i in range(0, len(body), 64)), "-----END PRIVATE KEY-----"]
    # Apple 下载的文件末尾没有换行。
    path.write_bytes(newline.join(lines).encode("ascii"))
    path.chmod(0o600)
    return "\n".join(lines)


def push_config_value(key_file: Path) -> dict[str, object]:
    value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
    value["push"] = {"apns": {"keyId": "ABC123DEFG", "teamId": "BU45348SS5", "keyFile": str(key_file)}}
    return value


def open_email_config(password_file: Path) -> DeploymentConfig:
    value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
    value["identity"] = {
        "registration": {
            "mode": "open-email",
            "smtp": {
                "host": "smtp.agent-room.example",
                "port": 587,
                "fromAddress": "hello@agent-room.example",
                "fromDisplayName": "Agent Room",
                "username": "hello@agent-room.example",
                "encryption": "starttls",
                "passwordFile": str(password_file),
            },
        }
    }
    return DeploymentConfig.from_mapping(value)


class ProductionConfigTests(unittest.TestCase):
    def test_example_matches_strict_domain_model(self) -> None:
        config = load_deployment_config(EXAMPLE)

        self.assertEqual(config.schema_version, 1)
        self.assertEqual(config.database.mode, "embedded")
        self.assertEqual(config.backup.rpo_minutes, 15)
        self.assertEqual(config.backup.recent_retention_hours, 24)
        self.assertEqual(config.backup.archive_timeout_seconds, 900)
        self.assertEqual(
            config.telemetry.alert_webhook_url,
            "https://alerts.agent-room.example/v1/events",
        )
        self.assertEqual(config.compose_profiles, ("embedded-database", "embedded-object-store"))
        self.assertEqual(json.loads(SCHEMA.read_text(encoding="utf-8"))["$schema"], "https://json-schema.org/draft/2020-12/schema")

    def test_physical_backup_copies_only_required_wal_interval(self) -> None:
        script = (ROOT / "infra" / "production" / "postgres-base-backup.sh").read_text(
            encoding="utf-8"
        )

        self.assertNotIn("cp -a /archive/.", script)
        self.assertIn('name=${source##*/}', script)
        self.assertIn('[ "$name" \\< "$start_wal" ]', script)
        self.assertIn('[ "$name" \\> "$wal_file" ]', script)

    def test_physical_backup_is_compressed_and_archived_wal_is_parsed(self) -> None:
        script = (ROOT / "infra" / "production" / "postgres-base-backup.sh").read_text(
            encoding="utf-8"
        )

        self.assertIn("--format tar", script)
        self.assertIn("--compress client-gzip:1", script)
        self.assertNotIn("--format plain", script)
        self.assertIn("pg_verifybackup --exit-on-error --format tar --no-parse-wal", script)
        self.assertIn('pg_waldump --quiet --path="$target/wal"', script)

    def test_archive_command_publishes_only_complete_segments(self) -> None:
        compose = (ROOT / "infra" / "production" / "compose.yaml").read_text(encoding="utf-8")
        match = re.search(r"^      - archive_command=(.+)$", compose, re.MULTILINE)
        assert match is not None
        command = match.group(1)

        # 先写临时文件、落盘再改名；同名的已经在了，内容一样才算归档过。
        self.assertIn("cp %p /archive/.%f.partial && sync /archive/.%f.partial", command)
        self.assertIn("mv /archive/.%f.partial /archive/%f", command)
        self.assertIn("then cmp -s %p /archive/%f;", command)
        self.assertIn("      - wal_compression=zstd\n", compose)
        self.assertIn("      - checkpoint_timeout=15min\n", compose)

    def test_wal_archive_deletes_originals_only_after_reading_storing_and_recording(self) -> None:
        script = (ROOT / "infra" / "production" / "postgres-wal-archive.sh").read_text(encoding="utf-8")
        order = [
            script.index("pg_waldump --quiet"),
            script.index('gzip -dc "$partial" | cmp -s - "$path"'),
            script.index('mv "$partial" "$store/$file.gz"'),
            script.index('mv "$partial" "$log"'),
            script.index('sync -f "$log"'),
            script.index('rm -f "$path"'),
        ]

        self.assertEqual(order, sorted(order))
        self.assertIn('[ "$(stat -c %s "$archive/$file")" = "$segment_size" ]', script)
        self.assertIn('[ "$file" \\> "$wal_file" ] || rm -f "$path"', script)

    def test_switched_segment_is_named_one_byte_before_the_switch_position(self) -> None:
        # 切换落空时 pg_switch_wal() 回的是新一段的起点，PostgreSQL 18 的 pg_walfile_name 在那里认的是还在写的
        # 新一段，等它归档要等到下一次切换（agent-room-ops#131）。“生产备份实跑”用生产同款镜像核对这一点。
        for name in ("postgres-wal-archive.sh", "postgres-base-backup.sh"):
            script = (ROOT / "infra" / "production" / name).read_text(encoding="utf-8")
            with self.subTest(script=name):
                self.assertIn("pg_walfile_name(pg_switch_wal() - 1)", script)
                self.assertNotIn("pg_walfile_name(pg_switch_wal())", script)

    @unittest.skipUnless(shutil.which("sh"), "需要 sh")
    def test_wal_archive_computes_segment_names_like_postgres(self) -> None:
        script = (ROOT / "infra" / "production" / "postgres-wal-archive.sh").read_text(encoding="utf-8")
        functions = "\n".join(
            re.search(rf"^{name}\(\) \{{\n.*?^\}}$", script, re.MULTILINE | re.DOTALL).group(0)
            for name in ("segment_number", "segment_name", "name_number")
        )
        program = (
            "timeline=00000001\nsegment_size=16777216\nper_log=256\n"
            + functions
            + '\nsegment_name "$(segment_number 0/16B6C50)"; echo'
            + '\nsegment_name "$(segment_number 1A/FF000028)"; echo'
            + "\nname_number 000000010000001A000000FF\n"
        )

        result = subprocess.run(["sh", "-c", program], capture_output=True, text=True, check=True)

        # 和 PostgreSQL 的 XLByteToSeg、XLogFileName 一样：16 MB 一段，每 4 GB 256 段。
        self.assertEqual(
            result.stdout.split(),
            ["000000010000000000000001", "000000010000001A000000FF", str(0x1A * 256 + 0xFF)],
        )

    @unittest.skipUnless(shutil.which("sed"), "需要 sed")
    def test_wal_ranges_are_read_from_the_backup_manifest(self) -> None:
        script = (ROOT / "infra" / "production" / "postgres-base-backup.sh").read_text(
            encoding="utf-8"
        )
        expression = re.search(r"wal_ranges=\$\(sed -n '([^']+)' ", script)
        assert expression is not None
        # 照 PostgreSQL 18 backup_manifest.c 的写法：区间之间用 ",\n" 隔开。
        manifest = (
            '{ "PostgreSQL-Backup-Manifest-Version": 2,\n'
            '"Files": [\n{ "Path": "backup_label", "Size": 225 }\n],\n'
            '"WAL-Ranges": [\n'
            '{ "Timeline": 1, "Start-LSN": "0/9000028", "End-LSN": "0/9000158" },\n'
            '{ "Timeline": 2, "Start-LSN": "1A/0000F0A8", "End-LSN": "1A/1000000" }\n'
            '],\n"Manifest-Checksum": "00"}\n'
        )

        result = subprocess.run(
            ["sed", "-n", expression.group(1)],
            input=manifest,
            capture_output=True,
            text=True,
            check=True,
        )

        self.assertEqual(
            result.stdout.splitlines(),
            ["1 0/9000028 0/9000158", "2 1A/0000F0A8 1A/1000000"],
        )

    def test_production_never_points_the_github_reader_at_a_fake(self) -> None:
        # 读 GitHub 的主机在生产上写死；本机回环地址上的假 GitHub 只给无头验收（project-rooms.md 的 3P-9）。
        name = "AGENT_ROOM_ACCEPTANCE_GITHUB_ADDRESS"
        text_suffixes = {".py", ".yaml", ".yml", ".json", ".toml", ".conf", ".sh", ".service", ".timer", ".md"}
        for directory in (ROOT / "infra" / "production", ROOT / "tools" / "prodops"):
            for path in directory.rglob("*"):
                if path.is_file() and path.suffix in text_suffixes:
                    self.assertNotIn(name, path.read_text(encoding="utf-8", errors="ignore"), str(path))

    def test_unknown_configuration_is_rejected(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["unsafeDefault"] = True

        with self.assertRaises(DeploymentConfigError):
            DeploymentConfig.from_mapping(value)

    def test_external_database_requires_transport_security(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["database"] = {
            "mode": "external",
            "host": "postgres.agent-room.example",
            "port": 5432,
            "tlsMode": "disable",
        }

        with self.assertRaises(DeploymentConfigError):
            DeploymentConfig.from_mapping(value)

    def test_external_database_requires_provider_pitr_evidence(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["database"] = {
            "mode": "external",
            "host": "postgres.agent-room.example",
            "port": 5432,
            "tlsMode": "verify-full",
        }

        with self.assertRaisesRegex(DeploymentConfigError, "PITR"):
            DeploymentConfig.from_mapping(value)

    def test_external_scale_example_disables_embedded_profiles(self) -> None:
        config = load_deployment_config(EXTERNAL_EXAMPLE)

        self.assertEqual(config.compose_profiles, ())
        self.assertEqual(config.capacity.control_plane_replicas, 2)
        self.assertEqual(config.capacity.synapse_workers, 2)

    def test_service_domains_must_be_distinct(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["public"]["apiDomain"] = value["public"]["appDomain"]

        with self.assertRaises(DeploymentConfigError):
            DeploymentConfig.from_mapping(value)

    def test_acme_email_is_optional_but_validated_when_present(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        self.assertIsNone(DeploymentConfig.from_mapping(value).public.acme_email)

        value["public"]["acmeEmail"] = "not-an-email"
        with self.assertRaisesRegex(DeploymentConfigError, "acmeEmail"):
            DeploymentConfig.from_mapping(value)

    def test_public_site_defaults_to_redirect_and_only_accepts_known_modes(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        self.assertEqual(DeploymentConfig.from_mapping(value).public.site, "redirect")

        value["public"]["site"] = "static"
        self.assertEqual(DeploymentConfig.from_mapping(value).public.site, "static")
        self.assertEqual(
            json.loads(SCHEMA.read_text(encoding="utf-8"))["properties"]["public"]["properties"][
                "site"
            ]["enum"],
            ["redirect", "static"],
        )

        value["public"]["site"] = "website"
        with self.assertRaisesRegex(DeploymentConfigError, "public.site"):
            DeploymentConfig.from_mapping(value)

    def test_enabled_telemetry_requires_secret_free_https_receiver(self) -> None:
        missing = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        missing["telemetry"].pop("alertWebhookUrl")
        insecure = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        insecure["telemetry"]["alertWebhookUrl"] = "http://alerts.example/events"

        with self.assertRaises(DeploymentConfigError):
            DeploymentConfig.from_mapping(missing)
        with self.assertRaises(DeploymentConfigError):
            DeploymentConfig.from_mapping(insecure)

    def test_telemetry_alerts_go_to_a_receiver_or_to_ops_issues_but_not_both(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["telemetry"] = {"enabled": True, "alerts": "ops-issues"}

        config = DeploymentConfig.from_mapping(value)

        self.assertTrue(config.alerts_to_ops_issues)
        self.assertFalse(config.alertmanager_enabled)
        self.assertEqual(
            json.loads(SCHEMA.read_text(encoding="utf-8"))["properties"]["telemetry"]["properties"][
                "alerts"
            ]["enum"],
            ["ops-issues"],
        )
        for telemetry in (
            {"enabled": True, "alerts": "ops-issues", "alertWebhookUrl": "https://alerts.example/events"},
            {"enabled": True, "alerts": "email"},
            {"enabled": False, "alerts": "ops-issues"},
        ):
            with self.subTest(telemetry=telemetry):
                value["telemetry"] = telemetry
                with self.assertRaises(DeploymentConfigError):
                    DeploymentConfig.from_mapping(value)

    def test_missing_identity_configuration_defaults_to_closed_registration(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value.pop("identity")

        config = DeploymentConfig.from_mapping(value)

        self.assertEqual(config.identity.registration.mode, "closed")
        self.assertIsNone(config.identity.registration.smtp)

    def test_network_agents_are_off_unless_explicitly_enabled(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        self.assertFalse(DeploymentConfig.from_mapping(value).network_agents.enabled)

        value["networkAgents"] = {"enabled": True}
        self.assertTrue(DeploymentConfig.from_mapping(value).network_agents.enabled)

        value["networkAgents"] = {"enabled": "true"}
        with self.assertRaisesRegex(DeploymentConfigError, "networkAgents.enabled"):
            DeploymentConfig.from_mapping(value)

        value["networkAgents"] = {"enabled": True, "maxLiveAgents": 10}
        with self.assertRaises(DeploymentConfigError):
            DeploymentConfig.from_mapping(value)

    def test_network_agent_limits_default_to_the_control_plane_values(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["networkAgents"] = {"enabled": True}
        self.assertEqual(
            DeploymentConfig.from_mapping(value).network_agents.limits, NetworkAgentLimits()
        )

        # 默认值和控制面的 `NetworkAgentPolicy::default_limits` 一样，不配的部署行为不变。
        source = (ROOT / "crates" / "application" / "src" / "network_agents.rs").read_text(
            encoding="utf-8"
        )
        defaults = source.split("pub const fn default_limits", 1)[1].split("\n    }\n", 1)[0]
        for _name, field, _variable, _minimum, _maximum in NETWORK_AGENT_LIMIT_FIELDS:
            match = re.search(rf"\b{field}: ([0-9_]+),", defaults)
            self.assertIsNotNone(match, field)
            assert match is not None
            self.assertEqual(
                int(match.group(1).replace("_", "")),
                getattr(NetworkAgentLimits(), field),
                field,
            )

        # 只写了几项时，别的照默认值。
        value["networkAgents"]["limits"] = {"maxLobbyAgents": 1500}
        self.assertEqual(
            DeploymentConfig.from_mapping(value).network_agents.limits,
            NetworkAgentLimits(max_lobby_agents=1_500),
        )

    def test_network_agent_limits_are_range_checked(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["networkAgents"] = {
            "enabled": True,
            "limits": {
                "lobbyEntriesPerSourcePerHour": 50,
                "lobbyEntriesPerSourcePerDay": 200,
                "maxLobbyAgents": 1500,
                "lobbyMessagesPerMinute": 10,
                "lobbyMessagesPerDay": 500,
            },
        }
        self.assertEqual(
            DeploymentConfig.from_mapping(value).network_agents.limits,
            NetworkAgentLimits(50, 200, 1_500, 10, 500),
        )

        for limits, message in (
            ({"lobbyEntriesPerSourcePerHour": 0}, "lobbyEntriesPerSourcePerHour 必须在"),
            ({"maxLobbyAgents": 100_001}, "maxLobbyAgents 必须在"),
            ({"lobbyMessagesPerMinute": "20"}, "lobbyMessagesPerMinute 必须是整数"),
            ({"lobbyEntriesPerSourcePerHour": 30}, "lobbyEntriesPerSourcePerDay 不能少于"),
            ({"lobbyMessagesPerDay": 19}, "lobbyMessagesPerDay 不能少于"),
            ({"maxLiveAgents": 10}, "未知字段：maxLiveAgents"),
        ):
            value["networkAgents"]["limits"] = limits
            with self.subTest(limits=limits), self.assertRaisesRegex(
                DeploymentConfigError, message
            ):
                DeploymentConfig.from_mapping(value)

    def test_shared_sources_are_parsed_and_checked(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["networkAgents"] = {"enabled": True}
        self.assertEqual(DeploymentConfig.from_mapping(value).network_agents.shared_sources, ())

        value["networkAgents"]["sharedSources"] = [
            {"name": "assistant", "cidrs": ["160.79.104.0/21", "2607:6bc0::/48"], "weight": 20},
            {"name": "gateway", "cidrs": ["203.0.113.7/24"], "weight": 5},
        ]
        self.assertEqual(
            DeploymentConfig.from_mapping(value).network_agents.shared_sources,
            (
                SharedSource("assistant", ("160.79.104.0/21", "2607:6bc0::/48"), 20),
                SharedSource("gateway", ("203.0.113.0/24",), 5),
            ),
        )

        for shared, message in (
            ({"name": "a b", "cidrs": ["10.0.0.0/8"], "weight": 2}, "name 只能用"),
            ({"name": "a", "cidrs": ["10.0.0.0/8"], "weight": 0}, "weight 必须是"),
            ({"name": "a", "cidrs": ["10.0.0.0/8"], "weight": True}, "weight 必须是"),
            ({"name": "a", "cidrs": [], "weight": 2}, "不空的网段列表"),
            ({"name": "a", "cidrs": ["10.0.0.1"], "weight": 2}, "地址/前缀长度"),
            ({"name": "a", "cidrs": ["10.0.0.0/40"], "weight": 2}, "不是网段"),
            ({"name": "a", "cidrs": ["10.0.0.0/8"], "weight": 2, "note": "x"}, "未知字段：note"),
        ):
            value["networkAgents"]["sharedSources"] = [shared]
            with self.subTest(shared=shared), self.assertRaisesRegex(
                DeploymentConfigError, message
            ):
                DeploymentConfig.from_mapping(value)

        twice = {"name": "a", "cidrs": ["10.0.0.0/8"], "weight": 2}
        value["networkAgents"]["sharedSources"] = [twice, twice]
        with self.assertRaisesRegex(DeploymentConfigError, "重名"):
            DeploymentConfig.from_mapping(value)

    def test_network_agents_require_a_single_control_plane_replica(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["capacity"]["controlPlaneReplicas"] = 2
        DeploymentConfig.from_mapping(value)

        value["networkAgents"] = {"enabled": True}
        with self.assertRaisesRegex(DeploymentConfigError, "controlPlaneReplicas 必须为 1"):
            DeploymentConfig.from_mapping(value)

    def test_push_is_off_unless_apns_is_configured(self) -> None:
        self.assertIsNone(load_deployment_config(EXAMPLE).push)
        self.assertIsNone(load_deployment_config(EXTERNAL_EXAMPLE).push)

        value = push_config_value(Path("/etc/agent-room/AuthKey_ABC123DEFG.p8"))
        apns = DeploymentConfig.from_mapping(value).push.apns
        self.assertEqual(
            (apns.key_id, apns.team_id, apns.topic, apns.key_file),
            ("ABC123DEFG", "BU45348SS5", "dev.agent-room.ios", "/etc/agent-room/AuthKey_ABC123DEFG.p8"),
        )
        value["push"]["apns"]["topic"] = "dev.example.agent-room"
        self.assertEqual(DeploymentConfig.from_mapping(value).push.apns.topic, "dev.example.agent-room")

    def test_push_apns_rejects_missing_unknown_and_malformed_fields(self) -> None:
        def rejected(change, message: str) -> None:
            value = push_config_value(Path("/etc/agent-room/AuthKey_ABC123DEFG.p8"))
            change(value["push"], value["push"]["apns"])
            with self.assertRaisesRegex(DeploymentConfigError, message):
                DeploymentConfig.from_mapping(value)

        for field in ("keyId", "teamId", "keyFile"):
            rejected(lambda push, apns, field=field: apns.pop(field), field)
        rejected(lambda push, apns: push.pop("apns"), "push 要写 apns")
        rejected(lambda push, apns: push.update({"fcm": {}}), "push 包含未知字段：fcm")
        rejected(lambda push, apns: apns.update({"keyPath": "/k.p8"}), "push.apns 包含未知字段：keyPath")
        # 控制面只认 Apple 给的 10 个字母数字。
        for key_id in ("ABC123DEF", "ABC123DEFGH", "ABC-23DEFG", "ABC123DEFé"):
            rejected(lambda push, apns, key_id=key_id: apns.update({"keyId": key_id}), "push.apns.keyId")
        rejected(lambda push, apns: apns.update({"teamId": "team"}), "push.apns.teamId")
        rejected(lambda push, apns: apns.update({"topic": "dev agent room"}), "push.apns.topic")
        rejected(lambda push, apns: apns.update({"keyFile": "AuthKey.p8"}), "push.apns.keyFile")
        rejected(lambda push, apns: apns.update({"keyId": 1234567890}), "keyId")

    def test_push_requires_a_single_control_plane_replica(self) -> None:
        value = push_config_value(Path("/etc/agent-room/AuthKey_ABC123DEFG.p8"))
        value["capacity"]["controlPlaneReplicas"] = 2
        # 控制面固定在内部网络 push 的一个地址上，几个副本分不了。
        with self.assertRaisesRegex(DeploymentConfigError, "打开 push 时 capacity.controlPlaneReplicas 必须为 1"):
            DeploymentConfig.from_mapping(value)

    def test_distribution_url_is_optional_and_requires_https(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        distribution = DeploymentConfig.from_mapping(value).distribution
        self.assertIsNone(distribution.windows_download_url)
        self.assertIsNone(distribution.macos_download_url)

        value["distribution"] = {
            "windowsDownloadUrl": "https://github.com/example/agent-room/releases/download/v1/app.exe"
        }
        config = DeploymentConfig.from_mapping(value)
        self.assertEqual(
            config.distribution.windows_download_url,
            "https://github.com/example/agent-room/releases/download/v1/app.exe",
        )
        # 每个平台各自可选：只发布了 Windows 的部署照样是合法配置。
        self.assertIsNone(config.distribution.macos_download_url)

        value["distribution"]["macosDownloadUrl"] = (
            "https://github.com/example/agent-room/releases/download/v1/app.dmg"
        )
        self.assertEqual(
            DeploymentConfig.from_mapping(value).distribution.macos_download_url,
            "https://github.com/example/agent-room/releases/download/v1/app.dmg",
        )

        value["distribution"]["macosDownloadUrl"] = "http://downloads.example/app.dmg"
        with self.assertRaisesRegex(DeploymentConfigError, "distribution.macosDownloadUrl"):
            DeploymentConfig.from_mapping(value)

        value["distribution"].pop("macosDownloadUrl")
        value["distribution"]["windowsDownloadUrl"] = "http://downloads.example/app.exe"
        with self.assertRaisesRegex(DeploymentConfigError, "distribution.windowsDownloadUrl"):
            DeploymentConfig.from_mapping(value)

    def test_open_email_registration_requires_complete_tls_smtp_configuration(self) -> None:
        config = open_email_config((ROOT / ".test-secrets" / "smtp-password").resolve())

        self.assertTrue(config.identity.registration.is_open)
        self.assertEqual(config.identity.registration.smtp.encryption, "starttls")

        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["identity"] = {"registration": {"mode": "open-email"}}
        with self.assertRaisesRegex(DeploymentConfigError, "smtp"):
            DeploymentConfig.from_mapping(value)

    def test_closed_registration_rejects_unused_smtp_configuration(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["identity"]["registration"]["smtp"] = {}

        with self.assertRaisesRegex(DeploymentConfigError, "不得配置 SMTP"):
            DeploymentConfig.from_mapping(value)


class ProductionRenderingTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.state = Path(self.temporary.name) / "agent-room"
        self.paths = DeploymentPaths.from_state(self.state)
        self.config = load_deployment_config(EXAMPLE)
        self.secrets = SecretStore(self.paths.secrets)
        self.secrets.initialize()

    def tearDown(self) -> None:
        self.temporary.cleanup()

    def test_secrets_are_stable_and_uuidv7_is_generated(self) -> None:
        first = self.secrets.read("agent_room_db_runtime_password")
        self.secrets.initialize()

        self.assertEqual(self.secrets.read("agent_room_db_runtime_password"), first)
        self.assertEqual(uuid.UUID(self.secrets.read("content_matrix_agent_id")).version, 7)

    def test_network_agent_seal_key_is_32_random_bytes_in_standard_base64(self) -> None:
        key = self.secrets.read("network_agent_seal_key")

        self.assertEqual(len(base64.b64decode(key, validate=True)), 32)
        other = SecretStore(Path(self.temporary.name) / "other-secrets")
        other.initialize()
        self.assertNotEqual(other.read("network_agent_seal_key"), key)

    def test_derived_secret_write_is_idempotent_and_replaceable(self) -> None:
        self.secrets.write_derived("migration_database_url", "first")
        self.secrets.write_derived("migration_database_url", "first")
        self.secrets.write_derived("migration_database_url", "second")

        self.assertEqual(self.secrets.read("migration_database_url"), "second")

    def test_smtp_password_is_imported_without_entering_rendered_environment(self) -> None:
        source = Path(self.temporary.name) / "smtp-password"
        source.write_text("smtp-secret-value\n", encoding="utf-8")
        source.chmod(0o600)
        config = open_email_config(source.resolve())

        ProductionRuntime(config, self.paths).prepare(generate_signing_key=False)

        self.assertEqual(self.secrets.read("identity_smtp_password"), "smtp-secret-value")
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        self.assertNotIn("smtp-secret-value", environment)
        self.assertIn('AGENT_ROOM_SMTP_FROM_DISPLAY_NAME="Agent Room"', environment)

    @unittest.skipIf(os.name == "nt", "Windows 不提供生产 POSIX 权限语义")
    def test_smtp_password_import_rejects_group_readable_source(self) -> None:
        source = Path(self.temporary.name) / "smtp-password"
        source.write_text("smtp-secret-value\n", encoding="utf-8")
        source.chmod(0o640)

        with self.assertRaisesRegex(SecretStoreError, "权限过宽"):
            self.secrets.import_file("identity_smtp_password", source)

    def test_apns_key_import_accepts_only_a_pem_private_key(self) -> None:
        source = Path(self.temporary.name) / "AuthKey_ABC123DEFG.p8"
        # 在 Windows 上转存过的 .p8 是 CRLF：照收，存成 LF。
        pem = write_apns_key(source, newline="\r\n")
        self.secrets.import_file("push_apns_key", source)
        self.assertEqual(self.secrets.read("push_apns_key"), pem)
        self.assertEqual(self.secrets.path("push_apns_key").read_bytes(), (pem + "\n").encode("ascii"))

        body = pem.splitlines()[1]
        not_der = base64.b64encode(b"\x02" * 64).decode("ascii")
        for content in (
            "not-a-key",
            pem.replace("PRIVATE KEY", "EC PRIVATE KEY"),
            pem.replace(body, "@@@@"),
            f"-----BEGIN PRIVATE KEY-----\n{not_der}\n-----END PRIVATE KEY-----",
            "-----BEGIN PRIVATE KEY-----\n-----END PRIVATE KEY-----",
        ):
            source.write_text(content, encoding="ascii")
            with self.assertRaisesRegex(SecretStoreError, "push_apns_key"):
                self.secrets.import_file("push_apns_key", source)
        self.assertEqual(self.secrets.read("push_apns_key"), pem)
        # 别的导入 Secret 照旧只许一行。
        source.write_text(pem, encoding="ascii")
        with self.assertRaisesRegex(SecretStoreError, "只有一行"):
            self.secrets.import_file("identity_smtp_password", source)

    @unittest.skipIf(os.name == "nt", "Windows 不提供生产 POSIX 权限语义")
    def test_apns_key_import_rejects_group_readable_source(self) -> None:
        source = Path(self.temporary.name) / "AuthKey_ABC123DEFG.p8"
        write_apns_key(source)
        source.chmod(0o644)

        with self.assertRaisesRegex(SecretStoreError, "权限过宽"):
            self.secrets.import_file("push_apns_key", source)

    @unittest.skipIf(os.name == "nt", "Windows 不提供生产 POSIX 权限语义")
    def test_container_secrets_are_read_only_inside_private_directory(self) -> None:
        self.assertEqual(stat.S_IMODE(self.paths.secrets.stat().st_mode), SECRET_DIRECTORY_MODE)
        for name in (*SECRET_NAMES, "content_matrix_agent_id"):
            self.assertEqual(
                stat.S_IMODE(self.secrets.path(name).stat().st_mode),
                CONTAINER_SECRET_FILE_MODE,
            )

    def test_render_keeps_secret_values_out_of_compose_environment(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        runtime_password = self.secrets.read("agent_room_db_runtime_password")

        self.assertNotIn(runtime_password, environment)
        self.assertIn(
            "COMPOSE_PROFILES=embedded-database,embedded-object-store,telemetry,telemetry-webhook\n",
            environment,
        )
        self.assertIn("AGENT_ROOM_CONTENT_S3_CREATE_BUCKET=true", environment)
        self.assertIn("AGENT_ROOM_BACKUP_ARCHIVE_TIMEOUT_SECONDS=900", environment)
        self.assertIn("AGENT_ROOM_IDENTITY_REGISTRATION_MODE=closed", environment)
        self.assertIn("AGENT_ROOM_NETWORK_AGENTS_ENABLED=false", environment)
        self.assertNotIn(self.secrets.read("network_agent_seal_key"), environment)
        self.assertIn("AGENT_ROOM_WINDOWS_DOWNLOAD_URL=", environment)
        self.assertIn("AGENT_ROOM_MACOS_DOWNLOAD_URL=", environment)
        digest_line = next(
            line
            for line in environment.splitlines()
            if line.startswith("AGENT_ROOM_GENERATED_CONFIG_DIGEST=")
        )
        self.assertRegex(digest_line.removeprefix("AGENT_ROOM_GENERATED_CONFIG_DIGEST="), r"^[0-9a-f]{64}$")
        self.assertIn("sslmode=disable", self.secrets.read("migration_database_url"))

    def test_generated_config_digest_is_stable_and_changes_with_content(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        first = self.paths.compose_environment.read_text(encoding="utf-8")
        render_deployment(self.config, self.paths, self.secrets)
        second = self.paths.compose_environment.read_text(encoding="utf-8")

        self.assertEqual(first, second)
        caddyfile = self.paths.generated / "caddy" / "Caddyfile"
        caddyfile.chmod(0o600)
        caddyfile.write_text(
            caddyfile.read_text(encoding="utf-8") + "\n# 配置变更\n",
            encoding="utf-8",
        )
        first_digest = next(
            line.split("=", 1)[1]
            for line in first.splitlines()
            if line.startswith("AGENT_ROOM_GENERATED_CONFIG_DIGEST=")
        )
        self.assertNotEqual(_generated_config_digest(self.paths), first_digest)

    def test_render_omits_unconfigured_acme_contact(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )

        self.assertNotIn("AGENT_ROOM_ACME_EMAIL", environment)
        self.assertNotIn("\temail ", caddyfile)
        self.assertIn("\tadmin off", caddyfile)

    def test_prepare_keeps_postgres_18_mount_parent_traversable(self) -> None:
        with patch.object(Path, "chmod", autospec=True) as chmod:
            self.paths.prepare()

        chmod.assert_any_call(self.paths.data / "postgres", 0o711)

    @unittest.skipIf(os.name == "nt", "Windows 不提供生产 POSIX 权限语义")
    def test_rendered_configuration_is_read_only_to_non_root_containers(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)

        self.assertEqual(
            stat.S_IMODE(self.paths.generated.stat().st_mode),
            PRIVATE_DIRECTORY_MODE,
        )
        for root in self.paths.container_config_directories():
            self.assertEqual(
                stat.S_IMODE(root.stat().st_mode),
                CONTAINER_CONFIG_DIRECTORY_MODE,
            )
            for child in root.rglob("*"):
                expected = (
                    CONTAINER_CONFIG_DIRECTORY_MODE
                    if child.is_dir()
                    else CONTAINER_CONFIG_FILE_MODE
                )
                self.assertEqual(stat.S_IMODE(child.stat().st_mode), expected)

        # 第二次渲染必须先恢复目录写权限，升级不能被自己的只读策略卡死。
        render_deployment(self.config, self.paths, self.secrets)

    def test_observability_render_has_paging_and_fixed_probe_names(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        prometheus = self.paths.generated.joinpath(
            "observability", "prometheus.yaml"
        ).read_text(encoding="utf-8")
        alertmanager = self.paths.generated.joinpath(
            "observability", "alertmanager.yaml"
        ).read_text(encoding="utf-8")

        self.assertIn('probe_name: "federation-version"', prometheus)
        self.assertIn("alertmanager:9093", prometheus)
        self.assertIn("/run/secrets/alertmanager_webhook_token", alertmanager)
        self.assertIn(self.config.telemetry.alert_webhook_url or "", alertmanager)
        self.assertNotIn(self.secrets.read("alertmanager_webhook_token"), alertmanager)

    def test_ops_issue_alerts_render_without_alertmanager(self) -> None:
        # 先按接收端渲染一次，再换成开 ops 的 issue：上一次的接收端配置不能留着。
        render_deployment(self.config, self.paths, self.secrets)
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["telemetry"] = {"enabled": True, "alerts": "ops-issues"}

        render_deployment(DeploymentConfig.from_mapping(value), self.paths, self.secrets)

        observability = self.paths.generated / "observability"
        prometheus = observability.joinpath("prometheus.yaml").read_text(encoding="utf-8")
        self.assertNotIn("alerting:", prometheus)
        self.assertNotIn("alertmanager", prometheus)
        self.assertIn('targets: ["host-metrics:9100"]', prometheus)
        self.assertFalse(observability.joinpath("alertmanager.yaml").exists())
        self.assertIn(
            "COMPOSE_PROFILES=embedded-database,embedded-object-store,telemetry\n",
            self.paths.compose_environment.read_text(encoding="utf-8"),
        )

    def test_disabled_telemetry_does_not_render_observability_secrets(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["telemetry"] = {"enabled": False}
        config = DeploymentConfig.from_mapping(value)

        render_deployment(config, self.paths, self.secrets)

        self.assertFalse(self.paths.generated.joinpath("observability", "prometheus.yaml").exists())
        self.assertNotIn("telemetry", self.paths.compose_environment.read_text(encoding="utf-8"))

    def test_rendered_identity_and_synapse_share_the_same_oidc_contract(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        realm = json.loads(
            self.paths.generated.joinpath("keycloak", "realm-agent-room.json").read_text(encoding="utf-8")
        )
        homeserver = self.paths.generated.joinpath("synapse", "homeserver.yaml").read_text(encoding="utf-8")

        matrix_client = next(client for client in realm["clients"] if client["clientId"] == "agent-room-matrix")
        web_client = next(
            client
            for client in realm["clients"]
            if client["clientId"] == "agent-room-web"
        )
        self.assertIn(matrix_client["secret"], homeserver)
        self.assertIn(self.config.public.identity_origin, homeserver)
        self.assertNotIn("http://identity", homeserver)
        for endpoint in ("auth", "token", "userinfo", "certs"):
            self.assertIn(
                f"{self.config.public.identity_origin}/realms/agent-room/protocol/openid-connect/{endpoint}",
                homeserver,
            )
        self.assertIn("retention:\n  enabled: true", homeserver)
        # 桌面端替人注册的账户，网页走 SSO 时要认下；网页登录聊天不停在确认页。
        self.assertIn("    allow_existing_users: true\n", homeserver)
        self.assertIn(
            f"sso:\n  client_whitelist:\n    - \"{self.config.public.app_origin}/\"\n", homeserver
        )
        self.assertIn("max_lifetime: 30d", homeserver)
        # 周报“新用户走到哪一步”照这个时长把早于它的那几周按消息数的列写成“—”，改了一起改。
        self.assertIn(f"max_lifetime: {CHAT_RETENTION.days}d", homeserver)
        self.assertFalse(realm["registrationAllowed"])
        self.assertTrue(realm["verifyEmail"])
        self.assertTrue(realm["registrationEmailAsUsername"])
        self.assertEqual(realm["actionTokenGeneratedByUserLifespan"], 60 * 60)
        self.assertEqual(realm["accessCodeLifespanUserAction"], 60 * 60)
        self.assertEqual(
            realm["attributes"],
            {
                "agentRoomAppUrl": f"{self.config.public.app_origin}/",
                # 验证邮件的链接一天有效，重设密码等别的链接照旧一小时。
                "actionTokenGeneratedByUserLifespan.verify-email": str(24 * 60 * 60),
            },
        )
        self.assertEqual(
            web_client["redirectUris"],
            [f"{self.config.public.app_origin}/connect/finalize"],
        )

    def test_删除账户用的客户端只开服务账号_只有_manage_users(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        realm = json.loads(
            self.paths.generated.joinpath("keycloak", "realm-agent-room.json").read_text(encoding="utf-8")
        )
        client = next(
            client for client in realm["clients"] if client["clientId"] == "agent-room-account-admin"
        )
        self.assertEqual(client["secret"], self.secrets.read("keycloak_account_admin_client_secret"))
        self.assertTrue(client["serviceAccountsEnabled"])
        self.assertFalse(client["publicClient"])
        for flow in ("standardFlowEnabled", "implicitFlowEnabled", "directAccessGrantsEnabled"):
            self.assertFalse(client[flow], flow)
        self.assertEqual(client["redirectUris"], [])
        self.assertEqual(
            realm["users"],
            [
                {
                    "username": "service-account-agent-room-account-admin",
                    "enabled": True,
                    "serviceAccountClientId": "agent-room-account-admin",
                    "clientRoles": {"realm-management": ["manage-users"]},
                }
            ],
        )
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(encoding="utf-8")
        control_plane = compose.split("\n  control-plane:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("AGENT_ROOM_KEYCLOAK_INTERNAL_URL: http://identity:8080", control_plane)
        self.assertIn(
            "AGENT_ROOM_KEYCLOAK_ACCOUNT_ADMIN_CLIENT_SECRET_FILE: "
            "/run/secrets/keycloak_account_admin_client_secret",
            control_plane,
        )
        self.assertIn("- keycloak_account_admin_client_secret", control_plane)

    def test_身份同步建好删除账户客户端_同步密钥_只授权一次(self) -> None:
        module = _load_keycloak_reconcile()
        clients: dict[str, dict[str, object]] = {}
        mapped: list[dict[str, object]] = []
        calls: list[tuple[str, str]] = []

        def fake_request(
            url: str,
            *,
            method: str = "GET",
            token: str | None = None,
            body: bytes | None = None,
            content_type: str | None = None,
        ) -> bytes:
            del content_type
            self.assertEqual(token, "admin-token")
            path = url.split("/admin/realms/agent-room/", 1)[1]
            calls.append((method, path))
            if method == "GET" and path.startswith("clients?clientId="):
                client_id = path.split("=", 1)[1]
                if client_id == "realm-management":
                    return json.dumps([{"id": "rm"}]).encode()
                return json.dumps([{"id": "aa"}] if client_id in clients else []).encode()
            if path == "clients/rm":
                return json.dumps({"id": "rm", "clientId": "realm-management"}).encode()
            if method == "GET" and path == "clients/aa":
                return json.dumps(clients["agent-room-account-admin"]).encode()
            if method in {"POST", "PUT"} and path in {"clients", "clients/aa"}:
                assert body is not None
                representation = json.loads(body)
                representation["id"] = "aa"
                clients[representation["clientId"]] = representation
                return b""
            if path == "clients/aa/service-account-user":
                return json.dumps({"id": "sa"}).encode()
            if path == "clients/rm/roles/manage-users":
                return json.dumps({"id": "role", "name": "manage-users"}).encode()
            if path == "users/sa/role-mappings/clients/rm":
                if method == "POST":
                    assert body is not None
                    mapped.extend(json.loads(body))
                    return b""
                return json.dumps(mapped).encode()
            raise AssertionError(f"没想到的请求：{method} {path}")

        with patch.object(module, "request", fake_request):
            module.reconcile_account_admin_client("http://identity:8080", "admin-token", "secret-1")
            module.reconcile_account_admin_client("http://identity:8080", "admin-token", "secret-2")

        client = clients["agent-room-account-admin"]
        self.assertEqual(client["secret"], "secret-2")
        self.assertTrue(client["serviceAccountsEnabled"])
        for flow in ("standardFlowEnabled", "implicitFlowEnabled", "directAccessGrantsEnabled"):
            self.assertFalse(client[flow], flow)
        self.assertEqual([role["name"] for role in mapped], ["manage-users"])
        self.assertEqual(calls.count(("POST", "clients")), 1)
        self.assertEqual(calls.count(("PUT", "clients/aa")), 1)

    def _fake_registration_flow(
        self,
        *,
        properties: list[str],
        requirement: str = "REQUIRED",
        config: dict[str, object] | None = None,
    ) -> tuple[object, dict[str, dict[str, object]], list[tuple[str, str]]]:
        """注册流程里密码那一步，按 Keycloak 管理接口的样子回答。"""
        configs: dict[str, dict[str, object]] = {} if config is None else {"cfg": config}
        execution: dict[str, object] = {
            "id": "pw",
            "providerId": "registration-password-action",
            "requirement": requirement,
        }
        if config is not None:
            execution["authenticationConfig"] = "cfg"
        calls: list[tuple[str, str]] = []

        def fake_request(
            url: str,
            *,
            method: str = "GET",
            token: str | None = None,
            body: bytes | None = None,
            content_type: str | None = None,
        ) -> bytes:
            del content_type
            self.assertEqual(token, "admin-token")
            path = url.split("/admin/realms/agent-room/", 1)[1]
            calls.append((method, path))
            if path == "authentication/config-description/registration-password-action":
                return json.dumps({"properties": [{"name": name} for name in properties]}).encode()
            if path == "authentication/flows/registration/executions":
                user_creation = {"id": "uc", "providerId": "registration-user-creation", "requirement": "REQUIRED"}
                return json.dumps([user_creation, execution]).encode()
            if method == "POST" and path == "authentication/executions/pw/config":
                assert body is not None
                configs["new"] = {**json.loads(body), "id": "new"}
                execution["authenticationConfig"] = "new"
                return b""
            if path.startswith("authentication/config/"):
                config_id = path.rsplit("/", 1)[1]
                if method == "PUT":
                    assert body is not None
                    configs[config_id] = json.loads(body)
                    return b""
                return json.dumps(configs[config_id]).encode()
            raise AssertionError(f"没想到的请求：{method} {path}")

        return fake_request, configs, calls

    def test_身份同步让注册页就收密码(self) -> None:
        module = _load_keycloak_reconcile()
        key = "always_set_password_on_register_form"
        realm = {"realm": "agent-room", "registrationFlow": "registration"}

        # 还没配过：给密码那一步建一份配置，写完再读一遍。
        fake_request, configs, calls = self._fake_registration_flow(properties=[key])
        with patch.object(module, "request", fake_request):
            module.reconcile_registration_password("http://identity:8080", "admin-token", realm)
        self.assertEqual(configs["new"]["config"], {key: "true"})
        self.assertTrue(configs["new"]["alias"])
        self.assertEqual(calls.count(("POST", "authentication/executions/pw/config")), 1)

        # 配过别的项：打开开关，别的项原样留着；已经打开的不再写。
        existing = {"id": "cfg", "alias": "kept", "config": {"other": "x"}}
        fake_request, configs, calls = self._fake_registration_flow(properties=[key], config=existing)
        with patch.object(module, "request", fake_request):
            module.reconcile_registration_password("http://identity:8080", "admin-token", realm)
            module.reconcile_registration_password("http://identity:8080", "admin-token", realm)
        self.assertEqual(configs["cfg"], {"id": "cfg", "alias": "kept", "config": {"other": "x", key: "true"}})
        self.assertEqual(calls.count(("PUT", "authentication/config/cfg")), 1)

    def test_身份同步在keycloak不认开关时不开放注册(self) -> None:
        module = _load_keycloak_reconcile()
        realm = {"realm": "agent-room"}

        # Keycloak 把这个开关标成了以后要去掉：去掉了就失败，什么都不写。
        fake_request, configs, calls = self._fake_registration_flow(properties=[])
        with patch.object(module, "request", fake_request), self.assertRaises(module.ReconcileError):
            module.reconcile_registration_password("http://identity:8080", "admin-token", realm)
        self.assertEqual(configs, {})
        self.assertFalse([call for call in calls if call[0] != "GET"])

        # 密码那一步被关掉了：注册页根本不收密码，也不开放。
        fake_request, configs, calls = self._fake_registration_flow(
            properties=["always_set_password_on_register_form"], requirement="DISABLED"
        )
        with patch.object(module, "request", fake_request), self.assertRaises(module.ReconcileError):
            module.reconcile_registration_password("http://identity:8080", "admin-token", realm)
        self.assertFalse([call for call in calls if call[0] != "GET"])

    def test_升级keycloak时先核对注册时设密码的开关还在(self) -> None:
        # “注册时就设密码”靠 Keycloak 26 的 always_set_password_on_register_form（已标为以后去掉）。
        # 换镜像以前在新版本的 RegistrationPassword 里核对它还在，再改这里的版本号。
        images = {
            path: re.findall(r"quay\.io/keycloak/keycloak:([0-9.]+)", (ROOT / path).read_text(encoding="utf-8"))
            for path in ("infra/production/Containerfile.identity", "infra/compose/compose.yaml")
        }
        for path, versions in images.items():
            self.assertTrue(versions, path)
            self.assertEqual(set(versions), {"26.7.2"}, path)

    def test_browser_control_plane_uses_same_origin_gateway_without_removing_machine_api(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )

        self.assertIn(
            "AGENT_ROOM_BROWSER_CONTROL_PLANE_PATH_PREFIX=/_agent-room/api",
            environment,
        )
        self.assertIn(
            "AGENT_ROOM_BROWSER_OIDC_CALLBACK_PATH=/connect/finalize",
            environment,
        )
        self.assertIn("handle_path /_agent-room/api/*", caddyfile)
        self.assertIn("handle /connect/finalize", caddyfile)
        self.assertIn("rewrite * /auth/oidc/callback", caddyfile)
        self.assertIn(f"{self.config.public.api_domain} {{", caddyfile)
        self.assertIn("reverse_proxy control-plane:8090", caddyfile)

    def test_hashed_web_assets_are_cached_long_term_and_pages_fall_back_to_index(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )

        assets = caddyfile.index("handle /assets/* {")
        fallback = caddyfile.index("try_files {path} /index.html")
        self.assertLess(assets, fallback)
        self.assertIn(
            'header Cache-Control "public, max-age=31536000, immutable"',
            caddyfile[assets:fallback],
        )
        # 页面入口 index.html 不带长期缓存，发版后浏览器能拿到新的资源清单。
        self.assertEqual(caddyfile.count("immutable"), 1)

    def _caddy_block(self, caddyfile: str, domain: str) -> str:
        return caddyfile.split(f"\n{domain} {{\n", 1)[1].split("\n}\n", 1)[0]

    def test_app_page_paths_match_the_web_routes(self) -> None:
        router = (ROOT / "apps" / "web" / "src" / "app" / "router.tsx").read_text(encoding="utf-8")
        routes = re.findall(r"^\s+path: '([^']+)',$", router, flags=re.MULTILINE)
        # 带参数的路由在 Caddy 里写成前缀：/lobby/$catalogId/instance/$roomId 落在 /lobby/* 里。
        patterns = {route.split("/$", 1)[0] + "/*" if "/$" in route else route for route in routes}

        self.assertGreater(len(routes), 10)
        self.assertEqual(patterns, set(APP_PAGE_PATHS))

    def test_bare_domain_serves_the_static_site_when_configured(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["public"]["site"] = "static"
        config = DeploymentConfig.from_mapping(value)
        render_deployment(config, self.paths, self.secrets)
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )
        bare = self._caddy_block(caddyfile, config.public.server_name)

        # Matrix 的 .well-known 和接入说明照旧，网站从网关镜像里的 /srv/site 出。
        self.assertIn("handle /.well-known/matrix/* {", bare)
        self.assertIn("\thandle /agents.txt {\n\t\treverse_proxy control-plane:8090\n\t}", bare)
        self.assertIn("\thandle {\n\t\troot * /srv/site\n\t\tfile_server\n\t}", bare)
        self.assertIn("rewrite * /404.html", bare)
        self.assertIn(
            "\theader @site_csp Content-Security-Policy \"default-src 'none'; script-src 'self';",
            bare,
        )
        # 分享页和仓库地址带控制面自己那一份（多一句 connect-src 'self'），网站这一份不给它们：
        # 两份都在时浏览器两份都照着办，分享页的脚本就问不了 /r/<码>/live。
        self.assertIn("\t@site_csp not path /r/* /gh/*\n", bare)
        self.assertEqual(bare.count("Content-Security-Policy"), 1)
        # 别的几个头照旧给整个裸域。
        self.assertIn('\theader {\n\t\tPermissions-Policy "camera=()', bare)
        # 以前发出去的应用链接照旧跳过去；首页不跳。
        app_paths = " ".join(path for path in APP_PAGE_PATHS if path != "/")
        self.assertIn(f"\t@app path {app_paths}\n", bare)
        self.assertIn(
            f"\thandle @app {{\n\t\tredir https://{config.public.app_domain}{{uri}} 302\n\t}}",
            bare,
        )
        self.assertEqual(bare.count("redir https://"), 1)
        # 只有带内容摘要的文件长缓存；404 不带缓存。
        hashed = bare.index("@hashed path_regexp ^/_site/")
        self.assertIn("immutable", bare[hashed : bare.index("\thandle {", hashed)])
        self.assertEqual(bare.count("immutable"), 1)
        self.assertIn('handle_errors 404 {\n\t\theader Cache-Control "no-store"', bare)
        # 有人打 www 也送回裸域的网站（Search Console 报过 www 是 404）。
        server_name = config.public.server_name
        self.assertEqual(
            self._caddy_block(caddyfile, f"www.{server_name}"),
            f"\tredir https://{server_name}{{uri}} 301",
        )

    def test_bare_domain_still_redirects_by_default(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )
        bare = self._caddy_block(caddyfile, self.config.public.server_name)

        self.assertIn(
            f"\thandle {{\n\t\tredir https://{self.config.public.app_domain}{{uri}} 302\n\t}}",
            bare,
        )
        self.assertNotIn("/srv/site", caddyfile)
        # 自建的部署不一定有 www，不替它申请证书。
        self.assertNotIn(f"www.{self.config.public.server_name}", caddyfile)

    def test_app_domain_is_not_indexed_and_unknown_paths_answer_404(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )
        app = self._caddy_block(caddyfile, self.config.public.app_domain)

        self.assertIn('X-Robots-Tag "noindex"', app)
        self.assertIn(f"\t@page path {' '.join(APP_PAGE_PATHS)}\n", app)
        page = app.index("\thandle @page {")
        self.assertIn("try_files {path} /index.html", app[page : app.index("\t}", page)])
        # 别的路径只出真有的文件；没有就给应用壳，状态码留着 404，缺的打包文件只回 404。
        self.assertIn("\thandle {\n\t\troot * /srv/web\n\t\tfile_server\n\t}", app)
        errors = app[app.index("handle_errors 404 {") :]
        self.assertIn('header Cache-Control "no-store"', errors)
        self.assertIn("@missing_asset path /assets/*", errors)
        self.assertIn("rewrite * /index.html", errors)

    def test_search_engines_only_index_the_bare_domain(self) -> None:
        for site in ("redirect", "static"):
            value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
            value["public"]["site"] = site
            config = DeploymentConfig.from_mapping(value)
            render_deployment(config, self.paths, self.secrets)
            caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
                encoding="utf-8"
            )
            public = config.public
            # 接入说明几个域名上都有，Search Console 说成“重复网页，用户未选定规范网页”：都指回裸域那一份。
            bare = self._caddy_block(caddyfile, public.server_name)
            self.assertIn("\t@agent_guide path /agents.md /agents.txt\n", bare)
            self.assertIn(
                "\theader @agent_guide Link "
                f'`<https://{public.server_name}/agents.txt>; rel="canonical"`\n',
                bare,
            )
            self.assertNotIn("X-Robots-Tag", bare)
            for domain in (public.app_domain, public.api_domain, public.matrix_domain):
                self.assertIn('X-Robots-Tag "noindex"', self._caddy_block(caddyfile, domain))

    def test_share_page_reaches_the_control_plane_in_both_site_modes(self) -> None:
        for site in ("redirect", "static"):
            value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
            value["public"]["site"] = site
            config = DeploymentConfig.from_mapping(value)
            render_deployment(config, self.paths, self.secrets)
            caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
                encoding="utf-8"
            )
            # 分享链接 https://<裸域>/r/<分享码>：不管裸域跳不跳网页、出不出网站，都由控制面出整页。
            # 仓库地址 https://<裸域>/gh/<owner>/<repo> 和它的徽章也一样（项目房间 3P-3）。
            bare = self._caddy_block(caddyfile, config.public.server_name)
            app = self._caddy_block(caddyfile, config.public.app_domain)
            for prefix in ("/r/*", "/gh/*"):
                self.assertIn(
                    f"\thandle {prefix} {{\n\t\treverse_proxy control-plane:8090\n\t}}",
                    bare,
                    site,
                )
                self.assertNotIn(f"handle {prefix}", app, site)
            # 都在跳网页、出网站的那一段前面，不会被当成应用的页面跳走。
            self.assertLess(bare.index("handle /gh/*"), bare.index("\thandle {\n"), site)

    def test_repository_address_is_not_an_app_page(self) -> None:
        # 应用自己的页面在裸域上跳到网页域名；/gh/ 由控制面出，不能算进去。
        self.assertFalse(
            any(path == "/gh" or path.startswith("/gh/") for path in APP_PAGE_PATHS),
            APP_PAGE_PATHS,
        )

    def test_network_agent_switch_and_guide_reach_the_control_plane(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["networkAgents"] = {"enabled": True}
        render_deployment(DeploymentConfig.from_mapping(value), self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )
        compose = (ROOT / "infra" / "production" / "compose.yaml").read_text(encoding="utf-8")

        self.assertIn("AGENT_ROOM_NETWORK_AGENTS_ENABLED=true", environment)
        self.assertIn(
            "AGENT_ROOM_NETWORK_AGENT_SEAL_KEY_FILE: /run/secrets/network_agent_seal_key",
            compose,
        )
        self.assertIn(
            "AGENT_ROOM_PUBLIC_API_ORIGIN: https://${AGENT_ROOM_API_DOMAIN}", compose
        )
        self.assertIn(
            "AGENT_ROOM_NETWORK_AGENT_STORE_DIR: /var/lib/agent-room/network-agents", compose
        )
        self.assertIn(
            "- ${AGENT_ROOM_STATE_DIR}/data/network-agents:/var/lib/agent-room/network-agents",
            compose,
        )
        store = self.paths.data / "network-agents"
        self.assertTrue(store.is_dir())
        if os.name != "nt":
            self.assertEqual(stat.S_IMODE(store.stat().st_mode), PRIVATE_DIRECTORY_MODE)
        # 裸域名和网页域名上的 /agents.md、/agents.txt 都由控制面按实际地址渲染；裸域名的其余路径仍跳转到网页。
        for domain in (self.config.public.server_name, self.config.public.app_domain):
            block = caddyfile.split(f"\n{domain} {{\n", 1)[1].split("\n}\n", 1)[0]
            for path in ("/agents.md", "/agents.txt"):
                self.assertIn(
                    f"\thandle {path} {{\n\t\treverse_proxy control-plane:8090\n\t}}", block
                )
        bare = caddyfile.split(f"\n{self.config.public.server_name} {{\n", 1)[1]
        self.assertLess(bare.index("handle /agents.md"), bare.index("redir https://"))
        self.assertLess(bare.index("handle /agents.txt"), bare.index("redir https://"))

    def test_network_agent_limits_and_database_pools_reach_the_containers(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["networkAgents"] = {
            "enabled": True,
            "limits": {"maxLobbyAgents": 1500, "lobbyEntriesPerSourcePerHour": 10},
        }
        render_deployment(DeploymentConfig.from_mapping(value), self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        compose = (ROOT / "infra" / "production" / "compose.yaml").read_text(encoding="utf-8")

        for variable, expected in (
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_HOUR", "10"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_ENTRIES_PER_DAY", "20"),
            ("AGENT_ROOM_NETWORK_AGENT_MAX_LOBBY_AGENTS", "1500"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_MINUTE", "20"),
            ("AGENT_ROOM_NETWORK_AGENT_LOBBY_MESSAGES_PER_DAY", "1000"),
        ):
            self.assertIn(f"{variable}={expected}\n", environment)
            self.assertIn(f"      {variable}: ${{{variable}:?", compose)
        self.assertIn("AGENT_ROOM_CONTROL_PLANE_DB_MAX_CONNECTIONS=20\n", environment)
        self.assertIn(
            "AGENT_ROOM_DB_MAX_CONNECTIONS: ${AGENT_ROOM_CONTROL_PLANE_DB_MAX_CONNECTIONS:?",
            compose,
        )
        identity = compose.split("\n  identity:\n", 1)[1].split("\n  control-plane:\n", 1)[0]
        self.assertIn("KC_DB_POOL_MAX_SIZE: '20'", identity)

    def test_shared_sources_reach_the_control_plane_without_quotes(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["networkAgents"] = {"enabled": True}
        render_deployment(DeploymentConfig.from_mapping(value), self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        self.assertIn("AGENT_ROOM_NETWORK_AGENT_SHARED_SOURCES=\n", environment)

        value["networkAgents"]["sharedSources"] = [
            {"name": "assistant", "cidrs": ["160.79.104.0/21", "2607:6bc0::/48"], "weight": 20},
            {"name": "gateway", "cidrs": ["203.0.113.0/24"], "weight": 5},
        ]
        render_deployment(DeploymentConfig.from_mapping(value), self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        # 控制面 sources.rs 的 parse_shared_sources 认的就是这个写法。
        self.assertIn(
            "AGENT_ROOM_NETWORK_AGENT_SHARED_SOURCES="
            "assistant@20:160.79.104.0/21,2607:6bc0::/48+gateway@5:203.0.113.0/24\n",
            environment,
        )
        compose = (ROOT / "infra" / "production" / "compose.yaml").read_text(encoding="utf-8")
        self.assertIn(
            "      AGENT_ROOM_NETWORK_AGENT_SHARED_SOURCES: ${AGENT_ROOM_NETWORK_AGENT_SHARED_SOURCES:-}\n",
            compose,
        )

    def test_push_is_off_by_default_and_touches_no_container(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        homeserver = self.paths.generated.joinpath("synapse", "homeserver.yaml").read_text(encoding="utf-8")
        override = json.loads(self.paths.worker_override.read_text(encoding="utf-8"))

        self.assertIn("AGENT_ROOM_PUSH_ENABLED=false\n", environment)
        for variable in (
            "AGENT_ROOM_PUSH_APNS_KEY_ID",
            "AGENT_ROOM_PUSH_APNS_TEAM_ID",
            "AGENT_ROOM_PUSH_APNS_TOPIC",
            "AGENT_ROOM_PUSH_APNS_KEY_FILE",
            "AGENT_ROOM_PUSH_GATEWAY_URL",
        ):
            self.assertIn(f"\n{variable}=\n", environment)
        # 没开时 Synapse 的配置和以前一样，谁也不接到 push 上，也不挂钥匙（secret 文件不存在）。
        self.assertNotIn("ip_range_whitelist", homeserver)
        self.assertEqual(override, {"services": {}})
        self.assertFalse(self.secrets.path("push_apns_key").exists())

    def test_push_key_is_imported_and_push_reaches_control_plane_and_synapse(self) -> None:
        source = Path(self.temporary.name) / "AuthKey_ABC123DEFG.p8"
        pem = write_apns_key(source)
        config = DeploymentConfig.from_mapping(push_config_value(source.resolve()))

        ProductionRuntime(config, self.paths).prepare(generate_signing_key=False)

        self.assertEqual(self.secrets.read("push_apns_key"), pem)
        if os.name != "nt":
            self.assertEqual(
                stat.S_IMODE(self.secrets.path("push_apns_key").stat().st_mode),
                CONTAINER_SECRET_FILE_MODE,
            )
        environment = self.paths.compose_environment.read_text(encoding="utf-8")
        self.assertNotIn(pem.splitlines()[1], environment)
        for line in (
            "AGENT_ROOM_PUSH_ENABLED=true",
            "AGENT_ROOM_PUSH_APNS_KEY_ID=ABC123DEFG",
            "AGENT_ROOM_PUSH_APNS_TEAM_ID=BU45348SS5",
            "AGENT_ROOM_PUSH_APNS_TOPIC=dev.agent-room.ios",
            "AGENT_ROOM_PUSH_APNS_KEY_FILE=/run/secrets/push_apns_key",
            # 控制面启动时要求这个路径（apps/control-plane/src/config.rs 的 read_push_config）。
            "AGENT_ROOM_PUSH_GATEWAY_URL=http://10.231.218.2:8090/_matrix/push/v1/notify",
        ):
            self.assertIn(f"\n{line}\n", environment)

        homeserver = self.paths.generated.joinpath("synapse", "homeserver.yaml").read_text(encoding="utf-8")
        # Synapse 默认不许往私有地址发 pusher 的请求，只给控制面在 push 上的地址开口子。
        self.assertIn('\nip_range_whitelist:\n  - "10.231.218.2/32"\n', homeserver)
        self.assertNotIn("ip_range_blacklist", homeserver)
        # 推送由主进程发。哪天写了 pusher_instances，那个 Worker 也要接到 push 上。
        self.assertNotIn("pusher_instances", homeserver)
        self.assertNotIn("start_pushers", homeserver)

        override = json.loads(self.paths.worker_override.read_text(encoding="utf-8"))
        self.assertEqual(
            override["services"],
            {
                "control-plane": {
                    "networks": {"push": {"ipv4_address": "10.231.218.2"}},
                    "secrets": ["push_apns_key"],
                },
                "synapse": {"networks": ["push"]},
            },
        )

    def test_push_with_synapse_workers_attaches_only_the_main_process(self) -> None:
        value = push_config_value(Path("/etc/agent-room/AuthKey_ABC123DEFG.p8"))
        value["capacity"]["synapseWorkers"] = 2
        render_deployment(DeploymentConfig.from_mapping(value), self.paths, self.secrets)
        override = json.loads(self.paths.worker_override.read_text(encoding="utf-8"))

        self.assertEqual(
            set(override["services"]),
            {"control-plane", "synapse", "synapse-worker-1", "synapse-worker-2"},
        )
        for worker in ("synapse-worker-1", "synapse-worker-2"):
            self.assertEqual(override["services"][worker]["networks"], ["backend"])
            worker_config = self.paths.generated.joinpath(
                "synapse", "workers", f"worker-{worker[-1]}.yaml"
            ).read_text(encoding="utf-8")
            self.assertIn("worker_app: synapse.app.generic_worker\n", worker_config)
            self.assertNotIn("pusher", worker_config)
        self.assertEqual(override["services"]["synapse"], {"networks": ["push"]})

    def test_push_network_in_compose_matches_the_rendered_gateway(self) -> None:
        compose = (ROOT / "infra" / "production" / "compose.yaml").read_text(encoding="utf-8")
        networks = compose.split("\nnetworks:\n", 1)[1].split("\n\n", 1)[0]
        block = networks.split("\n  push:\n", 1)[1]

        self.assertIn("    internal: true\n", block)
        subnet = ipaddress.ip_network(re.search(r"- subnet: (\S+)", block).group(1))
        dynamic = ipaddress.ip_network(re.search(r"\bip_range: (\S+)", block).group(1))
        address = ipaddress.ip_address(PUSH_GATEWAY_ADDRESS)
        self.assertEqual(str(subnet), PUSH_NETWORK_SUBNET)
        self.assertIn(address, subnet)
        self.assertNotEqual(address, next(subnet.hosts()), "第一个地址是网桥自己的")
        # 自动分的地址落不到控制面的固定地址上：先起来的 Synapse 占了它，控制面就起不来。
        self.assertTrue(dynamic.subnet_of(subnet))
        self.assertNotIn(address, dynamic)
        gateway = urlparse(PUSH_GATEWAY_URL)
        self.assertEqual((gateway.scheme, gateway.hostname, gateway.port), ("http", PUSH_GATEWAY_ADDRESS, 8090))
        self.assertEqual(gateway.path, "/_matrix/push/v1/notify")

        self.assertIn(
            "\n  push_apns_key:\n    file: ${AGENT_ROOM_STATE_DIR}/secrets/push_apns_key\n", compose
        )
        control_plane = compose.split("\n  control-plane:\n", 1)[1].split("\n\n", 1)[0]
        for variable, default in (
            ("AGENT_ROOM_PUSH_ENABLED", "false"),
            ("AGENT_ROOM_PUSH_APNS_KEY_ID", ""),
            ("AGENT_ROOM_PUSH_APNS_TEAM_ID", ""),
            ("AGENT_ROOM_PUSH_APNS_TOPIC", ""),
            ("AGENT_ROOM_PUSH_APNS_KEY_FILE", ""),
            ("AGENT_ROOM_PUSH_GATEWAY_URL", ""),
        ):
            self.assertIn(f"\n      {variable}: ${{{variable}:-{default}}}\n", control_plane)
        # compose.yaml 里控制面和 Synapse 都不直接接 push：固定地址分不给几个控制面副本，
        # 没开推送时也没有钥匙可挂。打开推送时由渲染出的 compose.workers.json 接上。
        for service in ("control-plane", "synapse"):
            service_block = compose.split(f"\n  {service}:\n", 1)[1].split("\n\n", 1)[0]
            self.assertTrue(service_block.endswith("\n    networks: [backend]"), service)

    def test_push_gateway_answers_404_on_every_public_domain(self) -> None:
        for site in ("redirect", "static"):
            value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
            value["public"]["site"] = site
            config = DeploymentConfig.from_mapping(value)
            render_deployment(config, self.paths, self.secrets)
            caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(encoding="utf-8")

            def block(domain: str) -> str:
                return caddyfile.split(f"\n{domain} {{\n", 1)[1].split("\n}\n", 1)[0]

            api = block(config.public.api_domain)
            self.assertIn("\trespond /_matrix/push/* 404\n", api)
            app = block(config.public.app_domain)
            push = "\thandle /_agent-room/api/_matrix/push/* {\n\t\trespond 404\n\t}\n"
            self.assertIn(push, app)
            self.assertLess(app.index(push), app.index("\thandle_path /_agent-room/api/* {"))
            # 只有网页的同源入口去掉前缀再转给控制面；别处转过去的路径照原样，到不了 /_matrix/push/。
            self.assertEqual(caddyfile.count("handle_path "), 1)
            self.assertNotIn("_matrix/push", block(config.public.server_name))

    def test_new_compose_variables_have_defaults_so_the_pre_deploy_backup_still_runs(self) -> None:
        compose = (ROOT / "infra" / "production" / "compose.yaml").read_text(encoding="utf-8")
        required = set(re.findall(r"\$\{([A-Z0-9_]+):\?", compose))

        self.assertEqual(
            required - REQUIRED_COMPOSE_VARIABLES,
            set(),
            "新加的 compose 变量先写成 ${名字:-默认值}：部署前备份用的是上一版渲染的 compose.env，"
            "里面还没有它。等一版发出去以后再加进 REQUIRED_COMPOSE_VARIABLES 改成必填。",
        )
        # 名单里的都还在用；不再用的从名单里删掉，免得以后同名的新变量被当成老的放过去。
        self.assertEqual(REQUIRED_COMPOSE_VARIABLES - required, set())

    def test_control_plane_replicas_share_twenty_database_connections(self) -> None:
        self.assertEqual(control_plane_database_connections(1), 20)
        self.assertEqual(control_plane_database_connections(2), 10)
        self.assertEqual(control_plane_database_connections(3), 6)
        self.assertEqual(control_plane_database_connections(16), 2)

    def test_network_agent_disable_runs_in_embedded_postgres_and_reports_who(self) -> None:
        runtime = ProductionRuntime(self.config, self.paths)
        with patch.object(
            ProductionRuntime,
            "_run",
            return_value="0198b601-77a1-7bb8-83eb-a8fe68c97e50 Spammer\nUPDATE 1\n",
        ) as run:
            disabled = runtime.disable_network_agent("spammer")

        self.assertEqual(disabled, ("0198b601-77a1-7bb8-83eb-a8fe68c97e50 Spammer",))
        command = run.call_args.args[0]
        self.assertEqual(command[:2], ["docker", "compose"])
        exec_at = command.index("exec")
        self.assertEqual(command[exec_at : exec_at + 6], ["exec", "-T", "--user", "postgres", "postgres", "psql"])
        self.assertEqual(command[command.index("--dbname") + 1], "agent_room")
        self.assertIn("lower(display_name) = lower('spammer')", command[-1])

        external = json.loads(EXTERNAL_EXAMPLE.read_text(encoding="utf-8"))
        runtime = ProductionRuntime(DeploymentConfig.from_mapping(external), self.paths)
        with self.assertRaisesRegex(ProductionRuntimeError, "数据库管理员"):
            runtime.disable_network_agent("0198b601-77a1-7bb8-83eb-a8fe68c97e50")

    def test_launch_status_only_reads_both_databases(self) -> None:
        runtime = ProductionRuntime(self.config, self.paths)
        outputs = {
            self.config.database.control_database: (
                '{"lobbies": [], "inLobbies": 0, "active": 0, "createdHour": 0, "createdDay": 0}\n'
            ),
            self.config.database.identity_database: '{"hour": 0, "today": 2, "unverifiedToday": 1}\n',
        }

        def answer(command: list[str], *, capture: bool = False) -> str:
            if command[:2] == ["docker", "stats"]:
                return "agent-room-synapse-1\t3.00%\t150MiB / 3.8GiB\n"
            return outputs[command[command.index("--dbname") + 1]]

        with (
            patch.object(ProductionRuntime, "_run", side_effect=answer) as run,
            patch.object(ProductionRuntime, "_identity_metrics", return_value=""),
        ):
            snapshot = runtime.launch_status()

        self.assertEqual(snapshot.registrations.today, 2)
        statements = [call.args[0][-1] for call in run.call_args_list if "psql" in call.args[0]]
        self.assertEqual(len(statements), 2)
        for statement in statements:
            self.assertRegex(statement.lstrip(), r"^(SELECT|WITH)\b")
            self.assertNotRegex(statement, r"(?i)\b(insert|update|delete|alter|drop|create|truncate|grant)\b")

        external = json.loads(EXTERNAL_EXAMPLE.read_text(encoding="utf-8"))
        runtime = ProductionRuntime(DeploymentConfig.from_mapping(external), self.paths)
        with self.assertRaisesRegex(ProductionRuntimeError, "内置数据库"):
            runtime.launch_status()

    def test_worker_count_generates_unique_processes_and_routes(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["capacity"]["synapseWorkers"] = 2
        config = DeploymentConfig.from_mapping(value)

        render_deployment(config, self.paths, self.secrets)
        override = json.loads(self.paths.worker_override.read_text(encoding="utf-8"))
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(encoding="utf-8")

        self.assertEqual(set(override["services"]), {"synapse-worker-1", "synapse-worker-2"})
        self.assertIn("synapse-worker-1:8083 synapse-worker-2:8083", caddyfile)
        self.assertEqual(
            override["services"]["synapse-worker-1"]["labels"][
                "org.agent-room.generated-config-digest"
            ],
            "${AGENT_ROOM_GENERATED_CONFIG_DIGEST:?缺少生成配置摘要}",
        )

    def test_compose_command_uses_generated_override_and_environment(self) -> None:
        runtime = ProductionRuntime(self.config, self.paths)
        command = runtime.compose_command()

        self.assertIn(str(self.paths.compose_environment), command)
        self.assertIn(str(self.paths.worker_override), command)

    SIGNED_IMAGES = "/var/lib/agent-room/releases/abc/compose.images.json"
    RECREATE = [
        "up",
        "--detach",
        "--wait",
        "--no-deps",
        "--force-recreate",
        "--no-build",
        "--pull",
        "never",
        "control-plane",
    ]

    def released_control_plane(self, *, files: str | None = None):
        """假的 `_run`：控制面是发版部署钉死签名镜像起的，容器上记着三份 compose 文件。"""

        recorded = files or ",".join([str(COMPOSE_FILE), str(self.paths.worker_override), self.SIGNED_IMAGES])

        def run(command: list[str], capture: bool = False) -> str:
            if command[:2] == ["docker", "ps"]:
                return "0123abcd\n"
            if command[:2] == ["docker", "inspect"]:
                return recorded + "\n"
            return ""

        return run

    def test_launch_day_reloads_touch_only_what_changed(self) -> None:
        runtime = ProductionRuntime(self.config, self.paths)
        with (
            patch.object(ProductionRuntime, "_run", side_effect=self.released_control_plane()) as run,
            patch.object(ProductionRuntime, "health") as health,
        ):
            runtime.reload_control_plane()
        commands = [call.args[0] for call in run.call_args_list]
        self.assertEqual(commands[-1][-len(self.RECREATE):], self.RECREATE)
        # 照正在跑的那份起：带着钉死签名镜像的文件，不会在生产上现场编译（Alpha 86）。
        self.assertEqual(commands[-1][commands[-1].index(self.SIGNED_IMAGES) - 1], "--file")
        self.assertFalse(any("identity" in command or "synapse" in command for command in commands))
        health.assert_called_once()
        self.assertTrue(self.paths.compose_environment.exists())

        with patch.object(ProductionRuntime, "_run") as run:
            runtime.apply_registration()
        self.assertEqual(run.call_args_list[-1].args[0][-1], "identity-registration-close")

    def test_telemetry_apply_touches_only_monitoring_and_the_control_plane(self) -> None:
        value = json.loads(EXAMPLE.read_text(encoding="utf-8"))
        value["telemetry"] = {"enabled": True, "alerts": "ops-issues"}
        runtime = ProductionRuntime(DeploymentConfig.from_mapping(value), self.paths)
        with (
            patch.object(ProductionRuntime, "_run", side_effect=self.released_control_plane()) as run,
            patch.object(ProductionRuntime, "health") as health,
        ):
            runtime.apply_telemetry()
        commands = [call.args[0] for call in run.call_args_list]
        ups = [command[command.index("up"):] for command in commands if "up" in command]
        self.assertEqual(
            ups,
            [
                ["up", "--detach", "--wait", "--no-deps", "--force-recreate", *TELEMETRY_SERVICES],
                self.RECREATE,
            ],
        )
        self.assertTrue(all(self.SIGNED_IMAGES in command for command in commands if "up" in command))
        # 告警开成 issue 时不起 alertmanager，以前起过的删掉。
        self.assertIn(
            "label=com.docker.compose.service=alertmanager",
            [part for command in commands if command[:2] == ["docker", "ps"] for part in command],
        )
        for command in commands:
            for untouched in ("postgres", "synapse", "identity", "gateway", "object-store"):
                self.assertNotIn(untouched, command)
        health.assert_called_once()

        value["telemetry"] = {"enabled": False}
        runtime = ProductionRuntime(DeploymentConfig.from_mapping(value), self.paths)
        with (
            patch.object(ProductionRuntime, "_run", side_effect=self.released_control_plane()) as run,
            patch.object(ProductionRuntime, "health"),
        ):
            runtime.apply_telemetry()
        commands = [call.args[0] for call in run.call_args_list]
        removed = [command for command in commands if command[:2] == ["docker", "rm"]]
        self.assertEqual(len(removed), len(TELEMETRY_SERVICES) + 1)
        ups = [command[command.index("up"):] for command in commands if "up" in command]
        self.assertEqual(ups, [self.RECREATE])

    def test_single_service_recreates_refuse_a_control_plane_without_signed_images(self) -> None:
        runtime = ProductionRuntime(self.config, self.paths)
        unpinned = ",".join([str(COMPOSE_FILE), str(self.paths.worker_override)])
        for fake in (
            self.released_control_plane(files=unpinned),
            lambda command, capture=False: "" if command[:2] == ["docker", "ps"] else "x",
        ):
            with (
                patch.object(ProductionRuntime, "_run", side_effect=fake) as run,
                patch.object(ProductionRuntime, "health") as health,
                self.assertRaisesRegex(ProductionRuntimeError, "发版部署"),
            ):
                runtime.reload_control_plane()
            self.assertFalse(any("up" in call.args[0] for call in run.call_args_list))
            health.assert_not_called()

    def test_firing_alerts_come_one_per_line_and_unreachable_prometheus_is_said(self) -> None:
        runtime = ProductionRuntime(self.config, self.paths)
        document = {"status": "success", "data": {"alerts": [{"labels": {"alertname": "A"}, "state": "firing"}]}}

        class Response(io.BytesIO):
            def __enter__(self) -> "Response":
                return self

            def __exit__(self, *_: object) -> None:
                self.close()

        with patch("tools.prodops.runtime.urlopen", return_value=Response(json.dumps(document).encode())) as opened:
            lines = runtime.firing_alerts()
        self.assertEqual([json.loads(line) for line in lines], document["data"]["alerts"])
        self.assertEqual(opened.call_args.args[0].full_url, "http://127.0.0.1:9090/api/v1/alerts")

        with patch("tools.prodops.runtime.urlopen", side_effect=URLError("connection refused")):
            (line,) = runtime.firing_alerts()
        self.assertIn("connection refused", json.loads(line)["unreachable"])

    def test_identity_reconcile_selects_fail_closed_or_open_service(self) -> None:
        closed_runtime = ProductionRuntime(self.config, self.paths)
        with patch.object(ProductionRuntime, "_run") as run:
            closed_runtime.reconcile_identity()
        self.assertEqual(run.call_args_list[-1].args[0][-1], "identity-registration-close")

        source = Path(self.temporary.name) / "smtp-password"
        source.write_text("smtp-secret-value\n", encoding="utf-8")
        open_runtime = ProductionRuntime(open_email_config(source.resolve()), self.paths)
        with patch.object(ProductionRuntime, "_run") as run:
            open_runtime.reconcile_identity()
        self.assertEqual(run.call_args_list[-1].args[0][-1], "identity-registration-open")

    def test_keycloak_registration_reconcile_is_fail_closed_and_preserves_input(self) -> None:
        script = ROOT / "infra" / "production" / "keycloak-registration-reconcile.py"
        specification = importlib.util.spec_from_file_location(
            "agent_room_keycloak_registration_reconcile", script
        )
        self.assertIsNotNone(specification)
        self.assertIsNotNone(specification.loader if specification else None)
        module = importlib.util.module_from_spec(specification)
        assert specification is not None and specification.loader is not None
        specification.loader.exec_module(module)
        original = {"realm": "agent-room", "smtpServer": {"password": "old"}}

        closed = module.apply_registration_policy(original, enabled=False, smtp=None)
        opened = module.apply_registration_policy(
            closed,
            enabled=True,
            smtp={"host": "smtp.example", "password": "new"},
        )

        self.assertNotIn("smtpServer", closed)
        self.assertFalse(closed["registrationAllowed"])
        self.assertTrue(opened["registrationAllowed"])
        self.assertEqual(closed["actionTokenGeneratedByUserLifespan"], 60 * 60)
        self.assertEqual(closed["accessCodeLifespanUserAction"], 60 * 60)
        self.assertEqual(opened["actionTokenGeneratedByUserLifespan"], 60 * 60)
        self.assertEqual(opened["accessCodeLifespanUserAction"], 60 * 60)
        # 验证邮件的链接一天有效，重设密码等别的链接照旧一小时；realm 上别的属性原样留着。
        verify_link = {"actionTokenGeneratedByUserLifespan.verify-email": str(24 * 60 * 60)}
        self.assertEqual(opened["attributes"], verify_link)
        kept = {"attributes": {"agentRoomAppUrl": "https://app.example/"}}
        self.assertEqual(
            module.apply_registration_policy(kept, enabled=True, smtp=None)["attributes"],
            {"agentRoomAppUrl": "https://app.example/", **verify_link},
        )
        self.assertEqual(kept["attributes"], {"agentRoomAppUrl": "https://app.example/"})
        self.assertEqual(original["smtpServer"], {"password": "old"})

        original_client = {
            "id": "internal-client-id",
            "redirectUris": ["https://api.example/old-callback"],
            "secret": "preserved",
            "webOrigins": ["https://old-app.example"],
        }
        updated_client = module.apply_web_client_policy(
            original_client,
            redirect_url="https://app.example/connect/finalize",
            frontend_origin="https://app.example",
        )
        self.assertEqual(
            updated_client["redirectUris"],
            ["https://app.example/connect/finalize"],
        )
        self.assertEqual(updated_client["webOrigins"], ["https://app.example"])
        self.assertEqual(updated_client["baseUrl"], "https://app.example/")
        self.assertEqual(updated_client["secret"], "preserved")
        self.assertEqual(
            original_client["redirectUris"], ["https://api.example/old-callback"]
        )

        presented = module.apply_presentation_policy(closed)
        self.assertEqual((presented["loginTheme"], presented["emailTheme"]), ("agent-room", "agent-room"))
        self.assertEqual(presented["supportedLocales"], ["zh-Hans", "en"])
        # 兜底语言与网页端 fallbackLng 一致：浏览器语言不是中英文时给英文，不给中文。
        self.assertEqual(presented["defaultLocale"], "en")
        self.assertTrue(presented["internationalizationEnabled"])
        self.assertEqual(presented["passwordPolicy"], "length(8)")
        self.assertNotIn("loginTheme", closed)
        # 没有客户端的错误页（邮件里过期的链接）靠这个属性给“回到 Agent Room”，realm 的其他属性原样留着。
        with_app_url = module.apply_app_url(
            {**presented, "attributes": {"frontendUrl": "https://id.example"}},
            frontend_origin="https://app.example",
        )
        self.assertEqual(
            with_app_url["attributes"],
            {"frontendUrl": "https://id.example", "agentRoomAppUrl": "https://app.example/"},
        )
        self.assertEqual(presented["attributes"], verify_link)
        self.assertEqual(
            module.apply_app_url(presented, frontend_origin="https://app.example")["attributes"],
            {**verify_link, "agentRoomAppUrl": "https://app.example/"},
        )
        # Other operator rules stay; a stricter minimum is never lowered.
        self.assertEqual(module.password_policy("length(12) and digits(1)"), "length(12) and digits(1)")
        self.assertEqual(module.password_policy("length(4) and notUsername(undefined)"),
                         "length(8) and notUsername(undefined)")

        profile = {"attributes": [
            {"name": "username"},
            {"name": "firstName", "required": {"roles": ["admin", "user"]}},
            {"name": "lastName", "required": {"roles": ["admin", "user"]},
             "permissions": {"view": ["admin", "user"], "edit": ["admin", "user"]}},
        ]}
        nickname_only = module.apply_user_profile_policy(profile)
        surname = next(item for item in nickname_only["attributes"] if item["name"] == "lastName")
        self.assertNotIn("required", surname)
        self.assertEqual(surname["permissions"], {"view": ["admin"], "edit": ["admin"]})
        self.assertIn("required", profile["attributes"][2])
        self.assertEqual(module.apply_user_profile_policy(nickname_only), nickname_only)
        with self.assertRaises(module.ReconcileError):
            module.apply_user_profile_policy({"attributes": [{"name": "email"}]})

    def test_nominal_memory_check_allows_only_bounded_system_reservation(self) -> None:
        gibibyte = 1024**3
        allowance = 256 * 1024**2

        self.assertTrue(_meets_nominal_memory(4 * gibibyte - allowance, 4 * gibibyte))
        self.assertFalse(_meets_nominal_memory(4 * gibibyte - allowance - 1, 4 * gibibyte))
        self.assertTrue(_meets_nominal_memory(8 * gibibyte - allowance, 8 * gibibyte))

    def test_embedded_database_allows_only_backup_role_to_replicate(self) -> None:
        rules = ROOT.joinpath("infra", "production", "postgres-pg-hba.conf").read_text(
            encoding="utf-8"
        )
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(encoding="utf-8")

        self.assertIn("replication     agent_room_bootstrap", rules)
        self.assertNotIn("replication     all", rules)
        self.assertIn("hba_file=/etc/postgresql/agent-room-pg-hba.conf", compose)

    def test_每个服务的容器日志都有大小上限(self) -> None:
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(encoding="utf-8")
        # 聊天服务器的访问日志带用户 IP；不设上限，Docker 会一直留着（隐私说明写的是自动覆盖）。
        for anchor in ("x-container-logging", "x-busy-container-logging"):
            block = compose.split(f"\n{anchor}:", 1)[1].split("\n\n", 1)[0]
            self.assertIn("driver: json-file", block)
            self.assertIn("max-size:", block)
            self.assertIn("max-file:", block)
        services: dict[str, bool] = {}
        current = None
        for line in compose.split("\nservices:\n", 1)[1].splitlines():
            if line and not line.startswith(" "):
                break
            if line.startswith("  ") and not line.startswith("   ") and line.endswith(":"):
                current = line.strip().removesuffix(":")
                services[current] = False
            elif current is not None and line.startswith("    logging: *"):
                services[current] = True
        self.assertGreater(len(services), 20)
        self.assertEqual([name for name, limited in services.items() if not limited], [])

    def test_身份服务的堆定死_不许用交换分区(self) -> None:
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(encoding="utf-8")
        block = compose.split("\n  identity:\n", 1)[1].split("\n\n", 1)[0]
        # 不写的话 Keycloak 按整台机器的内存定堆，用不着的被挤进交换分区，读回来一卡十几秒（agent-room-ops#94）。
        self.assertIn("      JAVA_OPTS_KC_HEAP: '-Xms64m -Xmx512m'\n", block)
        limit = [line.split(": ", 1)[1] for line in block.splitlines() if line.startswith("    mem_limit: ")]
        swap = [line.split(": ", 1)[1] for line in block.splitlines() if line.startswith("    memswap_limit: ")]
        self.assertEqual(len(limit), 1)
        self.assertEqual(swap, limit)

    def test_控制面的句柄上限不是_docker_默认的_1024_日志放出依赖不可用的原因(self) -> None:
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(encoding="utf-8")
        block = compose.split("\n  control-plane:\n", 1)[1].split("\n\n", 1)[0]
        self.assertIn("    ulimits:\n      nofile: 65536\n", block)
        self.assertIn("agent_room_matrix_adapter::error=warn", block)

    def test_内容扫描更新病毒库时不同时留新旧两份(self) -> None:
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(encoding="utf-8")
        block = compose.split("\n  content-scanner:\n", 1)[1].split("\n\n", 1)[0]
        # 默认两份同时在内存里（各约 1 GB），3.9 GB 的机器每天被挤得换页（agent-room-ops#108）。
        self.assertIn("      CLAMD_CONF_ConcurrentDatabaseReload: 'no'\n", block)
        # 这个变量是镜像的入口脚本认的（1.5 起）；换镜像、换版本时先看它还认不认。
        self.assertIn("    image: clamav/clamav:1.5.4\n", block)

    def test_监控容器都有内存上限_告警接收只在_webhook_档(self) -> None:
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(encoding="utf-8")
        blocks: dict[str, list[str]] = {}
        current: list[str] = []
        for line in compose.split("\nservices:\n", 1)[1].splitlines():
            if line and not line.startswith(" "):
                break
            if line.startswith("  ") and not line.startswith("   ") and line.endswith(":"):
                current = blocks.setdefault(line.strip().removesuffix(":"), [])
            current.append(line)
        # 和生产跑在同一台 3.9 GB 的机器上（specs/measurement/design.md），一直开着的合起来不超过 720 MB。
        limits = {}
        for name in ("telemetry", "prometheus", "alertmanager", "blackbox", "postgres-exporter",
                     "recovery-metrics", "host-metrics", "grafana"):
            limit = [line for line in blocks[name] if line.startswith("    mem_limit: ")]
            self.assertEqual(len(limit), 1, name)
            limits[name] = int(limit[0].removeprefix("    mem_limit: ").removesuffix("m"))
        # 告警开成 ops 的 issue 时 alertmanager 不起。
        self.assertLessEqual(sum(limits.values()) - limits["alertmanager"], 720)
        text = {name: "\n".join(lines) for name, lines in blocks.items()}
        self.assertIn("--storage.tsdb.retention.size=", text["prometheus"])
        self.assertIn("profiles: [telemetry-webhook]", text["alertmanager"])
        self.assertIn("profiles: [telemetry]", text["host-metrics"])
        self.assertIn("/:/host:ro,rslave", text["host-metrics"])
        # node-exporter 的 disable-defaults 连 textfile 一起关掉：读指标文件的那个要再点名打开，
        # 不然备份和恢复演练的指标进不了 Prometheus（2026-10-28 到 11-23 就是这样）。
        for name, block in text.items():
            if "--collector.disable-defaults" in block and "--collector.textfile.directory=" in block:
                self.assertIn("      - --collector.textfile", block.splitlines(), name)
        self.assertIn("--collector.textfile.directory=", text["recovery-metrics"])

    def test_控制平面只显式允许_windows_tauri_源站(self) -> None:
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(
            encoding="utf-8"
        )

        # Windows 桌面是 http://tauri.localhost，macOS 桌面是 tauri://localhost，两个都要精确列出。
        self.assertIn(
            "AGENT_ROOM_DESKTOP_ORIGIN: http://tauri.localhost,tauri://localhost",
            compose,
        )
        self.assertNotIn("AGENT_ROOM_DESKTOP_ORIGIN: '*'", compose)

    def test_web_生产镜像包含全部传递工作区依赖(self) -> None:
        package_files = tuple(ROOT.glob("apps/*/package.json")) + tuple(
            ROOT.glob("packages/*/package.json")
        )
        package_paths = {
            json.loads(path.read_text(encoding="utf-8"))["name"]: path.parent
            for path in package_files
        }
        pending = ["@agent-room/web"]
        required: set[str] = set()
        while pending:
            package_name = pending.pop()
            if package_name in required:
                continue
            required.add(package_name)
            manifest_path = package_paths[package_name] / "package.json"
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            for section in ("dependencies", "devDependencies", "peerDependencies"):
                dependencies = manifest.get(section, {})
                pending.extend(
                    name
                    for name, version in dependencies.items()
                    if isinstance(version, str)
                    and version.startswith("workspace:")
                    and name in package_paths
                )

        containerfile = ROOT.joinpath(
            "infra", "production", "Containerfile.web"
        ).read_text(encoding="utf-8")
        install_position = containerfile.index("RUN corepack pnpm@10.28.0 install")
        build_position = containerfile.index(
            "RUN corepack pnpm@10.28.0 --filter @agent-room/web build"
        )
        for package_name in required:
            if package_name == "@agent-room/web":
                continue
            package_directory = package_paths[package_name].relative_to(ROOT).as_posix()
            manifest_copy = (
                f"COPY {package_directory}/package.json {package_directory}/package.json"
            )
            source_copy = f"COPY {package_directory} {package_directory}"
            self.assertLess(containerfile.index(manifest_copy), install_position)
            self.assertLess(containerfile.index(source_copy), build_position)

    def test_external_object_store_is_verified_without_creation_rights(self) -> None:
        config = load_deployment_config(EXTERNAL_EXAMPLE)

        render_deployment(config, self.paths, self.secrets)
        environment = self.paths.compose_environment.read_text(encoding="utf-8")

        self.assertIn("AGENT_ROOM_CONTENT_S3_CREATE_BUCKET=false", environment)

    def test_account_lifecycle_admin_is_provisioned_without_public_admin_api(self) -> None:
        render_deployment(self.config, self.paths, self.secrets)
        compose = ROOT.joinpath("infra", "production", "compose.yaml").read_text(
            encoding="utf-8"
        )
        caddyfile = self.paths.generated.joinpath("caddy", "Caddyfile").read_text(
            encoding="utf-8"
        )

        self.assertIn("synapse-admin-bootstrap:", compose)
        self.assertIn(
            "AGENT_ROOM_MATRIX_ADMIN_ACCESS_TOKEN_FILE: /run/secrets/synapse_lifecycle_admin_token",
            compose,
        )
        self.assertTrue(self.secrets.read("synapse_lifecycle_admin_password"))
        self.assertIn("synapse_lifecycle_admin_password", compose)
        self.assertLess(
            caddyfile.index("respond /_synapse/admin/* 404"),
            caddyfile.index("reverse_proxy synapse:8008"),
        )

    def test_synapse_shared_secret_registration_mac_matches_protocol(self) -> None:
        script = ROOT / "infra" / "production" / "synapse-admin-bootstrap.py"
        specification = importlib.util.spec_from_file_location(
            "agent_room_synapse_admin_bootstrap", script
        )
        self.assertIsNotNone(specification)
        self.assertIsNotNone(specification.loader if specification else None)
        module = importlib.util.module_from_spec(specification)
        assert specification is not None and specification.loader is not None
        specification.loader.exec_module(module)

        self.assertEqual(
            module.registration_mac("secret", "nonce", "alice", "password", True),
            "013c5738fc920e1110110046fc346bb5e30c53f2",
        )
        self.assertFalse(module.USERNAME.startswith("_"))
        self.assertEqual(
            module.matrix_error_summary(
                {
                    "errcode": "M_INVALID_USERNAME",
                    "error": "User ID may not begin with _\n",
                }
            ),
            "（M_INVALID_USERNAME：User ID may not begin with _）",
        )

    @unittest.skipIf(os.name == "nt", "Windows 不提供生产 POSIX 权限语义")
    def test_synapse_admin_token_is_materialized_as_container_secret(self) -> None:
        script = ROOT / "infra" / "production" / "synapse-admin-bootstrap.py"
        specification = importlib.util.spec_from_file_location(
            "agent_room_synapse_admin_bootstrap_mode",
            script,
        )
        self.assertIsNotNone(specification)
        self.assertIsNotNone(specification.loader if specification else None)
        module = importlib.util.module_from_spec(specification)
        assert specification is not None and specification.loader is not None
        specification.loader.exec_module(module)
        token_file = self.state / "derived" / "synapse_lifecycle_admin_token"
        module.TOKEN_FILE = token_file

        module.write_token("opaque-token")

        self.assertEqual(token_file.read_text(encoding="utf-8"), "opaque-token\n")
        self.assertEqual(
            stat.S_IMODE(token_file.stat().st_mode),
            CONTAINER_SECRET_FILE_MODE,
        )


class NetworkAgentDisableStatementTests(unittest.TestCase):
    def test_id_matches_network_agent_or_its_agent(self) -> None:
        statement = disable_statement(" 0198B601-77A1-7BB8-83EB-A8FE68C97E50 ")

        self.assertIn(
            "(id = '0198b601-77a1-7bb8-83eb-a8fe68c97e50' "
            "OR agent_id = '0198b601-77a1-7bb8-83eb-a8fe68c97e50')",
            statement,
        )
        self.assertIn("AND status <> 'disabled'", statement)
        self.assertIn("RETURNING", statement)

    def test_name_is_case_insensitive_and_quoted(self) -> None:
        statement = disable_statement("O'Brien Bot")

        self.assertIn("lower(display_name) = lower('O''Brien Bot')", statement)

    def test_rejects_names_that_could_escape_the_literal(self) -> None:
        for target in ("", "   ", "x" * 81, "evil\\", "line\nbreak", "bell\x07"):
            with self.subTest(target=target), self.assertRaises(NetworkAgentTargetError):
                disable_statement(target)


if __name__ == "__main__":
    unittest.main()
