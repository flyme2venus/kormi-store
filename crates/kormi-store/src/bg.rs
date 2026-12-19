//! Messages sent from background worker threads back to the app (over one `mpsc` channel; every
//! sender calls `Waker::wake()` right after sending so `App::update` / `App::ui` picks them up).

use std::path::PathBuf;
use std::sync::Arc;

use cpui::Bitmap;
use kormi_core::{
    DevicePollOutcome, DeviceStart, DiscoveryPlatform, DownloadOutcome, DownloadProgress, ExplorePage, FavoriteRepo,
    HiddenRepo, HomeCategory, InstalledApp, InstalledAppRecord, KormiError, MyReviewState, PatValidation,
    ReadmeDocument, RecentlyViewed, Release, RepoSummary, ReviewsPage, SearchHistoryEntry, SearchResult, StarredRepo,
    StarredRepository, StoredToken, TopicCategory, TranslationProvider, TranslationResult, UserProfile, WebOAuthStart,
};
use winc_preview::image::{Picture, Pixels};

use crate::nav::RepoKey;
use crate::repopages::{RepoPagesKind, RepoRow};
use crate::sources::HostTokenRow;

/// Result of paging GitHub's `/user/starred` for the import action.
pub struct StarredImportBatch {
    pub entries: Vec<StarredRepo>,
    /// True when the page cap was reached while more stars may remain on GitHub.
    pub capped: bool,
    /// Error that stopped paging after at least one page succeeded (partial import).
    pub partial_error: Option<KormiError>,
}

/// A device-flow start plus which path answered (backend first, direct GitHub fallback).
pub struct DeviceStarted {
    pub start: DeviceStart,
    pub direct: bool,
}

/// Result of the profile fetch kicked off after sign-in / on refresh: the authenticated user and
/// the first page of their repositories (`None` when the profile request itself failed).
pub struct ProfileBundle {
    pub user: Result<UserProfile, KormiError>,
    pub repos: Option<Result<Vec<RepoSummary>, KormiError>>,
}

/// Which chart list a request is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChartKind {
    Category(HomeCategory),
    Topic(TopicCategory),
}

/// Why a registry scan ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanReason {
    Startup,
    Manual,
    AfterInstall,
    AfterUninstall,
}

/// Everything worker threads report back.
pub enum BgMsg {
    Installed {
        reason: ScanReason,
        result: Result<Vec<InstalledApp>, KormiError>,
    },
    Explore {
        req: u64,
        page: u32,
        result: Result<ExplorePage, KormiError>,
    },
    Chart {
        req: u64,
        kind: ChartKind,
        platform: DiscoveryPlatform,
        result: Result<Vec<RepoSummary>, KormiError>,
    },
    Search {
        req: u64,
        page: u32,
        result: Result<SearchResult, KormiError>,
    },
    Repo {
        key: RepoKey,
        req: u64,
        result: Result<RepoSummary, KormiError>,
    },
    Releases {
        key: RepoKey,
        req: u64,
        result: Result<Vec<Release>, KormiError>,
    },
    Readme {
        key: RepoKey,
        req: u64,
        result: Result<Option<ReadmeDocument>, KormiError>,
    },
    DownloadProgress {
        task: u64,
        progress: DownloadProgress,
    },
    DownloadDone {
        task: u64,
        result: Result<DownloadOutcome, KormiError>,
    },
    InstallLaunched {
        task: u64,
        result: Result<(), KormiError>,
    },
    UpdateChecked {
        key: RepoKey,
        result: Result<Option<crate::state::UpdatePick>, KormiError>,
    },
    Avatar {
        url: String,
        result: Result<Arc<Bitmap>, String>,
    },
    MarkdownLoaded {
        path: PathBuf,
        result: Result<Arc<Picture>, String>,
    },
    MarkdownRendered {
        path: PathBuf,
        size: (u32, u32),
        result: Result<Arc<Pixels>, String>,
    },
    ProxyTested {
        req: u64,
        result: Result<u64, KormiError>,
    },
    CacheSize {
        bytes: u64,
    },
    CacheCleared {
        result: Result<u64, KormiError>,
    },
    DownloadsSize {
        bytes: u64,
    },
    /// Authoritative favourites list written by the store worker.
    Favourites(Vec<FavoriteRepo>),
    /// Authoritative recently-viewed list written by the store worker.
    Recent(Vec<RecentlyViewed>),
    /// Authoritative search history written by the store worker.
    SearchHistory(Vec<SearchHistoryEntry>),
    /// Authoritative installed-record list written by the store worker.
    Records(Vec<InstalledAppRecord>),
    /// A store write failed (settings save, favourite toggle, …).
    StoreFailed(KormiError),

