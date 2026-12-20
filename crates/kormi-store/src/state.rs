//! Plain state structs for every screen, download tasks and dialogs, plus pure selection helpers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

use kormi_core::{
    BundledMirror, DiscoveryPlatform, HomeCategory, InstalledAppRecord, KormiError, MirrorSettings, MirrorType,
    ProxyMode, ProxySettings, Release, ReleaseAsset, RepoSummary, SearchOrigin, Settings, SortBy, TopicCategory,
    TrafficKind, TranslationSettings, WindowsArch, WindowsAssetKind, choose_windows_asset_with_priority,
    classify_windows_asset, rewrite_url_with_template,
};

use crate::bg::ChartKind;
use crate::i18n::tr;
use crate::markdown::MarkdownView;
use crate::nav::RepoKey;
use crate::reviews::ReviewsState;
use crate::translate::ReadmeTranslation;

/// Request token used to drop stale background results.
pub type ReqId = u64;

// ---------------------------------------------------------------------------
// Explore
// ---------------------------------------------------------------------------

#[derive(Default)]
pub struct ExploreState {
    pub items: Vec<RepoSummary>,
    pub page: u32,
    pub has_more: bool,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<KormiError>,
    /// At least one page loaded successfully (keeps the list visible on a failed refresh).
    pub loaded: bool,
    pub req: ReqId,
    pub more_req: ReqId,
    pub scroll: f32,
    pub scroll_restore: bool,
}

impl ExploreState {
    /// Starts over for a new platform: old items are dropped immediately.
    pub fn reset(&mut self) {
        self.items.clear();
        self.page = 0;
        self.has_more = false;
        self.loading = false;
        self.loading_more = false;
        self.error = None;
        self.loaded = false;
        self.more_req = 0;
        self.scroll = 0.0;
        self.scroll_restore = true;
    }
}

// ---------------------------------------------------------------------------
// Charts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartTab {
    Trending,
    Releases,
    Popular,
}

impl ChartTab {
    pub fn category(self) -> HomeCategory {
        match self {
            ChartTab::Trending => HomeCategory::Trending,
            ChartTab::Releases => HomeCategory::HotRelease,
            ChartTab::Popular => HomeCategory::MostPopular,
        }
    }

    pub fn kind(self) -> ChartKind {
        ChartKind::Category(self.category())
    }
}

#[derive(Default)]
pub struct ChartSlot {
    pub items: Vec<RepoSummary>,
    pub loading: bool,
    pub error: Option<KormiError>,
    pub loaded: bool,
    pub req: ReqId,
}

pub struct ChartsState {
    pub tab: ChartTab,
    pub topic: Option<TopicCategory>,
    pub slots: HashMap<(ChartKind, DiscoveryPlatform), ChartSlot>,
    pub scroll: f32,
    pub scroll_restore: bool,
}

impl Default for ChartsState {
    fn default() -> Self {
        ChartsState {
            tab: ChartTab::Trending,
            topic: None,
            slots: HashMap::new(),
            scroll: 0.0,
            scroll_restore: false,
        }
    }
}

impl ChartsState {
    /// The list currently shown: `(kind, slot)`.
    pub fn active_kind(&self) -> ChartKind {
        match self.topic {
            Some(topic) => ChartKind::Topic(topic),
            None => self.tab.kind(),
        }
    }

