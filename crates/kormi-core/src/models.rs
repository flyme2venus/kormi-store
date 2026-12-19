//! Wire and UI data models for Kormi Store (matching the Komi Store backend wire formats).
//!
//! Raw `*`-prefixed wire shapes mirror the JSON contracts of the backend
//! (`api.github-store.org/v1`), GitHub REST and Forgejo (`/api/v1`) as consumed by the
//! upstream Kotlin client (`core/data/dto/*.kt`). `RepoSummary` and the paging structs are
//! the unified, serialisable shapes the UI works with; the `From`/`to_summary` impls do
//! the mapping. Every struct is tolerant of missing or `null` fields.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

// ---------------------------------------------------------------------------
// serde helpers
// ---------------------------------------------------------------------------

/// Deserialises a missing-or-`null` value into `T::default()`.
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn is_false(v: &bool) -> bool {
    !*v
}

// ---------------------------------------------------------------------------
// errors
// ---------------------------------------------------------------------------

/// How the caller should read a failed call. Mirrors the upstream fallback policy
/// (`shouldFallbackToGithubOrRethrow`) on the variants the backend produces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KormiError {
    /// Non-2xx response. `code` is the backend/API `error` field when the body had one.
    Http {
        status: u16,
        code: Option<String>,
        message: String,
        retry_after_secs: Option<u64>,
    },
    /// HTTP 429, or a GitHub 403 with `X-RateLimit-Remaining: 0`.
    RateLimited(RateLimit),
    /// Transport failure: DNS, connect, TLS, proxy, timeout or read error.
    Network(String),
    /// A 2xx body could not be decoded as the expected JSON.
    Decode(String),
    /// Local file-system failure.
    Io(String),
    /// Downloaded bytes did not match the expected SHA-256 digest.
    DigestMismatch { expected: String, actual: String },
    /// Review API failure, with the docs/agents/reviews.md error mapping.
    Review(ReviewFailure),
    /// Caller passed something invalid (unknown sort, bad proxy URL, ...).
    InvalidInput(String),
    /// The requested local resource (file, executable, uninstall command) is missing.
    NotFound(String),
    /// Not available on this platform.
    Unsupported(String),
}

impl KormiError {
    /// Whether the backend failure should be retried against GitHub directly.
    ///
    /// Transport/5xx/decode failures always fall back; a 4xx only falls back for a
    /// signed-in user on 401/403/404; a 429 never falls back (the limit is shared).
    pub fn allows_github_fallback(&self, signed_in: bool) -> bool {
        match self {
            KormiError::RateLimited(_) => false,
            KormiError::Http { status, .. } => {
                (500..=599).contains(status) || (signed_in && matches!(status, 401 | 403 | 404))
            }
            KormiError::Network(_) | KormiError::Decode(_) => true,
            _ => false,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            KormiError::Http { status, .. } => Some(*status),
            KormiError::RateLimited(_) => Some(429),
            KormiError::Review(f) if f.kind == ReviewErrorKind::AuthRequired => Some(401),
            KormiError::Review(f) if f.kind == ReviewErrorKind::RateLimited => Some(429),
            _ => None,
        }
    }
}

impl fmt::Display for KormiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KormiError::Http { status, code, message, .. } => {
                write!(f, "HTTP {status}")?;
                if let Some(code) = code {
                    write!(f, " ({code})")?;
                }
                if !message.is_empty() {
                    write!(f, ": {message}")?;
                }
                Ok(())
            }
            KormiError::RateLimited(limit) => write!(f, "rate limited: {limit}"),
            KormiError::Network(msg) => write!(f, "network error: {msg}"),
            KormiError::Decode(msg) => write!(f, "decode error: {msg}"),
            KormiError::Io(msg) => write!(f, "io error: {msg}"),
            KormiError::DigestMismatch { expected, actual } => {
                write!(f, "digest mismatch: expected {expected}, got {actual}")
            }
            KormiError::Review(err) => write!(f, "{err}"),
            KormiError::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            KormiError::NotFound(msg) => write!(f, "not found: {msg}"),
            KormiError::Unsupported(msg) => write!(f, "unsupported: {msg}"),
        }
    }
}

impl std::error::Error for KormiError {}

impl From<std::io::Error> for KormiError {
    fn from(value: std::io::Error) -> Self {
        KormiError::Io(value.to_string())
    }
}

impl From<serde_json::Error> for KormiError {
    fn from(value: serde_json::Error) -> Self {
        KormiError::Decode(value.to_string())
    }
}

/// Where a rate limit reading came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RateLimitSource {
    #[default]
    GitHub,
    Backend,
    Forgejo,
}

/// Best-effort rate limit information parsed from headers and 429 bodies.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RateLimit {
    pub source: RateLimitSource,
    /// `X-RateLimit-Limit`.
    pub limit: Option<u32>,
    /// `X-RateLimit-Remaining`.
    pub remaining: Option<u32>,
    /// `X-RateLimit-Reset` (epoch seconds).
    pub reset_epoch_secs: Option<u64>,
    /// `Retry-After` header or `retry_after` body field (seconds).
    pub retry_after_secs: Option<u64>,
    /// `X-RateLimit-Resource`.
    pub resource: Option<String>,
    /// Backend 429 `error` tag, e.g. `cooldown` / `budget_exhausted` for repo refresh,
    /// `rate_limited` for reviews.
    pub error_code: Option<String>,
}

impl RateLimit {
    /// Epoch second after which the limit should have reset, when known.
    pub fn reset_or_now(&self, now_secs: u64) -> u64 {
        self.reset_epoch_secs
            .or_else(|| self.retry_after_secs.map(|s| now_secs.saturating_add(s)))
            .unwrap_or(now_secs)
    }
}

impl fmt::Display for RateLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.remaining, self.limit) {
            (Some(rem), Some(limit)) => write!(f, "{rem}/{limit} left")?,
            _ => write!(f, "no readings")?,
        }
        if let Some(retry) = self.retry_after_secs {
            write!(f, ", retry after {retry}s")?;
        }
        if let Some(reset) = self.reset_epoch_secs {
            write!(f, ", resets at {reset}")?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// auth
// ---------------------------------------------------------------------------

/// GitHub device-flow start (`POST /v1/auth/device/start` or `POST github.com/login/device/code`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceStart {
    #[serde(deserialize_with = "null_default")]
    pub device_code: String,
    #[serde(deserialize_with = "null_default")]
    pub user_code: String,
    #[serde(deserialize_with = "null_default")]
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    #[serde(default = "default_device_interval", deserialize_with = "null_default")]
    pub interval: u32,
    #[serde(deserialize_with = "null_default")]
    pub expires_in: u64,
}

fn default_device_interval() -> u32 {
    5
}

/// Wire shape of GitHub's `access_token` response (success and error bodies share it).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceTokenResponse {
    pub access_token: Option<String>,
    pub token_type: Option<String>,
    pub scope: Option<String>,
    pub expires_in: Option<u64>,
    pub refresh_token: Option<String>,
    pub refresh_token_expires_in: Option<u64>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

impl DeviceTokenResponse {
    pub fn error_code(&self) -> Option<&str> {
        self.error.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

/// A signed-in GitHub token as persisted by the store. `Debug` redacts the secret.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredToken {
    pub access_token: String,
    pub token_type: String,
    pub scope: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_in_secs: Option<u64>,
    pub refresh_token_expires_in_secs: Option<u64>,
    /// Epoch milliseconds when the token was saved.
    pub saved_at_epoch_ms: Option<i64>,
    /// GitHub login resolved when available.
    pub login: Option<String>,
}

impl fmt::Debug for StoredToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredToken")
            .field("access_token", &"<redacted>")
            .field("token_type", &self.token_type)
            .field("scope", &self.scope)
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "<redacted>"))
            .field("expires_in_secs", &self.expires_in_secs)
            .field("refresh_token_expires_in_secs", &self.refresh_token_expires_in_secs)
            .field("saved_at_epoch_ms", &self.saved_at_epoch_ms)
            .field("login", &self.login)
            .finish()
    }
}

impl StoredToken {
    pub fn new(access_token: impl Into<String>, token_type: impl Into<String>, now_ms: i64) -> Self {
        StoredToken {
            access_token: access_token.into(),
            token_type: token_type.into(),
            saved_at_epoch_ms: Some(now_ms),
            ..Default::default()
        }
    }

