//! Blocking HTTP client for the Komi Store backend and direct GitHub/Forgejo APIs.
//!
//! - Backend (`https://api.github-store.org/v1`): explore, feed, search, repo lookup/refresh,
//!   releases, readme, user, user repos, announcements, reviews and auth.
//! - Direct GitHub REST (`https://api.github.com`) fallback for repo/search/releases/readme/user
//!   when the backend fails with a transport, 5xx or decode error (plus 401/403/404 when signed in).
//!   A backend 429 never falls back. User tokens go to the backend as `X-GitHub-Token` and to
//!   GitHub as `Authorization: Bearer <token>`.
//! - Forgejo/Codeberg (`https://{host}/api/v1`) direct reads for repo, releases, readme and search.
//! - Streaming downloads with progress callbacks and SHA-256 verification (`sha256:<hex>`).

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

use crate::auth::{HandoffResponse, PkceTriplet, RegisterRequest, RegisterResponse, WEB_AUTH_USER_AGENT, WEB_OAUTH_REGISTER_PATH, WebOAuthStart};
use crate::deeplink::{DeepLinkDestination, parse_deep_link};
use crate::mirror;
use crate::models::*;
use crate::store::{MirrorSettings, ProxyMode, Settings, TokenStore};
use crate::translation::{TranslationResult, TranslationSettings};

/// Default user agent sent on every request.
pub const USER_AGENT: &str = "Kormi-Store/0.1 (kormi-store)";
pub const BACKEND_ORIGIN: &str = "https://api.github-store.org";
pub const WEB_ORIGIN: &str = "https://github-store.org";
pub const OFFLINE_MIRROR_BASE: &str =
    "https://raw.githubusercontent.com/komi-store/komi-store-backend-data/main";
pub const GITHUB_API_ORIGIN: &str = "https://api.github.com";
pub const GITHUB_ORIGIN: &str = "https://github.com";
pub const GITHUB_RAW_ORIGIN: &str = "https://raw.githubusercontent.com";
pub const X_GITHUB_TOKEN_HEADER: &str = "X-GitHub-Token";
pub const GITHUB_API_VERSION: &str = "2022-11-28";
/// Accept media type that makes GitHub wrap starred entries as `{starred_at, repo}`
/// (upstream `StarredRepositoryImpl.STARRED_MEDIA_TYPE`).
const STARRED_MEDIA_TYPE: &str = "application/vnd.github.star+json";
const GITHUB_JSON_ACCEPT: &str = "application/vnd.github+json";
/// Upstream `RepoPagesRepositoryImpl.PER_PAGE`.
const REPO_PAGES_PER_PAGE: u32 = 30;

/// Endpoint origins and transport knobs. Override origins in tests with a local server.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub backend_origin: String,
    pub web_origin: String,
    pub github_api_origin: String,
    pub github_origin: String,
    pub github_raw_origin: String,
    /// Scheme used for Forgejo hosts (`https` in production; `http` for local forge tests).
    pub forgejo_scheme: String,
    /// Optional proxy URL (`http://host:port`, `http://user:pass@host:port`, `socks5://host:port`).
    pub proxy: Option<String>,
    /// When false, backend calls fail fast with a `Network` error (useful for "direct GitHub only").
    pub backend_enabled: bool,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
    pub request_timeout: Duration,
    /// Per-request timeout for backend calls.
    pub backend_timeout: Duration,
    /// Overall timeout for one download.
    pub download_timeout: Duration,
}

impl Default for ClientConfig {
    fn default() -> Self {
        ClientConfig {
            backend_origin: BACKEND_ORIGIN.to_string(),
            web_origin: WEB_ORIGIN.to_string(),
            github_api_origin: GITHUB_API_ORIGIN.to_string(),
            github_origin: GITHUB_ORIGIN.to_string(),
            github_raw_origin: GITHUB_RAW_ORIGIN.to_string(),
            forgejo_scheme: "https".to_string(),
            proxy: None,
            backend_enabled: true,
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(30),
            request_timeout: Duration::from_secs(30),
            backend_timeout: Duration::from_secs(15),
            download_timeout: Duration::from_secs(30 * 60),
        }
    }
}

impl ClientConfig {
    /// Applies the proxy URL from `Settings` (None clears it). `ProxyMode::System` is resolved
    /// against the current user's Windows WinINET proxy. Mirror templates and install
    /// preferences in `Settings` are consumed by the caller when choosing download URLs/assets
    /// (see [`KormiClient::download_asset_with_mirror`]).
    pub fn apply_settings(&mut self, settings: &Settings) {
        self.proxy = settings.effective_proxy_url();
    }
}

#[derive(Default)]
struct TokenState {
    github: Option<String>,
    hosts: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
enum RequestBody<'a> {
    None,
    Json(&'a [u8]),
    Form(&'a str),
}

#[derive(Debug)]
struct RawResponse {
    status: u16,
    body: String,
    rate_limit: Option<RateLimit>,
    retry_after_secs: Option<u64>,
    oauth_scopes: Vec<String>,
}

/// Progress callback payload for downloads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded: u64,
    pub total: Option<u64>,
}

/// Options for [`KormiClient::download_to_file`].
#[derive(Debug, Clone, Default)]
pub struct DownloadOptions {
    /// Optional expected digest, `sha256:<hex>` (bare 64-char hex is accepted too).
    pub expected_digest: Option<String>,
    /// Attach stored tokens for GitHub hosts (and a stored per-host Forgejo token for the URL host).
    pub attach_tokens: bool,
    /// Overrides `ClientConfig::download_timeout` for this transfer.
    pub timeout: Option<Duration>,
    /// Cooperative cancellation flag polled between chunks; when set the transfer stops, the
    /// temporary file is removed and an error is returned without touching the destination.
    pub cancel: Option<Arc<AtomicBool>>,
}

impl DownloadOptions {
    pub fn with_digest(digest: impl Into<String>) -> Self {
        DownloadOptions {
            expected_digest: Some(digest.into()),
            attach_tokens: true,
            ..Default::default()
        }
    }
}

/// Result of a completed download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub path: PathBuf,
    pub bytes: u64,
    /// Lowercase hex SHA-256 of the downloaded bytes.
    pub sha256: String,
    /// True when an expected digest was supplied and matched.
    pub digest_verified: bool,
}

fn trim_token(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

fn encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn build_query(params: &[(&str, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", encode_component(k), encode_component(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn build_url(base: &str, path: &str, params: &[(&str, String)]) -> String {
    let base = base.trim_end_matches('/');
    let path = path.trim_start_matches('/');
    // An empty base means `path` is already an absolute URL; don't glue a stray `/` in front.
    let mut url = if base.is_empty() {
        path.to_string()
    } else {
        format!("{base}/{path}")
    };
    if !params.is_empty() {
        url.push('?');
        url.push_str(&build_query(params));
    }
    url
}

/// GitHub hosts allowed to receive the bearer token on direct GitHub API requests.
const GITHUB_AUTH_HOSTS: [&str; 3] = ["api.github.com", "github.com", "uploads.github.com"];

/// Rejects absolute and protocol-relative URLs for GitHub API requests: callers must pass a
/// path relative to `ClientConfig::github_api_origin`, so a crafted path can never steer the
/// bearer token to another host.
fn validate_github_api_path(path: &str) -> Result<(), KormiError> {
    let trimmed = path.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || trimmed.starts_with("//")
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with("\\/")
    {
        return Err(KormiError::InvalidInput(format!(
            "GitHub API request path must be relative, got absolute URL: {path}"
        )));
    }
    Ok(())
}

/// True when `host` may receive the GitHub bearer token: `api.github.com`, `github.com`,
/// `uploads.github.com`, or the host of the configured `github_api_origin` (local mock servers
/// in tests, GitHub Enterprise-style overrides, and the default `api.github.com`).
fn github_auth_allowed(host: &str, github_api_origin: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    GITHUB_AUTH_HOSTS.contains(&host.as_str())
        || url_host(github_api_origin).is_some_and(|origin_host| origin_host == host)
}

/// Extracts the lowercase host from an absolute http(s) URL.
pub fn url_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next()?
    } else {
        host_port.split(':').next()?
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_ascii_lowercase())
    }
}

fn parse_retry_after_body(body: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let obj = value.as_object()?;
    for key in ["retry_after", "retryAfter"] {
        match obj.get(key) {
            Some(serde_json::Value::Number(n)) => {
                if let Some(v) = n.as_u64() {
                    return Some(v);
                }
                if let Some(f) = n.as_f64() {
                    if f >= 0.0 {
                        return Some(f.ceil() as u64);
                    }
                }
            }
            Some(serde_json::Value::String(s)) => {
                if let Ok(v) = s.trim().parse::<u64>() {
                    return Some(v);
                }
            }
            _ => {}
        }
    }
    None
}

/// Pulls `error` code and a human message from a backend/API error body (best effort).
fn parse_error_body(body: &str) -> (Option<String>, Option<String>) {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(obj) = value.as_object() {
            let code = match obj.get("error") {
                Some(serde_json::Value::String(s)) => Some(s.clone()),
                Some(serde_json::Value::Object(inner)) => inner
                    .get("code")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .or_else(|| Some("error".to_string())),
                _ => obj
                    .get("code")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
            };
            let message = obj
                .get("message")
                .and_then(|v| v.as_str())
                .or_else(|| obj.get("error_description").and_then(|v| v.as_str()))
                .or_else(|| obj.get("detail").and_then(|v| v.as_str()))
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            return (code, message);
        }
    }
    let short: String = trimmed.chars().take(200).collect();
    (None, Some(short))
}

fn parse_rate_limit_headers(resp: &ureq::Response, source: RateLimitSource) -> Option<RateLimit> {
    let limit = resp
        .header("X-RateLimit-Limit")
        .and_then(|v| v.trim().parse::<u32>().ok());
    let remaining = resp
        .header("X-RateLimit-Remaining")
        .and_then(|v| v.trim().parse::<u32>().ok());
    let reset = resp
        .header("X-RateLimit-Reset")
        .and_then(|v| v.trim().parse::<u64>().ok());
    let retry_after = resp
        .header("Retry-After")
        .and_then(|v| v.trim().parse::<u64>().ok());
    let resource = resp
        .header("X-RateLimit-Resource")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if limit.is_none() && remaining.is_none() && reset.is_none() && retry_after.is_none() && resource.is_none() {
        return None;
    }
    Some(RateLimit {
        source,
        limit,
        remaining,
        reset_epoch_secs: reset,
        retry_after_secs: retry_after,
        resource,
        error_code: None,
    })
}