    pub fn active_slot(&self, platform: DiscoveryPlatform) -> Option<&ChartSlot> {
        self.slots.get(&(self.active_kind(), platform))
    }
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

pub struct SearchState {
    /// Text bound to the search field.
    pub query: String,
    /// Last submitted query (what results belong to).
    pub submitted: String,
    pub sort: SortBy,
    pub platform: DiscoveryPlatform,
    /// Search source host (`github.com` or a Forgejo/Gitea host searched directly).
    pub source: String,
    pub items: Vec<RepoSummary>,
    pub page: u32,
    pub has_more: bool,
    pub total: Option<u32>,
    pub origin: Option<SearchOrigin>,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<KormiError>,
    pub req: ReqId,
    pub more_req: ReqId,
    /// A query has been submitted at least once.
    pub searched: bool,
    pub focus_pending: bool,
    pub scroll: f32,
    pub scroll_restore: bool,
}

impl Default for SearchState {
    fn default() -> Self {
        SearchState {
            query: String::new(),
            submitted: String::new(),
            sort: SortBy::BestMatch,
            platform: DiscoveryPlatform::All,
            source: "github.com".to_string(),
            items: Vec::new(),
            page: 0,
            has_more: false,
            total: None,
            origin: None,
            loading: false,
            loading_more: false,
            error: None,
            req: 0,
            more_req: 0,
            searched: false,
            focus_pending: false,
            scroll: 0.0,
            scroll_restore: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Details
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Stable,
    PreRelease,
}

/// Whether `release` is shown for `channel` (the "Pre-release" channel includes everything).
pub fn release_allowed(release: &Release, channel: Channel) -> bool {
    match channel {
        Channel::PreRelease => true,
        Channel::Stable => !release.is_effectively_prerelease(),
    }
}

/// Indices of releases visible for `channel`, in list order. When a stable channel has no stable
/// releases at all (prerelease-only repositories) every release is shown instead.
pub fn visible_release_indices(releases: &[Release], channel: Channel) -> Vec<usize> {
    let allowed: Vec<usize> = releases
        .iter()
        .enumerate()
        .filter(|(_, r)| release_allowed(r, channel))
        .map(|(i, _)| i)
        .collect();
    if allowed.is_empty() && channel == Channel::Stable && !releases.is_empty() {
        (0..releases.len()).collect()
    } else {
        allowed
    }
}

/// Index of the release to show: the user's pick when it is still visible, otherwise the newest
/// release with a Windows installer, then the newest release at all.
pub fn resolve_release_index(
    releases: &[Release],
    channel: Channel,
    picked: Option<i64>,
    arch: WindowsArch,
    prefer_exe: bool,
) -> Option<usize> {
    if releases.is_empty() {
        return None;
    }
    let visible = visible_release_indices(releases, channel);
    if let Some(id) = picked
        && let Some(i) = visible.iter().copied().find(|&i| releases[i].id == id)
    {
        return Some(i);
    }
    visible
        .iter()
        .copied()
        .find(|&i| choose_windows_asset_with_priority(&releases[i].assets, arch, prefer_exe).is_some())
        .or_else(|| visible.first().copied())
}

/// Index of the asset to install: the user's pick when present, otherwise the best Windows asset
/// (`choose_windows_asset_with_priority`) for the running architecture.
pub fn resolve_asset_index(
    release: &Release,
    picked: Option<i64>,
    arch: WindowsArch,
    prefer_exe: bool,
) -> Option<usize> {
    if let Some(id) = picked
        && let Some(i) = release.assets.iter().position(|a| a.id == id)
    {
        return Some(i);
    }
    let chosen = choose_windows_asset_with_priority(&release.assets, arch, prefer_exe)?;
    release.assets.iter().position(|a| a.id == chosen.id)
}

/// Whether an asset is a runnable Windows installer (`.msi` or `.exe`).
pub fn is_installer_asset(asset: &ReleaseAsset) -> bool {
    classify_windows_asset(&asset.name) != WindowsAssetKind::Other
}

/// Latest release tag (first non-prerelease release, falling back to the first release).
pub fn latest_release_tag(releases: &[Release]) -> Option<&str> {
    releases
        .iter()
        .find(|r| !r.is_effectively_prerelease() && !r.tag_name.trim().is_empty())
        .or_else(|| releases.iter().find(|r| !r.tag_name.trim().is_empty()))
        .map(|r| r.tag_name.as_str())
}

/// Newest stable release (non-prerelease) with a Windows installer, mapped to the `UpdateAsset`
/// fields used by Library checks. `releases` must be sorted newest first (as returned by core).
pub fn best_update_from_releases(
    releases: &[Release],
    arch: WindowsArch,
    prefer_exe: bool,
) -> Option<UpdatePick> {
    let stable = releases.iter().find(|r| !r.is_effectively_prerelease());
    let release = stable.or_else(|| releases.first())?;
    let asset = choose_windows_asset_with_priority(&release.assets, arch, prefer_exe)?;
    Some(UpdatePick {
        release_id: release.id,
        tag: release.tag_name.clone(),
        asset_id: asset.id,
        asset_name: asset.name.clone(),
        asset_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        asset_digest: asset.digest.clone(),
        published_at: release.published_or_created().map(str::to_string),
    })
}

/// The asset record picked for an update (mirrors [`crate::bg::UpdateAsset`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePick {
    pub release_id: i64,
    pub tag: String,
    pub asset_id: i64,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub asset_digest: Option<String>,
    pub published_at: Option<String>,
}

/// Everything the Details page needs to draw its install CTA (derived, not stored).
#[derive(Clone, Debug, PartialEq)]
pub enum CtaState {
    /// No releases loaded (loading, error or empty) — CTA hidden.
    Hidden,
    /// Releases exist but no release / asset can be installed on this device.
    Unavailable,
    /// Ready to download and run the selected asset.
    Install { update: bool },
    /// The selected release is already installed: show Uninstall + Open.
    Installed,
    /// A download/install task is running for this repository.
    Active,
}

pub struct DetailsState {
    pub summary: Option<RepoSummary>,
    pub repo_req: ReqId,
    pub repo_loading: bool,
    pub repo_error: Option<KormiError>,
    pub releases: Option<Vec<Release>>,
    pub rel_req: ReqId,
    pub rel_loading: bool,
    pub rel_error: Option<KormiError>,
    /// `None` = not loaded yet, `Some(None)` = repo has no README, `Some(Some(doc))` = loaded.
    pub readme: Option<Option<kormi_core::ReadmeDocument>>,
    pub readme_req: ReqId,
    pub readme_loading: bool,
    pub readme_error: Option<KormiError>,
    pub readme_branch: String,
    pub markdown: Option<MarkdownView>,
    pub channel: Channel,
    pub selected_release: Option<i64>,
    pub selected_asset: Option<i64>,
    pub notes_expanded: bool,
    /// Markdown view for the selected release's What's New body (original or translated).
    pub notes_markdown: Option<MarkdownView>,
    /// `(content hash, translated, branch)` of the text/resolver `notes_markdown` was built from.
    pub notes_markdown_key: Option<(u64, bool, String)>,
    /// Full rendered height of `notes_markdown` from the last layout (logical pixels).
    pub notes_full_height: f32,
    /// Whether the rendered notes exceed the collapsed height cap.
    pub notes_long: bool,
    /// Height reserved by the notes `custom_area` (collapsed cap or full height).
    pub notes_area_height: f32,
    /// Height of the README custom area (updated from `paint`).
    pub md_area_height: f32,
    /// Whether the README image memory was released while this page was off screen.
    pub offscreen: bool,
    pub scroll: f32,
    pub scroll_restore: bool,
    pub started: bool,
    /// The repository was pushed into the recently-viewed list once.
    pub recorded: bool,
    pub refresh_until: Option<Instant>,
    /// Ratings & reviews section state (loaded on background threads while Details is shown).
    pub reviews: ReviewsState,
    /// README translation state (original vs translated Markdown, loading/error status).
    pub readme_translation: ReadmeTranslation,
    /// Release notes (What's New) translation state for the selected release.
    pub notes_translation: ReadmeTranslation,
}

impl DetailsState {
    pub fn new(summary: Option<RepoSummary>) -> Self {
        DetailsState {
            summary,
            repo_req: 0,
            repo_loading: false,
            repo_error: None,
            releases: None,
            rel_req: 0,
            rel_loading: false,
            rel_error: None,
            readme: None,
            readme_req: 0,
            readme_loading: false,
            readme_error: None,
            readme_branch: "HEAD".to_string(),
            markdown: None,
            channel: Channel::Stable,
            selected_release: None,
            selected_asset: None,
            notes_expanded: false,
            notes_markdown: None,
            notes_markdown_key: None,
            notes_full_height: 0.0,
            notes_long: false,
            notes_area_height: 0.0,
            md_area_height: 24.0,
            offscreen: false,
            scroll: 0.0,
            scroll_restore: false,
            started: false,
            recorded: false,
            refresh_until: None,
            reviews: ReviewsState::default(),
            readme_translation: ReadmeTranslation::default(),
            notes_translation: ReadmeTranslation::default(),
        }
    }