    /// Builds a stored token from a GitHub `access_token` payload; `None` when no token was present.
    pub fn from_response(response: &DeviceTokenResponse, now_ms: i64) -> Option<Self> {
        let access = response.access_token.as_deref()?.trim();
        if access.is_empty() {
            return None;
        }
        Some(StoredToken {
            access_token: access.to_string(),
            token_type: response.token_type.clone().unwrap_or_else(|| "bearer".to_string()),
            scope: response.scope.clone(),
            refresh_token: response.refresh_token.clone(),
            expires_in_secs: response.expires_in,
            refresh_token_expires_in_secs: response.refresh_token_expires_in,
            saved_at_epoch_ms: Some(now_ms),
            login: None,
        })
    }

    /// Expiry check mirroring upstream `DefaultTokenStore.isTokenExpired`: no expiry data means not expired.
    pub fn is_expired(&self, now_ms: i64) -> bool {
        match (self.saved_at_epoch_ms, self.expires_in_secs) {
            (Some(saved), Some(expires_in)) => {
                now_ms > saved.saturating_add((expires_in as i64).saturating_mul(1000))
            }
            _ => false,
        }
    }

    /// Trims and returns the access token when non-empty.
    pub fn access_token_trimmed(&self) -> Option<&str> {
        let t = self.access_token.trim();
        if t.is_empty() { None } else { Some(t) }
    }
}

/// Result of one device-flow poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePollOutcome {
    Success(StoredToken),
    Pending,
    SlowDown,
    Denied,
    Expired,
    Failed(String),
}

impl DevicePollOutcome {
    /// Maps an OAuth device-flow error code (GitHub or backend) to an outcome.
    pub fn from_error_code(code: &str, description: Option<&str>) -> DevicePollOutcome {
        match code.trim() {
            "authorization_pending" => DevicePollOutcome::Pending,
            "slow_down" => DevicePollOutcome::SlowDown,
            "access_denied" => DevicePollOutcome::Denied,
            "expired_token" => DevicePollOutcome::Expired,
            other => {
                let msg = match description.map(str::trim).filter(|d| !d.is_empty()) {
                    Some(desc) => format!("{other}: {desc}"),
                    None => other.to_string(),
                };
                DevicePollOutcome::Failed(msg)
            }
        }
    }
}

/// Why a pasted personal access token was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatRejectedKind {
    /// GitHub answered 401.
    BadCredentials,
    /// GitHub answered 403 (usually a missing scope).
    InsufficientScope,
    /// Any other 4xx status.
    Other(u16),
}

/// Result of checking a token against GitHub `GET /user`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatValidation {
    Valid {
        login: Option<String>,
        scopes: Vec<String>,
        rate_limit_remaining: Option<u32>,
    },
    Rejected(PatRejectedKind),
    /// GitHub could not be reached (network error or 5xx). Upstream persists the token optimistically.
    Unreachable(String),
}

// ---------------------------------------------------------------------------
// repository / discovery
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Default)]
pub enum DiscoveryPlatform {
    #[default]
    All,
    Android,
    Macos,
    Windows,
    Linux,
    Ios,
}

impl DiscoveryPlatform {
    /// Mirrors upstream `DiscoveryPlatform.selectablePlatforms`.
    pub const SELECTABLE: [DiscoveryPlatform; 5] = [
        DiscoveryPlatform::Android,
        DiscoveryPlatform::Macos,
        DiscoveryPlatform::Windows,
        DiscoveryPlatform::Linux,
        DiscoveryPlatform::Ios,
    ];

    pub fn from_name(name: &str) -> DiscoveryPlatform {
        match name {
            "Android" => DiscoveryPlatform::Android,
            "Macos" => DiscoveryPlatform::Macos,
            "Windows" => DiscoveryPlatform::Windows,
            "Linux" => DiscoveryPlatform::Linux,
            "Ios" => DiscoveryPlatform::Ios,
            _ => DiscoveryPlatform::All,
        }
    }

    /// Backend/GitHub platform slug. `All` has none.
    pub fn api_slug(self) -> Option<&'static str> {
        match self {
            DiscoveryPlatform::All => None,
            DiscoveryPlatform::Android => Some("android"),
            DiscoveryPlatform::Macos => Some("macos"),
            DiscoveryPlatform::Windows => Some("windows"),
            DiscoveryPlatform::Linux => Some("linux"),
            DiscoveryPlatform::Ios => Some("ios"),
        }
    }

    pub fn from_api_slug(slug: &str) -> DiscoveryPlatform {
        match slug.trim().to_ascii_lowercase().as_str() {
            "android" => DiscoveryPlatform::Android,
            "macos" => DiscoveryPlatform::Macos,
            "windows" => DiscoveryPlatform::Windows,
            "linux" => DiscoveryPlatform::Linux,
            "ios" => DiscoveryPlatform::Ios,
            _ => DiscoveryPlatform::All,
        }
    }

    /// URL path/JSON key form used by backend `platformReleases` (`android`, `windows`, ...).
    pub fn key(self) -> &'static str {
        match self {
            DiscoveryPlatform::All => "all",
            other => other.api_slug().unwrap_or("all"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SortBy {
    MostStars,
    MostForks,
    #[default]
    BestMatch,
    RecentlyUpdated,
    RecentlyReleased,
}

impl SortBy {
    /// Backend `/v1/search` `sort` value; `None` means "do not use the backend for this sort".
    pub fn backend_sort(self) -> Option<&'static str> {
        match self {
            SortBy::MostStars => Some("stars"),
            SortBy::BestMatch => Some("relevance"),
            SortBy::RecentlyUpdated => Some("updated"),
            SortBy::RecentlyReleased => Some("releases"),
            SortBy::MostForks => None,
        }
    }

    /// GitHub `/search/repositories` `sort` value (mirrors upstream `SortBy.toGithubSortParam`).
    pub fn github_sort(self) -> Option<&'static str> {
        match self {
            SortBy::MostStars => Some("stars"),
            SortBy::MostForks => Some("forks"),
            SortBy::BestMatch => None,
            SortBy::RecentlyUpdated | SortBy::RecentlyReleased => Some("updated"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SortOrder {
    #[default]
    Descending,
    Ascending,
}

impl SortOrder {
    pub fn github_param(self) -> &'static str {
        match self {
            SortOrder::Descending => "desc",
            SortOrder::Ascending => "asc",
        }
    }
}

/// Backend feed category for the Explore feed (`/v1/feed`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum FeedCategory {
    #[default]
    All,
    Ai,
    Privacy,
    Networking,
    Media,
    Social,
    Reading,
    Tools,
}

impl FeedCategory {
    pub fn matches(self, topic_codes: &[String]) -> bool {
        if self == FeedCategory::All {
            return true;
        }
        if topic_codes.is_empty() {
            return false;
        }
        topic_codes
            .iter()
            .any(|code| self.topic_codes().contains(&code.to_ascii_lowercase().as_str()))
    }

    pub fn topic_codes(self) -> &'static [&'static str] {
        match self {
            FeedCategory::All => &[],
            FeedCategory::Ai => &["ai"],
            FeedCategory::Privacy => &["privacy", "security"],
            FeedCategory::Networking => &["networking", "browser", "messaging"],
            FeedCategory::Media => &["audio", "video", "photo"],
            FeedCategory::Social => &["social"],
            FeedCategory::Reading => &["reader", "notes"],
            FeedCategory::Tools => &["launcher", "backup", "self-hosted"],
        }
    }
}

/// Chart lists served by backend `GET /v1/categories/{slug}/{platform}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HomeCategory {
    Trending,
    HotRelease,
    MostPopular,
}

impl HomeCategory {
    pub fn api_slug(self) -> &'static str {
        match self {
            HomeCategory::Trending => "trending",
            HomeCategory::HotRelease => "new-releases",
            HomeCategory::MostPopular => "most-popular",
        }
    }
}

/// Topic lists served by backend `GET /v1/topics/{slug}/{platform}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TopicCategory {
    Privacy,
    Media,
    Productivity,
    Networking,
    DevTools,
}

impl TopicCategory {
    pub fn api_slug(self) -> &'static str {
        match self {
            TopicCategory::Privacy => "privacy",
            TopicCategory::Media => "media",
            TopicCategory::Productivity => "productivity",
            TopicCategory::Networking => "networking",
            TopicCategory::DevTools => "dev-tools",
        }
    }
}

/// Owner inside both the backend and GitHub/Forgejo payloads. Accepts camelCase and snake_case.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoOwner {
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub login: String,
    #[serde(alias = "avatar_url", deserialize_with = "null_default")]
    pub avatar_url: String,
    #[serde(alias = "html_url")]
    pub html_url: Option<String>,
}

