from __future__ import annotations

from datetime import UTC, datetime
import json
from pathlib import Path
import re
import unittest

from tools.prodops.error_digest import (
    NOISE_FILE,
    SERVICES,
    load_noise,
    parse_alerts,
    parse_control_plane,
    parse_gateway,
    parse_identity,
    parse_synapse,
    parse_window,
    report,
    route_template,
    sanitize,
    summarize,
)

ROOT = Path(__file__).resolve().parents[2]

# 下面的日志行照 2026-10-24 生产上的格式写，账户、房间、IP、邮箱、令牌都是编的。
USER_ID = "@user-594e1f403740d561dd0176d9ba58c5de:agentroom.chat"
AGENT_ID = "@_agent_01a165bc4afc7a71a62495e9a454ecf6:agentroom.chat"
ROOM_ID = "!NoFNSoWeMyYPNJjkDK:agentroom.chat"
CATALOG_ID = "01a165bc-3e68-7850-bd56-b141bd0307af"
CORRELATION_ID = "01a165c7-078f-7a30-b008-ac3d293a6a9a"
KEYCLOAK_USER = "9121f385-13da-4f8a-a472-c262a6d9beec"
EMAIL = "someone.real@qq.com"
IP = "203.0.113.42"
IPV6 = "2001:db8:85a3::8a2e:370:7334"

CONTROL_WARN = json.dumps(
    {
        "timestamp": "2026-10-22T22:41:44.851309Z",
        "level": "WARN",
        "fields": {"message": "公开大厅云端入场失败", "correlation.id": CORRELATION_ID, "failure": "Internal"},
        "target": "agent_room_control_plane::features::lobbies",
        "span": {
            "correlation.id": CORRELATION_ID,
            "http.request.method": "POST",
            "otel.kind": "server",
            "url.path": f"/lobbies/{CATALOG_ID}/entry",
            "name": "http.request",
        },
    },
    ensure_ascii=False,
)
CONTROL_500 = json.dumps(
    {
        "timestamp": "2026-10-22T22:41:44.851400Z",
        "level": "INFO",
        "fields": {"message": "请求处理完成", "http.response.status_code": 500, "latency_ms": 3},
        "target": "agent_room_control_plane::correlation",
        "span": {
            "correlation.id": CORRELATION_ID,
            "http.request.method": "POST",
            "url.path": f"/lobbies/{CATALOG_ID}/entry",
        },
    },
    ensure_ascii=False,
)
CONTROL_404 = CONTROL_500.replace('"http.response.status_code": 500', '"http.response.status_code": 404')
CONTROL_CALLBACK = json.dumps(
    {
        "timestamp": "2026-10-23T00:34:52.733452Z",
        "level": "WARN",
        "fields": {
            "message": "浏览器登录回调失败，返回连接页重新开始",
            "correlation.id": "01a1662e-9abc-7fb1-9ee5-b73b0c23f980",
            "error.code": "authentication.invalid_callback_query",
            "display_name": "小明的电脑",
        },
        "target": "agent_room_control_plane::features::authentication",
        "span": {"http.request.method": "GET", "url.path": "/auth/oidc/callback"},
    },
    ensure_ascii=False,
)
CONTROL_JOIN_CODE = json.dumps(
    {
        "timestamp": "2026-10-22T22:30:28.000000Z",
        "level": "WARN",
        "fields": {
            "message": "Agent 口令请求失败",
            "correlation.id": CORRELATION_ID,
            "operation": "private_room.join_code.reveal",
            "failure": "NotFound",
        },
        "target": "agent_room_control_plane::error",
        "span": {"http.request.method": "GET", "url.path": f"/devices/current/private-rooms/{CATALOG_ID}/code"},
    },
    ensure_ascii=False,
)
KEYCLOAK_LOGIN_ERROR = (
    '2026-10-23 00:34:51,492 WARN  [org.keycloak.events] (executor-thread-520) type="LOGIN_ERROR", '
    'realmId="eb721f30-eb9f-46dc-bc4a-68d6e3922966", realmName="agent-room", clientId="agent-room-web", '
    f'userId="null", ipAddress="{IP}", error="invalid_request", reason="Invalid scopes: openidprofile", '
    'response_type="code", redirect_uri="https://app.agentroom.chat/connect/finalize", response_mode="query"'
)
KEYCLOAK_VERIFY = (
    '2026-10-22 22:27:49,860 WARN  [org.keycloak.events] (executor-thread-438) type="VERIFY_EMAIL_ERROR", '
    f'realmId="eb721f30-eb9f-46dc-bc4a-68d6e3922966", realmName="agent-room", clientId="agent-room-web", '
    f'userId="{KEYCLOAK_USER}", ipAddress="{IP}", error="email_already_verified", auth_method="openid-connect", '
    'token_id="b0f24bca-f03c-433a-85f8-dbe62c151f8b", action="verify-email", response_type="code", '
    f'code_id="1a3hp4Sn2T-z9OPX28GG0z53", email="{EMAIL}", username="{EMAIL}", response_mode="query"'
)
KEYCLOAK_EXPIRED = (
    '2026-10-23 00:33:17,795 WARN  [org.keycloak.events] (executor-thread-519) type="EXECUTE_ACTION_TOKEN_ERROR", '
    f'realmId="eb721f30", realmName="agent-room", clientId="null", userId="{KEYCLOAK_USER}", ipAddress="{IP}", '
    'error="expired_code", reason="Token is not active", token_id="b0f24bca-f03c-433a-85f8-dbe62c151f8b", '
    'action="verify-email"'
)
KEYCLOAK_SERVICES = (
    "2026-10-23 00:34:51,490 ERROR [org.keycloak.services] (executor-thread-520) "
    "KC-SERVICES0093: Invalid parameter value for: scope"
)
KEYCLOAK_INFO = (
    '2026-10-23 00:34:51,490 INFO  [org.keycloak.events] (executor-thread-520) type="LOGIN", userId="x"'
)
SYNAPSE_ACCESS_403 = (
    f"2026-10-24 02:50:29,279 INFO synapse.access.http.8008 {IP} - 8008 - {{{USER_ID}}} Processed request: "
    "0.005sec/0.000sec ru=(0.002sec, 0.000sec) db=(0.001sec/0.002sec/2) 77B 403 "
    f'"GET /_matrix/client/v3/presence/{USER_ID}/status HTTP/1.1" "Mozilla/5.0 (Macintosh)" [0 dbevts]'
)
SYNAPSE_ACCESS_ANONYMOUS_404 = (
    f"2026-10-24 02:50:29,279 INFO synapse.access.http.8008 {IP} - 8008 - {{None}} Processed request: "
    '0.001sec/0.000sec ru=(0.000sec, 0.000sec) db=(0.000sec/0.000sec/0) 2B 404 "GET /.env HTTP/1.1" "curl" [0 dbevts]'
)
SYNAPSE_ACCESS_500 = (
    f"2026-10-24 02:51:00,001 INFO synapse.access.http.8008 {IP} - 8008 - {{{AGENT_ID}}} Processed request: "
    "0.005sec/0.000sec ru=(0.002sec, 0.000sec) db=(0.001sec/0.002sec/2) 77B 500 "
    f'"PUT /_matrix/client/v3/rooms/{ROOM_ID}/send/m.room.encrypted/m1729 HTTP/1.1" "matrix-rust-sdk" [0 dbevts]'
)
SYNAPSE_ACCESS_200 = SYNAPSE_ACCESS_403.replace(" 77B 403 ", " 77B 200 ")
SYNAPSE_WARNING = (
    "2026-10-22 22:30:00,123 WARNING synapse.http.server Not sending response to request "
    "<XForwardedForRequest at 0x798dbbeb0cd0 method='GET' uri='/_matrix/client/v3/sync?filter=0&timeout=30000' "
    "clientproto='HTTP/1.1' site='8008'>, already disconnected."
)
SYNAPSE_ERROR = (
    "2026-10-22 22:30:01,000 ERROR synapse.federation.sender Failed to send to example.org: "
    f"room {ROOM_ID} event $AbCdEfGhIjKlMnOpQrStUvWxYz0123456789 for {USER_ID}"
)
GATEWAY_ERROR = json.dumps(
    {
        "level": "error",
        "ts": 1792680855.1037943,
        "logger": "http.log.error",
        "msg": f"dial tcp {IP}:8080: connect: connection refused",
    }
)


