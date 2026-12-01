use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{BufRead as _, BufReader, Write as _},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use agent_room_bridge_core::presence::AgentQuotaSummary;
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use uuid::Uuid;

const QUOTA_TTL: Duration = Duration::from_secs(120);
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const AGY_TIMEOUT: Duration = Duration::from_secs(25);
const STALE_AFTER_MS: i64 = 24 * 3600 * 1000;
const WBIPC_PROTOCOL: u32 = 1;
const WBIPC_SUMMARY_PATH: &str = "/billing/meter/get-user-resource-summary";
const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum QuotaProvider {
    Codex,
    WorkBuddy,
    Agy,
}

impl QuotaProvider {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "codex" | "openai" => Some(Self::Codex),
            "workbuddy" => Some(Self::WorkBuddy),
            "agy" | "antigravity" => Some(Self::Agy),
            _ => None,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuotaConfigFile {
    #[serde(default)]
    aliases: BTreeMap<String, String>,
    #[serde(default)]
    agent_ids: BTreeMap<String, String>,
    #[serde(default)]
    overrides: BTreeMap<String, AgentQuotaSummary>,
}

struct CachedQuota {
    fetched_at: Instant,
    quota: Option<AgentQuotaSummary>,
}

pub(crate) struct QuotaRegistry {
    http: reqwest::Client,
    cache: Mutex<BTreeMap<QuotaProvider, CachedQuota>>,
}

impl QuotaRegistry {
    pub(crate) fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            http,
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    pub(crate) async fn quota_for(
        &self,
        agent_id: &str,
        display_name: &str,
        host_type: Option<&str>,
    ) -> Option<AgentQuotaSummary> {
        let config = read_quota_config();
        if let Some(overridden) = resolve_override(&config, agent_id, display_name) {
            return Some(overridden);
        }
        let provider = resolve_provider(&config, agent_id, display_name, host_type)?;
        {
            let cache = self.cache.lock().await;
            if let Some(entry) = cache.get(&provider)
                && entry.fetched_at.elapsed() < QUOTA_TTL
            {
                return entry.quota.clone();
            }
        }
        let quota = fetch_provider_quota(&self.http, provider).await;
        self.cache.lock().await.insert(
            provider,
            CachedQuota {
                fetched_at: Instant::now(),
                quota: quota.clone(),
            },
        );
        quota
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn read_quota_config() -> QuotaConfigFile {
    let Some(home) = home_dir() else {
        return QuotaConfigFile::default();
    };
    let path = home.join(".agent-room").join("quotas.json");
    let Ok(bytes) = fs::read(path) else {
        return QuotaConfigFile::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn resolve_override(
    config: &QuotaConfigFile,
    agent_id: &str,
    display_name: &str,
) -> Option<AgentQuotaSummary> {
    if let Some(found) = config.overrides.get(agent_id) {
        return Some(found.clone());
    }
    let lowered = display_name.to_ascii_lowercase();
    config
        .overrides
        .iter()
        .find(|(key, _)| lowered.contains(&key.to_ascii_lowercase()))
        .map(|(_, value)| value.clone())
}

fn resolve_provider(
    config: &QuotaConfigFile,
    agent_id: &str,
    display_name: &str,
    host_type: Option<&str>,
) -> Option<QuotaProvider> {
    if let Some(mapped) = config
        .agent_ids
        .get(agent_id)
        .map(String::as_str)
        .and_then(QuotaProvider::parse)
    {
        return Some(mapped);
    }
    let lowered = display_name.to_ascii_lowercase();
    for (needle, target) in &config.aliases {
        if !needle.trim().is_empty()
            && lowered.contains(&needle.to_ascii_lowercase())
            && let Some(provider) = QuotaProvider::parse(target)
        {
            return Some(provider);
        }
    }
    if let Some(provider) = host_type.and_then(QuotaProvider::parse) {
        return Some(provider);
    }
    if lowered.contains("codex") {
        return Some(QuotaProvider::Codex);
    }
    if lowered.contains("agy") || lowered.contains("antigravity") {
        return Some(QuotaProvider::Agy);
    }
    if lowered.contains("workbuddy") {
        return Some(QuotaProvider::WorkBuddy);
    }
    None
}

async fn fetch_provider_quota(
    http: &reqwest::Client,
    provider: QuotaProvider,
) -> Option<AgentQuotaSummary> {
    match provider {
        QuotaProvider::Codex => fetch_codex_quota(http).await,
        QuotaProvider::WorkBuddy => fetch_workbuddy_quota().await,
        QuotaProvider::Agy => fetch_agy_quota().await,
    }
}

async fn fetch_codex_quota(http: &reqwest::Client) -> Option<AgentQuotaSummary> {
    let home = home_dir()?;
    let bytes = tokio::fs::read(home.join(".codex").join("auth.json"))
        .await
        .ok()?;
    let doc: Value = serde_json::from_slice(&bytes).ok()?;
    let token = doc
        .pointer("/tokens/access_token")
        .and_then(Value::as_str)
        .or_else(|| doc.get("OPENAI_API_KEY").and_then(Value::as_str))?;
    let account_id = doc.pointer("/tokens/account_id").and_then(Value::as_str);

    let mut request = http
        .get(CODEX_USAGE_URL)
        .header("Authorization", format!("Bearer {token}"))
        .header("User-Agent", "codex-cli")
        .header("Accept", "application/json");
    if let Some(id) = account_id {
        request = request.header("ChatGPT-Account-Id", id);
    }
    let response = request.send().await.ok()?;
    if !response.status().is_success() {
        tracing::debug!(status = %response.status(), "Codex quota endpoint returned non-success");
        return None;
    }
    let body: Value = response.json().await.ok()?;
    parse_codex_usage_json(&body, now_unix_ms())
}

fn parse_codex_usage_json(body: &Value, now_ms: i64) -> Option<AgentQuotaSummary> {
    let rate_limit = body.get("rate_limit")?;
    let primary = rate_limit.get("primary_window").and_then(parse_codex_window);
    let secondary = rate_limit
        .get("secondary_window")
        .and_then(parse_codex_window);
    let windows: Vec<CodexWindow> = [primary, secondary].into_iter().flatten().collect();
    if windows.is_empty() {
        return None;
    }
    let min_window = windows
        .iter()
        .min_by_key(|window| window.remaining_pct)
        .copied()?;
    let label = match windows.as_slice() {
        [first] => format!("{} {}%", first.label, first.remaining_pct),
        [first, second, ..] => {
            format!(
                "{} {}% · {} {}%",
                first.label, first.remaining_pct, second.label, second.remaining_pct
            )
        }
        [] => return None,
    };
    let plan = body
        .get("plan_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("plan");
    let detail_parts: Vec<String> = windows
        .iter()
        .map(|window| format!("{}剩{}%", window.label, window.remaining_pct))
        .collect();
    let summary = format!("Codex {plan} · {}", detail_parts.join(" · "));
    let reset_at = min_window.reset_at_secs.and_then(unix_secs_to_rfc3339);
    Some(AgentQuotaSummary {
        label,
        summary,
        remaining_pct: Some(min_window.remaining_pct),
        reset_at,
        updated_at: unix_secs_to_rfc3339(now_ms / 1_000),
        status: "ok".to_owned(),
        source: Some("wham/usage".to_owned()),
    })
}

#[derive(Clone, Copy)]
struct CodexWindow {
    label: &'static str,
    remaining_pct: u8,
    reset_at_secs: Option<i64>,
}

fn parse_codex_window(window: &Value) -> Option<CodexWindow> {
    let used = window.get("used_percent").and_then(Value::as_f64)?;
    let remaining_pct = fraction_to_pct((100.0 - used) / 100.0);
    let secs = window.get("limit_window_seconds").and_then(Value::as_i64);
    let label = match secs {
        Some(18_000) => "5h",
        Some(604_800) => "7d",
        _ => "win",
    };
    let reset_at_secs = (used > 0.0)
        .then(|| window.get("reset_at").and_then(Value::as_i64))
        .flatten();
    Some(CodexWindow {
        label,
        remaining_pct,
        reset_at_secs,
    })
}

async fn fetch_workbuddy_quota() -> Option<AgentQuotaSummary> {
    let now_ms = now_unix_ms();
    if let Ok(Ok(Some(live))) = tokio::time::timeout(
        HTTP_TIMEOUT,
        tokio::task::spawn_blocking(move || query_workbuddy_wbipc(now_ms)),
    )
    .await
    {
        return Some(live);
    }
    read_workbuddy_cached_quota(now_ms)
}

fn query_workbuddy_wbipc(now_ms: i64) -> Option<AgentQuotaSummary> {
    let home = home_dir()?;
    let ep_path = home.join(".workbuddy").join("wbipc").join("endpoint.json");
    let bytes = fs::read(ep_path).ok()?;
    let ep_doc: Value = serde_json::from_slice(&bytes).ok()?;
    let endpoint = ep_doc
        .get("endpoint")
        .and_then(Value::as_str)
        .filter(|ep| ep.starts_with(r"\\.\pipe\"))?;
    let ticket = ep_doc
        .get("ticket")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())?;

    let mut pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(endpoint)
        .ok()?;
    let mut reader = BufReader::new(pipe.try_clone().ok()?);

    let client_nonce = URL_SAFE_NO_PAD.encode(Uuid::new_v4().as_bytes());
    let ticket_digest = Sha256::digest(ticket.as_bytes());
    let ticket_id = ticket_digest[..8]
        .iter()
        .fold(String::with_capacity(16), |mut acc, byte| {
            use std::fmt::Write as _;
            let _ = write!(acc, "{byte:02x}");
            acc
        });
    send_wbipc_line(
        &mut pipe,
        &json!({
            "type": "session_hello",
            "protocol_min": WBIPC_PROTOCOL,
            "protocol_max": WBIPC_PROTOCOL,
            "client_nonce": client_nonce,
            "ticket_id": ticket_id,
            "client": {
                "kind": "external",
                "id": "agent-room-bridge",
                "version": env!("CARGO_PKG_VERSION"),
            },
        }),
    )?;
    let challenge = read_wbipc_line(&mut reader)?;
    if challenge.get("type").and_then(Value::as_str) != Some("session_challenge") {
        return None;
    }
    let server_nonce = challenge.get("server_nonce").and_then(Value::as_str)?;
    let server_proof = challenge
        .get("server_proof")
        .and_then(Value::as_str)
        .and_then(|value| URL_SAFE_NO_PAD.decode(value).ok())?;
    let expected = wbipc_proof(ticket, true, endpoint, &client_nonce, server_nonce);
    if !constant_time_eq(&server_proof, &expected) {
        return None;
    }
    let client_proof = URL_SAFE_NO_PAD.encode(wbipc_proof(
        ticket,
        false,
        endpoint,
        &client_nonce,
        server_nonce,
    ));
    send_wbipc_line(
        &mut pipe,
        &json!({ "type": "session_prove", "client_proof": client_proof }),
    )?;
    let ack = read_wbipc_line(&mut reader)?;
    if ack.get("type").and_then(Value::as_str) != Some("session_hello_ack") {
        return None;
    }

    send_wbipc_line(
        &mut pipe,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "broker/GetPipe",
            "params": { "pipe": "wb.request" },
        }),
    )?;
    let pipe_resp = read_wbipc_response(&mut reader, 1)?;
    let channel = pipe_resp.get("channel").and_then(Value::as_str)?;
    send_wbipc_line(
        &mut pipe,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": format!("{channel}/http.fetch"),
            "mode": "call",
            "params": {
                "method": "POST",
                "path": WBIPC_SUMMARY_PATH,
                "headers": {
                    "content-type": "application/json",
                    "accept": "application/json",
                },
                "body_b64": STANDARD.encode(b"{}"),
            },
        }),
    )?;
    let fetch_resp = read_wbipc_response(&mut reader, 2)?;
    let status = fetch_resp.get("status").and_then(Value::as_u64)?;
    if !(200..300).contains(&status) {
        return None;
    }
    let body_b64 = fetch_resp.get("body_b64").and_then(Value::as_str)?;
    let body_bytes = STANDARD.decode(body_b64).ok()?;
    let payload: Value = serde_json::from_slice(&body_bytes).ok()?;
    parse_workbuddy_summary_json(&payload, now_ms)
}

fn send_wbipc_line<W: std::io::Write>(writer: &mut W, frame: &Value) -> Option<()> {
    let mut bytes = serde_json::to_vec(frame).ok()?;
    bytes.push(b'\n');
    writer.write_all(&bytes).ok()?;
    writer.flush().ok()
}

fn read_wbipc_line<R: std::io::BufRead>(reader: &mut R) -> Option<Value> {
    let mut line = String::new();
    loop {
        line.clear();
        let count = reader.read_line(&mut line).ok()?;
        if count == 0 {
            return None;
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return serde_json::from_str(trimmed).ok();
        }
    }
}

fn read_wbipc_response<R: std::io::BufRead>(reader: &mut R, id: u64) -> Option<Value> {
    for _ in 0..32 {
        let frame = read_wbipc_line(reader)?;
        if frame.get("id").and_then(Value::as_u64) == Some(id) {
            if frame.get("error").is_some() {
                return None;
            }
            return frame.get("result").cloned();
        }
    }
    None
}

fn wbipc_proof(
    ticket: &str,
    server: bool,
    endpoint: &str,
    client_nonce: &str,
    server_nonce: &str,
) -> [u8; 32] {
    let domain = if server { "wbipc-s" } else { "wbipc-c" };
    let protocol = WBIPC_PROTOCOL.to_string();
    let mut message = Vec::new();
    for part in [
        domain,
        protocol.as_str(),
        endpoint,
        client_nonce,
        server_nonce,
    ] {
        let len = u32::try_from(part.len()).unwrap_or(u32::MAX);
        message.extend_from_slice(&len.to_be_bytes());
        message.extend_from_slice(part.as_bytes());
    }
    hmac_sha256(ticket.as_bytes(), &message)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0_u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36_u8; BLOCK_SIZE];
    let mut opad = [0x5c_u8; BLOCK_SIZE];
    for ((in_byte, out_byte), &key_byte) in ipad.iter_mut().zip(opad.iter_mut()).zip(&key_block) {
        *in_byte ^= key_byte;
        *out_byte ^= key_byte;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn parse_workbuddy_summary_json(payload: &Value, now_ms: i64) -> Option<AgentQuotaSummary> {
    let data = payload.get("data")?;
    let remain: f64 = data
        .get("TotalCredits")
        .and_then(|value| match value {
            Value::String(text) => text.parse::<f64>().ok(),
            Value::Number(num) => num.as_f64(),
            _ => None,
        })?;
    let mut total_cap = 0.0_f64;
    if let Some(packages) = data.get("Packages").and_then(Value::as_array) {
        for pkg in packages {
            let cap = pkg
                .get("CycleTotalCapacity")
                .and_then(Value::as_str)
                .and_then(|text| text.parse::<f64>().ok())
                .unwrap_or(0.0);
            if cap > 0.0 {
                total_cap += cap;
            }
        }
    }
    let plan = data
        .get("SubscriptionPackageName")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("WorkBuddy");
    let remain_int = round_nonneg_i64(remain);
    let remaining_pct = (total_cap > 0.0).then(|| fraction_to_pct(remain / total_cap));
    let label = remaining_pct.map_or_else(
        || format!("{remain_int}分"),
        |pct| format!("{remain_int}分 · {pct}%"),
    );
    let summary = if total_cap > 0.0 {
        format!(
            "WorkBuddy {plan} · 剩余 {remain_int} / {} 积分",
            round_nonneg_i64(total_cap)
        )
    } else {
        format!("WorkBuddy {plan} · 剩余 {remain_int} 积分")
    };
    Some(AgentQuotaSummary {
        label,
        summary,
        remaining_pct,
        reset_at: None,
        updated_at: unix_secs_to_rfc3339(now_ms / 1_000),
        status: "ok".to_owned(),
        source: Some("wbipc".to_owned()),
    })
}

fn read_workbuddy_cached_quota(now_ms: i64) -> Option<AgentQuotaSummary> {
    let home = home_dir()?;
    let path = home.join(".cc-switch").join("workbuddy_accounts.json");
    let bytes = fs::read(path).ok()?;
    let doc: Value = serde_json::from_slice(&bytes).ok()?;
    parse_workbuddy_cached_json(&doc, now_ms)
}

fn parse_workbuddy_cached_json(doc: &Value, now_ms: i64) -> Option<AgentQuotaSummary> {
    let accounts = doc.get("accounts")?.as_object()?;
    let best = accounts
        .values()
        .filter_map(|account| account.get("quota"))
        .max_by_key(|quota| quota.get("queriedAt").and_then(Value::as_i64).unwrap_or(0))?;
    let remaining = best.get("remaining").and_then(Value::as_f64)?;
    let total = best.get("total").and_then(Value::as_f64).unwrap_or(0.0);
    let queried_at = best.get("queriedAt").and_then(Value::as_i64).unwrap_or(0);
    let plan = best
        .get("planName")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("WorkBuddy");
    let remain_int = round_nonneg_i64(remaining);
    let remaining_pct = (total > 0.0).then(|| fraction_to_pct(remaining / total));
    let stale = queried_at <= 0 || now_ms.saturating_sub(queried_at) > STALE_AFTER_MS;
    let label = remaining_pct.map_or_else(
        || format!("{remain_int}分"),
        |pct| format!("{remain_int}分 · {pct}%"),
    );
    let summary = if total > 0.0 {
        format!(
            "WorkBuddy {plan} · 缓存剩余 {remain_int} / {} 积分",
            round_nonneg_i64(total)
        )
    } else {
        format!("WorkBuddy {plan} · 缓存剩余 {remain_int} 积分")
    };
    Some(AgentQuotaSummary {
        label,
        summary,
        remaining_pct,
        reset_at: None,
        updated_at: unix_secs_to_rfc3339(queried_at / 1_000),
        status: if stale { "stale" } else { "ok" }.to_owned(),
        source: Some("cc-switch-cache".to_owned()),
    })
}

async fn fetch_agy_quota() -> Option<AgentQuotaSummary> {
    let now_ms = now_unix_ms();
    let Some(bin) = find_agy_binary() else {
        return Some(unknown_quota(
            "额度未知",
            "未检测到 agy.exe CLI，请安装并登录后查看",
            now_ms,
            "agy-cli",
        ));
    };
    let output = tokio::time::timeout(
        AGY_TIMEOUT,
        tokio::task::spawn_blocking(move || run_agy_usage(&bin)),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .flatten();
    let Some(stdout) = output else {
        return Some(unknown_quota(
            "额度待登录",
            "agy CLI 未登录或 /usage 查询超时",
            now_ms,
            "agy-cli",
        ));
    };
    parse_agy_usage_json(&stdout, now_ms).or_else(|| {
        Some(unknown_quota(
            "额度待登录",
            "agy CLI 未返回有效配额数据",
            now_ms,
            "agy-cli",
        ))
    })
}

fn find_agy_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if !dir.as_os_str().is_empty() {
                candidates.push(dir.join(agy_binary_name()));
            }
        }
    }
    if let Some(local_data) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local_data).join("agy").join("bin").join("agy.exe"));
    }
    if let Some(home) = home_dir() {
        candidates.push(home.join(".local").join("bin").join(agy_binary_name()));
        candidates.push(home.join(".gemini").join("bin").join(agy_binary_name()));
    }
    candidates.into_iter().find(|path| path.is_file())
}

