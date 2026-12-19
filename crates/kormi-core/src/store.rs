//! Local persistent store: plain JSON files under `%LOCALAPPDATA%\Kormi-Store-Rust\`
//! (override the root for tests), with atomic writes and a small TTL response cache.
//!
//! Layout:
//! - `settings.json` - typed app settings, hidden/seen repos, install preferences
//! - `favourites.json`, `starred.json` - saved repo cards
//! - `recently_viewed.json`, `search_history.json`
//! - `installed_cache.json` - apps installed on this machine and their update state
//! - `tokens.json` - GitHub session token and per-host forge tokens (see `TokenStore`):
//!   `FileTokenStore` writes plain JSON, `DpapiTokenStore` encrypts the same file with Windows
//!   DPAPI for the current user
//! - `cache/` - arbitrary JSON responses keyed by a SHA-256 of the cache key, with TTL

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::models::{DiscoveryPlatform, KormiError, RepoSummary, StoredToken, now_ms};
use crate::translation::TranslationSettings;

pub const APP_DIR_NAME: &str = "Kormi-Store-Rust";

/// Cache TTLs (milliseconds), matching upstream `CacheManager.CacheTtl`.
pub mod ttl {
    pub const HOME_REPOS_MS: i64 = 24 * 60 * 60 * 1000;
    pub const FEED_MS: i64 = 3 * 60 * 60 * 1000;
    pub const REPO_DETAILS_MS: i64 = 6 * 60 * 60 * 1000;
    pub const RELEASES_MS: i64 = 6 * 60 * 60 * 1000;
    pub const README_MS: i64 = 12 * 60 * 60 * 1000;
    pub const USER_PROFILE_MS: i64 = 6 * 60 * 60 * 1000;
    pub const SEARCH_RESULTS_MS: i64 = 60 * 60 * 1000;
    pub const REPO_STATS_MS: i64 = 6 * 60 * 60 * 1000;
}

// ---------------------------------------------------------------------------
// settings types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Personality {
    #[default]
    Manga,
    Classic,
}

/// Classic personality colour theme (upstream `AppTheme`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AppTheme {
    Dynamic,
    #[default]
    Nord,
    Cream,
    Forest,
    Plum,
}

/// Accent colour (upstream `AccentId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    Mono,
    #[default]
    Crimson,
    Cobalt,
    Sun,
    Frost,
    Wallpaper,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FontTheme {
    System,
    #[default]
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ContentWidth {
    #[default]
    Compact,
    Wide,
    ExtraWide,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MangaPaper {
    #[default]
    Day,
    Night,
    Nord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    #[default]
    System,
    None,
    Http,
    Socks,
}

/// Proxy configuration for discovery and downloads. `System` follows the Windows WinINET
/// settings (`ProxyEnable`/`ProxyServer`) via [`crate::system_proxy`] when resolved with
/// [`ProxySettings::resolve`]/[`ProxySettings::effective_url`], [`crate::ClientConfig::apply_settings`]
/// or [`crate::KormiClient::apply_settings`]; [`ProxySettings::to_url`] itself only handles
/// explicit `Http`/`Socks` modes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProxySettings {
    pub mode: ProxyMode,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
}

impl Default for ProxySettings {
    fn default() -> Self {
        ProxySettings {
            mode: ProxyMode::System,
            host: String::new(),
            port: 0,
            username: None,
            password: None,
        }
    }
}

fn encode_userinfo_part(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    for b in part.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn decode_userinfo_part(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl ProxySettings {
    pub fn http(host: impl Into<String>, port: u16) -> Self {
        ProxySettings {
            mode: ProxyMode::Http,
            host: host.into(),
            port,
            username: None,
            password: None,
        }
    }

    pub fn socks(host: impl Into<String>, port: u16) -> Self {
        ProxySettings {
            mode: ProxyMode::Socks,
            host: host.into(),
            port,
            username: None,
            password: None,
        }
    }

    /// Proxy URL for the HTTP client, or `None` when no explicit proxy is configured.
    pub fn to_url(&self) -> Option<String> {
        let (scheme, default_port) = match self.mode {
            ProxyMode::System | ProxyMode::None => return None,
            ProxyMode::Http => ("http", 8080),
            ProxyMode::Socks => ("socks5", 1080),
        };
        let host = self.host.trim();
        if host.is_empty() {
            return None;
        }
        let port = if self.port == 0 { default_port } else { self.port };
        let host = if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        let auth = match (self.username.as_deref().filter(|u| !u.is_empty()), self.password.as_deref()) {
            (Some(user), Some(pass)) if !pass.is_empty() => {
                format!("{}:{}@", encode_userinfo_part(user), encode_userinfo_part(pass))
            }
            (Some(user), _) => format!("{}@", encode_userinfo_part(user)),
            (None, _) => String::new(),
        };
        Some(format!("{scheme}://{auth}{host}:{port}"))
    }

    /// Resolves this setting to an explicit proxy: `System` reads the current user's Windows
    /// system proxy (returns `None` when disabled, unavailable or on other platforms); `None`
    /// yields `None`; `Http`/`Socks` return themselves when a host is set.
    pub fn resolve(&self) -> Option<ProxySettings> {
        match self.mode {
            ProxyMode::System => crate::system_proxy::system_proxy().and_then(|config| config.to_proxy_settings()),
            ProxyMode::None => None,
            ProxyMode::Http | ProxyMode::Socks => {
                if self.host.trim().is_empty() {
                    None
                } else {
                    Some(self.clone())
                }
            }
        }
    }

    /// Like [`ProxySettings::to_url`] but resolves [`ProxyMode::System`] through the Windows
    /// system proxy. Explicit modes produce the same URL as `to_url`.
    pub fn effective_url(&self) -> Option<String> {
        self.resolve().and_then(|resolved| resolved.to_url())
    }

    /// Parses `http://host:port`, `http://user:pass@host:port`, `socks5://...`, `none` or `system`.
    pub fn from_url(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("system") {
            return Some(ProxySettings::default());
        }
        if raw.eq_ignore_ascii_case("none") || raw.eq_ignore_ascii_case("direct") {
            return Some(ProxySettings {
                mode: ProxyMode::None,
                ..Default::default()
            });
        }
        let (scheme, rest) = raw.split_once("://")?;
        let mode = match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => ProxyMode::Http,
            "socks" | "socks4" | "socks4a" | "socks5" | "socks5h" => ProxyMode::Socks,
            _ => return None,
        };
        let (userinfo, hostport) = match rest.rsplit_once('@') {
            Some((creds, hp)) => (Some(creds), hp),
            None => (None, rest),
        };
        let hostport = hostport.split('/').next().unwrap_or(hostport);
        let (host, port_str) = hostport.rsplit_once(':')?;
        if host.is_empty() {
            return None;
        }
        let port: u16 = port_str.parse().ok()?;
        if port == 0 {
            return None;
        }
        let (username, password) = match userinfo {
            Some(creds) => match creds.split_once(':') {
                Some((u, p)) => (
                    Some(decode_userinfo_part(u)).filter(|s| !s.is_empty()),
                    Some(decode_userinfo_part(p)),
                ),
                None => (Some(decode_userinfo_part(creds)).filter(|s| !s.is_empty()), None),
            },
            None => (None, None),
        };
        Some(ProxySettings {
            mode,
            host: host.to_string(),
            port,
            username,
            password,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MirrorSettings {
    /// Route GitHub release/download URLs through the mirror template (`{url}` or decomposed placeholders).
    pub enabled: bool,
    /// Mirror URL template, e.g. `https://mirror.example/{url}` or with `{owner}/{repo}/{ref}/{path}`.
    pub url_template: Option<String>,
}

/// Windows install and update preferences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstallPrefs {
    pub include_prereleases: bool,
    pub auto_update: bool,
    pub update_check_enabled: bool,
    pub update_check_interval_hours: u64,
    /// Pass `/qn` to `msiexec` when installing `.msi` assets.
    pub silent_msi: bool,
    /// Prefer `.exe` over `.msi` when a release ships both.
    pub prefer_exe: bool,
    /// Verify `sha256:<hex>` asset digests after download when the release provides one.
    pub verify_sha256: bool,
}

impl Default for InstallPrefs {
    fn default() -> Self {
        InstallPrefs {
            include_prereleases: false,
            auto_update: false,
            update_check_enabled: true,
            update_check_interval_hours: 12,
            silent_msi: true,
            prefer_exe: false,
            verify_sha256: true,
        }
    }
}

/// A repo the user chose to hide from discovery lists.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HiddenRepo {
    pub repo_id: i64,
    pub repo_name: String,
    pub repo_owner: String,
    pub repo_owner_avatar_url: String,
    pub hidden_at: i64,
}

/// A repo card the user already opened; discovery can dim or hide it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SeenRepo {
    pub repo_id: i64,
    pub repo_name: String,
    pub repo_owner: String,
    pub repo_owner_avatar_url: String,
    pub repo_description: Option<String>,
    pub primary_language: Option<String>,
    pub repo_url: String,
    pub seen_at: i64,
}

/// All user preferences persisted in `settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub theme_mode: ThemeMode,
    pub personality: Personality,
    /// Classic theme colour.
    pub app_theme: AppTheme,
    /// Manga paper variant.
    pub manga_paper: MangaPaper,
    pub accent: Accent,
    pub amoled: bool,
    /// Explicit light/dark override alongside `theme_mode` (None = follow `theme_mode`).
    pub is_dark_theme: Option<bool>,
    pub font_theme: FontTheme,
    pub content_width: ContentWidth,
    pub repo_grid_layout: bool,
    pub scrollbar_enabled: bool,
    pub display_mode_id: i64,
    /// BCP-47 UI language tag (`en`, `zh-CN`, ...).
    pub language: String,
    pub auto_translate_enabled: bool,
    pub auto_translate_target_lang: Option<String>,
    pub proxy: ProxySettings,
    /// Separate proxy for downloads; None reuses `proxy` (upstream `ProxyScope.DOWNLOAD`).
    pub download_proxy: Option<ProxySettings>,
    pub mirror: MirrorSettings,
    /// Translation provider, credentials and auto-translate target (see
    /// [`crate::translation::TranslationSettings`]). Missing from old `settings.json` files:
    /// falls back to `TranslationSettings::default()` (provider Google, no credentials, target
    /// `None` = follow app/device language). `Settings`' `Debug` redacts its credentials.
    #[serde(default)]
    pub translation: TranslationSettings,
    pub discovery_platforms: Vec<DiscoveryPlatform>,
    pub hide_seen_enabled: bool,
    pub auto_detect_clipboard_links: bool,
    pub custom_forge_hosts: Vec<String>,
    pub install: InstallPrefs,
    pub show_all_platforms: bool,
    pub apps_sort_rule: Option<String>,
    pub starred_sort_rule: Option<String>,
    pub favourites_sort_rule: Option<String>,
    pub announcement_dismissed_ids: Vec<String>,
    pub announcement_acknowledged_ids: Vec<String>,
    pub announcement_muted_categories: Vec<String>,
    pub announcements_last_fetched_at_ms: i64,
    pub last_seen_whats_new_version_code: Option<i64>,
    pub hidden_repos: Vec<HiddenRepo>,
    pub seen_repos: Vec<SeenRepo>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme_mode: ThemeMode::System,
            personality: Personality::Manga,
            app_theme: AppTheme::Nord,
            manga_paper: MangaPaper::Day,
            accent: Accent::Crimson,
            amoled: false,
            is_dark_theme: None,
            font_theme: FontTheme::Custom,
            content_width: ContentWidth::Compact,
            repo_grid_layout: false,
            scrollbar_enabled: true,
            display_mode_id: 0,
            language: "en".to_string(),
            auto_translate_enabled: false,
            auto_translate_target_lang: None,
            proxy: ProxySettings::default(),
            download_proxy: None,
            mirror: MirrorSettings::default(),
            translation: TranslationSettings::default(),
            discovery_platforms: vec![DiscoveryPlatform::Windows],
            hide_seen_enabled: false,
            auto_detect_clipboard_links: true,
            custom_forge_hosts: Vec::new(),
            install: InstallPrefs::default(),
            show_all_platforms: false,
            apps_sort_rule: None,
            starred_sort_rule: None,
            favourites_sort_rule: None,
            announcement_dismissed_ids: Vec::new(),
            announcement_acknowledged_ids: Vec::new(),
            announcement_muted_categories: Vec::new(),
            announcements_last_fetched_at_ms: 0,
            last_seen_whats_new_version_code: None,
            hidden_repos: Vec::new(),
            seen_repos: Vec::new(),
        }
    }
}