impl RepoOwner {
    pub fn html_url_or_default(&self) -> String {
        self.html_url
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("https://github.com/{}", self.login))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoLicense {
    #[serde(alias = "spdx_id")]
    pub spdx_id: Option<String>,
    pub name: Option<String>,
}

/// Rating summary carried on every backend repo response (`rating: {average, count} | null`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoRating {
    #[serde(deserialize_with = "null_default")]
    pub average: f64,
    #[serde(deserialize_with = "null_default")]
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlatformRelease {
    pub tag: Option<String>,
    pub published_at: Option<String>,
}

/// Unified repo card/detail model used by the UI and local caches.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RepoSummary {
    pub id: i64,
    pub name: String,
    pub full_name: String,
    pub owner: RepoOwner,
    pub description: Option<String>,
    pub default_branch: String,
    pub html_url: String,
    pub stargazers_count: u32,
    pub forks_count: u32,
    pub open_issues_count: u32,
    pub language: Option<String>,
    pub topics: Vec<String>,
    pub topic_codes: Vec<String>,
    pub releases_url: Option<String>,
    pub updated_at: Option<String>,
    pub pushed_at: Option<String>,
    pub created_at: Option<String>,
    pub latest_release_date: Option<String>,
    pub latest_release_tag: Option<String>,
    pub release_recency_days: Option<i32>,
    pub release_recency_text: Option<String>,
    pub download_count: u64,
    pub daily_stars: Option<i32>,
    pub trending_score: Option<f64>,
    pub popularity_score: Option<f64>,
    pub available_platforms: Vec<DiscoveryPlatform>,
    pub platform_releases: BTreeMap<String, PlatformRelease>,
    pub rating: Option<RepoRating>,
    pub license: Option<RepoLicense>,
    /// Set for Forgejo/Codeberg and custom forge repositories; `None` means GitHub.
    pub source_host: Option<String>,
    /// True when this item was produced by the direct-GitHub fallback (not the backend).
    #[serde(default, skip_serializing_if = "is_false")]
    pub from_github_direct: bool,
}

impl RepoSummary {
    /// Latest release date for a platform, falling back to the overall latest release date.
    pub fn release_date_for(&self, platform: DiscoveryPlatform) -> Option<&str> {
        self.platform_releases
            .get(platform.key())
            .and_then(|r| r.published_at.as_deref())
            .filter(|s| !s.is_empty())
            .or(self.latest_release_date.as_deref().filter(|s| !s.is_empty()))
    }

    /// Latest release tag for a platform, falling back to the overall latest release tag.
    pub fn release_tag_for(&self, platform: DiscoveryPlatform) -> Option<&str> {
        self.platform_releases
            .get(platform.key())
            .and_then(|r| r.tag.as_deref())
            .filter(|s| !s.is_empty())
            .or(self.latest_release_tag.as_deref().filter(|s| !s.is_empty()))
    }

    pub fn is_foreign_source(&self) -> bool {
        self.source_host.is_some() || repo_id_codec::is_foreign_source(self.id)
    }

    pub fn display_title(&self) -> &str {
        if self.name.is_empty() { &self.full_name } else { &self.name }
    }
}

/// Backend `BackendRepoResponse` (`/v1/search`, `/v1/search/explore`, `/v1/feed`, `/v1/repo`,
/// `/v1/categories/...`, `/v1/topics/...`, `/v1/users/{user}/repos` is GitHub-shaped instead).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackendRepo {
    #[serde(deserialize_with = "null_default")]
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub full_name: String,
    #[serde(deserialize_with = "null_default")]
    pub owner: RepoOwner,
    pub description: Option<String>,
    pub default_branch: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub html_url: String,
    #[serde(deserialize_with = "null_default")]
    pub stargazers_count: u32,
    #[serde(deserialize_with = "null_default")]
    pub forks_count: u32,
    #[serde(deserialize_with = "null_default")]
    pub open_issues_count: u32,
    pub license: Option<RepoLicense>,
    pub language: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub topics: Vec<String>,
    #[serde(deserialize_with = "null_default")]
    pub topic_codes: Vec<String>,
    pub releases_url: Option<String>,
    pub updated_at: Option<String>,
    pub pushed_at: Option<String>,
    pub created_at: Option<String>,
    pub latest_release_date: Option<String>,
    pub latest_release_tag: Option<String>,
    pub release_recency: Option<i32>,
    pub release_recency_text: Option<String>,
    pub daily_stars: Option<i32>,
    pub trending_score: Option<f64>,
    pub popularity_score: Option<f64>,
    #[serde(deserialize_with = "null_default")]
    pub has_installers_android: bool,
    #[serde(deserialize_with = "null_default")]
    pub has_installers_windows: bool,
    #[serde(deserialize_with = "null_default")]
    pub has_installers_macos: bool,
    #[serde(deserialize_with = "null_default")]
    pub has_installers_linux: bool,
    pub platform_releases: Option<BTreeMap<String, PlatformRelease>>,
    #[serde(deserialize_with = "null_default")]
    pub download_count: u64,
    pub rating: Option<RepoRating>,
}

impl BackendRepo {
    /// Maps the wire payload to the unified model, mirroring upstream `BackendRepoMapper.toSummary`.
    pub fn to_summary(&self) -> RepoSummary {
        let full_name = if self.full_name.is_empty() {
            format!("{}/{}", self.owner.login, self.name)
        } else {
            self.full_name.clone()
        };
        let owner = RepoOwner {
            id: self.owner.id,
            login: self.owner.login.clone(),
            avatar_url: self.owner.avatar_url.clone(),
            html_url: self.owner.html_url.clone().or_else(|| {
                if self.owner.login.is_empty() {
                    None
                } else {
                    Some(format!("https://github.com/{}", self.owner.login))
                }
            }),
        };
        let mut available_platforms = Vec::new();
        if self.has_installers_android {
            available_platforms.push(DiscoveryPlatform::Android);
        }
        if self.has_installers_windows {
            available_platforms.push(DiscoveryPlatform::Windows);
        }
        if self.has_installers_macos {
            available_platforms.push(DiscoveryPlatform::Macos);
        }
        if self.has_installers_linux {
            available_platforms.push(DiscoveryPlatform::Linux);
        }
        RepoSummary {
            id: self.id,
            name: self.name.clone(),
            full_name: full_name.clone(),
            owner,
            description: self.description.clone(),
            default_branch: self.default_branch.clone().unwrap_or_else(|| "main".to_string()),
            html_url: self.html_url.clone(),
            stargazers_count: self.stargazers_count,
            forks_count: self.forks_count,
            open_issues_count: self.open_issues_count,
            language: self.language.clone(),
            topics: self.topics.clone(),
            topic_codes: self.topic_codes.clone(),
            releases_url: self.releases_url.clone().or_else(|| {
                Some(format!("https://api.github.com/repos/{full_name}/releases{{/id}}"))
            }),
            updated_at: self.updated_at.clone(),
            pushed_at: self.pushed_at.clone(),
            created_at: self.created_at.clone(),
            latest_release_date: self.latest_release_date.clone(),
            latest_release_tag: self.latest_release_tag.clone(),
            release_recency_days: self.release_recency,
            release_recency_text: self.release_recency_text.clone(),
            download_count: self.download_count,
            daily_stars: self.daily_stars,
            trending_score: self.trending_score,
            popularity_score: self.popularity_score,
            available_platforms,
            platform_releases: self.platform_releases.clone().unwrap_or_default(),
            rating: self.rating,
            license: self.license.clone(),
            source_host: None,
            from_github_direct: false,
        }
    }
}

/// Backend `POST /v1/repo/{owner}/{name}/refresh` and `GET /v1/repo/{owner}/{name}` share this shape.
pub type BackendRepoResponse = BackendRepo;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackendExploreResponse {
    #[serde(deserialize_with = "null_default")]
    pub items: Vec<BackendRepo>,
    #[serde(deserialize_with = "null_default")]
    pub page: u32,
    #[serde(deserialize_with = "null_default")]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackendFeedResponse {
    #[serde(deserialize_with = "null_default")]
    pub items: Vec<BackendRepo>,
    #[serde(deserialize_with = "null_default")]
    pub page: u32,
    #[serde(deserialize_with = "null_default")]
    pub has_more: bool,
    pub generated_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub rotation: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackendSearchResponse {
    #[serde(deserialize_with = "null_default")]
    pub items: Vec<BackendRepo>,
    #[serde(deserialize_with = "null_default")]
    pub total_hits: u32,
    #[serde(deserialize_with = "null_default")]
    pub processing_time_ms: u32,
    pub source: Option<String>,
    pub passthrough_attempted: Option<bool>,
}

/// GitHub REST repository payload (`GET /repos/{owner}/{name}`, `/repositories/{id}`,
/// `/search/repositories` items, `/users/{user}/repos` items, backend `/v1/users/{user}/repos` items).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GithubRepo {
    #[serde(deserialize_with = "null_default")]
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub full_name: String,
    #[serde(deserialize_with = "null_default")]
    pub owner: RepoOwner,
    pub description: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub default_branch: String,
    #[serde(deserialize_with = "null_default")]
    pub html_url: String,
    #[serde(deserialize_with = "null_default")]
    pub stargazers_count: u32,
    #[serde(deserialize_with = "null_default")]
    pub forks_count: u32,
    #[serde(deserialize_with = "null_default")]
    pub open_issues_count: u32,
    pub language: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub topics: Vec<String>,
    pub releases_url: Option<String>,
    pub updated_at: Option<String>,
    pub pushed_at: Option<String>,
    pub created_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub fork: bool,
    #[serde(deserialize_with = "null_default")]
    pub private: bool,
    #[serde(deserialize_with = "null_default")]
    pub archived: bool,
    #[serde(deserialize_with = "null_default")]
    pub has_downloads: bool,
    pub license: Option<RepoLicense>,
    pub homepage: Option<String>,
    pub size: Option<u64>,
}