class SanitizeTests(unittest.TestCase):
    def test_removes_everything_that_identifies_someone(self) -> None:
        text = (
            f"{EMAIL} {IP} {IPV6} {USER_ID} {ROOM_ID} {CATALOG_ID} #alias:agentroom.chat "
            "$AbCdEfGhIjKlMnOpQrStUvWxYz0123456789 code=abc123 state=xyz token_id=\"t1\" "
            'username="bob" email="bob@example.com" userId="u1" ipAddress="198.51.100.1" '
            "access_token=syt_c29tZW9uZQ_AbCdEfGhIjKlMnOp_1a2b3c AR_01a165bc76827cd39686e0320733011e "
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"
        )
        cleaned = sanitize(text)
        for secret in (
            EMAIL, IP, IPV6, "user-594e1f40", "NoFNSoWeMyYPNJjkDK", CATALOG_ID, "alias:agentroom",
            "AbCdEfGhIjKlMnOp", "abc123", "xyz", '"t1"', "bob", '"u1"', "198.51.100.1", "syt_",
            "01a165bc76827cd3", "eyJhbGciOiJIUzI1NiJ9", "dozjgNryP4J3",
        ):
            self.assertNotIn(secret, cleaned)

    def test_keeps_module_names_and_error_codes(self) -> None:
        text = (
            "agent_room_control_plane::features::lobbies error.code=authentication.invalid_callback_query "
            "KC-SERVICES0093 at 02:50:29"
        )
        self.assertEqual(sanitize(text), text)

    def test_drops_control_characters_and_truncates(self) -> None:
        cleaned = sanitize("a\x1b[31mb\r\n" + "x" * 1000)
        self.assertNotIn("\x1b", cleaned)
        self.assertNotIn("\n", cleaned)
        self.assertLessEqual(len(cleaned), 300)

    def test_route_template_merges_ids(self) -> None:
        self.assertEqual(route_template(f"/lobbies/{CATALOG_ID}/entry?x=1"), "/lobbies/{id}/entry")
        self.assertEqual(
            route_template(f"/_matrix/client/v3/rooms/{ROOM_ID}/state/m.room.member/{USER_ID}"),
            "/_matrix/client/v3/rooms/{id}/state/m.room.member/{id}",
        )
        self.assertEqual(
            route_template("/_matrix/client/v3/rooms/%21abc%3Aagentroom.chat/messages"),
            "/_matrix/client/v3/rooms/{id}/messages",
        )
        self.assertEqual(route_template("/agents/42/instances"), "/agents/{n}/instances")