fn parse_oauth_scopes(resp: &ureq::Response) -> Vec<String> {
    resp.header("X-OAuth-Scopes")
        .map(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn status_error_from(resp: &RawResponse, source: RateLimitSource) -> KormiError {
    let (code, message) = parse_error_body(&resp.body);
    if resp.status == 429 {
        let mut info = resp.rate_limit.clone().unwrap_or(RateLimit {
            source,
            ..Default::default()
        });
        info.source = source;
        if info.retry_after_secs.is_none() {
            info.retry_after_secs = resp.retry_after_secs;
        }
        if info.error_code.is_none() {
            info.error_code = code.clone();
        }
        return KormiError::RateLimited(info);
    }
    if resp.status == 403 {
        if let Some(mut info) = resp.rate_limit.clone() {
            if info.remaining == Some(0) {
                info.source = source;
                if info.retry_after_secs.is_none() {
                    info.retry_after_secs = resp.retry_after_secs;
                }
                return KormiError::RateLimited(info);
            }
        }
    }
    KormiError::Http {
        status: resp.status,
        code,
        message: message.unwrap_or_default(),
        retry_after_secs: resp.retry_after_secs,
    }
}

fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

fn build_agent(cfg: &ClientConfig) -> Result<ureq::Agent, KormiError> {
    let mut builder = ureq::AgentBuilder::new()
        .user_agent(USER_AGENT)
        .timeout_connect(cfg.connect_timeout)
        .timeout_read(cfg.read_timeout)
        .timeout_write(cfg.write_timeout)
        .timeout(cfg.request_timeout)
        .redirects(10)
        .redirect_auth_headers(ureq::RedirectAuthHeaders::SameHost);
    if let Some(proxy) = cfg.proxy.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
        let parsed = ureq::Proxy::new(proxy)
            .map_err(|e| KormiError::InvalidInput(format!("invalid proxy URL: {e}")))?;
        builder = builder.proxy(parsed);
    }
    Ok(builder.build())
}

fn forgejo_host(source_host: Option<&str>) -> Option<String> {
    let host = normalize_host(source_host?);
    if host.is_empty() || host == "github.com" {
        None
    } else {
        Some(host)
    }
}

fn sort_releases(mut releases: Vec<Release>) -> Vec<Release> {
    releases.retain(|r| !r.draft);
    releases.sort_by(|a, b| {
        let ka = a.published_or_created().unwrap_or("");
        let kb = b.published_or_created().unwrap_or("");
        kb.cmp(ka)
    });
    releases
}

/// Blocking Komi API client. Cheap to share behind an `Arc`; all methods take `&self`.
pub struct KormiClient {
    config: RwLock<ClientConfig>,
    agent: RwLock<ureq::Agent>,
    /// Direct (proxy-less) agent used for hosts on the active system proxy bypass list.
    direct_agent: RwLock<Option<ureq::Agent>>,
    /// Host patterns bypassing the active system proxy.
    bypass: RwLock<Vec<String>>,
    tokens: RwLock<TokenState>,
    rate_limit: Mutex<Option<RateLimit>>,
}

impl std::fmt::Debug for KormiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cfg = self.config();
        f.debug_struct("KormiClient")
            .field("backend_origin", &cfg.backend_origin)
            .field("github_api_origin", &cfg.github_api_origin)
            .field("proxy_configured", &cfg.proxy.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for KormiClient {
    fn default() -> Self {
        KormiClient::new()
    }
}

impl KormiClient {
    /// Client with default origins and timeouts.
    pub fn new() -> Self {
        match Self::with_config(ClientConfig::default()) {
            Ok(client) => client,
            Err(_) => {
                // The default config has no proxy, so this branch is unreachable in practice.
                let agent = ureq::AgentBuilder::new().user_agent(USER_AGENT).build();
                KormiClient {
                    config: RwLock::new(ClientConfig::default()),
                    agent: RwLock::new(agent),
                    direct_agent: RwLock::new(None),
                    bypass: RwLock::new(Vec::new()),
                    tokens: RwLock::new(TokenState::default()),
                    rate_limit: Mutex::new(None),
                }
            }
        }
    }

    /// Client with custom origins/timeouts/proxy. Fails only on an invalid proxy URL.
    pub fn with_config(config: ClientConfig) -> Result<Self, KormiError> {
        let agent = build_agent(&config)?;
        Ok(KormiClient {
            config: RwLock::new(config),
            agent: RwLock::new(agent),
            direct_agent: RwLock::new(None),
            bypass: RwLock::new(Vec::new()),
            tokens: RwLock::new(TokenState::default()),
            rate_limit: Mutex::new(None),
        })
    }

    pub fn config(&self) -> ClientConfig {
        self.config.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Changes the proxy URL (None clears it) and rebuilds the HTTP agent. Clears any system
    /// proxy bypass list installed by [`KormiClient::apply_settings`].
    pub fn set_proxy(&self, proxy: Option<&str>) -> Result<(), KormiError> {
        let mut cfg = self.config();
        cfg.proxy = trim_token(proxy);
        let agent = build_agent(&cfg)?;
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = cfg;
        *self.agent.write().unwrap_or_else(|e| e.into_inner()) = agent;
        *self.direct_agent.write().unwrap_or_else(|e| e.into_inner()) = None;
        self.bypass.write().unwrap_or_else(|e| e.into_inner()).clear();
        Ok(())
    }

    /// Applies the proxy from `Settings` and rebuilds the HTTP agent(s).
    ///
    /// For `ProxyMode::System` the current user's Windows WinINET proxy is read (including the
    /// `ProxyOverride` bypass list: bypassed hosts use a direct agent). Explicit modes behave
    /// like [`KormiClient::set_proxy`]. Returns an error only when the resolved proxy URL is
    /// invalid. Callers that need mirror rewriting pass `settings.mirror` to
    /// [`KormiClient::download_asset_with_mirror`].
    pub fn apply_settings(&self, settings: &Settings) -> Result<(), KormiError> {
        let mut cfg = self.config();
        let mut bypass = Vec::new();
        let mut direct_agent = None;
        cfg.proxy = match settings.proxy.mode {
            ProxyMode::System => match crate::system_proxy::system_proxy() {
                Some(system) => {
                    bypass = system.bypass.clone();
                    if !bypass.is_empty() {
                        let mut direct_cfg = cfg.clone();
                        direct_cfg.proxy = None;
                        direct_agent = Some(build_agent(&direct_cfg)?);
                    }
                    system.proxy_url()
                }
                None => None,
            },
            _ => settings.proxy.to_url(),
        };
        let agent = build_agent(&cfg)?;
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = cfg;
        *self.agent.write().unwrap_or_else(|e| e.into_inner()) = agent;
        *self.direct_agent.write().unwrap_or_else(|e| e.into_inner()) = direct_agent;
        *self.bypass.write().unwrap_or_else(|e| e.into_inner()) = bypass;
        Ok(())
    }

    fn agent_for(&self, url: &str) -> ureq::Agent {
        if let Some(direct) = self.direct_agent.read().unwrap_or_else(|e| e.into_inner()).clone()
            && let Some(host) = url_host(url)
        {
            let bypass = self.bypass.read().unwrap_or_else(|e| e.into_inner());
            if crate::system_proxy::should_bypass(&host, &bypass) {
                return direct;
            }
        }
        self.agent.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Sets (or clears) the GitHub token used for `X-GitHub-Token` on backend calls and
    /// `Authorization: Bearer` on direct GitHub calls.
    pub fn set_github_token(&self, token: Option<&str>) {
        self.tokens.write().unwrap_or_else(|e| e.into_inner()).github = trim_token(token);
    }

    pub fn github_token(&self) -> Option<String> {
        self.tokens.read().unwrap_or_else(|e| e.into_inner()).github.clone()
    }

    /// Saves a per-host Forgejo token (sent as `Authorization: token <pat>` to that host only).
    pub fn set_host_token(&self, host: &str, token: Option<&str>) {
        let host = normalize_host(host);
        if host.is_empty() {
            return;
        }
        let mut state = self.tokens.write().unwrap_or_else(|e| e.into_inner());
        match trim_token(token) {
            Some(t) => {
                state.hosts.insert(host, t);
            }
            None => {
                state.hosts.remove(&host);
            }
        }
    }

    pub fn host_token(&self, host: &str) -> Option<String> {
        let host = normalize_host(host);
        self.tokens.read().unwrap_or_else(|e| e.into_inner()).hosts.get(&host).cloned()
    }

    /// Loads the GitHub token and all per-host tokens from a `TokenStore`.
    pub fn load_tokens(&self, store: &dyn TokenStore) {
        self.set_github_token(store.load().as_ref().and_then(|t| t.access_token_trimmed()).map(str::to_string).as_deref());
        let mut state = self.tokens.write().unwrap_or_else(|e| e.into_inner());
        state.hosts.clear();
        for (host, token) in store.host_tokens() {
            if let Some(t) = token.access_token_trimmed() {
                state.hosts.insert(normalize_host(&host), t.to_string());
            }
        }
    }

    /// Most recent rate limit reading seen on any response (headers or 429 body).
    pub fn last_rate_limit(&self) -> Option<RateLimit> {
        self.rate_limit.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn clear_rate_limit(&self) {
        *self.rate_limit.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    // -----------------------------------------------------------------------
    // external POST helpers for translation providers (same proxy/agent, no
    // Komi rate-limit bookkeeping)
    // -----------------------------------------------------------------------

    fn external_send(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        content_type: &str,
        body: &[u8],
    ) -> Result<(u16, String), KormiError> {
        let agent = self.agent_for(url);
        let mut req = agent
            .post(url)
            .set("Content-Type", content_type)
            .timeout(self.config().request_timeout);
        for (name, value) in headers {
            req = req.set(name, value);
        }
        let result = req.send_bytes(body);
        let resp = match result {
            Ok(resp) => resp,
            Err(ureq::Error::Status(_, resp)) => resp,
            Err(ureq::Error::Transport(err)) => return Err(KormiError::Network(err.to_string())),
        };
        let status = resp.status();
        let text = resp
            .into_string()
            .map_err(|e| KormiError::Network(format!("reading response body: {e}")))?;
        Ok((status, text))
    }

    pub(crate) fn external_post_form(
        &self,
        url: &str,
        form_body: &str,
        headers: &[(&str, &str)],
    ) -> Result<(u16, String), KormiError> {
        self.external_send(url, headers, "application/x-www-form-urlencoded", form_body.as_bytes())
    }

    pub(crate) fn external_post_json(
        &self,
        url: &str,
        json_body: &[u8],
        headers: &[(&str, &str)],
    ) -> Result<(u16, String), KormiError> {
        self.external_send(url, headers, "application/json", json_body)
    }

    // -----------------------------------------------------------------------
    // transport core
    // -----------------------------------------------------------------------

    fn execute(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: RequestBody<'_>,
        timeout: Option<Duration>,
        source: RateLimitSource,
    ) -> Result<RawResponse, KormiError> {
        let agent = self.agent_for(url);
        let mut req = agent.request(method, url);
        for (name, value) in headers {
            req = req.set(name, value);
        }
        if let Some(timeout) = timeout {
            req = req.timeout(timeout);
        }
        let result = match body {
            RequestBody::None => req.call(),
            RequestBody::Json(bytes) => req
                .set("Content-Type", "application/json")
                .send_bytes(bytes),
            RequestBody::Form(text) => req
                .set("Content-Type", "application/x-www-form-urlencoded")
                .send_bytes(text.as_bytes()),
        };
        let resp = match result {
            Ok(resp) => resp,
            Err(ureq::Error::Status(_, resp)) => resp,
            Err(ureq::Error::Transport(err)) => return Err(KormiError::Network(err.to_string())),
        };
        let status = resp.status();
        let mut rate_limit = parse_rate_limit_headers(&resp, source);
        let retry_after_header = resp
            .header("Retry-After")
            .and_then(|v| v.trim().parse::<u64>().ok());
        let oauth_scopes = parse_oauth_scopes(&resp);
        let body_text = resp
            .into_string()
            .map_err(|e| KormiError::Network(format!("reading response body: {e}")))?;
        let mut retry_after_secs = retry_after_header;
        if status == 429 {
            let body_retry = parse_retry_after_body(&body_text);
            let (code, _) = parse_error_body(&body_text);
            if body_retry.is_some() || code.is_some() {
                let entry = rate_limit.get_or_insert_with(|| RateLimit {
                    source,
                    ..Default::default()
                });
                if let Some(body_retry) = body_retry {
                    // Upstream prefers the body's retry_after over the header.
                    entry.retry_after_secs = Some(body_retry);
                    retry_after_secs = Some(body_retry);
                }
                if entry.error_code.is_none() {
                    entry.error_code = code;
                }
            }
        }
        if let Some(info) = &rate_limit {
            *self.rate_limit.lock().unwrap_or_else(|e| e.into_inner()) = Some(info.clone());
        } else if status == 429 {
            let info = RateLimit {
                source,
                retry_after_secs,
                error_code: parse_error_body(&body_text).0,
                ..Default::default()
            };
            *self.rate_limit.lock().unwrap_or_else(|e| e.into_inner()) = Some(info.clone());
            rate_limit = Some(info);
        }
        Ok(RawResponse {
            status,
            body: body_text,
            rate_limit,
            retry_after_secs,
            oauth_scopes,
        })
    }

    fn decode<T: DeserializeOwned>(resp: RawResponse, source: RateLimitSource) -> Result<T, KormiError> {
        if is_success(resp.status) {
            serde_json::from_str::<T>(&resp.body)
                .map_err(|e| KormiError::Decode(format!("{e} (body starts: {})", preview(&resp.body))))
        } else {
            Err(status_error_from(&resp, source))
        }
    }

    fn backend_request(
        &self,
        method: &str,
        path: &str,
        params: &[(&str, String)],
        with_user_token: bool,
        body: RequestBody<'_>,
        timeout: Option<Duration>,
    ) -> Result<RawResponse, KormiError> {
        let cfg = self.config();
        if !cfg.backend_enabled {
            return Err(KormiError::Network("backend disabled".to_string()));
        }
        let url = build_url(&format!("{}/v1", cfg.backend_origin.trim_end_matches('/')), path, params);
        let token = if with_user_token { self.github_token() } else { None };
        let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
        if let Some(token) = token.as_deref() {
            headers.push((X_GITHUB_TOKEN_HEADER, token));
        }
        self.execute(
            method,
            &url,
            &headers,
            body,
            Some(timeout.unwrap_or(cfg.backend_timeout)),
            RateLimitSource::Backend,
        )
    }

    fn backend_json<T: DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, String)],
        with_user_token: bool,
        timeout: Option<Duration>,
    ) -> Result<T, KormiError> {
        let resp = self.backend_request("GET", path, params, with_user_token, RequestBody::None, timeout)?;
        Self::decode(resp, RateLimitSource::Backend)
    }

    fn github_request(
        &self,
        method: &str,
        path: &str,
        params: &[(&str, String)],
        accept: &str,
        body: RequestBody<'_>,
        zero_content_length: bool,
    ) -> Result<RawResponse, KormiError> {
        let cfg = self.config();
        validate_github_api_path(path)?;
        let origin = cfg.github_api_origin.trim_end_matches('/');
        let url = build_url(origin, path, params);
        let token = self.github_token();
        let auth = token
            .as_deref()
            .filter(|_| url_host(&url).is_some_and(|host| github_auth_allowed(&host, origin)))
            .map(|t| format!("Bearer {t}"));
        let mut headers: Vec<(&str, &str)> = vec![
            ("Accept", accept),
            ("X-GitHub-Api-Version", GITHUB_API_VERSION),
        ];
        if let Some(auth) = auth.as_deref() {
            headers.push(("Authorization", auth));
        }
        if zero_content_length {
            headers.push(("Content-Length", "0"));
        }
        self.execute(
            method,
            &url,
            &headers,
            body,
            Some(cfg.request_timeout),
            RateLimitSource::GitHub,
        )
    }

    fn github_get(&self, path: &str, params: &[(&str, String)]) -> Result<RawResponse, KormiError> {
        self.github_request("GET", path, params, GITHUB_JSON_ACCEPT, RequestBody::None, false)
    }

    fn github_json<T: DeserializeOwned>(&self, path: &str, params: &[(&str, String)]) -> Result<T, KormiError> {
        let resp = self.github_get(path, params)?;
        Self::decode(resp, RateLimitSource::GitHub)
    }

    fn fetch_text(&self, url: &str, accept: &str, timeout: Option<Duration>) -> Result<String, KormiError> {
        let headers: Vec<(&str, &str)> = if accept.is_empty() {
            Vec::new()
        } else {
            vec![("Accept", accept)]
        };
        let resp = self.execute(
            "GET",
            url,
            &headers,
            RequestBody::None,
            timeout.or(Some(self.config().request_timeout)),
            RateLimitSource::GitHub,
        )?;
        if is_success(resp.status) {
            Ok(resp.body)
        } else {
            Err(status_error_from(&resp, RateLimitSource::GitHub))
        }
    }

    fn forgejo_get(
        &self,
        host: &str,
        path: &str,
        params: &[(&str, String)],
        accept: &str,
    ) -> Result<RawResponse, KormiError> {
        let cfg = self.config();
        let host = normalize_host(host);
        let base = format!(
            "{}://{}/api/v1",
            cfg.forgejo_scheme.trim_end_matches("://"),
            host
        );
        let url = build_url(&base, path, params);
        let token = self.host_token(&host);
        let auth = token.as_deref().map(|t| format!("token {t}"));
        let mut headers: Vec<(&str, &str)> = vec![("Accept", accept)];
        if let Some(auth) = auth.as_deref() {
            headers.push(("Authorization", auth));
        }
        self.execute(
            "GET",
            &url,
            &headers,
            RequestBody::None,
            Some(cfg.request_timeout),
            RateLimitSource::Forgejo,
        )
    }

    fn forgejo_json<T: DeserializeOwned>(
        &self,
        host: &str,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<T, KormiError> {
        let resp = self.forgejo_get(host, path, params, "application/json")?;
        Self::decode(resp, RateLimitSource::Forgejo)
    }

    // -----------------------------------------------------------------------
    // backend: discovery
    // -----------------------------------------------------------------------

    /// `GET /v1/search/explore?q=&platform=&page=` (backend only; the upstream caller has no
    /// direct-GitHub fallback for explore).
    pub fn explore(&self, query: &str, platform: DiscoveryPlatform, page: u32) -> Result<ExplorePage, KormiError> {
        let mut params: Vec<(&str, String)> = vec![("q", query.trim().to_string())];
        if let Some(slug) = platform.api_slug() {
            params.push(("platform", slug.to_string()));
        }
        params.push(("page", page.max(1).to_string()));
        let raw: BackendExploreResponse = self.backend_json("search/explore", &params, true, Some(self.config().request_timeout))?;
        Ok(ExplorePage {
            repos: raw.items.iter().map(BackendRepo::to_summary).collect(),
            page: raw.page.max(1),
            has_more: raw.has_more,
        })
    }

    /// `GET /v1/feed?platform=&page=&limit=20`. iOS is rejected by the backend, so requesting it
    /// returns `InvalidInput` without a network call.
    pub fn get_feed(&self, platform: DiscoveryPlatform, page: u32) -> Result<FeedPage, KormiError> {
        if platform == DiscoveryPlatform::Ios {
            return Err(KormiError::InvalidInput(
                "the backend feed does not support the ios platform".to_string(),
            ));
        }
        let mut params: Vec<(&str, String)> = Vec::new();
        if let Some(slug) = platform.api_slug() {
            params.push(("platform", slug.to_string()));
        }
        params.push(("page", page.max(1).to_string()));
        params.push(("limit", "20".to_string()));
        let raw: BackendFeedResponse = self.backend_json("feed", &params, false, Some(self.config().request_timeout))?;
        Ok(FeedPage {
            items: raw.items.iter().map(BackendRepo::to_summary).collect(),
            page: if raw.page == 0 { page.max(1) } else { raw.page },
            has_more: raw.has_more,
            generated_at: raw.generated_at,
            rotation: raw.rotation,
        })
    }

    /// `GET /v1/categories/{slug}/{platform}`. `All` merges the four desktop/mobile platform lists
    /// by repo id (union of platforms, max scores), like upstream `fetchAllPlatformsFromBackend`.
    pub fn get_category(&self, category: HomeCategory, platform: DiscoveryPlatform) -> Result<Vec<RepoSummary>, KormiError> {
        let slug = category.api_slug();
        if platform == DiscoveryPlatform::Ios {
            return Err(KormiError::InvalidInput("categories do not list ios".to_string()));
        }
        if platform == DiscoveryPlatform::All {
            let mut all: Vec<RepoSummary> = Vec::new();
            for p in [
                DiscoveryPlatform::Android,
                DiscoveryPlatform::Windows,
                DiscoveryPlatform::Macos,
                DiscoveryPlatform::Linux,
            ] {
                let mut repos = self.get_category(category, p)?;
                all.append(&mut repos);
            }
            return Ok(merge_category_repos(all));
        }
        let platform_slug = platform.api_slug().unwrap_or("windows");
        let raw: Vec<BackendRepo> = self.backend_json(&format!("categories/{slug}/{platform_slug}"), &[], false, None)?;
        Ok(raw.iter().map(BackendRepo::to_summary).collect())
    }

    /// `GET /v1/topics/{slug}/{platform}`. `All` merges the four platform lists by repo id.
    pub fn get_topic(&self, topic: TopicCategory, platform: DiscoveryPlatform) -> Result<Vec<RepoSummary>, KormiError> {
        let slug = topic.api_slug();
        if platform == DiscoveryPlatform::Ios {
            return Err(KormiError::InvalidInput("topics do not list ios".to_string()));
        }
        if platform == DiscoveryPlatform::All {
            let mut all: Vec<RepoSummary> = Vec::new();
            for p in [
                DiscoveryPlatform::Android,
                DiscoveryPlatform::Windows,
                DiscoveryPlatform::Macos,
                DiscoveryPlatform::Linux,
            ] {
                let mut repos = self.get_topic(topic, p)?;
                all.append(&mut repos);
            }
            return Ok(merge_topic_repos(all));
        }
        let platform_slug = platform.api_slug().unwrap_or("windows");
        let raw: Vec<BackendRepo> = self.backend_json(&format!("topics/{slug}/{platform_slug}"), &[], false, None)?;
        Ok(raw.iter().map(BackendRepo::to_summary).collect())
    }

    /// `GET /v1/announcements`.
    pub fn get_announcements(&self) -> Result<AnnouncementsResponse, KormiError> {
        self.backend_json("announcements", &[], false, None)
    }

    // -----------------------------------------------------------------------
    // search
    // -----------------------------------------------------------------------

    /// Backend-first search with direct-GitHub fallback (or direct Forgejo search).
    ///
    /// Backend `/v1/search` is skipped for a blank query, `SortBy::MostForks` and iOS (as upstream);
    /// it sends `q`, `optional platform`, `optional sort`, `limit` (default 20) and `offset`.
    /// Failed backend calls fall back to GitHub when [`KormiError::allows_github_fallback`] says so;
    /// 429 never falls back. The GitHub search uses `"<query>" in:name,description archived:false
    /// fork:true`, plus ` language:<lang>` and `sort`/`order`, 100 per page.
    pub fn search(&self, request: &SearchRequest) -> Result<SearchResult, KormiError> {
        if let SearchSource::Forgejo(host) = &request.source {
            return self.forgejo_search(host, &request.query, request.page, 100);
        }
        let cfg = self.config();
        let query = request.query.trim();
        let page = request.page.max(1);
        let page_size = request.page_size.clamp(1, 100);
        let backend_eligible = cfg.backend_enabled
            && !query.is_empty()
            && request.sort != SortBy::MostForks
            && request.platform != DiscoveryPlatform::Ios;
        if backend_eligible {
            let signed_in = self.github_token().is_some();
            let offset = (page - 1).saturating_mul(page_size);
            let mut params: Vec<(&str, String)> = vec![
                ("q", query.to_string()),
                ("limit", page_size.to_string()),
                ("offset", offset.to_string()),
            ];
            if let Some(slug) = request.platform.api_slug() {
                params.push(("platform", slug.to_string()));
            }
            if let Some(sort) = request.sort.backend_sort() {
                params.push(("sort", sort.to_string()));
            }
            match self.backend_json::<BackendSearchResponse>("search", &params, true, None) {
                Ok(raw) => {
                    let items: Vec<RepoSummary> = raw.items.iter().map(BackendRepo::to_summary).collect();
                    let fetched = offset.saturating_add(items.len() as u32);
                    return Ok(SearchResult {
                        has_more: fetched < raw.total_hits,
                        total_count: Some(raw.total_hits),
                        passthrough_attempted: raw.passthrough_attempted,
                        items,
                        page,
                        origin: SearchOrigin::Backend,
                        source_host: None,
                    });
                }
                Err(err) => {
                    if !err.allows_github_fallback(signed_in) {
                        return Err(err);
                    }
                }
            }
        }
        self.github_search(request)
    }

    fn github_search(&self, request: &SearchRequest) -> Result<SearchResult, KormiError> {
        let clean = request.query.trim().replace('"', "");
        let core = if clean.is_empty() {
            "stars:>100".to_string()
        } else {
            format!("\"{clean}\"")
        };
        let mut q = format!("{core} in:name,description archived:false fork:true");
        if let Some(lang) = request.language.as_deref().map(str::trim).filter(|l| !l.is_empty()) {
            q.push_str(&format!(" language:{lang}"));
        }
        let page = request.page.max(1);
        let per_page = 100u32;
        let mut params: Vec<(&str, String)> = vec![
            ("q", q),
            ("per_page", per_page.to_string()),
            ("page", page.to_string()),
        ];
        if let Some(sort) = request.sort.github_sort() {
            params.push(("sort", sort.to_string()));
            params.push(("order", request.order.github_param().to_string()));
        }
        let raw: GithubSearchResponse = self.github_json("search/repositories", &params)?;
        let items: Vec<RepoSummary> = raw.items.iter().map(GithubRepo::to_summary).collect();
        Ok(SearchResult {
            has_more: page.saturating_mul(per_page) < raw.total_count && !raw.items.is_empty(),
            total_count: Some(raw.total_count),
            passthrough_attempted: None,
            items,
            page,
            origin: SearchOrigin::GitHub,
            source_host: None,
        })
    }

    /// Direct Forgejo search: `GET /api/v1/repos/search?q=&page=&limit=`.
    pub fn forgejo_search(&self, host: &str, query: &str, page: u32, limit: u32) -> Result<SearchResult, KormiError> {
        let host = normalize_host(host);
        let limit = limit.clamp(1, 100);
        let page = page.max(1);
        let params: Vec<(&str, String)> = vec![
            ("q", query.trim().to_string()),
            ("page", page.to_string()),
            ("limit", limit.to_string()),
        ];
        let raw: ForgejoSearchResponse = self.forgejo_json(&host, "repos/search", &params)?;
        let items: Vec<RepoSummary> = raw.data.iter().map(|r| r.to_summary(&host)).collect();
        Ok(SearchResult {
            has_more: items.len() as u32 >= limit,
            total_count: None,
            passthrough_attempted: None,
            items,
            page,
            origin: SearchOrigin::Forgejo,
            source_host: Some(host),
        })
    }

    // -----------------------------------------------------------------------
    // direct GitHub
    // -----------------------------------------------------------------------

    /// Direct GitHub `GET /repos/{owner}/{name}` mapped to a summary.
    pub fn github_repo(&self, owner: &str, name: &str) -> Result<RepoSummary, KormiError> {
        let raw: GithubRepo = self.github_json(
            &format!("repos/{}/{}", encode_component(owner), encode_component(name)),
            &[],
        )?;
        Ok(raw.to_summary())
    }

    /// Direct GitHub `GET /repositories/{id}`.
    pub fn github_repo_by_id(&self, id: i64) -> Result<RepoSummary, KormiError> {
        let raw: GithubRepo = self.github_json(&format!("repositories/{id}"), &[])?;
        Ok(raw.to_summary())
    }

    /// Direct GitHub `GET /repos/{owner}/{name}/releases?per_page=`.
    pub fn github_releases(&self, owner: &str, name: &str, per_page: u32) -> Result<Vec<Release>, KormiError> {
        let params: Vec<(&str, String)> = vec![("per_page", per_page.clamp(1, 100).to_string())];
        self.github_json(
            &format!("repos/{}/{}/releases", encode_component(owner), encode_component(name)),
            &params,
        )
    }

    /// Direct GitHub `GET /repos/{owner}/{name}/readme`, base64-decoded.
    pub fn github_readme(&self, owner: &str, name: &str) -> Result<ReadmeDocument, KormiError> {
        let raw: ReadmeFile = self.github_json(
            &format!("repos/{}/{}/readme", encode_component(owner), encode_component(name)),
            &[],
        )?;
        raw.decode("README.md", false)
    }

    /// Direct GitHub `GET /users/{username}`.
    pub fn github_user(&self, username: &str) -> Result<UserProfile, KormiError> {
        self.github_json(&format!("users/{}", encode_component(username)), &[])
    }

    /// Direct GitHub `GET /users/{username}/repos?page=&per_page=&sort=&type=`.
    pub fn github_user_repos(
        &self,
        username: &str,
        page: u32,
        per_page: u32,
        sort: Option<&str>,
        repo_type: Option<&str>,
    ) -> Result<Vec<RepoSummary>, KormiError> {
        let mut params: Vec<(&str, String)> = vec![
            ("page", page.max(1).to_string()),
            ("per_page", per_page.clamp(1, 100).to_string()),
        ];
        if let Some(sort) = sort {
            params.push(("sort", sort.to_string()));
        }
        if let Some(kind) = repo_type {
            params.push(("type", kind.to_string()));
        }
        let raw: Vec<GithubRepo> = self.github_json(&format!("users/{}/repos", encode_component(username)), &params)?;
        Ok(raw.iter().map(GithubRepo::to_summary).collect())
    }

    // -----------------------------------------------------------------------
    // GitHub starring (upstream StarredRepositoryImpl)
    // -----------------------------------------------------------------------

    fn github_starred_page(&self, path: &str, page: u32, per_page: u32) -> Result<Vec<StarredRepo>, KormiError> {
        let params: Vec<(&str, String)> = vec![
            ("per_page", per_page.clamp(1, 100).to_string()),
            ("page", page.max(1).to_string()),
        ];
        let resp = self.github_request("GET", path, &params, STARRED_MEDIA_TYPE, RequestBody::None, false)?;
        if !is_success(resp.status) {
            return Err(status_error_from(&resp, RateLimitSource::GitHub));
        }
        parse_starred_page(&resp.body)
    }

    /// `GET /users/{account}/starred?per_page=&page=` with
    /// `Accept: application/vnd.github.star+json` (upstream `fetchStarredForUsername`). Leading
    /// `@` and whitespace are stripped; an empty account is rejected locally. The page parser
    /// tolerates both `{starred_at, repo}` wrappers and bare repository entries.
    pub fn list_starred(&self, account: &str, page: u32, per_page: u32) -> Result<Vec<StarredRepo>, KormiError> {
        let sanitized = account.trim().trim_start_matches('@');
        if sanitized.is_empty() {
            return Err(KormiError::InvalidInput("Username is empty".to_string()));
        }
        let path = format!("users/{}/starred", encode_component(sanitized));
        self.github_starred_page(&path, page, per_page)
    }

    /// `GET /user/starred?per_page=&page=` for the signed-in user (upstream `syncStarredRepos`).
    pub fn list_own_starred(&self, page: u32, per_page: u32) -> Result<Vec<StarredRepo>, KormiError> {
        self.github_starred_page("user/starred", page, per_page)
    }

    /// `GET /user/starred/{owner}/{repo}`: `204` means starred, `404` not starred; `401` and
    /// other failures surface as typed `KormiError::Http`/`RateLimited` errors.
    pub fn is_repo_starred(&self, owner: &str, name: &str) -> Result<bool, KormiError> {
        let path = format!("user/starred/{}/{}", encode_component(owner), encode_component(name));
        let resp = self.github_request("GET", &path, &[], GITHUB_JSON_ACCEPT, RequestBody::None, false)?;
        match resp.status {
            204 => Ok(true),
            404 => Ok(false),
            status if is_success(status) => Ok(true),
            _ => Err(status_error_from(&resp, RateLimitSource::GitHub)),
        }
    }

    /// `PUT /user/starred/{owner}/{repo}` with `Content-Length: 0` and the current GitHub token
    /// (upstream `setStarred(starred = true)`). Success is any 2xx (GitHub answers 204).
    pub fn star_repo(&self, owner: &str, name: &str) -> Result<(), KormiError> {
        let path = format!("user/starred/{}/{}", encode_component(owner), encode_component(name));
        let resp = self.github_request("PUT", &path, &[], GITHUB_JSON_ACCEPT, RequestBody::None, true)?;
        if is_success(resp.status) {
            Ok(())
        } else {
            Err(status_error_from(&resp, RateLimitSource::GitHub))
        }
    }

    /// `DELETE /user/starred/{owner}/{repo}` with the current GitHub token (upstream
    /// `setStarred(starred = false)`). Success is any 2xx (GitHub answers 204).
    pub fn unstar_repo(&self, owner: &str, name: &str) -> Result<(), KormiError> {
        let path = format!("user/starred/{}/{}", encode_component(owner), encode_component(name));
        let resp = self.github_request("DELETE", &path, &[], GITHUB_JSON_ACCEPT, RequestBody::None, false)?;
        if is_success(resp.status) {
            Ok(())
        } else {
            Err(status_error_from(&resp, RateLimitSource::GitHub))
        }
    }

    // -----------------------------------------------------------------------
    // GitHub issues & pull requests (upstream RepoPagesRepositoryImpl)
    // -----------------------------------------------------------------------

    /// `GET /repos/{owner}/{name}/issues?state=&per_page=30&page=&sort=created&direction=desc`.
    /// Entries that are pull requests (`pull_request` present) are dropped after computing
    /// `has_more` from the raw page size, matching upstream `getIssues`.
    pub fn list_issues(
        &self,
        owner: &str,
        name: &str,
        state: IssueState,
        page: u32,
    ) -> Result<IssuesPage, KormiError> {
        let params: Vec<(&str, String)> = vec![
            ("state", state.as_api_value().to_string()),
            ("per_page", REPO_PAGES_PER_PAGE.to_string()),
            ("page", page.max(1).to_string()),
            ("sort", "created".to_string()),
            ("direction", "desc".to_string()),
        ];
        let path = format!("repos/{}/{}/issues", encode_component(owner), encode_component(name));
        let raw: Vec<GithubIssueWire> = self.github_json(&path, &params)?;
        let has_more = raw.len() >= REPO_PAGES_PER_PAGE as usize;
        let issues = raw
            .iter()
            .filter(|issue| !issue.is_pull_request())
            .map(GithubIssueWire::to_summary)
            .collect();
        Ok(IssuesPage { issues, has_more })
    }

    /// `GET /repos/{owner}/{name}/pulls?state=&per_page=30&page=&sort=created&direction=desc`
    /// for an explicit 1-based page (upstream `getPullRequests`).
    pub fn list_pulls_page(
        &self,
        owner: &str,
        name: &str,
        state: IssueState,
        page: u32,
    ) -> Result<Vec<PullRequestSummary>, KormiError> {
        let params: Vec<(&str, String)> = vec![
            ("state", state.as_api_value().to_string()),
            ("per_page", REPO_PAGES_PER_PAGE.to_string()),
            ("page", page.max(1).to_string()),
            ("sort", "created".to_string()),
            ("direction", "desc".to_string()),
        ];
        let path = format!("repos/{}/{}/pulls", encode_component(owner), encode_component(name));
        let raw: Vec<GithubPullRequestWire> = self.github_json(&path, &params)?;
        Ok(raw.iter().map(GithubPullRequestWire::to_summary).collect())
    }

    /// First page of pull requests (`state`: open/closed).
    pub fn list_pulls(
        &self,
        owner: &str,
        name: &str,
        state: IssueState,
    ) -> Result<Vec<PullRequestSummary>, KormiError> {
        self.list_pulls_page(owner, name, state, 1)
    }

    /// `GET /user` on GitHub with the stored token.
    pub fn fetch_authenticated_user(&self) -> Result<UserProfile, KormiError> {
        self.github_json("user", &[])
    }

    /// Raw file fetch from `raw.githubusercontent.com` style hosts.
    pub fn fetch_raw_text(&self, url: &str) -> Result<String, KormiError> {
        self.fetch_text(url, "*/*", None)
    }

    // -----------------------------------------------------------------------
    // Forgejo direct reads
    // -----------------------------------------------------------------------

    /// `GET {scheme}://{host}/api/v1/repos/{owner}/{repo}`.
    pub fn forgejo_repo(&self, host: &str, owner: &str, name: &str) -> Result<RepoSummary, KormiError> {
        let host = normalize_host(host);
        let raw: ForgejoRepo = self.forgejo_json(
            &host,
            &format!("repos/{}/{}", encode_component(owner), encode_component(name)),
            &[],
        )?;
        Ok(raw.to_summary(&host))
    }

    /// `GET {scheme}://{host}/api/v1/repos/{owner}/{repo}/releases?limit=&page=`.
    pub fn forgejo_releases(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        page: u32,
        limit: u32,
    ) -> Result<Vec<Release>, KormiError> {
        let host = normalize_host(host);
        let params: Vec<(&str, String)> = vec![
            ("limit", limit.clamp(1, 100).to_string()),
            ("page", page.max(1).to_string()),
        ];
        let raw: Vec<Release> = self.forgejo_json(
            &host,
            &format!("repos/{}/{}/releases", encode_component(owner), encode_component(name)),
            &params,
        )?;
        Ok(sort_releases(raw))
    }

    /// Forgejo README: `/contents/README.md?ref={branch}`, else the first `README*` file in the
    /// root listing. Returns `Ok(None)` when the repo has no README.
    pub fn forgejo_readme(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        default_branch: &str,
    ) -> Result<Option<ReadmeDocument>, KormiError> {
        let host = normalize_host(host);
        let branch = if default_branch.trim().is_empty() { "main" } else { default_branch.trim() };
        let params: Vec<(&str, String)> = vec![("ref", branch.to_string())];
        let base = format!("repos/{}/{}/contents", encode_component(owner), encode_component(name));
        let readme_resp = self.forgejo_get(&host, &format!("{base}/README.md"), &params, "application/json")?;
        if is_success(readme_resp.status) {
            let file: ReadmeFile = Self::decode(readme_resp, RateLimitSource::Forgejo)?;
            return file.decode("README.md", false).map(Some);
        }
        // Fall back to listing the root and picking README* (Forgejo has no /readme endpoint).
        let listing_resp = self.forgejo_get(&host, &base, &params, "application/json")?;
        if !is_success(listing_resp.status) {
            if listing_resp.status == 404 {
                return Ok(None);
            }
            return Err(status_error_from(&listing_resp, RateLimitSource::Forgejo));
        }
        let entries: Vec<ReadmeFile> = Self::decode(listing_resp, RateLimitSource::Forgejo)?;
        let Some(entry) = entries.iter().find(|e| {
            let is_file = e.file_type.as_deref().map(|t| t.eq_ignore_ascii_case("file")).unwrap_or(false);
            let name_ok = e.name.as_deref().map(is_readme_name).unwrap_or(false);
            is_file && name_ok
        }) else {
            return Ok(None);
        };
        let path = entry.path.clone().or_else(|| entry.name.clone()).unwrap_or_else(|| "README.md".to_string());
        let encoded_path = path.split('/').map(encode_component).collect::<Vec<_>>().join("/");
        let file: ReadmeFile = self.forgejo_json(&host, &format!("{base}/{encoded_path}"), &params)?;
        file.decode(&path, false).map(Some)
    }

    // -----------------------------------------------------------------------
    // unified backend / GitHub lookups
    // -----------------------------------------------------------------------

    /// Repo lookup by owner and name. Forgejo when `source_host` is a non-GitHub host; otherwise
    /// backend `/v1/repo/{owner}/{name}` first, then direct GitHub `/repos/{owner}/{name}` when the
    /// backend failure allows fallback.
    pub fn get_repo(&self, owner: &str, name: &str, source_host: Option<&str>) -> Result<RepoSummary, KormiError> {
        if let Some(host) = forgejo_host(source_host) {
            return self.forgejo_repo(&host, owner, name);
        }
        let signed_in = self.github_token().is_some();
        let path = format!("repo/{}/{}", encode_component(owner), encode_component(name));
        match self.backend_json::<BackendRepo>(&path, &[], true, None) {
            Ok(raw) => Ok(raw.to_summary()),
            Err(err) => {
                if !err.allows_github_fallback(signed_in) {
                    return Err(err);
                }
                self.github_repo(owner, name)
            }
        }
    }

    /// Repo lookup by GitHub numeric id (`GET /repositories/{id}` direct). Foreign (negative)
    /// Forgejo ids cannot be resolved by id alone; use [`KormiClient::forgejo_repo`] with owner/name.
    pub fn get_repo_by_id(&self, id: i64) -> Result<RepoSummary, KormiError> {
        if repo_id_codec::is_foreign_source(id) {
            return Err(KormiError::InvalidInput(
                "negative repo ids are Forgejo sources; look them up by host and owner/name".to_string(),
            ));
        }
        self.github_repo_by_id(id)
    }

    /// `POST /v1/repo/{owner}/{name}/refresh` (bypasses the backend's one-hour repo cache).
    /// 429 bodies carry `error: "cooldown" | "budget_exhausted"` in `RateLimit::error_code`.
    pub fn refresh_repo(&self, owner: &str, name: &str) -> Result<RepoSummary, KormiError> {
        let cfg = self.config();
        let path = format!("repo/{}/{}", encode_component(owner), encode_component(name));
        let resp = self.backend_request(
            "POST",
            &format!("{path}/refresh"),
            &[],
            true,
            RequestBody::None,
            Some(cfg.backend_timeout.max(Duration::from_secs(15))),
        )?;
        let raw: BackendRepo = Self::decode(resp, RateLimitSource::Backend)?;
        Ok(raw.to_summary())
    }

    /// Releases for a repo.
    ///
    /// - Forgejo host: `/api/v1/repos/{o}/{r}/releases?limit=100&page=1`.
    /// - GitHub: with `prefer_direct` (user-asked refresh) the host is read first
    ///   (`/repos/{o}/{r}/releases?per_page=30`), then the backend (up to 100). Otherwise the
    ///   backend is read first and GitHub is used when the backend fails with a fallback-eligible
    ///   error, or when the backend returns an empty list (a failed direct read then keeps the
    ///   empty answer unless it is a rate limit).
    pub fn get_releases(
        &self,
        owner: &str,
        name: &str,
        source_host: Option<&str>,
        prefer_direct: bool,
    ) -> Result<Vec<Release>, KormiError> {
        if let Some(host) = forgejo_host(source_host) {
            return self.forgejo_releases(&host, owner, name, 1, 100);
        }
        let signed_in = self.github_token().is_some();
        let mut tried_direct = false;
        if prefer_direct {
            tried_direct = true;
            if let Ok(list) = self.github_releases(owner, name, 30) {
                let filtered = sort_releases(list);
                if !filtered.is_empty() {
                    return Ok(filtered);
                }
            }
        }
        let path = format!("releases/{}/{}", encode_component(owner), encode_component(name));
        let params: Vec<(&str, String)> = vec![("page", "1".to_string()), ("per_page", "100".to_string())];
        match self.backend_json::<Vec<Release>>(&path, &params, true, None) {
            Ok(list) => {
                let filtered = sort_releases(list);
                if !filtered.is_empty() || tried_direct {
                    return Ok(filtered);
                }
                match self.github_releases(owner, name, 30) {
                    Ok(direct) => Ok(sort_releases(direct)),
                    Err(err @ KormiError::RateLimited(_)) => Err(err),
                    Err(_) => Ok(filtered),
                }
            }
            Err(err) => {
                if !err.allows_github_fallback(signed_in) || tried_direct {
                    return Err(err);
                }
                Ok(sort_releases(self.github_releases(owner, name, 30)?))
            }
        }
    }

    /// README for a repo. Backend `/v1/readme/{o}/{r}` first (base64), falling back to
    /// `{raw}/{o}/{r}/{branch}/README.md` when the backend fails or returns undecodable content.
    /// A non-fallback backend 4xx returns `Ok(None)` (upstream serves stale cache / null).
    pub fn get_readme(
        &self,
        owner: &str,
        name: &str,
        default_branch: &str,
        source_host: Option<&str>,
    ) -> Result<Option<ReadmeDocument>, KormiError> {
        if let Some(host) = forgejo_host(source_host) {
            return self.forgejo_readme(&host, owner, name, default_branch);
        }
        let signed_in = self.github_token().is_some();
        let path = format!("readme/{}/{}", encode_component(owner), encode_component(name));
        match self.backend_json::<ReadmeFile>(&path, &[], true, None) {
            Ok(file) => {
                if let Ok(doc) = file.decode("README.md", true) {
                    return Ok(Some(doc));
                }
            }
            Err(err) => {
                if !err.allows_github_fallback(signed_in) {
                    return Ok(None);
                }
            }
        }
        let cfg = self.config();
        let branch = if default_branch.trim().is_empty() { "main" } else { default_branch.trim() };
        let url = format!(
            "{}/{}/{}/{}/README.md",
            cfg.github_raw_origin.trim_end_matches('/'),
            encode_component(owner),
            encode_component(name),
            encode_component(branch)
        );
        match self.fetch_raw_text(&url) {
            Ok(content) => Ok(Some(ReadmeDocument {
                path: "README.md".to_string(),
                content,
                download_url: Some(url),
                from_backend: false,
            })),
            Err(_) => Ok(None),
        }
    }

    /// User profile: backend `/v1/user/{username}` then GitHub `/users/{username}`.
    pub fn get_user(&self, username: &str) -> Result<UserProfile, KormiError> {
        let signed_in = self.github_token().is_some();
        let path = format!("user/{}", encode_component(username));
        match self.backend_json::<UserProfile>(&path, &[], true, None) {
            Ok(profile) => Ok(profile),
            Err(err) => {
                if !err.allows_github_fallback(signed_in) {
                    return Err(err);
                }
                self.github_user(username)
            }
        }
    }

    /// Repos of a user: backend `/v1/users/{username}/repos` then GitHub `/users/{username}/repos`.
    /// Mirrors upstream defaults: `sort=updated`, `page`, `per_page` (30 default there).
    pub fn get_user_repos(
        &self,
        username: &str,
        page: u32,
        per_page: u32,
    ) -> Result<Vec<RepoSummary>, KormiError> {
        let signed_in = self.github_token().is_some();
        let path = format!("users/{}/repos", encode_component(username));
        let page = page.max(1);
        let per_page = per_page.clamp(1, 100);
        let params: Vec<(&str, String)> = vec![
            ("page", page.to_string()),
            ("per_page", per_page.to_string()),
            ("sort", "updated".to_string()),
        ];
        match self.backend_json::<Vec<GithubRepo>>(&path, &params, true, None) {
            Ok(list) => Ok(list.iter().map(GithubRepo::to_summary).collect()),
            Err(err) => {
                if !err.allows_github_fallback(signed_in) {
                    return Err(err);
                }
                self.github_user_repos(username, page, per_page, Some("updated"), None)
            }
        }
    }

    // -----------------------------------------------------------------------
    // reviews (docs/agents/reviews.md)
    // -----------------------------------------------------------------------

    fn reviews_request(
        &self,
        method: &str,
        path: &str,
        params: &[(&str, String)],
        authed: bool,
        body: RequestBody<'_>,
    ) -> Result<RawResponse, KormiError> {
        let cfg = self.config();
        if !cfg.backend_enabled {
            return Err(KormiError::Review(ReviewFailure::new(ReviewErrorKind::Unavailable)));
        }
        let token = if authed {
            match self.github_token() {
                Some(t) => Some(t),
                None => return Err(KormiError::Review(ReviewFailure::new(ReviewErrorKind::AuthRequired))),
            }
        } else {
            None
        };
        let url = build_url(&format!("{}/v1", cfg.backend_origin.trim_end_matches('/')), path, params);
        let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
        if let Some(token) = token.as_deref() {
            headers.push((X_GITHUB_TOKEN_HEADER, token));
        }
        match self.execute(method, &url, &headers, body, Some(cfg.backend_timeout), RateLimitSource::Backend) {
            Ok(resp) => Ok(resp),
            Err(KormiError::Network(_)) | Err(KormiError::Io(_)) => {
                Err(KormiError::Review(ReviewFailure::new(ReviewErrorKind::Network)))
            }
            Err(KormiError::RateLimited(info)) => Err(KormiError::Review(ReviewFailure {
                kind: ReviewErrorKind::RateLimited,
                retry_after_secs: info.retry_after_secs,
            })),
            Err(other) => Err(other),
        }
    }

    fn review_failure(resp: &RawResponse) -> ReviewFailure {
        if resp.status == 429 {
            let retry = resp
                .retry_after_secs
                .or_else(|| parse_retry_after_body(&resp.body))
                .or_else(|| resp.rate_limit.as_ref().and_then(|r| r.retry_after_secs));
            return ReviewFailure {
                kind: ReviewErrorKind::RateLimited,
                retry_after_secs: retry,
            };
        }
        let (code, _) = parse_error_body(&resp.body);
        let kind = match code.as_deref() {
            Some(c) => review_error_kind_from_code(c, resp.status),
            None => review_error_kind_from_code("", resp.status),
        };
        ReviewFailure {
            kind,
            retry_after_secs: None,
        }
    }

    fn reviews_json<T: DeserializeOwned>(resp: RawResponse) -> Result<T, KormiError> {
        if is_success(resp.status) {
            serde_json::from_str::<T>(&resp.body)
                .map_err(|_| KormiError::Review(ReviewFailure::new(ReviewErrorKind::Network)))
        } else {
            Err(KormiError::Review(Self::review_failure(&resp)))
        }
    }

    fn reviews_empty(resp: RawResponse) -> Result<(), KormiError> {
        if is_success(resp.status) {
            Ok(())
        } else {
            Err(KormiError::Review(Self::review_failure(&resp)))
        }
    }

    fn reviews_repo_path(target: &ReviewTarget) -> String {
        format!(
            "reviews/repo/{}/{}",
            encode_component(&target.owner),
            encode_component(&target.name)
        )
    }

    fn host_params(target: &ReviewTarget) -> Vec<(&'static str, String)> {
        let mut params = Vec::new();
        if let Some(host) = target.host.as_deref().map(normalize_host).filter(|h| !h.is_empty()) {
            params.push(("host", host));
        }
        params
    }

    /// `GET /v1/reviews/repo/{owner}/{name}?host=&sort=&rating=&page=&limit=20&fresh=`.
    /// Public read: never sends the user's token. `fresh` is a nonce the backend ignores,
    /// used after the viewer's own write to bypass the CDN copy.
    pub fn get_reviews(
        &self,
        target: &ReviewTarget,
        sort: ReviewSort,
        rating: Option<u8>,
        page: u32,
        fresh: Option<i64>,
    ) -> Result<ReviewsPage, KormiError> {
        if let Some(r) = rating {
            if !(1..=5).contains(&r) {
                return Err(KormiError::InvalidInput("rating filter must be 1..=5".to_string()));
            }
        }
        let mut params = Self::host_params(target);
        params.push(("sort", sort.as_query().to_string()));
        if let Some(r) = rating {
            params.push(("rating", r.to_string()));
        }
        params.push(("page", page.max(1).to_string()));
        params.push(("limit", "20".to_string()));
        if let Some(fresh) = fresh {
            params.push(("fresh", fresh.to_string()));
        }
        let resp = self.reviews_request("GET", &Self::reviews_repo_path(target), &params, false, RequestBody::None)?;
        Self::reviews_json(resp)
    }

    /// `GET /v1/reviews/summaries?r=owner/name&r=...&host=`. At most 50 repos per call.
    pub fn get_review_summaries(
        &self,
        repos: &[String],
        host: Option<&str>,
    ) -> Result<BTreeMap<String, RepoRating>, KormiError> {
        if repos.len() > 50 {
            return Err(KormiError::InvalidInput(
                "at most 50 repos can be requested from /reviews/summaries".to_string(),
            ));
        }
        let mut params: Vec<(&str, String)> = repos.iter().map(|r| ("r", r.clone())).collect();
        if let Some(host) = host.map(normalize_host).filter(|h| !h.is_empty() && h != "github.com") {
            params.push(("host", host));
        }
        let resp = self.reviews_request("GET", "reviews/summaries", &params, false, RequestBody::None)?;
        let parsed: ReviewSummaries = Self::reviews_json(resp)?;
        Ok(parsed.summaries)
    }

    /// `GET /v1/reviews/repo/{owner}/{name}/mine?host=` (token required).
    pub fn get_my_review(&self, target: &ReviewTarget) -> Result<MyReviewState, KormiError> {
        let params = Self::host_params(target);
        let path = format!("{}/mine", Self::reviews_repo_path(target));
        let resp = self.reviews_request("GET", &path, &params, true, RequestBody::None)?;
        Self::reviews_json(resp)
    }

    /// `PUT /v1/reviews/repo/{owner}/{name}?host=` with `{rating, text?, version?, platform?, appLabel?}`.
    pub fn submit_review(&self, target: &ReviewTarget, draft: &ReviewDraft) -> Result<Review, KormiError> {
        let params = Self::host_params(target);
        let payload = serde_json::to_vec(draft).map_err(|e| KormiError::InvalidInput(e.to_string()))?;
        let resp = self.reviews_request(
            "PUT",
            &Self::reviews_repo_path(target),
            &params,
            true,
            RequestBody::Json(&payload),
        )?;
        Self::reviews_json(resp)
    }

    /// `DELETE /v1/reviews/repo/{owner}/{name}?host=` (also 204 when there is no review).
    pub fn delete_review(&self, target: &ReviewTarget) -> Result<(), KormiError> {
        let params = Self::host_params(target);
        let resp = self.reviews_request("DELETE", &Self::reviews_repo_path(target), &params, true, RequestBody::None)?;
        Self::reviews_empty(resp)
    }

    /// `PUT /v1/reviews/item/{reviewId}/vote` `{value: 1|-1}`, or DELETE to take the vote back.
    pub fn set_review_vote(&self, review_id: &str, value: Option<i8>) -> Result<(), KormiError> {
        if let Some(v) = value {
            if v != 1 && v != -1 {
                return Err(KormiError::InvalidInput("vote value must be 1 or -1".to_string()));
            }
        }
        let path = format!("reviews/item/{}/vote", encode_component(review_id));
        let resp = match value {
            Some(v) => {
                let payload = format!("{{\"value\":{v}}}");
                self.reviews_request("PUT", &path, &[], true, RequestBody::Json(payload.as_bytes()))?
            }
            None => self.reviews_request("DELETE", &path, &[], true, RequestBody::None)?,
        };
        Self::reviews_empty(resp)
    }

    /// `POST /v1/reviews/item/{reviewId}/report` `{reason, note?}`.
    pub fn report_review(
        &self,
        review_id: &str,
        reason: ReportReason,
        note: Option<&str>,
    ) -> Result<(), KormiError> {
        let body = ReviewReport {
            reason: reason.as_query(),
            note: note.map(str::trim).filter(|n| !n.is_empty()).map(str::to_string),
        };
        let payload = serde_json::to_vec(&body).map_err(|e| KormiError::InvalidInput(e.to_string()))?;
        let path = format!("reviews/item/{}/report", encode_component(review_id));
        let resp = self.reviews_request("POST", &path, &[], true, RequestBody::Json(&payload))?;
        Self::reviews_empty(resp)
    }

    /// `PUT /v1/reviews/item/{reviewId}/reply` `{text}` -> the reply object.
    pub fn reply_to_review(&self, review_id: &str, text: &str) -> Result<ReviewReply, KormiError> {
        let payload = serde_json::to_vec(&serde_json::json!({ "text": text }))
            .map_err(|e| KormiError::InvalidInput(e.to_string()))?;
        let path = format!("reviews/item/{}/reply", encode_component(review_id));
        let resp = self.reviews_request("PUT", &path, &[], true, RequestBody::Json(&payload))?;
        Self::reviews_json(resp)
    }

    /// `DELETE /v1/reviews/item/{reviewId}/reply`.
    pub fn delete_review_reply(&self, review_id: &str) -> Result<(), KormiError> {
        let path = format!("reviews/item/{}/reply", encode_component(review_id));
        let resp = self.reviews_request("DELETE", &path, &[], true, RequestBody::None)?;
        Self::reviews_empty(resp)
    }

    /// `GET /v1/reviews/moderation/queue?status=reported|hidden&page=` (moderator token).
    pub fn get_moderation_queue(&self, status: ModerationStatus, page: u32) -> Result<ModerationQueue, KormiError> {
        let params: Vec<(&str, String)> = vec![
            ("status", status.as_query().to_string()),
            ("page", page.max(1).to_string()),
        ];
        let resp = self.reviews_request("GET", "reviews/moderation/queue", &params, true, RequestBody::None)?;
        Self::reviews_json(resp)
    }

    /// Moderation decision: hide/unhide/dismiss via `POST .../item/{id}/{action}`, delete via
    /// `DELETE .../item/{id}`.
    pub fn moderate_review(&self, review_id: &str, decision: ModerationDecision) -> Result<(), KormiError> {
        let id = encode_component(review_id);
        let resp = match decision {
            ModerationDecision::Delete => self.reviews_request(
                "DELETE",
                &format!("reviews/moderation/item/{id}"),
                &[],
                true,
                RequestBody::None,
            )?,
            other => self.reviews_request(
                "POST",
                &format!("reviews/moderation/item/{id}/{}", other.as_query()),
                &[],
                true,
                RequestBody::None,
            )?,
        };
        Self::reviews_empty(resp)
    }

    /// `POST` (ban) / `DELETE` (unban) `/v1/reviews/moderation/users/{githubId}/ban`.
    pub fn set_user_banned(&self, github_id: i64, banned: bool) -> Result<(), KormiError> {
        let path = format!("reviews/moderation/users/{github_id}/ban");
        let resp = self.reviews_request(if banned { "POST" } else { "DELETE" }, &path, &[], true, RequestBody::None)?;
        Self::reviews_empty(resp)
    }

    // -----------------------------------------------------------------------
    // auth: device flow (backend proxy + direct GitHub) and PAT validation
    // -----------------------------------------------------------------------

    /// `POST {backend}/v1/auth/device/start` (no body). Backend rate limit: 10 starts/hour/IP.
    pub fn device_start_backend(&self) -> Result<DeviceStart, KormiError> {
        let cfg = self.config();
        let resp = self.backend_request(
            "POST",
            "auth/device/start",
            &[],
            false,
            RequestBody::None,
            Some(cfg.request_timeout.min(Duration::from_secs(10))),
        )?;
        Self::decode(resp, RateLimitSource::Backend)
    }

    /// `POST {backend}/v1/auth/device/poll` with form `device_code=...`. Backend rate limit:
    /// 200 polls/hour/IP. A 429 comes back as `KormiError::RateLimited`; 5xx as `KormiError::Http`.
    pub fn device_poll_backend(&self, device_code: &str) -> Result<DevicePollOutcome, KormiError> {
        let cfg = self.config();
        let form = build_query(&[("device_code", device_code.to_string())]);
        let resp = self.backend_request(
            "POST",
            "auth/device/poll",
            &[],
            false,
            RequestBody::Form(&form),
            Some(cfg.request_timeout),
        )?;
        if !is_success(resp.status) {
            return Err(status_error_from(&resp, RateLimitSource::Backend));
        }
        let parsed: DeviceTokenResponse = serde_json::from_str(&resp.body)
            .map_err(|e| KormiError::Decode(format!("invalid device poll response: {e}")))?;
        Ok(device_outcome_from(parsed))
    }

    /// Direct GitHub `POST https://github.com/login/device/code` with form `client_id`, `scope=repo`.
    pub fn device_start_direct(&self, client_id: &str) -> Result<DeviceStart, KormiError> {
        let cfg = self.config();
        let url = format!("{}/login/device/code", cfg.github_origin.trim_end_matches('/'));
        let form = build_query(&[
            ("client_id", client_id.trim().to_string()),
            ("scope", "repo".to_string()),
        ]);
        let headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
        let resp = self.execute(
            "POST",
            &url,
            &headers,
            RequestBody::Form(&form),
            Some(cfg.request_timeout),
            RateLimitSource::GitHub,
        )?;
        if !is_success(resp.status) {
            return Err(status_error_from(&resp, RateLimitSource::GitHub));
        }
        serde_json::from_str::<DeviceStart>(&resp.body)
            .map_err(|e| KormiError::Decode(format!("invalid device/code response: {e}")))
    }

    /// Direct GitHub `POST https://github.com/login/oauth/access_token` with form `client_id`,
    /// `device_code`, `grant_type=urn:ietf:params:oauth:grant-type:device_code`.
    /// GitHub answers 200 (or 400) with either `access_token` or an `error` code; both are handled.
    pub fn device_poll_direct(&self, client_id: &str, device_code: &str) -> Result<DevicePollOutcome, KormiError> {
        let cfg = self.config();
        let url = format!("{}/login/oauth/access_token", cfg.github_origin.trim_end_matches('/'));
        let form = build_query(&[
            ("client_id", client_id.trim().to_string()),
            ("device_code", device_code.to_string()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code".to_string()),
        ]);
        let headers: Vec<(&str, &str)> = vec![("Accept", "application/json")];
        let resp = self.execute(
            "POST",
            &url,
            &headers,
            RequestBody::Form(&form),
            Some(cfg.request_timeout),
            RateLimitSource::GitHub,
        )?;
        if resp.status == 200 || resp.status == 400 {
            let parsed: DeviceTokenResponse = serde_json::from_str(&resp.body)
                .map_err(|e| KormiError::Decode(format!("invalid access_token response: {e}")))?;
            if parsed.access_token.is_none() && parsed.error_code().is_none() {
                return Err(KormiError::Decode("access_token response had no token or error".to_string()));
            }
            return Ok(device_outcome_from(parsed));
        }
        Err(status_error_from(&resp, RateLimitSource::GitHub))
    }

    /// Checks a pasted token against GitHub `GET /user` (10 s timeout). `401` -> bad credentials,
    /// `403` -> insufficient scope, any other 4xx -> rejected, 5xx / transport -> unreachable.
    pub fn validate_token(&self, token: &str) -> PatValidation {
        let token = sanitize_pasted_token(token);
        if token.is_empty() {
            return PatValidation::Rejected(PatRejectedKind::BadCredentials);
        }
        let cfg = self.config();
        let url = format!("{}/user", cfg.github_api_origin.trim_end_matches('/'));
        let auth = format!("Bearer {token}");
        let headers: Vec<(&str, &str)> = vec![
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", GITHUB_API_VERSION),
            ("Authorization", &auth),
        ];
        let timeout = cfg.request_timeout.min(Duration::from_secs(10));
        let resp = match self.execute("GET", &url, &headers, RequestBody::None, Some(timeout), RateLimitSource::GitHub) {
            Ok(resp) => resp,
            Err(KormiError::Network(msg)) => return PatValidation::Unreachable(msg),
            Err(other) => return PatValidation::Unreachable(other.to_string()),
        };
        match resp.status {
            200..=299 => {
                let login = serde_json::from_str::<serde_json::Value>(&resp.body)
                    .ok()
                    .and_then(|v| v.get("login").and_then(|l| l.as_str()).map(str::to_string));
                let scopes = resp.oauth_scopes.clone();
                let rate_limit_remaining = resp.rate_limit.as_ref().and_then(|r| r.remaining);
                PatValidation::Valid {
                    login,
                    scopes,
                    rate_limit_remaining,
                }
            }
            401 => PatValidation::Rejected(PatRejectedKind::BadCredentials),
            403 => PatValidation::Rejected(PatRejectedKind::InsufficientScope),
            400..=499 => PatValidation::Rejected(PatRejectedKind::Other(resp.status)),
            status => PatValidation::Unreachable(format!("GitHub answered HTTP {status}")),
        }
    }

    // -----------------------------------------------------------------------
    // auth: web OAuth (PKCE + handoff), upstream WebAuthApi + PkceGenerator
    // -----------------------------------------------------------------------

    /// `POST {web_origin}/auth/register` with JSON `{state, code_challenge, code_verifier}`
    /// (snake_case, matching upstream `RegisterRequest`). Returns `auth_url`.
    pub fn web_oauth_register(
        &self,
        state: &str,
        code_challenge: &str,
        code_verifier: &str,
    ) -> Result<String, KormiError> {
        let cfg = self.config();
        let url = format!(
            "{}{}",
            cfg.web_origin.trim_end_matches('/'),
            WEB_OAUTH_REGISTER_PATH
        );
        let body = serde_json::to_vec(&RegisterRequest {
            state,
            code_challenge,
            code_verifier,
        })?;
        let headers: Vec<(&str, &str)> = vec![
            ("Accept", "application/json"),
            ("User-Agent", WEB_AUTH_USER_AGENT),
        ];
        let resp = self.execute(
            "POST",
            &url,
            &headers,
            RequestBody::Json(&body),
            Some(cfg.request_timeout),
            RateLimitSource::Backend,
        )?;
        if !is_success(resp.status) {
            return Err(auth_http_error(resp, RateLimitSource::Backend, "auth/register"));
        }
        let parsed: RegisterResponse = serde_json::from_str(&resp.body)
            .map_err(|e| KormiError::Decode(format!("invalid auth/register response: {e}")))?;
        parsed
            .auth_url
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| KormiError::Decode("auth/register response had no auth_url".to_string()))
    }

    /// Generates a PKCE triplet and registers it with the Worker. Keep `state` until the
    /// `githubstore://auth?...` deep link arrives (upstream watchdog: 11 minutes,
    /// [`crate::WEB_OAUTH_WATCHDOG_MS`]) and open `auth_url` in the user's browser.
    pub fn start_web_oauth(&self) -> Result<WebOAuthStart, KormiError> {
        let pkce = PkceTriplet::generate()?;
        let auth_url =
            self.web_oauth_register(&pkce.state, &pkce.code_challenge, &pkce.code_verifier)?;
        Ok(WebOAuthStart {
            auth_url,
            state: pkce.state,
            code_verifier: pkce.code_verifier,
            code_challenge: pkce.code_challenge,
        })
    }

    /// `POST {backend_origin}/v1/oauth/handoff/{handoff_id}` (single-use, 60 s server TTL).
    /// Returns the resulting [`StoredToken`] (`token_type = "Bearer"`, saved-at = now).
    pub fn consume_handoff(&self, handoff_id: &str) -> Result<StoredToken, KormiError> {
        let handoff_id = handoff_id.trim();
        if handoff_id.is_empty() {
            return Err(KormiError::InvalidInput("handoff id is empty".to_string()));
        }
        let cfg = self.config();
        if !cfg.backend_enabled {
            return Err(KormiError::Network("backend disabled".to_string()));
        }
        let url = format!(
            "{}/v1/oauth/handoff/{}",
            cfg.backend_origin.trim_end_matches('/'),
            encode_component(handoff_id)
        );
        let headers: Vec<(&str, &str)> = vec![
            ("Accept", "application/json"),
            ("User-Agent", WEB_AUTH_USER_AGENT),
        ];
        let resp = self.execute(
            "POST",
            &url,
            &headers,
            RequestBody::None,
            Some(cfg.request_timeout),
            RateLimitSource::Backend,
        )?;
        if !is_success(resp.status) {
            return Err(auth_http_error(resp, RateLimitSource::Backend, "oauth/handoff"));
        }
        let parsed: HandoffResponse = serde_json::from_str(&resp.body)
            .map_err(|e| KormiError::Decode(format!("invalid oauth/handoff response: {e}")))?;
        let access = parsed
            .access_token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| KormiError::Decode("oauth/handoff response had no access_token".to_string()))?;
        Ok(StoredToken::new(access, "Bearer", now_ms()))
    }

    /// High-level web-OAuth completion from a `githubstore://auth?...` deep link.
    ///
    /// Validates that the callback `state` equals `pending_state`, rejects `?error=` callbacks,
    /// then exchanges the handoff id via [`KormiClient::consume_handoff`]. Never sends the
    /// handoff when the state does not match. `StoredToken::login` is left `None`; call
    /// [`KormiClient::validate_token`] or [`KormiClient::fetch_authenticated_user`] after
    /// installing the token to resolve/validate the user when desired.
    pub fn complete_login_from_deep_link(
        &self,
        url: &str,
        pending_state: &str,
    ) -> Result<StoredToken, KormiError> {
        match parse_deep_link(url.trim()) {
            DeepLinkDestination::AuthHandoff { handoff_id, state } => {
                if state != pending_state {
                    return Err(KormiError::InvalidInput("OAuth state mismatch".to_string()));
                }
                self.consume_handoff(&handoff_id)
            }
            DeepLinkDestination::AuthError { reason, state } => {
                if state != pending_state {
                    return Err(KormiError::InvalidInput("OAuth state mismatch".to_string()));
                }
                Err(KormiError::InvalidInput(format!(
                    "OAuth authorization failed: {reason}"
                )))
            }
            _ => Err(KormiError::InvalidInput(
                "not a githubstore://auth deep link".to_string(),
            )),
        }
    }

    // -----------------------------------------------------------------------
    // translation providers (upstream TranslationRepositoryImpl)
    // -----------------------------------------------------------------------

    /// Translates `text` with the provider configured in `settings`. See
    /// [`crate::translation::translate`] for chunking, language mapping and errors.
    pub fn translate(
        &self,
        settings: &TranslationSettings,
        text: &str,
        target_language: &str,
        source_language: Option<&str>,
    ) -> Result<TranslationResult, KormiError> {
        crate::translation::translate(self, settings, text, target_language, source_language)
    }

    /// Translates `text` and returns only the translated string.
    pub fn translate_text(
        &self,
        settings: &TranslationSettings,
        text: &str,
        target_language: &str,
        source_language: Option<&str>,
    ) -> Result<String, KormiError> {
        crate::translation::translate_text(self, settings, text, target_language, source_language)
    }

    // -----------------------------------------------------------------------
    // downloads
    // -----------------------------------------------------------------------

    /// Streams `url` to `dest` (temp file + rename) with progress callbacks and optional SHA-256
    /// verification. On a digest mismatch the destination is left untouched and the temp file is
    /// removed. Tokens are only attached for matching hosts when `options.attach_tokens` is set.
    pub fn download_to_file(
        &self,
        url: &str,
        dest: &Path,
        options: &DownloadOptions,
        mut progress: impl FnMut(DownloadProgress),
    ) -> Result<DownloadOutcome, KormiError> {
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            return Err(KormiError::InvalidInput(format!("unsupported download URL: {url}")));
        }
        if options.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(KormiError::Io("download cancelled".to_string()));
        }
        let expected_hex = match options.expected_digest.as_deref() {
            Some(digest) => Some(parse_sha256_digest(digest)?),
            None => None,
        };
        let cfg = self.config();
        let host = url_host(url);
        let mut headers: Vec<(&str, &str)> = vec![("Accept", "application/octet-stream")];
        let mut github_auth: Option<String> = None;
        let mut host_auth: Option<String> = None;
        if options.attach_tokens {
            if let Some(host) = host.as_deref() {
                if api_host_to_token_host(host) == "github.com" {
                    github_auth = self.github_token().map(|t| format!("Bearer {t}"));
                } else {
                    // Host tokens are keyed by `normalize_host(...)`, which keeps an explicit
                    // `:port` (valid for custom forge hosts) while `url_host` drops it. Prefer
                    // the exact `host:port` token, falling back to the bare host entry.
                    let token_host = crate::models::normalize_host(url);
                    let token = self.host_token(&token_host).or_else(|| self.host_token(host));
                    host_auth = token.map(|t| format!("token {t}"));
                }
            }
        }
        if let Some(auth) = github_auth.as_deref() {
            headers.push(("Authorization", auth));
        } else if let Some(auth) = host_auth.as_deref() {
            headers.push(("Authorization", auth));
        }
        let agent = self.agent_for(url);
        let mut req = agent.get(url).timeout(options.timeout.unwrap_or(cfg.download_timeout));
        for (name, value) in &headers {
            req = req.set(name, value);
        }
        let result = req.call();
        let resp = match result {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) => {
                let retry_after = resp
                    .header("Retry-After")
                    .and_then(|v| v.trim().parse::<u64>().ok());
                let rate_limit = parse_rate_limit_headers(&resp, RateLimitSource::GitHub);
                let body = resp.into_string().unwrap_or_default();
                let raw = RawResponse {
                    status: code,
                    body,
                    rate_limit,
                    retry_after_secs: retry_after,
                    oauth_scopes: Vec::new(),
                };
                return Err(status_error_from(&raw, RateLimitSource::GitHub));
            }
            Err(ureq::Error::Transport(err)) => return Err(KormiError::Network(err.to_string())),
        };
        let status = resp.status();
        if !is_success(status) {
            let rate_limit = parse_rate_limit_headers(&resp, RateLimitSource::GitHub);
            let retry_after = resp
                .header("Retry-After")
                .and_then(|v| v.trim().parse::<u64>().ok());
            let body = resp.into_string().unwrap_or_default();
            let raw = RawResponse {
                status,
                body,
                rate_limit,
                retry_after_secs: retry_after,
                oauth_scopes: Vec::new(),
            };
            return Err(status_error_from(&raw, RateLimitSource::GitHub));
        }
        let compressed = resp.header("Content-Encoding").is_some();
        let total = if compressed {
            None
        } else {
            resp.header("Content-Length").and_then(|v| v.trim().parse::<u64>().ok())
        };
        let mut reader = resp.into_reader();

        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| KormiError::Io(format!("{}: {e}", parent.display())))?;
            }
        }
        let tmp = tmp_sibling(dest);
        let mut file = fs::File::create(&tmp).map_err(|e| KormiError::Io(format!("{}: {e}", tmp.display())))?;
        let cancelled = || options.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed));
        let mut hasher = Sha256::new();
        let mut downloaded: u64 = 0;
        let mut buf = [0u8; 64 * 1024];
        progress(DownloadProgress { downloaded: 0, total });
        loop {
            if cancelled() {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return Err(KormiError::Io("download cancelled".to_string()));
            }
            let read = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    drop(file);
                    let _ = fs::remove_file(&tmp);
                    return Err(KormiError::Network(format!("download read failed: {e}")));
                }
            };
            if let Err(e) = file.write_all(&buf[..read]) {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return Err(KormiError::Io(format!("{}: {e}", tmp.display())));
            }
            hasher.update(&buf[..read]);
            downloaded += read as u64;
            progress(DownloadProgress { downloaded, total });
        }
        if cancelled() {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(KormiError::Io("download cancelled".to_string()));
        }
        if let Err(e) = file.sync_all() {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(KormiError::Io(format!("{}: {e}", tmp.display())));
        }
        drop(file);
        let actual = hex::encode(hasher.finalize());
        let mut digest_verified = false;
        if let Some(expected) = expected_hex {
            if expected != actual {
                let _ = fs::remove_file(&tmp);
                return Err(KormiError::DigestMismatch { expected, actual });
            }
            digest_verified = true;
        }
        if let Err(e) = fs::rename(&tmp, dest) {
            let _ = fs::remove_file(&tmp);
            return Err(KormiError::Io(format!("{}: {e}", dest.display())));
        }
        Ok(DownloadOutcome {
            path: dest.to_path_buf(),
            bytes: downloaded,
            sha256: actual,
            digest_verified,
        })
    }

    /// Convenience wrapper around [`KormiClient::download_to_file`] with tokens enabled and an
    /// optional `sha256:<hex>` digest.
    pub fn download_asset(
        &self,
        url: &str,
        dest: &Path,
        expected_digest: Option<&str>,
        progress: impl FnMut(DownloadProgress),
    ) -> Result<DownloadOutcome, KormiError> {
        self.download_asset_cancellable(url, dest, expected_digest, None, progress)
    }

    /// Like [`KormiClient::download_asset`] with a cooperative cancellation flag polled between
    /// chunks (see [`DownloadOptions::cancel`]).
    pub fn download_asset_cancellable(
        &self,
        url: &str,
        dest: &Path,
        expected_digest: Option<&str>,
        cancel: Option<Arc<AtomicBool>>,
        progress: impl FnMut(DownloadProgress),
    ) -> Result<DownloadOutcome, KormiError> {
        self.download_to_file(
            url,
            dest,
            &DownloadOptions {
                expected_digest: expected_digest.map(str::to_string),
                attach_tokens: true,
                timeout: None,
                cancel,
            },
            progress,
        )
    }

    /// Downloads an asset, trying the mirror URL resolved by [`crate::mirror::apply_mirror`]
    /// first and falling back to the direct GitHub URL when the mirror fails or serves bytes
    /// that do not match `expected_digest` (upstream `MultiSourceDownloaderImpl` +
    /// `DefaultDownloadOrchestrator` digest re-fetch semantics). When no mirror applies this is
    /// identical to [`KormiClient::download_asset`].
    pub fn download_asset_with_mirror(
        &self,
        url: &str,
        dest: &Path,
        expected_digest: Option<&str>,
        mirror: &MirrorSettings,
        progress: impl FnMut(DownloadProgress),
    ) -> Result<DownloadOutcome, KormiError> {
        self.download_asset_with_mirror_cancellable(url, dest, expected_digest, mirror, None, progress)
    }

    /// Like [`KormiClient::download_asset_with_mirror`] with a cooperative cancellation flag. A
    /// cancelled transfer is not retried against the fallback URL.
    pub fn download_asset_with_mirror_cancellable(
        &self,
        url: &str,
        dest: &Path,
        expected_digest: Option<&str>,
        mirror: &MirrorSettings,
        cancel: Option<Arc<AtomicBool>>,
        mut progress: impl FnMut(DownloadProgress),
    ) -> Result<DownloadOutcome, KormiError> {
        let Some(mirror_url) = mirror::apply_mirror(url, mirror) else {
            return self.download_asset_cancellable(url, dest, expected_digest, cancel, progress);
        };
        self.download_asset_primary_fallback(
            &mirror_url,
            Some(url),
            dest,
            expected_digest,
            cancel,
            &mut progress,
        )
    }

    fn download_asset_primary_fallback(
        &self,
        primary_url: &str,
        fallback_url: Option<&str>,
        dest: &Path,
        expected_digest: Option<&str>,
        cancel: Option<Arc<AtomicBool>>,
        progress: &mut dyn FnMut(DownloadProgress),
    ) -> Result<DownloadOutcome, KormiError> {
        let options = DownloadOptions {
            expected_digest: expected_digest.map(str::to_string),
            attach_tokens: true,
            timeout: None,
            cancel,
        };
        match self.download_to_file(primary_url, dest, &options, &mut *progress) {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                let cancelled = options.cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed));
                match fallback_url {
                    Some(url) if !cancelled => self.download_to_file(url, dest, &options, progress),
                    _ => Err(error),
                }
            }
        }
    }
}

