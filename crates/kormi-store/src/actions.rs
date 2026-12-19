//! User intents collected while declaring the interface and applied by `App` after the UI pass.

use kormi_core::{DiscoveryPlatform, FeedCategory, IssueState, RepoSummary, ReviewSort, SortBy};

use crate::account::AuthTab;
use crate::i18n::Lang;
use crate::nav::{RepoKey, Screen};
use crate::repopages::RepoPagesKind;
use crate::state::{Channel, ChartTab, FavouritesSort, LibrarySort, StarredSort, TweaksSection};

/// Everything a widget can ask the app to do. UI modules only push actions; `KormiApp` applies them
/// in [`crate::app::KormiApp::apply_actions`] where state, client and store calls live.
#[derive(Clone, Debug)]
pub enum Action {
    // ---- shell
    Back,
    Forward,
    SelectTop(Screen),
    OpenTweaksSection(TweaksSection),
    Refresh,
    Quit,
    SetPlatform(DiscoveryPlatform),
    SetCategory(FeedCategory),
    OpenUrl(String),
    CopyText(String),

    // ---- explore
    ExploreRetry,
    ExploreLoadMore,

    // ---- charts
    ChartsTab(ChartTab),
    ChartsTopic(Option<kormi_core::TopicCategory>),
    ChartsRetry,

    // ---- search
    SearchSubmit,
    SearchLoadMore,
    SearchRetry,
    SearchRun(String),
    SearchRemoveHistory(String),
    SearchClearHistory,
    SearchPlatform(DiscoveryPlatform),
    SearchSort(SortBy),
    SearchSource(String),

    // ---- cards & local lists
    OpenDetails(RepoKey),
    ToggleFavourite(RepoSummary),
    RemoveFavourite(i64),
    RemoveRecent(i64),
    ClearRecentConfirm,

    // ---- details
    DetailsRetry,
    DetailsPickRelease(i64),
    DetailsPickAsset(i64),
    DetailsChannel(Channel),
    DetailsInstall,
    DetailsOpen,
    DetailsUninstallRequest,
    DetailsCancelTask,
    DetailsExpandNotes(bool),
    DetailsToggleReadmeTranslation,
    DetailsToggleNotesTranslation,
    /// A `#fragment` README link whose heading doesn't exist in the document.
    DetailsAnchorMissing,
    OpenRepoIssues(RepoKey),
    OpenRepoPulls(RepoKey),
    HideRepoRequest(RepoKey),
    UnhideRepo(i64),
    UnhideAllRepos,

    // ---- repo pages (Issues / Pull requests)
    RepoPagesFilter(RepoPagesKind, IssueState),
    RepoPagesRetry(RepoPagesKind),
    RepoPagesLoadMore(RepoPagesKind),

    // ---- developer profile
    OpenDeveloperProfile(String),
    DevProfileRetry,
    DevProfileLoadMore,

    // ---- library
    LibraryCheckUpdates,
    LibraryUpdateAll,
    LibraryOpen(String),
    LibraryUninstall(String),
    LibraryDetails(String),
    LibraryUpdate(String),
    LibrarySort(LibrarySort),
    LibraryCancelTask(u64),

    // ---- favourites
    FavouritesSort(FavouritesSort),

    // ---- starred
    ToggleStarred(RepoSummary),
    RemoveStarred(RepoKey),
    StarredSort(StarredSort),
    StarredImport,

    // ---- tweaks
    TweaksSection(TweaksSection),
    SettingsChanged,
    LanguageChanged(Lang),
    ProxyTest,
    ProxySave,
    MirrorSave,
    TranslationSave,
    AddCustomHost,
    RemoveCustomHost(String),
    SaveHostToken,
    DeleteHostTokenRequest(String),
    RefreshHostTokens,
    ClearCacheRequest,
    RefreshSizes,
    OpenDownloadsFolder,

    // ---- account / sign-in
    AuthTab(AuthTab),
    AuthStartWeb,
    AuthCancelWeb,
    AuthWebPasteSubmit,
    AuthStartDevice,
    AuthDeviceCheckNow,
    AuthDeviceCancel,
    AuthPatSubmit,
    AccountRefresh,
    AccountLoadMoreRepos,
    AccountSignOutRequest,

    // ---- reviews
    ReviewsSort(ReviewSort, RepoKey),
    ReviewsSetFilter(Option<u8>, RepoKey),
    ReviewsRetry(RepoKey),
    ReviewsLoadMore(RepoKey),
    ReviewsNewComposer(RepoKey, u8),
    ReviewsEditComposer(RepoKey),
    ReviewsSubmitComposer(RepoKey),
    ReviewsDeleteRequest(RepoKey),
    ReviewsConfirmDelete(RepoKey),
    ReviewsToggleExpanded(RepoKey, String),
    ReviewsVote { key: RepoKey, review_id: String, value: i8 },
    ReviewsReportOpen { key: RepoKey, review_id: String, author: String },
    ReviewsReportSubmit(RepoKey),
    ReviewsGoToAccount,
}

/// Tone of a queued toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Info,
    Success,
    Warning,
    Danger,
}

/// A toast waiting to be emitted at the end of the UI pass.
#[derive(Clone, Debug)]
pub struct ToastSpec {
    pub text: String,
    pub tone: ToastTone,
}