    /// The release currently shown (after channel + user pick + auto choice).
    pub fn current_release(&self, arch: WindowsArch, prefer_exe: bool) -> Option<&Release> {
        let releases = self.releases.as_deref()?;
        resolve_release_index(releases, self.channel, self.selected_release, arch, prefer_exe)
            .map(|i| &releases[i])
    }

    /// The asset currently selected within `release`.
    pub fn current_asset<'a>(&self, release: &'a Release, arch: WindowsArch, prefer_exe: bool) -> Option<&'a ReleaseAsset> {
        resolve_asset_index(release, self.selected_asset, arch, prefer_exe).map(|i| &release.assets[i])
    }
}

// ---------------------------------------------------------------------------
// Downloads / installs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStage {
    Downloading,
    Installing,
}

pub struct DownloadTask {
    pub id: u64,
    pub repo_id: i64,
    pub repo_summary: Option<RepoSummary>,
    pub app_name: String,
    pub tag: String,
    pub version: String,
    pub asset_id: i64,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_digest: Option<String>,
    pub asset_size: u64,
    /// Final destination path of the downloaded installer (used to keep a cancelled task's
    /// late cleanup from deleting a newer task's file at the same path).
    pub dest: PathBuf,
    pub stage: TaskStage,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub digest_verified: bool,
    pub cancel: Arc<AtomicBool>,
}

impl DownloadTask {
    /// 0..=1 progress when the total size is known.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.or(if self.asset_size > 0 { Some(self.asset_size) } else { None })?;
        if total == 0 {
            return None;
        }
        Some((self.downloaded as f32 / total as f32).clamp(0.0, 1.0))
    }
}

// ---------------------------------------------------------------------------
// Library
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibrarySort {
    UpdatesFirst,
    RecentlyUpdated,
    Name,
}

impl LibrarySort {
    pub fn label_key(self) -> &'static str {
        match self {
            LibrarySort::UpdatesFirst => "sort_updates_first",
            LibrarySort::RecentlyUpdated => "sort_recently_updated",
            LibrarySort::Name => "sort_name",
        }
    }
}

pub struct LibraryState {
    pub query: String,
    pub sort: LibrarySort,
    pub scanning: bool,
    pub scan_req: ReqId,
    pub startup_done: bool,
    pub checking: bool,
    pub checks_pending: u32,
    pub checks_total: u32,
    pub checks_found: u32,
    pub last_checked: Option<i64>,
    pub scroll: f32,
    pub scroll_restore: bool,
}

impl Default for LibraryState {
    fn default() -> Self {
        LibraryState {
            query: String::new(),
            sort: LibrarySort::UpdatesFirst,
            scanning: false,
            scan_req: 0,
            startup_done: false,
            checking: false,
            checks_pending: 0,
            checks_total: 0,
            checks_found: 0,
            last_checked: None,
            scroll: 0.0,
            scroll_restore: false,
        }
    }
}

/// The installed record matching a repository key, if any.
pub fn record_for<'a>(records: &'a [InstalledAppRecord], key: &RepoKey) -> Option<&'a InstalledAppRecord> {
    records.iter().find(|r| {
        r.repo_owner.eq_ignore_ascii_case(&key.owner)
            && r.repo_name.eq_ignore_ascii_case(&key.name)
            && normalize_host_opt(r.source_host.as_deref()) == normalize_host_opt(key.source_host.as_deref())
    })
}

/// Lowercased host, treating `github.com` and `None` as the same (GitHub).
pub fn normalize_host_opt(host: Option<&str>) -> Option<String> {
    let h = host?.trim().trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_ascii_lowercase();
    if h.is_empty() || h == "github.com" || h == "api.github.com" || h == "www.github.com" {
        None
    } else {
        Some(h)
    }
}

// ---------------------------------------------------------------------------
// Favourites / Recent
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FavouritesSort {
    RecentlyAdded,
    Name,
}

pub struct FavouritesState {
    pub query: String,
    pub sort: FavouritesSort,
    pub scroll: f32,
    pub scroll_restore: bool,
}

impl Default for FavouritesState {
    fn default() -> Self {
        FavouritesState {
            query: String::new(),
            sort: FavouritesSort::RecentlyAdded,
            scroll: 0.0,
            scroll_restore: false,
        }
    }
}

#[derive(Default)]
pub struct RecentState {
    pub scroll: f32,
    pub scroll_restore: bool,
}

// ---------------------------------------------------------------------------
// Starred repositories
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StarredSort {
    #[default]
    RecentlyAdded,
    Name,
    MostStars,
}

impl StarredSort {
    pub const ALL: [StarredSort; 3] = [StarredSort::RecentlyAdded, StarredSort::Name, StarredSort::MostStars];

    pub fn label_key(self) -> &'static str {
        match self {
            StarredSort::RecentlyAdded => "sort_recently_added",
            StarredSort::Name => "sort_name",
            StarredSort::MostStars => "sort_most_stars",
        }
    }
}