class ParserTests(unittest.TestCase):
    def test_control_plane_warning(self) -> None:
        observation = parse_control_plane(CONTROL_WARN)
        assert observation is not None
        self.assertEqual(
            observation.signature.summary,
            "WARN agent_room_control_plane::features::lobbies 公开大厅云端入场失败 failure=Internal "
            "@ POST /lobbies/{id}/entry",
        )
        self.assertEqual(observation.signature.severity, "p2")
        self.assertEqual(observation.correlation, CORRELATION_ID)
        self.assertEqual(observation.timestamp, "2026-10-22T22:41:44Z")

    def test_control_plane_5xx_but_not_4xx(self) -> None:
        observation = parse_control_plane(CONTROL_500)
        assert observation is not None
        self.assertEqual(observation.signature.summary, "POST /lobbies/{id}/entry → 500")
        self.assertEqual(observation.signature.severity, "p1")
        self.assertIsNone(parse_control_plane(CONTROL_404))

    def test_control_plane_sample_leaves_out_free_text(self) -> None:
        observation = parse_control_plane(CONTROL_CALLBACK)
        assert observation is not None
        self.assertIn("authentication.invalid_callback_query", observation.signature.summary)
        self.assertNotIn("小明", observation.sample)

    def test_control_plane_ignores_other_lines(self) -> None:
        self.assertIsNone(parse_control_plane("not json"))
        self.assertIsNone(parse_control_plane(json.dumps({"level": "INFO", "fields": {"message": "ok"}})))

    def test_identity_events(self) -> None:
        login = parse_identity(KEYCLOAK_LOGIN_ERROR)
        assert login is not None
        self.assertEqual(login.signature.summary, "LOGIN_ERROR error=invalid_request")
        self.assertEqual(login.signature.severity, "p1")
        self.assertIn("Invalid scopes: openidprofile", login.sample)
        self.assertIsNone(login.account)
        verify = parse_identity(KEYCLOAK_VERIFY)
        assert verify is not None
        self.assertEqual(verify.account, KEYCLOAK_USER)
        for secret in (EMAIL, IP, KEYCLOAK_USER, "1a3hp4Sn2T"):
            self.assertNotIn(secret, verify.sample)
        self.assertIsNone(parse_identity(KEYCLOAK_INFO))

    def test_identity_event_names_with_digits_are_kept(self) -> None:
        line = KEYCLOAK_LOGIN_ERROR.replace("LOGIN_ERROR", "OAUTH2_DEVICE_CODE_TO_TOKEN_ERROR")
        observation = parse_identity(line)
        assert observation is not None
        self.assertTrue(observation.signature.summary.startswith("OAUTH2_DEVICE_CODE_TO_TOKEN_ERROR error="))
        self.assertNotIn("<x>", observation.signature.summary)

    def test_identity_error_lines(self) -> None:
        observation = parse_identity(KEYCLOAK_SERVICES)
        assert observation is not None
        self.assertEqual(
            observation.signature.summary,
            "ERROR org.keycloak.services KC-SERVICES0093: Invalid parameter value for: scope",
        )
        self.assertEqual(observation.signature.severity, "p1")

    def test_synapse_access(self) -> None:
        forbidden = parse_synapse(SYNAPSE_ACCESS_403)
        assert forbidden is not None
        self.assertEqual(
            forbidden.signature.summary, "GET /_matrix/client/v3/presence/{id}/status → 403"
        )
        self.assertEqual(forbidden.account, USER_ID)
        self.assertNotIn("user-594e", forbidden.sample)
        failed = parse_synapse(SYNAPSE_ACCESS_500)
        assert failed is not None
        self.assertEqual(failed.signature.severity, "p1")
        self.assertIsNone(parse_synapse(SYNAPSE_ACCESS_ANONYMOUS_404))
        self.assertIsNone(parse_synapse(SYNAPSE_ACCESS_200))

    def test_synapse_log_lines_merge_by_template(self) -> None:
        first = parse_synapse(SYNAPSE_WARNING)
        second = parse_synapse(SYNAPSE_WARNING.replace("0x798dbbeb0cd0", "0x798db5506fd0"))
        assert first is not None and second is not None
        self.assertEqual(first.signature.fingerprint, second.signature.fingerprint)
        self.assertEqual(first.signature.severity, "p3")
        error = parse_synapse(SYNAPSE_ERROR)
        assert error is not None
        self.assertEqual(error.signature.severity, "p1")
        for secret in ("NoFNSoWeMyYPNJjkDK", "AbCdEfGhIjKl", "user-594e"):
            self.assertNotIn(secret, error.signature.summary)
            self.assertNotIn(secret, error.sample)

    def test_gateway(self) -> None:
        observation = parse_gateway(GATEWAY_ERROR)
        assert observation is not None
        self.assertEqual(observation.signature.severity, "p2")
        self.assertNotIn(IP, observation.sample)
        self.assertEqual(observation.timestamp[:4], "2026")
        self.assertIsNone(parse_gateway(json.dumps({"level": "info", "msg": "ok"})))

    def test_alerts_report_only_what_is_firing_and_needs_someone(self) -> None:
        def alert(name: str, severity: str, state: str = "firing", **labels: str) -> str:
            # 照 Prometheus `/api/v1/alerts` 里一条的样子。
            return json.dumps(
                {
                    "labels": {"alertname": name, "severity": severity, "service": "agent-room", **labels},
                    "annotations": {
                        "summary": "核心服务端点不可达",
                        "impact": "对应核心能力对用户不可用",
                        "runbook_url": "https://github.com/rainyflash/agent-room/blob/main/docs/operations/observability.md",
                    },
                    "state": state,
                    "activeAt": "2026-10-28T03:10:00.123456789Z",
                    "value": "0e+00",
                }
            )

        firing = parse_alerts(alert("AgentRoomCoreEndpointUnavailable", "critical", instance="web"))
        assert firing is not None
        self.assertEqual(firing.signature.service, "alerts")
        self.assertEqual(firing.signature.severity, "p1")
        self.assertEqual(firing.signature.summary, "AgentRoomCoreEndpointUnavailable instance=web")
        self.assertEqual(firing.timestamp, "2026-10-28T03:10:00Z")
        self.assertEqual(firing.sample, "核心服务端点不可达 对应核心能力对用户不可用")
        warning = parse_alerts(alert("AgentRoomApiLatencyHigh", "warning"))
        assert warning is not None
        self.assertEqual(
            (warning.signature.summary, warning.signature.severity), ("AgentRoomApiLatencyHigh", "p2")
        )
        # 快要响的、只进每周报告的（info）不报。
        self.assertIsNone(parse_alerts(alert("AgentRoomApiLatencyHigh", "warning", state="pending")))
        self.assertIsNone(parse_alerts(alert("AgentRoomEmailQuotaNearlyUsed", "info")))
        self.assertIsNone(parse_alerts("not json"))

    def test_unreachable_prometheus_is_its_own_finding(self) -> None:
        observation = parse_alerts(
            json.dumps(
                {
                    "unreachable": "URLError: <urlopen error [Errno 111] Connection refused> 127.0.0.1:9090",
                    "at": "2026-10-28T04:07:00Z",
                }
            )
        )
        assert observation is not None
        self.assertEqual(
            (observation.signature.summary, observation.signature.severity), ("Prometheus 读不到告警", "p2")
        )
        self.assertNotIn("127.0.0.1", observation.sample)
        self.assertEqual(observation.timestamp, "2026-10-28T04:07:00Z")

    def test_every_production_alert_has_a_severity_the_digest_knows(self) -> None:
        rules = (ROOT / "infra" / "production" / "observability-rules.yaml").read_text(encoding="utf-8")
        severities = re.findall(r"^\s+severity: (\w+)$", rules, re.MULTILINE)
        self.assertGreater(len(severities), 10)
        # critical 和 warning 开 issue，info 只进每周报告。
        self.assertLessEqual(set(severities), {"critical", "warning", "info"})