impl Settings {
    /// Effective discovery proxy URL, if one is configured.
    pub fn proxy_url(&self) -> Option<String> {
        self.proxy.to_url()
    }

    /// Effective download proxy URL (download-specific proxy, else the discovery proxy).
    pub fn download_proxy_url(&self) -> Option<String> {
        self.download_proxy
            .as_ref()
            .and_then(|p| p.to_url())
            .or_else(|| self.proxy.to_url())
    }

    /// Discovery proxy URL with [`ProxyMode::System`] resolved against the Windows system proxy
    /// (bypassed when the system proxy is disabled or unavailable).
    pub fn effective_proxy_url(&self) -> Option<String> {
        self.proxy.effective_url()
    }

    /// Download proxy URL with [`ProxyMode::System`] resolved against the Windows system proxy.
    pub fn effective_download_proxy_url(&self) -> Option<String> {
        self.download_proxy
            .as_ref()
            .and_then(|p| p.effective_url())
            .or_else(|| self.proxy.effective_url())
    }

    pub fn is_hidden(&self, repo_id: i64) -> bool {
        self.hidden_repos.iter().any(|h| h.repo_id == repo_id)
    }

    pub fn is_seen(&self, repo_id: i64) -> bool {
        self.seen_repos.iter().any(|s| s.repo_id == repo_id)
    }

    /// Adds a hidden repo (replacing an older entry with the same id).
    pub fn add_hidden(&mut self, repo: HiddenRepo) {
        self.hidden_repos.retain(|h| h.repo_id != repo.repo_id);
        self.hidden_repos.push(repo);
    }

    pub fn unhide(&mut self, repo_id: i64) -> bool {
        let before = self.hidden_repos.len();
        self.hidden_repos.retain(|h| h.repo_id != repo_id);
        self.hidden_repos.len() != before
    }

    /// Records a seen repo, moving it to the end of the list.
    pub fn mark_seen(&mut self, repo: SeenRepo) {
        self.seen_repos.retain(|s| s.repo_id != repo.repo_id);
        self.seen_repos.push(repo);
    }

    pub fn clear_seen(&mut self) {
        self.seen_repos.clear();
    }

    pub fn hidden_repo_ids(&self) -> Vec<i64> {
        self.hidden_repos.iter().map(|h| h.repo_id).collect()
    }

    pub fn seen_repo_ids(&self) -> Vec<i64> {
        self.seen_repos.iter().map(|s| s.repo_id).collect()
    }

    pub fn record_announcement_dismissed(&mut self, id: &str) {
        if !self.announcement_dismissed_ids.iter().any(|x| x == id) {
            self.announcement_dismissed_ids.push(id.to_string());
        }
    }

    pub fn record_announcement_acknowledged(&mut self, id: &str) {
        if !self.announcement_acknowledged_ids.iter().any(|x| x == id) {
            self.announcement_acknowledged_ids.push(id.to_string());
        }
    }

    pub fn add_custom_forge_host(&mut self, host: &str) {
        let host = crate::models::normalize_host(host);
        if host.is_empty() || host == "github.com" {
            return;
        }
        if !self.custom_forge_hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
            self.custom_forge_hosts.push(host);
        }
    }

    pub fn remove_custom_forge_host(&mut self, host: &str) {
        let host = crate::models::normalize_host(host);
        self.custom_forge_hosts.retain(|h| !h.eq_ignore_ascii_case(&host));
    }
}

// ---------------------------------------------------------------------------
// saved lists
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FavoriteRepo {
    pub repo_id: i64,
    pub repo_name: String,
    pub repo_owner: String,
    pub repo_owner_avatar_url: String,
    pub repo_description: Option<String>,
    pub primary_language: Option<String>,
    pub repo_url: String,
    pub is_installed: bool,
    pub installed_package_name: Option<String>,
    pub latest_version: Option<String>,
    pub latest_release_url: Option<String>,
    pub added_at: i64,
    pub last_synced_at: i64,
}