pub struct StarredState {
    pub query: String,
    pub sort: StarredSort,
    pub scroll: f32,
    pub scroll_restore: bool,
    /// A GitHub import is running in the background.
    pub importing: bool,
    pub import_req: ReqId,
    /// Localized brief of the last failed import, shown inline until the next attempt.
    pub import_error: Option<String>,
}

impl Default for StarredState {
    fn default() -> Self {
        StarredState {
            query: String::new(),
            sort: StarredSort::RecentlyAdded,
            scroll: 0.0,
            scroll_restore: false,
            importing: false,
            import_req: 0,
            import_error: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Tweaks
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TweaksSection {
    Appearance,
    Language,
    Translation,
    Connectivity,
    Sources,
    Storage,
    About,
}

impl TweaksSection {
    pub const ALL: [TweaksSection; 7] = [
        TweaksSection::Appearance,
        TweaksSection::Language,
        TweaksSection::Translation,
        TweaksSection::Connectivity,
        TweaksSection::Sources,
        TweaksSection::Storage,
        TweaksSection::About,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            TweaksSection::Appearance => "section_look_and_feel",
            TweaksSection::Language => "tweaks_section_language",
            TweaksSection::Translation => "tweaks_entry_translation",
            TweaksSection::Connectivity => "section_connectivity",
            TweaksSection::Sources => "tweaks_entry_sources",
            TweaksSection::Storage => "tweaks_section_storage",
            TweaksSection::About => "tweaks_section_about",
        }
    }
}

pub struct TweaksState {
    pub section: TweaksSection,
    /// Draft proxy settings edited in the Connectivity section.
    pub proxy_mode: ProxyMode,
    pub proxy_host: String,
    pub proxy_port: String,
    pub proxy_user: String,
    pub proxy_pass: String,
    pub proxy_testing: bool,
    pub proxy_test_req: ReqId,
    pub proxy_error: Option<&'static str>,
    /// Draft mirror choice and custom template.
    pub mirror_choice: MirrorChoice,
    pub mirror_template: String,
    pub mirror_error: Option<&'static str>,
    /// Detected Windows system proxy: `None` = not loaded yet, `Some(None)` = none detected.
    pub system_proxy_info: Option<Option<String>>,
    /// Draft translation settings edited in the Translation section.
    pub translation_draft: TranslationSettings,
    pub translation_error: Option<&'static str>,
    /// Sources & access tokens: custom host input + inline error.
    pub source_host_input: String,
    pub source_error: Option<&'static str>,
    /// Add-token form drafts + inline errors (`token_error` = validation key, `token_error_line`
    /// = localized failure with detail).
    pub token_host: String,
    pub token_label: String,
    pub token_input: String,
    pub token_error: Option<&'static str>,
    pub token_error_line: Option<String>,
    pub token_saving: bool,
    /// Stored host tokens (redacted): `None` = not loaded yet.
    pub host_tokens: Option<Vec<crate::sources::HostTokenRow>>,
    pub host_tokens_loading: bool,
    pub host_tokens_error: Option<String>,
    pub cache_bytes: Option<u64>,
    pub downloads_bytes: Option<u64>,
    pub cache_busy: bool,
}

impl TweaksState {
    pub fn from_settings(settings: &Settings) -> Self {
        let mirror_choice = mirror_choice_from(&settings.mirror);
        let mirror_template = match mirror_choice {
            MirrorChoice::Custom => settings.mirror.url_template.clone().unwrap_or_default(),
            _ => String::new(),
        };
        let mut s = TweaksState {
            section: TweaksSection::Appearance,
            proxy_mode: settings.proxy.mode,
            proxy_host: String::new(),
            proxy_port: String::new(),
            proxy_user: String::new(),
            proxy_pass: String::new(),
            proxy_testing: false,
            proxy_test_req: 0,
            proxy_error: None,
            mirror_choice,
            mirror_template,
            mirror_error: None,
            system_proxy_info: None,
            translation_draft: settings.translation.clone(),
            translation_error: None,
            source_host_input: String::new(),
            source_error: None,
            token_host: crate::sources::GITHUB_HOST.to_string(),
            token_label: String::new(),
            token_input: String::new(),
            token_error: None,
            token_error_line: None,
            token_saving: false,
            host_tokens: None,
            host_tokens_loading: false,
            host_tokens_error: None,
            cache_bytes: None,
            downloads_bytes: None,
            cache_busy: false,
        };
        s.sync_proxy(&settings.proxy);
        s
    }

    /// Fills the draft fields from saved proxy settings.
    pub fn sync_proxy(&mut self, proxy: &ProxySettings) {
        self.proxy_mode = proxy.mode;
        self.proxy_host = proxy.host.clone();
        self.proxy_port = if proxy.port == 0 {
            default_port(proxy.mode).to_string()
        } else {
            proxy.port.to_string()
        };
        self.proxy_user = proxy.username.clone().unwrap_or_default();
        self.proxy_pass = proxy.password.clone().unwrap_or_default();
        self.proxy_error = None;
    }

    /// Validates the draft and builds [`ProxySettings`]; on error returns the i18n key to show.
    pub fn draft_proxy(&self) -> Result<ProxySettings, &'static str> {
        match self.proxy_mode {
            ProxyMode::System => Ok(ProxySettings { mode: ProxyMode::System, ..Default::default() }),
            ProxyMode::None => Ok(ProxySettings { mode: ProxyMode::None, ..Default::default() }),
            mode @ (ProxyMode::Http | ProxyMode::Socks) => {
                let host = self.proxy_host.trim().to_string();
                if host.is_empty() {
                    return Err("proxy_host_required");
                }
                let port: u16 = self.proxy_port.trim().parse().map_err(|_| "proxy_port_invalid")?;
                if port == 0 {
                    return Err("proxy_port_invalid");
                }
                let username = Some(self.proxy_user.trim().to_string()).filter(|u| !u.is_empty());
                let password = if self.proxy_pass.is_empty() { None } else { Some(self.proxy_pass.clone()) };
                Ok(ProxySettings { mode, host, port, username, password })
            }
        }
    }

    /// Channel label helper for the proxy mode selector.
    pub fn proxy_mode_label(mode: ProxyMode) -> &'static str {
        match mode {
            ProxyMode::None => tr("tweaks_connection_mode_no_proxy"),
            ProxyMode::System => tr("tweaks_connection_mode_system"),
            ProxyMode::Http => tr("tweaks_connection_mode_http"),
            ProxyMode::Socks => tr("tweaks_connection_mode_socks"),
        }
    }
}