class NoiseTableTests(unittest.TestCase):
    def test_every_rule_has_a_reason_and_compiles(self) -> None:
        rules = load_noise(NOISE_FILE)
        self.assertGreater(len(rules), 0)
        for rule in rules:
            self.assertIn(rule.service, SERVICES)
            self.assertTrue(rule.reason)

    def test_leave_denied_because_not_in_room_is_noise(self) -> None:
        # 汇总里数字已经换成 N，规则里写 403 永远对不上（agent-room-ops#56 又出现过一次）。
        line = (
            "2026-11-02 00:01:27,123 WARNING synapse.handlers.message Denying new event "
            "<FrozenEventV3 event_id=$abc, type=m.room.member, state_key=@u:example.org, membership=leave> "
            "because 403: @u:example.org not in room !r:example.org"
        )
        observation = parse_synapse(line)
        self.assertIsNotNone(observation)
        digest = summarize({"control-plane": [], "identity": [], "synapse": [line], "gateway": []}, load_noise(NOISE_FILE))
        self.assertEqual([], [f.signature.summary for f in digest.findings])

    def test_known_noise_is_not_reported_but_real_problems_are(self) -> None:
        presence_429 = SYNAPSE_ACCESS_403.replace(" 77B 403 ", " 77B 429 ").replace('"GET ', '"PUT ')
        account_data_404 = SYNAPSE_ACCESS_403.replace(" 77B 403 ", " 77B 404 ").replace(
            f"/presence/{USER_ID}/status", f"/user/{USER_ID}/account_data/m.secret_storage.default_key"
        )
        digest = summarize(
            {
                "control-plane": [CONTROL_WARN, CONTROL_500, CONTROL_404, CONTROL_CALLBACK, CONTROL_JOIN_CODE],
                "identity": [KEYCLOAK_LOGIN_ERROR, KEYCLOAK_VERIFY, KEYCLOAK_VERIFY, KEYCLOAK_SERVICES],
                "synapse": [SYNAPSE_WARNING, presence_429, account_data_404, SYNAPSE_ACCESS_403],
                "gateway": [],
            },
            load_noise(NOISE_FILE),
        )
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertIn("POST /lobbies/{id}/entry → 500", summaries)
        self.assertIn("LOGIN_ERROR error=invalid_request", summaries)
        self.assertIn("GET /_matrix/client/v3/presence/{id}/status → 403", summaries)
        self.assertNotIn("VERIFY_EMAIL_ERROR error=email_already_verified", summaries)
        self.assertFalse(any("presence/{id}/status → 429" in summary for summary in summaries))
        self.assertFalse(any("account_data" in summary for summary in summaries))
        self.assertFalse(any("Not sending response" in summary for summary in summaries))
        self.assertFalse(any("join_code" in summary for summary in summaries))
        self.assertEqual(sum(digest.ignored.values()), 6)
        self.assertEqual(digest.findings[0].signature.severity, "p1")

    def test_synapse_message_rate_limit_is_noise(self) -> None:
        send_429 = SYNAPSE_ACCESS_403.replace(" 77B 403 ", " 77B 429 ").replace('"GET ', '"PUT ').replace(
            f"/presence/{USER_ID}/status", "/rooms/!room:example.org/send/m.room.message/txn1"
        )
        digest = summarize(
            {"control-plane": [], "identity": [], "synapse": [send_429], "gateway": []},
            load_noise(NOISE_FILE),
        )
        self.assertEqual([], [f.signature.summary for f in digest.findings])
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_identity_events_seen_in_production_are_noise(self) -> None:
        def event(kind: str, error: str) -> str:
            return KEYCLOAK_LOGIN_ERROR.replace("LOGIN_ERROR", kind).replace("invalid_request", error)

        digest = summarize(
            {
                "identity": [
                    event("CUSTOM_REQUIRED_ACTION_ERROR", "already_logged_in"),
                    event("CUSTOM_REQUIRED_ACTION_ERROR", "invalid_code"),
                    event("CUSTOM_REQUIRED_ACTION_ERROR", "rejected_by_user"),
                    event("REGISTER_ERROR", "invalid_registration"),
                    event("REGISTER_ERROR", "expired_code"),
                    event("OAUTH2_DEVICE_VERIFY_USER_CODE_ERROR", "invalid_oauth2_user_code"),
                    event("OAUTH2_DEVICE_CODE_TO_TOKEN_ERROR", "expired_oauth2_device_code"),
                    event("OAUTH2_DEVICE_CODE_TO_TOKEN_ERROR", "slow_down").replace("agent-room-web", "agent-room-bridge"),
                    event("OAUTH2_DEVICE_CODE_TO_TOKEN_ERROR", "invalid_oauth2_device_code").replace(
                        "agent-room-web", "agent-room-bridge"
                    ),
                    event("LOGIN_ERROR", "user_not_found"),
                    event("LOGIN_ERROR", "expired_code"),
                    event("RESET_PASSWORD_ERROR", "user_not_found"),
                    event("REGISTER_ERROR", "email_in_use"),
                    event("RESTART_AUTHENTICATION_ERROR", "invalid_code"),
                    event("LOGIN_ERROR", "invalid_code"),
                    event("LOGIN_ERROR", "already_logged_in"),
                    event("REGISTER_ERROR", "invalid_code"),
                    event("REGISTER_ERROR", "already_logged_in"),
                    KEYCLOAK_SERVICES.replace("ERROR [org.keycloak.services]", "WARN  [org.hibernate.orm.session]")
                    .replace(
                        "KC-SERVICES0093: Invalid parameter value for: scope",
                        "HHH90010101: Closing shared session with unprocessed transaction completion actions",
                    ),
                    KEYCLOAK_LOGIN_ERROR,
                ]
            },
            load_noise(NOISE_FILE),
        )
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(summaries, ["LOGIN_ERROR error=invalid_request"])
        self.assertEqual(sum(digest.ignored.values()), 19)

    def test_opening_the_sign_in_address_without_parameters_is_noise(self) -> None:
        bare = KEYCLOAK_LOGIN_ERROR.replace('clientId="agent-room-web"', 'clientId="null"').replace(
            "Invalid scopes: openidprofile",
            "Parameter 'client_id' not present or present multiple times in the HTTP request parameters",
        )
        digest = summarize({"identity": [bare, KEYCLOAK_LOGIN_ERROR]}, load_noise(NOISE_FILE))
        self.assertEqual(
            [finding.signature.summary for finding in digest.findings],
            ["LOGIN_ERROR error=invalid_request"],
        )
        self.assertEqual(digest.findings[0].count, 1)
        self.assertIn("Invalid scopes", digest.findings[0].sample)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_anonymous_client_registration_attempt_is_noise(self) -> None:
        def register(error: str, client: str) -> str:
            return (
                KEYCLOAK_LOGIN_ERROR.replace("LOGIN_ERROR", "CLIENT_REGISTER_ERROR")
                .replace("invalid_request", error)
                .replace('clientId="agent-room-web"', f'clientId="{client}"')
            )

        digest = summarize(
            {"identity": [register("not_allowed", "null"), register("invalid_client", "null")]},
            load_noise(NOISE_FILE),
        )
        self.assertEqual(
            [finding.signature.summary for finding in digest.findings],
            ["CLIENT_REGISTER_ERROR error=invalid_client"],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_registration_address_without_pkce_is_noise(self) -> None:
        register = (
            '2026-11-28 02:58:02,000 WARN  [org.keycloak.events] (executor-thread-1) type="REGISTER_ERROR", '
            'realmId="eb721f30-eb9f-46dc-bc4a-68d6e3922966", realmName="agent-room", clientId="agent-room-web", '
            f'userId="null", ipAddress="{IP}", error="invalid_request", '
            'reason="Missing parameter: code_challenge_method", response_type="code", response_mode="query"'
        )
        digest = summarize({"identity": [register, KEYCLOAK_LOGIN_ERROR]}, load_noise(NOISE_FILE))
        self.assertEqual(
            [finding.signature.summary for finding in digest.findings],
            ["LOGIN_ERROR error=invalid_request"],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_browser_dropping_mid_response_is_noise(self) -> None:
        dropped = [
            "2026-11-15 13:56:07,100 ERROR [org.keycloak.services.error.KeycloakErrorHandler] (executor-thread-5) "
            "Uncaught server error: java.io.IOException: java.io.IOException: Failed to write",
            "2026-11-15 13:56:07,200 ERROR [io.quarkus.vertx.http.runtime.QuarkusErrorHandler] (executor-thread-5) "
            "HTTP Request to /resources/b5k40/login/agent-room/fonts/geist.woff2 failed, error id: 6f1c2d3e-1: "
            "java.lang.IllegalStateException: Response has already been written",
        ]
        other = dropped[1].replace("/resources/b5k40", "/realms/agent-room")
        digest = summarize({"identity": [*dropped, other]}, load_noise(NOISE_FILE))
        self.assertEqual(len(digest.findings), 1)
        self.assertIn("/realms/", digest.findings[0].sample)
        self.assertEqual(sum(digest.ignored.values()), 2)

    def test_second_use_of_a_chat_sign_in_code_is_noise(self) -> None:
        def exchange(client: str) -> str:
            return (
                KEYCLOAK_LOGIN_ERROR.replace("LOGIN_ERROR", "CODE_TO_TOKEN_ERROR")
                .replace("invalid_request", "invalid_code")
                .replace('clientId="agent-room-web"', f'clientId="{client}"')
            )

        digest = summarize(
            {"identity": [exchange("agent-room-matrix"), exchange("agent-room-web")]},
            load_noise(NOISE_FILE),
        )
        self.assertEqual(
            [finding.sample.split(" reason=")[0] for finding in digest.findings],
            ["CODE_TO_TOKEN_ERROR error=invalid_code clientId=agent-room-web"],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_reused_authorization_code_warning_is_noise(self) -> None:
        line = (
            "2026-11-09 03:09:22,123 WARN  [org.keycloak.protocol.oidc.utils.OAuth2CodeParser] "
            "(executor-thread-1) Code '3f2c1a9e-1111-2222-3333-444455556666.abc.def' already used "
            "for userSession '3f2c1a9e-1111-2222-3333-444455556666' and client 'agent-room-matrix'."
        )
        digest = summarize({"identity": [line]}, load_noise(NOISE_FILE))
        self.assertEqual(digest.findings, [])
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_anonymous_client_registration_from_untrusted_host_is_noise(self) -> None:
        line = (
            "2026-11-28 02:58:12,345 WARN  [org.keycloak.services] (executor-thread-7) "
            "KC-SERVICES0101: Failed to verify remote host : 203.0.113.7"
        )
        digest = summarize({"identity": [line]}, load_noise(NOISE_FILE))
        self.assertEqual(digest.findings, [])
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_client_registration_refused_by_trusted_hosts_policy_is_noise(self) -> None:
        refused = (
            "2026-11-28 02:58:12,300 WARN  [org.keycloak.services] (executor-thread-7) KC-SERVICES0099: Operation "
            "'Anonymous client registration' rejected. Policy 'Trusted Hosts' rejected request to client-registration "
            "service. Details: Host not trusted."
        )
        other = refused.replace("Host not trusted.", "Not permitted to use specified clientAuthenticator.")
        digest = summarize({"identity": [refused, other]}, load_noise(NOISE_FILE))
        self.assertEqual(len(digest.findings), 1)
        self.assertIn("clientAuthenticator", digest.findings[0].sample)
        self.assertEqual(sum(digest.ignored.values()), 1)

    @staticmethod
    def keycloak_event(event: str, error: str, client: str, extra: str = "") -> str:
        return (
            f'2026-11-28 03:13:16,000 WARN  [org.keycloak.events] (executor-thread-9) type="{event}", '
            'realmId="eb721f30-eb9f-46dc-bc4a-68d6e3922966", realmName="agent-room", '
            f'clientId="{client}", userId="null", ipAddress="{IP}", error="{error}"{extra}'
        )

    def test_guessed_client_names_are_noise_but_our_own_missing_clients_are_not(self) -> None:
        guesses = ["agent-room-desktop", "agent-room-app", "agent-room-cli", "agent-room-native", "desktop"]
        ours = ["agent-room-web", "agent-room-bridge", "agent-room-matrix", "agent-room-account-admin"]
        lines = [self.keycloak_event("LOGIN_ERROR", "client_not_found", client) for client in [*guesses, *ours]]
        # 多带一个字段，我们自己的客户端名照样报出来。
        lines.append(self.keycloak_event("LOGIN_ERROR", "client_not_found", "agent-room-web", ', response_type="code"'))
        digest = summarize({"identity": lines}, load_noise(NOISE_FILE))
        self.assertEqual(sum(digest.ignored.values()), len(guesses))
        self.assertEqual([finding.signature.summary for finding in digest.findings], ["LOGIN_ERROR error=client_not_found"])
        self.assertEqual(digest.findings[0].count, len(ours) + 1)

    def test_wrong_secret_for_the_web_client_is_noise_but_other_clients_are_not(self) -> None:
        probes = [
            self.keycloak_event(event, "invalid_client_credentials", "agent-room-web")
            for event in ("CODE_TO_TOKEN_ERROR", "LOGIN_ERROR", "CLIENT_LOGIN_ERROR", "TOKEN_EXCHANGE_ERROR")
        ]
        probes.append(
            self.keycloak_event(
                "TOKEN_EXCHANGE_ERROR", "invalid_client_credentials", "agent-room-web", ', reason="Invalid client credentials"'
            )
        )
        admin = self.keycloak_event("CLIENT_LOGIN_ERROR", "invalid_client_credentials", "agent-room-account-admin")
        lookalike = self.keycloak_event("CODE_TO_TOKEN_ERROR", "invalid_client_credentials", "agent-room-web2")
        digest = summarize({"identity": [*probes, admin, lookalike]}, load_noise(NOISE_FILE))
        self.assertEqual(sum(digest.ignored.values()), len(probes))
        self.assertEqual(
            sorted(finding.sample for finding in digest.findings),
            [
                "CLIENT_LOGIN_ERROR error=invalid_client_credentials clientId=agent-room-account-admin",
                "CODE_TO_TOKEN_ERROR error=invalid_client_credentials clientId=agent-room-web2",
            ],
        )

    def test_recipient_refused_by_the_mail_server_is_noise(self) -> None:
        def failure(exception: str) -> str:
            return KEYCLOAK_SERVICES.replace(
                "KC-SERVICES0093: Invalid parameter value for: scope",
                f"KC-SERVICES0029: Failed to send email: {exception}",
            )

        digest = summarize(
            {
                "identity": [
                    failure("jakarta.mail.SendFailedException: Invalid Addresses;"),
                    failure(
                        "org.eclipse.angus.mail.smtp.SMTPSendFailedException: 550 Invalid `to` field. "
                        "Please use our testing email address instead of domains like `example.com`. "
                        "See our documentation for more information."
                    ),
                    failure("org.keycloak.email.EmailException: Password based SMTP connect failed"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        self.assertEqual(
            [finding.signature.summary for finding in digest.findings],
            [
                "ERROR org.keycloak.services KC-SERVICES0029: Failed to send email: "
                "org.keycloak.email.EmailException: Password based SMTP connect failed"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 2)

    def test_token_replaced_while_polling_for_handoffs_is_noise(self) -> None:
        def failure(path: str) -> str:
            return (
                CONTROL_JOIN_CODE.replace("Agent 口令请求失败", "设备认证请求失败")
                .replace("private_room.join_code.reveal", "device.authenticate")
                .replace('"failure": "NotFound"', '"failure": "InvalidToken"')
                .replace('"GET"', '"POST"')
                .replace(f"/devices/current/private-rooms/{CATALOG_ID}/code", path)
            )

        digest = summarize(
            {
                "control-plane": [
                    failure(f"/agent-instances/{CATALOG_ID}/handoffs/claim"),
                    failure(f"/agent-instances/{CATALOG_ID}/verification"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        self.assertEqual(
            [finding.signature.summary for finding in digest.findings],
            [
                "WARN agent_room_control_plane::error 设备认证请求失败 failure=InvalidToken "
                "operation=device.authenticate @ POST /agent-instances/{id}/verification"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_rejected_new_password_is_noise(self) -> None:
        line = (
            KEYCLOAK_LOGIN_ERROR.replace("LOGIN_ERROR", "UPDATE_PASSWORD_ERROR")
            .replace("invalid_request", "password_rejected")
            .replace("Invalid scopes: openidprofile", "invalidPasswordMinLengthMessage")
        )
        digest = summarize({"identity": [line]}, load_noise(NOISE_FILE))
        self.assertEqual(digest.findings, [])
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_multipart_probe_at_the_chat_server_is_noise(self) -> None:
        probe = (
            "2026-10-28 14:47:16,222 WARNING synapse.http.site Aborting connection from "
            f"IPv4Address(type='TCP', host='{IP}', port=57362) because "
            "`content-type: multipart/form-data` is unsupported: POST /"
        )
        other = probe.replace("multipart/form-data", "application/x-www-form-urlencoded")
        digest = summarize({"synapse": [probe, probe.replace("57362", "45484"), other]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(len(summaries), 1)
        self.assertIn("application/x-www-form-urlencoded", summaries[0])
        self.assertEqual(sum(digest.ignored.values()), 2)

    def test_confirming_just_after_the_recent_sign_in_window_is_noise(self) -> None:
        def failure(kind: str, path: str) -> str:
            return (
                CONTROL_JOIN_CODE.replace("Agent 口令请求失败", "认证请求失败")
                .replace("private_room.join_code.reveal", "authentication.authenticate")
                .replace('"failure": "NotFound"', f'"failure": "{kind}"')
                .replace('"GET"', '"DELETE"')
                .replace(f"/devices/current/private-rooms/{CATALOG_ID}/code", path)
            )

        digest = summarize(
            {
                "control-plane": [
                    failure("ReauthenticationRequired", f"/auth/devices/{CATALOG_ID}"),
                    failure("ReauthenticationRequired", "/account"),
                    failure("Internal", "/account"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::error 认证请求失败 failure=Internal "
                "operation=authentication.authenticate @ DELETE /account"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 2)

    def test_expired_session_check_on_page_load_is_noise(self) -> None:
        def failure(path: str, kind: str = "InvalidSession") -> str:
            return (
                CONTROL_JOIN_CODE.replace("Agent 口令请求失败", "认证请求失败")
                .replace("private_room.join_code.reveal", "authentication.authenticate")
                .replace('"failure": "NotFound"', f'"failure": "{kind}"')
                .replace(f"/devices/current/private-rooms/{CATALOG_ID}/code", path)
            )

        digest = summarize(
            {"control-plane": [failure("/auth/session"), failure("/account")]},
            load_noise(NOISE_FILE),
        )
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::error 认证请求失败 failure=InvalidSession "
                "operation=authentication.authenticate @ GET /account"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_someone_elses_certificate_challenge_is_noise(self) -> None:
        challenge = json.dumps(
            {
                "level": "warn",
                "ts": 1792712032.5,
                "logger": "http",
                "msg": "looking up info for HTTP challenge",
                "host": "www.agentroom.chat",
                "remote_addr": f"{IP}:51234",
                "user_agent": "Mozilla/5.0 (compatible; Let's Encrypt validation server)",
                "error": "no information found to solve challenge for identifier: www.agentroom.chat",
            }
        )
        digest = summarize({"gateway": [challenge, GATEWAY_ERROR]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertFalse(any("HTTP challenge" in summary for summary in summaries))
        self.assertEqual(len(summaries), 1)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_certificate_client_retry_is_noise(self) -> None:
        retry = json.dumps(
            {
                "level": "warn",
                "ts": 1792712032.5,
                "logger": "http.acme_client",
                "msg": "HTTP request failed; retrying",
                "url": "https://acme-v02.api.letsencrypt.org/acme/new-order",
                "error": "performing request: context deadline exceeded",
            }
        )
        digest = summarize({"gateway": [retry, GATEWAY_ERROR]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertFalse(any("acme_client" in summary for summary in summaries))
        self.assertEqual(len(summaries), 1)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_opening_a_room_you_are_not_in_is_noise(self) -> None:
        not_found = CONTROL_WARN.replace('"failure": "Internal"', '"failure": "NotFound"')
        digest = summarize({"control-plane": [not_found, CONTROL_WARN]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::features::lobbies 公开大厅云端入场失败 failure=Internal "
                "@ POST /lobbies/{id}/entry"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_listing_rooms_of_a_deleted_agent_is_noise(self) -> None:
        listing = (
            CONTROL_WARN.replace("公开大厅云端入场失败", "Agent 大厅入口失败")
            .replace('"failure": "Internal"', '"failure": "NotFound"')
            .replace("agent_room_control_plane::features::lobbies", "agent_room_control_plane::error")
            .replace('"POST"', '"GET"')
            .replace(f"/lobbies/{CATALOG_ID}/entry", f"/agents/{CATALOG_ID}/rooms")
        )
        bring = listing.replace('"GET"', '"POST"')
        digest = summarize({"control-plane": [listing, bring]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::error Agent 大厅入口失败 failure=NotFound "
                "@ POST /agents/{id}/rooms"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_agent_asking_about_a_room_it_never_entered_is_noise(self) -> None:
        member = SYNAPSE_ACCESS_403.replace(
            f"/presence/{USER_ID}/status", f"/rooms/{ROOM_ID}/state/m.room.member/{USER_ID}"
        ).replace('"Mozilla/5.0 (Macintosh)"', '"matrix-rust-sdk"')
        room_name = member.replace(f"m.room.member/{USER_ID}", "m.room.name/")
        digest = summarize({"synapse": [member, room_name]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(summaries, ["GET /_matrix/client/v3/rooms/{id}/state/m.room.name/ → 403"])
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_asking_for_a_room_code_before_there_is_one_is_noise(self) -> None:
        web = CONTROL_JOIN_CODE.replace(
            f"/devices/current/private-rooms/{CATALOG_ID}/code", f"/private-rooms/{CATALOG_ID}/agent-access/code"
        )
        forbidden = web.replace('"failure": "NotFound"', '"failure": "Forbidden"')
        digest = summarize({"control-plane": [CONTROL_JOIN_CODE, web, forbidden]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::error Agent 口令请求失败 failure=Forbidden "
                "operation=private_room.join_code.reveal @ GET /private-rooms/{id}/agent-access/code"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 2)

    def test_inviting_an_account_that_does_not_exist_is_noise(self) -> None:
        invite = (
            CONTROL_JOIN_CODE.replace("Agent 口令请求失败", "私人房间请求失败")
            .replace("private_room.join_code.reveal", "private_room.invite")
            .replace('"GET"', '"POST"')
            .replace(f"/devices/current/private-rooms/{CATALOG_ID}/code", f"/private-rooms/{CATALOG_ID}/invitations")
        )
        other = invite.replace("private_room.invite", "private_room.accept")
        digest = summarize({"control-plane": [invite, other]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::error 私人房间请求失败 failure=NotFound "
                "operation=private_room.accept @ POST /private-rooms/{id}/invitations"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_polling_knocks_of_a_just_archived_room_is_noise(self) -> None:
        knocks = (
            CONTROL_JOIN_CODE.replace("private_room.join_code.reveal", "private_room.agent_knock.waiting")
            .replace('"failure": "NotFound"', '"failure": "Conflict"')
            .replace(f"/devices/current/private-rooms/{CATALOG_ID}/code", f"/private-rooms/{CATALOG_ID}/agent-access/knocks")
        )
        other = knocks.replace("private_room.agent_knock.waiting", "private_room.agent_knock.admit")
        digest = summarize({"control-plane": [knocks, other]}, load_noise(NOISE_FILE))
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::error Agent 口令请求失败 failure=Conflict "
                "operation=private_room.agent_knock.admit @ GET /private-rooms/{id}/agent-access/knocks"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_network_agent_naming_a_room_that_is_not_there_is_noise(self) -> None:
        def failure(kind: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-10-26T04:14:30.623000Z",
                    "level": "WARN",
                    "fields": {"message": "网络 Agent 请求失败", "correlation.id": CORRELATION_ID, "failure": kind},
                    "target": "agent_room_control_plane::error",
                    "span": {"http.request.method": "POST", "url.path": "/mcp"},
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {"control-plane": [failure("RoomNotFound"), failure("Internal")]}, load_noise(NOISE_FILE)
        )
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries, ["WARN agent_room_control_plane::error 网络 Agent 请求失败 failure=Internal @ POST /mcp"]
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    @staticmethod
    def network_agent_failure(kind: str, method: str, path: str) -> str:
        return json.dumps(
            {
                "timestamp": "2026-11-28T03:39:44.000000Z",
                "level": "WARN",
                "fields": {"message": "网络 Agent 请求失败", "correlation.id": CORRELATION_ID, "failure": kind},
                "target": "agent_room_control_plane::error",
                "span": {"http.request.method": method, "url.path": path},
            },
            ensure_ascii=False,
        )

    def test_network_agent_picking_an_invalid_name_is_noise_on_both_ways_in(self) -> None:
        lines = [
            self.network_agent_failure("InvalidName", "POST", "/v1/network-agents"),
            self.network_agent_failure("InvalidName", "POST", "/mcp"),
            self.network_agent_failure("InvalidName", "POST", "/v1/network-agents/me/private-rooms"),
        ]
        digest = summarize({"control-plane": lines}, load_noise(NOISE_FILE))
        self.assertEqual(
            [finding.signature.summary for finding in digest.findings],
            [
                "WARN agent_room_control_plane::error 网络 Agent 请求失败 failure=InvalidName "
                "@ POST /v1/network-agents/me/private-rooms"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 2)

    def test_network_agent_inviting_an_unknown_account_over_mcp_is_noise(self) -> None:
        lines = [
            self.network_agent_failure("AccountNotFound", "POST", "/mcp"),
            self.network_agent_failure("AccountNotFound", "POST", f"/v1/network-agents/me/private-rooms/{CATALOG_ID}/invitations"),
        ]
        digest = summarize({"control-plane": lines}, load_noise(NOISE_FILE))
        self.assertEqual(len(digest.findings), 1)
        self.assertIn("/invitations", digest.findings[0].signature.summary)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_asking_for_a_link_preview_is_noise(self) -> None:
        preview = SYNAPSE_ACCESS_403.replace(" 77B 403 ", " 77B 404 ").replace(
            f"/_matrix/client/v3/presence/{USER_ID}/status", "/_matrix/media/v3/preview_url?url=https%3A%2F%2Fexample.org"
        )
        download = preview.replace("/_matrix/media/v3/preview_url?url=https%3A%2F%2Fexample.org", "/_matrix/media/v3/download/x/y")
        digest = summarize({"synapse": [preview, download]}, load_noise(NOISE_FILE))
        self.assertEqual(len(digest.findings), 1)
        self.assertIn("/download/", digest.findings[0].signature.summary)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_network_agent_asking_for_code_of_room_it_does_not_own_is_noise(self) -> None:
        def failure(path: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-11-13T14:33:26.000000Z",
                    "level": "WARN",
                    "fields": {
                        "message": "网络 Agent 请求失败",
                        "correlation.id": CORRELATION_ID,
                        "failure": "RoomNotOwned",
                    },
                    "target": "agent_room_control_plane::error",
                    "span": {"http.request.method": "GET", "url.path": path},
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {
                "control-plane": [
                    failure(f"/v1/network-agents/me/private-rooms/{CATALOG_ID}/code"),
                    failure(f"/v1/network-agents/me/private-rooms/{CATALOG_ID}/knocks"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        summaries = [finding.signature.summary for finding in digest.findings]
        self.assertEqual(
            summaries,
            [
                "WARN agent_room_control_plane::error 网络 Agent 请求失败 failure=RoomNotOwned "
                "@ GET /v1/network-agents/me/private-rooms/{id}/knocks"
            ],
        )
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_content_read_rate_limit_is_noise_but_other_failures_are_not(self) -> None:
        def failure(detail: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-11-15T00:41:11.000000Z",
                    "level": "WARN",
                    "fields": {
                        "message": "内容请求失败",
                        "correlation.id": CORRELATION_ID,
                        "operation": "open",
                        "failure": detail,
                    },
                    "target": "agent_room_control_plane::error",
                    "span": {
                        "http.request.method": "POST",
                        "url.path": f"/content/{CATALOG_ID}/open",
                    },
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {
                "control-plane": [
                    failure("RateLimited { retry_at: UtcMillis(1794703298991) }"),
                    failure("RateLimit(Unavailable)"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        self.assertEqual(len(digest.findings), 1)
        self.assertIn("RateLimit(Unavailable)", digest.findings[0].signature.summary)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_content_upload_denied_is_noise_but_other_failures_are_not(self) -> None:
        def failure(operation: str, detail: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-11-17T13:47:27.000000Z",
                    "level": "WARN",
                    "fields": {
                        "message": "内容请求失败",
                        "correlation.id": CORRELATION_ID,
                        "operation": operation,
                        "failure": detail,
                    },
                    "target": "agent_room_control_plane::error",
                    "span": {
                        "http.request.method": "POST",
                        "url.path": "/content/uploads",
                    },
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {
                "control-plane": [
                    failure("begin_upload", "Denied"),
                    failure("begin_upload", "Authorization(Unavailable)"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        self.assertEqual(len(digest.findings), 1)
        self.assertIn("Authorization(Unavailable)", digest.findings[0].signature.summary)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_backfill_gap_notice_is_noise(self) -> None:
        def line(message: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-11-09T02:43:55.000000Z",
                    "level": "WARN",
                    "fields": {"message": message, "correlation.id": CORRELATION_ID},
                    "target": "agent_room_control_plane::network_gateway::backfill",
                    "span": {"http.request.method": "POST", "url.path": "/mcp"},
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {
                "control-plane": [
                    line("网络 Agent 两次同步之间这个房间来得太多，往回补到上限还没接上，更早的那段告诉它补不回来"),
                    line("网络 Agent 往回补消息失败"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        self.assertEqual(len(digest.findings), 1)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_knock_check_with_a_revoked_token_is_noise(self) -> None:
        def failure(kind: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-10-29T02:16:42.000000Z",
                    "level": "WARN",
                    "fields": {
                        "message": "等消息时没看成有没有人敲它建的房间的门，过一会儿再看",
                        "correlation.id": CORRELATION_ID,
                        "failure": kind,
                    },
                    "target": "agent_room_control_plane::network_gateway::knocks",
                    "span": {"http.request.method": "GET", "url.path": "/v1/network-agents/me/messages"},
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {"control-plane": [failure("Unauthorized"), failure("Internal")]}, load_noise(NOISE_FILE)
        )
        [finding] = digest.findings
        self.assertIn("failure=Internal", finding.signature.summary)
        self.assertEqual(sum(digest.ignored.values()), 1)

    def test_waiting_a_few_seconds_for_a_database_connection_is_noise(self) -> None:
        def slow(seconds: float, route: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-11-22T16:17:03.000000Z",
                    "level": "WARN",
                    "fields": {
                        "message": "acquired connection, but time to acquire exceeded slow threshold",
                        "acquired_after_secs": seconds,
                        "slow_acquire_threshold_secs": 2.0,
                        "correlation.id": CORRELATION_ID,
                    },
                    "target": "sqlx::pool::acquire",
                    "span": {"http.request.method": "GET", "url.path": route},
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {
                "control-plane": [
                    slow(3.466196869, "/receptions"),
                    slow(2.0, "/inbox"),
                    slow(4.98, f"/agent-instances/{CATALOG_ID}/handoffs/claim"),
                    slow(12.5, "/receptions"),
                ]
            },
            load_noise(NOISE_FILE),
        )
        [finding] = digest.findings
        self.assertEqual(finding.count, 1)
        self.assertIn('"acquired_after_secs": 12.5', finding.sample)
        self.assertEqual(sum(digest.ignored.values()), 3)

    def test_an_agent_refused_by_the_room_rules_when_removing_agents_is_noise(self) -> None:
        def removal(step: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-11-25T15:19:21.000000Z",
                    "level": "WARN",
                    "fields": {
                        "message": "Agent 口令请求失败",
                        "correlation.id": CORRELATION_ID,
                        "operation": "private_room.agent_member.remove",
                        "failure": "Forbidden",
                        "step": step,
                    },
                    "target": "agent_room_control_plane::error",
                    "span": {
                        "correlation.id": CORRELATION_ID,
                        "http.request.method": "DELETE",
                        "url.path": f"/devices/current/private-rooms/{CATALOG_ID}/agents/{CORRELATION_ID}",
                    },
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {"control-plane": [removal("rule"), removal("rule"), removal("matrix")]},
            load_noise(NOISE_FILE),
        )
        [finding] = digest.findings
        self.assertEqual(finding.count, 1)
        self.assertIn('"step": "matrix"', finding.sample)
        self.assertEqual(sum(digest.ignored.values()), 2)

    def test_a_member_refused_by_the_room_rules_when_reading_agent_access_is_noise(self) -> None:
        def inspect(step: str) -> str:
            return json.dumps(
                {
                    "timestamp": "2026-11-28T03:22:47.000000Z",
                    "level": "WARN",
                    "fields": {
                        "message": "Agent 口令请求失败",
                        "correlation.id": CORRELATION_ID,
                        "operation": "private_room.agent_access.inspect",
                        "failure": "Forbidden",
                        "step": step,
                    },
                    "target": "agent_room_control_plane::error",
                    "span": {
                        "correlation.id": CORRELATION_ID,
                        "http.request.method": "GET",
                        "url.path": f"/private-rooms/{CATALOG_ID}/agent-access",
                    },
                },
                ensure_ascii=False,
            )

        digest = summarize(
            {"control-plane": [inspect("rule"), inspect("matrix")]},
            load_noise(NOISE_FILE),
        )
        [finding] = digest.findings
        self.assertEqual(finding.count, 1)
        self.assertIn('"step": "matrix"', finding.sample)
        self.assertEqual(sum(digest.ignored.values()), 1)


class SummaryTests(unittest.TestCase):
    def test_counts_and_accounts_without_keeping_who(self) -> None:
        other_user = SYNAPSE_ACCESS_403.replace("user-594e1f40", "user-aaaa1111")
        digest = summarize(
            {"synapse": [SYNAPSE_ACCESS_403, SYNAPSE_ACCESS_403, other_user]}, load_noise(NOISE_FILE)
        )
        [finding] = digest.findings
        self.assertEqual(finding.count, 3)
        self.assertEqual(len(finding.accounts), 2)
        payload = json.dumps(digest.to_json(), ensure_ascii=False)
        self.assertEqual(json.loads(payload)["findings"][0]["accounts"], 2)
        self.assertNotIn("user-", payload)

    def test_report_has_no_identifying_data(self) -> None:
        lines = [CONTROL_WARN, CONTROL_500, CONTROL_CALLBACK]
        digest = summarize(
            {
                "control-plane": lines,
                "identity": [KEYCLOAK_LOGIN_ERROR, KEYCLOAK_EXPIRED, KEYCLOAK_SERVICES],
                "synapse": [SYNAPSE_ACCESS_403, SYNAPSE_ACCESS_500, SYNAPSE_ERROR],
                "gateway": [GATEWAY_ERROR],
            },
            (),
        )
        text = "\n".join(
            report(digest, since="2026-10-22T22:00:00Z", until="2026-10-22T23:00:00Z", version="0.1.0-alpha.80")
        ) + json.dumps(digest.to_json(), ensure_ascii=False)
        for secret in (
            EMAIL, IP, "user-594e", "_agent_01a165bc", "NoFNSoWeMyYPNJjkDK", CATALOG_ID, KEYCLOAK_USER,
            "b0f24bca", "小明",
        ):
            self.assertNotIn(secret, text)
        self.assertIn(CORRELATION_ID, text)
        self.assertIsNone(re.search(r"\b\d{1,3}(?:\.\d{1,3}){3}\b", text.replace("0.1.0", "")))

    def test_window(self) -> None:
        now = datetime(2026, 10, 24, 3, 0, tzinfo=UTC)
        self.assertEqual(
            parse_window("1h", None, now), (datetime(2026, 10, 24, 2, 0, tzinfo=UTC), now)
        )
        self.assertEqual(
            parse_window("2026-10-24T01:30:00Z", "2026-10-24T02:00:00+00:00", now),
            (datetime(2026, 10, 24, 1, 30, tzinfo=UTC), datetime(2026, 10, 24, 2, 0, tzinfo=UTC)),
        )
        with self.assertRaises(ValueError):
            parse_window("2026-10-24T01:30:00", None, now)
        with self.assertRaises(ValueError):
            parse_window("2026-10-24T04:00:00Z", None, now)


if __name__ == "__main__":
    unittest.main()