impl GithubRepo {
    pub fn to_summary(&self) -> RepoSummary {
        let full_name = if self.full_name.is_empty() {
            format!("{}/{}", self.owner.login, self.name)
        } else {
            self.full_name.clone()
        };
        RepoSummary {
            id: self.id,
            name: self.name.clone(),
            full_name: full_name.clone(),
            owner: self.owner.clone(),
            description: self.description.clone(),
            default_branch: if self.default_branch.is_empty() {
                "main".to_string()
            } else {
                self.default_branch.clone()
            },
            html_url: self.html_url.clone(),
            stargazers_count: self.stargazers_count,
            forks_count: self.forks_count,
            open_issues_count: self.open_issues_count,
            language: self.language.clone(),
            topics: self.topics.clone(),
            topic_codes: Vec::new(),
            releases_url: self.rescued_releases_url(),
            updated_at: self.updated_at.clone(),
            pushed_at: self.pushed_at.clone(),
            created_at: self.created_at.clone(),
            latest_release_date: None,
            latest_release_tag: None,
            release_recency_days: None,
            release_recency_text: None,
            download_count: 0,
            daily_stars: None,
            trending_score: None,
            popularity_score: None,
            available_platforms: Vec::new(),
            platform_releases: BTreeMap::new(),
            rating: None,
            license: self.license.clone(),
            source_host: None,
            from_github_direct: true,
        }
    }

    fn rescued_releases_url(&self) -> Option<String> {
        self.releases_url.clone().or_else(|| {
            let full = if self.full_name.is_empty() {
                format!("{}/{}", self.owner.login, self.name)
            } else {
                self.full_name.clone()
            };
            if full == "/" || full.is_empty() {
                None
            } else {
                Some(format!("https://api.github.com/repos/{full}/releases{{/id}}"))
            }
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GithubSearchResponse {
    #[serde(deserialize_with = "null_default")]
    pub total_count: u32,
    #[serde(deserialize_with = "null_default")]
    pub incomplete_results: bool,
    #[serde(deserialize_with = "null_default")]
    pub items: Vec<GithubRepo>,
}

/// Forgejo/Gitea repository payload (`GET /api/v1/repos/{owner}/{repo}`, `/repos/search` `data` items).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ForgejoRepo {
    #[serde(deserialize_with = "null_default")]
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    pub full_name: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub owner: RepoOwner,
    pub description: Option<String>,
    pub default_branch: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub html_url: String,
    #[serde(deserialize_with = "null_default")]
    pub stars_count: u32,
    #[serde(deserialize_with = "null_default")]
    pub forks_count: u32,
    pub language: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub archived: bool,
    #[serde(deserialize_with = "null_default")]
    pub fork: bool,
    pub updated_at: Option<String>,
    pub pushed_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub open_issues_count: u32,
    #[serde(default, deserialize_with = "null_default")]
    pub topics: Vec<String>,
}

impl ForgejoRepo {
    /// Maps a Forgejo repo to the unified model. The repo id is packed with the host fingerprint
    /// like upstream `RepoIdCodec.encode`, so Forgejo ids never collide with GitHub numeric ids.
    pub fn to_summary(&self, host: &str) -> RepoSummary {
        let full_name = self
            .full_name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("{}/{}", self.owner.login, self.name));
        let host_norm = normalize_host(host);
        RepoSummary {
            id: repo_id_codec::encode(Some(&host_norm), self.id),
            name: self.name.clone(),
            full_name,
            owner: self.owner.clone(),
            description: self.description.clone(),
            default_branch: self
                .default_branch
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "main".to_string()),
            html_url: self.html_url.clone(),
            stargazers_count: self.stars_count,
            forks_count: self.forks_count,
            open_issues_count: self.open_issues_count,
            language: self.language.clone(),
            topics: self.topics.clone(),
            topic_codes: Vec::new(),
            releases_url: if self.html_url.is_empty() {
                None
            } else {
                Some(format!("{}/releases", self.html_url.trim_end_matches('/')))
            },
            updated_at: self.updated_at.clone(),
            pushed_at: self.pushed_at.clone(),
            created_at: None,
            latest_release_date: None,
            latest_release_tag: None,
            release_recency_days: None,
            release_recency_text: None,
            download_count: 0,
            daily_stars: None,
            trending_score: None,
            popularity_score: None,
            available_platforms: Vec::new(),
            platform_releases: BTreeMap::new(),
            rating: None,
            license: None,
            source_host: Some(host_norm),
            from_github_direct: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ForgejoSearchResponse {
    #[serde(deserialize_with = "null_default")]
    pub ok: bool,
    #[serde(deserialize_with = "null_default")]
    pub data: Vec<ForgejoRepo>,
}

// ---------------------------------------------------------------------------
// releases and assets
// ---------------------------------------------------------------------------

/// Release as returned by GitHub (`/repos/{o}/{r}/releases`), the backend (`/v1/releases/{o}/{r}`)
/// and Forgejo (`/api/v1/repos/{o}/{r}/releases`). JSON names stay in the GitHub snake_case form.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Release {
    #[serde(deserialize_with = "null_default")]
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub tag_name: String,
    pub name: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub draft: bool,
    #[serde(deserialize_with = "null_default")]
    pub prerelease: bool,
    pub author: Option<RepoOwner>,
    pub published_at: Option<String>,
    pub created_at: Option<String>,
    pub body: Option<String>,
    pub tarball_url: Option<String>,
    pub zipball_url: Option<String>,
    pub html_url: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    /// `published_at` falling back to `created_at` (mirrors upstream `ReleaseNetwork.toDomain`).
    pub fn published_or_created(&self) -> Option<&str> {
        self.published_at
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.created_at.as_deref().filter(|s| !s.is_empty()))
    }

    /// Effective pre-release flag: the API flag or a pre-release marker in the tag.
    pub fn is_effectively_prerelease(&self) -> bool {
        self.prerelease || tag_looks_prerelease(&self.tag_name)
    }

    pub fn total_downloads(&self) -> u64 {
        self.assets.iter().map(|a| a.download_count).sum()
    }
}

/// Release asset (GitHub, backend, Forgejo). Field names follow the GitHub JSON contract.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReleaseAsset {
    #[serde(deserialize_with = "null_default")]
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    pub content_type: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub size: u64,
    #[serde(deserialize_with = "null_default")]
    pub browser_download_url: String,
    pub uploader: Option<RepoOwner>,
    #[serde(deserialize_with = "null_default")]
    pub download_count: u64,
    /// GitHub now provides `sha256:<hex>` here; older assets and Forgejo leave it null.
    pub digest: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

impl ReleaseAsset {
    pub fn is_msi(&self) -> bool {
        self.name.to_ascii_lowercase().ends_with(".msi")
    }

    pub fn is_exe(&self) -> bool {
        self.name.to_ascii_lowercase().ends_with(".exe")
    }
}

/// Heuristic pre-release tag check (alpha/beta/rc/pre/nightly/dev markers).
pub fn tag_looks_prerelease(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for marker in ["alpha", "beta", "rc", "pre", "nightly", "dev", "canary"] {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(marker) {
            let start = from + pos;
            let end = start + marker.len();
            let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
            let after = &lower[end..];
            let after_ok = after.is_empty()
                || !after.as_bytes()[0].is_ascii_alphanumeric()
                || marker == "rc" && after.as_bytes()[0].is_ascii_digit();
            if before_ok && after_ok {
                return true;
            }
            from = end;
        }
    }
    false
}

// ---------------------------------------------------------------------------
// README
// ---------------------------------------------------------------------------

/// Raw README/file payload from GitHub `/repos/{o}/{r}/readme`, backend `/v1/readme/{o}/{r}`
/// and Forgejo `/api/v1/repos/{o}/{r}/contents/{path}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ReadmeFile {
    pub name: Option<String>,
    pub path: Option<String>,
    pub sha: Option<String>,
    pub size: Option<u64>,
    pub content: Option<String>,
    pub encoding: Option<String>,
    #[serde(rename = "type")]
    pub file_type: Option<String>,
    pub download_url: Option<String>,
    pub html_url: Option<String>,
}

/// Decoded README ready to render.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReadmeDocument {
    pub path: String,
    pub content: String,
    pub download_url: Option<String>,
    pub from_backend: bool,
}