const fn agy_binary_name() -> &'static str {
    if cfg!(windows) { "agy.exe" } else { "agy" }
}

fn run_agy_usage(bin: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    use std::process::Stdio;

    let mut cmd = Command::new(bin);
    cmd.args(["--print", "/usage", "--output-format", "json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_GEMINI_BASE_URL");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let deadline = Instant::now() + AGY_TIMEOUT;
    loop {
        match child.try_wait().ok()? {
            Some(status) => {
                if !status.success() {
                    return None;
                }
                let mut buf = Vec::new();
                child.stdout.take()?.read_to_end(&mut buf).ok()?;
                return Some(buf);
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

fn parse_agy_usage_json(stdout: &[u8], now_ms: i64) -> Option<AgentQuotaSummary> {
    let doc: Value = serde_json::from_slice(stdout).ok()?;
    if doc.get("status").and_then(Value::as_str) != Some("SUCCESS") {
        return None;
    }
    let groups = doc.pointer("/command/data/groups")?.as_array()?;
    let mut gemini_5h = None;
    let mut gemini_weekly = None;
    let mut third_party_5h = None;
    let mut third_party_weekly = None;
    let mut min_pct: Option<u8> = None;
    let mut min_reset: Option<String> = None;

    for group in groups {
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            let Some(id) = bucket.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(fraction) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
                continue;
            };
            let pct = fraction_to_pct(fraction);
            let reset = bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .map(str::to_owned);
            match id {
                "gemini-5h" => gemini_5h = Some(pct),
                "gemini-weekly" => gemini_weekly = Some(pct),
                "3p-5h" => third_party_5h = Some(pct),
                "3p-weekly" => third_party_weekly = Some(pct),
                _ => {}
            }
            if min_pct.is_none_or(|current| pct < current) {
                min_pct = Some(pct);
                min_reset = reset;
            }
        }
    }

    let remaining_pct = min_pct?;
    let gemini_label = format_agy_group_label(gemini_5h, gemini_weekly);
    let tp_label = format_agy_group_label(third_party_5h, third_party_weekly);
    let label = match (gemini_label, tp_label) {
        (Some(g), Some(tp)) => format!("G {g} · 3P {tp}"),
        (Some(g), None) => g,
        (None, Some(tp)) => format!("3P {tp}"),
        (None, None) => format!("剩{remaining_pct}%"),
    };
    let mut parts = Vec::new();
    if let Some(p) = gemini_5h {
        parts.push(format!("Gemini 5h剩{p}%"));
    }
    if let Some(p) = gemini_weekly {
        parts.push(format!("周剩{p}%"));
    }
    if let Some(p) = third_party_5h {
        parts.push(format!("3P 5h剩{p}%"));
    }
    if let Some(p) = third_party_weekly {
        parts.push(format!("3P周剩{p}%"));
    }
    let summary = if parts.is_empty() {
        format!("Antigravity · 最低剩余 {remaining_pct}%")
    } else {
        format!("Antigravity · {}", parts.join(" · "))
    };
    Some(AgentQuotaSummary {
        label,
        summary,
        remaining_pct: Some(remaining_pct),
        reset_at: min_reset,
        updated_at: unix_secs_to_rfc3339(now_ms / 1_000),
        status: "ok".to_owned(),
        source: Some("agy-cli".to_owned()),
    })
}

fn format_agy_group_label(h5: Option<u8>, weekly: Option<u8>) -> Option<String> {
    match (h5, weekly) {
        (Some(f), Some(w)) => Some(format!("5h {f}% · 周 {w}%")),
        (Some(f), None) => Some(format!("5h {f}%")),
        (None, Some(w)) => Some(format!("周 {w}%")),
        (None, None) => None,
    }
}

fn unknown_quota(label: &str, summary: &str, now_ms: i64, source: &str) -> AgentQuotaSummary {
    AgentQuotaSummary {
        label: label.to_owned(),
        summary: summary.to_owned(),
        remaining_pct: None,
        reset_at: None,
        updated_at: unix_secs_to_rfc3339(now_ms / 1_000),
        status: "unknown".to_owned(),
        source: Some(source.to_owned()),
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn fraction_to_pct(fraction: f64) -> u8 {
    if !fraction.is_finite() {
        return 0;
    }
    (fraction.clamp(0.0, 1.0) * 100.0).round() as u8
}

#[allow(clippy::cast_possible_truncation)]
fn round_nonneg_i64(value: f64) -> i64 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    value.round().clamp(0.0, 9_000_000_000_000.0) as i64
}

fn now_unix_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}

fn unix_secs_to_rfc3339(secs: i64) -> Option<String> {
    if secs <= 0 {
        return None;
    }
    let days = secs.div_euclid(86_400);
    let day_secs = secs.rem_euclid(86_400);
    let hour = day_secs / 3_600;
    let minute = (day_secs % 3_600) / 60;
    let second = day_secs % 60;

    // Howard Hinnant's civil_from_days algorithm (UTC).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year + i64::from(month <= 2);

    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
    ))
}

pub(crate) fn spawn_quota_refresh_worker(
    registry: Arc<QuotaRegistry>,
    status: Arc<crate::agent_status::AgentStatusPublicationHandle>,
    agent_id: String,
    display_name: String,
    shutdown: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut shutdown = shutdown;
        let mut quick_retries = 0_u8;
        loop {
            let host_type = status.host_type().await;
            let quota = registry
                .quota_for(&agent_id, &display_name, host_type.as_deref())
                .await;
            let has_quota = quota.is_some();
            status.set_quota(quota).await;
            let delay = if !has_quota && host_type.is_none() && quick_retries < 4 {
                quick_retries += 1;
                Duration::from_secs(3)
            } else {
                QUOTA_TTL
            };
            let sleep = tokio::time::sleep(delay);
            tokio::select! {
                _ = shutdown.changed() => {
                    if *shutdown.borrow() {
                        return;
                    }
                }
                () = sleep => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_转换与_rfc4231_hmac_正确() {
        assert_eq!(
            unix_secs_to_rfc3339(1_796_121_108).as_deref(),
            Some("2026-12-01T10:31:48Z")
        );
        let key = [0x0b_u8; 20];
        let mac = hmac_sha256(&key, b"Hi There");
        let hex = mac.iter().fold(String::with_capacity(64), |mut acc, b| {
            use std::fmt::Write as _;
            let _ = write!(acc, "{b:02x}");
            acc
        });
        assert_eq!(
            hex,
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    #[test]
    fn 解析_codex_与_workbuddy_与_agy_配额格式() {
        let codex = json!({
            "plan_type": "plus",
            "rate_limit": {
                "primary_window": {
                    "used_percent": 41,
                    "limit_window_seconds": 18_000,
                    "reset_at": 1_796_121_108
                },
                "secondary_window": {
                    "used_percent": 1,
                    "limit_window_seconds": 604_800,
                    "reset_at": 1_796_712_123
                }
            }
        });
        let parsed_codex = parse_codex_usage_json(&codex, 1_796_110_000_000).expect("Codex valid");
        assert_eq!(parsed_codex.label, "5h 59% · 7d 99%");
        assert_eq!(parsed_codex.remaining_pct, Some(59));
        assert_eq!(parsed_codex.status, "ok");

        let wb = json!({
            "data": {
                "SubscriptionPackageName": "高级版",
                "TotalCredits": "9308.36",
                "Packages": [
                    { "CycleTotalCapacity": "4000" },
                    { "CycleTotalCapacity": "5000" },
                    { "CycleTotalCapacity": "7400" }
                ]
            }
        });
        let parsed_wb = parse_workbuddy_summary_json(&wb, 1_796_110_000_000).expect("WB valid");
        assert_eq!(parsed_wb.label, "9308分 · 57%");
        assert_eq!(parsed_wb.remaining_pct, Some(57));

        let agy_doc = json!({
            "status": "SUCCESS",
            "command": {
                "data": {
                    "groups": [{
                        "buckets": [
                            {
                                "id": "gemini-5h",
                                "remaining_fraction": 0.75,
                                "reset_time": "2026-12-01T18:00:00Z"
                            },
                            {
                                "id": "3p-5h",
                                "remaining_fraction": 0.4,
                                "reset_time": "2026-12-01T16:00:00Z"
                            }
                        ]
                    }]
                }
            }
        });
        let agy = serde_json::to_vec(&agy_doc).expect("valid json");
        let parsed_agy = parse_agy_usage_json(&agy, 1_796_110_000_000).expect("Agy valid");
        assert_eq!(parsed_agy.label, "G 5h 75% · 3P 5h 40%");
        assert_eq!(parsed_agy.remaining_pct, Some(40));

        let agy_gemini_doc = json!({
            "status": "SUCCESS",
            "command": {
                "data": {
                    "groups": [{
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "remaining_fraction": 0.679,
                                "reset_time": "2026-12-08T06:25:26Z"
                            },
                            {
                                "id": "gemini-5h",
                                "remaining_fraction": 0.718,
                                "reset_time": "2026-12-01T16:25:26Z"
                            }
                        ]
                    }]
                }
            }
        });
        let agy_gemini = serde_json::to_vec(&agy_gemini_doc).expect("valid json");
        let parsed_gemini =
            parse_agy_usage_json(&agy_gemini, 1_796_110_000_000).expect("Agy gemini valid");
        assert_eq!(parsed_gemini.label, "5h 72% · 周 68%");
        assert_eq!(parsed_gemini.remaining_pct, Some(68));
    }

    #[test]
    fn 别名与宿主类型映射优先级正确() {
        let mut config = QuotaConfigFile::default();
        config
            .aliases
            .insert("课题助手".to_owned(), "workbuddy".to_owned());
        assert_eq!(
            resolve_provider(&config, "id-1", "课题助手 #8649", None),
            Some(QuotaProvider::WorkBuddy)
        );
        assert_eq!(
            resolve_provider(&config, "id-2", "小帮手", Some("antigravity")),
            Some(QuotaProvider::Agy)
        );
        assert_eq!(
            resolve_provider(&config, "id-3", "Codex #4691", None),
            Some(QuotaProvider::Codex)
        );
    }
}