    // ---- Wave 3: account / sign-in / profile
    /// `start_web_oauth` finished (the pending request is already saved to disk on success).
    WebOAuthStarted {
        req: u64,
        result: Result<WebOAuthStart, KormiError>,
    },
    /// `consume_handoff` finished for a validated callback.
    WebOAuthHandoff {
        req: u64,
        result: Result<StoredToken, KormiError>,
    },
    /// Device flow start (backend, or direct fallback).
    DeviceStarted {
        req: u64,
        result: Result<DeviceStarted, KormiError>,
    },
    /// One device-flow poll finished.
    DevicePolled {
        req: u64,
        outcome: Result<DevicePollOutcome, KormiError>,
    },
    /// A pasted personal access token was checked against GitHub.
    PatChecked {
        req: u64,
        token: String,
        validation: PatValidation,
    },
    /// DPAPI token store save/clear finished.
    SessionStored {
        result: Result<(), KormiError>,
    },
    /// Authenticated profile and first page of repositories.
    ProfileFetched {
        req: u64,
        bundle: ProfileBundle,
    },
    /// Another page of the signed-in user's repositories.
    ProfileRepos {
        req: u64,
        page: u32,
        result: Result<Vec<RepoSummary>, KormiError>,
    },

    // ---- Wave 3: reviews
    ReviewsPage {
        key: RepoKey,
        req: u64,
        page: u32,
        result: Result<ReviewsPage, KormiError>,
    },
    MyReview {
        key: RepoKey,
        req: u64,
        result: Result<MyReviewState, KormiError>,
    },
    ReviewSubmitted {
        key: RepoKey,
        req: u64,
        result: Result<kormi_core::Review, KormiError>,
    },
    ReviewDeleted {
        key: RepoKey,
        req: u64,
        result: Result<(), KormiError>,
    },
    ReviewVoted {
        key: RepoKey,
        review_id: String,
        result: Result<(), KormiError>,
    },
    ReviewReported {
        key: RepoKey,
        req: u64,
        result: Result<(), KormiError>,
    },

    /// Detected Windows system proxy URL (`None` = no system proxy configured).
    SystemProxyInfo {
        proxy_url: Option<String>,
    },

    // ---- Wave 4: starred repositories
    /// Starred list re-read from disk on refresh.
    Starred(Vec<StarredRepository>),
    /// Result of a starred-store write worker (`set_starred` / `save_starred`).
    StarredPersisted {
        result: Result<Vec<StarredRepository>, KormiError>,
    },
    /// Result of PUT/DELETE `/user/starred/{owner}/{repo}` for one optimistic toggle.
    StarSync {
        key: RepoKey,
        generation: u64,
        on: bool,
        item: StarredRepository,
        result: Result<(), KormiError>,
    },
    /// Result of GET `/user/starred/{owner}/{repo}` when Details opens.
    StarChecked {
        key: RepoKey,
        req: u64,
        generation: u64,
        result: Result<bool, KormiError>,
    },
    /// Result of paging GitHub's starred repositories for the import button.
    StarredImportDone {
        req: u64,
        result: Result<StarredImportBatch, KormiError>,
    },

    // ---- Wave 4: translation
    /// A translation request finished (README or, when `notes` is true, release notes):
    /// cached and shown when still current.
    ReadmeTranslated {
        key: RepoKey,
        req: u64,
        target: String,
        provider: TranslationProvider,
        content_hash: u64,
        notes: bool,
        result: Result<TranslationResult, KormiError>,
    },

    // ---- Wave 5: repo pages (issues / pull requests)
    RepoPages {
        kind: RepoPagesKind,
        key: RepoKey,
        req: u64,
        page: u32,
        result: Result<(Vec<RepoRow>, bool), KormiError>,
    },

    // ---- Wave 5: developer profile
    DevProfile {
        username: String,
        req: u64,
        profile: Result<UserProfile, KormiError>,
        repos: Option<Result<Vec<RepoSummary>, KormiError>>,
    },
    DevProfileRepos {
        username: String,
        req: u64,
        page: u32,
        result: Result<Vec<RepoSummary>, KormiError>,
    },

    // ---- Wave 5: sources, host tokens, hidden repositories
    HostTokens {
        result: Result<Vec<HostTokenRow>, String>,
    },
    HostTokenSaved {
        host: String,
        result: Result<(), KormiError>,
    },
    HostTokenDeleted {
        host: String,
        result: Result<(), KormiError>,
    },
    /// Authoritative hidden-repository list after a store write.
    HiddenRepos {
        list: Vec<HiddenRepo>,
    },
}