impl FavoriteRepo {
    pub fn from_summary(repo: &RepoSummary, now_ms: i64) -> Self {
        FavoriteRepo {
            repo_id: repo.id,
            repo_name: repo.name.clone(),
            repo_owner: repo.owner.login.clone(),
            repo_owner_avatar_url: repo.owner.avatar_url.clone(),
            repo_description: repo.description.clone(),
            primary_language: repo.language.clone(),
            repo_url: repo.html_url.clone(),
            is_installed: false,
            installed_package_name: None,
            latest_version: repo.latest_release_tag.clone(),
            latest_release_url: None,
            added_at: now_ms,
            last_synced_at: now_ms,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StarredRepository {
    pub repo_id: i64,
    pub repo_name: String,
    pub repo_owner: String,
    pub repo_owner_avatar_url: String,
    pub repo_description: Option<String>,
    pub primary_language: Option<String>,
    pub repo_url: String,
    pub stargazers_count: u32,
    pub forks_count: u32,
    pub open_issues_count: u32,
    pub is_installed: bool,
    pub installed_package_name: Option<String>,
    pub latest_version: Option<String>,
    pub latest_release_url: Option<String>,
    pub starred_at: Option<i64>,
    pub added_at: i64,
    pub last_synced_at: i64,
}

impl StarredRepository {
    pub fn from_summary(repo: &RepoSummary, starred_at: Option<i64>, now_ms: i64) -> Self {
        StarredRepository {
            repo_id: repo.id,
            repo_name: repo.name.clone(),
            repo_owner: repo.owner.login.clone(),
            repo_owner_avatar_url: repo.owner.avatar_url.clone(),
            repo_description: repo.description.clone(),
            primary_language: repo.language.clone(),
            repo_url: repo.html_url.clone(),
            stargazers_count: repo.stargazers_count,
            forks_count: repo.forks_count,
            open_issues_count: repo.open_issues_count,
            is_installed: false,
            installed_package_name: None,
            latest_version: repo.latest_release_tag.clone(),
            latest_release_url: None,
            starred_at,
            added_at: now_ms,
            last_synced_at: now_ms,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecentlyViewed {
    pub repo_id: i64,
    pub owner: String,
    pub name: String,
    pub full_name: String,
    pub description: Option<String>,
    pub avatar_url: String,
    pub html_url: String,
    pub language: Option<String>,
    pub stargazers_count: u32,
    pub viewed_at: i64,
}

impl RecentlyViewed {
    pub fn from_summary(repo: &RepoSummary, viewed_at: i64) -> Self {
        RecentlyViewed {
            repo_id: repo.id,
            owner: repo.owner.login.clone(),
            name: repo.name.clone(),
            full_name: repo.full_name.clone(),
            description: repo.description.clone(),
            avatar_url: repo.owner.avatar_url.clone(),
            html_url: repo.html_url.clone(),
            language: repo.language.clone(),
            stargazers_count: repo.stargazers_count,
            viewed_at,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SearchHistoryEntry {
    pub query: String,
    pub searched_at: i64,
}

/// An installed Windows app tracked by Kormi Store, persisted in `installed_cache.json`.
/// Field names are camelCase so the UI and store share one shape.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstalledAppRecord {
    /// Stable key: registry key when known, else `<source_host>/<owner>/<name>`.
    pub id: String,
    pub repo_id: i64,
    pub repo_owner: String,
    pub repo_name: String,
    pub source_host: Option<String>,
    pub app_name: String,
    /// Installed display version, e.g. `1.9.4`.
    pub installed_version: String,
    pub installed_at: i64,
    pub last_checked_at: i64,
    pub last_updated_at: i64,
    // Latest release match stored by the last update check.
    pub latest_version: Option<String>,
    pub latest_release_id: Option<i64>,
    pub latest_release_tag: Option<String>,
    pub latest_release_published_at: Option<String>,
    pub latest_asset_id: Option<i64>,
    pub latest_asset_name: Option<String>,
    pub latest_asset_url: Option<String>,
    pub latest_asset_size: Option<u64>,
    pub latest_asset_digest: Option<String>,
    pub update_available: bool,
    pub update_check_enabled: bool,
    pub include_prereleases: bool,
    pub skipped_release_tag: Option<String>,
    // Registry identity captured at install/scan time.
    pub registry_key: Option<String>,
    pub install_location: Option<String>,
    pub display_icon: Option<String>,
    pub uninstall_string: Option<String>,
    pub quiet_uninstall_string: Option<String>,
}

impl InstalledAppRecord {
    /// Derives a record for a freshly installed repo asset.
    pub fn new_for_repo(repo: &RepoSummary, app_name: impl Into<String>, installed_version: impl Into<String>, now_ms: i64) -> Self {
        InstalledAppRecord {
            id: format!("{}/{}", repo.owner.login, repo.name),
            repo_id: repo.id,
            repo_owner: repo.owner.login.clone(),
            repo_name: repo.name.clone(),
            source_host: repo.source_host.clone(),
            app_name: app_name.into(),
            installed_version: installed_version.into(),
            installed_at: now_ms,
            last_checked_at: now_ms,
            last_updated_at: now_ms,
            update_check_enabled: true,
            ..Default::default()
        }
    }
}

// ---------------------------------------------------------------------------
// atomic file helpers
// ---------------------------------------------------------------------------

static TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn tmp_sibling(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let n = TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_name = format!(".{name}.{}.{}.{n}.tmp", std::process::id(), nanos);
    path.with_file_name(tmp_name)
}

/// Writes bytes by writing a sibling temp file, flushing it, then renaming over `path`.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), KormiError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| KormiError::Io(format!("{}: {e}", parent.display())))?;
    }
    let tmp = tmp_sibling(path);
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(KormiError::Io(format!("{}: {e}", tmp.display())));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(KormiError::Io(format!("{}: {e}", path.display())));
    }
    Ok(())
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), KormiError> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_atomic(path, &bytes)
}

// ---------------------------------------------------------------------------
// token store
// ---------------------------------------------------------------------------

/// Storage for the signed-in GitHub token and optional per-host forge tokens.
///
/// `FileTokenStore` writes plain JSON to `tokens.json`. A DPAPI-backed implementation
/// (`CryptProtectData`) should replace it before shipping real credentials; nothing in this
/// crate logs token values and `StoredToken`'s `Debug` redacts them.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Option<StoredToken>;
    fn save(&self, token: &StoredToken) -> Result<(), KormiError>;
    fn clear(&self) -> Result<(), KormiError>;

    fn load_host_token(&self, _host: &str) -> Option<StoredToken> {
        None
    }
    fn save_host_token(&self, _host: &str, _token: &StoredToken) -> Result<(), KormiError> {
        Ok(())
    }
    fn clear_host_token(&self, _host: &str) -> Result<(), KormiError> {
        Ok(())
    }
    fn host_tokens(&self) -> BTreeMap<String, StoredToken> {
        BTreeMap::new()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct TokenFile {
    github: Option<StoredToken>,
    hosts: BTreeMap<String, StoredToken>,
}

/// `tokens.json`-backed token store (plain JSON, not encrypted yet).
#[derive(Debug)]
pub struct FileTokenStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileTokenStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        FileTokenStore {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_file(&self) -> TokenFile {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => TokenFile::default(),
        }
    }

    fn write_file(&self, data: &TokenFile) -> Result<(), KormiError> {
        write_json_atomic(&self.path, data)
    }
}

impl TokenStore for FileTokenStore {
    fn load(&self) -> Option<StoredToken> {
        self.read_file().github
    }

    fn save(&self, token: &StoredToken) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.github = Some(token.clone());
        self.write_file(&data)
    }

    fn clear(&self) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.github = None;
        self.write_file(&data)
    }

    fn load_host_token(&self, host: &str) -> Option<StoredToken> {
        let host = crate::models::normalize_host(host);
        self.read_file().hosts.get(&host).cloned()
    }

    fn save_host_token(&self, host: &str, token: &StoredToken) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.hosts.insert(crate::models::normalize_host(host), token.clone());
        self.write_file(&data)
    }

    fn clear_host_token(&self, host: &str) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.hosts.remove(&crate::models::normalize_host(host));
        self.write_file(&data)
    }

    fn host_tokens(&self) -> BTreeMap<String, StoredToken> {
        self.read_file().hosts
    }
}

// ----- Windows DPAPI token store -----

/// Magic prefix marking a DPAPI-protected `tokens.json` (legacy plaintext files are still read
/// and get encrypted on the next save).
const DPAPI_MAGIC: &[u8] = b"KOMI-DPAPI-1\n";
/// Application-specific DPAPI entropy binding the ciphertext to Kormi Store (constant kept from
/// komi-store for compatibility with existing token files).
const DPAPI_ENTROPY: &[u8] = b"komi-store.token-store.v1";

/// True when `bytes` carry the [`DpapiTokenStore`] magic header.
pub fn is_dpapi_token_file(bytes: &[u8]) -> bool {
    bytes.starts_with(DPAPI_MAGIC)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, KormiError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(KormiError::Io(format!(
            "DPAPI CryptProtectData failed: {}",
            std::io::Error::last_os_error()
        )));
    }
    let protected = if output.pbData.is_null() || output.cbData == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() }
    };
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(protected)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn dpapi_unprotect(blob: &[u8]) -> Result<Vec<u8>, KormiError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    if blob.is_empty() {
        return Err(KormiError::Decode("DPAPI token blob is empty".to_string()));
    }
    let input = CRYPT_INTEGER_BLOB {
        cbData: blob.len() as u32,
        pbData: blob.as_ptr() as *mut u8,
    };
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: DPAPI_ENTROPY.len() as u32,
        pbData: DPAPI_ENTROPY.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            &entropy,
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err(KormiError::Decode(format!(
            "DPAPI CryptUnprotectData failed (tampered, corrupt or another user's token file): {}",
            std::io::Error::last_os_error()
        )));
    }
    let plain = if output.pbData.is_null() || output.cbData == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() }
    };
    unsafe {
        LocalFree(output.pbData as *mut core::ffi::c_void);
    }
    Ok(plain)
}