/// Maps a non-2xx web-OAuth response to `KormiError::Http` with the upstream message format
/// (`"auth/register HTTP {status}: {detail}"` / `"oauth/handoff HTTP {status}: {detail}"`).
fn auth_http_error(resp: RawResponse, source: RateLimitSource, label: &str) -> KormiError {
    let error_field = parse_error_body(&resp.body).0;
    match status_error_from(&resp, source) {
        KormiError::Http {
            status,
            code,
            retry_after_secs,
            ..
        } => {
            let detail = error_field
                .clone()
                .unwrap_or_else(|| resp.body.chars().take(200).collect::<String>());
            KormiError::Http {
                status,
                code: error_field.or(code),
                message: format!("{label} HTTP {status}: {detail}"),
                retry_after_secs,
            }
        }
        other => other,
    }
}

fn device_outcome_from(parsed: DeviceTokenResponse) -> DevicePollOutcome {
    if let Some(code) = parsed.error_code() {
        return DevicePollOutcome::from_error_code(code, parsed.error_description.as_deref());
    }
    match StoredToken::from_response(&parsed, now_ms()) {
        Some(token) => DevicePollOutcome::Success(token),
        None => DevicePollOutcome::Failed("response contained neither access_token nor error".to_string()),
    }
}

fn preview(body: &str) -> String {
    body.chars().take(80).collect()
}

