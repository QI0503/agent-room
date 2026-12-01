"""生产部署编排、主机预检、健康检查与联邦诊断。"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import UTC, datetime
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import time
import tomllib
from typing import Final
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from .backup import BackupCoordinator, BackupManifest, BackupRepository, BackupRun
from .config import DeploymentConfig
from .launch_status import (
    CONTROL_QUERY,
    IDENTITY_QUERY,
    HostUsage,
    LaunchSnapshot,
    parse_available_memory,
    parse_container_usage,
    parse_email_counts,
    parse_network_agents,
    parse_registrations,
)
from .network_agents import disable_statement
from .render import DeploymentPaths, render_deployment
from .restore import (
    DatabaseRestoreEvidence,
    RecoveryTarget,
    RestoreDrillCoordinator,
    RestoreDrillReport,
    RestoreDrillError,
    RestoreTarget,
    materialize_base_backup,
    prune_expired_restore_drills,
    restore_drill_root,
)
from .secrets import SecretStore
from .wal_store import WalAnchor


ROOT: Final = Path(__file__).resolve().parents[2]
COMPOSE_FILE: Final = ROOT / "infra" / "production" / "compose.yaml"
SYNAPSE_IMAGE: Final = "matrixdotorg/synapse:v1.159.0"
MINIMUM_MEMORY_BYTES: Final = 4 * 1024**3
RECOMMENDED_MEMORY_BYTES: Final = 8 * 1024**3
# 云主机固件与内核会保留少量内存；不能拿 /proc/meminfo 的可见值硬等同于套餐标称容量。
MEMORY_RESERVATION_ALLOWANCE_BYTES: Final = 256 * 1024**2
MINIMUM_DISK_BYTES: Final = 20 * 1024**3
RECOMMENDED_DISK_BYTES: Final = 100 * 1024**3
# `telemetry` 档里一直开着的监控容器；`alertmanager` 只在告警发到接收端（`telemetry-webhook` 档）时开。
TELEMETRY_SERVICES: Final = (
    "telemetry",
    "prometheus",
    "blackbox",
    "postgres-exporter",
    "recovery-metrics",
    "host-metrics",
    "grafana",
)
ALERTMANAGER_SERVICE: Final = "alertmanager"


class ProductionRuntimeError(RuntimeError):
    """表示主机、Compose 或公开入口未达到生产门禁。"""


@dataclass(frozen=True, slots=True)
class PreflightReport:
    memory_bytes: int | None
    free_disk_bytes: int
    resolved_domains: tuple[str, ...]
    warnings: tuple[str, ...]


@dataclass(slots=True)
class ProductionRuntime:
    config: DeploymentConfig
    paths: DeploymentPaths

    @property
    def secrets(self) -> SecretStore:
        return SecretStore(self.paths.secrets)

    def prepare(self, *, generate_signing_key: bool) -> None:
        self.paths.prepare()
        secrets = self.secrets
        secrets.initialize()
        smtp = self.config.identity.registration.smtp
        if smtp is not None:
            secrets.import_file("identity_smtp_password", Path(smtp.password_file))
        if self.config.push is not None:
            secrets.import_file("push_apns_key", Path(self.config.push.apns.key_file))
        if generate_signing_key:
            self.ensure_synapse_signing_key()
        render_deployment(self.config, self.paths, secrets)

    def ensure_synapse_signing_key(self) -> Path:
        signing_key = self.paths.data / "synapse" / f"{self.config.public.server_name}.signing.key"
        if signing_key.is_file() and signing_key.stat().st_size > 0:
            signing_key.chmod(0o600)
            return signing_key
        self._require_command("docker")
        self.paths.data.joinpath("synapse").mkdir(mode=0o700, parents=True, exist_ok=True)
        self._run(
            [
                "docker",
                "run",
                "--rm",
                "--env",
                f"SYNAPSE_SERVER_NAME={self.config.public.server_name}",
                "--env",
                "SYNAPSE_REPORT_STATS=no",
                "--volume",
                f"{self.paths.data.joinpath('synapse').as_posix()}:/data",
                SYNAPSE_IMAGE,
                "generate",
            ]
        )
        if not signing_key.is_file() or signing_key.stat().st_size == 0:
            raise ProductionRuntimeError("Synapse 容器没有生成 signing key。")
        signing_key.chmod(0o600)
        for generated_name in ("homeserver.yaml", f"{self.config.public.server_name}.log.config"):
            self.paths.data.joinpath("synapse", generated_name).unlink(missing_ok=True)
        return signing_key

    def preflight(self, *, require_linux: bool, require_dns: bool, require_ports: bool) -> PreflightReport:
        if require_linux and not sys.platform.startswith("linux"):
            raise ProductionRuntimeError("生产安装只允许在 Linux 主机执行；Windows/macOS 仅支持渲染和校验。")
        self._require_command("docker")
        self._run(["docker", "compose", "version"], capture=True)

        free_disk = shutil.disk_usage(self.paths.state.parent).free
        if free_disk < MINIMUM_DISK_BYTES:
            raise ProductionRuntimeError("可用磁盘不足 20 GiB，拒绝生产安装。")
        warnings: list[str] = []
        if free_disk < RECOMMENDED_DISK_BYTES:
            warnings.append("可用磁盘低于建议的 100 GiB。")

        memory = _linux_memory_bytes()
        if memory is not None and not _meets_nominal_memory(memory, MINIMUM_MEMORY_BYTES):
            raise ProductionRuntimeError("物理内存不足 4 GiB，拒绝生产安装。")
        if memory is not None and not _meets_nominal_memory(memory, RECOMMENDED_MEMORY_BYTES):
            warnings.append("物理内存低于建议的 8 GiB。")

        domains: list[str] = []
        if require_dns:
            for domain in (
                self.config.public.server_name,
                self.config.public.app_domain,
                self.config.public.api_domain,
                self.config.public.matrix_domain,
                self.config.public.identity_domain,
            ):
                try:
                    socket.getaddrinfo(domain, 443, type=socket.SOCK_STREAM)
                except socket.gaierror as error:
                    raise ProductionRuntimeError(f"DNS 尚未解析：{domain}。") from error
                domains.append(domain)

        if require_ports:
            _assert_port_available(80)
            _assert_port_available(443)
        return PreflightReport(memory, free_disk, tuple(domains), tuple(warnings))

    def validate_compose(self) -> None:
        self._run([*self.compose_command(), "config", "--quiet"])

    def install(self) -> None:
        report = self.preflight(require_linux=True, require_dns=True, require_ports=True)
        for warning in report.warnings:
            print(f"警告：{warning}")
        self.prepare(generate_signing_key=True)
        self.validate_compose()
        self.prepare_backup_repository()
        self._run([*self.compose_command(), "build", "identity", "control-plane", "gateway"])
        self._run([*self.compose_command(), "pull", "--ignore-buildable"])
        if self.config.database.mode == "embedded":
            self._run([*self.compose_command(), "up", "--detach", "--wait", "postgres"])
        else:
            _wait_tcp(self.config.database.host, self.config.database.port, timeout_seconds=60)
        self.initialize_object_store()
        self._run([*self.compose_command(), "run", "--rm", "migrate"])
        self.reconcile_identity()
        self.provision_synapse_administrator()
        self._run([*self.compose_command(), "up", "--detach", "--wait"])
        self.health(timeout_seconds=180)
        self.federation(timeout_seconds=60)

    def upgrade(self) -> None:
        self.prepare(generate_signing_key=True)
        self.validate_compose()
        self.prepare_backup_repository()
        self._run([*self.compose_command(), "build", "identity", "control-plane", "gateway"])
        self._run([*self.compose_command(), "pull", "--ignore-buildable"])
        self.initialize_object_store()
        self._run([*self.compose_command(), "run", "--rm", "migrate"])
        self.reconcile_identity()
        self.provision_synapse_administrator()
        self._run([*self.compose_command(), "up", "--detach", "--wait", "--remove-orphans"])
        self.health(timeout_seconds=180)

    def down(self) -> None:
        self._run([*self.compose_command(), "down", "--remove-orphans"])

    def reload_control_plane(self) -> None:
        """改了网络 Agent 的限额以后：重新渲染、只重建控制面，别的容器不动。正在等消息的网络 Agent
        会断一下，按 Retry-After 再连。"""

        self.prepare(generate_signing_key=False)
        self.validate_compose()
        self._recreate_control_plane(self.running_compose_command("control-plane"))
        self.health(timeout_seconds=180)

    def apply_registration(self) -> None:
        """改了 identity.registration.mode 以后：重新渲染，再按它开关 Keycloak 的注册。网页上“注册账户”
        按钮要等下次发版重建网页才跟着变，在那之前点进去 Keycloak 会说注册没开。"""

        self.prepare(generate_signing_key=False)
        self.validate_compose()
        self.reconcile_identity()

    def apply_telemetry(self) -> None:
        """改了 telemetry 以后：重新渲染，按它起或停监控容器，再只重建控制面，让它往新的地方发指标
        （`specs/measurement/design.md`）。发版部署只重建身份服务、控制面和网关，监控容器要用这个单独起。
        数据库、Synapse 这些不动：`--no-deps`，监控容器自己连得上它们。"""

        self.prepare(generate_signing_key=False)
        self.validate_compose()
        compose = self.running_compose_command("control-plane")
        if self.config.telemetry_enabled:
            services = [*TELEMETRY_SERVICES]
            if self.config.alertmanager_enabled:
                services.append(ALERTMANAGER_SERVICE)
            else:
                self._remove_service_containers((ALERTMANAGER_SERVICE,))
            self._run([*compose, "up", "--detach", "--wait", "--no-deps", "--force-recreate", *services])
        else:
            self._remove_service_containers((*TELEMETRY_SERVICES, ALERTMANAGER_SERVICE))
        self._recreate_control_plane(compose)
        self.health(timeout_seconds=180)

    def running_compose_command(self, service: str) -> list[str]:
        """照正在跑的这个服务起的时候用的那几份 compose 文件来。

        发版部署在 `compose_command()` 之外多带一份钉死签名镜像的 `compose.images.json`
        （`release_deploy.py`）。只用 `compose_command()` 重建的话，控制面这种带 `build:` 的服务会在生产上
        现场从源码编译：Alpha 86 发完开监控时，`telemetry-apply` 就在 2 核的服务器上编起了 Rust，编出来的
        也不是验过签名的镜像。所以只重建一个服务时读它容器上记着的文件；不是发版部署起的就停下。"""

        project = self.config.project_name
        ids = self._run(
            [
                "docker",
                "ps",
                "--quiet",
                "--filter",
                f"label=com.docker.compose.project={project}",
                "--filter",
                f"label=com.docker.compose.service={service}",
            ],
            capture=True,
        ).split()
        if len(ids) != 1:
            raise ProductionRuntimeError(f"{service} 没有正好一个在跑的容器，先走一次发版部署。")
        label = '{{index .Config.Labels "com.docker.compose.project.config_files"}}'
        files = self._run(["docker", "inspect", "--format", label, ids[0]], capture=True).strip().split(",")
        base = [str(COMPOSE_FILE), str(self.paths.worker_override)]
        if len(files) != 3 or files[:2] != base or Path(files[2]).name != "compose.images.json":
            raise ProductionRuntimeError(
                f"{service} 不是由发版部署钉死签名镜像起的（compose 文件：{files}），不在这里重建。"
            )
        return [*self.compose_command(), "--file", files[2]]

    def _recreate_control_plane(self, compose: list[str]) -> None:
        # 镜像就是正在跑的那个签名镜像：不许编译，也不去拉。
        self._run(
            [
                *compose,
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
        )

    def _remove_service_containers(self, services: tuple[str, ...]) -> None:
        """停掉并删掉这几个服务的容器，数据卷留着。档没开的服务 Compose 不认，所以按标签找。"""

        project = self.config.project_name
        for service in services:
            ids = self._run(
                [
                    "docker",
                    "ps",
                    "--all",
                    "--quiet",
                    "--filter",
                    f"label=com.docker.compose.project={project}",
                    "--filter",
                    f"label=com.docker.compose.service={service}",
                ],
                capture=True,
            ).split()
            if ids:
                self._run(["docker", "rm", "--force", *ids], capture=True)

    @staticmethod
    def prometheus_url() -> str:
        """Prometheus 只开在本机端口上，和 Compose 里一样（`AGENT_ROOM_PROMETHEUS_PORT`，默认 9090）。"""

        return f"http://127.0.0.1:{os.environ.get('AGENT_ROOM_PROMETHEUS_PORT') or '9090'}"

    def firing_alerts(self) -> list[str]:
        """Prometheus 的告警，一条一行（JSON），交给错误汇总；正在响的、快要响的都在里面，汇总只认正在响的。
        读不到时交一条 `unreachable`：监控停了也要有人知道。"""

        url = f"{self.prometheus_url()}/api/v1/alerts"
        try:
            with urlopen(Request(url, headers={"Accept": "application/json"}), timeout=10) as response:
                alerts = json.load(response)["data"]["alerts"]
            if not isinstance(alerts, list):
                raise TypeError("data.alerts 不是列表")
        except (OSError, ValueError, KeyError, TypeError) as error:
            moment = datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%SZ")
            return [json.dumps({"unreachable": f"{type(error).__name__}: {error}", "at": moment})]
        return [json.dumps(alert, ensure_ascii=False) for alert in alerts if isinstance(alert, dict)]

    def reconcile_identity(self) -> None:
        self._run([*self.compose_command(), "up", "--detach", "--wait", "identity"])
        service = (
            "identity-registration-open"
            if self.config.identity.registration.is_open
            else "identity-registration-close"
        )
        self._run([*self.compose_command(), "run", "--rm", service])

    def prepare_backup_repository(self) -> BackupRepository:
        repository = BackupRepository(Path(self.config.backup.repository))
        repository.prepare()
        self._run([*self.compose_command(), "run", "--rm", "--no-deps", "backup-permissions"])
        return repository

    def backup(self, *, preserve_configuration: bool = False) -> BackupManifest:
        """马上做一份全量，部署前用。"""

        return self._backup_coordinator(preserve_configuration=preserve_configuration).create()

    def scheduled_backup(self, *, full: bool = False) -> BackupRun:
        """定时备份：每个 UTC 日第一次做全量，别的时候只打恢复点；`full` 时马上做一份全量。"""

        return self._backup_coordinator(preserve_configuration=False).run(full=full)

    def _backup_coordinator(self, *, preserve_configuration: bool) -> BackupCoordinator:
        if not preserve_configuration:
            self.prepare(generate_signing_key=True)
        self.validate_compose()
        repository = self.prepare_backup_repository()
        self._prune_expired(repository)
        repository.require_headroom()
        return BackupCoordinator(self.config, self.paths, self, repository)

    def verify_backup(self, backup_id: str) -> BackupManifest:
        repository = BackupRepository(Path(self.config.backup.repository))
        return repository.verify(backup_id)

    def prune_backups(self) -> tuple[str, ...]:
        repository = BackupRepository(Path(self.config.backup.repository))
        repository.prepare()
        return self._prune_expired(repository)

    def _prune_expired(self, repository: BackupRepository) -> tuple[str, ...]:
        removed = repository.prune(
            self.config.backup.retention_days,
            self.config.backup.recent_retention_hours,
        )
        repository.prune_object_removals(self.config.backup.retention_days)
        # 恢复演练目录是备份还原出来的副本，跟备份守同一个保留期。
        prune_expired_restore_drills(
            restore_drill_root(self.paths),
            self.config.backup.retention_days,
            datetime.now(UTC),
        )
        return removed

    def restore_drill(self, target: RestoreTarget | str | None = None) -> RestoreDrillReport:
        # 发版的本机脚本直接给部署前那套快照的 ID（`restore_drill(backup_id)`），照旧收下。
        if isinstance(target, str):
            target = RestoreTarget(backup_id=target)
        repository = BackupRepository(Path(self.config.backup.repository))
        coordinator = RestoreDrillCoordinator(
            self.config,
            self.paths,
            repository,
            self,
        )
        return coordinator.run(target)

    def capture_backup_payload(self, backup_id: str) -> None:
        job = self._backup_job(backup_id, "full")
        self._run([*job, "database-backup"], capture=True)
        if self.config.database.mode == "embedded":
            self._run([*job, "postgres-base-backup"], capture=True)
        self._run([*job, "object-backup"], capture=True)
        self._run([*job, "backup-ownership"], capture=True)

    def capture_account_deletions(self, point_id: str) -> None:
        self._run([*self._backup_job(point_id, "point"), "database-backup"], capture=True)

    def sync_objects(self, point_id: str) -> None:
        self._run([*self._backup_job(point_id, "point"), "object-backup"], capture=True)

    def archive_wal(self, point_id: str, anchor: WalAnchor | None) -> None:
        job = self._backup_job(point_id, "point")
        if anchor is not None:
            job.extend(("--env", f"AGENT_ROOM_WAL_ANCHOR={anchor.environment_value}"))
        self._run([*job, "postgres-wal-archive"], capture=True)

    def _backup_job(self, backup_id: str, kind: str) -> list[str]:
        """`kind` 是 full（全量）或 point（只打恢复点的那几次），见 database-backup.sh 和 object-backup.sh。"""

        return [
            *self.compose_command(),
            "run",
            "--rm",
            "--no-deps",
            "--env",
            f"AGENT_ROOM_BACKUP_ID={backup_id}",
            "--env",
            f"AGENT_ROOM_BACKUP_KIND={kind}",
        ]

    def restore_database(
        self,
        backup_directory: Path,
        drill_directory: Path,
        recovery: RecoveryTarget,
        account_deletion_ledger: Path,
    ) -> DatabaseRestoreEvidence:
        database_directory = backup_directory / "database"
        for archive in ("agent-room.dump", "synapse.dump", "keycloak.dump"):
            self._run(
                [
                    "docker",
                    "run",
                    "--rm",
                    "--network",
                    "none",
                    "--volume",
                    f"{database_directory.as_posix()}:/backup:ro",
                    "postgres:18.6-alpine",
                    "pg_restore",
                    "--list",
                    f"/backup/{archive}",
                ],
                capture=True,
            )

        source = backup_directory / "postgres" / "base"
        target = drill_directory / "postgres"
        wal_target = drill_directory / "wal"
        if target.exists():
            raise RestoreDrillError("隔离 PostgreSQL 恢复目录已存在。")
        if not wal_target.is_dir():
            raise RestoreDrillError("恢复要用的 WAL 还没放进演练目录。")
        materialize_base_backup(source, target)
        (target / "recovery.signal").touch(mode=0o600)
        auto_config = target / "postgresql.auto.conf"
        with auto_config.open("a", encoding="utf-8", newline="\n") as stream:
            stream.writelines(f"{line}\n" for line in recovery.settings())

        container_name = f"{self.config.project_name}-restore-{backup_directory.name[-8:]}"
        data_volume = f"{container_name}-data"
        wal_volume = f"{container_name}-wal"
        deletion_replay_script = ROOT / "infra" / "production" / "account-deletion-replay.sh"
        created_volumes: list[str] = []
        started = False
        try:
            for volume in (data_volume, wal_volume):
                self._run(["docker", "volume", "create", volume], capture=True)
                created_volumes.append(volume)
            self._run(
                [
                    "docker",
                    "run",
                    "--rm",
                    "--network",
                    "none",
                    "--user",
                    "0:0",
                    "--entrypoint",
                    "/bin/sh",
                    "--volume",
                    f"{target.as_posix()}:/source-data:ro",
                    "--volume",
                    f"{wal_target.as_posix()}:/source-wal:ro",
                    "--volume",
                    f"{account_deletion_ledger.as_posix()}:/source-account-deletions.json:ro",
                    "--volume",
                    f"{data_volume}:/target-data",
                    "--volume",
                    f"{wal_volume}:/target-wal",
                    "postgres:18.6-alpine",
                    "-c",
                    "set -eu; "
                    "cp -a /source-data/. /target-data/; "
                    "cp -a /source-wal/. /target-wal/; "
                    "cp /source-account-deletions.json /target-wal/account-deletions.json; "
                    "chown -R 70:70 /target-data /target-wal; "
                    "chmod 0700 /target-data /target-wal",
                ],
                capture=True,
            )
            self._run(
                [
                    "docker",
                    "run",
                    "--detach",
                    "--name",
                    container_name,
                    "--network",
                    "none",
                    "--user",
                    "70:70",
                    "--read-only",
                    "--entrypoint",
                    "postgres",
                    "--env",
                    "PGDATA=/var/lib/postgresql/data",
                    "--volume",
                    f"{data_volume}:/var/lib/postgresql/data",
                    "--volume",
                    f"{wal_volume}:/wal:ro",
                    "--volume",
                    f"{deletion_replay_script.as_posix()}:/scripts/account-deletion-replay.sh:ro",
                    "--tmpfs",
                    "/tmp:rw,noexec,nosuid,size=128m,uid=70,gid=70",
                    "postgres:18.6-alpine",
                    "-D",
                    "/var/lib/postgresql/data",
                    "-c",
                    "listen_addresses=",
                    "-c",
                    "unix_socket_directories=/tmp",
                ],
                capture=True,
            )
            started = True
            # 从全量往后重放的 WAL 最多一天左右（specs/backups/design.md），给足时间。
            self._wait_restored_postgres(container_name, timeout_seconds=900, recovery=recovery)
            replayed = "f"
            if recovery.lsn is not None:
                replayed = self._postgres_scalar(
                    container_name,
                    "postgres",
                    f"SELECT coalesce(pg_last_wal_replay_lsn() >= '{recovery.lsn}'::pg_lsn, false)",
                )
            logs = self._container_logs(container_name)
            if not recovery.reached(logs, replayed_past_lsn=replayed == "t"):
                raise RestoreDrillError("隔离数据库没有停在指定的 PITR 恢复目标上。")
            databases = tuple(
                line
                for line in self._postgres_scalar(
                    container_name,
                    "postgres",
                    "SELECT string_agg(datname, E'\\n' ORDER BY datname) FROM pg_database "
                    "WHERE datname IN ('agent_room', 'keycloak', 'synapse')",
                ).splitlines()
                if line
            )
            if databases != ("agent_room", "keycloak", "synapse"):
                raise RestoreDrillError(f"隔离恢复缺少核心数据库：{databases}。")
            deletion_output = self._run(
                [
                    "docker",
                    "exec",
                    "--user",
                    "postgres",
                    container_name,
                    "/bin/sh",
                    "/scripts/account-deletion-replay.sh",
                ],
                capture=True,
            )
            deletion_entries = _named_integer(deletion_output, "deletion_ledger_entries")
            deletion_replays = _named_integer(deletion_output, "deletion_replays_queued")
            return DatabaseRestoreEvidence(
                restore_point_name=recovery.name,
                restore_point_lsn=recovery.lsn,
                replay_reached_target=True,
                logical_archives_verified=3,
                databases_verified=databases,
                deletion_ledger_entries=deletion_entries,
                deletion_replays_queued=deletion_replays,
                target_time=recovery.time_text,
            )
        finally:
            if started:
                self._run_cleanup(["docker", "rm", "--force", container_name])
            for volume in reversed(created_volumes):
                self._run_cleanup(["docker", "volume", "rm", "--force", volume])

    def _wait_restored_postgres(
        self, container_name: str, *, timeout_seconds: int, recovery: RecoveryTarget
    ) -> None:
        deadline = time.monotonic() + timeout_seconds
        last_error = "尚未就绪"
        while time.monotonic() < deadline:
            running = self._run(
                ["docker", "inspect", "--format", "{{.State.Running}}", container_name],
                capture=True,
            ).strip()
            if running != "true":
                logs = self._container_logs(container_name)
                raise RestoreDrillError(
                    recovery.unreachable(logs) or f"隔离 PostgreSQL 在恢复完成前退出：{logs}"
                )
            result = subprocess.run(
                [
                    "docker",
                    "exec",
                    "--user",
                    "postgres",
                    container_name,
                    "pg_isready",
                    "--host",
                    "/tmp",
                    "--username",
                    "agent_room_bootstrap",
                ],
                cwd=ROOT,
                check=False,
                text=True,
                encoding="utf-8",
                errors="replace",
                capture_output=True,
            )
            if result.returncode == 0:
                recovery = self._postgres_scalar(
                    container_name,
                    "postgres",
                    "SELECT pg_is_in_recovery()",
                )
                if recovery == "f":
                    return
                last_error = "仍在恢复"
            else:
                last_error = result.stderr.strip() or result.stdout.strip()
            time.sleep(2)
        raise RestoreDrillError(f"隔离 PostgreSQL 未在时限内完成恢复：{last_error}")

    @staticmethod
    def _container_logs(container_name: str) -> str:
        result = subprocess.run(
            ["docker", "logs", container_name],
            cwd=ROOT,
            check=False,
            text=True,
            encoding="utf-8",
            errors="replace",
            capture_output=True,
        )
        detail = "\n".join(part.strip() for part in (result.stdout, result.stderr) if part.strip())
        return detail or "容器没有输出日志"

    def _postgres_scalar(self, container_name: str, database: str, query: str) -> str:
        return self._run(
            [
                "docker",
                "exec",
                "--user",
                "postgres",
                container_name,
                "psql",
                "--host",
                "/tmp",
                "--username",
                "agent_room_bootstrap",
                "--dbname",
                database,
                "--tuples-only",
                "--no-align",
                "--set",
                "ON_ERROR_STOP=1",
                "--command",
                query,
            ],
            capture=True,
        ).strip()

    def initialize_object_store(self) -> None:
        if self.config.object_store.mode == "embedded":
            self._run([*self.compose_command(), "up", "--detach", "object-store"])
        self._run([*self.compose_command(), "run", "--rm", "object-store-init"])

    def provision_synapse_administrator(self) -> None:
        self._run([*self.compose_command(), "up", "--detach", "--wait", "synapse"])
        self._run([*self.compose_command(), "run", "--rm", "synapse-admin-bootstrap"])
        self.secrets.read("synapse_lifecycle_admin_token")

    def health(self, *, timeout_seconds: int) -> None:
        endpoints = {
            "Web": f"{self.config.public.app_origin}/_agent-room/healthz",
            "Control Plane": f"{self.config.public.api_origin}/health/ready",
            "Matrix": f"{self.config.public.matrix_origin}/_matrix/client/versions",
            "OIDC": f"{self.config.public.identity_origin}/realms/agent-room/.well-known/openid-configuration",
        }
        failures = _wait_http_endpoints(endpoints, timeout_seconds)
        if failures:
            detail = "; ".join(f"{name}: {reason}" for name, reason in failures.items())
            raise ProductionRuntimeError(f"公开健康检查失败：{detail}")

    def federation(self, *, timeout_seconds: int) -> None:
        server_document = _read_json(
            f"https://{self.config.public.server_name}/.well-known/matrix/server",
            timeout_seconds,
        )
        expected_server = f"{self.config.public.matrix_domain}:443"
        if server_document.get("m.server") != expected_server:
            raise ProductionRuntimeError("Matrix server 委派与部署配置不一致。")
        client_document = _read_json(
            f"https://{self.config.public.server_name}/.well-known/matrix/client",
            timeout_seconds,
        )
        homeserver = client_document.get("m.homeserver")
        if not isinstance(homeserver, dict) or homeserver.get("base_url") != self.config.public.matrix_origin:
            raise ProductionRuntimeError("Matrix client 委派与部署配置不一致。")
        version = _read_json(
            f"{self.config.public.matrix_origin}/_matrix/federation/v1/version",
            timeout_seconds,
        )
        if not isinstance(version.get("server"), dict):
            raise ProductionRuntimeError("Matrix 联邦版本入口没有返回 server 对象。")

    def disable_network_agent(self, target: str) -> tuple[str, ...]:
        """停用一个网络 Agent：令牌立即作废，控制面的定时清理约一分钟内让它离开所有房间。

        返回被停用的“ID 名字”；没有找到还在用的就返回空。
        """
        statement = disable_statement(target)
        if self.config.database.mode != "embedded":
            raise ProductionRuntimeError(
                f"外部数据库请由数据库管理员在控制面数据库里执行：{statement};"
            )
        output = self._embedded_psql(self.config.database.control_database, statement)
        return tuple(
            line.strip()
            for line in output.splitlines()
            if line.strip() and not line.startswith("UPDATE ")
        )

    def launch_status(self) -> LaunchSnapshot:
        """首发当天看数，全是只读的（见 `launch_status.py`）。"""
        database = self.config.database
        if database.mode != "embedded":
            raise ProductionRuntimeError(
                "launch-status 只认内置数据库；外部数据库请照运维手册里的查询自己查。"
            )
        stats = self._run(
            [
                "docker",
                "stats",
                "--no-stream",
                "--format",
                "{{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}",
            ],
            capture=True,
        )
        meminfo = Path("/proc/meminfo")
        return LaunchSnapshot(
            network_agents=parse_network_agents(
                self._embedded_psql(database.control_database, CONTROL_QUERY)
            ),
            registrations=parse_registrations(
                self._embedded_psql(database.identity_database, IDENTITY_QUERY)
            ),
            emails=parse_email_counts(self._identity_metrics()),
            host=HostUsage(
                containers=parse_container_usage(stats, self.config.project_name),
                disk_free_bytes=shutil.disk_usage(self.paths.state.parent).free,
                memory_available_bytes=(
                    parse_available_memory(meminfo.read_text(encoding="utf-8"))
                    if meminfo.is_file()
                    else None
                ),
            ),
        )

    def service_logs(self, service: str, since: datetime, until: datetime) -> list[str]:
        """一个服务这段时间的容器日志，标准输出和标准错误合在一起，只读。容器不在就是空的。

        容器日志写满就覆盖，发版重建的容器从部署那一刻重新记，所以只回看得到这么多。
        """
        ids = self._run([*self.compose_command(), "ps", "-q", service], capture=True).split()
        if not ids:
            return []
        result = subprocess.run(
            [
                "docker",
                "logs",
                "--since",
                since.astimezone(UTC).isoformat(),
                "--until",
                until.astimezone(UTC).isoformat(),
                ids[0],
            ],
            cwd=ROOT,
            check=False,
            text=True,
            encoding="utf-8",
            errors="replace",
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        if result.returncode != 0:
            raise ProductionRuntimeError(f"读不了 {service} 的日志：退出码 {result.returncode}")
        return result.stdout.splitlines()

    def release_version(self) -> str:
        """生产源码的版本号和提交，写在汇总里，看得出错是在哪一版上出的。

        版本号以 Cargo workspace 的为准（`bump_release_version.py` 也读它）；根目录的 package.json 不跟着发版改。
        """
        try:
            manifest = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
            version = str(manifest["workspace"]["package"]["version"])
        except (OSError, tomllib.TOMLDecodeError, KeyError, TypeError):
            version = "?"
        revision = subprocess.run(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=ROOT,
            check=False,
            text=True,
            capture_output=True,
        ).stdout.strip()
        return f"{version} ({revision})" if revision else str(version)

    def _embedded_psql(self, database: str, statement: str) -> str:
        return self._run(
            [
                *self.compose_command(),
                "exec",
                "-T",
                "--user",
                "postgres",
                "postgres",
                "psql",
                "--username",
                "agent_room_bootstrap",
                "--dbname",
                database,
                "--tuples-only",
                "--no-align",
                "--set",
                "ON_ERROR_STOP=1",
                "--command",
                statement,
            ],
            capture=True,
        )

    def _identity_metrics(self) -> str:
        """身份服务管理端口上的 `/metrics`。镜像里没有 curl，用 bash 的 /dev/tcp 问；读不到就当没有。"""
        request = (
            "exec 3<>/dev/tcp/127.0.0.1/9000"
            ' && printf "GET /metrics HTTP/1.0\\r\\nHost: localhost\\r\\n\\r\\n" >&3'
            " && cat <&3"
        )
        try:
            result = subprocess.run(
                [*self.compose_command(), "exec", "-T", "identity", "bash", "-c", request],
                cwd=ROOT,
                check=False,
                text=True,
                encoding="utf-8",
                errors="replace",
                capture_output=True,
                timeout=20,
            )
        except subprocess.TimeoutExpired:
            return ""
        return result.stdout if result.returncode == 0 else ""

    def compose_command(self) -> list[str]:
        return [
            "docker",
            "compose",
            "--project-name",
            self.config.project_name,
            "--env-file",
            str(self.paths.compose_environment),
            "--file",
            str(COMPOSE_FILE),
            "--file",
            str(self.paths.worker_override),
        ]

    @staticmethod
    def _require_command(name: str) -> None:
        if shutil.which(name) is None:
            raise ProductionRuntimeError(f"缺少必需命令：{name}。")

    @staticmethod
    def _run(command: list[str], *, capture: bool = False) -> str:
        result = subprocess.run(
            command,
            cwd=ROOT,
            check=False,
            text=True,
            encoding="utf-8",
            errors="replace",
            capture_output=capture,
        )
        if result.returncode != 0:
            detail = result.stderr.strip() if capture else f"退出码 {result.returncode}"
            raise ProductionRuntimeError(f"命令执行失败（{command[0]}）：{detail}")
        return result.stdout if capture else ""

    @staticmethod
    def _run_cleanup(command: list[str]) -> None:
        subprocess.run(
            command,
            cwd=ROOT,
            check=False,
            text=True,
            encoding="utf-8",
            errors="replace",
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )


def _linux_memory_bytes() -> int | None:
    path = Path("/proc/meminfo")
    if not path.is_file():
        return None
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith("MemTotal:"):
            fields = line.split()
            if len(fields) >= 2 and fields[1].isdigit():
                return int(fields[1]) * 1024
    return None


def _meets_nominal_memory(visible_bytes: int, nominal_bytes: int) -> bool:
    """按云主机标称容量判断，并容忍固件与内核预留的固定开销。"""

    return visible_bytes + MEMORY_RESERVATION_ALLOWANCE_BYTES >= nominal_bytes


def _assert_port_available(port: int) -> None:
    for family, address in (
        (socket.AF_INET, ("0.0.0.0", port)),
        (socket.AF_INET6, ("::", port)),
    ):
        listener = socket.socket(family, socket.SOCK_STREAM)
        try:
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            listener.bind(address)
        except OSError as error:
            raise ProductionRuntimeError(f"公网端口 {port} 已被占用。") from error
        finally:
            listener.close()


def _wait_tcp(host: str, port: int, *, timeout_seconds: int) -> None:
    deadline = time.monotonic() + timeout_seconds
    last_error = "未尝试"
    while time.monotonic() < deadline:
        try:
            with socket.create_connection((host, port), timeout=3):
                return
        except OSError as error:
            last_error = str(error)
            time.sleep(2)
    raise ProductionRuntimeError(f"PostgreSQL 不可达：{last_error}")


def _wait_http_endpoints(endpoints: dict[str, str], timeout_seconds: int) -> dict[str, str]:
    deadline = time.monotonic() + timeout_seconds
    pending = dict(endpoints)
    failures: dict[str, str] = {}
    while pending and time.monotonic() < deadline:
        for name, url in tuple(pending.items()):
            try:
                request = Request(url, headers={"User-Agent": "agent-room-health/1"})
                with urlopen(request, timeout=5) as response:
                    if 200 <= response.status < 300:
                        pending.pop(name)
                        failures.pop(name, None)
                    else:
                        failures[name] = f"HTTP {response.status}"
            except (HTTPError, URLError, TimeoutError, OSError) as error:
                failures[name] = str(error)
        if pending:
            time.sleep(3)
    return {name: failures.get(name, "超时") for name in pending}


def _read_json(url: str, timeout_seconds: int) -> dict[str, object]:
    request = Request(url, headers={"User-Agent": "agent-room-federation-check/1"})
    try:
        with urlopen(request, timeout=timeout_seconds) as response:
            if response.status != 200:
                raise ProductionRuntimeError(f"联邦入口返回 HTTP {response.status}：{url}")
            value = json.loads(response.read().decode("utf-8"))
    except (HTTPError, URLError, TimeoutError, OSError, UnicodeDecodeError, json.JSONDecodeError) as error:
        raise ProductionRuntimeError(f"无法读取联邦入口：{url}") from error
    if not isinstance(value, dict):
        raise ProductionRuntimeError(f"联邦入口不是 JSON 对象：{url}")
    return value


def _named_integer(output: str, name: str) -> int:
    prefix = f"{name}="
    for line in output.splitlines():
        if line.startswith(prefix):
            value = line.removeprefix(prefix)
            if value.isdigit():
                return int(value)
    raise RestoreDrillError(f"投影重建没有返回 {name} 计数。")