pub fn default_port(mode: ProxyMode) -> u16 {
    match mode {
        ProxyMode::Socks => 1080,
        _ => 8080,
    }
}

// ---------------------------------------------------------------------------
// Download mirrors
// ---------------------------------------------------------------------------

/// Mirror choices offered in Tweaks → Connectivity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MirrorChoice {
    /// Bundled full-download mirror first, automatic fallback to direct GitHub.
    Auto,
    /// Never rewrite download URLs.
    Direct,
    /// User-supplied template with `{url}`.
    Custom,
}

impl MirrorChoice {
    pub const ALL: [MirrorChoice; 3] = [MirrorChoice::Auto, MirrorChoice::Direct, MirrorChoice::Custom];

    pub fn label_key(self) -> &'static str {
        match self {
            MirrorChoice::Auto => "tweaks_mirror_auto",
            MirrorChoice::Direct => "tweaks_mirror_direct",
            MirrorChoice::Custom => "tweaks_mirror_custom",
        }
    }
}

/// Fallback catalog entry if `BUNDLED_MIRRORS` ever lacks a full-download mirror.
static AUTO_FALLBACK_MIRROR: BundledMirror = BundledMirror {
    id: "ghfast_top",
    name: "ghfast.top",
    url_template: Some("https://ghfast.top/{url}"),
    mirror_type: MirrorType::Community,
    traffic_kinds: &[TrafficKind::ReleaseAsset, TrafficKind::RawFile],
};

/// The bundled mirror used by [`MirrorChoice::Auto`]: `ghfast.top`, or the first bundled mirror
/// that covers both release assets and raw files.
pub fn auto_mirror() -> &'static BundledMirror {
    kormi_core::BUNDLED_MIRRORS
        .iter()
        .find(|m| m.id == "ghfast_top")
        .or_else(|| {
            kormi_core::BUNDLED_MIRRORS.iter().find(|m| {
                m.url_template.is_some()
                    && m.traffic_kinds.contains(&TrafficKind::ReleaseAsset)
                    && m.traffic_kinds.contains(&TrafficKind::RawFile)
            })
        })
        .unwrap_or(&AUTO_FALLBACK_MIRROR)
}

/// Template used by [`MirrorChoice::Auto`].
pub fn auto_mirror_template() -> &'static str {
    auto_mirror().url_template.unwrap_or("https://ghfast.top/{url}")
}

/// Classifies stored [`MirrorSettings`] into the Tweaks selector value.
pub fn mirror_choice_from(settings: &MirrorSettings) -> MirrorChoice {
    let template = settings.url_template.as_deref().map(str::trim).unwrap_or("");
    if !settings.enabled || template.is_empty() {
        MirrorChoice::Direct
    } else if template == auto_mirror_template() {
        MirrorChoice::Auto
    } else {
        MirrorChoice::Custom
    }
}

/// Validates a custom mirror template: an `https://` URL containing `{url}` exactly once that
/// rewrites a sample release asset to an `https://` URL.
pub fn validate_mirror_template(template: &str) -> Result<(), &'static str> {
    let t = template.trim();
    if !t.to_ascii_lowercase().starts_with("https://") {
        return Err("tweaks_mirror_invalid");
    }
    if t.matches("{url}").count() != 1 {
        return Err("tweaks_mirror_invalid");
    }
    let sample = rewrite_url_with_template(t, "https://github.com/acme/app/releases/download/v1.0.0/app_x64.exe");
    match sample {
        Some(url) if url.to_ascii_lowercase().starts_with("https://") => Ok(()),
        _ => Err("tweaks_mirror_invalid"),
    }
}