fn is_readme_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "readme" || lower.starts_with("readme.")
}

fn merge_category_repos(all: Vec<RepoSummary>) -> Vec<RepoSummary> {
    let mut merged: Vec<RepoSummary> = Vec::new();
    for repo in all {
        if let Some(existing) = merged.iter_mut().find(|r| r.id == repo.id) {
            for platform in repo.available_platforms {
                if !existing.available_platforms.contains(&platform) {
                    existing.available_platforms.push(platform);
                }
            }
            existing.trending_score = max_opt(existing.trending_score, repo.trending_score);
            existing.popularity_score = max_opt(existing.popularity_score, repo.popularity_score);
            existing.latest_release_date = max_opt_string(existing.latest_release_date.take(), repo.latest_release_date);
            existing.latest_release_tag = existing.latest_release_tag.take().or(repo.latest_release_tag);
            for (k, v) in repo.platform_releases {
                existing.platform_releases.entry(k).or_insert(v);
            }
        } else {
            merged.push(repo);
        }
    }
    merged.sort_by(|a, b| {
        b.trending_score
            .partial_cmp(&a.trending_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.popularity_score
                    .partial_cmp(&a.popularity_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.latest_release_date.cmp(&a.latest_release_date))
    });
    merged
}

fn merge_topic_repos(all: Vec<RepoSummary>) -> Vec<RepoSummary> {
    let mut merged: Vec<RepoSummary> = Vec::new();
    for repo in all {
        if let Some(existing) = merged.iter_mut().find(|r| r.id == repo.id) {
            for platform in repo.available_platforms {
                if !existing.available_platforms.contains(&platform) {
                    existing.available_platforms.push(platform);
                }
            }
            existing.latest_release_date = max_opt_string(existing.latest_release_date.take(), repo.latest_release_date);
            for (k, v) in repo.platform_releases {
                existing.platform_releases.entry(k).or_insert(v);
            }
        } else {
            merged.push(repo);
        }
    }
    merged.sort_by(|a, b| b.stargazers_count.cmp(&a.stargazers_count));
    merged
}

fn max_opt(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if x >= y { x } else { y }),
        (Some(x), None) => Some(x),
        (None, y) => y,
    }
}