#[cfg(not(windows))]
fn dpapi_protect(_plain: &[u8]) -> Result<Vec<u8>, KormiError> {
    Err(KormiError::Unsupported(
        "Windows DPAPI token encryption is only available on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
fn dpapi_unprotect(_blob: &[u8]) -> Result<Vec<u8>, KormiError> {
    Err(KormiError::Unsupported(
        "Windows DPAPI token decryption is only available on Windows".to_string(),
    ))
}

fn protect_token_bytes(plain: &[u8]) -> Result<Vec<u8>, KormiError> {
    let mut out = Vec::with_capacity(DPAPI_MAGIC.len() + plain.len() + 128);
    out.extend_from_slice(DPAPI_MAGIC);
    out.extend_from_slice(&dpapi_protect(plain)?);
    Ok(out)
}

fn unprotect_token_bytes(bytes: &[u8]) -> Result<Vec<u8>, KormiError> {
    let blob = bytes.strip_prefix(DPAPI_MAGIC).ok_or_else(|| {
        KormiError::Decode("token file is not a DPAPI-protected tokens.json".to_string())
    })?;
    dpapi_unprotect(blob)
}

/// Windows DPAPI-backed `tokens.json` store.
///
/// The JSON payload (GitHub token and per-host forge tokens) is encrypted with
/// `CryptProtectData` for the current Windows user (with app-specific entropy) and written
/// atomically. `Debug` prints only the path and errors never include token bytes. Legacy
/// plaintext `tokens.json` files written by [`FileTokenStore`] stay readable and are encrypted
/// on the next save. Corrupt or tampered files make [`TokenStore::load`] return `None` while
/// [`DpapiTokenStore::try_load`] reports the error, so the user can sign in again.
#[derive(Debug)]
pub struct DpapiTokenStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl DpapiTokenStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        DpapiTokenStore {
            path: path.into(),
            lock: Mutex::new(()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn read_checked(&self) -> Result<TokenFile, KormiError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(TokenFile::default()),
            Err(e) => return Err(KormiError::Io(format!("{}: {e}", self.path.display()))),
        };
        if bytes.starts_with(DPAPI_MAGIC) {
            let plain = unprotect_token_bytes(&bytes)?;
            serde_json::from_slice(&plain).map_err(|e| {
                KormiError::Decode(format!("decrypted tokens.json is not valid JSON: {e}"))
            })
        } else {
            // Legacy plaintext FileTokenStore file; the next save rewrites it encrypted.
            serde_json::from_slice(&bytes).map_err(|e| {
                KormiError::Decode(format!(
                    "tokens.json is neither DPAPI-protected nor valid JSON: {e}"
                ))
            })
        }
    }

    fn read_file(&self) -> TokenFile {
        self.read_checked().unwrap_or_default()
    }

    fn write_file(&self, data: &TokenFile) -> Result<(), KormiError> {
        let plain = serde_json::to_vec(data)?;
        let protected = protect_token_bytes(&plain)?;
        write_atomic(&self.path, &protected)
    }

    /// Like [`TokenStore::load`], but surfaces decryption/corruption errors instead of `None`.
    pub fn try_load(&self) -> Result<Option<StoredToken>, KormiError> {
        Ok(self.read_checked()?.github)
    }

    /// Like [`TokenStore::load_host_token`], with errors surfaced.
    pub fn try_load_host_token(&self, host: &str) -> Result<Option<StoredToken>, KormiError> {
        let host = crate::models::normalize_host(host);
        Ok(self.read_checked()?.hosts.get(&host).cloned())
    }

    /// Like [`TokenStore::host_tokens`], with errors surfaced.
    pub fn try_host_tokens(&self) -> Result<BTreeMap<String, StoredToken>, KormiError> {
        Ok(self.read_checked()?.hosts)
    }
}

impl TokenStore for DpapiTokenStore {
    fn load(&self) -> Option<StoredToken> {
        self.read_file().github
    }

    fn save(&self, token: &StoredToken) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.github = Some(token.clone());
        self.write_file(&data)
    }

    fn clear(&self) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.github = None;
        self.write_file(&data)
    }

    fn load_host_token(&self, host: &str) -> Option<StoredToken> {
        let host = crate::models::normalize_host(host);
        self.read_file().hosts.get(&host).cloned()
    }

    fn save_host_token(&self, host: &str, token: &StoredToken) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.hosts
            .insert(crate::models::normalize_host(host), token.clone());
        self.write_file(&data)
    }

    fn clear_host_token(&self, host: &str) -> Result<(), KormiError> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut data = self.read_file();
        data.hosts.remove(&crate::models::normalize_host(host));
        self.write_file(&data)
    }

    fn host_tokens(&self) -> BTreeMap<String, StoredToken> {
        self.read_file().hosts
    }
}

/// In-memory token store for tests and callers that manage persistence themselves.
#[derive(Debug, Default)]
pub struct InMemoryTokenStore {
    github: Mutex<Option<StoredToken>>,
    hosts: Mutex<BTreeMap<String, StoredToken>>,
}

impl InMemoryTokenStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_token(token: StoredToken) -> Self {
        let store = Self::new();
        *store.github.lock().unwrap_or_else(|e| e.into_inner()) = Some(token);
        store
    }
}

impl TokenStore for InMemoryTokenStore {
    fn load(&self) -> Option<StoredToken> {
        self.github.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn save(&self, token: &StoredToken) -> Result<(), KormiError> {
        *self.github.lock().unwrap_or_else(|e| e.into_inner()) = Some(token.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), KormiError> {
        *self.github.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(())
    }

    fn load_host_token(&self, host: &str) -> Option<StoredToken> {
        let host = crate::models::normalize_host(host);
        self.hosts.lock().unwrap_or_else(|e| e.into_inner()).get(&host).cloned()
    }

    fn save_host_token(&self, host: &str, token: &StoredToken) -> Result<(), KormiError> {
        self.hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(crate::models::normalize_host(host), token.clone());
        Ok(())
    }

    fn clear_host_token(&self, host: &str) -> Result<(), KormiError> {
        self.hosts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&crate::models::normalize_host(host));
        Ok(())
    }

    fn host_tokens(&self) -> BTreeMap<String, StoredToken> {
        self.hosts.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

// ---------------------------------------------------------------------------
// response cache
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEnvelope<T> {
    key: String,
    cached_at_ms: i64,
    expires_at_ms: i64,
    value: T,
}

/// Outcome of [`CacheStore::fetch_through_json`].
#[derive(Debug, Clone, PartialEq)]
pub struct CachedFetch<T> {
    pub value: T,
    /// True when the value came from an expired cache entry after `fetch` failed.
    pub stale: bool,
}

/// File-backed JSON cache under `<root>/cache/`. Each entry is one file named after the
/// SHA-256 of its key. Expired entries are treated as misses; `get_stale_json` still returns them.
#[derive(Debug, Clone)]
pub struct CacheStore {
    dir: PathBuf,
}

impl CacheStore {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self, KormiError> {
        let dir = dir.into();
        fs::create_dir_all(&dir).map_err(|e| KormiError::Io(format!("{}: {e}", dir.display())))?;
        Ok(CacheStore { dir })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn entry_path(&self, key: &str) -> PathBuf {
        let digest = Sha256::digest(key.as_bytes());
        self.dir.join(format!("{}.json", hex::encode(digest)))
    }

    pub fn put_json<T: Serialize>(&self, key: &str, value: &T, ttl_ms: i64) -> Result<(), KormiError> {
        let now = now_ms();
        let envelope = CacheEnvelope {
            key: key.to_string(),
            cached_at_ms: now,
            expires_at_ms: now.saturating_add(ttl_ms),
            value,
        };
        let bytes = serde_json::to_vec(&envelope)?;
        write_atomic(&self.entry_path(key), &bytes)
    }

    /// Returns the cached value when present, decodable and not expired.
    pub fn get_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let path = self.entry_path(key);
        let bytes = fs::read(&path).ok()?;
        let envelope: CacheEnvelope<T> = match serde_json::from_slice(&bytes) {
            Ok(env) => env,
            Err(_) => {
                let _ = fs::remove_file(&path);
                return None;
            }
        };
        if envelope.expires_at_ms <= now_ms() {
            return None;
        }
        Some(envelope.value)
    }

    /// Returns the cached value even when expired (used as a stale fallback after a failure).
    pub fn get_stale_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let bytes = fs::read(self.entry_path(key)).ok()?;
        let envelope: CacheEnvelope<T> = serde_json::from_slice(&bytes).ok()?;
        Some(envelope.value)
    }

    /// Cache-through helper for UI reads (explore/search/repo JSON): a fresh entry is returned
    /// directly; otherwise `fetch` runs once and a successful value is stored for `ttl_ms`. When
    /// `fetch` fails an expired entry for `key` is returned with `stale: true` instead of the
    /// error; without a stale entry the fetch error is returned. Cache write failures are
    /// ignored. TTLs live in [`ttl`].
    pub fn fetch_through_json<T: Serialize + DeserializeOwned>(
        &self,
        key: &str,
        ttl_ms: i64,
        fetch: impl FnOnce() -> Result<T, KormiError>,
    ) -> Result<CachedFetch<T>, KormiError> {
        if let Some(value) = self.get_json::<T>(key) {
            return Ok(CachedFetch { value, stale: false });
        }
        match fetch() {
            Ok(value) => {
                let _ = self.put_json(key, &value, ttl_ms);
                Ok(CachedFetch { value, stale: false })
            }
            Err(err) => match self.get_stale_json::<T>(key) {
                Some(value) => Ok(CachedFetch { value, stale: true }),
                None => Err(err),
            },
        }
    }

    /// Epoch milliseconds when the entry was written, if it exists and decodes.
    pub fn cached_at_ms(&self, key: &str) -> Option<i64> {
        let bytes = fs::read(self.entry_path(key)).ok()?;
        let envelope: CacheEnvelope<serde_json::Value> = serde_json::from_slice(&bytes).ok()?;
        Some(envelope.cached_at_ms)
    }

    /// Whether an unexpired entry exists for `key`.
    pub fn contains(&self, key: &str) -> bool {
        let path = self.entry_path(key);
        let Ok(bytes) = fs::read(&path) else { return false };
        match serde_json::from_slice::<CacheEnvelope<serde_json::Value>>(&bytes) {
            Ok(env) => env.expires_at_ms > now_ms(),
            Err(_) => false,
        }
    }

    pub fn invalidate(&self, key: &str) -> Result<(), KormiError> {
        let path = self.entry_path(key);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(KormiError::Io(format!("{}: {e}", path.display()))),
        }
    }

    /// Removes every cached entry. Returns the number of bytes freed.
    pub fn clear(&self) -> Result<u64, KormiError> {
        let freed = self.dir_size()?;
        if self.dir.exists() {
            for entry in fs::read_dir(&self.dir).map_err(|e| KormiError::Io(format!("{}: {e}", self.dir.display())))? {
                let entry = entry.map_err(|e| KormiError::Io(e.to_string()))?;
                let path = entry.path();
                if path.is_dir() {
                    fs::remove_dir_all(&path).map_err(|e| KormiError::Io(format!("{}: {e}", path.display())))?;
                } else {
                    fs::remove_file(&path).map_err(|e| KormiError::Io(format!("{}: {e}", path.display())))?;
                }
            }
        }
        Ok(freed)
    }

    /// Total size in bytes of all files under the cache directory.
    pub fn dir_size(&self) -> Result<u64, KormiError> {
        fn walk(dir: &Path) -> std::io::Result<u64> {
            let mut total = 0u64;
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let meta = entry.metadata()?;
                if meta.is_dir() {
                    total = total.saturating_add(walk(&entry.path())?);
                } else {
                    total = total.saturating_add(meta.len());
                }
            }
            Ok(total)
        }
        if !self.dir.exists() {
            return Ok(0);
        }
        walk(&self.dir).map_err(|e| KormiError::Io(format!("{}: {e}", self.dir.display())))
    }
}