/// Builds the [`MirrorSettings`] to persist for a selector choice.
pub fn mirror_settings_for(choice: MirrorChoice, template: &str) -> Result<MirrorSettings, &'static str> {
    match choice {
        MirrorChoice::Auto => Ok(MirrorSettings {
            enabled: true,
            url_template: Some(auto_mirror_template().to_string()),
        }),
        MirrorChoice::Direct => Ok(MirrorSettings {
            enabled: false,
            url_template: None,
        }),
        MirrorChoice::Custom => {
            validate_mirror_template(template)?;
            Ok(MirrorSettings {
                enabled: true,
                url_template: Some(template.trim().to_string()),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Dialogs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogKind {
    UninstallRepo { key: RepoKey, app_name: String },
    UninstallRecord { record_id: String, app_name: String },
    ClearCache,
    ClearRecent,
    SignOut,
    /// Hide a repository from discovery (Explore, charts, search).
    HideRepo { key: RepoKey, app_name: String },
    /// Delete the stored per-host access token.
    DeleteHostToken { host: String },
    /// Remove a custom forge host that still has a stored token (removes both).
    RemoveCustomSource { host: String },
}

/// The CPUI dialog key shared by all confirmation dialogs.
pub const DIALOG_KEY: &str = "komi-confirm";

#[cfg(test)]
mod tests {
    use super::*;
    use kormi_core::RepoSummary;

    fn asset(id: i64, name: &str, size: u64) -> ReleaseAsset {
        ReleaseAsset {
            id,
            name: name.to_string(),
            content_type: None,
            size,
            browser_download_url: format!("https://example.test/{name}"),
            uploader: None,
            download_count: 0,
            digest: None,
            created_at: None,
            updated_at: None,
        }
    }

    fn release(id: i64, tag: &str, prerelease: bool, assets: Vec<ReleaseAsset>) -> Release {
        Release {
            id,
            tag_name: tag.to_string(),
            name: None,
            draft: false,
            prerelease,
            author: None,
            published_at: Some("2026-01-01T00:00:00Z".to_string()),
            created_at: None,
            body: Some(format!("Notes for {tag}")),
            tarball_url: None,
            zipball_url: None,
            html_url: None,
            assets,
        }
    }

    fn sample_releases() -> Vec<Release> {
        vec![
            release(4, "v2.0.0-beta.1", true, vec![asset(40, "app_2.0.0-beta_x64.exe", 2_000)]),
            release(
                3,
                "v1.2.0",
                false,
                vec![
                    asset(31, "app_1.2.0_arm64.msi", 3_000),
                    asset(32, "app_1.2.0_x64.exe", 4_000),
                    asset(33, "app_1.2.0_x64.msi", 5_000),
                    asset(34, "app_1.2.0_x64.zip", 6_000),
                ],
            ),
            release(2, "v1.1.0", false, vec![asset(21, "app_1.1.0_x64.msi", 5_000)]),
            release(1, "v1.0.0", false, vec![asset(11, "app_1.0.0.AppImage", 9_000)]),
        ]
    }

    #[test]
    fn auto_release_skips_prereleases_and_picks_windows_build() {
        let releases = sample_releases();
        let i = resolve_release_index(&releases, Channel::Stable, None, WindowsArch::X64, false).unwrap();
        assert_eq!(releases[i].id, 3, "newest stable release with a Windows installer");
        // Pre-release channel still auto-picks the newest release with a Windows installer (v1.2.0
        // has one and is newer? no: v2.0.0-beta.1 is first in list order, so it wins).
        let j = resolve_release_index(&releases, Channel::PreRelease, None, WindowsArch::X64, false).unwrap();
        assert_eq!(releases[j].id, 4);
        // Listing for the pickers.
        let stable = visible_release_indices(&releases, Channel::Stable);
        assert_eq!(stable, vec![1, 2, 3]);
        let all = visible_release_indices(&releases, Channel::PreRelease);
        assert_eq!(all, vec![0, 1, 2, 3]);
    }

    #[test]
    fn channel_without_stable_releases_falls_back_to_all() {
        let releases = vec![release(2, "v0.2.0-rc.1", true, vec![asset(1, "app_x64.exe", 10)]), release(1, "nightly", false, vec![])];
        let visible = visible_release_indices(&releases, Channel::Stable);
        assert_eq!(visible, vec![0, 1], "only prerelease exists → show it");
        let i = resolve_release_index(&releases, Channel::Stable, None, WindowsArch::X64, false).unwrap();
        assert_eq!(releases[i].id, 2);
    }

    #[test]
    fn asset_choice_uses_core_selector_and_respects_picks() {
        let releases = sample_releases();
        let rel = &releases[1];
        // Default: MSI is preferred over EXE by core, x64 over arm64.
        let i = resolve_asset_index(rel, None, WindowsArch::X64, false).unwrap();
        assert_eq!(rel.assets[i].name, "app_1.2.0_x64.msi");
        assert_eq!(rel.assets[i].id, 33);
        // Prefer exe setting flips it.
        let i = resolve_asset_index(rel, None, WindowsArch::X64, true).unwrap();
        assert_eq!(rel.assets[i].name, "app_1.2.0_x64.exe");
        // Explicit user pick wins.
        let i = resolve_asset_index(rel, Some(34), WindowsArch::X64, false).unwrap();
        assert_eq!(rel.assets[i].id, 34);
        // No Windows installer in the release → None.
        let none = resolve_asset_index(&releases[3], None, WindowsArch::X64, false);
        assert!(none.is_none());
        assert!(!is_installer_asset(&rel.assets[3]));
        assert!(is_installer_asset(&rel.assets[2]));
    }

    #[test]
    fn orca_like_release_selects_setup_and_marks_runtime_payloads_non_installers() {
        let rel = release(
            315,
            "v1.4.315",
            false,
            vec![
                asset(1, "orca-runtime-win32-x64.exe", 128_050_688),
                asset(2, "orca-runtime-win32-arm64.exe", 128_050_688),
                asset(3, "orca-runtime-win32-x64.exe.sha256", 65),
                asset(4, "orca-windows-setup.exe", 223_363_328),
                asset(5, "orca-windows-setup-arm64.exe", 223_363_328),
                asset(6, "orca-windows-setup.exe.blockmap", 12_345),
                asset(7, "latest.yml", 512),
                asset(8, "orca-1.4.315-mac-arm64.dmg", 300_000_000),
            ],
        );
        let by_name = |name: &str| rel.assets.iter().find(|a| a.name == name).unwrap();
        assert!(!is_installer_asset(by_name("orca-runtime-win32-x64.exe")));
        assert!(!is_installer_asset(by_name("orca-runtime-win32-arm64.exe")));
        assert!(!is_installer_asset(by_name("orca-windows-setup.exe.blockmap")));
        assert!(is_installer_asset(by_name("orca-windows-setup.exe")));
        assert!(is_installer_asset(by_name("orca-windows-setup-arm64.exe")));

        for prefer_exe in [false, true] {
            let i = resolve_asset_index(&rel, None, WindowsArch::X64, prefer_exe).unwrap();
            assert_eq!(rel.assets[i].name, "orca-windows-setup.exe");
            let i = resolve_asset_index(&rel, None, WindowsArch::Arm64, prefer_exe).unwrap();
            assert_eq!(rel.assets[i].name, "orca-windows-setup-arm64.exe");
        }
        let pick = best_update_from_releases(&[rel.clone()], WindowsArch::X64, false).unwrap();
        assert_eq!(pick.asset_name, "orca-windows-setup.exe");
        assert_eq!(pick.asset_size, 223_363_328);
        // A release with only runtime payloads has no installable asset (no false update offer).
        let payload_only = release(
            316,
            "v1.4.316",
            false,
            vec![
                asset(11, "orca-runtime-win32-x64.exe", 128_000_001),
                asset(12, "orca-runtime-win32-x64.exe.sha256", 65),
            ],
        );
        assert!(resolve_asset_index(&payload_only, None, WindowsArch::X64, false).is_none());
        assert!(best_update_from_releases(&[payload_only], WindowsArch::X64, false).is_none());
        // An explicit pick of a payload still resolves for inspection, but is never installable.
        let i = resolve_asset_index(&rel, Some(1), WindowsArch::X64, false).unwrap();
        assert_eq!(rel.assets[i].name, "orca-runtime-win32-x64.exe");
        assert!(!is_installer_asset(&rel.assets[i]));
    }

    #[test]
    fn explicit_release_pick_wins_when_visible() {
        let releases = sample_releases();
        let i = resolve_release_index(&releases, Channel::Stable, Some(2), WindowsArch::X64, false).unwrap();
        assert_eq!(releases[i].id, 2);
        // A pick hidden by the channel falls back to the auto choice.
        let i = resolve_release_index(&releases, Channel::Stable, Some(4), WindowsArch::X64, false).unwrap();
        assert_eq!(releases[i].id, 3);
    }

    #[test]
    fn update_check_maps_latest_stable_asset() {
        let releases = sample_releases();
        let pick = best_update_from_releases(&releases, WindowsArch::X64, false).unwrap();
        assert_eq!(pick.tag, "v1.2.0");
        assert_eq!(pick.release_id, 3);
        assert_eq!(pick.asset_name, "app_1.2.0_x64.msi");
        assert_eq!(pick.asset_size, 5_000);
        assert_eq!(latest_release_tag(&releases), Some("v1.2.0"));
        // Only prereleases present → still offers the newest asset.
        let only_pre = vec![release(9, "v3.0.0-beta", true, vec![asset(90, "app_x64.exe", 1)])];
        let pick = best_update_from_releases(&only_pre, WindowsArch::X64, false).unwrap();
        assert_eq!(pick.tag, "v3.0.0-beta");
        // No Windows assets at all → None.
        let none = vec![release(1, "v1.0.0", false, vec![asset(11, "app.AppImage", 1)])];
        assert!(best_update_from_releases(&none, WindowsArch::X64, false).is_none());
    }

    #[test]
    fn details_state_tracks_selection() {
        let mut d = DetailsState::new(None);
        assert!(d.current_release(WindowsArch::X64, false).is_none());
        d.releases = Some(sample_releases());
        let rel = d.current_release(WindowsArch::X64, false).unwrap();
        assert_eq!(rel.tag_name, "v1.2.0");
        let asset = d.current_asset(rel, WindowsArch::X64, false).unwrap();
        assert_eq!(asset.id, 33);
        d.selected_release = Some(2);
        d.selected_asset = Some(21);
        let rel = d.current_release(WindowsArch::X64, false).unwrap();
        assert_eq!(rel.id, 2);
        assert_eq!(d.current_asset(rel, WindowsArch::X64, false).unwrap().id, 21);
    }

    #[test]
    fn record_lookup_matches_owner_repo_and_host() {
        let mut rec = InstalledAppRecord {
            repo_owner: "Acme".into(),
            repo_name: "App".into(),
            ..Default::default()
        };
        let records = vec![rec.clone()];
        assert!(record_for(&records, &RepoKey::new("acme", "app", None)).is_some());
        assert!(record_for(&records, &RepoKey::new("acme", "app", Some("github.com".into()))).is_some());
        assert!(record_for(&records, &RepoKey::new("acme", "app", Some("codeberg.org".into()))).is_none());
        rec.source_host = Some("codeberg.org".into());
        let records = vec![rec];
        assert!(record_for(&records, &RepoKey::new("acme", "app", Some("codeberg.org".into()))).is_some());
        assert!(record_for(&records, &RepoKey::new("acme", "app", None)).is_none());
        assert_eq!(normalize_host_opt(Some("https://GitHub.com/")), None);
        assert_eq!(normalize_host_opt(Some("Codeberg.org")), Some("codeberg.org".into()));
    }

    #[test]
    fn proxy_draft_validation() {
        let settings = Settings::default();
        let mut t = TweaksState::from_settings(&settings);
        assert_eq!(t.draft_proxy().unwrap().mode, ProxyMode::System);
        t.proxy_mode = ProxyMode::Http;
        t.proxy_host = "  ".into();
        assert_eq!(t.draft_proxy(), Err("proxy_host_required"));
        t.proxy_host = "127.0.0.1".into();
        t.proxy_port = "0".into();
        assert_eq!(t.draft_proxy(), Err("proxy_port_invalid"));
        t.proxy_port = "abc".into();
        assert_eq!(t.draft_proxy(), Err("proxy_port_invalid"));
        t.proxy_port = "7890".into();
        t.proxy_user = "user".into();
        t.proxy_pass = "secret".into();
        let p = t.draft_proxy().unwrap();
        assert_eq!(p.mode, ProxyMode::Http);
        assert_eq!(p.host, "127.0.0.1");
        assert_eq!(p.port, 7890);
        assert_eq!(p.username.as_deref(), Some("user"));
        assert_eq!(p.password.as_deref(), Some("secret"));
        assert_eq!(p.to_url().as_deref(), Some("http://user:secret@127.0.0.1:7890"));
        t.proxy_mode = ProxyMode::Socks;
        assert_eq!(t.draft_proxy().unwrap().to_url().as_deref(), Some("socks5://user:secret@127.0.0.1:7890"));
        t.proxy_mode = ProxyMode::None;
        assert_eq!(t.draft_proxy().unwrap().mode, ProxyMode::None);
        assert_eq!(default_port(ProxyMode::Socks), 1080);
        assert_eq!(default_port(ProxyMode::Http), 8080);

        let saved = ProxySettings::http("10.0.0.2", 3128);
        let mut t2 = TweaksState::from_settings(&Settings { proxy: saved.clone(), ..Settings::default() });
        assert_eq!(t2.proxy_mode, ProxyMode::Http);
        assert_eq!(t2.proxy_host, "10.0.0.2");
        assert_eq!(t2.proxy_port, "3128");
        t2.sync_proxy(&saved);
        assert_eq!(t2.draft_proxy().unwrap(), saved);
    }

    #[test]
    fn mirror_choices_validate_templates_and_map_to_settings() {
        // Auto picks a bundled mirror with a template and falls back to direct inside core.
        let auto = auto_mirror();
        assert_eq!(auto.id, "ghfast_top");
        let auto_template = auto_mirror_template();
        assert!(auto_template.contains("{url}"));
        assert!(auto.traffic_kinds.contains(&kormi_core::TrafficKind::ReleaseAsset));
        let m = mirror_settings_for(MirrorChoice::Auto, "").unwrap();
        assert!(m.enabled);
        assert_eq!(m.url_template.as_deref(), Some(auto_template));
        assert_eq!(mirror_choice_from(&m), MirrorChoice::Auto);

        // Direct never rewrites.
        let m = mirror_settings_for(MirrorChoice::Direct, "https://ignored/{url}").unwrap();
        assert!(!m.enabled);
        assert_eq!(m.url_template, None);
        assert_eq!(mirror_choice_from(&m), MirrorChoice::Direct);
        // Disabled or blank templates classify as Direct.
        assert_eq!(mirror_choice_from(&MirrorSettings::default()), MirrorChoice::Direct);
        assert_eq!(mirror_choice_from(&MirrorSettings { enabled: true, url_template: None }), MirrorChoice::Direct);
        assert_eq!(mirror_choice_from(&MirrorSettings { enabled: true, url_template: Some("  ".into()) }), MirrorChoice::Direct);

        // Custom template validation: https:// and exactly one {url}.
        assert_eq!(validate_mirror_template("https://mirror.example/{url}"), Ok(()));
        assert_eq!(validate_mirror_template("  https://mirror.example/proxy?u={url}  "), Ok(()));
        assert_eq!(validate_mirror_template("  https://m.example/{url}  "), Ok(()));
        assert_eq!(validate_mirror_template("http://mirror.example/{url}"), Err("tweaks_mirror_invalid"));
        assert_eq!(validate_mirror_template("mirror.example/{url}"), Err("tweaks_mirror_invalid"));
        assert_eq!(validate_mirror_template("https://mirror.example/no-placeholder"), Err("tweaks_mirror_invalid"));
        assert_eq!(validate_mirror_template("https://mirror.example/{url}/{url}"), Err("tweaks_mirror_invalid"));
        assert_eq!(validate_mirror_template(""), Err("tweaks_mirror_invalid"));
        // The accepted template actually rewrites a GitHub release asset URL.
        let settings = mirror_settings_for(MirrorChoice::Custom, " https://mirror.example/{url} ").unwrap();
        assert!(settings.enabled);
        assert_eq!(settings.url_template.as_deref(), Some("https://mirror.example/{url}"));
        assert_eq!(mirror_choice_from(&settings), MirrorChoice::Custom);
        assert_eq!(
            kormi_core::apply_mirror("https://github.com/acme/app/releases/download/v1.0.0/app.exe", &settings).as_deref(),
            Some("https://mirror.example/https://github.com/acme/app/releases/download/v1.0.0/app.exe")
        );
        assert!(mirror_settings_for(MirrorChoice::Custom, "http://bad/{url}").is_err());
        assert!(crate::i18n::has_key("tweaks_mirror_invalid"));
        for choice in MirrorChoice::ALL {
            assert!(crate::i18n::has_key(choice.label_key()));
        }

        // TweaksState initializes its mirror draft from settings.
        let mut s = Settings::default();
        s.mirror = settings.clone();
        let t = TweaksState::from_settings(&s);
        assert_eq!(t.mirror_choice, MirrorChoice::Custom);
        assert_eq!(t.mirror_template, "https://mirror.example/{url}");
        assert_eq!(t.mirror_error, None);
        assert_eq!(t.system_proxy_info, None);
        s.mirror = MirrorSettings::default();
        let t = TweaksState::from_settings(&s);
        assert_eq!(t.mirror_choice, MirrorChoice::Direct);
        assert_eq!(t.mirror_template, "");
        s.mirror = mirror_settings_for(MirrorChoice::Auto, "").unwrap();
        assert_eq!(TweaksState::from_settings(&s).mirror_choice, MirrorChoice::Auto);
    }

    #[test]
    fn download_task_progress() {
        let task = DownloadTask {
            id: 1,
            repo_id: 0,
            repo_summary: None,
            app_name: "App".into(),
            tag: "v1.0.0".into(),
            version: "1.0.0".into(),
            asset_id: 1,
            asset_name: "app.exe".into(),
            asset_url: String::new(),
            asset_digest: None,
            asset_size: 1000,
            dest: PathBuf::from("app.exe"),
            stage: TaskStage::Downloading,
            downloaded: 250,
            total: Some(1000),
            digest_verified: false,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(task.fraction(), Some(0.25));
        let mut t2 = DownloadTask { total: None, asset_size: 0, ..task };
        t2.total = None;
        assert_eq!(t2.fraction(), None);
        let _ = RepoSummary::default();
    }
}