/// Strips ASCII whitespace and decodes standard base64 (GitHub wraps content at 60 chars).
pub fn decode_base64_loose(input: &str) -> Result<Vec<u8>, KormiError> {
    use base64::Engine as _;
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    let engine = base64::engine::general_purpose::STANDARD;
    engine
        .decode(&cleaned)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(&cleaned))
        .map_err(|e| KormiError::Decode(format!("invalid base64 content: {e}")))
}

impl ReadmeFile {
    /// Decodes `content` (base64, tolerant of line breaks) into a `ReadmeDocument`.
    pub fn decode(&self, default_path: &str, from_backend: bool) -> Result<ReadmeDocument, KormiError> {
        let raw = self
            .content
            .as_deref()
            .ok_or_else(|| KormiError::Decode("README payload has no content".to_string()))?;
        let bytes = decode_base64_loose(raw)?;
        let content = String::from_utf8(bytes)
            .map_err(|e| KormiError::Decode(format!("README content is not UTF-8: {e}")))?;
        let path = self
            .path
            .clone()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| default_path.to_string());
        Ok(ReadmeDocument {
            path,
            content,
            download_url: self.download_url.clone(),
            from_backend,
        })
    }
}

// ---------------------------------------------------------------------------
// users
// ---------------------------------------------------------------------------

/// GitHub user profile (GitHub `/users/{login}`, `/user`, backend `/v1/user/{login}`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserProfile {
    #[serde(deserialize_with = "null_default")]
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub login: String,
    pub name: Option<String>,
    pub bio: Option<String>,
    #[serde(alias = "avatarUrl", deserialize_with = "null_default")]
    pub avatar_url: String,
    #[serde(alias = "htmlUrl", deserialize_with = "null_default")]
    pub html_url: String,
    #[serde(deserialize_with = "null_default")]
    pub followers: u32,
    #[serde(deserialize_with = "null_default")]
    pub following: u32,
    #[serde(alias = "publicRepos", deserialize_with = "null_default")]
    pub public_repos: u32,
    pub location: Option<String>,
    pub company: Option<String>,
    pub blog: Option<String>,
    #[serde(alias = "twitterUsername")]
    pub twitter_username: Option<String>,
    pub email: Option<String>,
    #[serde(alias = "publicGists")]
    pub public_gists: Option<u32>,
    #[serde(alias = "createdAt")]
    pub created_at: Option<String>,
    #[serde(alias = "updatedAt")]
    pub updated_at: Option<String>,
    #[serde(rename = "type")]
    pub account_type: Option<String>,
}

impl UserProfile {
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.login)
    }
}

// ---------------------------------------------------------------------------
// GitHub starred repos, issues and pull requests (starring + repo pages)
// ---------------------------------------------------------------------------

/// One entry of `GET /users/{user}/starred` or `GET /user/starred`.
///
/// GitHub wraps entries as `{ "starred_at": "...", "repo": { ... } }` when asked for
/// `application/vnd.github.star+json`; hosts that ignore the media type return bare repository
/// objects. [`parse_starred_page`] accepts both (upstream `parseStarredPage`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StarredRepo {
    pub starred_at: Option<String>,
    pub repo: RepoSummary,
}

/// Parses one GitHub starred page, tolerating both wrapped and bare entries.
pub fn parse_starred_page(body: &str) -> Result<Vec<StarredRepo>, KormiError> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(body)
        .map_err(|e| KormiError::Decode(format!("invalid starred page: {e}")))?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if let Some(repo_value) = entry.get("repo").filter(|value| value.is_object()) {
            let starred_at = entry
                .get("starred_at")
                .and_then(|value| value.as_str())
                .map(str::to_string);
            let repo: GithubRepo = serde_json::from_value(repo_value.clone())
                .map_err(|e| KormiError::Decode(format!("invalid starred repo entry: {e}")))?;
            out.push(StarredRepo {
                starred_at,
                repo: repo.to_summary(),
            });
        } else {
            let repo: GithubRepo = serde_json::from_value(entry)
                .map_err(|e| KormiError::Decode(format!("invalid starred repo entry: {e}")))?;
            out.push(StarredRepo {
                starred_at: None,
                repo: repo.to_summary(),
            });
        }
    }
    Ok(out)
}

/// Issue/PR list filter (upstream `IssueState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IssueState {
    #[default]
    Open,
    Closed,
}

impl IssueState {
    pub fn as_api_value(self) -> &'static str {
        match self {
            IssueState::Open => "open",
            IssueState::Closed => "closed",
        }
    }

    pub fn from_api_value(value: &str) -> Self {
        if value.trim().eq_ignore_ascii_case("closed") {
            IssueState::Closed
        } else {
            IssueState::Open
        }
    }
}

fn default_issue_label_color() -> String {
    "888888".to_string()
}

fn issue_label_color_null_default<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?
        .filter(|color| !color.trim().is_empty())
        .unwrap_or_else(default_issue_label_color))
}

/// Issue/PR label (upstream `IssueLabel`; wire `LabelDto` defaults the color to `888888`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IssueLabel {
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "issue_label_color_null_default")]
    pub color: String,
}

impl Default for IssueLabel {
    fn default() -> Self {
        IssueLabel {
            name: String::new(),
            color: default_issue_label_color(),
        }
    }
}

/// Tolerant summary of a GitHub issue/PR list entry (upstream `IssueDto` -> `RepoIssue` plus
/// `updated_at` / `html_url` / `is_pull_request`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IssueSummary {
    #[serde(deserialize_with = "null_default")]
    pub number: u32,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    /// Lowercase GitHub state (`open` / `closed`).
    #[serde(deserialize_with = "null_default")]
    pub state: String,
    #[serde(deserialize_with = "null_default")]
    pub user_login: String,
    pub user_avatar_url: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub comments: u32,
    #[serde(deserialize_with = "null_default")]
    pub created_at: String,
    pub updated_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub html_url: String,
    /// True when GitHub's `pull_request` object was present (dropped from `list_issues`).
    #[serde(deserialize_with = "null_default")]
    pub is_pull_request: bool,
    #[serde(deserialize_with = "null_default")]
    pub labels: Vec<IssueLabel>,
}

impl IssueSummary {
    pub fn is_closed(&self) -> bool {
        self.state.eq_ignore_ascii_case("closed")
    }
}

/// One page of issues returned by [`crate::KormiClient::list_issues`]. `has_more` mirrors
/// upstream `IssuesPage.hasMore`: the raw GitHub page (including PRs) held `per_page` entries.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IssuesPage {
    #[serde(deserialize_with = "null_default")]
    pub issues: Vec<IssueSummary>,
    #[serde(deserialize_with = "null_default")]
    pub has_more: bool,
}

/// Tolerant summary of a GitHub pull request list entry (upstream `PullRequestDto` ->
/// `RepoPullRequest` plus `merged_at` / `updated_at` / `html_url`). `state` is normalized to
/// `open`, `closed` or `merged` (merged wins when `merged_at` is present, like upstream).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PullRequestSummary {
    #[serde(deserialize_with = "null_default")]
    pub number: u32,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub state: String,
    #[serde(deserialize_with = "null_default")]
    pub user_login: String,
    pub user_avatar_url: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub comments: u32,
    #[serde(deserialize_with = "null_default")]
    pub is_draft: bool,
    pub merged_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub created_at: String,
    pub updated_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub html_url: String,
    #[serde(deserialize_with = "null_default")]
    pub labels: Vec<IssueLabel>,
}

