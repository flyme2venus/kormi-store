//! # kormi-core
//!
//! Non-UI foundation for Kormi Store, a Windows rewrite of Komi Store:
//!
//! - [`models`] - serde models mirroring the backend (`api.github-store.org/v1`), GitHub REST,
//!   Forgejo, auth, reviews and announcement JSON contracts, plus the unified `RepoSummary`
//!   the UI renders and `KormiError`.
//! - [`client`] - blocking [`KormiClient`]: backend calls, direct-GitHub fallback, Forgejo reads,
//!   reviews (reads + writes + moderation), GitHub starring, repo issues/pulls,
//!   device-flow/PAT/web-OAuth (PKCE + handoff) auth helpers, translation providers and
//!   streaming downloads with SHA-256 verification and mirror fallback.
//! - [`translation`] - Google/Youdao v3/LibreTranslate/DeepL/Microsoft translators with
//!   paragraph-aware chunking (`translate_text`, `TranslationSettings`, `TranslationProvider`,
//!   `SUPPORTED_LANGUAGES`).
//! - [`auth`] - PKCE S256 generator and web-OAuth types (`PkceTriplet`, `WebOAuthStart`).
//! - [`deeplink`] - deep-link parser (`githubstore://...`, GitHub repo links, auth callbacks).
//! - [`mirror`] - mirror URL rewriting (`apply_mirror`, `resolve_download_url`,
//!   `BUNDLED_MIRRORS`).
//! - [`system_proxy`] - Windows WinINET system proxy detection and bypass-list matching.
//! - [`store`] - plain-JSON local store under `%LOCALAPPDATA%\Kormi-Store-Rust\`: settings
//!   (including persisted [`TranslationSettings`]), favourites/starred/recently viewed/search
//!   history/installed cache, token stores
//!   (`FileTokenStore` plain and `DpapiTokenStore` Windows DPAPI) and a TTL response cache with
//!   a cache-through/stale fallback helper (`CacheStore::fetch_through_json`).
//! - [`windows`] - registry app scan, repo/installed-app matching, launch, uninstall,
//!   installer execution, `githubstore://` protocol registration, launch-arg deep links and
//!   Windows asset selection.
//!
//! Everything here is UI-agnostic and safe to call from background threads.

pub mod auth;
pub mod client;
pub mod deeplink;
pub mod mirror;
pub mod models;
pub mod store;
pub mod system_proxy;
pub mod translation;
pub mod windows;

pub use auth::{
    PKCE_STATE_BYTES, PKCE_VERIFIER_BYTES, PkceTriplet, WEB_AUTH_USER_AGENT, WEB_OAUTH_REGISTER_PATH,
    WEB_OAUTH_WATCHDOG_MS, WebOAuthStart, code_challenge_s256,
};
pub use client::{
    BACKEND_ORIGIN, ClientConfig, DownloadOptions, DownloadOutcome, DownloadProgress,
    GITHUB_API_ORIGIN, GITHUB_ORIGIN, GITHUB_RAW_ORIGIN, KormiClient, OFFLINE_MIRROR_BASE,
    USER_AGENT, WEB_ORIGIN, X_GITHUB_TOKEN_HEADER, download_to_file, download_to_file_with_digest,
};
pub use deeplink::{
    DeepLinkDestination, extract_supported_url, is_deep_link_uri, is_valid_owner_repo,
    parse_deep_link,
};
pub use mirror::{
    BUNDLED_MIRRORS, BundledMirror, MIRROR_REWRITE_HOSTS, MirrorType, TrafficKind, apply_mirror,
    apply_mirror_for_kinds, classify_traffic, resolve_download_url, rewrite_url_with_template,
    should_rewrite,
};
pub use models::*;
pub use store::{
    APP_DIR_NAME, Accent, CacheStore, CachedFetch, ContentWidth, DpapiTokenStore, FavoriteRepo,
    FileTokenStore, FontTheme, HiddenRepo, InMemoryTokenStore, InstallPrefs, InstalledAppRecord,
    MangaPaper, MirrorSettings, Personality, ProxyMode, ProxySettings, RecentlyViewed,
    SearchHistoryEntry, SeenRepo, Settings, StarredRepository, Store, ThemeMode, TokenStore,
    is_dpapi_token_file, ttl,
};
pub use translation::{
    DEEPL_FREE_ORIGIN, DEEPL_MAX_CHUNK_SIZE, DEEPL_PRO_ORIGIN, GOOGLE_MAX_CHUNK_SIZE,
    GOOGLE_TRANSLATE_ENDPOINT, LIBRE_MAX_CHUNK_SIZE, LIBRE_TRANSLATE_DEFAULT_URL,
    MAX_TRANSLATION_TEXT_CHARS, MICROSOFT_MAX_CHUNK_SIZE, MICROSOFT_TRANSLATOR_ENDPOINT,
    SUPPORTED_LANGUAGES, SupportedLanguage, TranslationProvider, TranslationResult,
    TranslationSettings, YOUDAO_MAX_CHUNK_SIZE, YOUDAO_TRANSLATE_ENDPOINT, chunk_text,
    find_supported_language, translate_text,
};
pub use system_proxy::{
    ProxyEndpoint, SystemProxyConfig, parse_proxy_endpoint, parse_proxy_override,
    parse_proxy_server, should_bypass, system_proxy,
};
pub use windows::{
    DEEP_LINK_PROTOCOL_NAME, DEEP_LINK_REG_PATH, DEEP_LINK_SCHEME, InstalledApp, UninstallCommand,
    WindowsArch, WindowsArchMatch, WindowsAssetKind, choose_windows_asset,
    choose_windows_asset_with_priority, classify_windows_asset, current_launch_deep_link,
    deep_link_from_args, deep_link_icon_value, deep_link_open_command, deep_link_protocol_command,
    ensure_deep_link_protocol_registered, ensure_deep_link_protocol_registered_for,
    has_installer_name_token, is_installable_windows_asset, is_payload_windows_exe,
    find_deep_link_arg, install_asset, install_asset_silent, install_asset_with,
    installed_match_score, is_deep_link_protocol_registered_for, launch_app, match_installed,
    open_path_in_explorer, open_url, protocol_command_matches, register_deep_link_protocol,
    register_deep_link_protocol_for, resolve_launch_exe, scan_installed_apps, uninstall_app,
    uninstall_app_with, unregister_deep_link_protocol,
};