fn max_opt_string(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if x >= y { x } else { y }),
        (Some(x), None) => Some(x),
        (None, y) => y,
    }
}

static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn tmp_sibling(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    path.with_file_name(format!(".{name}.{}.{}.{n}.part", std::process::id(), nanos))
}

/// Downloads `url` to `dest` with a default client (no tokens, no digest verification).
/// See [`KormiClient::download_asset`] for verification and authenticated assets.
pub fn download_to_file(
    url: &str,
    dest: &Path,
    progress: impl FnMut(DownloadProgress),
) -> Result<DownloadOutcome, KormiError> {
    KormiClient::new().download_to_file(url, dest, &DownloadOptions::default(), progress)
}

/// Downloads `url` to `dest` with a default client, verifying `sha256:<hex>` when given.
pub fn download_to_file_with_digest(
    url: &str,
    dest: &Path,
    expected_digest: Option<&str>,
    progress: impl FnMut(DownloadProgress),
) -> Result<DownloadOutcome, KormiError> {
    KormiClient::new().download_asset(url, dest, expected_digest, progress)
}

/// Encodes a JSON value for a URL (exposed for callers building mirror or forge URLs).
pub fn encode_query_value(value: &str) -> String {
    encode_component(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_and_url_building_encodes_values() {
        let params = vec![
            ("q", "komi store & \"more\"".to_string()),
            ("platform", "windows".to_string()),
        ];
        assert_eq!(
            build_query(&params),
            "q=komi%20store%20%26%20%22more%22&platform=windows"
        );
        assert_eq!(
            build_url("https://api.github-store.org/v1/", "/search", &params),
            "https://api.github-store.org/v1/search?q=komi%20store%20%26%20%22more%22&platform=windows"
        );
        assert_eq!(build_url("https://api.github.com", "repos/a/b", &[]), "https://api.github.com/repos/a/b");
        // An empty base keeps an absolute path intact (helper compatibility; `github_request`
        // itself only accepts relative paths).
        assert_eq!(
            build_url("", "https://api.github.com/repos/a/b", &[("page", "2".to_string())]),
            "https://api.github.com/repos/a/b?page=2"
        );
    }

    #[test]
    fn url_host_extraction() {
        assert_eq!(url_host("https://api.github.com/repos/x").as_deref(), Some("api.github.com"));
        assert_eq!(url_host("https://user@host.example:8443/a?b").as_deref(), Some("host.example"));
        assert_eq!(url_host("http://127.0.0.1:8080/file").as_deref(), Some("127.0.0.1"));
        assert_eq!(url_host("ftp://nope"), None);
        assert_eq!(url_host("not a url"), None);
    }

    #[test]
    fn error_body_and_retry_after_parsing() {
        assert_eq!(
            parse_error_body(r#"{"error":"repo_not_found","message":"Repository not found"}"#),
            (Some("repo_not_found".to_string()), Some("Repository not found".to_string()))
        );
        assert_eq!(
            parse_error_body(r#"{"error":"authorization_pending","error_description":"pending"}"#),
            (Some("authorization_pending".to_string()), Some("pending".to_string()))
        );
        let (code, msg) = parse_error_body("<html>bad gateway</html>");
        assert_eq!(code, None);
        assert!(msg.unwrap().contains("bad gateway"));
        assert_eq!(parse_retry_after_body(r#"{"retry_after": 42}"#), Some(42));
        assert_eq!(parse_retry_after_body(r#"{"retryAfter":"7"}"#), Some(7));
        assert_eq!(parse_retry_after_body("nope"), None);
    }

    #[test]
    fn fallback_policy_matches_upstream() {
        let http = |status: u16| KormiError::Http {
            status,
            code: None,
            message: String::new(),
            retry_after_secs: None,
        };
        assert!(!KormiError::RateLimited(RateLimit::default()).allows_github_fallback(true));
        assert!(KormiError::Network("x".into()).allows_github_fallback(false));
        assert!(KormiError::Decode("x".into()).allows_github_fallback(false));
        assert!(http(500).allows_github_fallback(false));
        assert!(http(503).allows_github_fallback(false));
        assert!(!http(404).allows_github_fallback(false));
        assert!(http(404).allows_github_fallback(true));
        assert!(!http(400).allows_github_fallback(true));
        assert!(!http(401).allows_github_fallback(false));
        assert!(http(401).allows_github_fallback(true));
        assert!(!http(403).allows_github_fallback(false));
        assert!(http(403).allows_github_fallback(true));
        assert!(!http(429).allows_github_fallback(true));
    }

    #[test]
    fn invalid_proxy_config_is_rejected() {
        let mut cfg = ClientConfig::default();
        cfg.proxy = Some("nonsense://proxy".to_string());
        assert!(matches!(KormiClient::with_config(cfg), Err(KormiError::InvalidInput(_))));
        let mut cfg = ClientConfig::default();
        cfg.proxy = Some("http://127.0.0.1:7890".to_string());
        let client = KormiClient::with_config(cfg).unwrap();
        assert!(client.config().proxy.is_some());
        client.set_proxy(None).unwrap();
        assert!(client.config().proxy.is_none());
    }

    #[test]
    fn tokens_are_trimmed_and_cleared() {
        let client = KormiClient::new();
        assert!(client.github_token().is_none());
        client.set_github_token(Some("  ghp_abc  "));
        assert_eq!(client.github_token().as_deref(), Some("ghp_abc"));
        client.set_github_token(Some("   "));
        assert!(client.github_token().is_none());
        client.set_host_token("codeberg.org", Some("pat"));
        assert_eq!(client.host_token("codeberg.org").as_deref(), Some("pat"));
        client.set_host_token("codeberg.org", None);
        assert!(client.host_token("codeberg.org").is_none());
    }

    #[test]
    fn pat_validation_maps_empty_token_without_network() {
        let client = KormiClient::new();
        assert_eq!(client.validate_token("   "), PatValidation::Rejected(PatRejectedKind::BadCredentials));
    }

    #[test]
    fn download_rejects_unsupported_scheme() {
        let client = KormiClient::new();
        let dest = std::env::temp_dir().join("kormi-core-download-invalid.bin");
        let err = client
            .download_asset("file:///etc/passwd", &dest, None, |_| {})
            .unwrap_err();
        assert!(matches!(err, KormiError::InvalidInput(_)));
    }

    #[test]
    fn device_outcome_maps_error_codes() {
        assert_eq!(
            DevicePollOutcome::from_error_code("authorization_pending", None),
            DevicePollOutcome::Pending
        );
        assert_eq!(DevicePollOutcome::from_error_code("slow_down", None), DevicePollOutcome::SlowDown);
        assert_eq!(DevicePollOutcome::from_error_code("access_denied", None), DevicePollOutcome::Denied);
        assert_eq!(DevicePollOutcome::from_error_code("expired_token", None), DevicePollOutcome::Expired);
        match DevicePollOutcome::from_error_code("bad_verification_code", Some("nope")) {
            DevicePollOutcome::Failed(msg) => assert_eq!(msg, "bad_verification_code: nope"),
            other => panic!("unexpected {other:?}"),
        }
        let token = device_outcome_from(DeviceTokenResponse {
            access_token: Some("gho_123".into()),
            token_type: Some("bearer".into()),
            scope: Some("repo".into()),
            expires_in: Some(28800),
            ..Default::default()
        });
        match token {
            DevicePollOutcome::Success(t) => {
                assert_eq!(t.access_token, "gho_123");
                assert_eq!(t.scope.as_deref(), Some("repo"));
                assert!(t.saved_at_epoch_ms.is_some());
                assert!(!t.is_expired(now_ms()));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn primary_download_falls_back_on_error_or_digest_mismatch() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::thread;

        fn serve_once(status: u16, body: &'static [u8]) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let _ = stream.read(&mut buf);
                    let head = format!(
                        "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                }
            });
            format!("http://{addr}/asset.bin")
        }

        let root = std::env::temp_dir().join(format!("kormi-core-fallback-{}", std::process::id()));
        let _ = fs::create_dir_all(&root);
        let client = KormiClient::new();
        let good = b"fallback-bytes".to_vec();
        let good_digest = {
            let mut hasher = Sha256::new();
            hasher.update(&good);
            hex::encode(hasher.finalize())
        };

        // 1. Primary fails with HTTP 500 -> fallback succeeds.
        let primary = serve_once(500, b"boom");
        let fallback = serve_once(200, b"fallback-bytes");
        let dest = root.join("err-fallback.bin");
        let outcome = client
            .download_asset_primary_fallback(&primary, Some(&fallback), &dest, None, None, &mut |_| {})
            .unwrap();
        assert_eq!(fs::read(&dest).unwrap(), good);
        assert_eq!(outcome.bytes, good.len() as u64);

        // 2. Primary serves wrong bytes -> DigestMismatch triggers a direct fallback that verifies.
        let wrong_primary = serve_once(200, b"mirror-tampered-bytes");
        let right_fallback = serve_once(200, b"fallback-bytes");
        let dest2 = root.join("digest-fallback.bin");
        let outcome = client
            .download_asset_primary_fallback(
                &wrong_primary,
                Some(&right_fallback),
                &dest2,
                Some(&good_digest),
                None,
                &mut |_| {},
            )
            .unwrap();
        assert!(outcome.digest_verified);
        assert_eq!(fs::read(&dest2).unwrap(), good);

        // 3. No fallback -> the primary error is returned (digest mismatch reports both digests).
        let mismatch_primary = serve_once(200, b"mirror-tampered-bytes");
        let dest3 = root.join("no-fallback.bin");
        match client.download_asset_primary_fallback(&mismatch_primary, None, &dest3, Some(&good_digest), None, &mut |_| {}) {
            Err(KormiError::DigestMismatch { expected, .. }) => assert_eq!(expected, good_digest),
            other => panic!("expected digest mismatch, got {other:?}"),
        }
        assert!(!dest3.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn github_api_path_validation_and_auth_hosts_are_strict() {
        for bad in [
            "http://127.0.0.1:8080/steal",
            "https://evil.example/steal",
            "HTTPS://EVIL.EXAMPLE/steal",
            "  http://evil.example/steal",
            "//evil.example/steal",
            "\\\\evil.example\\share",
            "\\/evil.example/steal",
        ] {
            let err = validate_github_api_path(bad).unwrap_err();
            assert!(matches!(err, KormiError::InvalidInput(_)), "{bad}: {err:?}");
        }
        for good in [
            "user",
            "user/starred/owner/repo",
            "repos/owner/name/issues",
            "/repos/owner/name",
            "search/repositories",
        ] {
            assert!(validate_github_api_path(good).is_ok(), "{good}");
        }

        // Only GitHub hosts (or the configured API origin host) may receive the bearer token.
        for host in ["api.github.com", "github.com", "uploads.github.com", "API.GITHUB.COM"] {
            assert!(github_auth_allowed(host, "https://api.github.com"), "{host}");
        }
        for host in [
            "evil.example",
            "raw.githubusercontent.com",
            "api.github.com.evil.example",
            "github.com.evil.example",
            "127.0.0.1",
        ] {
            assert!(!github_auth_allowed(host, "https://api.github.com"), "{host}");
        }
        // Configured override origins (mock servers in tests, enterprise origins) are allowed.
        assert!(github_auth_allowed("127.0.0.1", "http://127.0.0.1:8080"));
        assert!(github_auth_allowed("ghe.example", "https://ghe.example/api/v3"));
        assert!(!github_auth_allowed("other.example", "http://127.0.0.1:8080"));
    }

    #[test]
    fn github_request_attaches_bearer_only_to_configured_origin_and_rejects_absolute_urls() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;
        use std::thread;

        // One-shot mock GitHub API origin.
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let api_addr = api.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<String>();
        let api_thread = thread::spawn(move || {
            if let Ok((mut stream, _)) = api.accept() {
                let mut buf = [0u8; 4096];
                let read = stream.read(&mut buf).unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]).into_owned();
                let _ = tx.send(request);
                let body = b"{}";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        // Listener for a crafted absolute URL target; it must never be contacted.
        let attacker = TcpListener::bind("127.0.0.1:0").unwrap();
        attacker.set_nonblocking(true).unwrap();
        let attacker_addr = attacker.local_addr().unwrap();

        let mut cfg = ClientConfig::default();
        cfg.github_api_origin = format!("http://{api_addr}");
        let client = KormiClient::with_config(cfg.clone()).unwrap();
        client.set_github_token(Some("ghp_github_request_secret"));

        // (a) Normal relative request receives the bearer token on the configured origin.
        let resp = client
            .github_request(
                "GET",
                "user/starred/owner/repo",
                &[("page", "2".to_string())],
                STARRED_MEDIA_TYPE,
                RequestBody::None,
                false,
            )
            .unwrap();
        assert_eq!(resp.status, 200);
        let request = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let lower = request.to_ascii_lowercase();
        assert!(
            lower.starts_with("get /user/starred/owner/repo?page=2 http/1.1\r\n"),
            "unexpected request line: {request}"
        );
        assert!(
            lower.contains("authorization: bearer ghp_github_request_secret"),
            "bearer token missing on relative request: {request}"
        );
        assert!(lower.contains("accept: application/vnd.github.star+json"), "{request}");
        api_thread.join().unwrap();

        // (b) A crafted absolute URL is rejected locally before any connection is opened, with
        // or without a token configured.
        let absolute = format!("http://{attacker_addr}/steal");
        for bad in [
            absolute.clone(),
            format!("HTTPS://{attacker_addr}/steal"),
            format!("  http://{attacker_addr}/steal"),
            format!("//{attacker_addr}/steal"),
        ] {
            let err = client
                .github_request("GET", &bad, &[("page", "1".to_string())], GITHUB_JSON_ACCEPT, RequestBody::None, false)
                .unwrap_err();
            assert!(matches!(err, KormiError::InvalidInput(_)), "{bad}: {err:?}");
        }
        let anonymous = KormiClient::with_config(cfg).unwrap();
        let err = anonymous
            .github_request("GET", &absolute, &[], GITHUB_JSON_ACCEPT, RequestBody::None, false)
            .unwrap_err();
        assert!(matches!(err, KormiError::InvalidInput(_)), "{err:?}");
        thread::sleep(Duration::from_millis(50));
        assert!(attacker.accept().is_err(), "absolute URL target must never be contacted");
    }
}