// ---------------------------------------------------------------------------
// store
// ---------------------------------------------------------------------------

/// Local store rooted at a directory (default `%LOCALAPPDATA%\Kormi-Store-Rust`).
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
    cache: CacheStore,
}

impl Store {
    /// Default store root: `%LOCALAPPDATA%\Kormi-Store-Rust` (falls back to the temp dir when
    /// `LOCALAPPDATA` is unset).
    pub fn default_root() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join(APP_DIR_NAME)
    }

    /// Opens (creating if needed) a store rooted at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self, KormiError> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|e| KormiError::Io(format!("{}: {e}", root.display())))?;
        let cache = CacheStore::new(root.join("cache"))?;
        Ok(Store { root, cache })
    }

    /// Opens the store at the default root.
    pub fn open_default() -> Result<Self, KormiError> {
        Self::open(Self::default_root())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cache(&self) -> &CacheStore {
        &self.cache
    }

    /// Token store at `<root>/tokens.json` (plain JSON).
    pub fn file_token_store(&self) -> FileTokenStore {
        FileTokenStore::new(self.root.join("tokens.json"))
    }

    /// Windows DPAPI-encrypted token store at the same `<root>/tokens.json` path.
    pub fn dpapi_token_store(&self) -> DpapiTokenStore {
        DpapiTokenStore::new(self.root.join("tokens.json"))
    }

    pub fn clear_cache(&self) -> Result<u64, KormiError> {
        self.cache.clear()
    }

    pub fn cache_size(&self) -> Result<u64, KormiError> {
        self.cache.dir_size()
    }

    fn settings_path(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// Loads `settings.json`, returning defaults when the file is missing or unreadable.
    pub fn load_settings(&self) -> Settings {
        match fs::read(self.settings_path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => Settings::default(),
        }
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), KormiError> {
        write_json_atomic(&self.settings_path(), settings)
    }

    // ----- list file helpers -----

    fn load_list<T: DeserializeOwned + Default>(&self, file_name: &str) -> Vec<T> {
        let path = self.root.join(file_name);
        match fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Vec<T>>(&bytes) {
                Ok(items) => items,
                Err(_) => Vec::new(),
            },
            Err(_) => Vec::new(),
        }
    }

    fn save_list<T: Serialize>(&self, file_name: &str, items: &[T]) -> Result<(), KormiError> {
        write_json_atomic(&self.root.join(file_name), &items)
    }

    // ----- hidden / seen (stored in settings.json) -----

    pub fn hide_repo(&self, repo: HiddenRepo) -> Result<(), KormiError> {
        let mut settings = self.load_settings();
        settings.add_hidden(repo);
        self.save_settings(&settings)
    }

    pub fn unhide_repo(&self, repo_id: i64) -> Result<(), KormiError> {
        let mut settings = self.load_settings();
        if settings.unhide(repo_id) {
            self.save_settings(&settings)?;
        }
        Ok(())
    }

    pub fn hidden_repo_ids(&self) -> Vec<i64> {
        self.load_settings().hidden_repo_ids()
    }

    pub fn mark_repo_seen(&self, repo: SeenRepo) -> Result<(), KormiError> {
        let mut settings = self.load_settings();
        settings.mark_seen(repo);
        self.save_settings(&settings)
    }

    pub fn clear_seen_repos(&self) -> Result<(), KormiError> {
        let mut settings = self.load_settings();
        if settings.seen_repos.is_empty() {
            return Ok(());
        }
        settings.clear_seen();
        self.save_settings(&settings)
    }

    pub fn seen_repo_ids(&self) -> Vec<i64> {
        self.load_settings().seen_repo_ids()
    }

    // ----- favourites.json -----

    pub fn load_favourites(&self) -> Vec<FavoriteRepo> {
        self.load_list("favourites.json")
    }

    pub fn save_favourites(&self, items: &[FavoriteRepo]) -> Result<(), KormiError> {
        self.save_list("favourites.json", items)
    }

    /// Adds or removes a favourite; returns the new list.
    pub fn set_favourite(&self, favourite: FavoriteRepo, on: bool) -> Result<Vec<FavoriteRepo>, KormiError> {
        let mut items = self.load_favourites();
        items.retain(|f| f.repo_id != favourite.repo_id);
        if on {
            items.insert(0, favourite);
        }
        self.save_favourites(&items)?;
        Ok(items)
    }

    pub fn is_favourite(&self, repo_id: i64) -> bool {
        self.load_favourites().iter().any(|f| f.repo_id == repo_id)
    }

    // ----- starred.json -----

    pub fn load_starred(&self) -> Vec<StarredRepository> {
        self.load_list("starred.json")
    }

    pub fn save_starred(&self, items: &[StarredRepository]) -> Result<(), KormiError> {
        self.save_list("starred.json", items)
    }

    pub fn set_starred(&self, starred: StarredRepository, on: bool) -> Result<Vec<StarredRepository>, KormiError> {
        let mut items = self.load_starred();
        items.retain(|s| s.repo_id != starred.repo_id);
        if on {
            items.insert(0, starred);
        }
        self.save_starred(&items)?;
        Ok(items)
    }

    pub fn is_starred(&self, repo_id: i64) -> bool {
        self.load_starred().iter().any(|s| s.repo_id == repo_id)
    }

    // ----- recently_viewed.json -----

    pub fn load_recently_viewed(&self) -> Vec<RecentlyViewed> {
        self.load_list("recently_viewed.json")
    }

    /// Records a view, deduplicating by repo id, newest first, capped at `limit`.
    pub fn record_recently_viewed(&self, item: RecentlyViewed, limit: usize) -> Result<Vec<RecentlyViewed>, KormiError> {
        let mut items = self.load_recently_viewed();
        items.retain(|r| r.repo_id != item.repo_id);
        items.insert(0, item);
        items.truncate(limit.max(1));
        write_json_atomic(&self.root.join("recently_viewed.json"), &items)?;
        Ok(items)
    }

    pub fn clear_recently_viewed(&self) -> Result<(), KormiError> {
        self.save_list::<RecentlyViewed>("recently_viewed.json", &[])
    }

    // ----- search_history.json -----

    pub fn load_search_history(&self) -> Vec<SearchHistoryEntry> {
        self.load_list("search_history.json")
    }

    /// Adds a search query at the front (case-insensitive dedupe), capped at `limit`.
    pub fn add_search_history(&self, query: &str, limit: usize, now_ms: i64) -> Result<Vec<SearchHistoryEntry>, KormiError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(self.load_search_history());
        }
        let mut items = self.load_search_history();
        items.retain(|e| !e.query.eq_ignore_ascii_case(trimmed));
        items.insert(
            0,
            SearchHistoryEntry {
                query: trimmed.to_string(),
                searched_at: now_ms,
            },
        );
        items.truncate(limit.max(1));
        write_json_atomic(&self.root.join("search_history.json"), &items)?;
        Ok(items)
    }

    pub fn remove_search_history(&self, query: &str) -> Result<Vec<SearchHistoryEntry>, KormiError> {
        let mut items = self.load_search_history();
        items.retain(|e| !e.query.eq_ignore_ascii_case(query.trim()));
        write_json_atomic(&self.root.join("search_history.json"), &items)?;
        Ok(items)
    }

    pub fn clear_search_history(&self) -> Result<(), KormiError> {
        self.save_list::<SearchHistoryEntry>("search_history.json", &[])
    }

    // ----- installed_cache.json -----

    pub fn load_installed_cache(&self) -> Vec<InstalledAppRecord> {
        self.load_list("installed_cache.json")
    }

    pub fn save_installed_cache(&self, items: &[InstalledAppRecord]) -> Result<(), KormiError> {
        self.save_list("installed_cache.json", items)
    }

    pub fn upsert_installed_app(&self, record: InstalledAppRecord) -> Result<Vec<InstalledAppRecord>, KormiError> {
        let mut items = self.load_installed_cache();
        items.retain(|r| r.id != record.id && !(r.repo_id == record.repo_id && r.repo_id != 0 && r.repo_name == record.repo_name));
        items.push(record);
        self.save_installed_cache(&items)?;
        Ok(items)
    }

    pub fn remove_installed_app(&self, id: &str) -> Result<Vec<InstalledAppRecord>, KormiError> {
        let mut items = self.load_installed_cache();
        items.retain(|r| r.id != id);
        self.save_installed_cache(&items)?;
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("kormi-core-test-{tag}-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn settings_roundtrip_and_tolerant_load() {
        let root = temp_root("settings");
        let store = Store::open(&root).unwrap();
        let defaults = store.load_settings();
        assert_eq!(defaults.personality, Personality::Manga);
        assert_eq!(defaults.theme_mode, ThemeMode::System);
        assert_eq!(defaults.language, "en");
        assert_eq!(defaults.discovery_platforms, vec![DiscoveryPlatform::Windows]);

        let mut settings = defaults.clone();
        settings.theme_mode = ThemeMode::Dark;
        settings.personality = Personality::Classic;
        settings.accent = Accent::Cobalt;
        settings.language = "zh-CN".to_string();
        settings.proxy = ProxySettings::http("127.0.0.1", 7890);
        settings.add_hidden(HiddenRepo {
            repo_id: 42,
            repo_name: "foo".into(),
            repo_owner: "bar".into(),
            repo_owner_avatar_url: "https://example/a.png".into(),
            hidden_at: 7,
        });
        settings.mark_seen(SeenRepo {
            repo_id: 43,
            repo_name: "baz".into(),
            repo_owner: "qux".into(),
            ..Default::default()
        });
        settings.install.include_prereleases = true;
        store.save_settings(&settings).unwrap();
        let loaded = store.load_settings();
        assert_eq!(loaded, settings);
        assert!(loaded.is_hidden(42));
        assert!(loaded.is_seen(43));
        assert_eq!(store.hidden_repo_ids(), vec![42]);

        // Unknown JSON keys and missing fields must not break loading.
        fs::write(root.join("settings.json"), r#"{"themeMode":"light","futureKey":123}"#).unwrap();
        let partial = store.load_settings();
        assert_eq!(partial.theme_mode, ThemeMode::Light);
        assert_eq!(partial.personality, Personality::Manga);
        // Corrupt JSON falls back to defaults.
        fs::write(root.join("settings.json"), b"not json").unwrap();
        assert_eq!(store.load_settings(), Settings::default());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn settings_persist_translation_provider_keys_target_and_libre_url() {
        use crate::translation::TranslationProvider;

        let root = temp_root("settings-translation");
        let store = Store::open(&root).unwrap();
        let mut settings = store.load_settings();
        // Defaults are coherent: Google, no credentials, target None, legacy auto fields off.
        assert_eq!(settings.translation, TranslationSettings::default());
        assert_eq!(settings.translation.provider, TranslationProvider::Google);
        assert_eq!(settings.translation.auto_translate_target_lang, None);
        assert!(!settings.translation.auto_translate_enabled);
        assert!(!settings.auto_translate_enabled);
        assert_eq!(settings.auto_translate_target_lang, None);

        settings.translation.provider = TranslationProvider::LibreTranslate;
        settings.translation.youdao_app_key = "youdao-key".into();
        settings.translation.youdao_app_secret = "youdao-secret".into();
        settings.translation.libre_translate_base_url = "https://lt.example".into();
        settings.translation.libre_translate_api_key = "libre-key".into();
        settings.translation.deepl_auth_key = "deepl-key:fx".into();
        settings.translation.microsoft_translator_key = "ms-key".into();
        settings.translation.microsoft_translator_region = "westeurope".into();
        settings.translation.auto_translate_enabled = true;
        settings.translation.auto_translate_target_lang = Some("zh-CN".into());
        // Legacy top-level auto-translate fields keep their own values untouched.
        settings.auto_translate_enabled = false;
        settings.auto_translate_target_lang = None;
        store.save_settings(&settings).unwrap();

        let loaded = store.load_settings();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.translation.provider, TranslationProvider::LibreTranslate);
        assert_eq!(loaded.translation.youdao_app_key, "youdao-key");
        assert_eq!(loaded.translation.youdao_app_secret, "youdao-secret");
        assert_eq!(loaded.translation.libre_translate_base_url, "https://lt.example");
        assert_eq!(loaded.translation.libre_translate_api_key, "libre-key");
        assert_eq!(loaded.translation.deepl_auth_key, "deepl-key:fx");
        assert_eq!(loaded.translation.microsoft_translator_key, "ms-key");
        assert_eq!(loaded.translation.microsoft_translator_region, "westeurope");
        assert!(loaded.translation.auto_translate_enabled);
        assert_eq!(loaded.translation.auto_translate_target_lang.as_deref(), Some("zh-CN"));
        assert_eq!(loaded.translation.libre_base_url(), "https://lt.example");
        assert!(!loaded.auto_translate_enabled);
        assert_eq!(loaded.auto_translate_target_lang, None);

        // Serialized shape is camelCase under the `translation` key with upstream provider names.
        let raw = fs::read_to_string(root.join("settings.json")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let translation = json.get("translation").expect("translation key persisted");
        assert_eq!(translation.get("provider").and_then(|v| v.as_str()), Some("LIBRE_TRANSLATE"));
        assert_eq!(
            translation.get("libreTranslateBaseUrl").and_then(|v| v.as_str()),
            Some("https://lt.example")
        );
        assert_eq!(
            translation.get("autoTranslateTargetLang").and_then(|v| v.as_str()),
            Some("zh-CN")
        );
        // Unset endpoint overrides are omitted rather than serialized as null.
        assert!(translation.get("googleEndpoint").is_none());
        assert!(translation.get("deeplEndpoint").is_none());

        // `Settings`' Debug delegates to `TranslationSettings`' redacted Debug.
        let debug = format!("{loaded:?}");
        for secret in ["youdao-key", "youdao-secret", "libre-key", "deepl-key", "ms-key"] {
            assert!(!debug.contains(secret), "credential leaked in Settings Debug: {debug}");
        }
        assert!(debug.contains("LibreTranslate"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn old_settings_without_translation_key_loads_translation_defaults() {
        use crate::translation::TranslationProvider;

        let root = temp_root("settings-legacy");
        let store = Store::open(&root).unwrap();
        // Old settings.json written before the `translation` field existed.
        fs::write(
            root.join("settings.json"),
            r#"{
                "themeMode": "dark",
                "language": "zh-CN",
                "autoTranslateEnabled": true,
                "autoTranslateTargetLang": "ja",
                "proxy": {"mode": "none"},
                "futureKey": 123
            }"#,
        )
        .unwrap();
        let loaded = store.load_settings();
        assert_eq!(loaded.theme_mode, ThemeMode::Dark);
        assert_eq!(loaded.language, "zh-CN");
        // Legacy top-level auto-translate fields still load unchanged.
        assert!(loaded.auto_translate_enabled);
        assert_eq!(loaded.auto_translate_target_lang.as_deref(), Some("ja"));
        // Missing `translation` key falls back to TranslationSettings::default().
        assert_eq!(loaded.translation, TranslationSettings::default());
        assert_eq!(loaded.translation.provider, TranslationProvider::Google);
        assert_eq!(loaded.translation.auto_translate_target_lang, None);
        assert!(!loaded.translation.auto_translate_enabled);
        assert!(loaded.translation.youdao_app_key.is_empty());
        assert!(loaded.translation.libre_translate_base_url.is_empty());
        assert_eq!(loaded.translation.libre_base_url(), "https://translate.disroot.org");
        assert_eq!(loaded.personality, Personality::Manga);

        // Saving after load writes the translation block for the next read.
        store.save_settings(&loaded).unwrap();
        let raw = fs::read_to_string(root.join("settings.json")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            json.pointer("/translation/provider").and_then(|v| v.as_str()),
            Some("GOOGLE")
        );
        assert_eq!(store.load_settings(), loaded);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn proxy_url_roundtrip() {
        let mut p = ProxySettings::http("proxy.local", 8080);
        assert_eq!(p.to_url().as_deref(), Some("http://proxy.local:8080"));
        p.username = Some("user name".into());
        p.password = Some("p@ss:word".into());
        let url = p.to_url().unwrap();
        assert_eq!(url, "http://user%20name:p%40ss%3Aword@proxy.local:8080");
        let parsed = ProxySettings::from_url(&url).unwrap();
        assert_eq!(parsed, p);
        assert_eq!(ProxySettings::from_url("socks5://127.0.0.1:1080").unwrap().mode, ProxyMode::Socks);
        assert_eq!(ProxySettings::from_url("none").unwrap().mode, ProxyMode::None);
        assert_eq!(ProxySettings::from_url("system").unwrap().mode, ProxyMode::System);
        assert!(ProxySettings::from_url("http://no-port").is_none());
        assert!(ProxySettings::default().to_url().is_none());
        assert_eq!(ProxySettings::socks("h", 0).to_url().as_deref(), Some("socks5://h:1080"));
    }

    #[test]
    fn favourites_starred_recent_and_history() {
        let root = temp_root("lists");
        let store = Store::open(&root).unwrap();
        assert!(store.load_favourites().is_empty());

        let fav = FavoriteRepo {
            repo_id: 7,
            repo_name: "app".into(),
            repo_owner: "dev".into(),
            added_at: 100,
            ..Default::default()
        };
        let list = store.set_favourite(fav.clone(), true).unwrap();
        assert_eq!(list.len(), 1);
        assert!(store.is_favourite(7));
        assert_eq!(store.load_favourites()[0].repo_name, "app");
        let list = store.set_favourite(fav, false).unwrap();
        assert!(list.is_empty());

        let starred = StarredRepository {
            repo_id: 9,
            repo_name: "starred".into(),
            starred_at: Some(5),
            ..Default::default()
        };
        store.set_starred(starred.clone(), true).unwrap();
        assert!(store.is_starred(9));
        store.set_starred(starred, false).unwrap();
        assert!(!store.is_starred(9));

        for i in 0..5 {
            store
                .record_recently_viewed(
                    RecentlyViewed {
                        repo_id: i,
                        name: format!("r{i}"),
                        ..Default::default()
                    },
                    3,
                )
                .unwrap();
        }
        // Re-view repo 2 -> moves to front and does not duplicate.
        let items = store
            .record_recently_viewed(RecentlyViewed { repo_id: 2, name: "r2".into(), ..Default::default() }, 3)
            .unwrap();
        let ids: Vec<i64> = items.iter().map(|r| r.repo_id).collect();
        assert_eq!(ids, vec![2, 4, 3]);
        assert_eq!(store.load_recently_viewed().len(), 3);
        store.clear_recently_viewed().unwrap();
        assert!(store.load_recently_viewed().is_empty());

        store.add_search_history("  komi  ", 3, 1).unwrap();
        store.add_search_history("KOMI", 3, 2).unwrap();
        let hist = store.add_search_history("forge", 3, 3).unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[0].query, "forge");
        assert_eq!(hist[1].query, "KOMI");
        assert_eq!(hist[1].searched_at, 2);
        let hist = store.remove_search_history("forge").unwrap();
        assert_eq!(hist.len(), 1);
        store.clear_search_history().unwrap();
        assert!(store.load_search_history().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn installed_cache_roundtrip() {
        let root = temp_root("installed");
        let store = Store::open(&root).unwrap();
        let repo = RepoSummary {
            id: 11,
            name: "app".into(),
            owner: crate::models::RepoOwner {
                login: "dev".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut record = InstalledAppRecord::new_for_repo(&repo, "App", "1.0.0", 10);
        record.registry_key = Some("HKCU\\Software\\...".into());
        store.upsert_installed_app(record.clone()).unwrap();
        record.installed_version = "1.0.1".into();
        let items = store.upsert_installed_app(record).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].installed_version, "1.0.1");
        let loaded = store.load_installed_cache();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].repo_id, 11);
        store.remove_installed_app(&loaded[0].id).unwrap();
        assert!(store.load_installed_cache().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn token_store_roundtrip_and_redaction() {
        let root = temp_root("tokens");
        let store = Store::open(&root).unwrap();
        let tokens = store.file_token_store();
        assert!(tokens.load().is_none());
        let token = StoredToken::new("ghp_supersecret", "bearer", 1000);
        tokens.save(&token).unwrap();
        assert_eq!(tokens.load().unwrap(), token);
        let debug = format!("{:?}", tokens.load().unwrap());
        assert!(!debug.contains("ghp_supersecret"), "token leaked in Debug: {debug}");
        assert!(!debug.contains("supersecret"));

        tokens
            .save_host_token("codeberg.org", &StoredToken::new("forge-secret", "token", 2000))
            .unwrap();
        assert_eq!(tokens.load_host_token("https://codeberg.org/x").unwrap().access_token, "forge-secret");
        assert_eq!(tokens.host_tokens().len(), 1);
        tokens.clear_host_token("codeberg.org").unwrap();
        assert!(tokens.load_host_token("codeberg.org").is_none());

        tokens.clear().unwrap();
        assert!(tokens.load().is_none());
        // saving the host token again keeps the github slot untouched
        tokens.save(&token).unwrap();
        tokens
            .save_host_token("gitea.example", &StoredToken::new("t2", "token", 3000))
            .unwrap();
        assert_eq!(tokens.load().unwrap().access_token, "ghp_supersecret");
        let raw = fs::read_to_string(root.join("tokens.json")).unwrap();
        assert!(raw.contains("hosts"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_ttl_stale_invalidate_and_clear() {
        let root = temp_root("cache");
        let store = Store::open(&root).unwrap();
        let cache = store.cache();
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        struct Sample {
            name: String,
            n: i32,
        }
        let value = Sample { name: "komi".into(), n: 5 };
        cache.put_json("details:repo:komi-store/komi-store", &value, ttl::REPO_DETAILS_MS).unwrap();
        assert_eq!(cache.get_json::<Sample>("details:repo:komi-store/komi-store"), Some(value.clone()));
        assert!(cache.cached_at_ms("details:repo:komi-store/komi-store").is_some());
        assert!(!cache.contains("missing"));
        assert!(store.cache_size().unwrap() > 0);

        // Negative TTL is immediately expired: current reads miss, stale reads succeed.
        cache.put_json("expired", &value, -1).unwrap();
        assert_eq!(cache.get_json::<Sample>("expired"), None);
        assert_eq!(cache.get_stale_json::<Sample>("expired"), Some(value.clone()));
        assert!(cache.get_stale_json::<Sample>("nope").is_none());
        assert!(!cache.contains("expired"));

        cache
            .put_json("details:repo:komi-store/komi-store", &Sample { name: "updated".into(), n: 6 }, ttl::REPO_DETAILS_MS)
            .unwrap();
        assert_eq!(cache.get_json::<Sample>("details:repo:komi-store/komi-store").unwrap().name, "updated");

        cache.invalidate("details:repo:komi-store/komi-store").unwrap();
        cache.invalidate("details:repo:komi-store/komi-store").unwrap(); // idempotent
        assert!(cache.get_json::<Sample>("details:repo:komi-store/komi-store").is_none());

        assert!(store.cache_size().unwrap() > 0);
        let freed = store.clear_cache().unwrap();
        assert!(freed > 0);
        assert_eq!(store.cache_size().unwrap(), 0);
        assert!(cache.get_stale_json::<Sample>("expired").is_none());

        // Corrupt cache entries are misses and get cleaned up.
        let entry = cache.entry_path("bad");
        fs::write(&entry, b"{oops").unwrap();
        assert!(cache.get_json::<Sample>("bad").is_none());
        assert!(!entry.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cache_fetch_through_hits_fetches_and_falls_back_to_stale() {
        let root = temp_root("cache-fetch");
        let store = Store::open(&root).unwrap();
        let cache = store.cache();
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        struct Page {
            name: String,
        }
        let fresh_value = Page { name: "fresh".into() };
        let stale_value = Page { name: "stale".into() };

        // Miss -> fetch runs and result is stored.
        let mut calls = 0;
        let fetched = cache
            .fetch_through_json("explore:all:1", ttl::HOME_REPOS_MS, || {
                calls += 1;
                Ok(stale_value.clone())
            })
            .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(fetched, CachedFetch { value: stale_value.clone(), stale: false });
        assert!(cache.contains("explore:all:1"));

        // Fresh hit -> fetch is not called.
        let hit = cache
            .fetch_through_json("explore:all:1", ttl::HOME_REPOS_MS, || -> Result<Page, KormiError> {
                calls += 1;
                Ok(fresh_value.clone())
            })
            .unwrap();
        assert_eq!(calls, 1);
        assert_eq!(hit, CachedFetch { value: stale_value.clone(), stale: false });

        // Expired entry + successful fetch -> refreshed value, not stale.
        cache.put_json("search:komi", &stale_value, -1).unwrap();
        let refreshed = cache
            .fetch_through_json("search:komi", ttl::SEARCH_RESULTS_MS, || Ok(fresh_value.clone()))
            .unwrap();
        assert_eq!(refreshed, CachedFetch { value: fresh_value.clone(), stale: false });
        assert_eq!(cache.get_json::<Page>("search:komi"), Some(fresh_value.clone()));

        // Expired entry + failed fetch -> stale value is returned.
        cache.put_json("search:komi", &stale_value, -1).unwrap();
        let stale = cache
            .fetch_through_json("search:komi", ttl::SEARCH_RESULTS_MS, || {
                Err(KormiError::Network("offline".into()))
            })
            .unwrap();
        assert_eq!(stale, CachedFetch { value: stale_value, stale: true });

        // No entry + failed fetch -> error is propagated.
        let err = cache
            .fetch_through_json::<Page>("missing", ttl::REPO_DETAILS_MS, || {
                Err(KormiError::Network("offline".into()))
            })
            .unwrap_err();
        assert!(matches!(err, KormiError::Network(_)));
        assert!(!cache.contains("missing"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_atomic_replaces_and_leaves_no_temp_files() {
        let root = temp_root("atomic");
        let path = root.join("nested").join("data.json");
        write_atomic(&path, b"one").unwrap();
        write_atomic(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        let entries: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["data.json".to_string()]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn default_root_uses_local_app_data() {
        let root = Store::default_root();
        let text = root.to_string_lossy();
        assert!(text.ends_with(APP_DIR_NAME));
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            assert!(root.starts_with(PathBuf::from(local)));
        }
    }

    #[test]
    fn proxy_resolution_keeps_explicit_modes_and_none() {
        let http = ProxySettings::http("proxy.local", 8080);
        assert_eq!(http.resolve(), Some(http.clone()));
        assert_eq!(http.effective_url(), http.to_url());
        let socks = ProxySettings::socks("127.0.0.1", 1080);
        assert_eq!(socks.resolve(), Some(socks.clone()));
        assert_eq!(socks.effective_url().as_deref(), Some("socks5://127.0.0.1:1080"));
        let none = ProxySettings {
            mode: ProxyMode::None,
            ..Default::default()
        };
        assert_eq!(none.resolve(), None);
        assert_eq!(none.effective_url(), None);
        // Explicit Http with no host resolves to nothing.
        let empty = ProxySettings {
            mode: ProxyMode::Http,
            ..Default::default()
        };
        assert_eq!(empty.resolve(), None);
        // System only resolves through the OS proxy; never through to_url().
        let system = ProxySettings::default();
        assert_eq!(system.to_url(), None);
        assert_eq!(system.resolve(), crate::system_proxy::system_proxy().and_then(|c| c.to_proxy_settings()));
    }

    #[test]
    fn dpapi_token_store_envelope_and_corruption_handling() {
        let root = temp_root("dpapi-logic");
        let path = root.join("tokens.json");
        // Legacy plaintext tokens.json stays readable so existing installs can migrate.
        fs::write(
            &path,
            r#"{"github":{"accessToken":"legacy-token","tokenType":"bearer"},"hosts":{}}"#,
        )
        .unwrap();
        let store = DpapiTokenStore::new(&path);
        assert!(!is_dpapi_token_file(&fs::read(&path).unwrap()));
        assert_eq!(store.load().unwrap().access_token, "legacy-token");
        assert_eq!(store.try_load().unwrap().unwrap().access_token, "legacy-token");

        // Corrupt JSON without the DPAPI header loads as None and surfaces an error from try_load.
        fs::write(&path, b"not json").unwrap();
        assert!(store.load().is_none());
        assert!(matches!(store.try_load(), Err(KormiError::Decode(_))));
        assert!(store.host_tokens().is_empty());

        // A file with the DPAPI header but an invalid/truncated blob never panics.
        let mut fake = DPAPI_MAGIC.to_vec();
        fake.extend_from_slice(b"garbage-bytes");
        fs::write(&path, &fake).unwrap();
        assert!(is_dpapi_token_file(&fs::read(&path).unwrap()));
        assert!(store.load().is_none());
        assert!(store.try_load().is_err());
        assert!(store.try_host_tokens().is_err());

        // Empty blob / missing file.
        fs::write(&path, DPAPI_MAGIC).unwrap();
        assert!(store.load().is_none());
        assert!(store.try_load().is_err());
        fs::remove_file(&path).unwrap();
        assert!(store.load().is_none());
        assert_eq!(store.try_load().unwrap(), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn dpapi_token_store_roundtrip_encrypts_and_detects_tampering() {
        let root = temp_root("dpapi");
        let store = Store::open(&root).unwrap();
        let tokens = store.dpapi_token_store();
        assert!(tokens.load().is_none());

        let token = StoredToken::new("ghp_dpapi_secret", "bearer", 1000);
        tokens.save(&token).unwrap();
        let raw = fs::read(root.join("tokens.json")).unwrap();
        assert!(is_dpapi_token_file(&raw));
        let text = String::from_utf8_lossy(&raw);
        assert!(!text.contains("ghp_dpapi_secret"), "token leaked in plaintext");
        assert!(!text.contains("hosts"), "JSON structure leaked in plaintext");
        assert!(!raw.windows(4).any(|w| w == b"ghp_"));
        assert_eq!(tokens.load().unwrap(), token);
        assert_eq!(tokens.try_load().unwrap(), Some(token.clone()));
        let debug = format!("{:?}", tokens.load().unwrap());
        assert!(!debug.contains("ghp_dpapi_secret"));

        tokens
            .save_host_token("codeberg.org", &StoredToken::new("forge-secret", "token", 2000))
            .unwrap();
        let raw = fs::read(root.join("tokens.json")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("forge-secret"));
        assert_eq!(
            tokens.load_host_token("https://codeberg.org/x").unwrap().access_token,
            "forge-secret"
        );
        assert_eq!(tokens.try_load_host_token("codeberg.org").unwrap().unwrap().access_token, "forge-secret");
        assert_eq!(tokens.host_tokens().len(), 1);
        assert_eq!(tokens.try_host_tokens().unwrap().len(), 1);
        // Writing a host token keeps the GitHub slot intact and the file encrypted.
        assert_eq!(tokens.load().unwrap().access_token, "ghp_dpapi_secret");
        tokens.clear_host_token("codeberg.org").unwrap();
        assert!(tokens.load_host_token("codeberg.org").is_none());

        // Tampered ciphertext is rejected: load -> None, try_load -> Decode error.
        let mut tampered = fs::read(root.join("tokens.json")).unwrap();
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0xFF;
        fs::write(root.join("tokens.json"), &tampered).unwrap();
        assert!(tokens.load().is_none());
        assert!(matches!(tokens.try_load(), Err(KormiError::Decode(_))));
        assert!(tokens.try_load_host_token("codeberg.org").is_err());

        // Truncated blob after the magic header is rejected as well.
        let mut truncated = DPAPI_MAGIC.to_vec();
        truncated.extend_from_slice(&[1, 2, 3, 4]);
        fs::write(root.join("tokens.json"), &truncated).unwrap();
        assert!(tokens.load().is_none());
        assert!(tokens.try_load().is_err());

        // A later save repairs the file and rewrites it encrypted; clear() empties the GitHub slot.
        tokens.save(&token).unwrap();
        assert_eq!(tokens.load().unwrap(), token);
        tokens.clear().unwrap();
        assert!(tokens.load().is_none());
        assert!(is_dpapi_token_file(&fs::read(root.join("tokens.json")).unwrap()));

        // Legacy plaintext file is migrated to DPAPI on the first save.
        let legacy = root.join("legacy").join("tokens.json");
        fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        fs::write(&legacy, r#"{"github":{"accessToken":"old-plain","tokenType":"bearer"},"hosts":{}}"#).unwrap();
        let migrated = DpapiTokenStore::new(&legacy);
        assert_eq!(migrated.load().unwrap().access_token, "old-plain");
        migrated.save(&StoredToken::new("new-secret", "bearer", 5)).unwrap();
        let raw = fs::read(&legacy).unwrap();
        assert!(is_dpapi_token_file(&raw));
        assert!(!String::from_utf8_lossy(&raw).contains("new-secret"));
        assert_eq!(migrated.load().unwrap().access_token, "new-secret");

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(not(windows))]
    #[test]
    fn dpapi_token_store_is_unsupported_off_windows() {
        let root = temp_root("dpapi-other");
        let tokens = DpapiTokenStore::new(root.join("tokens.json"));
        let err = tokens.save(&StoredToken::new("x", "bearer", 1)).unwrap_err();
        assert!(matches!(err, KormiError::Unsupported(_)));
        assert!(tokens.load().is_none());
        let _ = fs::remove_dir_all(&root);
    }
}