impl PullRequestSummary {
    pub fn is_merged(&self) -> bool {
        self.merged_at.is_some() || self.state.eq_ignore_ascii_case("merged")
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct GithubIssueWire {
    #[serde(deserialize_with = "null_default")]
    pub number: u32,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub state: String,
    pub user: Option<RepoOwner>,
    #[serde(deserialize_with = "null_default")]
    pub comments: u32,
    #[serde(deserialize_with = "null_default")]
    pub labels: Vec<IssueLabel>,
    #[serde(deserialize_with = "null_default")]
    pub created_at: String,
    pub updated_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub html_url: String,
    pub pull_request: Option<serde_json::Value>,
}

impl GithubIssueWire {
    pub(crate) fn is_pull_request(&self) -> bool {
        self.pull_request.is_some()
    }

    pub(crate) fn to_summary(&self) -> IssueSummary {
        let state = self.state.trim().to_ascii_lowercase();
        IssueSummary {
            number: self.number,
            title: self.title.clone(),
            state: if state.is_empty() { "open".to_string() } else { state },
            user_login: self.user.as_ref().map(|u| u.login.clone()).unwrap_or_default(),
            user_avatar_url: self
                .user
                .as_ref()
                .map(|u| u.avatar_url.clone())
                .filter(|url| !url.is_empty()),
            comments: self.comments,
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            html_url: self.html_url.clone(),
            is_pull_request: self.is_pull_request(),
            labels: self.labels.clone(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct GithubPullRequestWire {
    #[serde(deserialize_with = "null_default")]
    pub number: u32,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub state: String,
    pub user: Option<RepoOwner>,
    #[serde(deserialize_with = "null_default")]
    pub comments: u32,
    #[serde(deserialize_with = "null_default")]
    pub draft: bool,
    #[serde(deserialize_with = "null_default")]
    pub labels: Vec<IssueLabel>,
    pub merged_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub created_at: String,
    pub updated_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub html_url: String,
}

impl GithubPullRequestWire {
    pub(crate) fn to_summary(&self) -> PullRequestSummary {
        let raw_state = self.state.trim().to_ascii_lowercase();
        let state = if self.merged_at.is_some() {
            "merged".to_string()
        } else if raw_state == "closed" {
            "closed".to_string()
        } else {
            "open".to_string()
        };
        PullRequestSummary {
            number: self.number,
            title: self.title.clone(),
            state,
            user_login: self.user.as_ref().map(|u| u.login.clone()).unwrap_or_default(),
            user_avatar_url: self
                .user
                .as_ref()
                .map(|u| u.avatar_url.clone())
                .filter(|url| !url.is_empty()),
            comments: self.comments,
            is_draft: self.draft,
            merged_at: self.merged_at.clone(),
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            html_url: self.html_url.clone(),
            labels: self.labels.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// paging / search result wrappers
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ExplorePage {
    pub repos: Vec<RepoSummary>,
    pub page: u32,
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FeedPage {
    pub items: Vec<RepoSummary>,
    pub page: u32,
    pub has_more: bool,
    pub generated_at: Option<String>,
    pub rotation: String,
}

/// Which endpoint actually answered a search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchOrigin {
    #[default]
    Backend,
    GitHub,
    Forgejo,
}

/// Where a search should go (`GitHub` uses backend-first with GitHub fallback; `Forgejo(host)` is direct).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchSource {
    GitHub,
    Forgejo(String),
}

impl SearchSource {
    pub fn codeberg() -> SearchSource {
        SearchSource::Forgejo("codeberg.org".to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchRequest {
    pub query: String,
    pub platform: DiscoveryPlatform,
    pub sort: SortBy,
    pub order: SortOrder,
    /// Optional GitHub `language:` qualifier (only used by the direct-GitHub fallback).
    pub language: Option<String>,
    /// 1-based page number.
    pub page: u32,
    /// Backend page size (default 20). The GitHub fallback always asks for 100 per page.
    pub page_size: u32,
    pub source: SearchSource,
}

impl Default for SearchRequest {
    fn default() -> Self {
        SearchRequest {
            query: String::new(),
            platform: DiscoveryPlatform::All,
            sort: SortBy::BestMatch,
            order: SortOrder::Descending,
            language: None,
            page: 1,
            page_size: 20,
            source: SearchSource::GitHub,
        }
    }
}

impl SearchRequest {
    pub fn for_query(query: impl Into<String>) -> Self {
        SearchRequest {
            query: query.into(),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchResult {
    pub items: Vec<RepoSummary>,
    pub page: u32,
    pub has_more: bool,
    pub total_count: Option<u32>,
    pub passthrough_attempted: Option<bool>,
    pub origin: SearchOrigin,
    /// Forgejo host for `SearchOrigin::Forgejo`.
    pub source_host: Option<String>,
}

// ---------------------------------------------------------------------------
// reviews (docs/agents/reviews.md)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ReviewErrorKind {
    #[default]
    Unavailable,
    AuthRequired,
    AuthInvalid,
    AccountTooNew,
    OwnRepo,
    OwnReview,
    Banned,
    NotMaintainer,
    NotModerator,
    RepoNotFound,
    ReviewNotFound,
    InvalidInput,
    RateLimited,
    Network,
}

impl ReviewErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewErrorKind::AuthRequired => "auth_required",
            ReviewErrorKind::AuthInvalid => "auth_invalid",
            ReviewErrorKind::AccountTooNew => "account_too_new",
            ReviewErrorKind::OwnRepo => "own_repo",
            ReviewErrorKind::OwnReview => "own_review",
            ReviewErrorKind::Banned => "banned",
            ReviewErrorKind::NotMaintainer => "not_maintainer",
            ReviewErrorKind::NotModerator => "not_moderator",
            ReviewErrorKind::RepoNotFound => "repo_not_found",
            ReviewErrorKind::ReviewNotFound => "review_not_found",
            ReviewErrorKind::InvalidInput => "invalid_input",
            ReviewErrorKind::RateLimited => "rate_limited",
            ReviewErrorKind::Unavailable => "unavailable",
            ReviewErrorKind::Network => "network",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewFailure {
    pub kind: ReviewErrorKind,
    pub retry_after_secs: Option<u64>,
}

impl ReviewFailure {
    pub fn new(kind: ReviewErrorKind) -> Self {
        ReviewFailure {
            kind,
            retry_after_secs: None,
        }
    }
}

impl fmt::Display for ReviewFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "review request failed: {}", self.kind.as_str())?;
        if let Some(retry) = self.retry_after_secs {
            write!(f, " (retry after {retry}s)")?;
        }
        Ok(())
    }
}

/// Maps a reviews backend error code to a `ReviewErrorKind` per docs/agents/reviews.md.
pub fn review_error_kind_from_code(code: &str, status: u16) -> ReviewErrorKind {
    match code.trim() {
        "auth_required" => ReviewErrorKind::AuthRequired,
        "auth_invalid" => ReviewErrorKind::AuthInvalid,
        "account_too_new" => ReviewErrorKind::AccountTooNew,
        "own_repo" => ReviewErrorKind::OwnRepo,
        "own_review" => ReviewErrorKind::OwnReview,
        "banned" => ReviewErrorKind::Banned,
        "not_maintainer" => ReviewErrorKind::NotMaintainer,
        "not_moderator" => ReviewErrorKind::NotModerator,
        "repo_not_found" => ReviewErrorKind::RepoNotFound,
        "review_not_found" => ReviewErrorKind::ReviewNotFound,
        "invalid_owner" | "invalid_name" | "invalid_host" | "invalid_request" | "payload_too_large"
        | "invalid_rating" | "text_too_long" | "note_too_long" | "invalid_platform"
        | "invalid_reason" => ReviewErrorKind::InvalidInput,
        _ => {
            if status == 401 {
                ReviewErrorKind::AuthInvalid
            } else {
                ReviewErrorKind::Unavailable
            }
        }
    }
}

/// Identifies the repository a review belongs to. `host` is `None` for GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewTarget {
    pub owner: String,
    pub name: String,
    pub host: Option<String>,
}

impl Default for ReviewTarget {
    fn default() -> Self {
        ReviewTarget {
            owner: String::new(),
            name: String::new(),
            host: None,
        }
    }
}

impl ReviewTarget {
    pub fn new(owner: impl Into<String>, name: impl Into<String>) -> Self {
        ReviewTarget {
            owner: owner.into(),
            name: name.into(),
            host: None,
        }
    }

    pub fn with_host(mut self, host: impl Into<String>) -> Self {
        let host = normalize_host(&host.into());
        self.host = if host == "github.com" || host.is_empty() { None } else { Some(host) };
        self
    }

    /// `owner/name`, the key used by `/reviews/summaries`.
    pub fn key(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewAuthor {
    #[serde(deserialize_with = "null_default")]
    pub id: i64,
    #[serde(deserialize_with = "null_default")]
    pub login: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewReply {
    #[serde(deserialize_with = "null_default")]
    pub author: ReviewAuthor,
    #[serde(deserialize_with = "null_default")]
    pub text: String,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Review {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub rating: i32,
    pub text: Option<String>,
    pub version: Option<String>,
    /// `android`, `windows`, `macos` or `linux`; null when not given.
    pub platform: Option<String>,
    pub app_label: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub author: ReviewAuthor,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub edited: bool,
    #[serde(deserialize_with = "null_default")]
    pub score: i32,
    #[serde(deserialize_with = "null_default")]
    pub hidden: bool,
    pub reply: Option<ReviewReply>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewPlatform {
    Android,
    Windows,
    Macos,
    Linux,
}

impl ReviewPlatform {
    pub fn as_str(self) -> &'static str {
        match self {
            ReviewPlatform::Android => "android",
            ReviewPlatform::Windows => "windows",
            ReviewPlatform::Macos => "macos",
            ReviewPlatform::Linux => "linux",
        }
    }

    pub fn parse(value: &str) -> Option<ReviewPlatform> {
        match value.trim().to_ascii_lowercase().as_str() {
            "android" => Some(ReviewPlatform::Android),
            "windows" => Some(ReviewPlatform::Windows),
            "macos" => Some(ReviewPlatform::Macos),
            "linux" => Some(ReviewPlatform::Linux),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewSort {
    #[default]
    Top,
    Newest,
    Highest,
    Lowest,
}

impl ReviewSort {
    pub fn as_query(self) -> &'static str {
        match self {
            ReviewSort::Top => "top",
            ReviewSort::Newest => "newest",
            ReviewSort::Highest => "highest",
            ReviewSort::Lowest => "lowest",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportReason {
    Spam,
    Offensive,
    OffTopic,
    Other,
}

impl ReportReason {
    pub fn as_query(self) -> &'static str {
        match self {
            ReportReason::Spam => "spam",
            ReportReason::Offensive => "offensive",
            ReportReason::OffTopic => "off_topic",
            ReportReason::Other => "other",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RatingSummary {
    pub average: Option<f64>,
    #[serde(deserialize_with = "null_default")]
    pub count: u32,
    /// Keys are `"1"`..`"5"`, always all five on a backend page.
    #[serde(deserialize_with = "null_default")]
    pub histogram: BTreeMap<String, u32>,
}

impl RatingSummary {
    pub fn stars(&self, stars: u8) -> u32 {
        self.histogram.get(&stars.to_string()).copied().unwrap_or(0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewsPage {
    #[serde(deserialize_with = "null_default")]
    pub summary: RatingSummary,
    #[serde(deserialize_with = "null_default")]
    pub reviews: Vec<Review>,
    #[serde(deserialize_with = "null_default")]
    pub page: u32,
    #[serde(deserialize_with = "null_default")]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewSummaries {
    #[serde(deserialize_with = "null_default")]
    pub summaries: BTreeMap<String, RepoRating>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MyReviewState {
    pub review: Option<Review>,
    /// review id -> `1` (up) or `-1` (down).
    #[serde(deserialize_with = "null_default")]
    pub votes: BTreeMap<String, i32>,
    #[serde(deserialize_with = "null_default")]
    pub can_review: bool,
    /// `banned`, `account_too_new` or `own_repo`.
    pub cannot_review_reason: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub can_reply: bool,
    #[serde(deserialize_with = "null_default")]
    pub is_moderator: bool,
}

/// Body of `PUT /v1/reviews/repo/{owner}/{name}` (`{rating, text?, version?, platform?, appLabel?}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReviewDraft {
    pub rating: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_label: Option<String>,
}

impl Default for ReviewDraft {
    fn default() -> Self {
        ReviewDraft {
            rating: 0,
            text: None,
            version: None,
            platform: None,
            app_label: None,
        }
    }
}

/// Body of `POST /v1/reviews/item/{reviewId}/report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewReport {
    pub reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModerationStatus {
    Reported,
    Hidden,
}

impl ModerationStatus {
    pub fn as_query(self) -> &'static str {
        match self {
            ModerationStatus::Reported => "reported",
            ModerationStatus::Hidden => "hidden",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModerationDecision {
    Hide,
    Unhide,
    Dismiss,
    Delete,
}

impl ModerationDecision {
    pub fn as_query(self) -> &'static str {
        match self {
            ModerationDecision::Hide => "hide",
            ModerationDecision::Unhide => "unhide",
            ModerationDecision::Dismiss => "dismiss",
            ModerationDecision::Delete => "delete",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModerationRepo {
    pub host: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub owner: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModerationReport {
    pub reason: Option<String>,
    pub note: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModerationItem {
    #[serde(deserialize_with = "null_default")]
    pub review: Review,
    #[serde(deserialize_with = "null_default")]
    pub repo: ModerationRepo,
    #[serde(deserialize_with = "null_default")]
    pub report_count: u32,
    #[serde(deserialize_with = "null_default")]
    pub reports: Vec<ModerationReport>,
    pub last_reported_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub hidden: bool,
    pub hidden_reason: Option<String>,
}

impl ModerationItem {
    pub fn target(&self) -> ReviewTarget {
        let host = self
            .repo
            .host
            .as_deref()
            .map(normalize_host)
            .filter(|h| !h.is_empty() && h != "github.com");
        ReviewTarget {
            owner: self.repo.owner.clone(),
            name: self.repo.name.clone(),
            host,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModerationQueue {
    #[serde(deserialize_with = "null_default")]
    pub items: Vec<ModerationItem>,
    #[serde(deserialize_with = "null_default")]
    pub page: u32,
    #[serde(deserialize_with = "null_default")]
    pub has_more: bool,
}

// ---------------------------------------------------------------------------
// announcements
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AnnouncementLocale {
    pub title: Option<String>,
    pub body: Option<String>,
    pub cta_url: Option<String>,
    pub cta_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Announcement {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    pub published_at: String,
    pub expires_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub severity: String,
    #[serde(deserialize_with = "null_default")]
    pub category: String,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    #[serde(deserialize_with = "null_default")]
    pub body: String,
    pub cta_url: Option<String>,
    pub cta_label: Option<String>,
    pub dismissible: bool,
    pub requires_acknowledgment: bool,
    pub min_version_code: Option<i64>,
    pub max_version_code: Option<i64>,
    pub platforms: Option<Vec<String>>,
    pub installer_types: Option<Vec<String>>,
    pub icon_hint: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub i18n: BTreeMap<String, AnnouncementLocale>,
}

impl Default for Announcement {
    fn default() -> Self {
        // Upstream `AnnouncementDto.dismissible` defaults to true when omitted.
        Announcement {
            id: String::new(),
            published_at: String::new(),
            expires_at: None,
            severity: String::new(),
            category: String::new(),
            title: String::new(),
            body: String::new(),
            cta_url: None,
            cta_label: None,
            dismissible: true,
            requires_acknowledgment: false,
            min_version_code: None,
            max_version_code: None,
            platforms: None,
            installer_types: None,
            icon_hint: None,
            i18n: BTreeMap::new(),
        }
    }
}

impl Announcement {
    /// Resolves `i18n[full_locale]` then `i18n[primary_locale]` then the top-level fields,
    /// mirroring upstream `AnnouncementMapper.toDomain`.
    pub fn localize(&self, full_locale: &str, primary_locale: &str) -> Announcement {
        let variant = self.i18n.get(full_locale).or_else(|| self.i18n.get(primary_locale));
        let mut out = self.clone();
        if let Some(v) = variant {
            if let Some(t) = v.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                out.title = t.to_string();
            }
            if let Some(b) = v.body.as_deref().filter(|s| !s.trim().is_empty()) {
                out.body = b.to_string();
            }
            if let Some(u) = v.cta_url.as_deref().filter(|s| !s.trim().is_empty()) {
                out.cta_url = Some(u.to_string());
            }
            if let Some(l) = v.cta_label.as_deref().filter(|s| !s.trim().is_empty()) {
                out.cta_label = Some(l.to_string());
            }
        }
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AnnouncementsResponse {
    #[serde(deserialize_with = "null_default")]
    pub version: u32,
    pub fetched_at: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub items: Vec<Announcement>,
}

// ---------------------------------------------------------------------------
// host / id helpers (ported from core/domain/utils and model/account)
// ---------------------------------------------------------------------------

/// Normalises a host the way upstream `HostNames.normalize` does.
pub fn normalize_host(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(&trimmed);
    let host_only = without_scheme.split('/').next().unwrap_or("");
    let no_auth = host_only.rsplit('@').next().unwrap_or(host_only);
    let no_dot = no_auth.strip_suffix('.').unwrap_or(no_auth);
    let no_www = no_dot.strip_prefix("www.").unwrap_or(no_dot);
    let no_api = no_www.strip_prefix("api.").unwrap_or(no_www);
    no_api.to_string()
}

/// Maps API hosts to the host a stored token belongs to (upstream `HostNames.apiHostToTokenHost`).
pub fn api_host_to_token_host(api_host: &str) -> String {
    match normalize_host(api_host).as_str() {
        "api.github.com" | "uploads.github.com" | "raw.githubusercontent.com" => "github.com".to_string(),
        other => other.to_string(),
    }
}

/// Strips `Bearer`/`token`/`Authorization:` prefixes from a pasted token
/// (upstream `HostNames.sanitizePastedToken`).
pub fn sanitize_pasted_token(raw: &str) -> String {
    let mut s = raw.trim();
    for prefix in [
        "Authorization: token ",
        "Authorization: Bearer ",
        "Bearer ",
        "bearer ",
        "Token ",
        "token ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim();
            break;
        }
    }
    s.trim().to_string()
}

/// Detects common GitHub token prefixes (upstream `HostNames.detectPatKind`).
pub fn detect_pat_kind(token: &str) -> Option<&'static str> {
    if token.starts_with("ghp_") {
        Some("GitHub classic PAT")
    } else if token.starts_with("github_pat_") {
        Some("GitHub fine-grained PAT")
    } else if token.starts_with("gho_") {
        Some("GitHub OAuth token")
    } else if token.starts_with("ghs_") {
        Some("GitHub server token")
    } else {
        None
    }
}

/// Port of upstream `RepoIdCodec`: packs a 23-bit host fingerprint and the 40-bit raw id
/// into a negative `i64` (sign bit set = Forgejo/foreign source).
pub mod repo_id_codec {
    const HOST_FINGERPRINT_MASK: i64 = 0x7F_FFFF;
    const RAW_ID_MASK: i64 = 0xFF_FFFF_FFFF;
    const HOST_FINGERPRINT_SHIFT: i64 = 40;

    fn java_string_hash_code(s: &str) -> i32 {
        let mut h: i32 = 0;
        for unit in s.encode_utf16() {
            h = h.wrapping_mul(31).wrapping_add(unit as i32);
        }
        h
    }

    pub fn encode(host: Option<&str>, raw_id: i64) -> i64 {
        let Some(host) = host else { return raw_id };
        if host.trim().is_empty() {
            return raw_id;
        }
        let lower = host.to_ascii_lowercase();
        let host_bits = ((java_string_hash_code(&lower) as i64) & HOST_FINGERPRINT_MASK) << HOST_FINGERPRINT_SHIFT;
        let id_bits = raw_id & RAW_ID_MASK;
        (host_bits | id_bits).wrapping_neg()
    }

    pub fn is_foreign_source(repo_id: i64) -> bool {
        repo_id < 0
    }

    /// Extracts the host from a Forgejo repo URL when the id marks a foreign source.
    pub fn source_host_of(repo_id: i64, repo_url: &str) -> Option<String> {
        if !is_foreign_source(repo_id) {
            return None;
        }
        let after = repo_url.split("://").nth(1)?;
        let host = after.split('/').next().unwrap_or("").to_ascii_lowercase();
        if host.is_empty() { None } else { Some(host) }
    }

    /// Raw 40-bit id packed inside a foreign `repo_id`.
    pub fn raw_id_of(repo_id: i64) -> Option<i64> {
        if !is_foreign_source(repo_id) {
            return None;
        }
        Some(repo_id.wrapping_neg() & RAW_ID_MASK)
    }
}

/// Port of upstream `RepositoryUrlParser`: recognises GitHub, Codeberg, gitea.com,
/// git.disroot.org and extra forge hosts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryReference {
    /// `None` for GitHub, `Some(host)` for Forgejo/Gitea hosts.
    pub source_host: Option<String>,
    pub owner: String,
    pub repo: String,
}

pub fn parse_repo_url(raw_url: &str, additional_forge_hosts: &[String]) -> Option<RepositoryReference> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let mut parts = without_scheme.split('/');
    let host_raw = parts.next()?;
    let owner = parts.next()?.trim();
    let repo_raw = parts.next()?.split(['?', '#']).next()?;
    if host_raw.is_empty() || owner.is_empty() || repo_raw.is_empty() || host_raw.contains(char::is_whitespace) {
        return None;
    }
    let host = host_raw.to_ascii_lowercase();
    // Compare the last four bytes (not a `&str` slice): `repo_raw` may hold multibyte UTF-8
    // whose character boundary does not line up with `len - 4`.
    let repo_bytes = repo_raw.as_bytes();
    let repo = if repo_bytes.len() > 4 && repo_bytes[repo_bytes.len() - 4..].eq_ignore_ascii_case(b".git") {
        // Matching ASCII ".git" guarantees `len - 4` is a char boundary.
        &repo_raw[..repo_raw.len() - 4]
    } else {
        repo_raw
    };
    if repo.is_empty() {
        return None;
    }
    let mut forge_hosts: Vec<String> = additional_forge_hosts
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .filter(|h| !h.is_empty())
        .collect();
    forge_hosts.extend(["codeberg.org", "git.disroot.org", "gitea.com"].map(String::from));
    if host == "github.com" || host == "www.github.com" {
        return Some(RepositoryReference {
            source_host: None,
            owner: owner.to_string(),
            repo: repo.to_string(),
        });
    }
    if forge_hosts.contains(&host)
        || host.contains("forgejo")
        || host.contains("gitea")
        || host.starts_with("git.")
    {
        return Some(RepositoryReference {
            source_host: Some(host),
            owner: owner.to_string(),
            repo: repo.to_string(),
        });
    }
    None
}

/// Classifies an asset name by target platform (port of upstream `assetPlatformOf`).
pub fn asset_platform_of(asset_name: &str) -> Option<DiscoveryPlatform> {
    let lower = asset_name.to_ascii_lowercase();
    if lower.ends_with(".apk") {
        return Some(if is_android_apk(asset_name) {
            DiscoveryPlatform::Android
        } else {
            DiscoveryPlatform::Linux
        });
    }
    if lower.ends_with(".ipa") {
        return Some(DiscoveryPlatform::Ios);
    }
    if lower.ends_with(".exe") || lower.ends_with(".msi") {
        return Some(DiscoveryPlatform::Windows);
    }
    if lower.ends_with(".dmg") || lower.ends_with(".pkg") {
        return Some(DiscoveryPlatform::Macos);
    }
    if lower.ends_with(".deb")
        || lower.ends_with(".rpm")
        || lower.ends_with(".appimage")
        || lower.ends_with(".pkg.tar.zst")
        || lower.ends_with(".snap")
        || lower.ends_with(".flatpakref")
    {
        return Some(DiscoveryPlatform::Linux);
    }
    None
}

/// `.apk` is assumed Android unless the name carries an Alpine/Arch-style architecture marker.
pub fn is_android_apk(asset_name: &str) -> bool {
    if !asset_name.to_ascii_lowercase().ends_with(".apk") {
        return false;
    }
    let lower = asset_name.to_ascii_lowercase();
    let tokens = lower.split(|c: char| !c.is_ascii_alphanumeric());
    for token in tokens {
        if matches!(
            token,
            "linux"
                | "amd64"
                | "386"
                | "armhf"
                | "armel"
                | "armv7l"
                | "armv6l"
                | "arm32"
                | "riscv64"
                | "riscv"
                | "s390x"
                | "ppc64le"
                | "ppc64"
                | "powerpc"
                | "mips64"
                | "mips"
                | "loong64"
                | "loongarch"
                | "sparc64"
                | "sparc"
        ) {
            return false;
        }
    }
    true
}

/// `sha256:<hex>` (or bare 64-char hex) -> lowercase hex digest.
pub fn parse_sha256_digest(digest: &str) -> Result<String, KormiError> {
    let trimmed = digest.trim();
    let hex_part = match trimmed.split_once(':') {
        Some((scheme, rest)) if scheme.trim().eq_ignore_ascii_case("sha256") => rest.trim(),
        Some((scheme, _)) => {
            return Err(KormiError::InvalidInput(format!(
                "unsupported digest algorithm '{}' (only sha256 is supported)",
                scheme.trim()
            )));
        }
        None => trimmed,
    }
    .to_ascii_lowercase();
    if hex_part.len() == 64 && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(hex_part)
    } else {
        Err(KormiError::InvalidInput(format!("unsupported digest format: {digest}")))
    }
}

/// Accepts a digest only when it is a valid `sha256:<hex>` (returns lowercase hex).
pub fn expected_sha256(digest: Option<&str>) -> Option<String> {
    digest.and_then(|d| parse_sha256_digest(d).ok())
}

// ---------------------------------------------------------------------------
// epoch time helper
// ---------------------------------------------------------------------------

/// Milliseconds since the Unix epoch (0 on a clock before 1970).
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// Seconds since the Unix epoch.
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// Serialize helper so `SearchOrigin`/`DiscoveryPlatform` etc. work in maps if needed.
impl Serialize for ReviewErrorKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
