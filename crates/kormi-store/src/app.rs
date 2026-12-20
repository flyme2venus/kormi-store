//! Application state, background task orchestration and the `App` implementation.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::{App, AppControl, Frame, Key, Rect, Shortcut, Style, Ui, Waker, Window};
use cpui_desktop::{SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu};
use cpui_notify::{Notification, Notifications};
use kormi_core::{
    ClientConfig, DevicePollOutcome, DiscoveryPlatform, DownloadProgress, FavoriteRepo, FeedCategory, HiddenRepo,
    InMemoryTokenStore, InstalledApp, InstalledAppRecord, IssueState, KormiClient, KormiError, MangaPaper,
    MyReviewState, PatValidation, ReadmeDocument, RecentlyViewed, Release, ReleaseAsset, ReportReason, RepoOwner,
    RepoSummary, Review, ReviewDraft, ReviewTarget, SearchHistoryEntry, SearchRequest, SearchSource, Settings,
    SortOrder, StarredRepository, StoredToken, Store, TokenStore, TranslationProvider, TranslationResult,
    WindowsArch, install_asset, launch_app, match_installed, now_ms, open_url, resolve_launch_exe,
    scan_installed_apps, uninstall_app,
};

use crate::account::{
    self, AcceptedCallback, AuthErrorKind, AuthTab, AuthUiState, DeviceFlowState, DevicePollResult, DevicePrompt,
    PendingWebOAuth, SessionState, WebAuthState, GITHUB_DEVICE_CLIENT_ID,
};
use crate::actions::{Action, ToastSpec, ToastTone};
use crate::bg::{BgMsg, ChartKind, ProfileBundle, ScanReason, StarredImportBatch};
use crate::i18n::{self, Lang, tr, tf};
use crate::images::ImageService;
use crate::markdown::{ImageResolver, MarkdownView};
use crate::nav::{Nav, RepoKey, Screen};
use crate::prefs::{AppPrefs, WindowState};
use crate::profile::{
    CachedProfile, DeveloperProfileState, PROFILE_CACHE_CAP, PROFILE_CACHE_TTL_MS, ProfileCache,
    PROFILE_REPOS_MAX_PAGES, PROFILE_REPOS_PER_PAGE as DEV_PROFILE_REPOS_PER_PAGE, cache_key, merge_profile_repos,
    normalize_username,
};
use crate::repopages::{
    REPO_PAGES_MAX_PAGES, REPO_PAGES_PER_PAGE, RepoPagesKind, RepoPagesState, merge_rows, rows_from_issues,
    rows_from_pulls,
};
use crate::reviews::{MineLoad, ReportDialog, ReviewComposer};
use crate::sources::{
    GITHUB_HOST, HostTokenRow, hidden_from_summary, is_forge_source, normalize_host, source_label, source_options,
    stored_host_token, validate_forge_host, validate_token_form,
};
use crate::state::{
    ChartsState, DIALOG_KEY, DetailsState, DialogKind, DownloadTask, ExploreState, FavouritesState, LibrarySort,
    LibraryState, RecentState, SearchState, StarredState, TaskStage, TweaksSection, TweaksState, UpdatePick,
    best_update_from_releases, is_installer_asset, latest_release_tag, normalize_host_opt, record_for,
};
use crate::translate::{
    ReadmeTranslation, TranslationCache, TranslationKey, TranslationStatus, effective_target_lang,
    language_display_name,
};
use crate::theme::{MangaPalette, MarkdownTheme, ResolvedTheme};
use crate::ui::details::{
    DetailsEnv, NOTES_BASE_FONT, NOTES_COLLAPSED_HEIGHT, NOTES_TAG, README_TAG, notes_area_width,
};
use crate::ui::library::{LibraryRow, LibraryView};
use crate::ui::reviews::{COMPOSER_DIALOG, DELETE_DIALOG, REPORT_DIALOG};
use crate::ui::shell::{TopBar, topbar};
use crate::ui::{self as ui_mod, UiCtx};
use crate::util::{error_brief, safe_file_name, strip_tag, version_is_newer};

/// Cooldown of the manual refresh on Details (seconds).
const REFRESH_COOLDOWN_SECS: u64 = 5;
/// Recently viewed list cap.
const RECENT_LIMIT: usize = 50;
/// Search history cap.
const HISTORY_LIMIT: usize = 20;
/// Maximum number of Details pages kept in memory.
const DETAILS_CACHE: usize = 6;
/// How long public review reads pass a `fresh` nonce after the viewer's own write (CDN s-maxage).
const REVIEW_FRESH_MS: i64 = 5 * 60 * 1000;
/// Repositories requested per profile page.
const PROFILE_REPOS_PER_PAGE: u32 = 30;
/// Maximum GitHub starred pages fetched by "Import GitHub stars" (100 per page).
const STARRED_IMPORT_MAX_PAGES: u32 = 5;
/// Repositories requested per GitHub starred page.
const STARRED_IMPORT_PER_PAGE: u32 = 100;
/// Entries kept in the in-memory README translation cache.
const TRANSLATION_CACHE_CAP: usize = 12;

/// Runs `job` on a dedicated FIFO worker thread for local-store mutations.
///
/// Every store read-modify-write (favourites, recent, search history, starred, installed records,
/// hidden repos, settings snapshots) goes through this one thread, so rapid user actions are
/// applied in submission order: no lost updates, and the authoritative result messages they send
/// back arrive in the same order (a stale list can never overwrite a newer one).
fn spawn_store_write(job: impl FnOnce() + Send + 'static) {
    use std::sync::mpsc::{self, Sender};
    use std::sync::{Mutex, OnceLock};

    type Job = Box<dyn FnOnce() + Send>;
    static QUEUE: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();

    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for job in rx {
                job();
            }
        });
        Mutex::new(tx)
    });
    let tx = tx.lock().unwrap_or_else(|e| e.into_inner());
    let _ = tx.send(Box::new(job));
}

/// The application.
pub struct KormiApp {
    store: Store,
    client: Arc<KormiClient>,
    tx: Sender<BgMsg>,
    rx: Receiver<BgMsg>,
    waker: Option<Waker>,
    images: ImageService,
    started: bool,
    /// Single-instance handle (held for the life of the process; `None` in tests).
    instance: Option<SingleInstance>,
    /// Deep link passed on the command line (processed once on startup).
    startup_deep_link: Option<String>,
    /// False in offscreen tests: never touches the registry / system proxy / protocol registration.
    system_integration: bool,

    // ---- persisted state
    settings: Settings,
    resolved: ResolvedTheme,
    theme_dirty: bool,
    needs_repaint: bool,
    favourites: Vec<FavoriteRepo>,
    starred: Vec<StarredRepository>,
    recent: Vec<RecentlyViewed>,
    history: Vec<SearchHistoryEntry>,
    records: Vec<InstalledAppRecord>,
    installed: Vec<InstalledApp>,

    // ---- navigation & browse filters
    nav: Nav,
    browse_platform: DiscoveryPlatform,
    browse_category: FeedCategory,

    // ---- screens
    explore: ExploreState,
    charts: ChartsState,
    search: SearchState,
    details: HashMap<RepoKey, DetailsState>,
    details_order: Vec<RepoKey>,
    library: LibraryState,
    favourites_ui: FavouritesState,
    starred_ui: StarredState,
    recent_ui: RecentState,
    tweaks: TweaksState,
    /// Small bounded in-memory cache of translated READMEs (per repo/content/target/provider).
    translation_cache: TranslationCache,
    /// Per-repository star toggle generation (guards remote sync against toggles in flight).
    star_toggle_gen: HashMap<RepoKey, u64>,
    /// Latest `is_repo_starred` query per repository: `(request id, toggle generation at start)`.
    star_sync_req: HashMap<RepoKey, (u64, u64)>,
    /// Starred-store write workers currently in flight.
    starred_store_pending: usize,

    /// Proxy settings currently applied to the client + image loader (so unrelated settings
    /// changes do not re-resolve the Windows system proxy).
    applied_proxy: kormi_core::ProxySettings,

    // ---- account / sign-in / profile (Wave 3)
    session: SessionState,
    account: AuthUiState,
    account_scroll: f32,
    account_scroll_restore: bool,
    /// Return to the screen that prompted sign-in once sign-in succeeds.
    return_after_sign_in: bool,
    /// CPUI dialog keys to open / close after the frame.
    open_dialog_keys: Vec<&'static str>,
    close_dialog_keys: Vec<&'static str>,
    /// Whether each in-flight review write was an edit (for the success toast).
    review_write_edits: HashMap<u64, bool>,

    // ---- Wave 5: repo pages, developer profile, token store
    /// Token persistence (DPAPI in the real app, in-memory in offscreen tests).
    token_store: Arc<dyn TokenStore>,
    issues: RepoPagesState,
    pulls: RepoPagesState,
    dev_profile: DeveloperProfileState,
    profile_cache: ProfileCache,

    // ---- Wave 6: app-local prefs, tray icon, system notifications
    prefs: AppPrefs,
    last_window_state: Option<WindowState>,
    window_dirty_since: Option<Instant>,
    tray: Option<Tray>,
    tray_tried: bool,
    tray_lang: Lang,
    notifications: Option<Notifications>,
    notifications_tried: bool,

    // ---- tasks / transient
    tasks: HashMap<RepoKey, DownloadTask>,
    next_task_id: u64,
    next_req: u64,
    dialog: Option<DialogKind>,
    dialog_request: Option<DialogKind>,
    toasts: Vec<ToastSpec>,
    pending_copy: Option<String>,
    quit_requested: bool,
    /// Hover state of the custom close caption button from the previous frame (its hover red
    /// background needs a white glyph; one-frame lag keeps the glyph readable when not hovered).
    caption_close_hovered: bool,
    /// Markdown colors of the current frame (used by `paint`).
    md_theme: MarkdownTheme,
    base_font: f32,
    /// Small offscreen renderer used to measure Markdown layouts from `ui` (What's New).
    md_measure: Option<cpui_render::Renderer>,
}

impl KormiApp {
    /// Opens the app on top of `store` (already opened at the default or a custom root).
    pub fn new(store: Store) -> Self {
        Self::new_with(store, true)
    }

    /// Like [`KormiApp::new`], with `system_integration` disabled for tests that must not touch the
    /// registry, DPAPI or the system proxy configuration.
    fn new_with(store: Store, system_integration: bool) -> Self {
        let settings_path = store.root().join("settings.json");
        let first_run = !settings_path.exists();
        let mut settings = store.load_settings();
        if first_run {
            // Sensible defaults for the Windows client: system language, grid cards, Windows feeds.
            settings.language = crate::sys_locale::default_ui_lang().tag().to_string();
            settings.repo_grid_layout = true;
            settings.discovery_platforms = vec![DiscoveryPlatform::Windows];
            let _ = store.save_settings(&settings);
        } else if settings.language.trim().is_empty() {
            settings.language = Lang::En.tag().to_string();
        }
        let lang = Lang::from_tag(&settings.language);
        i18n::set_lang(lang);
        let browse_platform = platform_from_settings(&settings);
        let resolved = ResolvedTheme::from_settings(&settings);

        let mut cfg = ClientConfig::default();
        if system_integration {
            cfg.apply_settings(&settings);
        } else {
            cfg.proxy = settings.proxy.to_url();
        }
        let client = Arc::new(KormiClient::with_config(cfg).unwrap_or_else(|_| KormiClient::new()));
        if system_integration {
            // Resolves the WinINET system proxy (and its bypass list) once at startup.
            let _ = client.apply_settings(&settings);
        }

        // GitHub token from the DPAPI store (or an in-memory store in offscreen tests). No file
        // means no DPAPI call; a corrupt or undecryptable file starts signed out with the
        // session-expired notice so the user can sign in again (the next save overwrites it).
        let mut session = SessionState::default();
        let token_store: Arc<dyn TokenStore> = if system_integration {
            let dpapi = store.dpapi_token_store();
            match dpapi.try_load() {
                Ok(stored) => {
                    if let Some(token) = stored
                        && token.access_token_trimmed().is_some()
                    {
                        session.begin_signed_in(&token);
                    }
                    // Loads the GitHub token and every stored per-host token for the client.
                    client.load_tokens(&dpapi);
                }
                Err(_) => session.expired = true,
            }
            Arc::new(dpapi)
        } else {
            let memory = InMemoryTokenStore::new();
            client.load_tokens(&memory);
            Arc::new(memory)
        };

        // A web-OAuth request persisted by a previous run: restore it if the watchdog has not
        // elapsed yet so a cold-start `githubstore://auth?...` callback can finish the sign-in.
        let mut account = AuthUiState::default();
        if let Some(saved) = crate::deeplink::load_pending_oauth(store.root()) {
            let pending = PendingWebOAuth {
                state: saved.state,
                auth_url: saved.auth_url,
                started_at_ms: saved.started_at_ms,
            };
            if pending.timed_out(now_ms()) {
                crate::deeplink::clear_pending_oauth(store.root());
            } else {
                account.web = WebAuthState::Waiting {
                    pending,
                    callback_input: String::new(),
                    paste_error: None,
                };
                account.show_options = true;
            }
        }

        let (tx, rx) = channel();
        let mut images = ImageService::new(tx.clone(), store.root().join("cache").join("images"));
        images.set_proxy(if system_integration {
            settings.effective_proxy_url()
        } else {
            settings.proxy.to_url()
        });

        let favourites = store.load_favourites();
        let starred = store.load_starred();
        let recent = store.load_recently_viewed();
        let history = store.load_search_history();
        let records = store.load_installed_cache();
        let mut prefs = crate::prefs::load_prefs(store.root());
        let mut search = SearchState::default();
        search.platform = browse_platform;
        if let Some(src) = prefs.search_source.as_deref().and_then(crate::sources::normalize_host) {
            let allowed = source_options(&settings.custom_forge_hosts);
            if allowed.iter().any(|(h, _)| h.eq_ignore_ascii_case(&src)) {
                search.source = src;
            } else {
                prefs.search_source = None;
            }
        }
        let tweaks = TweaksState::from_settings(&settings);
        let library = LibraryState::default();
        let applied_proxy = settings.proxy.clone();

        KormiApp {
            store,
            client,
            tx,
            rx,
            waker: None,
            images,
            started: false,
            instance: None,
            startup_deep_link: None,
            system_integration,
            settings,
            resolved,
            theme_dirty: false,
            needs_repaint: false,
            favourites,
            starred,
            recent,
            history,
            records,
            installed: Vec::new(),
            nav: Nav::new(),
            browse_platform,
            browse_category: FeedCategory::All,
            explore: ExploreState::default(),
            charts: ChartsState::default(),
            search,
            details: HashMap::new(),
            details_order: Vec::new(),
            library,
            favourites_ui: FavouritesState::default(),
            starred_ui: StarredState::default(),
            recent_ui: RecentState::default(),
            tweaks,
            translation_cache: TranslationCache::new(TRANSLATION_CACHE_CAP),
            star_toggle_gen: HashMap::new(),
            star_sync_req: HashMap::new(),
            starred_store_pending: 0,
            applied_proxy,
            session,
            account,
            account_scroll: 0.0,
            account_scroll_restore: false,
            return_after_sign_in: false,
            open_dialog_keys: Vec::new(),
            close_dialog_keys: Vec::new(),
            review_write_edits: HashMap::new(),
            token_store,
            issues: RepoPagesState::new(RepoPagesKind::Issues),
            pulls: RepoPagesState::new(RepoPagesKind::Pulls),
            dev_profile: DeveloperProfileState::default(),
            profile_cache: ProfileCache::new(PROFILE_CACHE_CAP),
            prefs,
            last_window_state: None,
            window_dirty_since: None,
            tray: None,
            tray_tried: false,
            tray_lang: i18n::lang(),
            notifications: None,
            notifications_tried: false,
            tasks: HashMap::new(),
            next_task_id: 1,
            next_req: 1,
            dialog: None,
            dialog_request: None,
            toasts: Vec::new(),
            pending_copy: None,
            quit_requested: false,
            caption_close_hovered: false,
            md_theme: MarkdownTheme::from_cpui(&resolved.light.cpui_theme()),
            base_font: 14.0,
            md_measure: None,
        }
    }

    /// Keeps the single-instance handle (later launches hand their arguments to this process).
    pub fn attach_instance(&mut self, instance: Option<SingleInstance>) {
        self.instance = instance;
    }

    /// Records the deep link (if any) this launch was started with; processed once on startup.
    pub fn set_startup_deep_link(&mut self, uri: String) {
        self.startup_deep_link = Some(uri);
    }

    /// Current persisted settings (used by `main` to build the initial window options).
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Saved window geometry from `window.json` (already clamped by [`crate::prefs`]).
    pub fn saved_window(&self) -> Option<WindowState> {
        self.prefs.window.clone()
    }

    // -----------------------------------------------------------------------
    // infrastructure
    // -----------------------------------------------------------------------

    fn alloc_req(&mut self) -> u64 {
        let id = self.next_req;
        self.next_req += 1;
        id
    }

    fn wake_handle(&self) -> (Sender<BgMsg>, Option<Waker>) {
        (self.tx.clone(), self.waker.clone())
    }

    fn toast(&mut self, text: impl Into<String>, tone: ToastTone) {
        self.toasts.push(ToastSpec { text: text.into(), tone });
    }

    fn downloads_dir(&self) -> PathBuf {
        self.store.root().join("downloads")
    }

    fn images_cache_dir(&self) -> PathBuf {
        self.store.root().join("cache").join("images")
    }

    fn ensure_started(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        self.spawn_scan(ScanReason::Startup);
        self.load_explore_page(1);
        self.request_cache_size();
        self.request_downloads_size();
        if self.system_integration {
            // Register `githubstore://` for this executable when missing (HKCU only) off the UI thread.
            let (tx, waker) = self.wake_handle();
            std::thread::spawn(move || {
                let _ = kormi_core::ensure_deep_link_protocol_registered();
                if let Some(w) = waker {
                    w.wake();
                }
                drop(tx);
            });
            self.refresh_system_proxy_info();
        }
        if self.session.signed_in() && !self.session.expired {
            self.fetch_profile();
        }
        if let Some(uri) = self.startup_deep_link.take() {
            self.handle_deep_link_uri(&uri);
        }
    }

    /// Refreshes the detected Windows system proxy shown read-only in Tweaks → Connectivity.
    fn refresh_system_proxy_info(&mut self) {
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let proxy_url = kormi_core::system_proxy().and_then(|cfg| cfg.proxy_url());
            let _ = tx.send(BgMsg::SystemProxyInfo { proxy_url });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn spawn_scan(&mut self, reason: ScanReason) {
        if matches!(reason, ScanReason::Startup | ScanReason::Manual) {
            self.library.scanning = true;
            if reason == ScanReason::Manual {
                self.library.scan_req = self.alloc_req();
            }
        }
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = scan_installed_apps();
            let _ = tx.send(BgMsg::Installed { reason, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn spawn_delayed_scan(&self, reason: ScanReason, delay_ms: u64) {
        if !self.system_integration {
            // Offscreen tests reconcile updates against injected `installed` state, never the registry.
            return;
        }
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(delay_ms));
            let result = scan_installed_apps();
            let _ = tx.send(BgMsg::Installed { reason, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn request_cache_size(&self) {
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let bytes = store.cache_size().unwrap_or(0);
            let _ = tx.send(BgMsg::CacheSize { bytes });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn request_downloads_size(&self) {
        let dir = self.downloads_dir();
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let bytes = dir_size(&dir);
            let _ = tx.send(BgMsg::DownloadsSize { bytes });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn persist_settings(&self) {
        let store = self.store.clone();
        let settings = self.settings.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            if let Err(e) = store.save_settings(&settings) {
                let _ = tx.send(BgMsg::StoreFailed(e));
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    /// Queues an async prefs snapshot on the serialized store-writer queue (same FIFO worker as
    /// the other store writes, so writes can never reorder against each other or a close flush).
    fn save_prefs_async(&self) {
        let store = self.store.clone();
        let prefs = self.prefs.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            if let Err(e) = crate::prefs::save_prefs(store.root(), &prefs) {
                let _ = tx.send(BgMsg::StoreFailed(e));
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    /// Flushes app-local prefs (`window.json`) synchronously; used on close and quit so the final
    /// window geometry is never lost. Enqueued on the same FIFO store-writer queue and waits for
    /// its own write to finish, so any older queued snapshot runs first and cannot overwrite it.
    fn flush_prefs(&mut self) {
        if self.system_integration
            && let Some(state) = self.last_window_state.as_ref().map(crate::prefs::sanitize_window)
            && self.prefs.window.as_ref().is_none_or(|prev| prev != &state)
        {
            self.prefs.window = Some(state);
        }
        self.window_dirty_since = None;
        let root = self.store.root().to_path_buf();
        let prefs = self.prefs.clone();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        spawn_store_write(move || {
            let _ = crate::prefs::save_prefs(&root, &prefs);
            let _ = done_tx.send(());
        });
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    }

    /// Observes the live window geometry and schedules a debounced save (500 ms after the last
    /// change) once it settles; only the integrated app persists geometry.
    fn track_window_state(&mut self, ui: &mut Ui<'_>) {
        // A maximized window reports the work-area size; keep the last normal geometry so the
        // next launch restores the un-maximized size instead of a screen-sized window.
        if ui.window_maximized() {
            return;
        }
        let (w, h) = ui.window_size();
        if !w.is_finite() || !h.is_finite() || w < 100.0 || h < 100.0 {
            return;
        }
        let pos = ui.window_position();
        let state = crate::prefs::sanitize_window(&WindowState {
            width: w,
            height: h,
            x: pos.map(|p| p.0),
            y: pos.map(|p| p.1),
        });
        let differs = self
            .last_window_state
            .as_ref()
            .is_none_or(|prev| crate::prefs::window_changed(prev, &state));
        if differs {
            self.last_window_state = Some(state);
            self.window_dirty_since = Some(Instant::now());
            ui.request_repaint_after(Duration::from_millis(650));
            return;
        }
        if self
            .window_dirty_since
            .is_some_and(|since| since.elapsed() >= Duration::from_millis(500))
        {
            self.window_dirty_since = None;
            if let Some(state) = self.last_window_state.clone()
                && self.prefs.window.as_ref() != Some(&state)
            {
                self.prefs.window = Some(state);
                self.save_prefs_async();
            }
        }
    }

    /// 32×32+ icon for the notification area (the packaged app icon, or a small crimson tile).
    fn tray_icon() -> Option<cpui::Bitmap> {
        if let Ok(icon) = cpui::Bitmap::from_png(crate::APP_ICON_PNG) {
            return Some(icon);
        }
        let size = 32u32;
        let mut rgba = Vec::with_capacity((size * size * 4) as usize);
        for y in 0..size {
            for x in 0..size {
                let border = x < 3 || y < 3 || x >= size - 3 || y >= size - 3;
                let px: [u8; 4] = if border { [0x1B, 0x15, 0x0D, 0xFF] } else { [0xD8, 0x20, 0x2A, 0xFF] };
                rgba.extend_from_slice(&px);
            }
        }
        cpui::Bitmap::from_rgba(size, size, rgba)
    }

    fn apply_tray_menu(&self) {
        if let Some(tray) = &self.tray {
            tray.set_menu(
                &TrayMenu::new()
                    .item(TrayItem::new("show", tr("tray_show")))
                    .separator()
                    .item(TrayItem::new("quit", tr("tray_quit"))),
            );
        }
    }

    /// Creates the tray icon once (integrated runs only) and handles its events.
    fn sync_tray(&mut self, app: &mut AppControl<'_>) {
        if !self.system_integration {
            return;
        }
        if !self.tray_tried {
            self.tray_tried = true;
            if let Some(icon) = Self::tray_icon()
                && let Ok(tray) = Tray::new(crate::INSTANCE_NAME, &icon)
            {
                tray.wake_with(app.waker());
                tray.set_tooltip("Kormi Store");
                self.tray = Some(tray);
                self.tray_lang = i18n::lang();
                self.apply_tray_menu();
            }
        } else if self.tray.is_some() && self.tray_lang != i18n::lang() {
            self.tray_lang = i18n::lang();
            self.apply_tray_menu();
        }
        let events: Vec<TrayEvent> = self.tray.iter().flat_map(Tray::events).collect();
        for event in events {
            match event {
                TrayEvent::Clicked => app.focus_window(Window::MAIN),
                TrayEvent::Menu(id) if id == "show" => app.focus_window(Window::MAIN),
                TrayEvent::Menu(id) if id == "quit" => {
                    self.flush_prefs();
                    app.quit();
                }
                _ => {}
            }
        }
    }

    /// Lazily connects system notifications; failure is non-fatal. Never runs in offscreen tests.
    fn ensure_notifications(&mut self, waker: Waker) {
        if self.notifications_tried {
            return;
        }
        self.notifications_tried = true;
        if self.system_integration {
            self.notifications = Notifications::new("Kormi Store", waker).ok();
        }
    }

    /// Sends a system notification (integrated runs with a working notification service only).
    fn notify(&self, key: &str, title: &str, body: &str) {
        if !self.system_integration {
            return;
        }
        if let Some(notifications) = &self.notifications {
            let notification = Notification::new(title).body(body).show_in_front(true);
            let _ = notifications.send(key, notification);
        }
    }

    fn persist_records_all(&self) {
        let store = self.store.clone();
        let records = self.records.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.save_installed_cache(&records) {
                Ok(()) => {
                    let _ = tx.send(BgMsg::Records(records));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn upsert_record(&mut self, record: InstalledAppRecord) {
        self.records.retain(|r| !same_record(r, &record));
        self.records.push(record.clone());
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.upsert_installed_app(record) {
                Ok(list) => {
                    let _ = tx.send(BgMsg::Records(list));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn remove_record(&mut self, record_id: &str) {
        self.records.retain(|r| r.id != record_id);
        let store = self.store.clone();
        let id = record_id.to_string();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.remove_installed_app(&id) {
                Ok(list) => {
                    let _ = tx.send(BgMsg::Records(list));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    // -----------------------------------------------------------------------
    // background message pump
    // -----------------------------------------------------------------------

    fn pump(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(msg) => self.handle_msg(msg),
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    fn handle_msg(&mut self, msg: BgMsg) {
        match msg {
            BgMsg::Avatar { url, result } => self.images.on_avatar(url, result),
            BgMsg::MarkdownLoaded { path, result } => self.on_markdown_loaded(path, result),
            BgMsg::MarkdownRendered { path, size, result } => self.on_markdown_rendered(path, size, result),
            BgMsg::Explore { req, page, result } => self.on_explore(page, req, result),
            BgMsg::Chart { req, kind, platform, result } => self.on_chart(kind, platform, req, result),
            BgMsg::Search { req, page, result } => self.on_search(page, req, result),
            BgMsg::Repo { key, req, result } => self.on_repo(key, req, result),
            BgMsg::Releases { key, req, result } => self.on_releases(key, req, result),
            BgMsg::Readme { key, req, result } => self.on_readme(key, req, result),
            BgMsg::Installed { reason, result } => self.on_installed(reason, result),
            BgMsg::DownloadProgress { task, progress } => self.on_download_progress(task, progress),
            BgMsg::DownloadDone { task, result } => self.on_download_done(task, result),
            BgMsg::InstallLaunched { task, result } => self.on_install_launched(task, result),
            BgMsg::UpdateChecked { key, result } => self.on_update_checked(key, result),
            BgMsg::ProxyTested { req, result } => self.on_proxy_tested(req, result),
            BgMsg::CacheSize { bytes } => self.tweaks.cache_bytes = Some(bytes),
            BgMsg::DownloadsSize { bytes } => self.tweaks.downloads_bytes = Some(bytes),
            BgMsg::CacheCleared { result } => {
                self.tweaks.cache_busy = false;
                self.tweaks.cache_bytes = Some(0);
                match result {
                    Ok(freed) => self.toast(tf("cache_cleared", &[&crate::util::format_bytes(freed)]), ToastTone::Success),
                    Err(e) => self.toast(error_brief(&e), ToastTone::Danger),
                }
                self.request_cache_size();
            }
            BgMsg::Favourites(list) => self.favourites = list,
            BgMsg::Recent(list) => self.recent = list,
            BgMsg::SearchHistory(list) => self.history = list,
            BgMsg::Records(list) => self.records = list,
            BgMsg::StoreFailed(e) => self.toast(error_brief(&e), ToastTone::Danger),
            BgMsg::WebOAuthStarted { req, result } => self.on_web_oauth_started(req, result),
            BgMsg::WebOAuthHandoff { req, result } => self.on_web_handoff(req, result),
            BgMsg::DeviceStarted { req, result } => self.on_device_started(req, result),
            BgMsg::DevicePolled { req, outcome } => self.on_device_polled(req, outcome),
            BgMsg::PatChecked { req, token, validation } => self.on_pat_checked(req, token, validation),
            BgMsg::SessionStored { result } => {
                if let Err(e) = result {
                    self.toast(
                        tf("account_token_store_failed", &[&error_brief(&e)]),
                        ToastTone::Danger,
                    );
                }
            }
            BgMsg::ProfileFetched { req, bundle } => self.on_profile_fetched(req, bundle),
            BgMsg::ProfileRepos { req, page, result } => self.on_profile_repos(req, page, result),
            BgMsg::ReviewsPage { key, req, page, result } => self.on_reviews_page(key, req, page, result),
            BgMsg::MyReview { key, req, result } => self.on_my_review(key, req, result),
            BgMsg::ReviewSubmitted { key, req, result } => self.on_review_submitted(key, req, result),
            BgMsg::ReviewDeleted { key, req, result } => self.on_review_deleted(key, req, result),
            BgMsg::ReviewVoted { key, review_id, result } => self.on_review_voted(key, review_id, result),
            BgMsg::ReviewReported { key, req, result } => self.on_review_reported(key, req, result),
            BgMsg::SystemProxyInfo { proxy_url } => self.tweaks.system_proxy_info = Some(proxy_url),
            BgMsg::Starred(list) => {
                self.starred = list;
                self.needs_repaint = true;
            }
            BgMsg::StarredPersisted { result } => {
                self.starred_store_pending = self.starred_store_pending.saturating_sub(1);
                match result {
                    Ok(list) => {
                        self.starred = list;
                        self.needs_repaint = true;
                    }
                    Err(e) => self.toast(error_brief(&e), ToastTone::Danger),
                }
            }
            BgMsg::StarSync { key, generation, on, item, result } => self.on_star_sync(key, generation, on, item, result),
            BgMsg::StarChecked { key, req, generation, result } => self.on_star_checked(key, req, generation, result),
            BgMsg::StarredImportDone { req, result } => self.on_starred_import_done(req, result),
            BgMsg::ReadmeTranslated { key, req, target, provider, content_hash, notes, result } => {
                self.on_readme_translated(key, req, target, provider, content_hash, notes, result)
            }
            BgMsg::RepoPages { kind, key, req, page, result } => self.on_repo_pages(kind, key, req, page, result),
            BgMsg::DevProfile { username, req, profile, repos } => self.on_dev_profile(username, req, profile, repos),
            BgMsg::DevProfileRepos { username, req, page, result } => {
                self.on_dev_profile_repos(username, req, page, result)
            }
            BgMsg::HostTokens { result } => self.on_host_tokens(result),
            BgMsg::HostTokenSaved { host, result } => self.on_host_token_saved(host, result),
            BgMsg::HostTokenDeleted { host, result } => self.on_host_token_deleted(host, result),
            BgMsg::HiddenRepos { list } => self.on_hidden_repos(list),
        }
    }

    // -----------------------------------------------------------------------
    // Explore
    // -----------------------------------------------------------------------

    fn load_explore_page(&mut self, page: u32) {
        let req = self.alloc_req();
        let platform = self.browse_platform;
        if page <= 1 {
            self.explore.req = req;
            self.explore.loading = true;
            self.explore.loading_more = false;
            self.explore.error = None;
        } else {
            if self.explore.loading_more || !self.explore.has_more {
                return;
            }
            self.explore.more_req = req;
            self.explore.loading_more = true;
        }
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.explore("", platform, page).or_else(|err| {
                if platform == DiscoveryPlatform::Ios {
                    return Err(err);
                }
                client.get_feed(platform, page).map(|feed| kormi_core::ExplorePage {
                    repos: feed.items,
                    page: feed.page,
                    has_more: feed.has_more,
                })
            });
            let _ = tx.send(BgMsg::Explore { req, page, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn on_explore(&mut self, page: u32, req: u64, result: Result<kormi_core::ExplorePage, KormiError>) {
        if page <= 1 {
            if req != self.explore.req {
                return;
            }
            self.explore.loading = false;
            match result {
                Ok(mut p) => {
                    dedupe_repos(&mut p.repos);
                    crate::sources::retain_visible(&mut p.repos, &self.settings.hidden_repos);
                    self.explore.items = p.repos;
                    self.explore.page = p.page.max(1);
                    self.explore.has_more = p.has_more;
                    self.explore.loaded = true;
                    self.explore.error = None;
                }
                Err(e) => {
                    self.explore.error = Some(e);
                }
            }
        } else {
            if req != self.explore.more_req {
                return;
            }
            self.explore.loading_more = false;
            match result {
                Ok(mut p) => {
                    dedupe_repos(&mut p.repos);
                    crate::sources::retain_visible(&mut p.repos, &self.settings.hidden_repos);
                    for repo in p.repos {
                        if !self.explore.items.iter().any(|r| r.id == repo.id) {
                            self.explore.items.push(repo);
                        }
                    }
                    self.explore.page = p.page.max(1);
                    self.explore.has_more = p.has_more;
                }
                Err(e) => self.toast(error_brief(&e), ToastTone::Danger),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Charts
    // -----------------------------------------------------------------------

    fn ensure_chart_loaded(&mut self) {
        let kind = self.charts.active_kind();
        let platform = self.browse_platform;
        let needs = match self.charts.slots.get(&(kind, platform)) {
            None => true,
            Some(slot) => !slot.loaded && !slot.loading && slot.error.is_none(),
        };
        if needs {
            self.load_chart(kind, platform, false);
        }
    }

    fn load_chart(&mut self, kind: ChartKind, platform: DiscoveryPlatform, force: bool) {
        let req = self.alloc_req();
        {
            let slot = self.charts.slots.entry((kind, platform)).or_default();
            if slot.loading && !force {
                return;
            }
            slot.req = req;
            slot.loading = true;
            slot.error = None;
        }
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = match kind {
                ChartKind::Category(category) => client.get_category(category, platform),
                ChartKind::Topic(topic) => client.get_topic(topic, platform),
            };
            let _ = tx.send(BgMsg::Chart { req, kind, platform, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn on_chart(&mut self, kind: ChartKind, platform: DiscoveryPlatform, req: u64, result: Result<Vec<RepoSummary>, KormiError>) {
        let Some(slot) = self.charts.slots.get_mut(&(kind, platform)) else { return };
        if slot.req != req {
            return;
        }
        slot.loading = false;
        match result {
            Ok(mut items) => {
                dedupe_repos(&mut items);
                crate::sources::retain_visible(&mut items, &self.settings.hidden_repos);
                slot.items = items;
                slot.loaded = true;
                slot.error = None;
            }
            Err(e) => slot.error = Some(e),
        }
    }

    // -----------------------------------------------------------------------
    // Search
    // -----------------------------------------------------------------------

    fn start_search(&mut self, query: String) {
        let q = query.trim().to_string();
        if q.chars().count() < 2 {
            self.toast(tr("search_too_short"), ToastTone::Warning);
            return;
        }
        self.search.submitted = q.clone();
        self.search.query = q.clone();
        self.search.items.clear();
        self.search.page = 0;
        self.search.has_more = false;
        self.search.total = None;
        self.search.origin = None;
        self.search.error = None;
        self.search.searched = true;
        self.search.loading_more = false;
        self.search.scroll = 0.0;
        self.search.scroll_restore = true;
        self.add_history(q);
        self.load_search_page(1);
    }

    fn load_search_page(&mut self, page: u32) {
        let q = self.search.submitted.trim().to_string();
        if q.chars().count() < 2 {
            return;
        }
        let req = self.alloc_req();
        if page <= 1 {
            self.search.req = req;
            self.search.loading = true;
            self.search.error = None;
            self.search.loading_more = false;
        } else {
            if self.search.loading_more || !self.search.has_more {
                return;
            }
            self.search.more_req = req;
            self.search.loading_more = true;
        }
        let host = normalize_host(&self.search.source).unwrap_or_else(|| GITHUB_HOST.to_string());
        let forge = is_forge_source(&host);
        let request = SearchRequest {
            query: q,
            platform: self.search.platform,
            sort: self.search.sort,
            order: SortOrder::Descending,
            language: None,
            page,
            page_size: 20,
            source: SearchSource::GitHub,
        };
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = if forge {
                client.forgejo_search(&host, &request.query, page, 20)
            } else {
                client.search(&request)
            };
            let _ = tx.send(BgMsg::Search { req, page, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn on_search(&mut self, page: u32, req: u64, result: Result<kormi_core::SearchResult, KormiError>) {
        if page <= 1 {
            if req != self.search.req {
                return;
            }
            self.search.loading = false;
            match result {
                Ok(mut res) => {
                    dedupe_repos(&mut res.items);
                    crate::sources::retain_visible(&mut res.items, &self.settings.hidden_repos);
                    self.search.items = res.items;
                    self.search.page = res.page.max(1);
                    self.search.has_more = res.has_more;
                    self.search.total = res.total_count;
                    self.search.origin = Some(res.origin);
                    self.search.error = None;
                }
                Err(e) => {
                    self.search.error = Some(e);
                }
            }
        } else {
            if req != self.search.more_req {
                return;
            }
            self.search.loading_more = false;
            match result {
                Ok(mut res) => {
                    dedupe_repos(&mut res.items);
                    crate::sources::retain_visible(&mut res.items, &self.settings.hidden_repos);
                    for repo in res.items {
                        if !self.search.items.iter().any(|r| r.id == repo.id) {
                            self.search.items.push(repo);
                        }
                    }
                    self.search.page = res.page.max(1);
                    self.search.has_more = res.has_more;
                    if res.total_count.is_some() {
                        self.search.total = res.total_count;
                    }
                }
                Err(e) => self.toast(error_brief(&e), ToastTone::Danger),
            }
        }
    }

    fn set_search_source(&mut self, raw: String) {
        let Some(host) = normalize_host(&raw) else { return };
        if self.search.source.eq_ignore_ascii_case(&host) {
            return;
        }
        self.search.source = host;
        self.prefs.search_source = Some(self.search.source.clone());
        self.save_prefs_async();
        if self.search.searched && self.search.submitted.trim().chars().count() >= 2 {
            self.search.items.clear();
            self.search.page = 0;
            self.search.has_more = false;
            self.search.total = None;
            self.search.origin = None;
            self.search.error = None;
            self.search.loading_more = false;
            self.search.more_req = 0;
            self.search.scroll = 0.0;
            self.search.scroll_restore = true;
            self.load_search_page(1);
        }
        self.needs_repaint = true;
    }

    // -----------------------------------------------------------------------
    // Wave 5: repo pages (Issues / Pull requests)
    // -----------------------------------------------------------------------

    fn repo_pages_mut(&mut self, kind: RepoPagesKind) -> &mut RepoPagesState {
        match kind {
            RepoPagesKind::Issues => &mut self.issues,
            RepoPagesKind::Pulls => &mut self.pulls,
        }
    }

    fn open_repo_pages(&mut self, kind: RepoPagesKind, key: RepoKey) {
        self.nav.push(kind.screen(key));
        self.sync_active_screens();
        self.needs_repaint = true;
    }

    fn ensure_repo_pages_started(&mut self, kind: RepoPagesKind, key: &RepoKey) {
        if !crate::starred::is_github_key(key) {
            return;
        }
        let needs_load = {
            let state = self.repo_pages_mut(kind);
            if state.repo.as_ref() != Some(key) {
                state.reset_for(key);
                true
            } else {
                !state.loaded_once && !state.loading && state.error.is_none()
            }
        };
        if needs_load {
            self.load_repo_pages_page(kind, key.clone(), 1);
        }
    }

    fn load_repo_pages_page(&mut self, kind: RepoPagesKind, key: RepoKey, page: u32) {
        if !crate::starred::is_github_key(&key) {
            return;
        }
        let req = self.alloc_req();
        let filter = {
            let state = self.repo_pages_mut(kind);
            if page <= 1 {
                state.req = req;
                state.loading = true;
                state.loading_more = false;
                state.error = None;
                state.more_req = 0;
            } else {
                if state.loading_more || state.loading || !state.has_more || state.page >= REPO_PAGES_MAX_PAGES {
                    return;
                }
                state.more_req = req;
                state.loading_more = true;
            }
            state.filter
        };
        let owner = key.owner.clone();
        let name = key.name.clone();
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = match kind {
                RepoPagesKind::Issues => client.list_issues(&owner, &name, filter, page).map(|p| {
                    let more = p.has_more;
                    (rows_from_issues(p.issues), more)
                }),
                RepoPagesKind::Pulls => client.list_pulls_page(&owner, &name, filter, page).map(|pulls| {
                    let more = pulls.len() as u32 >= REPO_PAGES_PER_PAGE;
                    (rows_from_pulls(pulls), more)
                }),
            };
            let _ = tx.send(BgMsg::RepoPages { kind, key, req, page, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_repo_pages(
        &mut self,
        kind: RepoPagesKind,
        key: RepoKey,
        req: u64,
        page: u32,
        result: Result<(Vec<crate::repopages::RepoRow>, bool), KormiError>,
    ) {
        let mut more_error: Option<KormiError> = None;
        {
            let state = self.repo_pages_mut(kind);
            if state.repo.as_ref() != Some(&key) {
                return;
            }
            if page <= 1 {
                if req != state.req {
                    return;
                }
                state.loading = false;
                match result {
                    Ok((rows, has_more)) => {
                        state.rows = rows;
                        state.page = page.max(1);
                        state.has_more = has_more && state.page < REPO_PAGES_MAX_PAGES;
                        state.error = None;
                        state.loaded_once = true;
                    }
                    Err(e) => state.error = Some(e),
                }
            } else {
                if req != state.more_req {
                    return;
                }
                state.loading_more = false;
                match result {
                    Ok((rows, has_more)) => {
                        merge_rows(&mut state.rows, rows);
                        state.page = page;
                        state.has_more = has_more && page < REPO_PAGES_MAX_PAGES;
                        state.error = None;
                    }
                    Err(e) => more_error = Some(e),
                }
            }
        }
        if let Some(e) = more_error {
            self.toast(error_brief(&e), ToastTone::Danger);
        }
        self.needs_repaint = true;
    }

    fn repo_pages_filter(&mut self, kind: RepoPagesKind, filter: IssueState) {
        let key = {
            let state = self.repo_pages_mut(kind);
            if state.filter == filter {
                return;
            }
            state.filter = filter;
            state.reset_list();
            state.scroll = 0.0;
            state.scroll_restore = true;
            state.repo.clone()
        };
        if let Some(key) = key
            && crate::starred::is_github_key(&key)
            && RepoPagesKind::from_screen(self.nav.current()).is_some_and(|(k, _)| k == kind)
        {
            self.load_repo_pages_page(kind, key, 1);
        }
        self.needs_repaint = true;
    }

    fn repo_pages_retry(&mut self, kind: RepoPagesKind) {
        let key = {
            let state = self.repo_pages_mut(kind);
            state.error = None;
            state.repo.clone()
        };
        if let Some(key) = key {
            self.load_repo_pages_page(kind, key, 1);
        }
    }

    fn repo_pages_load_more(&mut self, kind: RepoPagesKind) {
        let (key, next) = {
            let state = self.repo_pages_mut(kind);
            if !state.has_more || state.is_busy() || !state.loaded_once {
                return;
            }
            let next = state.page.saturating_add(1).max(2);
            (state.repo.clone(), next)
        };
        if let Some(key) = key
            && next <= REPO_PAGES_MAX_PAGES
        {
            self.load_repo_pages_page(kind, key, next);
        }
    }

    // -----------------------------------------------------------------------
    // Wave 5: developer profile
    // -----------------------------------------------------------------------

    fn open_developer_profile(&mut self, raw: &str) {
        let Some(username) = normalize_username(raw) else { return };
        let screen = Screen::DeveloperProfile { username: username.clone() };
        if *self.nav.current() != screen {
            self.nav.push(screen);
            self.sync_active_screens();
        }
        self.ensure_dev_profile_started(&username);
        self.needs_repaint = true;
    }

    fn ensure_dev_profile_started(&mut self, username: &str) {
        let Some(normalized) = normalize_username(username) else { return };
        let same_user = !self.dev_profile.username.is_empty()
            && cache_key(&self.dev_profile.username) == cache_key(&normalized);
        if same_user
            && (self.dev_profile.profile.is_some()
                || self.dev_profile.error.is_some()
                || self.dev_profile.loading
                || self.dev_profile.repos_loading)
        {
            return;
        }
        if !same_user {
            if let Some(cached) = self.profile_cache.get(&normalized, now_ms(), PROFILE_CACHE_TTL_MS) {
                self.dev_profile.apply_cached(&normalized, &cached);
                return;
            }
            self.dev_profile.reset_for(&normalized);
        }
        self.load_dev_profile(&normalized);
    }

    fn load_dev_profile(&mut self, username: &str) {
        let req = self.alloc_req();
        self.dev_profile.username = username.to_string();
        self.dev_profile.login = None;
        self.dev_profile.repos.clear();
        self.dev_profile.repos_page = 0;
        self.dev_profile.repos_has_more = false;
        self.dev_profile.repos_error = None;
        self.dev_profile.error = None;
        self.dev_profile.loading = true;
        self.dev_profile.repos_loading = true;
        self.dev_profile.req = req;
        self.dev_profile.repos_req = req;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        let user_for_thread = username.to_string();
        std::thread::spawn(move || {
            let profile = client.get_user(&user_for_thread);
            let repos = match &profile {
                Ok(p) => {
                    let login = if p.login.trim().is_empty() {
                        user_for_thread.as_str()
                    } else {
                        p.login.trim()
                    };
                    Some(client.get_user_repos(login, 1, DEV_PROFILE_REPOS_PER_PAGE))
                }
                Err(_) => None,
            };
            let _ = tx.send(BgMsg::DevProfile { username: user_for_thread, req, profile, repos });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_dev_profile(
        &mut self,
        username: String,
        req: u64,
        profile: Result<kormi_core::UserProfile, KormiError>,
        repos: Option<Result<Vec<RepoSummary>, KormiError>>,
    ) {
        if req != self.dev_profile.req {
            return;
        }
        self.dev_profile.loading = false;
        self.dev_profile.repos_loading = false;
        self.dev_profile.repos_req = 0;
        match profile {
            Ok(p) => {
                let login = if p.login.trim().is_empty() { username } else { p.login.trim().to_string() };
                self.dev_profile.login = Some(login);
                self.dev_profile.profile = Some(p);
                self.dev_profile.error = None;
                let mut cacheable = false;
                match repos {
                    Some(Ok(list)) => {
                        let more = list.len() as u32 >= DEV_PROFILE_REPOS_PER_PAGE;
                        let mut list = list;
                        dedupe_repos(&mut list);
                        let mut merged = Vec::new();
                        merge_profile_repos(&mut merged, list);
                        self.dev_profile.repos = merged;
                        self.dev_profile.repos_page = 1;
                        self.dev_profile.repos_has_more = more && 1 < PROFILE_REPOS_MAX_PAGES;
                        self.dev_profile.repos_error = None;
                        cacheable = true;
                    }
                    Some(Err(e)) => {
                        self.dev_profile.repos.clear();
                        self.dev_profile.repos_page = 0;
                        self.dev_profile.repos_has_more = false;
                        self.dev_profile.repos_error = Some(e);
                    }
                    None => {
                        self.dev_profile.repos.clear();
                        self.dev_profile.repos_page = 0;
                        self.dev_profile.repos_has_more = false;
                        self.dev_profile.repos_error = None;
                    }
                }
                if cacheable
                    && let Some(profile) = self.dev_profile.profile.clone()
                {
                    self.profile_cache.insert(
                        &self.dev_profile.username,
                        CachedProfile {
                            profile,
                            repos: self.dev_profile.repos.clone(),
                            repos_page: self.dev_profile.repos_page,
                            repos_has_more: self.dev_profile.repos_has_more,
                            fetched_at_ms: now_ms(),
                        },
                    );
                }
            }
            Err(e) => {
                self.dev_profile.profile = None;
                self.dev_profile.login = None;
                self.dev_profile.repos.clear();
                self.dev_profile.repos_page = 0;
                self.dev_profile.repos_has_more = false;
                self.dev_profile.repos_error = None;
                self.dev_profile.error = Some(e);
            }
        }
        self.needs_repaint = true;
    }

    fn retry_dev_profile(&mut self) {
        let username = match self.nav.current() {
            Screen::DeveloperProfile { username } => {
                normalize_username(username).unwrap_or_else(|| self.dev_profile.username.clone())
            }
            _ => self.dev_profile.username.clone(),
        };
        if username.is_empty() {
            return;
        }
        self.load_dev_profile(&username);
    }

    fn load_more_dev_profile_repos(&mut self) {
        let (username, login, next) = {
            let state = &self.dev_profile;
            if state.profile.is_none() || state.is_busy() || !state.repos_has_more {
                return;
            }
            let next = state.repos_page.saturating_add(1);
            if next < 2 || next > PROFILE_REPOS_MAX_PAGES {
                return;
            }
            (state.username.clone(), state.display_login().to_string(), next)
        };
        let req = self.alloc_req();
        self.dev_profile.repos_req = req;
        self.dev_profile.repos_loading = true;
        self.dev_profile.repos_error = None;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        let user_for_thread = username;
        std::thread::spawn(move || {
            let result = client.get_user_repos(&login, next, DEV_PROFILE_REPOS_PER_PAGE);
            let _ = tx.send(BgMsg::DevProfileRepos { username: user_for_thread, req, page: next, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_dev_profile_repos(
        &mut self,
        username: String,
        req: u64,
        page: u32,
        result: Result<Vec<RepoSummary>, KormiError>,
    ) {
        if req != self.dev_profile.repos_req || cache_key(&username) != cache_key(&self.dev_profile.username) {
            return;
        }
        self.dev_profile.repos_loading = false;
        match result {
            Ok(list) => {
                let more = list.len() as u32 >= DEV_PROFILE_REPOS_PER_PAGE;
                let mut list = list;
                dedupe_repos(&mut list);
                let _ = merge_profile_repos(&mut self.dev_profile.repos, list);
                self.dev_profile.repos_page = page;
                self.dev_profile.repos_has_more = more && page < PROFILE_REPOS_MAX_PAGES;
                self.dev_profile.repos_error = None;
                if let Some(profile) = self.dev_profile.profile.clone() {
                    let entry = CachedProfile {
                        profile,
                        repos: self.dev_profile.repos.clone(),
                        repos_page: self.dev_profile.repos_page,
                        repos_has_more: self.dev_profile.repos_has_more,
                        fetched_at_ms: now_ms(),
                    };
                    let user = self.dev_profile.username.clone();
                    self.profile_cache.insert(&user, entry);
                }
            }
            Err(e) => self.dev_profile.repos_error = Some(e),
        }
        self.needs_repaint = true;
    }

    // -----------------------------------------------------------------------
    // Wave 5: sources, host tokens, hidden repositories
    // -----------------------------------------------------------------------

    fn refresh_host_tokens(&mut self) {
        self.tweaks.host_tokens_loading = true;
        self.tweaks.host_tokens_error = None;
        let token_store = Arc::clone(&self.token_store);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let rows: Vec<HostTokenRow> = token_store
                .host_tokens()
                .into_iter()
                .map(|(host, token)| HostTokenRow::from_stored(&host, &token))
                .collect();
            let _ = tx.send(BgMsg::HostTokens { result: Ok(rows) });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_host_tokens(&mut self, result: Result<Vec<HostTokenRow>, String>) {
        self.tweaks.host_tokens_loading = false;
        match result {
            Ok(rows) => {
                self.tweaks.host_tokens = Some(rows);
                self.tweaks.host_tokens_error = None;
            }
            Err(e) => self.tweaks.host_tokens_error = Some(e),
        }
        self.needs_repaint = true;
    }

    fn add_custom_host(&mut self) {
        match validate_forge_host(&self.tweaks.source_host_input, &self.settings.custom_forge_hosts) {
            Err(key) => self.tweaks.source_error = Some(key),
            Ok(host) => {
                self.settings.add_custom_forge_host(&host);
                self.tweaks.source_host_input.clear();
                self.tweaks.source_error = None;
                self.on_settings_changed();
                self.toast(tf("sources_host_added", &[&host]), ToastTone::Success);
                self.needs_repaint = true;
            }
        }
    }

    fn remove_custom_host_now(&mut self, host: &str) {
        let host = host.trim().to_ascii_lowercase();
        if !self
            .settings
            .custom_forge_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host))
        {
            return;
        }
        self.settings.remove_custom_forge_host(&host);
        if self.search.source.eq_ignore_ascii_case(&host) {
            self.search.source = GITHUB_HOST.to_string();
            self.prefs.search_source = Some(self.search.source.clone());
            self.save_prefs_async();
            if self.search.searched && self.search.submitted.trim().chars().count() >= 2 {
                self.search.items.clear();
                self.search.page = 0;
                self.search.has_more = false;
                self.search.total = None;
                self.search.origin = None;
                self.search.error = None;
                self.load_search_page(1);
            }
        }
        if self.tweaks.token_host.eq_ignore_ascii_case(&host) {
            self.tweaks.token_host = GITHUB_HOST.to_string();
        }
        self.on_settings_changed();
        self.toast(tf("sources_host_removed", &[&host]), ToastTone::Success);
        self.needs_repaint = true;
    }

    fn request_remove_custom_host(&mut self, host: String) {
        let host = host.trim().to_ascii_lowercase();
        if !self
            .settings
            .custom_forge_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&host))
        {
            return;
        }
        let has_token = self.client.host_token(&host).is_some()
            || self
                .tweaks
                .host_tokens
                .as_ref()
                .is_some_and(|rows| rows.iter().any(|r| r.host.eq_ignore_ascii_case(&host)));
        if has_token {
            self.dialog_request = Some(DialogKind::RemoveCustomSource { host });
        } else {
            self.remove_custom_host_now(&host);
        }
    }

    fn save_host_token(&mut self) {
        let host = self.tweaks.token_host.trim().to_ascii_lowercase();
        let options = source_options(&self.settings.custom_forge_hosts);
        if !options.iter().any(|(h, _)| h.eq_ignore_ascii_case(&host)) {
            self.tweaks.token_error = Some("host_tokens_validation_host_invalid");
            self.tweaks.token_error_line = None;
            return;
        }
        let token = match validate_token_form(&host, &self.tweaks.token_input) {
            Ok(token) => token,
            Err(key) => {
                self.tweaks.token_error = Some(key);
                self.tweaks.token_error_line = None;
                return;
            }
        };
        if self.tweaks.token_saving {
            return;
        }
        self.tweaks.token_error = None;
        self.tweaks.token_error_line = None;
        self.tweaks.token_saving = true;
        let stored = stored_host_token(&token, &self.tweaks.token_label, now_ms());
        let token_store = Arc::clone(&self.token_store);
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        let host_for_worker = host;
        std::thread::spawn(move || {
            let result = token_store.save_host_token(&host_for_worker, &stored);
            if result.is_ok() {
                client.set_host_token(&host_for_worker, stored.access_token_trimmed());
            }
            let _ = tx.send(BgMsg::HostTokenSaved { host: host_for_worker, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_host_token_saved(&mut self, host: String, result: Result<(), KormiError>) {
        self.tweaks.token_saving = false;
        match result {
            Ok(()) => {
                let label = source_label(&host);
                if self.tweaks.token_host.eq_ignore_ascii_case(&host) {
                    self.tweaks.token_input.clear();
                    self.tweaks.token_label.clear();
                }
                self.tweaks.token_error = None;
                self.tweaks.token_error_line = None;
                self.toast(tf("host_tokens_saved", &[&label]), ToastTone::Success);
                self.refresh_host_tokens();
            }
            Err(e) => {
                self.tweaks.token_error_line = Some(format!(
                    "{}: {}",
                    tf("host_tokens_save_failed", &[&source_label(&host)]),
                    error_brief(&e)
                ));
            }
        }
        self.needs_repaint = true;
    }

    fn delete_host_token(&mut self, host: &str) {
        let host = host.trim().to_ascii_lowercase();
        let token_store = Arc::clone(&self.token_store);
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = token_store.clear_host_token(&host);
            if result.is_ok() {
                client.set_host_token(&host, None);
            }
            let _ = tx.send(BgMsg::HostTokenDeleted { host, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_host_token_deleted(&mut self, host: String, result: Result<(), KormiError>) {
        let label = source_label(&host);
        match result {
            Ok(()) => self.toast(tf("host_tokens_undo_snackbar", &[&label]), ToastTone::Info),
            Err(e) => self.toast(
                format!("{}: {}", tf("host_tokens_delete_failed", &[&label]), error_brief(&e)),
                ToastTone::Danger,
            ),
        }
        self.refresh_host_tokens();
        self.needs_repaint = true;
    }

    fn hide_repo_confirm(&mut self, key: RepoKey, app_name: String) {
        let summary = self
            .details
            .get(&key)
            .and_then(|s| s.summary.clone())
            .or_else(|| self.summary_in_caches(&key))
            .unwrap_or_else(|| stub_summary_for_key(&key));
        let hidden = hidden_from_summary(&summary, now_ms());
        self.settings.add_hidden(hidden.clone());
        self.remove_hidden_from_discovery();
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.hide_repo(hidden) {
                Ok(()) => {
                    let list = store.load_settings().hidden_repos;
                    let _ = tx.send(BgMsg::HiddenRepos { list });
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                    let list = store.load_settings().hidden_repos;
                    let _ = tx.send(BgMsg::HiddenRepos { list });
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.toast(tf("hide_repository_done", &[&app_name]), ToastTone::Success);
        self.needs_repaint = true;
    }

    fn unhide_repo(&mut self, repo_id: i64) {
        let removed = self
            .settings
            .hidden_repos
            .iter()
            .find(|h| h.repo_id == repo_id)
            .cloned();
        if !self.settings.unhide(repo_id) {
            return;
        }
        if let Some(name) = removed.map(|h| h.repo_name) {
            let label = if name.trim().is_empty() { repo_id.to_string() } else { name };
            self.toast(tf("hidden_repositories_unhidden_snackbar", &[&label]), ToastTone::Info);
        }
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.unhide_repo(repo_id) {
                Ok(()) => {
                    let list = store.load_settings().hidden_repos;
                    let _ = tx.send(BgMsg::HiddenRepos { list });
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                    let list = store.load_settings().hidden_repos;
                    let _ = tx.send(BgMsg::HiddenRepos { list });
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn unhide_all_repos(&mut self) {
        if self.settings.hidden_repos.is_empty() {
            return;
        }
        let ids: Vec<i64> = self.settings.hidden_repos.iter().map(|h| h.repo_id).collect();
        self.settings.hidden_repos.clear();
        self.toast(tr("hidden_repositories_unhidden_all_snackbar"), ToastTone::Info);
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            let mut failed = false;
            for id in ids {
                if let Err(e) = store.unhide_repo(id)
                    && !failed
                {
                    failed = true;
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            let list = store.load_settings().hidden_repos;
            let _ = tx.send(BgMsg::HiddenRepos { list });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_hidden_repos(&mut self, list: Vec<HiddenRepo>) {
        self.settings.hidden_repos = list;
        self.remove_hidden_from_discovery();
        self.needs_repaint = true;
    }

    fn remove_hidden_from_discovery(&mut self) {
        let hidden = self.settings.hidden_repos.clone();
        crate::sources::retain_visible(&mut self.explore.items, &hidden);
        crate::sources::retain_visible(&mut self.search.items, &hidden);
        for slot in self.charts.slots.values_mut() {
            crate::sources::retain_visible(&mut slot.items, &hidden);
        }
    }

    fn is_key_hidden(&self, key: &RepoKey) -> bool {
        let hidden = &self.settings.hidden_repos;
        if hidden.is_empty() {
            return false;
        }
        if let Some(summary) = self.details.get(key).and_then(|s| s.summary.as_ref())
            && crate::sources::is_hidden(hidden, summary)
        {
            return true;
        }
        crate::sources::is_hidden(hidden, &stub_summary_for_key(key))
    }

    fn repo_url_for_key(&self, key: &RepoKey) -> String {
        if let Some(url) = self
            .details
            .get(key)
            .and_then(|s| s.summary.as_ref())
            .map(|s| s.html_url.trim().to_string())
            .filter(|u| !u.is_empty())
        {
            return url;
        }
        match key.source_host.as_deref().map(str::trim).filter(|h| !h.is_empty() && !h.eq_ignore_ascii_case("github.com")) {
            None => format!("https://github.com/{}/{}", key.owner, key.name),
            Some(host) => format!("https://{}/{}/{}", host.trim_end_matches('/'), key.owner, key.name),
        }
    }

    fn add_history(&mut self, query: String) {
        let dedup: Vec<SearchHistoryEntry> = {
            let mut list = self.history.clone();
            list.retain(|e| !e.query.eq_ignore_ascii_case(&query));
            list.insert(0, SearchHistoryEntry { query: query.clone(), searched_at: now_ms() });
            list.truncate(HISTORY_LIMIT);
            list
        };
        self.history = dedup;
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.add_search_history(&query, HISTORY_LIMIT, now_ms()) {
                Ok(list) => {
                    let _ = tx.send(BgMsg::SearchHistory(list));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn remove_history(&mut self, query: String) {
        self.history.retain(|e| !e.query.eq_ignore_ascii_case(query.trim()));
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.remove_search_history(&query) {
                Ok(list) => {
                    let _ = tx.send(BgMsg::SearchHistory(list));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn clear_history(&mut self) {
        self.history.clear();
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.clear_search_history() {
                Ok(()) => {
                    let _ = tx.send(BgMsg::SearchHistory(Vec::new()));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    // -----------------------------------------------------------------------
    // Details
    // -----------------------------------------------------------------------

    fn active_details_key(&self) -> Option<RepoKey> {
        match self.nav.current() {
            Screen::Details(key) => Some(key.clone()),
            _ => None,
        }
    }

    fn touch_details(&mut self, key: &RepoKey) {
        self.details_order.retain(|k| k != key);
        self.details_order.push(key.clone());
        let active = self.active_details_key();
        while self.details_order.len() > DETAILS_CACHE {
            let Some(pos) = self.details_order.iter().position(|k| Some(k) != active.as_ref()) else {
                break;
            };
            let old = self.details_order.remove(pos);
            self.details.remove(&old);
        }
    }

    fn open_details(&mut self, key: RepoKey) {
        let summary = self.summary_in_caches(&key);
        self.nav.push(Screen::Details(key.clone()));
        let exists = self.details.contains_key(&key);
        if !exists {
            self.details.insert(key.clone(), DetailsState::new(summary));
        } else if let Some(state) = self.details.get_mut(&key) {
            if state.summary.is_none() {
                state.summary = summary;
            }
            if state.summary.is_none() && state.repo_error.is_some() && !state.repo_loading {
                state.repo_req = 0; // force a fresh attempt below
            }
        }
        self.touch_details(&key);
        self.ensure_details_started(&key);
        self.sync_active_screens();
        // Reflect stars made on github.com when signed in (guarded against toggles in flight).
        self.sync_star_from_github(&key);
    }

    fn ensure_details_started(&mut self, key: &RepoKey) {
        let Some(state) = self.details.get(key) else { return };
        let should_start = !state.started
            || (state.summary.is_none() && state.repo_error.is_some() && !state.repo_loading && state.repo_req == 0);
        if !should_start {
            return;
        }
        let branch = state
            .summary
            .as_ref()
            .map(|s| s.default_branch.trim().to_string())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| "HEAD".to_string());
        self.spawn_details_requests(key, branch, false);
    }

    fn spawn_details_requests(&mut self, key: &RepoKey, branch: String, direct: bool) {
        let (repo_req, rel_req, readme_req) = (self.alloc_req(), self.alloc_req(), self.alloc_req());
        let Some(state) = self.details.get_mut(key) else { return };
        state.started = true;
        state.repo_req = repo_req;
        state.repo_loading = true;
        state.repo_error = None;
        state.rel_req = rel_req;
        state.rel_loading = true;
        state.rel_error = None;
        state.readme_req = readme_req;
        state.readme_loading = true;
        state.readme_branch = branch.clone();

        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        let (owner, name, host) = (key.owner.clone(), key.name.clone(), key.source_host.clone());
        let k = key.clone();
        {
            let (tx, waker) = (tx.clone(), waker.clone());
            let (client, owner, name, host) = (Arc::clone(&client), owner.clone(), name.clone(), host.clone());
            let k = k.clone();
            std::thread::spawn(move || {
                let result = if direct {
                    client
                        .refresh_repo(&owner, &name)
                        .or_else(|_| client.get_repo(&owner, &name, host.as_deref()))
                } else {
                    client.get_repo(&owner, &name, host.as_deref())
                };
                let _ = tx.send(BgMsg::Repo { key: k, req: repo_req, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        {
            let (tx, waker) = (tx.clone(), waker.clone());
            let (client, owner, name, host) = (Arc::clone(&client), owner.clone(), name.clone(), host.clone());
            let k = k.clone();
            std::thread::spawn(move || {
                let result = client.get_releases(&owner, &name, host.as_deref(), direct);
                let _ = tx.send(BgMsg::Releases { key: k, req: rel_req, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        {
            std::thread::spawn(move || {
                let result = client.get_readme(&owner, &name, &branch, host.as_deref());
                let _ = tx.send(BgMsg::Readme { key: k, req: readme_req, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
    }

    fn refresh_details(&mut self, key: &RepoKey, from_button: bool) {
        let Some(state) = self.details.get(key) else { return };
        let now = Instant::now();
        if from_button && state.refresh_until.is_some_and(|until| now < until) {
            return;
        }
        self.images.retry_failed_avatars();
        let branch = {
            let b = state.readme_branch.clone();
            if b.trim().is_empty() { "HEAD".to_string() } else { b }
        };
        if let Some(state) = self.details.get_mut(key) {
            state.refresh_until = Some(now + Duration::from_secs(REFRESH_COOLDOWN_SECS));
        }
        self.spawn_details_requests(key, branch, true);
    }

    fn on_repo(&mut self, key: RepoKey, req: u64, result: Result<RepoSummary, KormiError>) {
        let mut record_now: Option<RepoSummary> = None;
        let mut refetch_branch: Option<String> = None;
        if let Some(state) = self.details.get_mut(&key) {
            if state.repo_req != req {
                return;
            }
            state.repo_loading = false;
            match result {
                Ok(repo) => {
                    state.repo_error = None;
                    let repo_default_branch = repo.default_branch.trim().to_string();
                    state.summary = Some(repo.clone());
                    if !state.recorded {
                        state.recorded = true;
                        record_now = Some(repo);
                    }
                    // The README may have been requested before the default branch was known.
                    if !repo_default_branch.is_empty()
                        && state.readme_branch != repo_default_branch
                        && state.readme.as_ref().and_then(|r| r.as_ref()).is_none()
                        && state.readme_error.is_some()
                        && !state.readme_loading
                    {
                        refetch_branch = Some(repo_default_branch.clone());
                    }
                }
                Err(err) => {
                    state.repo_error = Some(err);
                }
            }
        }
        if let Some(repo) = record_now {
            self.record_recent(&repo);
        }
        if let Some(branch) = refetch_branch {
            self.load_readme(&key, branch);
        }
    }

    fn load_readme(&mut self, key: &RepoKey, branch: String) {
        let req = self.alloc_req();
        let Some(state) = self.details.get_mut(key) else { return };
        state.readme_req = req;
        state.readme_loading = true;
        state.readme_branch = branch.clone();
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        let (owner, name, host) = (key.owner.clone(), key.name.clone(), key.source_host.clone());
        let k = key.clone();
        std::thread::spawn(move || {
            let result = client.get_readme(&owner, &name, &branch, host.as_deref());
            let _ = tx.send(BgMsg::Readme { key: k, req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn on_releases(&mut self, key: RepoKey, req: u64, result: Result<Vec<Release>, KormiError>) {
        let mut latest_tag: Option<String> = None;
        if let Some(state) = self.details.get_mut(&key) {
            if state.rel_req != req {
                return;
            }
            state.rel_loading = false;
            match result {
                Ok(list) => {
                    latest_tag = latest_release_tag(&list).map(str::to_string);
                    state.releases = Some(list);
                    state.rel_error = None;
                }
                Err(e) => state.rel_error = Some(e),
            }
        }
        // Keep the tracked installed record's update info fresh.
        if let Some(tag) = latest_tag
            && let Some(pos) = self.records.iter().position(|r| same_repo_key(r, &key))
        {
            let rec = &mut self.records[pos];
            let newer = version_is_newer(&tag, &rec.installed_version);
            if rec.latest_release_tag.as_deref() != Some(tag.as_str()) || rec.update_available != newer {
                rec.latest_release_tag = Some(tag.clone());
                rec.latest_version = Some(strip_tag(&tag));
                rec.update_available = newer;
                rec.last_checked_at = now_ms();
                self.persist_records_all();
            }
        }
    }

    fn on_readme(&mut self, key: RepoKey, req: u64, result: Result<Option<ReadmeDocument>, KormiError>) {
        let mut build: Option<String> = None;
        if let Some(state) = self.details.get_mut(&key) {
            if state.readme_req != req {
                return;
            }
            state.readme_loading = false;
            match result {
                Ok(Some(doc)) => {
                    state.readme_error = None;
                    let same = matches!(&state.readme, Some(Some(old)) if old.content == doc.content)
                        && state.markdown.is_some();
                    if !same {
                        build = Some(doc.content.clone());
                        // New content invalidates any translation made from the previous README.
                        state.readme_translation.reset();
                    }
                    state.readme = Some(Some(doc));
                }
                Ok(None) => {
                    state.readme_error = None;
                    state.readme = Some(None);
                    state.markdown = None;
                    state.readme_translation.reset();
                }
                Err(e) => {
                    if state.readme.as_ref().and_then(|r| r.as_ref()).is_none() {
                        state.readme = Some(None);
                    }
                    state.readme_error = Some(e);
                }
            }
        }
        if let Some(content) = build {
            let branch = self.details.get(&key).map(|s| s.readme_branch.clone()).unwrap_or_else(|| "HEAD".into());
            let resolver = self.resolver_for(&key, &branch);
            let view = MarkdownView::with_resolver(&content, resolver);
            if let Some(state) = self.details.get_mut(&key) {
                state.markdown = Some(view);
                state.md_area_height = 24.0;
                state.offscreen = false;
            }
        }
    }

    fn resolver_for(&self, key: &RepoKey, branch: &str) -> ImageResolver {
        let cache_dir = self.images_cache_dir();
        let owner = encode_segment(&key.owner);
        let name = encode_segment(&key.name);
        let branch = encode_segment(if branch.trim().is_empty() { "HEAD" } else { branch.trim() });
        let host = key.source_host.as_deref().unwrap_or("github.com").trim().to_ascii_lowercase();
        if host.is_empty() || host == "github.com" || host == "www.github.com" {
            let raw = format!("https://raw.githubusercontent.com/{owner}/{name}/{branch}");
            let web = format!("https://github.com/{owner}/{name}/blob/{branch}");
            ImageResolver::for_repo(cache_dir, Some(raw), Some(web))
        } else {
            let raw = format!("https://{host}/{owner}/{name}/raw/branch/{branch}");
            let web = format!("https://{host}/{owner}/{name}/src/branch/{branch}");
            ImageResolver::for_repo(cache_dir, Some(raw), Some(web))
        }
    }

    fn record_recent(&mut self, repo: &RepoSummary) {
        let item = RecentlyViewed::from_summary(repo, now_ms());
        self.recent.retain(|r| r.repo_id != item.repo_id);
        self.recent.insert(0, item.clone());
        self.recent.truncate(RECENT_LIMIT);
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.record_recently_viewed(item, RECENT_LIMIT) {
                Ok(list) => {
                    let _ = tx.send(BgMsg::Recent(list));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn on_markdown_loaded(&mut self, path: PathBuf, result: Result<Arc<winc_preview::image::Picture>, String>) {
        let active = self.active_details_key();
        for (key, state) in self.details.iter_mut() {
            let is_active = active.as_ref() == Some(key);
            let mut touched = false;
            for md in state.markdown.iter_mut().chain(state.notes_markdown.iter_mut()) {
                if md.knows_image_path(&path) {
                    md.on_image_loaded(&path, result.clone());
                    touched = true;
                }
            }
            if touched && is_active {
                state.offscreen = false;
            }
        }
    }

    fn on_markdown_rendered(
        &mut self,
        path: PathBuf,
        size: (u32, u32),
        result: Result<Arc<winc_preview::image::Pixels>, String>,
    ) {
        for state in self.details.values_mut() {
            for md in state.markdown.iter_mut().chain(state.notes_markdown.iter_mut()) {
                if md.knows_image_path(&path) {
                    md.on_image_rendered(&path, size, result.clone());
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Favourites / recent / history writes
    // -----------------------------------------------------------------------

    fn is_favourite(&self, repo_id: i64, key: &RepoKey) -> bool {
        self.favourites.iter().any(|f| {
            f.repo_id == repo_id && repo_id != 0
                || (f.repo_owner.eq_ignore_ascii_case(&key.owner) && f.repo_name.eq_ignore_ascii_case(&key.name))
        })
    }

    fn toggle_favourite(&mut self, repo: RepoSummary) {
        let key = RepoKey::from_summary(&repo);
        let on = !self.is_favourite(repo.id, &key);
        let fav = FavoriteRepo::from_summary(&repo, now_ms());
        if on {
            self.favourites.retain(|f| f.repo_id != fav.repo_id);
            self.favourites.insert(0, fav.clone());
            self.toast(tr("added_to_favourites"), ToastTone::Success);
        } else {
            self.favourites.retain(|f| {
                !(f.repo_id == repo.id && repo.id != 0
                    || f.repo_owner.eq_ignore_ascii_case(&repo.owner.login) && f.repo_name.eq_ignore_ascii_case(&repo.name))
            });
            self.toast(tr("removed_from_favourites"), ToastTone::Info);
        }
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            match store.set_favourite(fav, on) {
                Ok(list) => {
                    let _ = tx.send(BgMsg::Favourites(list));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn remove_favourite(&mut self, repo_id: i64) {
        self.favourites.retain(|f| f.repo_id != repo_id);
        self.toast(tr("removed_from_favourites"), ToastTone::Info);
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            let mut items = store.load_favourites();
            items.retain(|f| f.repo_id != repo_id);
            match store.save_favourites(&items) {
                Ok(()) => {
                    let _ = tx.send(BgMsg::Favourites(items));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn remove_recent(&mut self, repo_id: i64) {
        self.recent.retain(|r| r.repo_id != repo_id);
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            let items: Vec<RecentlyViewed> = store
                .load_recently_viewed()
                .into_iter()
                .filter(|r| r.repo_id != repo_id)
                .collect();
            let result = store.clear_recently_viewed().and_then(|()| {
                // `record_recently_viewed` inserts at the front, so replay oldest → newest.
                for item in items.iter().rev() {
                    store.record_recently_viewed(item.clone(), RECENT_LIMIT)?;
                }
                Ok(())
            });
            match result {
                Ok(()) => {
                    let _ = tx.send(BgMsg::Recent(items));
                }
                Err(e) => {
                    let _ = tx.send(BgMsg::StoreFailed(e));
                }
            }
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    // -----------------------------------------------------------------------
    // Registry / installed apps
    // -----------------------------------------------------------------------

    fn reconcile_records(&mut self, remove_missing_registry: bool) {
        let installed = self.installed.clone();
        let mut records = std::mem::take(&mut self.records);
        let mut changed = false;
        records.retain_mut(|rec| {
            match installed_app_for_record(rec, &installed) {
                Some(app) => {
                    if rec.registry_key.as_deref() != Some(app.registry_key.as_str()) {
                        rec.registry_key = Some(app.registry_key.clone());
                        changed = true;
                    }
                    if rec.install_location != app.install_location {
                        rec.install_location = app.install_location.clone();
                        changed = true;
                    }
                    if rec.display_icon != app.display_icon {
                        rec.display_icon = app.display_icon.clone();
                        changed = true;
                    }
                    if rec.uninstall_string != app.uninstall_string {
                        rec.uninstall_string = app.uninstall_string.clone();
                        changed = true;
                    }
                    if rec.quiet_uninstall_string != app.quiet_uninstall_string {
                        rec.quiet_uninstall_string = app.quiet_uninstall_string.clone();
                        changed = true;
                    }
                    if let Some(version) = app.version.clone().filter(|v| !v.trim().is_empty())
                        && rec.installed_version != version
                    {
                        rec.installed_version = version;
                        changed = true;
                    }
                    let newer = rec
                        .latest_release_tag
                        .as_deref()
                        .is_some_and(|t| version_is_newer(t, &rec.installed_version));
                    if rec.update_available != newer {
                        rec.update_available = newer;
                        changed = true;
                    }
                    true
                }
                None => {
                    if rec.registry_key.is_some() && remove_missing_registry {
                        changed = true;
                        false
                    } else {
                        true
                    }
                }
            }
        });
        self.records = records;
        if changed {
            self.persist_records_all();
        }
    }

    fn on_installed(&mut self, reason: ScanReason, result: Result<Vec<InstalledApp>, KormiError>) {
        if matches!(reason, ScanReason::Startup | ScanReason::Manual) {
            self.library.scanning = false;
        }
        if reason == ScanReason::Startup {
            self.library.startup_done = true;
        }
        match result {
            Ok(list) => {
                self.installed = list;
                self.reconcile_records(reason != ScanReason::AfterInstall);
                if reason == ScanReason::Manual {
                    self.toast(tr("toast_library_refreshed"), ToastTone::Success);
                }
            }
            Err(e) => {
                if reason == ScanReason::Startup {
                    self.library.startup_done = true;
                }
                if reason == ScanReason::Manual {
                    self.toast(error_brief(&e), ToastTone::Danger);
                }
            }
        }
    }

    fn summary_in_caches(&self, key: &RepoKey) -> Option<RepoSummary> {
        let same = |repo: &RepoSummary| {
            repo.owner.login.eq_ignore_ascii_case(&key.owner)
                && repo.name.eq_ignore_ascii_case(&key.name)
                && normalize_host_opt(repo.source_host.as_deref()) == normalize_host_opt(key.source_host.as_deref())
        };
        if let Some(repo) = self.explore.items.iter().find(|r| same(r)) {
            return Some(repo.clone());
        }
        if let Some(repo) = self.search.items.iter().find(|r| same(r)) {
            return Some(repo.clone());
        }
        for slot in self.charts.slots.values() {
            if let Some(repo) = slot.items.iter().find(|r| same(r)) {
                return Some(repo.clone());
            }
        }
        if let Some(state) = self.details.get(key)
            && let Some(repo) = &state.summary
        {
            return Some(repo.clone());
        }
        None
    }

    /// Best installed-app match for a repository (registry scan, falling back to tracked records).
    fn find_installed_for(&self, key: &RepoKey) -> Option<InstalledApp> {
        let summary = self
            .details
            .get(key)
            .and_then(|s| s.summary.clone())
            .or_else(|| self.summary_in_caches(key));
        if let Some(summary) = &summary
            && let Some(app) = match_installed(summary, &self.installed)
        {
            return Some(app.clone());
        }
        let rec = record_for(&self.records, key)?;
        installed_app_for_record(rec, &self.installed)
    }

    fn installed_version_for(&self, key: &RepoKey) -> Option<String> {
        if let Some(app) = self.find_installed_for(key) {
            if let Some(v) = app.version.filter(|v| !v.trim().is_empty()) {
                return Some(v);
            }
            if let Some(rec) = record_for(&self.records, key)
                && !rec.installed_version.trim().is_empty()
            {
                return Some(rec.installed_version.clone());
            }
            return None;
        }
        None
    }

    fn avatar_for_record(&self, rec: &InstalledAppRecord) -> Option<String> {
        let key = RepoKey::new(rec.repo_owner.clone(), rec.repo_name.clone(), rec.source_host.clone());
        if let Some(s) = self.details.get(&key).and_then(|d| d.summary.as_ref())
            && !s.owner.avatar_url.trim().is_empty()
        {
            return Some(s.owner.avatar_url.clone());
        }
        if let Some(f) = self.favourites.iter().find(|f| {
            f.repo_owner.eq_ignore_ascii_case(&rec.repo_owner) && f.repo_name.eq_ignore_ascii_case(&rec.repo_name)
        }) && !f.repo_owner_avatar_url.trim().is_empty()
        {
            return Some(f.repo_owner_avatar_url.clone());
        }
        if let Some(r) = self.recent.iter().find(|r| {
            r.owner.eq_ignore_ascii_case(&rec.repo_owner) && r.name.eq_ignore_ascii_case(&rec.repo_name)
        }) && !r.avatar_url.trim().is_empty()
        {
            return Some(r.avatar_url.clone());
        }
        None
    }

    // -----------------------------------------------------------------------
    // Downloads & installs
    // -----------------------------------------------------------------------

    fn start_download(&mut self, key: RepoKey, summary: Option<RepoSummary>, tag: String, asset: ReleaseAsset) {
        if self.tasks.contains_key(&key) || !is_installer_asset(&asset) {
            // Never download/launch non-installer assets (payload/runtime EXEs, archives, ...).
            return;
        }
        let app_name = summary
            .as_ref()
            .map(|s| s.name.clone())
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| key.name.clone());
        let version = {
            let v = strip_tag(&tag);
            if v.trim().is_empty() { tag.clone() } else { v }
        };
        let dest = self
            .downloads_dir()
            .join(safe_file_name(&key.owner))
            .join(safe_file_name(&key.name))
            .join(safe_file_name(&asset.name));
        let id = self.next_task_id;
        self.next_task_id += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let task = DownloadTask {
            id,
            repo_id: summary.as_ref().map(|s| s.id).unwrap_or(0),
            repo_summary: summary,
            app_name: app_name.clone(),
            tag: tag.clone(),
            version,
            asset_id: asset.id,
            asset_name: asset.name.clone(),
            asset_url: asset.browser_download_url.clone(),
            asset_digest: asset.digest.clone(),
            asset_size: asset.size,
            dest: dest.clone(),
            stage: TaskStage::Downloading,
            downloaded: 0,
            total: if asset.size > 0 { Some(asset.size) } else { None },
            digest_verified: false,
            cancel: Arc::clone(&cancel),
        };
        self.tasks.insert(key, task);
        let expected_digest = if self.settings.install.verify_sha256 { asset.digest.clone() } else { None };
        let mirror = self.settings.mirror.clone();
        let url = asset.browser_download_url.clone();
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let mut last_sent: u64 = 0;
            let mut sent_any = false;
            let result = client.download_asset_with_mirror_cancellable(
                &url,
                &dest,
                expected_digest.as_deref(),
                &mirror,
                Some(Arc::clone(&cancel)),
                |p: DownloadProgress| {
                    let done = p.total.is_some_and(|t| p.downloaded >= t);
                    if !sent_any || done || p.downloaded.saturating_sub(last_sent) >= 256 * 1024 {
                        sent_any = true;
                        last_sent = p.downloaded;
                        let _ = tx.send(BgMsg::DownloadProgress { task: id, progress: p });
                        if let Some(w) = &waker {
                            w.wake();
                        }
                    }
                },
            );
            let _ = tx.send(BgMsg::DownloadDone { task: id, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn task_key_for_id(&self, task_id: u64) -> Option<RepoKey> {
        self.tasks.iter().find(|(_, t)| t.id == task_id).map(|(k, _)| k.clone())
    }

    fn on_download_progress(&mut self, task_id: u64, progress: DownloadProgress) {
        if let Some(task) = self.tasks.values_mut().find(|t| t.id == task_id) {
            task.downloaded = progress.downloaded;
            if progress.total.is_some() {
                task.total = progress.total;
            }
        }
    }

    fn on_download_done(&mut self, task_id: u64, result: Result<kormi_core::DownloadOutcome, KormiError>) {
        let Some(key) = self.task_key_for_id(task_id) else {
            // The task was cancelled/removed. Drop a finished-but-unwanted download off the UI
            // thread, unless a newer task now owns the same destination (a retry after cancel
            // reuses the path; deleting it would destroy the new task's installer).
            if let Ok(outcome) = result
                && !self.tasks.values().any(|t| t.dest == outcome.path)
            {
                let downloads = self.downloads_dir();
                std::thread::spawn(move || {
                    if outcome.path.starts_with(&downloads) {
                        let _ = std::fs::remove_file(&outcome.path);
                    }
                });
            }
            return;
        };
        match result {
            Err(e) => {
                self.tasks.remove(&key);
                self.toast(tf("toast_download_failed", &[&error_brief(&e)]), ToastTone::Danger);
            }
            Ok(outcome) => {
                if let Some(task) = self.tasks.get_mut(&key) {
                    task.stage = TaskStage::Installing;
                    task.downloaded = outcome.bytes;
                    task.total = Some(outcome.bytes.max(1));
                    task.digest_verified = outcome.digest_verified;
                }
                let path = outcome.path.clone();
                let (tx, waker) = self.wake_handle();
                std::thread::spawn(move || {
                    let result = install_asset(&path);
                    let _ = tx.send(BgMsg::InstallLaunched { task: task_id, result });
                    if let Some(w) = waker {
                        w.wake();
                    }
                });
            }
        }
    }

    fn on_install_launched(&mut self, task_id: u64, result: Result<(), KormiError>) {
        let Some(key) = self.task_key_for_id(task_id) else { return };
        let Some(task) = self.tasks.remove(&key) else { return };
        match result {
            Err(e) => {
                self.toast(tf("toast_installer_failed", &[&error_brief(&e)]), ToastTone::Danger);
            }
            Ok(()) => {
                let now = now_ms();
                if let Some(pos) = self.records.iter().position(|r| same_repo_key(r, &key)) {
                    // Update of an already tracked app: the installer runs asynchronously (UAC,
                    // extraction, reboot prompt), so do NOT claim the new version or clear the
                    // update here. Keep the registry-verified installed version and pending update
                    // state until an AfterInstall/next scan sees the new version in the registry.
                    let mut rec = self.records[pos].clone();
                    rec.latest_version = Some(task.version.clone());
                    rec.latest_release_tag = Some(task.tag.clone());
                    rec.latest_asset_id = Some(task.asset_id);
                    rec.latest_asset_name = Some(task.asset_name.clone());
                    rec.latest_asset_url = Some(task.asset_url.clone());
                    rec.latest_asset_size = Some(task.asset_size);
                    rec.latest_asset_digest = task.asset_digest.clone();
                    let skipped = rec.skipped_release_tag.as_deref() == Some(task.tag.as_str());
                    rec.update_available = version_is_newer(&task.tag, &rec.installed_version) && !skipped;
                    rec.include_prereleases = self.settings.install.include_prereleases;
                    rec.update_check_enabled = true;
                    self.upsert_record(rec);
                } else {
                    // Fresh install: create the tracked record immediately (as before); the scan
                    // fills in registry metadata once the installer finishes.
                    let summary = task.repo_summary.clone().unwrap_or_else(|| RepoSummary {
                        id: task.repo_id,
                        name: key.name.clone(),
                        full_name: key.slug(),
                        owner: RepoOwner { login: key.owner.clone(), ..Default::default() },
                        html_url: format!("https://{}/{}/{}", key.host_label().to_lowercase(), key.owner, key.name),
                        source_host: key.source_host.clone(),
                        ..Default::default()
                    });
                    let mut rec = InstalledAppRecord::new_for_repo(&summary, task.app_name.clone(), task.version.clone(), now);
                    rec.installed_version = task.version.clone();
                    rec.registry_key = None;
                    rec.latest_version = Some(task.version.clone());
                    rec.latest_release_tag = Some(task.tag.clone());
                    rec.latest_asset_id = Some(task.asset_id);
                    rec.latest_asset_name = Some(task.asset_name.clone());
                    rec.latest_asset_url = Some(task.asset_url.clone());
                    rec.latest_asset_size = Some(task.asset_size);
                    rec.latest_asset_digest = task.asset_digest.clone();
                    rec.update_available = false;
                    rec.include_prereleases = self.settings.install.include_prereleases;
                    rec.update_check_enabled = true;
                    self.upsert_record(rec);
                }
                self.toast(tr("toast_installer_started"), ToastTone::Success);
                let body = tf("notify_installer_body", &[&task.app_name]);
                self.notify(&format!("installer-{}", task.id), tr("notify_installer_title"), &body);
                if task.digest_verified {
                    self.toast(tr("toast_digest_verified"), ToastTone::Info);
                }
                // First check soon after launch, plus one later (installers often wait on UAC or
                // extraction longer than a few seconds).
                self.spawn_delayed_scan(ScanReason::AfterInstall, 6000);
                self.spawn_delayed_scan(ScanReason::AfterInstall, 25000);
            }
        }
    }

    fn cancel_task(&mut self, key: &RepoKey) {
        if let Some(task) = self.tasks.remove(key) {
            task.cancel.store(true, Ordering::Relaxed);
            self.toast(tr("toast_download_cancelled"), ToastTone::Info);
        }
    }

    fn cancel_task_by_id(&mut self, task_id: u64) {
        let Some(key) = self.task_key_for_id(task_id) else { return };
        self.cancel_task(&key);
    }

    // -----------------------------------------------------------------------
    // Library actions
    // -----------------------------------------------------------------------

    fn check_updates(&mut self) {
        if self.library.checking {
            return;
        }
        let targets: Vec<InstalledAppRecord> = self.records.iter().filter(|r| r.update_check_enabled).cloned().collect();
        if targets.is_empty() {
            self.library.last_checked = Some(now_ms());
            self.toast(tr("toast_updates_none"), ToastTone::Info);
            return;
        }
        self.library.checking = true;
        self.library.checks_total = targets.len() as u32;
        self.library.checks_pending = targets.len() as u32;
        self.library.checks_found = 0;
        for rec in targets {
            let key = RepoKey::new(rec.repo_owner.clone(), rec.repo_name.clone(), rec.source_host.clone());
            let client = Arc::clone(&self.client);
            let (tx, waker) = self.wake_handle();
            let prefer_exe = self.settings.install.prefer_exe;
            std::thread::spawn(move || {
                let result = client
                    .get_releases(&key.owner, &key.name, key.source_host.as_deref(), false)
                    .map(|releases| best_update_from_releases(&releases, WindowsArch::current(), prefer_exe));
                let _ = tx.send(BgMsg::UpdateChecked { key, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
    }

    fn on_update_checked(&mut self, key: RepoKey, result: Result<Option<UpdatePick>, KormiError>) {
        self.library.checks_pending = self.library.checks_pending.saturating_sub(1);
        let now = now_ms();
        let mut found = false;
        if let Some(pos) = self.records.iter().position(|r| same_repo_key(r, &key)) {
            let rec = &mut self.records[pos];
            rec.last_checked_at = now;
            match result {
                Ok(Some(pick)) => {
                    rec.latest_version = Some(strip_tag(&pick.tag));
                    rec.latest_release_tag = Some(pick.tag.clone());
                    rec.latest_release_id = Some(pick.release_id);
                    rec.latest_release_published_at = pick.published_at.clone();
                    rec.latest_asset_id = Some(pick.asset_id);
                    rec.latest_asset_name = Some(pick.asset_name.clone());
                    rec.latest_asset_url = Some(pick.asset_url.clone());
                    rec.latest_asset_size = Some(pick.asset_size);
                    rec.latest_asset_digest = pick.asset_digest.clone();
                    let skipped = rec.skipped_release_tag.as_deref() == Some(pick.tag.as_str());
                    rec.update_available = version_is_newer(&pick.tag, &rec.installed_version) && !skipped;
                    if rec.update_available {
                        found = true;
                    }
                }
                Ok(None) => rec.update_available = false,
                Err(_) => {}
            }
        }
        if found {
            self.library.checks_found += 1;
        }
        self.library.last_checked = Some(now);
        if self.library.checks_pending == 0 {
            self.library.checking = false;
            let found = self.library.checks_found;
            self.persist_records_all();
            if found > 0 {
                let body = tf("notify_updates_body", &[&found.to_string()]);
                self.notify("updates-found", tr("notify_updates_title"), &body);
                self.toast(tf("toast_updates_found", &[&found.to_string()]), ToastTone::Success);
            } else {
                self.toast(tr("toast_updates_none"), ToastTone::Success);
            }
        }
    }

    fn record_by_id(&self, record_id: &str) -> Option<&InstalledAppRecord> {
        self.records.iter().find(|r| r.id == record_id)
    }

    fn app_for_record(&self, rec: &InstalledAppRecord) -> Option<InstalledApp> {
        installed_app_for_record(rec, &self.installed)
    }

    fn start_record_update(&mut self, record_id: &str) {
        let Some(rec) = self.record_by_id(record_id).cloned() else { return };
        let Some(url) = rec.latest_asset_url.clone().filter(|u| !u.trim().is_empty()) else { return };
        let tag = rec
            .latest_release_tag
            .clone()
            .or_else(|| rec.latest_version.clone())
            .unwrap_or_default();
        let key = RepoKey::new(rec.repo_owner.clone(), rec.repo_name.clone(), rec.source_host.clone());
        let mut summary = self.summary_in_caches(&key).unwrap_or_else(|| summary_from_record(&rec));
        summary.id = rec.repo_id;
        summary.name = rec.repo_name.clone();
        summary.owner.login = rec.repo_owner.clone();
        summary.source_host = rec.source_host.clone();
        let asset = ReleaseAsset {
            id: rec.latest_asset_id.unwrap_or(0),
            name: rec.latest_asset_name.clone().unwrap_or_else(|| "installer.exe".to_string()),
            content_type: None,
            size: rec.latest_asset_size.unwrap_or(0),
            browser_download_url: url,
            uploader: None,
            download_count: 0,
            digest: rec.latest_asset_digest.clone(),
            created_at: None,
            updated_at: None,
        };
        if !is_installer_asset(&asset) {
            // Stale cached update target that is not an installable asset (e.g. a runtime payload):
            // refresh the update check instead of downloading/launching it.
            if self.system_integration {
                self.check_updates();
            }
            return;
        }
        let app_name = rec.app_name.clone();
        let mut summary = summary;
        if summary.name.trim().is_empty() {
            summary.name = app_name;
        }
        self.start_download(key, Some(summary), tag, asset);
    }

    // -----------------------------------------------------------------------
    // Dialog actions
    // -----------------------------------------------------------------------

    fn confirm_dialog(&mut self, kind: DialogKind) {
        match kind {
            DialogKind::UninstallRepo { key, app_name: _ } => {
                if let Some(app) = self.find_installed_for(&key) {
                    match uninstall_app(&app) {
                        Ok(()) => {
                            self.toast(tr("toast_uninstall_started"), ToastTone::Success);
                            self.spawn_delayed_scan(ScanReason::AfterUninstall, 3500);
                        }
                        Err(_) => self.toast(tr("toast_uninstall_failed"), ToastTone::Danger),
                    }
                } else if let Some(rec) = record_for(&self.records, &key).map(|r| r.id.clone()) {
                    self.remove_record(&rec);
                    self.toast(tr("toast_uninstall_started"), ToastTone::Success);
                } else {
                    self.toast(tr("toast_uninstall_failed"), ToastTone::Danger);
                }
            }
            DialogKind::UninstallRecord { record_id, .. } => {
                let app = self.record_by_id(&record_id).and_then(|rec| self.app_for_record(rec));
                if let Some(app) = app {
                    match uninstall_app(&app) {
                        Ok(()) => {
                            self.toast(tr("toast_uninstall_started"), ToastTone::Success);
                            self.spawn_delayed_scan(ScanReason::AfterUninstall, 3500);
                        }
                        Err(_) => self.toast(tr("toast_uninstall_failed"), ToastTone::Danger),
                    }
                } else {
                    self.remove_record(&record_id);
                    self.toast(tr("toast_uninstall_started"), ToastTone::Success);
                }
            }
            DialogKind::ClearCache => {
                self.tweaks.cache_busy = true;
                self.images.clear_memory();
                for state in self.details.values_mut() {
                    for md in state.markdown.iter_mut().chain(state.notes_markdown.iter_mut()) {
                        md.release_image_data();
                    }
                }
                let store = self.store.clone();
                let (tx, waker) = self.wake_handle();
                std::thread::spawn(move || {
                    let result = store.clear_cache();
                    let _ = tx.send(BgMsg::CacheCleared { result });
                    if let Some(w) = waker {
                        w.wake();
                    }
                });
            }
            DialogKind::ClearRecent => {
                self.recent.clear();
                self.toast(tr("recent_cleared"), ToastTone::Info);
                let store = self.store.clone();
                let (tx, waker) = self.wake_handle();
                spawn_store_write(move || {
                    match store.clear_recently_viewed() {
                        Ok(()) => {
                            let _ = tx.send(BgMsg::Recent(Vec::new()));
                        }
                        Err(e) => {
                            let _ = tx.send(BgMsg::StoreFailed(e));
                        }
                    }
                    if let Some(w) = waker {
                        w.wake();
                    }
                });
            }
            DialogKind::SignOut => self.sign_out(),
            DialogKind::HideRepo { key, app_name } => self.hide_repo_confirm(key, app_name),
            DialogKind::DeleteHostToken { host } => self.delete_host_token(&host),
            DialogKind::RemoveCustomSource { host } => {
                self.remove_custom_host_now(&host);
                self.delete_host_token(&host);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Deep links
    // -----------------------------------------------------------------------

    fn handle_deep_link_uri(&mut self, uri: &str) {
        use crate::deeplink::DeepLinkRoute;
        match crate::deeplink::route_deep_link_uri(uri) {
            DeepLinkRoute::AuthCallback => self.handle_auth_uri(uri),
            DeepLinkRoute::Screen(screen) => {
                if *self.nav.current() != screen || self.nav.can_back() || self.nav.can_forward() {
                    self.nav.select_top(screen.clone());
                    self.sync_active_screens();
                }
                if screen == Screen::Account {
                    self.account.show_options = false;
                }
                self.needs_repaint = true;
            }
            DeepLinkRoute::TweaksSection(section) => {
                self.nav.select_top(Screen::Tweaks);
                self.tweaks.section = section;
                self.sync_active_screens();
                self.needs_repaint = true;
            }
            DeepLinkRoute::Details(key) => {
                self.open_details(key);
                self.needs_repaint = true;
            }
            DeepLinkRoute::OpenUrl(url) => self.open_external(url),
            DeepLinkRoute::Ignore => {}
        }
    }

    fn open_account_from_flow(&mut self) {
        if *self.nav.current() != Screen::Account {
            self.return_after_sign_in = matches!(self.nav.current(), Screen::Details(_));
            self.nav.push_from_flow(Screen::Account);
            self.sync_active_screens();
        }
        self.needs_repaint = true;
    }

    fn prompt_sign_in(&mut self) {
        self.account.tab = AuthTab::Browser;
        if *self.nav.current() != Screen::Account {
            self.return_after_sign_in = matches!(self.nav.current(), Screen::Details(_));
            self.nav.push_from_flow(Screen::Account);
            self.sync_active_screens();
        }
        self.account.show_options = true;
        self.toast(tr("sign_in_required"), ToastTone::Info);
        self.needs_repaint = true;
    }

    fn handle_auth_uri(&mut self, uri: &str) {
        let Some(cb) = account::parse_auth_callback(uri) else { return };
        // A duplicate callback while the handoff exchange is already in flight is ignored.
        if matches!(self.account.web, WebAuthState::Completing { .. }) {
            return;
        }
        let pending = match &self.account.web {
            WebAuthState::Waiting { pending, .. } => Some(pending.clone()),
            _ => None,
        };
        // A callback that arrives after the 11-minute watchdog window is treated as expired.
        if let Some(p) = pending.as_ref().filter(|p| p.timed_out(now_ms())) {
            let _ = p;
            self.account.tab = AuthTab::Browser;
            self.account.web = WebAuthState::Failed { error: AuthErrorKind::Watchdog };
            self.clear_pending_oauth();
            self.open_account_from_flow();
            self.needs_repaint = true;
            return;
        }
        let accepted = account::accept_auth_callback(pending.as_ref(), &cb);
        self.account.show_options = true;
        match accepted {
            Ok(AcceptedCallback::Handoff { handoff_id }) => {
                let state = pending.map(|p| p.state).unwrap_or_default();
                self.account.tab = AuthTab::Browser;
                self.open_account_from_flow();
                self.begin_web_handoff(handoff_id, state);
            }
            Ok(AcceptedCallback::Error { kind }) => {
                self.account.tab = AuthTab::Browser;
                self.account.web = WebAuthState::Failed { error: kind };
                self.clear_pending_oauth();
                self.open_account_from_flow();
            }
            Err(kind) => {
                // A stale callback after a completed sign-in is ignored.
                if pending.is_none() && self.session.signed_in() && !self.session.expired {
                    return;
                }
                self.account.tab = AuthTab::Browser;
                self.account.web = WebAuthState::Failed { error: kind };
                self.open_account_from_flow();
                if matches!(kind, AuthErrorKind::StateMismatch | AuthErrorKind::InvalidLink) {
                    self.clear_pending_oauth();
                }
            }
        }
        self.needs_repaint = true;
    }

    // -----------------------------------------------------------------------
    // Account, sign-in & profile
    // -----------------------------------------------------------------------

    fn clear_pending_oauth(&self) {
        let root = self.store.root().to_path_buf();
        std::thread::spawn(move || crate::deeplink::clear_pending_oauth(&root));
    }

    fn start_web_oauth(&mut self) {
        if self.account.web.is_busy() {
            return;
        }
        let req = self.alloc_req();
        if !self.session.signed_in() {
            self.session.expired = false;
        }
        self.account.tab = AuthTab::Browser;
        self.account.show_options = true;
        self.account.web = WebAuthState::Starting { req };
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.start_web_oauth();
            let _ = tx.send(BgMsg::WebOAuthStarted { req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_web_oauth_started(&mut self, req: u64, result: Result<kormi_core::WebOAuthStart, KormiError>) {
        if !matches!(self.account.web, WebAuthState::Starting { req: r } if r == req) {
            return;
        }
        match result {
            Ok(start) => {
                let pending = PendingWebOAuth {
                    state: start.state,
                    auth_url: start.auth_url,
                    started_at_ms: now_ms(),
                };
                if open_url(&pending.auth_url).is_err() {
                    self.account.web = WebAuthState::Failed { error: AuthErrorKind::Browser };
                    self.clear_pending_oauth();
                    self.needs_repaint = true;
                    return;
                }
                // Persist so a callback that cold-starts the app can still complete the sign-in.
                let root = self.store.root().to_path_buf();
                let record = crate::deeplink::PendingOAuth {
                    state: pending.state.clone(),
                    auth_url: pending.auth_url.clone(),
                    started_at_ms: pending.started_at_ms,
                };
                std::thread::spawn(move || {
                    let _ = crate::deeplink::save_pending_oauth(&root, &record);
                });
                self.account.web = WebAuthState::Waiting {
                    pending,
                    callback_input: String::new(),
                    paste_error: None,
                };
            }
            Err(e) => {
                self.account.web = WebAuthState::Failed { error: account::start_error_kind(&e) };
            }
        }
        self.needs_repaint = true;
    }

    fn submit_pasted_callback(&mut self) {
        let input = match &mut self.account.web {
            WebAuthState::Waiting { callback_input, paste_error, .. } => {
                let trimmed = callback_input.trim().to_string();
                if trimmed.is_empty() {
                    *paste_error = Some(AuthErrorKind::InvalidLink);
                    return;
                }
                trimmed
            }
            _ => return,
        };
        let checked = account::check_auth_uri(&self.account.web, &input);
        let mut state = None;
        if let WebAuthState::Waiting { pending, paste_error, .. } = &mut self.account.web {
            *paste_error = checked.as_ref().err().copied();
            state = Some(pending.state.clone());
        }
        match checked {
            Ok(AcceptedCallback::Handoff { handoff_id }) => {
                if let Some(state) = state {
                    self.begin_web_handoff(handoff_id, state);
                }
            }
            Ok(AcceptedCallback::Error { kind }) => {
                self.account.web = WebAuthState::Failed { error: kind };
                self.clear_pending_oauth();
            }
            Err(_) => {}
        }
        self.needs_repaint = true;
    }

    fn begin_web_handoff(&mut self, handoff_id: String, state: String) {
        let req = self.alloc_req();
        self.account.web = WebAuthState::Completing { state, req };
        self.account.show_options = true;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.consume_handoff(&handoff_id);
            let _ = tx.send(BgMsg::WebOAuthHandoff { req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_web_handoff(&mut self, req: u64, result: Result<StoredToken, KormiError>) {
        if !matches!(self.account.web, WebAuthState::Completing { req: r, .. } if r == req) {
            return;
        }
        self.clear_pending_oauth();
        match result {
            Ok(token) => {
                self.account.web = WebAuthState::Idle;
                self.finish_sign_in(token, false);
            }
            Err(e) => {
                self.account.web = WebAuthState::Failed { error: account::handoff_error_kind(&e) };
            }
        }
        self.needs_repaint = true;
    }

    fn finish_sign_in(&mut self, token: StoredToken, optimistic: bool) {
        let Some(access) = token.access_token_trimmed().map(str::to_string) else { return };
        self.client.set_github_token(Some(&access));
        self.session.begin_signed_in(&token);
        let login = token.login.clone().filter(|l| !l.trim().is_empty());
        // Reset sign-in flows (web/device/PAT all return to Idle).
        self.account = AuthUiState::default();
        // Reviews depend on identity (own review + votes): reload when next shown.
        for state in self.details.values_mut() {
            state.reviews.reset_for_auth_change();
        }
        // Persist encrypted with DPAPI (or the injected in-memory store in tests) off the UI
        // thread; drop the pending OAuth record.
        {
            let token_store = Arc::clone(&self.token_store);
            let store = self.store.clone();
            let (tx, waker) = self.wake_handle();
            std::thread::spawn(move || {
                let result = token_store.save(&token);
                crate::deeplink::clear_pending_oauth(store.root());
                let _ = tx.send(BgMsg::SessionStored { result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        if !optimistic && self.system_integration {
            self.fetch_profile();
        }
        let returning = self.return_after_sign_in && *self.nav.current() == Screen::Account;
        self.return_after_sign_in = false;
        if returning && self.nav.back() {
            self.sync_active_screens();
        }
        if let Some(key) = self.active_details_key() {
            self.sync_star_from_github(&key);
        }
        if optimistic {
            self.toast(tr("account_pat_optimistic"), ToastTone::Warning);
        } else if let Some(login) = login.as_deref() {
            self.toast(tf("account_signed_in_toast", &[login]), ToastTone::Success);
        } else {
            self.toast(tr("account_signed_in_generic"), ToastTone::Success);
        }
        self.needs_repaint = true;
    }

    fn sign_out(&mut self) {
        self.client.set_github_token(None);
        self.session.clear();
        self.account = AuthUiState::default();
        self.return_after_sign_in = false;
        for state in self.details.values_mut() {
            state.reviews.reset_for_auth_change();
        }
        {
            let token_store = Arc::clone(&self.token_store);
            let store = self.store.clone();
            let (tx, waker) = self.wake_handle();
            std::thread::spawn(move || {
                let result = token_store.clear();
                crate::deeplink::clear_pending_oauth(store.root());
                let _ = tx.send(BgMsg::SessionStored { result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        self.toast(tr("logout_success"), ToastTone::Success);
        self.needs_repaint = true;
    }

    fn mark_session_expired(&mut self) {
        if self.session.signed_in() && !self.session.expired {
            self.session.expired = true;
            self.session.profile_loading = false;
            self.session.repos_loading = false;
            self.needs_repaint = true;
        }
    }

    fn ensure_profile_fetch(&mut self) {
        if !self.session.signed_in() || self.session.expired {
            return;
        }
        if self.session.user.is_some() || self.session.profile_loading || self.session.profile_error.is_some() {
            return;
        }
        self.fetch_profile();
    }

    fn fetch_profile(&mut self) {
        if !self.session.signed_in() {
            return;
        }
        let req = self.alloc_req();
        self.session.profile_req = req;
        self.session.profile_loading = true;
        self.session.profile_error = None;
        self.session.repos_loading = true;
        self.session.repos_error = None;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let user = client.fetch_authenticated_user();
            let repos = match &user {
                Ok(u) => Some(client.get_user_repos(&u.login, 1, PROFILE_REPOS_PER_PAGE)),
                Err(_) => None,
            };
            let bundle = ProfileBundle { user, repos };
            let _ = tx.send(BgMsg::ProfileFetched { req, bundle });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_profile_fetched(&mut self, req: u64, bundle: ProfileBundle) {
        if req != self.session.profile_req {
            return;
        }
        self.session.profile_loading = false;
        self.session.repos_loading = false;
        match bundle.user {
            Ok(user) => {
                self.session.profile_error = None;
                self.session.expired = false;
                if !user.login.trim().is_empty() {
                    self.session.login_hint = Some(user.login.clone());
                }
                self.session.user = Some(user);
                match bundle.repos {
                    Some(Ok(list)) => {
                        let count = list.len();
                        self.session.repos = list;
                        dedupe_repos(&mut self.session.repos);
                        self.session.repos_page = 1;
                        self.session.repos_has_more = count >= PROFILE_REPOS_PER_PAGE as usize;
                        self.session.repos_error = None;
                    }
                    Some(Err(e)) => {
                        if account::is_unauthorized(&e) {
                            self.session.expired = true;
                        } else {
                            self.session.repos_error = Some(e);
                        }
                    }
                    None => {}
                }
            }
            Err(e) => {
                if account::is_unauthorized(&e) {
                    self.session.expired = true;
                    self.session.profile_error = None;
                } else {
                    self.session.profile_error = Some(e);
                }
            }
        }
        self.needs_repaint = true;
    }

    fn load_more_repos(&mut self) {
        if !self.session.signed_in()
            || self.session.expired
            || self.session.repos_loading
            || !self.session.repos_has_more
        {
            return;
        }
        let Some(login) = self.session.display_login().map(str::to_string) else { return };
        let page = self.session.repos_page.saturating_add(1).max(2);
        let req = self.alloc_req();
        self.session.repos_req = req;
        self.session.repos_loading = true;
        self.session.repos_error = None;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.get_user_repos(&login, page, PROFILE_REPOS_PER_PAGE);
            let _ = tx.send(BgMsg::ProfileRepos { req, page, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_profile_repos(&mut self, req: u64, page: u32, result: Result<Vec<RepoSummary>, KormiError>) {
        if req != self.session.repos_req {
            return;
        }
        self.session.repos_loading = false;
        match result {
            Ok(list) => {
                let count = list.len();
                for repo in list {
                    let dup = self.session.repos.iter().any(|r| {
                        (r.id != 0 && r.id == repo.id)
                            || (r.owner.login.eq_ignore_ascii_case(&repo.owner.login)
                                && r.name.eq_ignore_ascii_case(&repo.name)
                                && normalize_host_opt(r.source_host.as_deref())
                                    == normalize_host_opt(repo.source_host.as_deref()))
                    });
                    if !dup {
                        self.session.repos.push(repo);
                    }
                }
                self.session.repos_page = page;
                self.session.repos_has_more = count >= PROFILE_REPOS_PER_PAGE as usize;
                self.session.repos_error = None;
            }
            Err(e) => {
                if account::is_unauthorized(&e) {
                    self.session.expired = true;
                } else {
                    self.session.repos_error = Some(e);
                }
            }
        }
        self.needs_repaint = true;
    }

    fn start_device_flow(&mut self) {
        if matches!(self.account.device, DeviceFlowState::Starting { .. } | DeviceFlowState::Prompt(_)) {
            return;
        }
        let req = self.alloc_req();
        if !self.session.signed_in() {
            self.session.expired = false;
        }
        self.account.tab = AuthTab::Device;
        self.account.show_options = true;
        self.account.device = DeviceFlowState::Starting { req };
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            // Backend first; the direct GitHub device flow is the fallback.
            let result = match client.device_start_backend() {
                Ok(start) => Ok(crate::bg::DeviceStarted { start, direct: false }),
                Err(_) => client
                    .device_start_direct(GITHUB_DEVICE_CLIENT_ID)
                    .map(|start| crate::bg::DeviceStarted { start, direct: true }),
            };
            let _ = tx.send(BgMsg::DeviceStarted { req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_device_started(&mut self, req: u64, result: Result<crate::bg::DeviceStarted, KormiError>) {
        if !matches!(self.account.device, DeviceFlowState::Starting { req: r } if r == req) {
            return;
        }
        match result {
            Ok(started) => {
                let s = &started.start;
                if s.device_code.trim().is_empty() || s.user_code.trim().is_empty() || s.verification_uri.trim().is_empty() {
                    self.account.device = DeviceFlowState::Failed { error: AuthErrorKind::Generic };
                } else {
                    self.account.device =
                        DeviceFlowState::Prompt(DevicePrompt::from_start(s, now_ms(), started.direct, req));
                }
            }
            Err(e) => {
                self.account.device = DeviceFlowState::Failed { error: account::device_start_error(&e) };
            }
        }
        self.needs_repaint = true;
    }

    fn begin_device_poll(&mut self) {
        let now = now_ms();
        let DeviceFlowState::Prompt(p) = &mut self.account.device else { return };
        let req = p.begin_poll(now);
        let device_code = p.device_code.clone();
        let direct = p.direct;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let outcome = if direct {
                client.device_poll_direct(GITHUB_DEVICE_CLIENT_ID, &device_code)
            } else {
                client.device_poll_backend(&device_code)
            };
            let _ = tx.send(BgMsg::DevicePolled { req, outcome });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn on_device_polled(&mut self, req: u64, outcome: Result<DevicePollOutcome, KormiError>) {
        let now = now_ms();
        let matched = matches!(&self.account.device, DeviceFlowState::Prompt(p) if p.poll_req == req && p.poll_inflight);
        if !matched {
            return;
        }
        let mut finished: Option<DevicePollResult> = None;
        let mut give_up: Option<AuthErrorKind> = None;
        if let DeviceFlowState::Prompt(p) = &mut self.account.device {
            match outcome {
                Ok(outcome) => match account::apply_device_outcome(p, outcome, now) {
                    DevicePollResult::Continue => p.poll_failures = 0,
                    other => finished = Some(other),
                },
                Err(e) => {
                    let kind = match &e {
                        KormiError::RateLimited(_) => AuthErrorKind::RateLimited,
                        KormiError::Network(_) | KormiError::Io(_) => AuthErrorKind::Unreachable,
                        _ => AuthErrorKind::Generic,
                    };
                    let retry_after = match &e {
                        KormiError::RateLimited(info) => info.retry_after_secs,
                        _ => None,
                    };
                    if !p.on_poll_error(now, retry_after) {
                        give_up = Some(kind);
                    }
                }
            }
        }
        match finished {
            Some(DevicePollResult::Token(token)) => {
                self.account.device = DeviceFlowState::Idle;
                self.finish_sign_in(token, false);
            }
            Some(DevicePollResult::Failed(kind)) => {
                self.account.device = DeviceFlowState::Failed { error: kind };
            }
            Some(DevicePollResult::Continue) | None => {
                if let Some(kind) = give_up {
                    self.account.device = DeviceFlowState::Failed { error: kind };
                }
            }
        }
        self.needs_repaint = true;
    }

    fn submit_pat(&mut self) {
        if self.account.pat.checking {
            return;
        }
        let token = match account::validate_pat_input(&self.account.pat.token) {
            Ok(t) => t,
            Err(key) => {
                self.account.pat.error = Some(key);
                self.account.pat.notice = None;
                return;
            }
        };
        let req = self.alloc_req();
        self.account.pat.error = None;
        self.account.pat.notice = None;
        self.account.pat.checking = true;
        self.account.pat.req = req;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let validation = client.validate_token(&token);
            let _ = tx.send(BgMsg::PatChecked { req, token, validation });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_pat_checked(&mut self, req: u64, token: String, validation: PatValidation) {
        if self.account.pat.req != req {
            return;
        }
        self.account.pat.checking = false;
        match account::apply_pat_validation(validation) {
            Ok((login, optimistic)) => {
                self.account.pat.token.clear();
                self.account.pat.error = None;
                let mut stored = StoredToken::new(token, "bearer", now_ms());
                stored.login = login;
                self.finish_sign_in(stored, optimistic);
            }
            Err(key) => {
                self.account.pat.error = Some(key);
                self.account.pat.notice = None;
            }
        }
        self.needs_repaint = true;
    }

    fn drive_sign_in_timers(&mut self, ui: &mut Ui<'_>, current: &Screen) {
        let now = now_ms();
        let web_timed_out =
            matches!(&self.account.web, WebAuthState::Waiting { pending, .. } if pending.timed_out(now));
        if web_timed_out {
            self.account.web = WebAuthState::Failed { error: AuthErrorKind::Watchdog };
            self.clear_pending_oauth();
        }
        let web_waiting = matches!(self.account.web, WebAuthState::Waiting { .. });
        let device_expired = matches!(&self.account.device, DeviceFlowState::Prompt(p) if p.expired(now));
        if device_expired {
            self.account.device = DeviceFlowState::Failed { error: AuthErrorKind::Expired };
        }
        let device_due = matches!(&self.account.device, DeviceFlowState::Prompt(p) if p.poll_due(now));
        if device_due {
            self.begin_device_poll();
        }
        let device_active = matches!(self.account.device, DeviceFlowState::Prompt(_));
        let on_account = matches!(current, Screen::Account);
        if (web_waiting && on_account) || device_active {
            ui.request_repaint_after(Duration::from_millis(500));
        }
    }

    // -----------------------------------------------------------------------
    // Starred repositories
    // -----------------------------------------------------------------------

    fn star_sync_enabled(&self, key: &RepoKey) -> bool {
        self.session.signed_in()
            && !self.session.expired
            && self.client.github_token().is_some()
            && crate::starred::can_sync_remote(true, key)
    }

    fn is_starred_key(&self, key: &RepoKey) -> bool {
        crate::starred::find_starred(&self.starred, key).is_some()
    }

    fn next_star_gen(&mut self, key: &RepoKey) -> u64 {
        let entry = self.star_toggle_gen.entry(key.clone()).or_insert(0);
        *entry = entry.saturating_add(1);
        *entry
    }

    fn persist_starred_set(&mut self, item: StarredRepository, on: bool) {
        self.starred_store_pending += 1;
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            let result = store.set_starred(item, on);
            let _ = tx.send(BgMsg::StarredPersisted { result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    /// Toggles the local star for `repo`; when signed in and on GitHub the remote star is updated
    /// in the background and rolled back on failure (unless a newer toggle superseded it).
    fn toggle_starred(&mut self, repo: RepoSummary) {
        let key = RepoKey::from_summary(&repo);
        let now = now_ms();
        let existing = crate::starred::find_starred(&self.starred, &key).cloned();
        let on = existing.is_none();
        let item = existing.unwrap_or_else(|| StarredRepository::from_summary(&repo, Some(now), now));
        // Optimistic local update (persisted right away on the store worker).
        self.starred.retain(|s| !crate::starred::same_repo(s, &item));
        if on {
            self.starred.insert(0, item.clone());
        }
        let generation = self.next_star_gen(&key);
        self.persist_starred_set(item.clone(), on);
        if self.star_sync_enabled(&key) {
            let client = Arc::clone(&self.client);
            let (tx, waker) = self.wake_handle();
            let (owner, name, k) = (key.owner.clone(), key.name.clone(), key.clone());
            std::thread::spawn(move || {
                let result = if on {
                    client.star_repo(&owner, &name)
                } else {
                    client.unstar_repo(&owner, &name)
                };
                let _ = tx.send(BgMsg::StarSync { key: k, generation, on, item, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        self.toast(tr(if on { "star_added" } else { "star_removed" }), ToastTone::Info);
        self.needs_repaint = true;
    }

    fn remove_starred(&mut self, key: RepoKey) {
        let Some(item) = crate::starred::find_starred(&self.starred, &key).cloned() else { return };
        self.starred.retain(|s| !crate::starred::same_repo(s, &item));
        let generation = self.next_star_gen(&key);
        self.persist_starred_set(item.clone(), false);
        if self.star_sync_enabled(&key) {
            let client = Arc::clone(&self.client);
            let (tx, waker) = self.wake_handle();
            let (owner, name) = (key.owner.clone(), key.name.clone());
            std::thread::spawn(move || {
                let result = client.unstar_repo(&owner, &name);
                let _ = tx.send(BgMsg::StarSync { key, generation, on: false, item, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        self.toast(tr("star_removed"), ToastTone::Info);
        self.needs_repaint = true;
    }

    fn on_star_sync(&mut self, key: RepoKey, generation: u64, on: bool, item: StarredRepository, result: Result<(), KormiError>) {
        let Err(e) = result else { return };
        // Ignore failures of a toggle that has already been superseded by a newer one.
        if self.star_toggle_gen.get(&key).copied().unwrap_or(0) != generation {
            return;
        }
        if on {
            // We added it locally: remove it again.
            self.starred.retain(|s| !crate::starred::same_repo(s, &item));
            self.persist_starred_set(item, false);
        } else {
            // We removed it locally: restore it.
            if !self.starred.iter().any(|s| crate::starred::same_repo(s, &item)) {
                self.starred.insert(0, item.clone());
            }
            self.persist_starred_set(item, true);
        }
        self.toast(tr("star_sync_failed"), ToastTone::Danger);
        if account::is_unauthorized(&e) {
            self.mark_session_expired();
        }
        self.needs_repaint = true;
    }

    /// Queries GitHub for the repo's star state when Details opens (signed in + GitHub repo) and
    /// reconciles the local store when nothing was toggled while the query was in flight.
    fn sync_star_from_github(&mut self, key: &RepoKey) {
        if !self.star_sync_enabled(key) {
            return;
        }
        let req = self.alloc_req();
        let generation = self.star_toggle_gen.get(key).copied().unwrap_or(0);
        self.star_sync_req.insert(key.clone(), (req, generation));
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        let (owner, name, k) = (key.owner.clone(), key.name.clone(), key.clone());
        std::thread::spawn(move || {
            let result = client.is_repo_starred(&owner, &name);
            let _ = tx.send(BgMsg::StarChecked { key: k, req, generation, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn on_star_checked(&mut self, key: RepoKey, req: u64, generation: u64, result: Result<bool, KormiError>) {
        if self.star_sync_req.get(&key).copied() != Some((req, generation)) {
            return; // superseded by a newer query
        }
        if self.star_toggle_gen.get(&key).copied().unwrap_or(0) != generation {
            return; // a toggle happened since the query started: never clobber it
        }
        let Ok(remote) = result else { return };
        let local_on = self.is_starred_key(&key);
        if remote == local_on {
            return;
        }
        let now = now_ms();
        if remote {
            // Starred on github.com: mirror it locally.
            let item = match self.details.get(&key).and_then(|s| s.summary.as_ref()) {
                Some(summary) => StarredRepository::from_summary(summary, Some(now), now),
                None => StarredRepository {
                    repo_owner: key.owner.clone(),
                    repo_name: key.name.clone(),
                    repo_url: format!("https://github.com/{}/{}", key.owner, key.name),
                    starred_at: Some(now),
                    added_at: now,
                    last_synced_at: now,
                    ..Default::default()
                },
            };
            self.starred.retain(|s| !crate::starred::same_repo(s, &item));
            self.starred.insert(0, item.clone());
            self.persist_starred_set(item, true);
        } else if let Some(item) = crate::starred::find_starred(&self.starred, &key).cloned() {
            // Unstarred on github.com: drop the local entry.
            self.starred.retain(|s| !crate::starred::same_repo(s, &item));
            self.persist_starred_set(item, false);
        }
        self.needs_repaint = true;
    }

    fn refresh_starred(&self) {
        let store = self.store.clone();
        let (tx, waker) = self.wake_handle();
        spawn_store_write(move || {
            let list = store.load_starred();
            let _ = tx.send(BgMsg::Starred(list));
            if let Some(w) = waker {
                w.wake();
            }
        });
    }

    fn import_github_stars(&mut self) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        if self.starred_ui.importing {
            return;
        }
        let req = self.alloc_req();
        self.starred_ui.importing = true;
        self.starred_ui.import_req = req;
        self.starred_ui.import_error = None;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = fetch_starred_import(&client);
            let _ = tx.send(BgMsg::StarredImportDone { req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_starred_import_done(&mut self, req: u64, result: Result<StarredImportBatch, KormiError>) {
        if self.starred_ui.import_req != req {
            return;
        }
        self.starred_ui.importing = false;
        match result {
            Ok(batch) => {
                let now = now_ms();
                let (mut merged, imported) = crate::starred::merge_imported(&self.starred, &batch.entries, now);
                if !batch.entries.is_empty() {
                    dedupe_starred(&mut merged);
                    self.starred = merged.clone();
                    self.starred_store_pending += 1;
                    let store = self.store.clone();
                    let (tx, waker) = self.wake_handle();
                    spawn_store_write(move || {
                        let result = store.save_starred(&merged).map(|()| merged);
                        let _ = tx.send(BgMsg::StarredPersisted { result });
                        if let Some(w) = waker {
                            w.wake();
                        }
                    });
                    self.toast(tf("starred_import_done", &[&imported.to_string()]), ToastTone::Success);
                    if batch.capped {
                        self.toast(tf("starred_import_capped", &[&imported.to_string()]), ToastTone::Info);
                    }
                } else {
                    self.toast(tf("starred_import_done", &["0"]), ToastTone::Info);
                }
                if let Some(err) = batch.partial_error.as_ref() {
                    let brief = error_brief(err);
                    self.starred_ui.import_error = Some(brief.clone());
                    self.toast(tf("starred_import_failed", &[&brief]), ToastTone::Warning);
                    if account::is_unauthorized(err) {
                        self.mark_session_expired();
                    }
                }
            }
            Err(e) => {
                let brief = error_brief(&e);
                self.starred_ui.import_error = Some(brief.clone());
                self.toast(tf("starred_import_failed", &[&brief]), ToastTone::Danger);
                if account::is_unauthorized(&e) {
                    self.mark_session_expired();
                }
            }
        }
        self.needs_repaint = true;
    }

    // -----------------------------------------------------------------------
    // README translation
    // -----------------------------------------------------------------------

    fn readme_doc_content(&self, key: &RepoKey) -> Option<String> {
        let state = self.details.get(key)?;
        let doc = state.readme.as_ref()?.as_ref()?;
        if doc.content.trim().is_empty() {
            None
        } else {
            Some(doc.content.clone())
        }
    }

    fn rebuild_readme_markdown(&mut self, key: &RepoKey, content: &str) {
        let branch = self.details.get(key).map(|s| s.readme_branch.clone()).unwrap_or_else(|| "HEAD".into());
        let resolver = self.resolver_for(key, &branch);
        let view = MarkdownView::with_resolver(content, resolver);
        if let Some(state) = self.details.get_mut(key) {
            state.markdown = Some(view);
            state.md_area_height = 24.0;
            state.offscreen = false;
        }
    }

    fn readme_cache_key(&self, key: &RepoKey, hash: u64, target: &str) -> TranslationKey {
        TranslationKey::new(key.slug(), hash, target, self.settings.translation.provider)
    }

    /// Starts (or reuses a cached) translation for the README of `key`. `show` switches the
    /// displayed Markdown to the translation as soon as it is available.
    fn request_readme_translation(&mut self, key: &RepoKey, show: bool) {
        let Some(content) = self.readme_doc_content(key) else { return };
        let target = effective_target_lang(&self.settings.translation, i18n::lang());
        let hash = crate::translate::content_hash(&content);
        let provider = self.settings.translation.provider;

        // Too long for one translation pass (mirrors core's safety cap): fail locally.
        if content.chars().count() > crate::translate::TRANSLATION_MAX_CHARS {
            if let Some(state) = self.details.get_mut(key) {
                state.readme_translation = ReadmeTranslation {
                    content_hash: Some(hash),
                    active_target: Some(target.clone()),
                    show_translated: false,
                    status: TranslationStatus::Failed { target, error_key: "translation_error_input" },
                    text: None,
                    source_lang: None,
                };
            }
            self.needs_repaint = true;
            return;
        }

        let cache_key = self.readme_cache_key(key, hash, &target);

        // Cached translation: apply immediately, no request.
        if let Some(text) = self.translation_cache.get(&cache_key) {
            if let Some(state) = self.details.get_mut(key) {
                state.readme_translation = ReadmeTranslation {
                    content_hash: Some(hash),
                    active_target: Some(target.clone()),
                    show_translated: show,
                    status: TranslationStatus::Ready { target, source_lang: None },
                    text: Some(text.clone()),
                    source_lang: None,
                };
            }
            if show {
                self.rebuild_readme_markdown(key, &text);
            }
            self.needs_repaint = true;
            return;
        }

        // Provider not configured: fail fast with a hint instead of a pointless request.
        if !self.settings.translation.is_provider_configured() {
            if let Some(state) = self.details.get_mut(key) {
                state.readme_translation = ReadmeTranslation {
                    content_hash: Some(hash),
                    active_target: Some(target.clone()),
                    show_translated: false,
                    status: TranslationStatus::Failed {
                        target,
                        error_key: "translation_error_not_configured",
                    },
                    text: None,
                    source_lang: None,
                };
            }
            self.needs_repaint = true;
            return;
        }

        let req = self.alloc_req();
        if let Some(state) = self.details.get_mut(key) {
            state.readme_translation = ReadmeTranslation {
                content_hash: Some(hash),
                active_target: Some(target.clone()),
                show_translated: show,
                status: TranslationStatus::Loading { req, target: target.clone() },
                text: None,
                source_lang: None,
            };
        }
        let client = Arc::clone(&self.client);
        let settings = self.settings.translation.clone();
        let (tx, waker) = self.wake_handle();
        let (k, t) = (key.clone(), target);
        std::thread::spawn(move || {
            let result = kormi_core::translation::translate(&client, &settings, &content, &t, None);
            let _ = tx.send(BgMsg::ReadmeTranslated {
                key: k,
                req,
                target: t,
                provider,
                content_hash: hash,
                notes: false,
                result,
            });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    /// Body text of the release currently shown in What's New (if any).
    fn release_notes_body(&self, key: &RepoKey) -> Option<String> {
        let state = self.details.get(key)?;
        let rel = state.current_release(WindowsArch::current(), self.settings.install.prefer_exe)?;
        let body = rel.body.as_deref()?.trim();
        if body.is_empty() {
            None
        } else {
            Some(body.to_string())
        }
    }

    /// Keeps the selected release's What's New Markdown view and measured height in sync with
    /// the displayed body (original or translated), available width, theme and loaded images.
    /// Runs from `ui` before the Details body is declared, so the in-flow notes area reserves
    /// the right height even when it is below the fold and therefore not painted.
    fn sync_details_notes_markdown(&mut self, key: &RepoKey, content_width: f32) {
        let target = effective_target_lang(&self.settings.translation, i18n::lang());
        let arch = WindowsArch::current();
        let prefer_exe = self.settings.install.prefer_exe;
        let display = self.details.get(key).and_then(|state| {
            let rel = state.current_release(arch, prefer_exe)?;
            let body = rel.body.as_deref().map(str::trim).filter(|b| !b.is_empty())?;
            let body_hash = crate::translate::content_hash(body);
            let tr = &state.notes_translation;
            let showing = tr.matches(body_hash, &target)
                && tr.show_translated
                && matches!(tr.status, TranslationStatus::Ready { .. })
                && tr.text.as_deref().is_some_and(|t| !t.trim().is_empty());
            let text = if showing { tr.text.as_deref().unwrap_or(body) } else { body };
            // Use the resolved README branch when known; fall back to the repository's default
            // branch (useful before the README request has stored its branch, and in tests).
            let branch = {
                let current = state.readme_branch.trim();
                if current.is_empty() || current.eq_ignore_ascii_case("HEAD") {
                    state
                        .summary
                        .as_ref()
                        .map(|s| s.default_branch.trim())
                        .filter(|b| !b.is_empty())
                        .unwrap_or(if current.is_empty() { "HEAD" } else { current })
                        .to_string()
                } else {
                    current.to_string()
                }
            };
            Some((text.to_string(), showing, crate::translate::content_hash(text), branch))
        });
        let Some((text, showing, display_hash, branch)) = display else {
            if let Some(state) = self.details.get_mut(key)
                && state.notes_markdown.is_some()
            {
                state.notes_markdown = None;
                state.notes_markdown_key = None;
                state.notes_full_height = 0.0;
                state.notes_long = false;
                state.notes_area_height = 0.0;
            }
            return;
        };

        let view_key = (display_hash, showing, branch.clone());
        let need_rebuild = self
            .details
            .get(key)
            .is_some_and(|s| s.notes_markdown_key.as_ref() != Some(&view_key) || s.notes_markdown.is_none());
        if need_rebuild {
            let resolver = self.resolver_for(key, &branch);
            let view = MarkdownView::with_resolver_inline(&text, resolver);
            if let Some(state) = self.details.get_mut(key) {
                state.notes_markdown = Some(view);
                state.notes_markdown_key = Some(view_key);
                state.notes_full_height = 0.0;
                state.notes_long = false;
                state.notes_area_height = NOTES_COLLAPSED_HEIGHT;
            }
        }

        let area_width = notes_area_width(content_width);
        let base = NOTES_BASE_FONT;
        let theme = self.md_theme;
        let details = &mut self.details;
        let md_measure = &mut self.md_measure;
        let Some(state) = details.get_mut(key) else { return };
        let Some(view) = state.notes_markdown.as_mut() else { return };
        let layout_key = view.layout_key(area_width, base, theme);
        if view.needs_layout(layout_key) {
            if md_measure.is_none() {
                *md_measure = cpui_render::Renderer::offscreen(4.0, 4.0, 1.0, theme.surface).ok();
            }
            if let Some(renderer) = md_measure.as_mut() {
                renderer.draw(|frame| {
                    view.layout(layout_key, frame);
                });
            }
        }
        if view.content_height > 0.0 {
            let full = view.total_height();
            state.notes_full_height = full;
            state.notes_long = full > NOTES_COLLAPSED_HEIGHT + 0.5;
            state.notes_area_height = if state.notes_long && !state.notes_expanded {
                NOTES_COLLAPSED_HEIGHT
            } else {
                full
            };
        }
    }

    /// Starts (or reuses a cached) translation of the selected release's notes.
    fn request_notes_translation(&mut self, key: &RepoKey, show: bool) {
        let Some(body) = self.release_notes_body(key) else { return };
        let target = effective_target_lang(&self.settings.translation, i18n::lang());
        let hash = crate::translate::content_hash(&body);
        let provider = self.settings.translation.provider;

        if body.chars().count() > crate::translate::TRANSLATION_MAX_CHARS {
            if let Some(state) = self.details.get_mut(key) {
                state.notes_translation = ReadmeTranslation {
                    content_hash: Some(hash),
                    active_target: Some(target.clone()),
                    show_translated: false,
                    status: TranslationStatus::Failed { target, error_key: "translation_error_input" },
                    text: None,
                    source_lang: None,
                };
            }
            self.needs_repaint = true;
            return;
        }

        let cache_key = TranslationKey::new(format!("{}#notes", key.slug()), hash, target.clone(), provider);
        if let Some(text) = self.translation_cache.get(&cache_key) {
            if let Some(state) = self.details.get_mut(key) {
                state.notes_translation = ReadmeTranslation {
                    content_hash: Some(hash),
                    active_target: Some(target.clone()),
                    show_translated: show,
                    status: TranslationStatus::Ready { target, source_lang: None },
                    text: Some(text),
                    source_lang: None,
                };
            }
            self.needs_repaint = true;
            return;
        }

        if !self.settings.translation.is_provider_configured() {
            if let Some(state) = self.details.get_mut(key) {
                state.notes_translation = ReadmeTranslation {
                    content_hash: Some(hash),
                    active_target: Some(target.clone()),
                    show_translated: false,
                    status: TranslationStatus::Failed { target, error_key: "translation_error_not_configured" },
                    text: None,
                    source_lang: None,
                };
            }
            self.needs_repaint = true;
            return;
        }

        let req = self.alloc_req();
        if let Some(state) = self.details.get_mut(key) {
            state.notes_translation = ReadmeTranslation {
                content_hash: Some(hash),
                active_target: Some(target.clone()),
                show_translated: show,
                status: TranslationStatus::Loading { req, target: target.clone() },
                text: None,
                source_lang: None,
            };
        }
        let client = Arc::clone(&self.client);
        let settings = self.settings.translation.clone();
        let (tx, waker) = self.wake_handle();
        let (k, t) = (key.clone(), target);
        std::thread::spawn(move || {
            let result = kormi_core::translation::translate(&client, &settings, &body, &t, None);
            let _ = tx.send(BgMsg::ReadmeTranslated {
                key: k,
                req,
                target: t,
                provider,
                content_hash: hash,
                notes: true,
                result,
            });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn toggle_notes_translation(&mut self) {
        let Some(key) = self.active_details_key() else { return };
        let Some(body) = self.release_notes_body(&key) else { return };
        let target = effective_target_lang(&self.settings.translation, i18n::lang());
        let hash = crate::translate::content_hash(&body);
        let (showing, ready_text) = match self.details.get(&key) {
            Some(state) => {
                let tr = &state.notes_translation;
                let matches = tr.matches(hash, &target);
                (
                    matches && tr.show_translated,
                    if matches && tr.is_ready() { tr.text.clone() } else { None },
                )
            }
            None => return,
        };
        if showing {
            if let Some(state) = self.details.get_mut(&key) {
                state.notes_translation.show_translated = false;
            }
            self.needs_repaint = true;
            return;
        }
        if ready_text.is_some() {
            if let Some(state) = self.details.get_mut(&key) {
                state.notes_translation.show_translated = true;
            }
            self.needs_repaint = true;
            return;
        }
        self.request_notes_translation(&key, true);
    }

    fn toggle_readme_translation(&mut self) {
        let Some(key) = self.active_details_key() else { return };
        let Some(state) = self.details.get(&key) else { return };
        if state.readme_translation.show_translated {
            // Back to the original Markdown.
            if let Some(content) = self.readme_doc_content(&key) {
                if let Some(s) = self.details.get_mut(&key) {
                    s.readme_translation.show_translated = false;
                }
                self.rebuild_readme_markdown(&key, &content);
                self.needs_repaint = true;
            }
            return;
        }
        // Show the translation when it is already available for this content + target.
        let target = effective_target_lang(&self.settings.translation, i18n::lang());
        let hash = self.readme_doc_content(&key).as_deref().map(crate::translate::content_hash);
        let ready_text = match (hash, &state.readme_translation) {
            (Some(h), tr) if tr.is_ready() && tr.matches(h, &target) => tr.text.clone(),
            _ => None,
        };
        if let Some(text) = ready_text {
            if let Some(s) = self.details.get_mut(&key) {
                s.readme_translation.show_translated = true;
            }
            self.rebuild_readme_markdown(&key, &text);
            self.needs_repaint = true;
            return;
        }
        self.request_readme_translation(&key, true);
    }

    /// Auto-translates the README and the selected release's notes when enabled + provider ready
    /// (once per content/target; failed attempts stay put until the user retries, the content or
    /// the target changes).
    fn ensure_auto_translate(&mut self, key: &RepoKey) {
        let ts = &self.settings.translation;
        if !ts.auto_translate_enabled || !ts.is_provider_configured() {
            return;
        }
        let target = effective_target_lang(ts, i18n::lang());
        if let Some(content) = self.readme_doc_content(key) {
            let hash = crate::translate::content_hash(&content);
            let needs = self
                .details
                .get(key)
                .is_some_and(|state| !state.readme_translation.matches(hash, &target));
            if needs {
                self.request_readme_translation(key, true);
            }
        }
        if let Some(body) = self.release_notes_body(key) {
            let hash = crate::translate::content_hash(&body);
            let needs = self
                .details
                .get(key)
                .is_some_and(|state| !state.notes_translation.matches(hash, &target));
            if needs {
                self.request_notes_translation(key, true);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_readme_translated(
        &mut self,
        key: RepoKey,
        req: u64,
        target: String,
        provider: TranslationProvider,
        content_hash: u64,
        notes: bool,
        result: Result<TranslationResult, KormiError>,
    ) {
        let cache_key = if notes {
            TranslationKey::new(format!("{}#notes", key.slug()), content_hash, target.clone(), provider)
        } else {
            TranslationKey::new(key.slug(), content_hash, target.clone(), provider)
        };
        match result {
            Ok(res) => {
                self.translation_cache.insert(cache_key, res.translated_text.clone());
                let mut apply_view = false;
                if let Some(state) = self.details.get_mut(&key) {
                    let tr = if notes { &mut state.notes_translation } else { &mut state.readme_translation };
                    let current = matches!(&tr.status, TranslationStatus::Loading { req: r, .. } if *r == req);
                    if current && tr.content_hash == Some(content_hash) && tr.active_target.as_deref() == Some(target.as_str()) {
                        tr.text = Some(res.translated_text.clone());
                        tr.source_lang = res.detected_source_language.clone();
                        tr.status = TranslationStatus::Ready {
                            target: target.clone(),
                            source_lang: res.detected_source_language.clone(),
                        };
                        apply_view = !notes && tr.show_translated;
                    }
                }
                if apply_view {
                    self.rebuild_readme_markdown(&key, &res.translated_text);
                }
            }
            Err(e) => {
                if let Some(state) = self.details.get_mut(&key) {
                    let tr = if notes { &mut state.notes_translation } else { &mut state.readme_translation };
                    let current = matches!(&tr.status, TranslationStatus::Loading { req: r, .. } if *r == req);
                    if current {
                        tr.status = TranslationStatus::Failed {
                            target,
                            error_key: crate::translate::translation_error_key(&e),
                        };
                        tr.show_translated = false;
                        tr.text = None;
                    }
                }
            }
        }
        self.needs_repaint = true;
    }

    /// Drops README translations that were made for another target language (after changing the
    /// target or the UI language) and restores the original Markdown where needed.
    fn reset_readme_translations(&mut self) {
        let target = effective_target_lang(&self.settings.translation, i18n::lang());
        let mut rebuild: Vec<(RepoKey, String)> = Vec::new();
        for (key, state) in self.details.iter_mut() {
            // Release-notes translations are text-only: just drop them when the target changed.
            let notes = &state.notes_translation;
            if notes.active_target.as_deref() != Some(target.as_str())
                && (notes.active_target.is_some() || !matches!(notes.status, TranslationStatus::Idle))
            {
                state.notes_translation.reset();
            }
            let tr = &state.readme_translation;
            if tr.active_target.as_deref() == Some(target.as_str()) {
                continue;
            }
            let showing = tr.show_translated;
            let has_state = tr.active_target.is_some() || !matches!(tr.status, TranslationStatus::Idle);
            if !has_state && !showing {
                continue;
            }
            state.readme_translation.reset();
            if showing
                && let Some(doc) = state.readme.as_ref().and_then(|r| r.as_ref())
                && !doc.content.trim().is_empty()
            {
                rebuild.push((key.clone(), doc.content.clone()));
            }
        }
        for (key, content) in rebuild {
            self.rebuild_readme_markdown(&key, &content);
        }
    }

    fn translation_save(&mut self) {
        let draft = crate::translate::trimmed_settings(&self.tweaks.translation_draft);
        match crate::translate::validate_translation_settings(&draft) {
            Err(key) => self.tweaks.translation_error = Some(key),
            Ok(()) => {
                self.tweaks.translation_error = None;
                self.tweaks.translation_draft = draft.clone();
                self.settings.translation = draft;
                self.reset_readme_translations();
                self.persist_settings();
                self.toast(tr("translation_saved"), ToastTone::Success);
                self.needs_repaint = true;
            }
        }
    }

    // -----------------------------------------------------------------------
    // Reviews
    // -----------------------------------------------------------------------

    fn ensure_reviews_started(&mut self, key: &RepoKey) {
        let effective_signed_in = self.client.github_token().is_some() && !self.session.expired;
        let token_state = Some(effective_signed_in);
        let Some(state) = self.details.get(key) else { return };
        if !state.started {
            return;
        }
        if state.reviews.started && state.reviews.loaded_with_token == token_state {
            return;
        }
        if state.reviews.started && state.reviews.loaded_with_token != token_state {
            if let Some(state) = self.details.get_mut(key) {
                state.reviews.reset_for_auth_change();
            }
        }
        self.load_reviews_first(key);
    }

    /// (Re)loads the first page of reviews and, when signed in, the viewer's own review and votes.
    fn load_reviews_first(&mut self, key: &RepoKey) {
        let signed_in = self.client.github_token().is_some() && !self.session.expired;
        let req = self.alloc_req();
        let mine_req = if signed_in { self.alloc_req() } else { 0 };
        let target = crate::reviews::review_target(key);
        let now = now_ms();
        let (sort, filter, fresh) = {
            let Some(state) = self.details.get_mut(key) else { return };
            let rs = &mut state.reviews;
            let fresh = if rs.fresh_until_ms > now { Some(now) } else { None };
            rs.started = true;
            rs.loaded_with_token = Some(signed_in);
            rs.req = req;
            rs.loading = true;
            rs.loading_more = false;
            rs.error = None;
            rs.unavailable = false;
            rs.notice = None;
            rs.mine_req = mine_req;
            rs.mine_loading = signed_in;
            if signed_in {
                rs.mine = MineLoad::Loading;
            } else {
                rs.mine = MineLoad::NotLoaded;
                rs.votes.clear();
                rs.vote_pending.clear();
            }
            (rs.sort, rs.rating_filter, fresh)
        };
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        {
            let (client, target, tx, waker, k) =
                (Arc::clone(&client), target.clone(), tx.clone(), waker.clone(), key.clone());
            std::thread::spawn(move || {
                let result = client.get_reviews(&target, sort, filter, 1, fresh);
                let _ = tx.send(BgMsg::ReviewsPage { key: k, req, page: 1, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        if signed_in {
            let k = key.clone();
            std::thread::spawn(move || {
                let result = client.get_my_review(&target);
                let _ = tx.send(BgMsg::MyReview { key: k, req: mine_req, result });
                if let Some(w) = waker {
                    w.wake();
                }
            });
        }
        self.needs_repaint = true;
    }

    fn load_more_reviews(&mut self, key: &RepoKey) {
        let req = self.alloc_req();
        let target = crate::reviews::review_target(key);
        let now = now_ms();
        let (sort, filter, fresh, next_page) = {
            let Some(state) = self.details.get_mut(key) else { return };
            let rs = &mut state.reviews;
            if rs.loading || rs.loading_more || !rs.has_more {
                return;
            }
            let fresh = if rs.fresh_until_ms > now { Some(now) } else { None };
            rs.more_req = req;
            rs.loading_more = true;
            (rs.sort, rs.rating_filter, fresh, rs.page.saturating_add(1).max(2))
        };
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        let k = key.clone();
        std::thread::spawn(move || {
            let result = client.get_reviews(&target, sort, filter, next_page, fresh);
            let _ = tx.send(BgMsg::ReviewsPage { key: k, req, page: next_page, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_reviews_page(&mut self, key: RepoKey, req: u64, page: u32, result: Result<kormi_core::ReviewsPage, KormiError>) {
        let mut expire = false;
        if let Some(state) = self.details.get_mut(&key) {
            let rs = &mut state.reviews;
            if page <= 1 {
                if rs.req != req {
                    return;
                }
                rs.loading = false;
            } else {
                if rs.more_req != req {
                    return;
                }
                rs.loading_more = false;
            }
            match result {
                Ok(data) => {
                    rs.error = None;
                    rs.unavailable = false;
                    let own_id = rs.own_review().map(|r| r.id.clone());
                    if page <= 1 {
                        rs.summary = Some(data.summary);
                        rs.items.clear();
                    }
                    crate::reviews::merge_review_page(&mut rs.items, data.reviews, own_id.as_deref());
                    rs.page = if data.page > 0 { data.page } else { page };
                    rs.has_more = data.has_more;
                    if page > 1 {
                        rs.notice = None;
                    }
                }
                Err(e) => {
                    expire = crate::reviews::is_session_expiry(&e);
                    if page <= 1 {
                        if rs.items.is_empty() {
                            if account::review_error_is_unavailable(&e) {
                                rs.unavailable = true;
                                rs.error = None;
                            } else {
                                rs.error = Some(e);
                            }
                        } else {
                            // Refreshing a list that is already on screen: keep the cards and show a line.
                            rs.notice = Some(account::review_error_key(&e));
                        }
                    } else {
                        rs.notice = Some(account::review_error_key(&e));
                    }
                }
            }
        }
        if expire {
            self.mark_session_expired();
        }
    }

    fn on_my_review(&mut self, key: RepoKey, req: u64, result: Result<MyReviewState, KormiError>) {
        let mut expire = false;
        if let Some(state) = self.details.get_mut(&key) {
            let rs = &mut state.reviews;
            if rs.mine_req != req {
                return;
            }
            rs.mine_loading = false;
            match result {
                Ok(mine) => {
                    rs.votes = mine.votes.clone();
                    rs.vote_pending.clear();
                    rs.mine = MineLoad::Loaded(mine);
                }
                Err(e) => {
                    expire = crate::reviews::is_session_expiry(&e);
                    rs.mine = MineLoad::Error(e);
                }
            }
        }
        if expire {
            self.mark_session_expired();
        }
    }

    fn on_review_submitted(&mut self, key: RepoKey, req: u64, result: Result<Review, KormiError>) {
        let editing = self.review_write_edits.remove(&req).unwrap_or(false);
        let mut expire = false;
        let mut reload = false;
        let mut close_composer = false;
        let mut prompt = false;
        let mut toast: Option<&'static str> = None;
        if let Some(state) = self.details.get_mut(&key) {
            let rs = &mut state.reviews;
            if rs.write_req != req {
                return;
            }
            match result {
                Ok(review) => {
                    rs.fresh_until_ms = now_ms() + REVIEW_FRESH_MS;
                    match &mut rs.mine {
                        MineLoad::Loaded(m) => m.review = Some(review),
                        _ => {
                            let mut m = MyReviewState::default();
                            m.review = Some(review);
                            m.can_review = true;
                            rs.mine = MineLoad::Loaded(m);
                        }
                    }
                    rs.composer = None;
                    rs.notice = None;
                    close_composer = true;
                    reload = true;
                    toast = Some(if editing { "reviews_saved" } else { "reviews_posted" });
                }
                Err(e) => {
                    expire = crate::reviews::is_session_expiry(&e);
                    if crate::reviews::needs_sign_in(&e) {
                        rs.composer = None;
                        rs.notice = Some("reviews_error_sign_in");
                        close_composer = true;
                        prompt = true;
                    } else if let Some(c) = rs.composer.as_mut() {
                        c.submitting = false;
                        c.error = Some(account::review_error_key(&e));
                    } else {
                        rs.notice = Some(account::review_error_key(&e));
                    }
                }
            }
        }
        if close_composer {
            self.close_dialog_keys.push(COMPOSER_DIALOG);
        }
        if let Some(key) = toast {
            self.toast(tr(key), ToastTone::Success);
        }
        if expire {
            self.mark_session_expired();
        }
        if prompt {
            self.prompt_sign_in();
        } else if reload {
            self.load_reviews_first(&key);
        }
    }

    fn on_review_deleted(&mut self, key: RepoKey, req: u64, result: Result<(), KormiError>) {
        let mut expire = false;
        let mut reload = false;
        let mut toast: Option<&'static str> = None;
        if let Some(state) = self.details.get_mut(&key) {
            let rs = &mut state.reviews;
            if rs.delete_req != req {
                return;
            }
            rs.deleting = false;
            rs.delete_confirm = false;
            match result {
                Ok(()) => {
                    rs.fresh_until_ms = now_ms() + REVIEW_FRESH_MS;
                    let prev = rs.mine.state().cloned();
                    let mut m = MyReviewState::default();
                    if let Some(p) = prev {
                        m.votes = p.votes;
                        m.can_review = p.can_review;
                        m.cannot_review_reason = p.cannot_review_reason;
                        m.can_reply = p.can_reply;
                        m.is_moderator = p.is_moderator;
                    } else {
                        m.can_review = true;
                    }
                    m.review = None;
                    rs.mine = MineLoad::Loaded(m);
                    rs.notice = None;
                    toast = Some("reviews_deleted");
                    reload = true;
                }
                Err(e) => {
                    expire = crate::reviews::is_session_expiry(&e);
                    rs.notice = Some(account::review_error_key(&e));
                }
            }
        }
        if let Some(key) = toast {
            self.toast(tr(key), ToastTone::Success);
        }
        if expire {
            self.mark_session_expired();
        } else if reload {
            self.load_reviews_first(&key);
        }
    }

    fn review_vote(&mut self, key: RepoKey, review_id: String, value: i8) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        if value != 1 && value != -1 {
            return;
        }
        let Some(state) = self.details.get_mut(&key) else { return };
        let rs = &mut state.reviews;
        if rs.vote_pending.contains(&review_id) {
            return;
        }
        let current = rs.vote_of(&review_id);
        let next = crate::reviews::next_vote(current, value);
        match next {
            Some(v) => {
                rs.votes.insert(review_id.clone(), i32::from(v));
            }
            None => {
                rs.votes.remove(&review_id);
            }
        }
        for r in rs.items.iter_mut() {
            if r.id == review_id {
                r.score = crate::reviews::score_after_vote(r.score, current, next);
            }
        }
        rs.vote_pending.insert(review_id.clone());
        rs.notice = None;
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.set_review_vote(&review_id, next);
            let _ = tx.send(BgMsg::ReviewVoted { key, review_id, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_review_voted(&mut self, key: RepoKey, review_id: String, result: Result<(), KormiError>) {
        let mut expire = false;
        let mut reload = false;
        if let Some(state) = self.details.get_mut(&key) {
            let rs = &mut state.reviews;
            rs.vote_pending.remove(&review_id);
            if let Err(e) = result {
                expire = crate::reviews::is_session_expiry(&e);
                rs.notice = Some(account::review_error_key(&e));
                reload = true;
            }
        }
        if expire {
            self.mark_session_expired();
        } else if reload {
            self.load_reviews_first(&key);
        }
    }

    fn version_fallback_for(&self, key: &RepoKey) -> Option<String> {
        if let Some(v) = self.installed_version_for(key) {
            return Some(v);
        }
        let state = self.details.get(key)?;
        if let Some(tag) = state.selected_release.and_then(|id| {
            state
                .releases
                .as_ref()
                .and_then(|list| list.iter().find(|r| r.id == id))
                .map(|r| r.tag_name.clone())
        }) {
            return Some(tag);
        }
        state
            .current_release(WindowsArch::current(), self.settings.install.prefer_exe)
            .map(|r| r.tag_name.clone())
    }

    fn open_review_composer(&mut self, key: RepoKey, rating: u8) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        let fallback = self.version_fallback_for(&key);
        let Some(state) = self.details.get_mut(&key) else { return };
        let rs = &mut state.reviews;
        let composer = match rs.own_review().cloned() {
            Some(review) => ReviewComposer::from_existing(&review, fallback.as_deref()),
            None => ReviewComposer::new(rating, fallback.as_deref()),
        };
        rs.composer = Some(composer);
        self.open_dialog_keys.push(COMPOSER_DIALOG);
        self.needs_repaint = true;
    }

    fn edit_review_composer(&mut self, key: RepoKey) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        let fallback = self.version_fallback_for(&key);
        let Some(state) = self.details.get_mut(&key) else { return };
        let rs = &mut state.reviews;
        let Some(review) = rs.own_review().cloned() else { return };
        rs.composer = Some(ReviewComposer::from_existing(&review, fallback.as_deref()));
        self.open_dialog_keys.push(COMPOSER_DIALOG);
        self.needs_repaint = true;
    }

    fn submit_review_composer(&mut self, key: RepoKey) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        let req = self.alloc_req();
        let mut spawn_args: Option<(ReviewTarget, ReviewDraft, bool)> = None;
        {
            let Some(state) = self.details.get_mut(&key) else { return };
            let rs = &mut state.reviews;
            let Some(composer) = rs.composer.as_mut() else { return };
            if composer.submitting {
                return;
            }
            match crate::reviews::build_review_draft(composer.rating, &composer.text, &composer.version, &composer.app_label)
            {
                Err(k) => composer.error = Some(k),
                Ok(draft) => {
                    composer.submitting = true;
                    composer.error = None;
                    let editing = composer.editing;
                    rs.write_req = req;
                    spawn_args = Some((crate::reviews::review_target(&key), draft, editing));
                }
            }
        }
        let Some((target, draft, editing)) = spawn_args else { return };
        self.review_write_edits.insert(req, editing);
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.submit_review(&target, &draft);
            let _ = tx.send(BgMsg::ReviewSubmitted { key, req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn confirm_delete_review(&mut self, key: RepoKey) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        let req = self.alloc_req();
        {
            let Some(state) = self.details.get_mut(&key) else { return };
            let rs = &mut state.reviews;
            if rs.deleting {
                return;
            }
            rs.deleting = true;
            rs.delete_confirm = false;
            rs.delete_req = req;
        }
        let target = crate::reviews::review_target(&key);
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.delete_review(&target);
            let _ = tx.send(BgMsg::ReviewDeleted { key, req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn open_report_dialog(&mut self, key: RepoKey, review_id: String, author: String) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        let Some(state) = self.details.get_mut(&key) else { return };
        state.reviews.report = Some(ReportDialog {
            review_id,
            author,
            reason: ReportReason::Spam,
            note: String::new(),
            submitting: false,
            error: None,
        });
        self.open_dialog_keys.push(REPORT_DIALOG);
        self.needs_repaint = true;
    }

    fn submit_review_report(&mut self, key: RepoKey) {
        if !self.session.signed_in() || self.session.expired {
            self.prompt_sign_in();
            return;
        }
        let req = self.alloc_req();
        let mut spawn_args: Option<(String, ReportReason, Option<String>)> = None;
        {
            let Some(state) = self.details.get_mut(&key) else { return };
            let rs = &mut state.reviews;
            let Some(report) = rs.report.as_mut() else { return };
            if report.submitting {
                return;
            }
            match crate::reviews::validate_report_note(&report.note) {
                Err(k) => report.error = Some(k),
                Ok(note) => {
                    report.submitting = true;
                    report.error = None;
                    rs.write_req = req;
                    spawn_args = Some((report.review_id.clone(), report.reason, note));
                }
            }
        }
        let Some((review_id, reason, note)) = spawn_args else { return };
        let client = Arc::clone(&self.client);
        let (tx, waker) = self.wake_handle();
        std::thread::spawn(move || {
            let result = client.report_review(&review_id, reason, note.as_deref());
            let _ = tx.send(BgMsg::ReviewReported { key, req, result });
            if let Some(w) = waker {
                w.wake();
            }
        });
        self.needs_repaint = true;
    }

    fn on_review_reported(&mut self, key: RepoKey, req: u64, result: Result<(), KormiError>) {
        let mut expire = false;
        let mut close_report = false;
        let mut success = false;
        let mut prompt = false;
        if let Some(state) = self.details.get_mut(&key) {
            let rs = &mut state.reviews;
            if rs.write_req != req {
                return;
            }
            match result {
                Ok(()) => {
                    rs.report = None;
                    close_report = true;
                    success = true;
                }
                Err(e) => {
                    expire = crate::reviews::is_session_expiry(&e);
                    if crate::reviews::needs_sign_in(&e) {
                        rs.report = None;
                        rs.notice = Some("reviews_error_sign_in");
                        close_report = true;
                        prompt = true;
                    } else if let Some(report) = rs.report.as_mut() {
                        report.submitting = false;
                        report.error = Some(account::review_error_key(&e));
                    } else {
                        rs.notice = Some(account::review_error_key(&e));
                    }
                }
            }
        }
        if close_report {
            self.close_dialog_keys.push(REPORT_DIALOG);
        }
        if success {
            self.toast(tr("reviews_report_sent"), ToastTone::Success);
        }
        if expire {
            self.mark_session_expired();
        }
        if prompt {
            self.prompt_sign_in();
        }
    }

    // -----------------------------------------------------------------------
    // Navigation helpers
    // -----------------------------------------------------------------------

    fn sync_active_screens(&mut self) {
        let active = self.active_details_key();
        for (key, state) in self.details.iter_mut() {
            let is_active = active.as_ref() == Some(key);
            if is_active {
                state.offscreen = false;
            } else if !state.offscreen {
                for md in state.markdown.iter_mut().chain(state.notes_markdown.iter_mut()) {
                    md.release_image_data();
                }
                state.offscreen = true;
            }
        }
        match self.nav.current().clone() {
            Screen::Explore => self.explore.scroll_restore = true,
            Screen::Charts => self.charts.scroll_restore = true,
            Screen::Search => self.search.scroll_restore = true,
            Screen::Details(k) => {
                if let Some(s) = self.details.get_mut(&k) {
                    s.scroll_restore = true;
                }
            }
            Screen::Issues(_) => self.issues.scroll_restore = true,
            Screen::Pulls(_) => self.pulls.scroll_restore = true,
            Screen::DeveloperProfile { .. } => self.dev_profile.scroll_restore = true,
            Screen::Library => self.library.scroll_restore = true,
            Screen::Favourites => self.favourites_ui.scroll_restore = true,
            Screen::Starred => self.starred_ui.scroll_restore = true,
            Screen::Recent => self.recent_ui.scroll_restore = true,
            Screen::Tweaks => {}
            Screen::Account => self.account_scroll_restore = true,
        }
    }

    fn refresh_current(&mut self) {
        // A manual refresh/retry gives previously failed avatars another chance.
        self.images.retry_failed_avatars();
        match self.nav.current().clone() {
            Screen::Explore => self.load_explore_page(1),
            Screen::Charts => {
                let kind = self.charts.active_kind();
                let platform = self.browse_platform;
                self.load_chart(kind, platform, true);
            }
            Screen::Search => {
                if self.search.submitted.trim().chars().count() >= 2 {
                    self.search.items.clear();
                    self.search.page = 0;
                    self.search.has_more = false;
                    self.load_search_page(1);
                }
            }
            Screen::Details(key) => self.refresh_details(&key, true),
            Screen::Issues(key) => {
                if crate::starred::is_github_key(&key) {
                    if self.issues.repo.as_ref() != Some(&key) {
                        self.issues.reset_for(&key);
                    }
                    self.load_repo_pages_page(RepoPagesKind::Issues, key, 1);
                }
            }
            Screen::Pulls(key) => {
                if crate::starred::is_github_key(&key) {
                    if self.pulls.repo.as_ref() != Some(&key) {
                        self.pulls.reset_for(&key);
                    }
                    self.load_repo_pages_page(RepoPagesKind::Pulls, key, 1);
                }
            }
            Screen::DeveloperProfile { username } => {
                let username = normalize_username(&username).unwrap_or_else(|| self.dev_profile.username.clone());
                if !username.is_empty() {
                    self.load_dev_profile(&username);
                }
            }
            Screen::Library => {
                self.spawn_scan(ScanReason::Manual);
                self.request_cache_size();
                self.request_downloads_size();
            }
            Screen::Tweaks => {
                self.request_cache_size();
                self.request_downloads_size();
            }
            Screen::Favourites | Screen::Recent => {}
            Screen::Starred => self.refresh_starred(),
            Screen::Account => {
                if self.session.signed_in() && !self.session.expired {
                    self.fetch_profile();
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Action application
    // -----------------------------------------------------------------------

    fn apply_actions(&mut self, actions: Vec<Action>) {
        for action in actions {
            self.apply_action(action);
        }
    }

    fn apply_action(&mut self, action: Action) {
        match action {
            Action::Back => {
                if self.nav.back() {
                    self.sync_active_screens();
                }
            }
            Action::Forward => {
                if self.nav.forward() {
                    self.sync_active_screens();
                }
            }
            Action::SelectTop(screen) => {
                if *self.nav.current() != screen {
                    self.nav.select_top(screen);
                    self.sync_active_screens();
                    if self.nav.current() == &Screen::Library {
                        self.library.scroll_restore = true;
                    }
                }
            }
            Action::OpenTweaksSection(section) => {
                self.nav.select_top(Screen::Tweaks);
                self.tweaks.section = section;
                if section == TweaksSection::Storage {
                    self.request_cache_size();
                    self.request_downloads_size();
                }
                self.sync_active_screens();
            }
            Action::Refresh => self.refresh_current(),
            Action::Quit => self.quit_requested = true,
            Action::SetPlatform(platform) => {
                if platform == self.browse_platform {
                    return;
                }
                self.browse_platform = platform;
                self.settings.discovery_platforms = vec![platform];
                self.persist_settings();
                self.explore.reset();
                self.load_explore_page(1);
                if self.search.platform != platform {
                    self.search.platform = platform;
                    if self.search.searched && self.search.submitted.trim().chars().count() >= 2 {
                        self.search.items.clear();
                        self.search.page = 0;
                        self.search.has_more = false;
                        self.search.scroll = 0.0;
                        self.search.scroll_restore = true;
                        self.load_search_page(1);
                    }
                }
                if matches!(self.nav.current(), Screen::Charts) {
                    self.ensure_chart_loaded();
                }
            }
            Action::SetCategory(category) => {
                self.browse_category = category;
            }
            Action::OpenUrl(url) => self.open_external(&url),
            Action::CopyText(text) => self.pending_copy = Some(text),

            Action::ExploreRetry => {
                self.explore.error = None;
                self.images.retry_failed_avatars();
                self.load_explore_page(1);
            }
            Action::ExploreLoadMore => {
                let next = self.explore.page.saturating_add(1).max(2);
                self.load_explore_page(next);
            }

            Action::ChartsTab(tab) => {
                self.charts.tab = tab;
                self.charts.topic = None;
                self.charts.scroll = 0.0;
                self.charts.scroll_restore = true;
                self.ensure_chart_loaded();
            }
            Action::ChartsTopic(topic) => {
                self.charts.topic = topic;
                self.charts.scroll = 0.0;
                self.charts.scroll_restore = true;
                self.ensure_chart_loaded();
            }
            Action::ChartsRetry => {
                let kind = self.charts.active_kind();
                let platform = self.browse_platform;
                if let Some(slot) = self.charts.slots.get_mut(&(kind, platform)) {
                    slot.error = None;
                }
                self.images.retry_failed_avatars();
                self.load_chart(kind, platform, true);
            }

            Action::SearchSubmit => {
                let q = self.search.query.trim().to_string();
                if q.chars().count() < 2 {
                    self.toast(tr("search_too_short"), ToastTone::Warning);
                } else {
                    self.start_search(q);
                }
            }
            Action::SearchLoadMore => {
                let next = self.search.page.saturating_add(1).max(2);
                self.load_search_page(next);
            }
            Action::SearchRetry => {
                self.images.retry_failed_avatars();
                if self.search.submitted.trim().chars().count() >= 2 {
                    self.load_search_page(1);
                } else {
                    self.apply_action(Action::SearchSubmit);
                }
            }
            Action::SearchRun(query) => self.start_search(query),
            Action::SearchRemoveHistory(query) => self.remove_history(query),
            Action::SearchClearHistory => self.clear_history(),
            Action::SearchPlatform(platform) => {
                self.search.platform = platform;
                if !is_forge_source(&self.search.source)
                    && self.search.searched
                    && self.search.submitted.trim().chars().count() >= 2
                {
                    self.search.items.clear();
                    self.search.page = 0;
                    self.search.has_more = false;
                    self.load_search_page(1);
                }
            }
            Action::SearchSort(sort) => {
                self.search.sort = sort;
                if !is_forge_source(&self.search.source)
                    && self.search.searched
                    && self.search.submitted.trim().chars().count() >= 2
                {
                    self.search.items.clear();
                    self.search.page = 0;
                    self.search.has_more = false;
                    self.load_search_page(1);
                }
            }
            Action::SearchSource(host) => self.set_search_source(host),

            Action::OpenDetails(key) => self.open_details(key),
            Action::ToggleFavourite(repo) => self.toggle_favourite(repo),
            Action::RemoveFavourite(repo_id) => self.remove_favourite(repo_id),
            Action::RemoveRecent(repo_id) => self.remove_recent(repo_id),
            Action::ClearRecentConfirm => self.dialog_request = Some(DialogKind::ClearRecent),

            // ---- starred
            Action::ToggleStarred(repo) => self.toggle_starred(repo),
            Action::RemoveStarred(key) => self.remove_starred(key),
            Action::StarredSort(sort) => self.starred_ui.sort = sort,
            Action::StarredImport => self.import_github_stars(),

            Action::DetailsRetry => {
                if let Some(key) = self.active_details_key() {
                    self.images.retry_failed_avatars();
                    self.spawn_details_requests(&key, self.details_branch(&key), false);
                }
            }
            Action::DetailsPickRelease(id) => {
                if let Some(state) = self.active_details_mut() {
                    state.selected_release = Some(id);
                    state.selected_asset = None;
                    state.notes_expanded = false;
                }
            }
            Action::DetailsPickAsset(id) => {
                if let Some(state) = self.active_details_mut() {
                    state.selected_asset = Some(id);
                }
            }
            Action::DetailsChannel(channel) => {
                if let Some(state) = self.active_details_mut() {
                    state.channel = channel;
                    state.selected_asset = None;
                }
            }
            Action::DetailsExpandNotes(expanded) => {
                if let Some(state) = self.active_details_mut() {
                    state.notes_expanded = expanded;
                }
            }
            Action::DetailsToggleReadmeTranslation => self.toggle_readme_translation(),
            Action::DetailsToggleNotesTranslation => self.toggle_notes_translation(),
            Action::DetailsAnchorMissing => self.toast(tr("readme_anchor_missing"), ToastTone::Info),
            Action::DetailsInstall => self.install_selected(),
            Action::DetailsOpen => self.open_selected(),
            Action::DetailsUninstallRequest => {
                if let Some(key) = self.active_details_key() {
                    let name = self
                        .details
                        .get(&key)
                        .and_then(|s| s.summary.as_ref())
                        .map(|s| s.display_title().to_string())
                        .unwrap_or_else(|| key.name.clone());
                    self.dialog_request = Some(DialogKind::UninstallRepo { key, app_name: name });
                }
            }
            Action::DetailsCancelTask => {
                if let Some(key) = self.active_details_key() {
                    self.cancel_task(&key);
                }
            }

            // ---- Wave 5: repo pages, developer profile, hidden repositories
            Action::OpenRepoIssues(key) => self.open_repo_pages(RepoPagesKind::Issues, key),
            Action::OpenRepoPulls(key) => self.open_repo_pages(RepoPagesKind::Pulls, key),
            Action::RepoPagesFilter(kind, filter) => self.repo_pages_filter(kind, filter),
            Action::RepoPagesRetry(kind) => self.repo_pages_retry(kind),
            Action::RepoPagesLoadMore(kind) => self.repo_pages_load_more(kind),
            Action::OpenDeveloperProfile(username) => self.open_developer_profile(&username),
            Action::DevProfileRetry => self.retry_dev_profile(),
            Action::DevProfileLoadMore => self.load_more_dev_profile_repos(),
            Action::HideRepoRequest(key) => {
                let app_name = self
                    .summary_in_caches(&key)
                    .map(|s| s.display_title().to_string())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| key.name.clone());
                self.dialog_request = Some(DialogKind::HideRepo { key, app_name });
            }
            Action::UnhideRepo(repo_id) => self.unhide_repo(repo_id),
            Action::UnhideAllRepos => self.unhide_all_repos(),

            Action::LibraryCheckUpdates => self.check_updates(),
            Action::LibraryUpdateAll => {
                let ids: Vec<String> = self
                    .records
                    .iter()
                    .filter(|r| r.update_available && r.latest_asset_url.as_deref().is_some_and(|u| !u.trim().is_empty()))
                    .map(|r| r.id.clone())
                    .collect();
                for id in ids {
                    self.start_record_update(&id);
                }
            }
            Action::LibraryOpen(record_id) => {
                let app = self.record_by_id(&record_id).and_then(|rec| self.app_for_record(rec));
                match app.map(|app| launch_app(&app)) {
                    Some(Ok(())) => {}
                    _ => {
                        self.toast(tr("toast_open_failed"), ToastTone::Danger);
                        self.spawn_scan(ScanReason::Manual);
                    }
                }
            }
            Action::LibraryUninstall(record_id) => {
                if let Some(rec) = self.record_by_id(&record_id) {
                    let app_name = rec.app_name.clone();
                    self.dialog_request = Some(DialogKind::UninstallRecord { record_id, app_name });
                }
            }
            Action::LibraryDetails(record_id) => {
                if let Some(rec) = self.record_by_id(&record_id).cloned() {
                    let key = RepoKey::new(rec.repo_owner.clone(), rec.repo_name.clone(), rec.source_host.clone());
                    self.open_details(key);
                }
            }
            Action::LibraryUpdate(record_id) => self.start_record_update(&record_id),
            Action::LibrarySort(sort) => self.library.sort = sort,
            Action::LibraryCancelTask(task_id) => self.cancel_task_by_id(task_id),

            Action::FavouritesSort(sort) => self.favourites_ui.sort = sort,

            Action::TweaksSection(section) => {
                self.tweaks.section = section;
                if section == TweaksSection::Storage {
                    self.request_cache_size();
                    self.request_downloads_size();
                }
            }
            Action::SettingsChanged => self.on_settings_changed(),
            Action::LanguageChanged(lang) => {
                i18n::set_lang(lang);
                self.settings.language = lang.tag().to_string();
                // The default translation target follows the UI language when none is stored.
                self.reset_readme_translations();
                self.needs_repaint = true;
                self.persist_settings();
            }
            Action::ProxyTest => self.proxy_test(),
            Action::ProxySave => self.proxy_save(),
            Action::MirrorSave => self.mirror_save(),
            Action::TranslationSave => self.translation_save(),
            Action::AddCustomHost => self.add_custom_host(),
            Action::RemoveCustomHost(host) => self.request_remove_custom_host(host),
            Action::SaveHostToken => self.save_host_token(),
            Action::DeleteHostTokenRequest(host) => self.dialog_request = Some(DialogKind::DeleteHostToken { host }),
            Action::RefreshHostTokens => self.refresh_host_tokens(),
            Action::ClearCacheRequest => self.dialog_request = Some(DialogKind::ClearCache),
            Action::RefreshSizes => {
                self.request_cache_size();
                self.request_downloads_size();
            }
            Action::OpenDownloadsFolder => {
                let dir = self.downloads_dir();
                let (tx, waker) = self.wake_handle();
                std::thread::spawn(move || {
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(e) = kormi_core::open_path_in_explorer(&dir) {
                        let _ = tx.send(BgMsg::StoreFailed(e));
                    }
                    if let Some(w) = waker {
                        w.wake();
                    }
                });
            }

            // ---- account / sign-in / profile
            Action::AuthTab(tab) => self.account.tab = tab,
            Action::AuthStartWeb => self.start_web_oauth(),
            Action::AuthCancelWeb => {
                self.account.web = WebAuthState::Idle;
                self.clear_pending_oauth();
                self.needs_repaint = true;
            }
            Action::AuthWebPasteSubmit => self.submit_pasted_callback(),
            Action::AuthStartDevice => self.start_device_flow(),
            Action::AuthDeviceCheckNow => {
                if let DeviceFlowState::Prompt(p) = &mut self.account.device {
                    p.request_check_now(now_ms());
                }
                self.needs_repaint = true;
            }
            Action::AuthDeviceCancel => {
                self.account.device = DeviceFlowState::Idle;
                self.needs_repaint = true;
            }
            Action::AuthPatSubmit => self.submit_pat(),
            Action::AccountRefresh => {
                if self.session.signed_in() {
                    self.fetch_profile();
                }
            }
            Action::AccountLoadMoreRepos => self.load_more_repos(),
            Action::AccountSignOutRequest => self.dialog_request = Some(DialogKind::SignOut),

            // ---- reviews
            Action::ReviewsSort(sort, key) => {
                if let Some(state) = self.details.get_mut(&key)
                    && state.reviews.sort != sort
                {
                    state.reviews.sort = sort;
                    self.load_reviews_first(&key);
                }
            }
            Action::ReviewsSetFilter(filter, key) => {
                if let Some(state) = self.details.get_mut(&key)
                    && state.reviews.rating_filter != filter
                {
                    state.reviews.rating_filter = filter;
                    self.load_reviews_first(&key);
                }
            }
            Action::ReviewsRetry(key) => self.load_reviews_first(&key),
            Action::ReviewsLoadMore(key) => self.load_more_reviews(&key),
            Action::ReviewsNewComposer(key, rating) => self.open_review_composer(key, rating),
            Action::ReviewsEditComposer(key) => self.edit_review_composer(key),
            Action::ReviewsSubmitComposer(key) => self.submit_review_composer(key),
            Action::ReviewsDeleteRequest(key) => {
                if !self.session.signed_in() || self.session.expired {
                    self.prompt_sign_in();
                } else if let Some(state) = self.details.get_mut(&key) {
                    state.reviews.delete_confirm = true;
                    state.reviews.deleting = false;
                    self.open_dialog_keys.push(DELETE_DIALOG);
                }
            }
            Action::ReviewsConfirmDelete(key) => self.confirm_delete_review(key),
            Action::ReviewsToggleExpanded(key, review_id) => {
                if let Some(state) = self.details.get_mut(&key) {
                    let set = &mut state.reviews.expanded;
                    if !set.remove(&review_id) {
                        set.insert(review_id);
                    }
                }
            }
            Action::ReviewsVote { key, review_id, value } => self.review_vote(key, review_id, value),
            Action::ReviewsReportOpen { key, review_id, author } => {
                self.open_report_dialog(key, review_id, author)
            }
            Action::ReviewsReportSubmit(key) => self.submit_review_report(key),
            Action::ReviewsGoToAccount => self.prompt_sign_in(),
        }
    }

    fn active_details_mut(&mut self) -> Option<&mut DetailsState> {
        let key = self.active_details_key()?;
        self.details.get_mut(&key)
    }

    fn details_branch(&self, key: &RepoKey) -> String {
        self.details
            .get(key)
            .map(|s| s.readme_branch.clone())
            .filter(|b| !b.trim().is_empty())
            .unwrap_or_else(|| "HEAD".to_string())
    }

    fn install_selected(&mut self) {
        let Some(key) = self.active_details_key() else { return };
        let Some(state) = self.details.get(&key) else { return };
        let arch = WindowsArch::current();
        let prefer_exe = self.settings.install.prefer_exe;
        let Some(release) = state.current_release(arch, prefer_exe) else { return };
        let Some(asset) = state.current_asset(release, arch, prefer_exe) else { return };
        if !is_installer_asset(asset) {
            return;
        }
        let tag = release.tag_name.clone();
        let asset = asset.clone();
        let summary = state.summary.clone();
        self.start_download(key, summary, tag, asset);
    }

    fn open_selected(&mut self) {
        let Some(key) = self.active_details_key() else { return };
        if let Some(app) = self.find_installed_for(&key) {
            if launch_app(&app).is_ok() {
                return;
            }
        }
        self.toast(tr("toast_open_failed"), ToastTone::Danger);
    }

    fn open_external(&mut self, url: &str) {
        let url = url.trim();
        if !(url.starts_with("https://") || url.starts_with("http://")) {
            self.toast(tr("link_not_supported"), ToastTone::Warning);
            return;
        }
        if let Err(e) = open_url(url) {
            self.toast(error_brief(&e), ToastTone::Danger);
        }
    }

    fn on_settings_changed(&mut self) {
        if self.settings.proxy != self.applied_proxy {
            if self.system_integration {
                if !self.apply_proxy_settings() {
                    return;
                }
            } else {
                let proxy_url = self.settings.proxy.to_url();
                if let Err(e) = self.client.set_proxy(proxy_url.as_deref()) {
                    self.toast(error_brief(&e), ToastTone::Danger);
                    return;
                }
                self.images.set_proxy(proxy_url);
            }
            self.applied_proxy = self.settings.proxy.clone();
        }
        self.resolved = ResolvedTheme::from_settings(&self.settings);
        self.theme_dirty = true;
        self.persist_settings();
    }

    /// Applies the current proxy settings to the client and image loader (resolving the Windows
    /// system proxy when `ProxyMode::System` is selected). Returns false when the proxy is invalid.
    fn apply_proxy_settings(&mut self) -> bool {
        if let Err(e) = self.client.apply_settings(&self.settings) {
            self.toast(error_brief(&e), ToastTone::Danger);
            return false;
        }
        self.images.set_proxy(self.client.config().proxy);
        true
    }

    fn mirror_save(&mut self) {
        match crate::state::mirror_settings_for(self.tweaks.mirror_choice, &self.tweaks.mirror_template) {
            Err(key) => self.tweaks.mirror_error = Some(key),
            Ok(mirror) => {
                self.tweaks.mirror_error = None;
                self.settings.mirror = mirror;
                self.persist_settings();
                self.toast(tr("tweaks_mirror_saved"), ToastTone::Success);
            }
        }
    }

    fn proxy_test(&mut self) {
        match self.tweaks.draft_proxy() {
            Err(key) => {
                self.tweaks.proxy_error = Some(key);
            }
            Ok(proxy) => {
                self.tweaks.proxy_error = None;
                let req = self.alloc_req();
                self.tweaks.proxy_testing = true;
                self.tweaks.proxy_test_req = req;
                let (tx, waker) = self.wake_handle();
                std::thread::spawn(move || {
                    let mut cfg = ClientConfig::default();
                    cfg.proxy = proxy.resolve().and_then(|p| p.to_url());
                    let result = match KormiClient::with_config(cfg) {
                        Err(e) => Err(e),
                        Ok(client) => {
                            let start = Instant::now();
                            match client.get_feed(DiscoveryPlatform::Windows, 1) {
                                Ok(_) => Ok(start.elapsed().as_millis() as u64),
                                Err(KormiError::Network(m)) => Err(KormiError::Network(m)),
                                Err(_) => Ok(start.elapsed().as_millis() as u64),
                            }
                        }
                    };
                    let _ = tx.send(BgMsg::ProxyTested { req, result });
                    if let Some(w) = waker {
                        w.wake();
                    }
                });
            }
        }
    }

    fn on_proxy_tested(&mut self, req: u64, result: Result<u64, KormiError>) {
        if req != self.tweaks.proxy_test_req {
            return;
        }
        self.tweaks.proxy_testing = false;
        match result {
            Ok(ms) => self.toast(tf("proxy_test_success", &[&ms.to_string()]), ToastTone::Success),
            Err(e) => self.toast(
                tf("toast_proxy_test_failed", &[&error_brief(&e)]),
                ToastTone::Danger,
            ),
        }
    }

    fn proxy_save(&mut self) {
        match self.tweaks.draft_proxy() {
            Err(key) => {
                self.tweaks.proxy_error = Some(key);
            }
            Ok(proxy) => {
                self.tweaks.proxy_error = None;
                let old = self.settings.proxy.clone();
                self.settings.proxy = proxy;
                let applied = if self.system_integration {
                    self.client.apply_settings(&self.settings).is_ok()
                } else {
                    self.client
                        .set_proxy(self.settings.proxy.to_url().as_deref())
                        .is_ok()
                };
                if !applied {
                    self.settings.proxy = old;
                    self.toast(tr("failed_to_save_proxy_settings"), ToastTone::Danger);
                    return;
                }
                let proxy_url = if self.system_integration {
                    self.client.config().proxy
                } else {
                    self.settings.proxy.to_url()
                };
                self.images.set_proxy(proxy_url);
                self.applied_proxy = self.settings.proxy.clone();
                self.persist_settings();
                self.toast(tr("proxy_saved"), ToastTone::Success);
                if self.system_integration {
                    self.refresh_system_proxy_info();
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Frame rendering
    // -----------------------------------------------------------------------

    fn screen_body(&mut self, ui: &mut Ui<'_>, ctx: &UiCtx, win_w: f32, actions: &mut Vec<Action>) {
        let screen = self.nav.current().clone();
        match screen {
            Screen::Explore => {
                if self.explore.req == 0 && !self.explore.loading && self.explore.error.is_none() && !self.explore.loaded {
                    self.load_explore_page(1);
                }
                ui_mod::explore::show(
                    ui,
                    ctx,
                    &mut self.explore,
                    self.browse_platform,
                    self.browse_category,
                    &self.settings,
                    &mut self.images,
                    &self.favourites,
                    &self.records,
                    actions,
                );
            }
            Screen::Charts => {
                self.ensure_chart_loaded();
                ui_mod::charts::show(
                    ui,
                    ctx,
                    &mut self.charts,
                    self.browse_platform,
                    &self.settings,
                    &mut self.images,
                    &self.favourites,
                    &self.records,
                    actions,
                );
            }
            Screen::Search => {
                ui_mod::search::show(
                    ui,
                    ctx,
                    &mut self.search,
                    &self.settings,
                    &mut self.images,
                    &self.favourites,
                    &self.records,
                    &self.history,
                    actions,
                );
            }
            Screen::Details(key) => {
                self.ensure_details_started(&key);
                self.ensure_reviews_started(&key);
                self.ensure_auto_translate(&key);
                let is_favourite = self.is_favourite(
                    self.details.get(&key).and_then(|s| s.summary.as_ref()).map(|s| s.id).unwrap_or(0),
                    &key,
                );
                let matched = self.find_installed_for(&key);
                let installed_version = self.installed_version_for(&key);
                let content_width = details_width(&self.settings, win_w);
                self.sync_details_notes_markdown(&key, content_width);
                let is_starred = crate::starred::find_starred(&self.starred, &key).is_some();
                let star_is_github = crate::starred::is_github_key(&key);
                let signed_in_effective = self.session.signed_in() && !self.session.expired;
                let star_syncs =
                    signed_in_effective && star_is_github && self.client.github_token().is_some();
                let translation_target = effective_target_lang(&self.settings.translation, i18n::lang());
                let translation_target_name = language_display_name(&translation_target).to_string();
                let is_hidden = self.is_key_hidden(&key);
                let env = DetailsEnv {
                    is_favourite,
                    installed_version: installed_version.as_deref(),
                    has_installed_app: matched.is_some(),
                    task: self.tasks.get(&key),
                    arch: WindowsArch::current(),
                    prefer_exe: self.settings.install.prefer_exe,
                    content_width,
                    scrollbar_enabled: self.settings.scrollbar_enabled,
                    signed_in: signed_in_effective,
                    session_expired: self.session.expired,
                    is_starred,
                    star_syncs,
                    star_is_github,
                    is_hidden,
                    translation_target: &translation_target,
                    translation_target_name: &translation_target_name,
                    translation_configured: self.settings.translation.is_provider_configured(),
                };
                if let Some(state) = self.details.get_mut(&key) {
                    ui_mod::details::show(ui, ctx, &key, state, &env, &mut self.images, actions);
                }
                if let Some(state) = self.details.get_mut(&key) {
                    if let Some(md) = state.markdown.as_mut() {
                        md.poll_images(&mut self.images);
                    }
                    if let Some(md) = state.notes_markdown.as_mut() {
                        md.poll_images(&mut self.images);
                    }
                }
            }
            Screen::Issues(key) => {
                self.ensure_repo_pages_started(RepoPagesKind::Issues, &key);
                let repo_url = self.repo_url_for_key(&key);
                ui_mod::issues::show(
                    ui,
                    ctx,
                    &key,
                    &repo_url,
                    &mut self.issues,
                    &self.settings,
                    &mut self.images,
                    actions,
                );
            }
            Screen::Pulls(key) => {
                self.ensure_repo_pages_started(RepoPagesKind::Pulls, &key);
                let repo_url = self.repo_url_for_key(&key);
                ui_mod::issues::show(
                    ui,
                    ctx,
                    &key,
                    &repo_url,
                    &mut self.pulls,
                    &self.settings,
                    &mut self.images,
                    actions,
                );
            }
            Screen::DeveloperProfile { username } => {
                let normalized = normalize_username(&username).unwrap_or_else(|| username.clone());
                self.ensure_dev_profile_started(&normalized);
                ui_mod::profile::show(
                    ui,
                    ctx,
                    &mut self.dev_profile,
                    &self.settings,
                    &mut self.images,
                    &self.favourites,
                    &self.records,
                    actions,
                );
            }
            Screen::Library => {
                let mut tasks: Vec<&DownloadTask> = self.tasks.values().collect();
                tasks.sort_by_key(|t| t.id);
                let updatable = self.records.iter().filter(|r| r.update_available).count();
                let total_records = self.records.len();
                let query = self.library.query.trim().to_lowercase();
                let mut rows: Vec<LibraryRow> = self
                    .records
                    .iter()
                    .filter(|rec| {
                        query.is_empty()
                            || rec.app_name.to_lowercase().contains(&query)
                            || rec.repo_owner.to_lowercase().contains(&query)
                            || rec.repo_name.to_lowercase().contains(&query)
                    })
                    .map(|rec| {
                        let app = self.app_for_record(rec);
                        let launchable = app.as_ref().is_some_and(|a| resolve_launch_exe(a).is_some());
                        let avatar_url = self.avatar_for_record(rec);
                        LibraryRow { record: rec.clone(), launchable, avatar_url }
                    })
                    .collect();
                match self.library.sort {
                    LibrarySort::UpdatesFirst => rows.sort_by(|a, b| {
                        b.record
                            .update_available
                            .cmp(&a.record.update_available)
                            .then_with(|| a.record.app_name.to_lowercase().cmp(&b.record.app_name.to_lowercase()))
                    }),
                    LibrarySort::RecentlyUpdated => rows.sort_by(|a, b| {
                        b.record
                            .last_updated_at
                            .max(b.record.last_checked_at)
                            .cmp(&a.record.last_updated_at.max(a.record.last_checked_at))
                    }),
                    LibrarySort::Name => {
                        rows.sort_by(|a, b| a.record.app_name.to_lowercase().cmp(&b.record.app_name.to_lowercase()))
                    }
                }
                let view = LibraryView { rows: &rows, tasks: &tasks, total_records, updatable };
                ui_mod::library::show(ui, ctx, &mut self.library, &view, &self.settings, &mut self.images, actions);
            }
            Screen::Favourites => {
                ui_mod::lists::favourites(
                    ui,
                    ctx,
                    &mut self.favourites_ui,
                    &self.favourites,
                    &self.settings,
                    &mut self.images,
                    actions,
                );
            }
            Screen::Starred => {
                let signed_in = self.session.signed_in() && !self.session.expired;
                ui_mod::starred::show(
                    ui,
                    ctx,
                    &mut self.starred_ui,
                    &self.starred,
                    signed_in,
                    &self.settings,
                    &mut self.images,
                    actions,
                );
            }
            Screen::Recent => {
                ui_mod::lists::recent(ui, ctx, &mut self.recent_ui, &self.recent, &self.settings, &mut self.images, actions);
            }
            Screen::Tweaks => {
                if self.tweaks.section == TweaksSection::Sources
                    && self.tweaks.host_tokens.is_none()
                    && !self.tweaks.host_tokens_loading
                    && self.tweaks.host_tokens_error.is_none()
                {
                    self.refresh_host_tokens();
                }
                let dir = self.downloads_dir();
                ui_mod::tweaks::show(
                    ui,
                    ctx,
                    &mut self.tweaks,
                    &mut self.settings,
                    i18n::lang(),
                    &dir,
                    actions,
                );
            }
            Screen::Account => {
                self.ensure_profile_fetch();
                let rate_limit = self.client.last_rate_limit();
                ui_mod::account::show(
                    ui,
                    ctx,
                    &self.session,
                    &mut self.account,
                    rate_limit.as_ref(),
                    &self.settings,
                    &mut self.images,
                    &self.favourites,
                    &self.records,
                    &mut self.account_scroll,
                    &mut self.account_scroll_restore,
                    actions,
                );
            }
        }
    }

    fn build_topbar(&self, current: &Screen, win_w: f32) -> TopBarOwned {
        let split = |title: String, accent: &str| -> (String, Option<String>) {
            if !accent.is_empty() && title.ends_with(accent) && title.len() > accent.len() {
                (title[..title.len() - accent.len()].trim_end().to_string(), Some(accent.to_string()))
            } else {
                (title, None)
            }
        };
        let mut bar = TopBarOwned {
            title: String::new(),
            accent: None,
            subtitle: None,
            can_back: self.nav.can_back(),
            can_forward: self.nav.can_forward(),
            show_refresh: true,
            refresh_blocked: None,
            refreshing: false,
        };
        match current {
            Screen::Explore => {
                let (t, a) = split(tr("feed_masthead_title").to_string(), tr("feed_masthead_title_accent"));
                bar.title = t;
                bar.accent = a;
                bar.subtitle = Some(tr("feed_masthead_subtitle").to_string());
                bar.refreshing = self.explore.loading && self.explore.loaded;
            }
            Screen::Charts => {
                let (t, a) = split(tr("home_masthead_title").to_string(), "Charts");
                bar.title = t;
                bar.accent = a;
                bar.subtitle = Some(tr("home_masthead_subtitle").to_string());
                bar.refreshing = self
                    .charts
                    .active_slot(self.browse_platform)
                    .is_some_and(|s| s.loading && s.loaded);
            }
            Screen::Search => {
                bar.title = tr("bottom_nav_search_title").to_string();
                bar.show_refresh = self.search.searched;
                bar.refreshing = self.search.loading && !self.search.items.is_empty();
            }
            Screen::Details(key) => {
                let state = self.details.get(key);
                bar.title = state
                    .and_then(|s| s.summary.as_ref())
                    .map(|s| s.display_title().to_string())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| key.name.clone());
                bar.subtitle = Some(key.slug());
                bar.refreshing = state.is_some_and(|s| s.repo_loading || s.rel_loading);
                if let Some(until) = state.and_then(|s| s.refresh_until) {
                    let now = Instant::now();
                    if now < until {
                        let secs = until.duration_since(now).as_secs() + 1;
                        bar.refresh_blocked = Some(tf("details_refresh_cooldown", &[&secs.to_string()]));
                    }
                }
            }
            Screen::Issues(key) => {
                bar.title = tr("repo_pages_issues_title").to_string();
                bar.subtitle = Some(key.slug());
                bar.refreshing = self.issues.loading;
            }
            Screen::Pulls(key) => {
                bar.title = tr("repo_pages_pulls_title").to_string();
                bar.subtitle = Some(key.slug());
                bar.refreshing = self.pulls.loading;
            }
            Screen::DeveloperProfile { username } => {
                let requested = normalize_username(username).unwrap_or_else(|| username.clone());
                let matches = !self.dev_profile.username.is_empty()
                    && cache_key(&self.dev_profile.username) == cache_key(&requested);
                if matches
                    && let Some(profile) = self.dev_profile.profile.as_ref()
                {
                    let name = profile.display_name().trim();
                    bar.title = if name.is_empty() {
                        self.dev_profile.display_login().to_string()
                    } else {
                        name.to_string()
                    };
                    bar.subtitle = Some(format!("@{}", self.dev_profile.display_login()));
                    bar.refreshing = self.dev_profile.loading || self.dev_profile.repos_loading;
                } else {
                    bar.title = requested.clone();
                    bar.subtitle = Some(format!("@{requested}"));
                    bar.refreshing = matches && (self.dev_profile.loading || self.dev_profile.repos_loading);
                }
            }
            Screen::Library => {
                bar.title = tr("bottom_nav_apps_title").to_string();
                bar.refreshing = self.library.scanning;
            }
            Screen::Favourites => {
                bar.title = tr("favourites").to_string();
                bar.show_refresh = false;
            }
            Screen::Starred => {
                bar.title = tr("starred_repositories").to_string();
                bar.refreshing = self.starred_ui.importing;
            }
            Screen::Recent => {
                bar.title = tr("recently_viewed").to_string();
                bar.show_refresh = false;
            }
            Screen::Tweaks => {
                bar.title = tr("tweaks_title").to_string();
                bar.show_refresh = false;
            }
            Screen::Account => {
                bar.title = tr("account_title").to_string();
                bar.show_refresh = self.session.signed_in() && !self.session.expired;
                bar.refreshing = self.session.profile_loading;
            }
        }
        let _ = win_w;
        bar
    }
}

/// Owned strings for a top bar (so `TopBar` can borrow them).
struct TopBarOwned {
    title: String,
    accent: Option<String>,
    subtitle: Option<String>,
    can_back: bool,
    can_forward: bool,
    show_refresh: bool,
    refresh_blocked: Option<String>,
    refreshing: bool,
}

impl TopBarOwned {
    fn borrowed(&self) -> TopBar<'_> {
        TopBar {
            title: &self.title,
            accent: self.accent.as_deref(),
            subtitle: self.subtitle.as_deref(),
            can_back: self.can_back,
            can_forward: self.can_forward,
            show_refresh: self.show_refresh,
            refresh_blocked: self.refresh_blocked.clone(),
            refreshing: self.refreshing,
        }
    }
}

// ---------------------------------------------------------------------------
// App impl
// ---------------------------------------------------------------------------

impl App for KormiApp {
    fn update(&mut self, app: &mut AppControl<'_>) {
        if app.windows().is_empty() {
            app.quit();
            return;
        }
        self.waker = Some(app.waker());
        self.images.set_waker(app.waker());
        if let Some(instance) = &self.instance {
            instance.wake_with(app.waker());
        }
        // Later launches of the app (e.g. `kormi-store.exe githubstore://repo/a/b`) arrive as
        // activations: route their deep link and bring the main window forward.
        let activations: Vec<(Vec<String>, Option<String>)> = self
            .instance
            .as_ref()
            .map(|instance| {
                instance
                    .activations()
                    .map(|a| {
                        (
                            a.args().iter().map(|arg| arg.to_string_lossy().into_owned()).collect::<Vec<String>>(),
                            a.activation_token().map(str::to_string),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.pump();
        self.ensure_started();
        self.sync_tray(app);
        for (args, token) in activations {
            if let Some(uri) = kormi_core::find_deep_link_arg(args.iter().map(String::as_str)) {
                self.handle_deep_link_uri(&uri);
            }
            app.focus_window_with_token(Window::MAIN, token.as_deref());
        }
        self.pump();
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        self.flush_prefs();
        true
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        let waker = ui.waker();
        self.waker = Some(waker.clone());
        self.images.set_waker(waker.clone());
        self.ensure_notifications(waker);
        if self.system_integration {
            self.track_window_state(ui);
        }
        if let Some(notifications) = &self.notifications {
            for _key in notifications.clicked() {
                ui.focus_window();
            }
        }
        self.pump();
        self.ensure_started();

        let cpui_theme = ui.theme();
        let palette: MangaPalette = self.resolved.active(cpui_theme.is_dark());
        let md_theme = MarkdownTheme::from_cpui(&cpui_theme);
        self.md_theme = md_theme;
        self.base_font = cpui_theme.font_size;
        let ctx = UiCtx { palette };

        let mut actions: Vec<Action> = Vec::new();

        // Global shortcuts.
        if ui.shortcut_pressed(Shortcut::command('f')) {
            if *self.nav.current() != Screen::Search {
                self.nav.select_top(Screen::Search);
                self.sync_active_screens();
            }
            self.search.focus_pending = true;
            self.needs_repaint = true;
        }
        if ui.back_pressed() {
            actions.push(Action::Back);
        }
        if ui.forward_pressed() {
            actions.push(Action::Forward);
        }
        let modal_open = self.dialog.is_some()
            || self
                .active_details_key()
                .and_then(|k| self.details.get(&k))
                .is_some_and(|s| {
                    s.reviews.composer.is_some() || s.reviews.report.is_some() || s.reviews.delete_confirm
                });
        if ui.key_pressed(Key::Escape) && self.nav.can_back() && !modal_open {
            actions.push(Action::Back);
        }
        if ui.key_pressed(Key::Backspace) && self.nav.can_back() && !modal_open {
            actions.push(Action::Back);
        }

        // Custom title/menu row: menus on the left, draggable empty space, and the window caption
        // buttons (minimize / maximize-restore / close) flush at the far right. The window itself
        // has no system title bar (`Options::decorations(false)`).
        let focused = ui.window_focused();
        let title_row = ui_mod::shell::title_row(ui, &ctx, focused, self.caption_close_hovered, |ui| {
            ui.menu(tr("menubar_file_menu")).children(|ui| {
                if ui.menu_item(tr("tweaks_title")).icon(cpui::IconName::Settings).clicked() {
                    actions.push(Action::SelectTop(Screen::Tweaks));
                }
                ui.menu_separator();
                if ui.menu_item(tr("menubar_file_quit")).icon(cpui::IconName::LogOut).clicked() {
                    actions.push(Action::Quit);
                }
            });
            ui.menu(tr("menubar_go_menu")).children(|ui| {
                if ui.menu_item(tr("bottom_nav_explore_title")).icon(cpui::IconName::Compass).clicked() {
                    actions.push(Action::SelectTop(Screen::Explore));
                }
                if ui.menu_item(tr("bottom_nav_top_charts_title")).icon(cpui::IconName::Award).clicked() {
                    actions.push(Action::SelectTop(Screen::Charts));
                }
                if ui.menu_item(tr("bottom_nav_search_title")).icon(cpui::IconName::Search).clicked() {
                    actions.push(Action::SelectTop(Screen::Search));
                }
                if ui.menu_item(tr("bottom_nav_apps_title")).icon(cpui::IconName::Package).clicked() {
                    actions.push(Action::SelectTop(Screen::Library));
                }
                ui.menu_separator();
                if ui.menu_item(tr("favourites")).icon(cpui::IconName::Heart).clicked() {
                    actions.push(Action::SelectTop(Screen::Favourites));
                }
                if ui.menu_item(tr("recently_viewed")).icon(cpui::IconName::History).clicked() {
                    actions.push(Action::SelectTop(Screen::Recent));
                }
            });
            ui.menu(tr("menubar_help_menu")).children(|ui| {
                if ui.menu_item(tr("menubar_help_about")).icon(cpui::IconName::Info).clicked() {
                    actions.push(Action::OpenTweaksSection(TweaksSection::About));
                }
                if ui.menu_item(tr("menubar_help_licenses")).icon(cpui::IconName::FileLicense).clicked() {
                    actions.push(Action::OpenTweaksSection(TweaksSection::About));
                }
                ui.menu_separator();
                if ui.menu_item(tr("menubar_help_feedback")).icon(cpui::IconName::Send).clicked() {
                    actions.push(Action::OpenUrl(account::FEEDBACK_URL.to_string()));
                }
                if ui.menu_item(tr("menubar_help_privacy")).icon(cpui::IconName::ShieldCheck).clicked() {
                    actions.push(Action::OpenUrl(account::PRIVACY_URL.to_string()));
                }
            });
        });
        if title_row.close_clicked {
            // Flush immediately as well as through `close_requested`, so the final prefs are on
            // disk even if the close request is handled after this frame (or in offscreen tests).
            self.flush_prefs();
        }
        if title_row.close_hovered != self.caption_close_hovered {
            self.caption_close_hovered = title_row.close_hovered;
            ui.request_repaint();
        }

        let (win_w, _win_h) = ui.window_size();
        let rail = win_w < 1140.0;
        let current = self.nav.current().clone();

        // Main layout: sidebar | ink edge | content (top bar + divider + screen body).
        ui.row().w_fill().h_fill().items_stretch().children(|ui| {
            ui_mod::shell::sidebar(
                ui,
                &ctx,
                rail,
                &self.nav,
                self.browse_platform,
                self.browse_category,
                &self.settings,
                i18n::lang(),
                &self.session,
                &mut self.images,
                &mut actions,
            );
            ui.container(Style::row().w(3.0).h_fill().bg(palette.outline));
            ui.column().w_fill().h_fill().bg(palette.background).children(|ui| {
                let owned = self.build_topbar(&current, win_w);
                topbar(ui, &ctx, &owned.borrowed(), &mut actions);
                ui.container(Style::row().w_fill().h(3.0).bg(palette.outline));
                self.screen_body(ui, &ctx, win_w, &mut actions);
            });
        });

        // Keep the Details refresh cooldown label counting down.
        if matches!(current, Screen::Details(_)) && self.details.values().any(|s| s.refresh_until.is_some_and(|u| u > Instant::now())) {
            ui.request_repaint_after(Duration::from_millis(300));
        }

        // Apply intents collected while declaring the frame.
        self.apply_actions(actions);

        // Sign-in timers (web watchdog, device polling) and automatic profile refresh.
        self.drive_sign_in_timers(ui, &current);

        // Clipboard copy requested by Markdown code blocks.
        if let Some(text) = self.pending_copy.take() {
            if text.is_empty() {
                self.toast(tr("toast_copy_failed"), ToastTone::Danger);
            } else {
                ui.copy_text(text);
                self.toast(tr("toast_copied"), ToastTone::Info);
            }
        }

        // Dialogs opened / closed by actions and background results.
        for key in std::mem::take(&mut self.open_dialog_keys) {
            ui.open_dialog(key);
        }
        for key in std::mem::take(&mut self.close_dialog_keys) {
            ui.close_dialog(key);
        }

        // Review dialogs for the Details page currently on screen.
        if let Some(key) = self.active_details_key() {
            let mut dialog_actions: Vec<Action> = Vec::new();
            if let Some(state) = self.details.get_mut(&key) {
                ui_mod::reviews::dialogs(ui, &ctx, &key, state, &mut dialog_actions);
            }
            if !dialog_actions.is_empty() {
                self.apply_actions(dialog_actions);
            }
            for key in std::mem::take(&mut self.close_dialog_keys) {
                ui.close_dialog(key);
            }
        }

        // Confirmation dialogs.
        if let Some(kind) = self.dialog_request.take() {
            self.dialog = Some(kind);
            ui.open_dialog(DIALOG_KEY);
        }
        if let Some(kind) = self.dialog.clone() {
            let (title, desc, confirm_label, danger) = match &kind {
                DialogKind::UninstallRepo { app_name, .. } | DialogKind::UninstallRecord { app_name, .. } => (
                    tr("confirm_uninstall_title").to_string(),
                    tf("confirm_uninstall_message", &[app_name]),
                    tr("uninstall").to_string(),
                    true,
                ),
                DialogKind::ClearCache => (
                    tr("cache_confirm_title").to_string(),
                    tr("cache_confirm_body").to_string(),
                    tr("tweaks_storage_clear_cache").to_string(),
                    true,
                ),
                DialogKind::ClearRecent => (
                    tr("tweaks_privacy_clear_viewed_dialog_title").to_string(),
                    tr("tweaks_privacy_clear_viewed_dialog_body").to_string(),
                    tr("tweaks_privacy_clear_viewed_dialog_confirm").to_string(),
                    false,
                ),
                DialogKind::SignOut => (
                    tr("account_sign_out_title").to_string(),
                    format!("{}\n{}", tr("logout_confirmation"), tr("logout_revocation_note")),
                    tr("logout").to_string(),
                    true,
                ),
                DialogKind::HideRepo { app_name, .. } => (
                    tr("hide_repository_confirm_title").to_string(),
                    tf("hide_repository_confirm_body", &[app_name]),
                    tr("hide_repository").to_string(),
                    false,
                ),
                DialogKind::DeleteHostToken { host } => {
                    let label = source_label(host);
                    (
                        tf("host_tokens_delete_title", &[&label]),
                        tf("host_tokens_delete_body", &[&label]),
                        tr("host_tokens_action_delete").to_string(),
                        true,
                    )
                }
                DialogKind::RemoveCustomSource { host } => (
                    tf("sources_remove_host_title", &[host]),
                    tr("sources_remove_host_body").to_string(),
                    tr("sources_remove_host_action").to_string(),
                    true,
                ),
            };
            let dialog = ui
                .alert_dialog(DIALOG_KEY, &title)
                .description(&desc)
                .cancel(tr("cancel"))
                .confirm(&confirm_label);
            let dialog = if danger { dialog.danger() } else { dialog };
            let confirmed = dialog.confirmed();
            if confirmed {
                self.dialog = None;
                self.confirm_dialog(kind);
            } else if ui.dialog_dismissed(DIALOG_KEY) {
                self.dialog = None;
            }
        }

        // Theme changes take effect on a rebuild of this same frame.
        if self.theme_dirty {
            self.theme_dirty = false;
            let (light, dark) = self.resolved.cpui_themes();
            ui.set_themes(light, dark);
            ui.set_appearance(self.resolved.appearance);
        }
        if std::mem::take(&mut self.needs_repaint) {
            ui.request_repaint();
        }
        if self.quit_requested {
            self.flush_prefs();
            ui.quit();
        }

        // Toasts queued by handlers and message processing.
        for toast in std::mem::take(&mut self.toasts) {
            let t = ui.toast(&toast.text);
            match toast.tone {
                ToastTone::Info => t,
                ToastTone::Success => t.success(),
                ToastTone::Warning => t.warning(),
                ToastTone::Danger => t.danger(),
            };
        }
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if tag != README_TAG && tag != NOTES_TAG {
            return;
        }
        let Some(key) = self.active_details_key() else { return };
        let md_theme = self.md_theme;
        if tag == NOTES_TAG {
            // The notes area height is measured from `ui`; paint only draws the laid-out view.
            if let Some(state) = self.details.get_mut(&key)
                && let Some(view) = state.notes_markdown.as_mut()
            {
                view.draw(frame, rect, &md_theme, NOTES_BASE_FONT);
            }
            return;
        }
        let base = self.base_font;
        let mut new_height: Option<f32> = None;
        if let Some(state) = self.details.get_mut(&key)
            && let Some(view) = state.markdown.as_mut()
        {
            let total = view.draw(frame, rect, &md_theme, base);
            if (total - state.md_area_height).abs() > 0.5 {
                state.md_area_height = total;
                new_height = Some(total);
            }
        }
        if new_height.is_some()
            && let Some(waker) = &self.waker
        {
            waker.wake();
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Pages GitHub's `/user/starred` for the import action (capped at `STARRED_IMPORT_MAX_PAGES`
/// pages of `STARRED_IMPORT_PER_PAGE`); continues past short pages and stops at the first empty
/// page, keeping the entries fetched so far if a later page fails.
fn fetch_starred_import(client: &KormiClient) -> Result<StarredImportBatch, KormiError> {
    let mut entries = Vec::new();
    let mut capped = false;
    let mut partial_error: Option<KormiError> = None;
    for page in 1..=STARRED_IMPORT_MAX_PAGES {
        match client.list_own_starred(page, STARRED_IMPORT_PER_PAGE) {
            Ok(list) => {
                let empty = list.is_empty();
                entries.extend(list);
                if empty {
                    break;
                }
                if page == STARRED_IMPORT_MAX_PAGES {
                    capped = true;
                }
            }
            Err(e) => {
                if page == 1 {
                    return Err(e);
                }
                partial_error = Some(e);
                break;
            }
        }
    }
    Ok(StarredImportBatch { entries, capped, partial_error })
}

/// Removes duplicate starred entries, keeping the first occurrence.
fn dedupe_starred(items: &mut Vec<StarredRepository>) {
    let mut seen: Vec<StarredRepository> = Vec::with_capacity(items.len());
    items.retain(|item| {
        if seen.iter().any(|s| crate::starred::same_repo(s, item)) {
            false
        } else {
            seen.push(item.clone());
            true
        }
    });
}

fn dedupe_repos(items: &mut Vec<RepoSummary>) {
    let mut seen = std::collections::HashSet::new();
    items.retain(|repo| {
        if repo.id != 0 {
            seen.insert(repo.id)
        } else {
            seen.insert(fnv_repo_key(repo))
        }
    });
}

fn fnv_repo_key(repo: &RepoSummary) -> i64 {
    let text = format!(
        "{}/{}/{}",
        repo.owner.login.to_ascii_lowercase(),
        repo.name.to_ascii_lowercase(),
        repo.source_host.as_deref().unwrap_or("")
    );
    ((crate::util::fnv1a64(text.as_bytes()) >> 1) as i64).max(1)
}

/// Minimal summary for a repository key whose full summary is not cached yet (used to compute
/// hidden-repository ids and fallback web links).
fn stub_summary_for_key(key: &RepoKey) -> RepoSummary {
    RepoSummary {
        name: key.name.clone(),
        full_name: key.slug(),
        owner: RepoOwner { login: key.owner.clone(), ..Default::default() },
        source_host: key.source_host.clone(),
        ..Default::default()
    }
}

fn platform_from_settings(settings: &Settings) -> DiscoveryPlatform {
    if settings.discovery_platforms.len() == 1 {
        settings.discovery_platforms[0]
    } else {
        DiscoveryPlatform::All
    }
}

fn details_width(settings: &Settings, win_w: f32) -> f32 {
    let frac = match settings.content_width {
        kormi_core::ContentWidth::Compact => 0.55,
        kormi_core::ContentWidth::Wide => 0.75,
        kormi_core::ContentWidth::ExtraWide => 0.95,
    };
    (win_w * frac).clamp(520.0, 1400.0)
}

fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

fn dir_size(dir: &Path) -> u64 {
    fn walk(dir: &Path) -> u64 {
        let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
        let mut total = 0u64;
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                total = total.saturating_add(walk(&entry.path()));
            } else {
                total = total.saturating_add(meta.len());
            }
        }
        total
    }
    if !dir.is_dir() { 0 } else { walk(dir) }
}

fn same_record(a: &InstalledAppRecord, b: &InstalledAppRecord) -> bool {
    a.id == b.id
        || (a.repo_id == b.repo_id && a.repo_id != 0 && a.repo_name.eq_ignore_ascii_case(&b.repo_name))
        || (a.repo_owner.eq_ignore_ascii_case(&b.repo_owner)
            && a.repo_name.eq_ignore_ascii_case(&b.repo_name)
            && normalize_host_opt(a.source_host.as_deref()) == normalize_host_opt(b.source_host.as_deref()))
}

fn same_repo_key(rec: &InstalledAppRecord, key: &RepoKey) -> bool {
    rec.repo_owner.eq_ignore_ascii_case(&key.owner)
        && rec.repo_name.eq_ignore_ascii_case(&key.name)
        && normalize_host_opt(rec.source_host.as_deref()) == normalize_host_opt(key.source_host.as_deref())
}

/// Minimal [`RepoSummary`] for matching a tracked record against the registry.
fn summary_from_record(rec: &InstalledAppRecord) -> RepoSummary {
    let host = rec.source_host.clone().unwrap_or_else(|| "github.com".to_string());
    RepoSummary {
        id: rec.repo_id,
        name: rec.repo_name.clone(),
        full_name: format!("{}/{}", rec.repo_owner, rec.repo_name),
        owner: RepoOwner { login: rec.repo_owner.clone(), ..Default::default() },
        html_url: format!("https://{host}/{}/{}", rec.repo_owner, rec.repo_name),
        source_host: rec.source_host.clone(),
        ..Default::default()
    }
}

/// Finds the registry app for a tracked record (registry key first, then name matching).
fn installed_app_for_record(rec: &InstalledAppRecord, installed: &[InstalledApp]) -> Option<InstalledApp> {
    if let Some(key) = rec.registry_key.as_deref()
        && let Some(app) = installed.iter().find(|a| a.registry_key.eq_ignore_ascii_case(key))
    {
        return Some(app.clone());
    }
    let summary = summary_from_record(rec);
    if let Some(app) = match_installed(&summary, installed) {
        return Some(app.clone());
    }
    // Fallback for installers whose registry display name differs from the repo name: compare
    // the normalized app name captured when the install was recorded.
    let wanted = kormi_core::windows::normalize_app_name(&rec.app_name);
    if wanted.len() >= 3
        && let Some(app) = installed.iter().find(|a| {
            let n = kormi_core::windows::normalize_app_name(&a.name);
            !n.is_empty() && (n == wanted || n.contains(&wanted) || wanted.contains(&n) && n.len() >= 4)
        })
    {
        return Some(app.clone());
    }
    None
}

/// Placeholder so `MangaPaper` import is used on all feature combinations.
#[allow(dead_code)]
fn _paper_name(paper: MangaPaper) -> &'static str {
    match paper {
        MangaPaper::Day => "day",
        MangaPaper::Night => "night",
        MangaPaper::Nord => "nord",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_from_settings_uses_single_selection() {
        let mut s = Settings::default();
        assert_eq!(platform_from_settings(&s), DiscoveryPlatform::Windows);
        s.discovery_platforms = vec![DiscoveryPlatform::All];
        assert_eq!(platform_from_settings(&s), DiscoveryPlatform::All);
        s.discovery_platforms = vec![DiscoveryPlatform::Windows, DiscoveryPlatform::Linux];
        assert_eq!(platform_from_settings(&s), DiscoveryPlatform::All);
        s.discovery_platforms.clear();
        assert_eq!(platform_from_settings(&s), DiscoveryPlatform::All);
    }

    #[test]
    fn details_width_follows_content_width_setting() {
        let mut s = Settings::default();
        s.content_width = kormi_core::ContentWidth::Compact;
        let compact = details_width(&s, 1180.0);
        assert!((compact - 649.0).abs() < 0.01);
        s.content_width = kormi_core::ContentWidth::Wide;
        let wide = details_width(&s, 1180.0);
        assert!((wide - 885.0).abs() < 0.01);
        s.content_width = kormi_core::ContentWidth::ExtraWide;
        assert!((details_width(&s, 1180.0) - 1121.0).abs() < 0.01);
        // Clamped on narrow and huge windows.
        assert_eq!(details_width(&s, 400.0), 520.0);
        assert_eq!(details_width(&s, 4000.0), 1400.0);
    }

    #[test]
    fn record_matching_and_stub_summary() {
        let mut rec = InstalledAppRecord::new_for_repo(
            &RepoSummary { id: 7, name: "SuperApp".into(), full_name: "acme/SuperApp".into(), owner: RepoOwner { login: "acme".into(), ..Default::default() }, ..Default::default() },
            "SuperApp",
            "1.2.3",
            1000,
        );
        let installed = vec![InstalledApp {
            name: "SuperApp".into(),
            publisher: Some("Acme".into()),
            version: Some("1.2.3".into()),
            registry_key: "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\SuperApp".into(),
            ..Default::default()
        }];
        let key = RepoKey::new("acme", "SuperApp", None);
        assert!(same_repo_key(&rec, &key));
        assert!(same_repo_key(&rec, &RepoKey::new("ACME", "superapp", Some("github.com".into()))));
        assert!(!same_repo_key(&rec, &RepoKey::new("acme", "other", None)));
        let stub = summary_from_record(&rec);
        assert_eq!(stub.name, "SuperApp");
        assert_eq!(stub.owner.login, "acme");
        assert_eq!(stub.html_url, "https://github.com/acme/SuperApp");
        // Found through match_installed even before registry_key is recorded.
        let found = installed_app_for_record(&rec, &installed).expect("matched by name");
        assert_eq!(found.version.as_deref(), Some("1.2.3"));
        rec.registry_key = Some("missing-key".into());
        // A wrong registry key falls back to name matching.
        assert!(installed_app_for_record(&rec, &installed).is_some());
        rec.registry_key = Some(installed[0].registry_key.clone());
        assert_eq!(installed_app_for_record(&rec, &installed).unwrap().registry_key, installed[0].registry_key);
        assert!(installed_app_for_record(&rec, &[]).is_none());
    }

    #[test]
    fn dedupe_keeps_first_occurrence() {
        let repo = |id: i64, name: &str| RepoSummary { id, name: name.into(), ..Default::default() };
        let mut items = vec![repo(1, "a"), repo(2, "b"), repo(1, "a-again"), repo(0, "z"), repo(0, "z")];
        dedupe_repos(&mut items);
        let names: Vec<&str> = items.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b", "z"]);
    }

    #[test]
    fn uri_segments_are_encoded() {
        assert_eq!(encode_segment("owner"), "owner");
        assert_eq!(encode_segment("my repo"), "my%20repo");
        assert_eq!(encode_segment("docs/图.png"), "docs%2F%E5%9B%BE.png");
    }

    // -----------------------------------------------------------------------
    // Offscreen UI rendering tests (real CPUI Context + Offscreen target)
    // -----------------------------------------------------------------------

    use cpui::{Context, Offscreen};

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("kormi-store-tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn asset(id: i64, name: &str, size: u64) -> ReleaseAsset {
        ReleaseAsset {
            id,
            name: name.to_string(),
            browser_download_url: format!("https://example.test/{name}"),
            size,
            digest: Some(format!("sha256:{}", "ab".repeat(32))),
            ..Default::default()
        }
    }

    fn fake_release(id: i64, tag: &str, prerelease: bool, assets: Vec<ReleaseAsset>, body: &str) -> Release {
        Release {
            id,
            tag_name: tag.to_string(),
            name: Some(tag.to_string()),
            prerelease,
            published_at: Some("2026-12-01T10:00:00Z".to_string()),
            body: Some(body.to_string()),
            html_url: Some(format!("https://example.test/releases/{tag}")),
            assets,
            ..Default::default()
        }
    }

    fn fake_repo(id: i64, owner: &str, name: &str, desc: &str, stars: u32, downloads: u64) -> RepoSummary {
        RepoSummary {
            id,
            name: name.to_string(),
            full_name: format!("{owner}/{name}"),
            owner: RepoOwner { id, login: owner.to_string(), ..Default::default() },
            description: Some(desc.to_string()),
            default_branch: "main".to_string(),
            html_url: format!("https://github.com/{owner}/{name}"),
            stargazers_count: stars,
            forks_count: stars / 7,
            open_issues_count: stars / 30,
            language: Some("Rust".to_string()),
            topics: vec!["tools".to_string(), "windows".to_string()],
            latest_release_tag: Some("v1.4.2".to_string()),
            latest_release_date: Some("2026-12-10T08:00:00Z".to_string()),
            download_count: downloads,
            available_platforms: vec![DiscoveryPlatform::Windows, DiscoveryPlatform::Linux],
            license: Some(kormi_core::RepoLicense { spdx_id: Some("MIT".to_string()), name: None }),
            updated_at: Some("2026-12-12T09:30:00Z".to_string()),
            ..Default::default()
        }
    }

    fn seeded_items() -> Vec<RepoSummary> {
        vec![
            fake_repo(11, "zen", "focus-clock", "A pomodoro timer with Manga-panel stats and Windows widgets.", 12_400, 88_000),
            fake_repo(12, "inkwell", "note-forge", "Local-first Markdown notes with backlinks, tables and code fences.", 4_820, 21_300),
            fake_repo(13, "acme", "packet-peek", "Inspect network streams from the tray. Fast, square, keyboard-driven.", 980, 5_600),
            fake_repo(14, "lumen", "pixel-dock", "A tiny dock for Windows with paper themes and hard shadows.", 76_000, 1_250_000),
            fake_repo(15, "kumo", "kumo-reader", "RSS and Atom reader that syncs with Miniflux and FreshRSS.", 3_100, 9_400),
            fake_repo(16, "orbit", "manga-shelf", "Organise comics and manga volumes; exports CBZ collections.", 640, 2_100),
        ]
    }

    fn fake_issue(number: u32, state: &str, title: &str, login: &str) -> kormi_core::IssueSummary {
        kormi_core::IssueSummary {
            number,
            title: title.to_string(),
            state: state.to_string(),
            user_login: login.to_string(),
            user_avatar_url: None,
            comments: number % 7,
            created_at: "2026-12-10T08:00:00Z".to_string(),
            updated_at: None,
            html_url: format!("https://github.com/zen/focus-clock/issues/{number}"),
            is_pull_request: false,
            labels: if number % 2 == 0 {
                vec![
                    kormi_core::IssueLabel { name: "bug".into(), color: "d73a4a".into() },
                    kormi_core::IssueLabel { name: "help wanted".into(), color: "008672".into() },
                ]
            } else {
                vec![kormi_core::IssueLabel { name: "enhancement".into(), color: "a2eeef".into() }]
            },
        }
    }

    fn fake_pull(
        number: u32,
        state: &str,
        title: &str,
        draft: bool,
        merged_at: Option<&str>,
        login: &str,
    ) -> kormi_core::PullRequestSummary {
        kormi_core::PullRequestSummary {
            number,
            title: title.to_string(),
            state: state.to_string(),
            user_login: login.to_string(),
            user_avatar_url: None,
            comments: number % 5,
            is_draft: draft,
            merged_at: merged_at.map(str::to_string),
            created_at: "2026-12-11T08:00:00Z".to_string(),
            updated_at: None,
            html_url: format!("https://github.com/zen/focus-clock/pull/{number}"),
            labels: Vec::new(),
        }
    }

    fn fake_profile(login: &str, name: Option<&str>) -> kormi_core::UserProfile {
        kormi_core::UserProfile {
            id: 583231,
            login: login.to_string(),
            name: name.map(str::to_string),
            bio: Some("Mascot of GitHub. Building tools for developers.".into()),
            avatar_url: String::new(),
            html_url: format!("https://github.com/{login}"),
            followers: 18_400,
            following: 9,
            public_repos: 8,
            location: Some("San Francisco".into()),
            company: Some("@github".into()),
            blog: Some("octocat.example".into()),
            created_at: Some("2011-01-25T18:44:36Z".into()),
            account_type: Some("Organization".into()),
            ..Default::default()
        }
    }

    /// App with deterministic, pre-loaded state and no startup threads.
    fn seeded_app(name: &str) -> KormiApp {
        i18n::set_lang(Lang::En);
        let store = Store::open(temp_root(name)).expect("temp store");
        let mut app = KormiApp::new_with(store, false);
        app.started = true;
        app.library.startup_done = true;
        app.explore.loaded = true;
        app.explore.page = 1;
        app.explore.has_more = true;
        app.explore.items = seeded_items();
        app
    }

    fn seed_details(app: &mut KormiApp, key: &RepoKey) {
        let items = seeded_items();
        let repo = items[0].clone();
        let mut releases = vec![
            fake_release(
                202,
                "v2.0.0-beta.1",
                true,
                vec![asset(2021, "focus-clock_2.0.0-beta.1_x64.exe", 7_200_000)],
                "Beta channel preview.\n- New mini mode\n- Experimental tray stats",
            ),
            fake_release(
                201,
                "v1.4.2",
                false,
                vec![
                    asset(2011, "focus-clock_1.4.2_arm64.msi", 4_400_000),
                    asset(2012, "focus-clock_1.4.2_x64.msi", 4_800_000),
                    asset(2013, "focus-clock_1.4.2_x64.exe", 5_100_000),
                    asset(2014, "focus-clock_1.4.2_x64.zip", 5_300_000),
                ],
                "## Highlights\n\n- **Manga paper**: Day / Night / Nord\n- Hard-shadow card grid and category filters\n- README images now load asynchronously\n\n### Fixes\n\n- Tray icon no longer disappears after resume.\n- Reduced idle memory by keeping decoded images bounded.\n\n```rust\nfn main() {\n    println!(\"hello from focus-clock\");\n}\n```\n\n| Platform | Status |\n| --- | --- |\n| Windows | Stable |\n| Linux | Preview |\n\n> Tip: press Ctrl+F anywhere to jump to search.",
            ),
            fake_release(200, "v1.3.0", false, vec![asset(2001, "focus-clock_1.3.0_x64.msi", 4_500_000)], "Older stable release."),
        ];
        releases.truncate(3);
        let readme = "# Focus Clock\n\nA **pomodoro timer** for Windows with Manga-panel stats.\n\n## Features\n\n- 25/5 timer with auto-advance\n- Weekly focus charts\n- Square, inked UI\n\n## Install\n\n1. Pick a release above.\n2. Download the `.msi` or `.exe`.\n3. Run the installer and launch from **Library**.\n\n```rust\nlet focus = Clock::new(25, 5);\nassert_eq!(focus.state(), ClockState::Idle);\n```\n\n### Notes\n\n> Builds are signed and verified with SHA-256 when a digest is published.\n\n| Shortcut | Action |\n| --- | --- |\n| `Ctrl+F` | Search |\n| `Esc` | Go back |\n\n- [x] Windows x64 build\n- [x] Windows ARM64 build\n\n[Project website](https://example.test/focus-clock)\n";
        let doc = ReadmeDocument {
            path: "README.md".to_string(),
            content: readme.to_string(),
            download_url: None,
            from_backend: true,
        };
        let resolver = ImageResolver::for_repo(
            app.store.root().join("cache").join("images"),
            Some(format!("https://raw.githubusercontent.com/{}/{}/main", key.owner, key.name)),
            Some(format!("https://github.com/{}/{}/blob/main", key.owner, key.name)),
        );
        let mut state = DetailsState::new(Some(repo.clone()));
        state.started = true;
        state.recorded = true;
        state.releases = Some(releases);
        state.readme = Some(Some(doc));
        state.markdown = Some(MarkdownView::with_resolver(readme, resolver));
        state.repo_req = 1;
        state.rel_req = 2;
        state.readme_req = 3;
        // Reviews are seeded explicitly by tests that exercise them; never auto-fetch here.
        state.reviews.started = true;
        state.reviews.loaded_with_token = Some(false);
        app.details.insert(key.clone(), state);
        app.details_order.push(key.clone());
        app.nav.push(Screen::Details(key.clone()));
        app.sync_active_screens();
    }

    fn seeded_context(app: &KormiApp, dark: bool) -> Context {
        let theme = if dark {
            app.resolved.dark.cpui_theme()
        } else {
            app.resolved.light.cpui_theme()
        };
        let (light, dark_theme) = app.resolved.cpui_themes();
        let mut ctx = Context::new(theme);
        ctx.set_themes(light, dark_theme);
        ctx.set_appearance(if dark { cpui::Appearance::Dark } else { cpui::Appearance::Light });
        ctx
    }

    fn render(app: &mut KormiApp, ctx: &mut Context, target: &mut Offscreen, frames: usize) -> usize {
        let mut drawn = 0;
        for _ in 0..frames {
            let out = ctx.frame(target, app);
            if out.drawn {
                drawn += 1;
            }
        }
        drawn
    }

    /// Drives frames long enough for CPUI's theme color fade (2 × motion) to finish.
    fn settle_theme(app: &mut KormiApp, ctx: &mut Context, target: &mut Offscreen) {
        for _ in 0..8 {
            render(app, ctx, target, 1);
            std::thread::sleep(Duration::from_millis(70));
        }
        render(app, ctx, target, 2);
    }

    fn distinct_colors(target: &Offscreen) -> usize {
        let mut set = std::collections::HashSet::new();
        for &p in &target.snapshot().pixels {
            set.insert(p);
        }
        set.len()
    }

    #[test]
    fn renders_explore_shell_with_cards_offscreen() {
        let mut app = seeded_app("ui-explore");
        let mut target = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        let drawn = render(&mut app, &mut ctx, &mut target, 2);
        assert!(drawn >= 1, "explore frame must be drawn");
        assert!(distinct_colors(&target) > 40, "colors = {}", distinct_colors(&target));
        assert_eq!(*app.nav.current(), Screen::Explore);

        // Narrow window: sidebar collapses to the rail and the layout still renders.
        let mut narrow = Offscreen::new(900.0, 680.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, true);
        let dark_drawn = render(&mut app, &mut ctx, &mut narrow, 2);
        assert!(dark_drawn >= 1, "narrow dark frame must be drawn");
        assert!(distinct_colors(&narrow) > 40);
        // 900px < 1140px → rail mode must be active; the palette is the dark paper.
        assert!(app.resolved.active(true).dark);
    }

    #[test]
    fn renders_every_screen_and_tweaks_section_offscreen() {
        let mut app = seeded_app("ui-all-screens");
        let mut target = Offscreen::new(1240.0, 780.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);

        // Explore.
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Charts (pre-seeded slot, no network).
        for tab in [crate::state::ChartTab::Trending, crate::state::ChartTab::Releases, crate::state::ChartTab::Popular] {
            let kind = ChartKind::Category(tab.category());
            app.charts
                .slots
                .insert((kind, app.browse_platform), crate::state::ChartSlot { items: seeded_items(), loaded: true, ..Default::default() });
        }
        app.nav.select_top(Screen::Charts);
        app.sync_active_screens();
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.charts.topic = Some(kormi_core::TopicCategory::Privacy);
        app.charts
            .slots
            .insert((ChartKind::Topic(kormi_core::TopicCategory::Privacy), app.browse_platform), crate::state::ChartSlot { items: seeded_items(), loaded: true, ..Default::default() });
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);
        app.charts.topic = None;

        // Search: start state, results, history.
        app.nav.select_top(Screen::Search);
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);
        app.history = vec![
            SearchHistoryEntry { query: "markdown notes".into(), searched_at: 1 },
            SearchHistoryEntry { query: "pomodoro".into(), searched_at: 2 },
        ];
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);
        app.search.query = "focus".into();
        app.search.submitted = "focus".into();
        app.search.searched = true;
        app.search.items = seeded_items();
        app.search.total = Some(42);
        app.search.has_more = true;
        app.search.origin = Some(kormi_core::SearchOrigin::Backend);
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);

        // Details: the README is below the fold, so its custom area is only painted once scrolled
        // into view; the painted height then feeds back into the layout (height coupling).
        let key = RepoKey::new("zen", "focus-clock", None);
        app.nav = Nav::new();
        seed_details(&mut app, &key);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1, "details top renders");
        let before = app.details.get(&key).map(|s| s.md_area_height).unwrap_or(0.0);
        if let Some(state) = app.details.get_mut(&key) {
            state.scroll = 6000.0;
            state.scroll_restore = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 4) >= 1);
        let after = app.details.get(&key).map(|s| s.md_area_height).unwrap_or(0.0);
        assert!(after > before + 100.0, "README height coupled from paint: {before} -> {after}");
        assert!(app.details.get(&key).and_then(|s| s.markdown.as_ref()).is_some_and(|m| m.content_height > 100.0));
        // Back at the top the page still renders with the measured README height.
        if let Some(state) = app.details.get_mut(&key) {
            state.scroll = 0.0;
            state.scroll_restore = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Library: records with one pending install and one matched registry app.
        app.nav.select_top(Screen::Library);
        let repo = &app.explore.items[0];
        let mut rec = InstalledAppRecord::new_for_repo(repo, "Focus Clock", "1.3.0", 1_700_000_000_000);
        rec.update_available = true;
        rec.latest_version = Some("1.4.2".into());
        rec.latest_release_tag = Some("v1.4.2".into());
        rec.latest_asset_name = Some("focus-clock_1.4.2_x64.msi".into());
        rec.latest_asset_url = Some("https://example.test/focus-clock_1.4.2_x64.msi".into());
        rec.latest_asset_size = Some(4_800_000);
        rec.latest_asset_id = Some(2012);
        app.records = vec![rec, InstalledAppRecord::new_for_repo(&app.explore.items[1], "Note Forge", "0.9.0", 1_700_000_100_000)];
        app.installed = vec![InstalledApp {
            name: "Focus Clock".into(),
            publisher: Some("zen".into()),
            version: Some("1.3.0".into()),
            registry_key: "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\FocusClock".into(),
            ..Default::default()
        }];
        app.reconcile_records(false);
        app.library.last_checked = Some(now_ms() - 3_600_000);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        // Library with no records → empty state.
        app.records.clear();
        app.installed.clear();
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);

        // Favourites and Recent.
        app.nav.select_top(Screen::Favourites);
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);
        let fav = FavoriteRepo {
            repo_id: 11,
            repo_name: "focus-clock".into(),
            repo_owner: "zen".into(),
            repo_description: Some("A pomodoro timer with Manga-panel stats.".into()),
            primary_language: Some("Rust".into()),
            repo_url: "https://github.com/zen/focus-clock".into(),
            latest_version: Some("v1.4.2".into()),
            added_at: now_ms() - 2 * 86_400_000,
            ..Default::default()
        };
        app.favourites = vec![fav];
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);
        // Starred: empty, populated, importing and import error states.
        app.nav.select_top(Screen::Starred);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        let now = now_ms();
        app.starred = vec![
            StarredRepository::from_summary(&app.explore.items[0], Some(now - 3_600_000), now),
            StarredRepository::from_summary(&app.explore.items[1], Some(now - 86_400_000), now),
        ];
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.starred_ui.query = "focus".into();
        app.starred_ui.sort = crate::state::StarredSort::MostStars;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.starred_ui.query.clear();
        app.starred_ui.importing = true;
        app.starred_ui.import_error = Some("offline".into());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.starred_ui.importing = false;
        app.starred_ui.import_error = None;
        app.starred.clear();

        app.nav.select_top(Screen::Recent);
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);
        app.recent = vec![RecentlyViewed {
            repo_id: 11,
            owner: "zen".into(),
            name: "focus-clock".into(),
            full_name: "zen/focus-clock".into(),
            description: Some("A pomodoro timer with Manga-panel stats.".into()),
            avatar_url: String::new(),
            html_url: "https://github.com/zen/focus-clock".into(),
            language: Some("Rust".into()),
            stargazers_count: 12_400,
            viewed_at: now_ms() - 25 * 60_000,
        }];
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);

        // Tweaks: every section, light and dark.
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.cache_bytes = Some(18_400_000);
        app.tweaks.downloads_bytes = Some(53_000_000);
        app.tweaks.host_tokens = Some(Vec::new());
        for section in [
            TweaksSection::Appearance,
            TweaksSection::Language,
            TweaksSection::Translation,
            TweaksSection::Connectivity,
            TweaksSection::Sources,
            TweaksSection::Storage,
            TweaksSection::About,
        ] {
            app.tweaks.section = section;
            assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1, "tweaks section {section:?}");
        }
        // Connectivity with manual proxy fields visible.
        app.tweaks.section = TweaksSection::Connectivity;
        app.tweaks.proxy_mode = kormi_core::ProxyMode::Http;
        app.tweaks.proxy_host = "127.0.0.1".into();
        app.tweaks.proxy_port = "7890".into();
        assert!(render(&mut app, &mut ctx, &mut target, 1) >= 1);
        let mut dark_ctx = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark_ctx, &mut target, 2) >= 1);

        // A dialog on top of the app.
        app.dialog = Some(DialogKind::ClearCache);
        let mut light_ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut light_ctx, &mut target, 2) >= 1);
    }

    fn click_at(app: &mut KormiApp, ctx: &mut Context, target: &mut Offscreen, x: f32, y: f32) {
        ctx.input.pointer = Some((x, y));
        render(app, ctx, target, 2);
        ctx.input.pressed = true;
        render(app, ctx, target, 1);
        ctx.input.pressed = false;
        ctx.input.released = true;
        render(app, ctx, target, 1);
        ctx.input.released = false;
        render(app, ctx, target, 1);
    }

    #[test]
    fn clicking_sidebar_and_repo_card_works_offscreen() {
        let mut app = seeded_app("ui-clicks");
        let mut target = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        render(&mut app, &mut ctx, &mut target, 2);
        assert_eq!(*app.nav.current(), Screen::Explore);

        // Sidebar rows: Explore, Charts, Search, Library, Favourites, Starred, Recent, Tweaks.
        click_at(&mut app, &mut ctx, &mut target, 100.0, 240.0);
        assert_eq!(*app.nav.current(), Screen::Search, "clicking the Search nav row navigates");
        click_at(&mut app, &mut ctx, &mut target, 100.0, 284.0);
        assert_eq!(*app.nav.current(), Screen::Library, "clicking the Library nav row navigates");
        assert!(!app.nav.can_back(), "top-level switches reset the history stack");
        click_at(&mut app, &mut ctx, &mut target, 100.0, 372.0);
        assert_eq!(*app.nav.current(), Screen::Starred, "clicking the Starred nav row navigates");
        click_at(&mut app, &mut ctx, &mut target, 100.0, 152.0);
        assert_eq!(*app.nav.current(), Screen::Explore);

        // Platform rows: All, Android, Windows, macOS, Linux (shifted down by the Starred row).
        // Click Android, then back to Windows.
        click_at(&mut app, &mut ctx, &mut target, 100.0, 566.0);
        assert_eq!(app.browse_platform, DiscoveryPlatform::Android, "clicking a platform row switches the feed platform");
        click_at(&mut app, &mut ctx, &mut target, 100.0, 596.0);
        assert_eq!(app.browse_platform, DiscoveryPlatform::Windows);

        // Switching platforms resets the feed; put the seeded cards back for the click test.
        app.explore.items = seeded_items();
        app.explore.loaded = true;
        app.explore.loading = false;
        app.explore.has_more = true;
        // A repository card opens Details (the fake repo fails async; the route changes immediately).
        render(&mut app, &mut ctx, &mut target, 2);
        click_at(&mut app, &mut ctx, &mut target, 390.0, 205.0);
        match app.nav.current() {
            Screen::Details(key) => assert_eq!(key.slug(), "zen/focus-clock"),
            other => panic!("expected Details after clicking a card, got {other:?}"),
        }
        // Back button in the top bar returns to Explore.
        click_at(&mut app, &mut ctx, &mut target, 240.0, 66.0);
        assert_eq!(*app.nav.current(), Screen::Explore, "top-bar back button returns to Explore");
    }

    #[test]
    fn theme_switch_applies_during_runtime() {
        let mut app = seeded_app("theme-switch");
        let mut target = Offscreen::new(1000.0, 700.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        render(&mut app, &mut ctx, &mut target, 2);
        assert!(!ctx.theme().is_dark(), "starts on the Day paper");
        assert_eq!(ctx.theme().background, app.resolved.light.background);

        app.settings.theme_mode = kormi_core::ThemeMode::Dark;
        app.settings.manga_paper = kormi_core::MangaPaper::Night;
        app.settings.accent = kormi_core::Accent::Cobalt;
        app.on_settings_changed();
        settle_theme(&mut app, &mut ctx, &mut target);
        assert!(ctx.theme().is_dark(), "switching to Dark/Night makes the CPUI theme dark");
        assert_eq!(ctx.theme().background, app.resolved.dark.background);
        assert_eq!(ctx.theme().accent, app.resolved.dark.primary);
        assert_eq!(app.resolved.dark.accent_id, kormi_core::Accent::Cobalt);

        // Nord paper + Sun accent keeps the dark palette with the new colors.
        app.settings.manga_paper = kormi_core::MangaPaper::Nord;
        app.settings.accent = kormi_core::Accent::Sun;
        app.on_settings_changed();
        settle_theme(&mut app, &mut ctx, &mut target);
        assert!(ctx.theme().is_dark());
        assert_eq!(ctx.theme().background, app.resolved.dark.background);
        assert_eq!(app.resolved.dark.paper, kormi_core::MangaPaper::Nord);
        assert_eq!(app.resolved.dark.accent_id, kormi_core::Accent::Sun);
        // Light mode pins the Day paper.
        app.settings.theme_mode = kormi_core::ThemeMode::Light;
        app.on_settings_changed();
        settle_theme(&mut app, &mut ctx, &mut target);
        assert!(!ctx.theme().is_dark(), "Light mode pins the Day paper");
        assert_eq!(ctx.theme().accent, app.resolved.light.primary);
    }

    #[test]
    fn settings_round_trip_through_the_store_and_into_the_app() {
        let root = temp_root("settings-round-trip");
        let store = Store::open(&root).expect("store");
        let mut settings = Settings::default();
        settings.theme_mode = kormi_core::ThemeMode::Dark;
        settings.manga_paper = kormi_core::MangaPaper::Nord;
        settings.accent = kormi_core::Accent::Frost;
        settings.language = "zh-CN".into();
        settings.proxy = kormi_core::ProxySettings::socks("127.0.0.1", 1080);
        settings.discovery_platforms = vec![DiscoveryPlatform::Linux];
        settings.repo_grid_layout = false;
        settings.scrollbar_enabled = false;
        settings.content_width = kormi_core::ContentWidth::Wide;
        store.save_settings(&settings).expect("save settings");

        // A fresh Store handle at the same root reads the same settings.
        let reopened = Store::open(&root).expect("reopen");
        let loaded = reopened.load_settings();
        assert_eq!(loaded, settings);

        // The app applies them: theme, language, proxy, browse platform, tweaks draft.
        let app = KormiApp::new(reopened);
        assert_eq!(app.resolved.appearance, cpui::Appearance::Dark);
        assert_eq!(app.resolved.dark.paper, kormi_core::MangaPaper::Nord);
        assert_eq!(app.resolved.dark.accent_id, kormi_core::Accent::Frost);
        assert_eq!(i18n::lang(), Lang::ZhCn);
        assert_eq!(app.browse_platform, DiscoveryPlatform::Linux);
        assert_eq!(app.search.platform, DiscoveryPlatform::Linux);
        assert_eq!(app.client.config().proxy.as_deref(), Some("socks5://127.0.0.1:1080"));
        assert_eq!(app.images.proxy(), Some("socks5://127.0.0.1:1080"));
        assert_eq!(app.tweaks.proxy_mode, kormi_core::ProxyMode::Socks);
        assert_eq!(app.tweaks.proxy_host, "127.0.0.1");
        assert_eq!(app.tweaks.proxy_port, "1080");
        assert_eq!(app.tweaks.draft_proxy().unwrap(), settings.proxy);
        assert!(!app.settings.repo_grid_layout);
        assert_eq!(app.settings.content_width, kormi_core::ContentWidth::Wide);
        i18n::set_lang(Lang::En);
    }

    #[test]
    fn details_selection_actions_update_state_without_network() {
        let mut app = seeded_app("details-actions");
        let key = RepoKey::new("zen", "focus-clock", None);
        seed_details(&mut app, &key);
        // Pre-seeded release 201 (v1.4.2) is auto-selected with its MSI asset.
        {
            let state = app.details.get(&key).unwrap();
            let rel = state.current_release(WindowsArch::X64, false).unwrap();
            assert_eq!(rel.tag_name, "v1.4.2");
            let asset = state.current_asset(rel, WindowsArch::X64, false).unwrap();
            assert!(asset.name.ends_with(".msi"));
        }
        app.apply_action(Action::DetailsPickRelease(200));
        {
            let state = app.details.get(&key).unwrap();
            let rel = state.current_release(WindowsArch::X64, false).unwrap();
            assert_eq!(rel.tag_name, "v1.3.0");
        }
        // Clearing the explicit pick lets the channel auto-selection choose again.
        app.details.get_mut(&key).unwrap().selected_release = None;
        app.apply_action(Action::DetailsChannel(crate::state::Channel::PreRelease));
        {
            let state = app.details.get(&key).unwrap();
            let rel = state.current_release(WindowsArch::X64, false).unwrap();
            assert_eq!(rel.tag_name, "v2.0.0-beta.1", "pre-release channel shows the newest release with a Windows build");
        }
        app.apply_action(Action::DetailsChannel(crate::state::Channel::Stable));
        app.apply_action(Action::DetailsPickAsset(2013));
        {
            let state = app.details.get(&key).unwrap();
            let rel = state.current_release(WindowsArch::X64, false).unwrap();
            let asset = state.current_asset(rel, WindowsArch::X64, false).unwrap();
            assert_eq!(asset.name, "focus-clock_1.4.2_x64.exe");
        }
        app.apply_action(Action::DetailsExpandNotes(true));
        assert!(app.details.get(&key).unwrap().notes_expanded);
        // Proxy validation never touches the network.
        app.tweaks.proxy_mode = kormi_core::ProxyMode::Http;
        app.tweaks.proxy_host.clear();
        app.apply_action(Action::ProxySave);
        assert_eq!(app.tweaks.proxy_error, Some("proxy_host_required"));
    }

    // -----------------------------------------------------------------------
    // Wave 3 offscreen rendering tests (Account, reviews, dialogs, deep links)
    // -----------------------------------------------------------------------

    fn fake_user(login: &str) -> kormi_core::UserProfile {
        kormi_core::UserProfile {
            id: 42,
            login: login.to_string(),
            name: Some("Octo Cat".to_string()),
            bio: Some("Open-source tinkerer building small tools for Windows.".to_string()),
            html_url: format!("https://github.com/{login}"),
            followers: 128,
            following: 12,
            public_repos: 34,
            location: Some("Shanghai".to_string()),
            company: Some("Komi".to_string()),
            blog: Some("https://example.test".to_string()),
            ..Default::default()
        }
    }

    fn fake_review(id: &str, login: &str, rating: i32, score: i32, text: &str) -> Review {
        Review {
            id: id.to_string(),
            rating,
            text: Some(text.to_string()),
            version: Some("v1.4.2".into()),
            platform: Some("windows".into()),
            app_label: Some("Desktop".into()),
            author: kormi_core::ReviewAuthor { id: 7, login: login.to_string(), avatar_url: None },
            created_at: Some("2026-12-15T10:00:00Z".into()),
            updated_at: None,
            edited: false,
            score,
            hidden: false,
            reply: None,
        }
    }

    fn fake_summary() -> kormi_core::RatingSummary {
        let mut histogram = std::collections::BTreeMap::new();
        for (k, v) in [("1", 3u32), ("2", 4), ("3", 10), ("4", 30), ("5", 81)] {
            histogram.insert(k.to_string(), v);
        }
        kormi_core::RatingSummary { average: Some(4.3), count: 128, histogram }
    }

    /// Installs a signed-in identity on the shared client and session with no network/DPAPI call.
    fn set_signed_in(app: &mut KormiApp, login: &str) {
        app.client.set_github_token(Some("gho_test_token"));
        app.session.token_present = true;
        app.session.expired = false;
        app.session.login_hint = Some(login.to_string());
        app.session.user = Some(fake_user(login));
        app.session.profile_loading = false;
        app.session.profile_error = None;
    }

    /// Marks the Details page's reviews as loaded for the given identity so rendering never
    /// starts a background fetch.
    fn seed_reviews(app: &mut KormiApp, key: &RepoKey, signed_in: bool) {
        let state = app.details.get_mut(key).expect("details seeded");
        state.reviews = crate::reviews::ReviewsState {
            started: true,
            loaded_with_token: Some(signed_in),
            ..Default::default()
        };
    }

    #[test]
    fn renders_account_signed_out_flows_offscreen() {
        let mut app = seeded_app("ui-account-signed-out");
        app.nav.select_top(Screen::Account);
        app.sync_active_screens();
        let mut target = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);

        // Collapsed hero: Sign in with GitHub + Continue as Guest + More sign-in options.
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        assert!(distinct_colors(&target) > 30);
        assert!(!app.account.show_options);

        // Expanded panel with each tab: Browser, Device code, Access token.
        app.account.show_options = true;
        for tab in AuthTab::ALL {
            app.account.tab = tab;
            assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1, "tab {tab:?}");
        }

        // Browser tab: waiting (with a paste error), every failure kind, completing, starting.
        app.account.tab = AuthTab::Browser;
        let pending = PendingWebOAuth {
            state: "state-abc".into(),
            auth_url: "https://github.com/login/oauth/authorize?client_id=test&state=state-abc".into(),
            started_at_ms: now_ms(),
        };
        app.account.web = WebAuthState::Waiting {
            pending: pending.clone(),
            callback_input: "githubstore://auth?handoff=x&state=wrong".into(),
            paste_error: Some(AuthErrorKind::StateMismatch),
        };
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        for error in [
            AuthErrorKind::Denied,
            AuthErrorKind::Expired,
            AuthErrorKind::Watchdog,
            AuthErrorKind::Unreachable,
            AuthErrorKind::RateLimited,
            AuthErrorKind::Browser,
            AuthErrorKind::NoPending,
            AuthErrorKind::Generic,
        ] {
            app.account.web = WebAuthState::Failed { error };
            assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1, "web error {error:?}");
        }
        app.account.web = WebAuthState::Completing { state: "state-abc".into(), req: 9 };
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.account.web = WebAuthState::Starting { req: 8 };
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.account.web = WebAuthState::Idle;

        // Device flow: failed, prompt (quiet + polling/slow down), starting.
        app.account.tab = AuthTab::Device;
        app.account.device = DeviceFlowState::Failed { error: AuthErrorKind::Expired };
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        let start = kormi_core::DeviceStart {
            device_code: "dev-code".into(),
            user_code: "ABCD-1234".into(),
            verification_uri: "https://github.com/login/device".into(),
            verification_uri_complete: Some("https://github.com/login/device?user_code=ABCD-1234".into()),
            interval: 5,
            expires_in: 900,
        };
        let started = now_ms();
        let mut prompt = DevicePrompt::from_start(&start, started, false, 1);
        prompt.next_poll_at_ms = started + 600_000; // never due during the offscreen test
        app.account.device = DeviceFlowState::Prompt(prompt.clone());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        prompt.poll_inflight = true;
        prompt.slow_down = true;
        app.account.device = DeviceFlowState::Prompt(prompt.clone());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.account.device = DeviceFlowState::Starting { req: 3 };
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.account.device = DeviceFlowState::Idle;

        // Access token tab: local validation error + optimistic notice.
        app.account.tab = AuthTab::Token;
        app.account.pat.token = "ghp_short".into();
        app.account.pat.error = Some("pat_error_invalid_format");
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.account.pat.error = None;
        app.account.pat.notice = Some("account_pat_optimistic");
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Corrupt token file notice on the signed-out hero.
        app.account = AuthUiState::default();
        app.session.expired = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.session.expired = false;

        // Narrow rail layout + dark paper still render Account.
        let mut narrow = Offscreen::new(900.0, 680.0, 1.0).expect("offscreen");
        let mut dark = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark, &mut narrow, 2) >= 1);
        assert!(distinct_colors(&narrow) > 20);
    }

    #[test]
    fn renders_account_profile_and_state_transitions_offscreen() {
        let mut app = seeded_app("ui-account-profile");
        set_signed_in(&mut app, "octocat");
        app.session.repos = seeded_items();
        app.session.repos_page = 1;
        app.session.repos_has_more = true;
        app.nav.select_top(Screen::Account);
        app.sync_active_screens();
        let mut target = Offscreen::new(1240.0, 860.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        assert!(distinct_colors(&target) > 30);

        // Loading skeleton, profile error, repos error and the expired-session view.
        app.session.user = None;
        app.session.profile_loading = true;
        app.session.repos.clear();
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.session.profile_loading = false;
        app.session.profile_error = Some(KormiError::Network("offline".into()));
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.session.profile_error = None;
        app.session.user = Some(fake_user("octocat"));
        app.session.repos_error = Some(KormiError::Network("offline".into()));
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.session.repos_error = None;
        app.session.expired = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.session.expired = false;

        // Profile fetch result: user + first repos page.
        app.session.profile_req = 77;
        app.session.profile_loading = true;
        app.session.repos_loading = true;
        app.on_profile_fetched(
            77,
            ProfileBundle { user: Ok(fake_user("hubber")), repos: Some(Ok(seeded_items())) },
        );
        assert_eq!(app.session.display_login(), Some("hubber"));
        assert_eq!(app.session.repos.len(), 6);
        assert!(!app.session.profile_loading && !app.session.repos_loading);
        assert_eq!(app.session.repos_page, 1);
        assert!(!app.session.repos_has_more, "6 repos is less than a full page");

        // Load-more page: existing repos are skipped, new ones appended, page/has_more updated.
        app.session.repos_req = 80;
        app.session.repos_loading = true;
        app.session.repos_has_more = true;
        let mut extra = seeded_items();
        extra.push(fake_repo(99, "new", "extra-app", "Extra", 1, 2));
        app.on_profile_repos(80, 2, Ok(extra));
        assert_eq!(app.session.repos.len(), 7);
        assert_eq!(app.session.repos_page, 2);
        assert!(!app.session.repos_has_more);
        assert!(app.session.repos_error.is_none());

        // A non-auth repos error is recorded; a 401 marks the session expired.
        app.session.repos_req = 78;
        app.session.repos_loading = true;
        app.on_profile_repos(78, 3, Err(KormiError::Network("offline".into())));
        assert!(app.session.repos_error.is_some());
        assert!(!app.session.expired);
        app.session.repos_req = 81;
        app.on_profile_repos(
            81,
            3,
            Err(KormiError::Http { status: 401, code: None, message: String::new(), retry_after_secs: None }),
        );
        assert!(app.session.expired);
        assert!(app.session.token_present);
        app.session.expired = false;

        app.session.profile_req = 79;
        app.session.profile_loading = true;
        app.on_profile_fetched(
            79,
            ProfileBundle {
                user: Err(KormiError::Http { status: 401, code: None, message: String::new(), retry_after_secs: None }),
                repos: None,
            },
        );
        assert!(app.session.expired);
        assert!(app.session.token_present);
        // Stale responses are ignored.
        app.on_profile_fetched(1, ProfileBundle { user: Err(KormiError::Network("stale".into())), repos: None });
        assert!(app.session.user.is_some());
    }

    #[test]
    fn renders_details_reviews_section_offscreen() {
        let mut app = seeded_app("ui-details-reviews");
        let key = RepoKey::new("zen", "focus-clock", None);
        seed_details(&mut app, &key);
        seed_reviews(&mut app, &key, false);
        let mut target = Offscreen::new(1280.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);

        // Empty (no reviews yet), signed out.
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.summary = Some(kormi_core::RatingSummary::default());
            rs.items.clear();
            rs.loading = false;
            rs.page = 1;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Populated: histogram summary, sort select, reviews with reply + edited + long text.
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.summary = Some(fake_summary());
            let mut second = fake_review("rv_2", "hubber", 4, 9, "Solid focus timer. The Manga panels are a nice touch and the tray widget works.");
            second.edited = true;
            second.reply = Some(kormi_core::ReviewReply {
                author: kormi_core::ReviewAuthor { id: 3, login: "zen".into(), avatar_url: None },
                text: "Thanks! More widgets are on the way.".into(),
                created_at: Some("2026-12-16T09:00:00Z".into()),
                updated_at: None,
            });
            let long = format!(
                "{} And then some more text to make this review long enough to be clamped when collapsed in the Details section.",
                "Very detailed feedback about timers, themes and keyboard shortcuts. ".repeat(6)
            );
            rs.items = vec![
                fake_review("rv_1", "alice", 5, 12, "Love it — replaced three apps for me."),
                second,
                fake_review("rv_3", "bob", 2, -1, &long),
            ];
            rs.has_more = true;
            rs.loading = false;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        for scroll in [520.0f32, 900.0, 1320.0] {
            if let Some(state) = app.details.get_mut(&key) {
                state.scroll = scroll;
                state.scroll_restore = true;
            }
            assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1, "reviews scroll {scroll}");
        }

        // Quiet unavailable state (backend down).
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.items.clear();
            rs.summary = None;
            rs.unavailable = true;
            rs.error = None;
            rs.has_more = false;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Error card with retry.
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.unavailable = false;
            rs.error = Some(KormiError::Review(kormi_core::ReviewFailure::new(kormi_core::ReviewErrorKind::RateLimited)));
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Loading spinner.
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.error = None;
            rs.loading = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Signed in: pinned own review (hidden notice + edit/delete), votes, active filter chip.
        set_signed_in(&mut app, "octocat");
        seed_reviews(&mut app, &key, true);
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.summary = Some(fake_summary());
            let mut own = fake_review("rv_own", "octocat", 5, 0, "My own review: great app.");
            own.hidden = true;
            rs.mine = MineLoad::Loaded(MyReviewState {
                review: Some(own.clone()),
                votes: [("rv_1".to_string(), 1), ("rv_3".to_string(), -1)].into_iter().collect(),
                can_review: true,
                cannot_review_reason: None,
                can_reply: false,
                is_moderator: false,
            });
            rs.items = vec![own, fake_review("rv_1", "alice", 5, 12, "Love it.")];
            rs.votes = [("rv_1".to_string(), 1)].into_iter().collect();
            rs.expanded.insert("rv_3".into());
            rs.notice = Some("reviews_error_rate_limited");
            rs.rating_filter = Some(5);
            rs.sort = kormi_core::ReviewSort::Newest;
        }
        if let Some(state) = app.details.get_mut(&key) {
            state.scroll = 640.0;
            state.scroll_restore = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        assert!(distinct_colors(&target) > 30);
        // The public list hides the pinned own review copy.
        {
            let rs = &app.details.get(&key).unwrap().reviews;
            let visible: Vec<&str> = crate::reviews::visible_reviews(rs).iter().map(|r| r.id.as_str()).collect();
            assert_eq!(visible, vec!["rv_1"]);
        }

        // Signed in but cannot review (account too new), then able to review (star input).
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.rating_filter = None;
            rs.notice = None;
            rs.mine = MineLoad::Loaded(MyReviewState {
                review: None,
                can_review: false,
                cannot_review_reason: Some("account_too_new".into()),
                ..Default::default()
            });
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.items.clear();
            rs.mine = MineLoad::Loaded(MyReviewState { review: None, can_review: true, ..Default::default() });
            rs.has_more = true;
            rs.loading_more = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Expired session row (kept on the same identity state so nothing reloads).
        app.session.expired = true;
        app.details.get_mut(&key).unwrap().reviews.loaded_with_token = Some(false);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.session.expired = false;
        app.details.get_mut(&key).unwrap().reviews.loaded_with_token = Some(true);

        // Dark paper render.
        let mut dark = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark, &mut target, 2) >= 1);
    }

    #[test]
    fn review_dialogs_render_and_validate_offscreen() {
        let mut app = seeded_app("ui-review-dialogs");
        let key = RepoKey::new("zen", "focus-clock", None);
        seed_details(&mut app, &key);
        set_signed_in(&mut app, "octocat");
        seed_reviews(&mut app, &key, true);
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.summary = Some(fake_summary());
            rs.items = vec![fake_review("rv_1", "alice", 5, 12, "Love it.")];
            rs.mine = MineLoad::Loaded(MyReviewState { review: None, can_review: true, ..Default::default() });
            rs.loading = false;
        }
        let mut target = Offscreen::new(1280.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        app.details.get_mut(&key).unwrap().scroll = 620.0;
        app.details.get_mut(&key).unwrap().scroll_restore = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // ---- New review composer (prefilled with the selected release version).
        app.open_review_composer(key.clone(), 4);
        assert_eq!(app.open_dialog_keys, vec![COMPOSER_DIALOG]);
        {
            let c = app.details.get(&key).unwrap().reviews.composer.as_ref().expect("composer open");
            assert!(!c.editing);
            assert_eq!(c.rating, 4);
            assert_eq!(c.version, "v1.4.2");
        }
        assert!(render(&mut app, &mut ctx, &mut target, 5) >= 1);
        // Validation happens locally (no network): over-long text is rejected inline.
        {
            let c = app.details.get_mut(&key).unwrap().reviews.composer.as_mut().unwrap();
            c.text = "x".repeat(crate::reviews::REVIEW_TEXT_MAX + 1);
        }
        app.apply_action(Action::ReviewsSubmitComposer(key.clone()));
        {
            let c = app.details.get(&key).unwrap().reviews.composer.as_ref().unwrap();
            assert_eq!(c.error, Some("reviews_error_text_too_long"));
            assert!(!c.submitting);
        }
        // Missing rating.
        {
            let c = app.details.get_mut(&key).unwrap().reviews.composer.as_mut().unwrap();
            c.rating = 0;
            c.text = "Short".into();
        }
        app.apply_action(Action::ReviewsSubmitComposer(key.clone()));
        assert_eq!(
            app.details.get(&key).unwrap().reviews.composer.as_ref().unwrap().error,
            Some("reviews_error_rating_required")
        );
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.details.get_mut(&key).unwrap().reviews.composer = None;
        app.close_dialog_keys.push(COMPOSER_DIALOG);
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);

        // ---- Edit own review composer.
        let own = fake_review("rv_own", "octocat", 3, 2, "It's fine, could be better.");
        app.details.get_mut(&key).unwrap().reviews.mine = MineLoad::Loaded(MyReviewState {
            review: Some(own.clone()),
            can_review: true,
            ..Default::default()
        });
        app.edit_review_composer(key.clone());
        {
            let c = app.details.get(&key).unwrap().reviews.composer.as_ref().expect("edit composer");
            assert!(c.editing);
            assert_eq!(c.rating, 3);
            assert_eq!(c.text, "It's fine, could be better.");
        }
        assert!(render(&mut app, &mut ctx, &mut target, 5) >= 1);
        app.details.get_mut(&key).unwrap().reviews.composer = None;
        app.close_dialog_keys.push(COMPOSER_DIALOG);
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);

        // ---- Report dialog.
        app.open_report_dialog(key.clone(), "rv_1".into(), "alice".into());
        assert_eq!(app.open_dialog_keys, vec![REPORT_DIALOG]);
        assert_eq!(
            app.details.get(&key).unwrap().reviews.report.as_ref().unwrap().reason,
            kormi_core::ReportReason::Spam
        );
        assert!(render(&mut app, &mut ctx, &mut target, 5) >= 1);
        // Note over 500 code points is rejected locally.
        app.details.get_mut(&key).unwrap().reviews.report.as_mut().unwrap().note =
            "n".repeat(crate::reviews::REPORT_NOTE_MAX + 1);
        app.apply_action(Action::ReviewsReportSubmit(key.clone()));
        assert_eq!(
            app.details.get(&key).unwrap().reviews.report.as_ref().unwrap().error,
            Some("reviews_error_note_too_long")
        );
        assert!(!app.details.get(&key).unwrap().reviews.report.as_ref().unwrap().submitting);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.details.get_mut(&key).unwrap().reviews.report = None;
        app.close_dialog_keys.push(REPORT_DIALOG);
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);

        // ---- Delete confirmation (alert dialog) with the own review pinned.
        app.apply_action(Action::ReviewsDeleteRequest(key.clone()));
        assert!(app.details.get(&key).unwrap().reviews.delete_confirm);
        assert_eq!(app.open_dialog_keys, vec![crate::ui::reviews::DELETE_DIALOG]);
        for _ in 0..6 {
            render(&mut app, &mut ctx, &mut target, 1);
            std::thread::sleep(Duration::from_millis(40));
        }
        render(&mut app, &mut ctx, &mut target, 2);
        app.details.get_mut(&key).unwrap().reviews.delete_confirm = false;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
    }

    #[test]
    fn deep_links_auth_callbacks_and_sign_in_flow_without_network() {
        let mut app = seeded_app("wave3-flow");
        // Pre-seed Details so routing a repo link does not start network requests.
        let key = RepoKey::new("zen", "focus-clock", None);
        seed_details(&mut app, &key);
        seed_reviews(&mut app, &key, false);
        app.nav = Nav::new();

        // ---- Non-auth deep links route to their screens (top-level picks clear history).
        app.handle_deep_link_uri("githubstore://home");
        assert_eq!(*app.nav.current(), Screen::Explore);
        app.handle_deep_link_uri("githubstore://apps");
        assert_eq!(*app.nav.current(), Screen::Library);
        app.handle_deep_link_uri("githubstore://search");
        assert_eq!(*app.nav.current(), Screen::Search);
        app.handle_deep_link_uri("githubstore://favourites");
        assert_eq!(*app.nav.current(), Screen::Favourites);
        app.handle_deep_link_uri("githubstore://recent");
        assert_eq!(*app.nav.current(), Screen::Recent);
        app.handle_deep_link_uri("githubstore://tweaks");
        assert_eq!(*app.nav.current(), Screen::Tweaks);
        app.handle_deep_link_uri("githubstore://about");
        assert_eq!(*app.nav.current(), Screen::Tweaks);
        assert_eq!(app.tweaks.section, TweaksSection::About);
        app.tweaks.section = TweaksSection::Appearance;
        app.handle_deep_link_uri("githubstore://tweaks/licenses");
        assert_eq!(app.tweaks.section, TweaksSection::About);
        app.handle_deep_link_uri("githubstore://repo/zen/focus-clock");
        assert_eq!(*app.nav.current(), Screen::Details(key.clone()));
        app.nav.select_top(Screen::Search);
        app.handle_deep_link_uri("https://github.com/zen/focus-clock/releases/latest");
        assert_eq!(*app.nav.current(), Screen::Details(key.clone()));
        // Reserved owners / unknown links are ignored.
        app.nav.select_top(Screen::Search);
        app.handle_deep_link_uri("githubstore://repo/settings/evil");
        assert_eq!(*app.nav.current(), Screen::Search);
        app.handle_deep_link_uri("githubstore://unknown");
        assert_eq!(*app.nav.current(), Screen::Search);
        // Feedback maps to the issue tracker URL (pure route; never opened during tests).
        assert_eq!(
            crate::deeplink::route_deep_link_uri("githubstore://feedback"),
            crate::deeplink::DeepLinkRoute::OpenUrl(account::FEEDBACK_URL)
        );

        // ---- Signed-out review write actions prompt sign-in and jump to Account keeping the flow.
        app.nav.select_top(Screen::Search);
        app.nav.push(Screen::Details(key.clone()));
        app.apply_action(Action::ReviewsVote { key: key.clone(), review_id: "rv_1".into(), value: 1 });
        assert_eq!(*app.nav.current(), Screen::Account);
        assert_eq!(app.nav.sidebar_active(), crate::nav::SidebarItem::Search);
        assert!(app.return_after_sign_in);
        assert!(app.nav.back());
        app.apply_action(Action::ReviewsReportOpen { key: key.clone(), review_id: "rv_1".into(), author: "alice".into() });
        assert_eq!(*app.nav.current(), Screen::Account);
        assert!(app.details.get(&key).unwrap().reviews.report.is_none());
        assert!(app.nav.back());
        app.apply_action(Action::ReviewsNewComposer(key.clone(), 5));
        assert_eq!(*app.nav.current(), Screen::Account);
        assert!(app.details.get(&key).unwrap().reviews.composer.is_none());

        // ---- Signing in from that prompt returns to the Details page that asked for it.
        let mut token = StoredToken::new("gho_test_token", "bearer", now_ms());
        token.login = Some("octocat".into());
        app.finish_sign_in(token, false);
        assert!(app.session.signed_in());
        assert_eq!(app.session.display_login(), Some("octocat"));
        assert_eq!(app.client.github_token().as_deref(), Some("gho_test_token"));
        assert_eq!(*app.nav.current(), Screen::Details(key.clone()), "sign-in returns to the prompting page");
        assert!(!app.return_after_sign_in);
        assert!(
            app.details.get(&key).unwrap().reviews.loaded_with_token.is_none(),
            "reviews reset for the new identity"
        );
        seed_reviews(&mut app, &key, true);

        // ---- Sign out asks for confirmation, then clears the session + client token.
        app.apply_action(Action::AccountSignOutRequest);
        assert_eq!(app.dialog_request, Some(DialogKind::SignOut));
        app.dialog_request = None;
        app.confirm_dialog(DialogKind::SignOut);
        assert!(!app.session.signed_in());
        assert_eq!(app.client.github_token(), None);
        assert_eq!(app.account.web, WebAuthState::Idle);
        assert!(app.details.get(&key).unwrap().reviews.loaded_with_token.is_none());
        seed_reviews(&mut app, &key, false);

        // ---- Auth callbacks: error callback with matching state -> typed failure on Account.
        let pending = PendingWebOAuth {
            state: "state-ok_1".into(),
            auth_url: "https://github.com/login/oauth/authorize?state=state-ok_1".into(),
            started_at_ms: now_ms(),
        };
        app.account.web = WebAuthState::Waiting {
            pending: pending.clone(),
            callback_input: String::new(),
            paste_error: None,
        };
        app.nav.select_top(Screen::Library);
        app.handle_deep_link_uri("githubstore://auth?error=access_denied&state=state-ok_1");
        assert_eq!(*app.nav.current(), Screen::Account);
        assert_eq!(app.account.web, WebAuthState::Failed { error: AuthErrorKind::Denied });

        // No request waiting -> typed failure (never consumes a handoff).
        app.account.web = WebAuthState::Idle;
        app.nav.select_top(Screen::Explore);
        app.handle_deep_link_uri("githubstore://auth?handoff=abc&state=state-ok_1");
        assert_eq!(app.account.web, WebAuthState::Failed { error: AuthErrorKind::NoPending });

        // State mismatch is rejected without consuming the handoff.
        app.account.web = WebAuthState::Waiting {
            pending: pending.clone(),
            callback_input: String::new(),
            paste_error: None,
        };
        app.handle_deep_link_uri("githubstore://auth?handoff=abc&state=wrong-state");
        assert_eq!(app.account.web, WebAuthState::Failed { error: AuthErrorKind::StateMismatch });

        // Pasting a bad callback keeps the waiting state and reports the problem inline.
        app.account.web = WebAuthState::Waiting {
            pending: pending.clone(),
            callback_input: "https://example.com/nope".into(),
            paste_error: None,
        };
        app.apply_action(Action::AuthWebPasteSubmit);
        match &app.account.web {
            WebAuthState::Waiting { paste_error, .. } => assert_eq!(*paste_error, Some(AuthErrorKind::InvalidLink)),
            other => panic!("expected waiting, got {other:?}"),
        }
        if let WebAuthState::Waiting { callback_input, .. } = &mut app.account.web {
            *callback_input = "githubstore://auth?handoff=abc&state=wrong".into();
        }
        app.apply_action(Action::AuthWebPasteSubmit);
        match &app.account.web {
            WebAuthState::Waiting { paste_error, .. } => assert_eq!(*paste_error, Some(AuthErrorKind::StateMismatch)),
            other => panic!("expected waiting, got {other:?}"),
        }
        if let WebAuthState::Waiting { callback_input, .. } = &mut app.account.web {
            *callback_input = "githubstore://auth?handoff=abc&state=state-ok_1".into();
        }
        // (Matching handoff would start a network exchange; covered by the pure state-machine tests.)
        match crate::account::check_auth_uri(&app.account.web, "githubstore://auth?handoff=abc&state=state-ok_1") {
            Ok(AcceptedCallback::Handoff { handoff_id }) => assert_eq!(handoff_id, "abc"),
            other => panic!("unexpected {other:?}"),
        }

        // ---- PAT: local validation errors never hit the network.
        app.apply_action(Action::AuthPatSubmit);
        assert_eq!(app.account.pat.error, Some("pat_error_empty"));
        app.account.pat.token = "not-a-token".into();
        app.apply_action(Action::AuthPatSubmit);
        assert_eq!(app.account.pat.error, Some("pat_error_invalid_format"));
        assert!(!app.account.pat.checking);
        app.apply_action(Action::AuthPatSubmit);
        // Cancel web sign-in resets the flow and reports the cancellation.
        app.apply_action(Action::AuthCancelWeb);
        assert_eq!(app.account.web, WebAuthState::Idle);
        // Device cancel resets; "I already authorized" nudges the next poll.
        let start = kormi_core::DeviceStart {
            device_code: "d".into(),
            user_code: "ABCD-1234".into(),
            verification_uri: "https://github.com/login/device".into(),
            verification_uri_complete: None,
            interval: 5,
            expires_in: 900,
        };
        let mut prompt = DevicePrompt::from_start(&start, now_ms(), true, 1);
        prompt.next_poll_at_ms = now_ms() + 60_000;
        app.account.device = DeviceFlowState::Prompt(prompt);
        app.apply_action(Action::AuthDeviceCheckNow);
        match &app.account.device {
            DeviceFlowState::Prompt(p) => assert!(p.poll_due(now_ms())),
            other => panic!("expected prompt, got {other:?}"),
        }
        app.apply_action(Action::AuthDeviceCancel);
        assert_eq!(app.account.device, DeviceFlowState::Idle);

        // ---- Tweaks mirror validation + persistence path.
        app.tweaks.mirror_choice = crate::state::MirrorChoice::Custom;
        app.tweaks.mirror_template = "http://bad/{url}".into();
        app.apply_action(Action::MirrorSave);
        assert_eq!(app.tweaks.mirror_error, Some("tweaks_mirror_invalid"));
        app.tweaks.mirror_template = "https://mirror.example/{url}".into();
        app.apply_action(Action::MirrorSave);
        assert_eq!(app.tweaks.mirror_error, None);
        assert!(app.settings.mirror.enabled);
        assert_eq!(app.settings.mirror.url_template.as_deref(), Some("https://mirror.example/{url}"));
    }

    /// Pumps background messages until `cond` holds (or ~3 s pass). Temp-dir store workers only.
    fn pump_until(app: &mut KormiApp, mut cond: impl FnMut(&KormiApp) -> bool) -> bool {
        for _ in 0..300 {
            app.pump();
            if cond(app) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn starred_screen_toggle_and_remote_sync_without_network() {
        let mut app = seeded_app("wave4-starred");
        let mut target = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        app.nav.select_top(Screen::Starred);
        app.sync_active_screens();
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        assert!(distinct_colors(&target) > 20);

        // ---- Details star toggle while signed out: local-only, persisted on the store worker.
        let items = seeded_items();
        let repo = items[0].clone(); // zen/focus-clock, id 11
        let key = RepoKey::from_summary(&repo);
        seed_details(&mut app, &key);
        seed_reviews(&mut app, &key, false);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(!app.is_starred_key(&key));
        app.apply_action(Action::ToggleStarred(repo.clone()));
        assert!(app.is_starred_key(&key), "star added locally");
        assert_eq!(app.starred.len(), 1);
        assert_eq!(app.starred[0].repo_id, 11);
        assert_eq!(app.starred[0].repo_url, "https://github.com/zen/focus-clock");
        assert!(app.starred[0].starred_at.is_some());
        assert_eq!(app.toasts.last().map(|t| t.text.as_str()), Some(tr("star_added")));
        // Signed out: no remote star query was recorded.
        assert!(app.star_toggle_gen.get(&key).copied().unwrap_or(0) >= 1);
        assert!(app.star_sync_req.get(&key).is_none());
        // The store worker persists starred.json in the background (temp dir).
        assert!(pump_until(&mut app, |a| a.starred_store_pending == 0 && a.store.load_starred().len() == 1), "starred persisted");
        assert_eq!(app.store.load_starred()[0].repo_id, 11);
        // Still renders on Details (highlighted star) and on the Starred screen (populated list).
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.nav.select_top(Screen::Starred);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(distinct_colors(&target) > 20);

        // Remove from the Starred screen.
        app.apply_action(Action::RemoveStarred(key.clone()));
        assert!(!app.is_starred_key(&key));
        assert!(pump_until(&mut app, |a| a.starred_store_pending == 0 && a.store.load_starred().is_empty()), "removal persisted");
        app.toasts.clear();
        // Toggle on then off from Details.
        app.nav.select_top(Screen::Explore);
        app.open_details(key.clone());
        app.apply_action(Action::ToggleStarred(repo.clone()));
        assert!(app.is_starred_key(&key));
        app.apply_action(Action::ToggleStarred(repo.clone()));
        assert!(!app.is_starred_key(&key), "second toggle removes the star");
        let ok = pump_until(&mut app, |a| a.starred_store_pending == 0 && a.store.load_starred().is_empty());
        assert!(
            ok,
            "rapid toggle off persisted: pending={} disk={} mem={}",
            app.starred_store_pending,
            app.store.load_starred().len(),
            app.starred.len()
        );
        app.toasts.clear();

        // ---- Remote sync guards (handlers invoked directly; no network).
        set_signed_in(&mut app, "octocat");
        let now = now_ms();
        let item = StarredRepository::from_summary(&repo, Some(now), now);
        assert!(pump_until(&mut app, |a| a.starred_store_pending == 0), "store idle before remote sync tests");

        // Toggle on, remote fails, nothing newer happened -> roll back and toast the failure.
        app.starred.insert(0, item.clone());
        let gen1 = app.next_star_gen(&key);
        app.on_star_sync(key.clone(), gen1, true, item.clone(), Err(KormiError::Network("offline".into())));
        assert!(!app.is_starred_key(&key), "failed remote star is rolled back");
        assert_eq!(app.toasts.last().map(|t| t.text.as_str()), Some(tr("star_sync_failed")));
        assert!(pump_until(&mut app, |a| a.starred_store_pending == 0 && a.store.load_starred().is_empty()));

        // Toggle off, remote fails -> local entry restored at the front.
        app.starred.insert(0, item.clone());
        app.starred.retain(|s| !crate::starred::same_repo(s, &item));
        assert!(!app.is_starred_key(&key));
        let gen2 = app.next_star_gen(&key);
        app.on_star_sync(key.clone(), gen2, false, item.clone(), Err(KormiError::Network("offline".into())));
        assert!(app.is_starred_key(&key), "failed remote unstar restores the local star");
        assert_eq!(app.starred[0].repo_id, 11);

        assert!(pump_until(&mut app, |a| a.starred_store_pending == 0), "restore persisted");

        // A failure for an older generation is ignored (a newer toggle is authoritative).
        app.starred.retain(|s| !crate::starred::same_repo(s, &item));
        let _newer = app.next_star_gen(&key);
        app.on_star_sync(key.clone(), gen2, false, item.clone(), Err(KormiError::Network("stale".into())));
        assert!(!app.is_starred_key(&key), "stale failure does not touch the newer state");
        // Successful remote sync is a no-op locally.
        let gen3 = app.next_star_gen(&key);
        app.starred.insert(0, item.clone());
        app.on_star_sync(key.clone(), gen3, true, item.clone(), Ok(()));
        assert!(app.is_starred_key(&key));

        // ---- is_repo_starred reconciliation when Details opens.
        app.starred.clear();
        let live_gen = app.star_toggle_gen.get(&key).copied().unwrap_or(0);
        // Matching query + generation: remote star true -> mirrored locally.
        app.star_sync_req.insert(key.clone(), (900, live_gen));
        app.on_star_checked(key.clone(), 900, live_gen, Ok(true));
        assert!(app.is_starred_key(&key), "matches current generation -> mirrored locally");
        assert!(pump_until(&mut app, |a| a.starred_store_pending == 0 && a.store.load_starred().len() == 1));
        // Superseded query (newer request id) is ignored.
        app.starred.clear();
        app.star_sync_req.insert(key.clone(), (902, live_gen));
        app.on_star_checked(key.clone(), 901, live_gen, Ok(true));
        assert!(!app.is_starred_key(&key), "older query result ignored");
        // Toggle in flight: generation changed after the query started -> never clobber.
        app.star_sync_req.insert(key.clone(), (903, live_gen));
        let _bumped = app.next_star_gen(&key);
        app.on_star_checked(key.clone(), 903, live_gen, Ok(true));
        assert!(!app.is_starred_key(&key), "toggle in flight wins over the remote query");
        // Remote says false while local has it -> local entry dropped.
        app.starred.insert(0, item.clone());
        let live_gen = app.star_toggle_gen.get(&key).copied().unwrap_or(0);
        app.star_sync_req.insert(key.clone(), (904, live_gen));
        app.on_star_checked(key.clone(), 904, live_gen, Ok(false));
        assert!(!app.is_starred_key(&key));
        // Errors from the query are ignored silently.
        app.star_sync_req.insert(key.clone(), (905, live_gen));
        app.on_star_checked(key.clone(), 905, live_gen, Err(KormiError::Network("offline".into())));
        assert!(!app.is_starred_key(&key));

        // ---- Forgejo repos never sync remotely; expired sessions do not sync either.
        let forge_key = RepoKey::new("acme", "forge-app", Some("codeberg.org".into()));
        assert!(!app.star_sync_enabled(&forge_key));
        assert!(app.star_sync_enabled(&key));
        app.session.expired = true;
        assert!(!app.star_sync_enabled(&key), "expired session does not sync");
        app.session.expired = false;

        // ---- Import result handling (fabricated batch, no network).
        let forge_item = StarredRepository {
            repo_id: 0,
            repo_owner: "acme".into(),
            repo_name: "forge-app".into(),
            repo_url: "https://codeberg.org/acme/forge-app".into(),
            added_at: 5,
            ..Default::default()
        };
        app.starred = vec![forge_item.clone()];
        app.starred_ui.import_req = 55;
        app.starred_ui.importing = true;
        app.toasts.clear();
        let batch = StarredImportBatch {
            entries: vec![
                kormi_core::StarredRepo { starred_at: Some("2026-12-10T08:00:00Z".into()), repo: repo.clone() },
                kormi_core::StarredRepo { starred_at: None, repo: items[1].clone() },
            ],
            capped: true,
            partial_error: None,
        };
        app.on_starred_import_done(55, Ok(batch));
        assert!(!app.starred_ui.importing);
        assert_eq!(app.starred.len(), 3);
        assert_eq!(app.starred[0].repo_id, 11);
        assert_eq!(app.starred[1].repo_id, 12);
        assert_eq!(app.starred[2].repo_url, "https://codeberg.org/acme/forge-app");
        assert!(app.toasts.iter().any(|t| t.text == tf("starred_import_done", &["2"])));
        assert!(app.toasts.iter().any(|t| t.text == tf("starred_import_capped", &["2"])));
        assert!(pump_until(&mut app, |a| a.starred_store_pending == 0 && a.store.load_starred().len() == 3), "import saved");
        // A stale import result (older request id) changes nothing.
        app.starred_ui.import_req = 56;
        app.on_starred_import_done(55, Err(KormiError::Network("stale".into())));
        assert!(!app.starred_ui.importing);
        assert!(app.starred_ui.import_error.is_none());
        // Failure: error text shown inline + toast, importing reset.
        app.starred_ui.importing = true;
        app.on_starred_import_done(56, Err(KormiError::Network("offline".into())));
        assert!(!app.starred_ui.importing);
        assert!(app.starred_ui.import_error.is_some());
        // Partial import: entries kept, error recorded, list grows.
        app.starred_ui.import_req = 57;
        app.starred_ui.importing = true;
        app.starred_ui.import_error = None;
        app.on_starred_import_done(
            57,
            Ok(StarredImportBatch {
                entries: vec![kormi_core::StarredRepo {
                    starred_at: None,
                    repo: fake_repo(77, "new", "third-app", "Third", 1, 2),
                }],
                capped: false,
                partial_error: Some(KormiError::Network("offline".into())),
            }),
        );
        assert!(app.starred_ui.import_error.is_some());
        assert!(app.starred.iter().any(|s| s.repo_id == 77));
    }

    #[test]
    fn translation_toggle_cache_errors_and_tweaks_save_without_network() {
        let mut app = seeded_app("wave4-translate");
        let key = RepoKey::new("zen", "focus-clock", None);
        seed_details(&mut app, &key);
        seed_reviews(&mut app, &key, false);
        app.settings.translation = kormi_core::TranslationSettings {
            provider: TranslationProvider::Google,
            auto_translate_enabled: false,
            auto_translate_target_lang: Some("zh-CN".into()),
            ..Default::default()
        };
        app.tweaks.translation_draft = app.settings.translation.clone();
        let original = app.readme_doc_content(&key).expect("seeded readme");
        let hash = crate::translate::content_hash(&original);
        let notes_body = app.release_notes_body(&key).expect("seeded release has notes");
        assert!(notes_body.contains("Highlights"));
        let notes_hash = crate::translate::content_hash(&notes_body);
        // Cache the Japanese release-notes translation up front so the auto-translate section
        // below hits the cache instead of spawning a real request.
        let notes_ja = "## 亮点\n\n- **漫画纸张**：日间 / 夜间 / Nord\n- 硬阴影卡片网格与分类筛选\n\n### 修复\n\n- 托盘图标不再在恢复后消失。\n";
        app.translation_cache.insert(
            TranslationKey::new(format!("{}#notes", key.slug()), notes_hash, "ja", TranslationProvider::Google),
            notes_ja.to_string(),
        );
        let mut target = Offscreen::new(1280.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);

        // Idle toolbar with the configured provider.
        app.details.get_mut(&key).unwrap().scroll = 900.0;
        app.details.get_mut(&key).unwrap().scroll_restore = true;
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        assert_eq!(app.details.get(&key).unwrap().readme_translation.status, TranslationStatus::Idle);
        assert!(distinct_colors(&target) > 30);

        // Cache hit: toggling to the translation never spawns a request.
        let translated =
            "# 专注时钟\n\n一个带漫画风格面板的 **番茄钟** 计时器。\n\n[项目网站](https://example.test/focus-clock)\n";
        let cache_key = TranslationKey::new(key.slug(), hash, "zh-CN", TranslationProvider::Google);
        app.translation_cache.insert(cache_key.clone(), translated.to_string());
        app.apply_action(Action::DetailsToggleReadmeTranslation);
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert!(st.show_translated);
            assert!(st.is_ready());
            assert_eq!(st.text.as_deref(), Some(translated));
            assert!(st.matches(hash, "zh-CN"));
            assert!(matches!(st.status, TranslationStatus::Ready { .. }));
        }
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        // Toggle back to the original: the translation stays ready for an instant re-toggle.
        app.apply_action(Action::DetailsToggleReadmeTranslation);
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert!(!st.show_translated);
            assert!(st.is_ready(), "translated text stays cached in the page state");
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.apply_action(Action::DetailsToggleReadmeTranslation);
        assert!(app.details.get(&key).unwrap().readme_translation.show_translated);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Content change (README refreshed) resets the translation state and view.
        let doc2 = ReadmeDocument {
            path: "README.md".into(),
            content: "# Focus Clock\n\nUpdated readme body.\n".into(),
            download_url: None,
            from_backend: true,
        };
        let req = app.details.get(&key).unwrap().readme_req;
        app.on_readme(key.clone(), req, Ok(Some(doc2)));
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert_eq!(st.status, TranslationStatus::Idle);
            assert!(!st.show_translated && st.text.is_none() && st.active_target.is_none());
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        let original2 = app.readme_doc_content(&key).unwrap();
        let hash2 = crate::translate::content_hash(&original2);

        // Fabricated completion (ja target): applied only when the request is still current.
        {
            let st = &mut app.details.get_mut(&key).unwrap().readme_translation;
            st.content_hash = Some(hash2);
            st.active_target = Some("ja".into());
            st.show_translated = true;
            st.status = TranslationStatus::Loading { req: 4242, target: "ja".into() };
        }
        // Wrong request id -> ignored.
        app.on_readme_translated(
            key.clone(),
            4241,
            "ja".into(),
            TranslationProvider::Google,
            hash2,
            false,
            Ok(TranslationResult { translated_text: "stale".into(), detected_source_language: None }),
        );
        assert!(app.details.get(&key).unwrap().readme_translation.is_loading());
        // Wrong content hash -> ignored.
        app.on_readme_translated(
            key.clone(),
            4242,
            "ja".into(),
            TranslationProvider::Google,
            hash2 ^ 1,
            false,
            Ok(TranslationResult { translated_text: "stale".into(), detected_source_language: None }),
        );
        assert!(app.details.get(&key).unwrap().readme_translation.is_loading());
        // Matching completion -> Ready, view swapped to translated Markdown, result cached.
        app.on_readme_translated(
            key.clone(),
            4242,
            "ja".into(),
            TranslationProvider::Google,
            hash2,
            false,
            Ok(TranslationResult {
                translated_text: "# フォーカスクロック\n\n更新された本文。".into(),
                detected_source_language: Some("en".into()),
            }),
        );
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert!(st.is_ready() && st.show_translated);
            assert_eq!(st.source_lang.as_deref(), Some("en"));
            assert_eq!(st.error_key(), None);
        }
        assert!(
            app.translation_cache
                .peek(&TranslationKey::new(key.slug(), hash2, "ja", TranslationProvider::Google))
                .is_some()
        );
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);

        // Failure for the current request -> localized error, original view kept.
        {
            let st = &mut app.details.get_mut(&key).unwrap().readme_translation;
            st.content_hash = Some(hash2);
            st.active_target = Some("de".into());
            st.show_translated = true;
            st.text = None;
            st.status = TranslationStatus::Loading { req: 5001, target: "de".into() };
        }
        app.on_readme_translated(
            key.clone(),
            5001,
            "de".into(),
            TranslationProvider::Google,
            hash2,
            false,
            Err(KormiError::Network("offline".into())),
        );
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert_eq!(st.error_key(), Some("translation_error_network"));
            assert!(!st.show_translated && st.text.is_none());
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        // Stale failure for an old request id does not clobber the newer state.
        app.on_readme_translated(
            key.clone(),
            4999,
            "de".into(),
            TranslationProvider::Google,
            hash2,
            false,
            Err(KormiError::Network("stale".into())),
        );
        assert_eq!(
            app.details.get(&key).unwrap().readme_translation.error_key(),
            Some("translation_error_network")
        );
        // Retry with the provider unconfigured fails locally without a request.
        app.settings.translation.provider = TranslationProvider::DeepL;
        app.settings.translation.deepl_auth_key.clear();
        app.settings.translation.auto_translate_target_lang = Some("de".into());
        app.details.get_mut(&key).unwrap().readme_translation.reset();
        app.apply_action(Action::DetailsToggleReadmeTranslation);
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert_eq!(st.error_key(), Some("translation_error_not_configured"));
            assert_eq!(st.active_target.as_deref(), Some("de"));
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Auto-translate: runs once when enabled + configured (cache hit in the test, no network).
        app.settings.translation = kormi_core::TranslationSettings {
            provider: TranslationProvider::Google,
            auto_translate_enabled: true,
            auto_translate_target_lang: Some("ja".into()),
            ..Default::default()
        };
        app.tweaks.translation_draft = app.settings.translation.clone();
        app.details.get_mut(&key).unwrap().readme_translation.reset();
        app.rebuild_readme_markdown(&key, &original2);
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert!(st.is_ready() && st.show_translated, "auto-translate applied from cache");
            assert!(st.matches(hash2, "ja"));
            let nt = &app.details.get(&key).unwrap().notes_translation;
            assert!(nt.is_ready() && nt.show_translated, "auto-translate covers the release notes");
            assert!(nt.matches(notes_hash, "ja"));
        }
        // User switches back to Original; auto-translate does not force it again.
        app.apply_action(Action::DetailsToggleReadmeTranslation);
        assert!(!app.details.get(&key).unwrap().readme_translation.show_translated);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(!app.details.get(&key).unwrap().readme_translation.show_translated);
        // A failed auto-translate for the same content/target is not retried in a loop.
        {
            let st = &mut app.details.get_mut(&key).unwrap().readme_translation;
            st.content_hash = Some(hash2);
            st.active_target = Some("ja".into());
            st.show_translated = false;
            st.text = None;
            st.status = TranslationStatus::Failed { target: "ja".into(), error_key: "translation_error_provider" };
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert_eq!(
            app.details.get(&key).unwrap().readme_translation.error_key(),
            Some("translation_error_provider")
        );

        // Target change resets translations and restores the original view.
        {
            let st = &mut app.details.get_mut(&key).unwrap().readme_translation;
            st.content_hash = Some(hash2);
            st.active_target = Some("ja".into());
            st.show_translated = true;
            st.text = Some("translated".into());
            st.status = TranslationStatus::Ready { target: "ja".into(), source_lang: None };
        }
        app.rebuild_readme_markdown(&key, "# translated");
        {
            let nt = &mut app.details.get_mut(&key).unwrap().notes_translation;
            nt.content_hash = Some(notes_hash);
            nt.active_target = Some("ja".into());
            nt.show_translated = true;
            nt.text = Some("translated notes".into());
            nt.status = TranslationStatus::Ready { target: "ja".into(), source_lang: None };
        }
        app.settings.translation.auto_translate_enabled = false;
        app.settings.translation.auto_translate_target_lang = Some("fr".into());
        app.reset_readme_translations();
        {
            let st = &app.details.get(&key).unwrap().readme_translation;
            assert_eq!(st.status, TranslationStatus::Idle);
            assert!(!st.show_translated);
            let nt = &app.details.get(&key).unwrap().notes_translation;
            assert_eq!(nt.status, TranslationStatus::Idle);
            assert!(!nt.show_translated);
        }

        // ---- Release notes (What's New) translation.
        app.settings.translation = kormi_core::TranslationSettings {
            provider: TranslationProvider::Google,
            auto_translate_enabled: false,
            auto_translate_target_lang: Some("ja".into()),
            ..Default::default()
        };
        app.tweaks.translation_draft = app.settings.translation.clone();
        app.details.get_mut(&key).unwrap().readme_translation.reset();
        app.details.get_mut(&key).unwrap().notes_translation.reset();
        app.apply_action(Action::DetailsToggleNotesTranslation);
        {
            let tr = &app.details.get(&key).unwrap().notes_translation;
            assert!(tr.show_translated && tr.is_ready());
            assert_eq!(tr.text.as_deref(), Some(notes_ja));
            assert!(tr.matches(notes_hash, "ja"));
            // README state is untouched by notes toggling.
            assert_eq!(app.details.get(&key).unwrap().readme_translation.status, TranslationStatus::Idle);
        }
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        // Toggle back to the original notes; the translation stays ready for an instant re-toggle.
        app.apply_action(Action::DetailsToggleNotesTranslation);
        {
            let tr = &app.details.get(&key).unwrap().notes_translation;
            assert!(!tr.show_translated && tr.is_ready());
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.apply_action(Action::DetailsToggleNotesTranslation);
        assert!(app.details.get(&key).unwrap().notes_translation.show_translated);

        // Fabricated notes completion for another target: stale guards + failure mapping.
        {
            let tr = &mut app.details.get_mut(&key).unwrap().notes_translation;
            tr.content_hash = Some(notes_hash);
            tr.active_target = Some("de".into());
            tr.show_translated = true;
            tr.text = None;
            tr.status = TranslationStatus::Loading { req: 6100, target: "de".into() };
        }
        app.on_readme_translated(
            key.clone(),
            6099,
            "de".into(),
            TranslationProvider::Google,
            notes_hash,
            true,
            Ok(TranslationResult { translated_text: "stale".into(), detected_source_language: None }),
        );
        assert!(app.details.get(&key).unwrap().notes_translation.is_loading(), "stale notes result ignored");
        app.on_readme_translated(
            key.clone(),
            6100,
            "de".into(),
            TranslationProvider::Google,
            notes_hash,
            true,
            Ok(TranslationResult {
                translated_text: "## Höhepunkte\n\n- **Manga-Papier**".into(),
                detected_source_language: Some("en".into()),
            }),
        );
        {
            let tr = &app.details.get(&key).unwrap().notes_translation;
            assert!(tr.is_ready() && tr.show_translated);
            assert_eq!(tr.text.as_deref(), Some("## Höhepunkte\n\n- **Manga-Papier**"));
        }
        assert!(
            app.translation_cache
                .peek(&TranslationKey::new(
                    format!("{}#notes", key.slug()),
                    notes_hash,
                    "de",
                    TranslationProvider::Google
                ))
                .is_some()
        );
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        {
            let tr = &mut app.details.get_mut(&key).unwrap().notes_translation;
            tr.content_hash = Some(notes_hash);
            tr.active_target = Some("fr".into());
            tr.show_translated = true;
            tr.text = None;
            tr.status = TranslationStatus::Loading { req: 6101, target: "fr".into() };
        }
        app.on_readme_translated(
            key.clone(),
            6101,
            "fr".into(),
            TranslationProvider::Google,
            notes_hash,
            true,
            Err(KormiError::Network("offline".into())),
        );
        {
            let tr = &app.details.get(&key).unwrap().notes_translation;
            assert_eq!(tr.error_key(), Some("translation_error_network"));
            assert!(!tr.show_translated && tr.text.is_none());
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // ---- Tweaks → Translation: validation + save path (persists through the store worker).
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Translation;
        for provider in TranslationProvider::ALL {
            app.tweaks.translation_draft.provider = provider;
            assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1, "translation tweaks {provider:?}");
        }
        app.tweaks.translation_draft = kormi_core::TranslationSettings {
            provider: TranslationProvider::DeepL,
            deepl_auth_key: "   ".into(),
            auto_translate_enabled: true,
            auto_translate_target_lang: Some("fr".into()),
            ..Default::default()
        };
        app.apply_action(Action::TranslationSave);
        assert_eq!(app.tweaks.translation_error, Some("translation_error_deepl_key"));
        assert_eq!(
            app.settings.translation.provider,
            TranslationProvider::Google,
            "invalid draft not saved"
        );
        app.tweaks.translation_draft.deepl_auth_key = "  secret-key:fx  ".into();
        app.tweaks.translation_draft.libre_translate_base_url = " https://lt.example/ ".into();
        app.apply_action(Action::TranslationSave);
        assert_eq!(app.tweaks.translation_error, None);
        assert_eq!(app.settings.translation.provider, TranslationProvider::DeepL);
        assert_eq!(app.settings.translation.deepl_auth_key, "secret-key:fx");
        assert_eq!(app.settings.translation.libre_translate_base_url, "https://lt.example");
        assert!(app.settings.translation.auto_translate_enabled);
        assert_eq!(app.settings.translation.auto_translate_target_lang.as_deref(), Some("fr"));
        assert_eq!(app.tweaks.translation_draft.deepl_auth_key, "secret-key:fx");
        assert!(app.toasts.iter().any(|t| t.text == tr("translation_saved")));
        // Persisted through the regular settings save worker (temp store).
        let expected = app.settings.translation.clone();
        assert!(
            pump_until(&mut app, |a| a.store.load_settings().translation == expected),
            "translation settings saved"
        );
        // Round-trip through a fresh Store handle.
        let reopened = Store::open(app.store.root()).expect("reopen store");
        assert_eq!(reopened.load_settings().translation, expected);
    }

    /// Minimal app that hosts only the review star picker, for click/keyboard interaction tests.
    struct StarHarness {
        palette: MangaPalette,
        value: u8,
        rect: Rect,
        changes: usize,
    }

    impl App for StarHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let ctx = UiCtx { palette: self.palette };
            let resp = ui
                .add(crate::ui::reviews::StarInput { ctx: &ctx, value: &mut self.value, star: 26.0 })
                .response();
            self.rect = resp.rect();
            if resp.changed() {
                self.changes += 1;
            }
        }
    }

    #[test]
    fn star_input_click_and_keyboard_selection() {
        let resolved = ResolvedTheme::from_settings(&Settings::default());
        let palette = resolved.light;
        let mut ctx = Context::new(palette.cpui_theme());
        let (light, dark) = resolved.cpui_themes();
        ctx.set_themes(light, dark);
        let mut target = Offscreen::new(320.0, 80.0, 1.0).expect("offscreen");
        let mut harness = StarHarness { palette, value: 0, rect: Rect::default(), changes: 0 };
        for _ in 0..2 {
            ctx.frame(&mut target, &mut harness);
        }
        let rect = harness.rect;
        assert!(rect.w > 100.0 && rect.h > 20.0, "star picker laid out: {rect:?}");
        let step = 30.0f32; // star 26 + gap 4
        let at_star = |n: usize| (rect.x + (n as f32 - 0.5) * step, rect.y + rect.h * 0.5);

        // Click the 4th star.
        let (x, y) = at_star(4);
        ctx.input.pointer = Some((x, y));
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut harness);
        assert_eq!(harness.value, 4, "clicking the 4th star selects 4");
        assert!(harness.changes >= 1);

        // Click the 2nd star.
        let (x, y) = at_star(2);
        ctx.input.pointer = Some((x, y));
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.pressed = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut harness);
        ctx.input.released = false;
        ctx.frame(&mut target, &mut harness);
        assert_eq!(harness.value, 2, "clicking the 2nd star selects 2");

        // Keyboard: Right increments, Left decrements (clamped to 1..=5).
        ctx.input.keys = vec![Key::Right];
        ctx.frame(&mut target, &mut harness);
        ctx.input.keys.clear();
        ctx.frame(&mut target, &mut harness);
        assert_eq!(harness.value, 3, "Right arrow increments the focused star picker");
        for expected in [4u8, 5, 5] {
            ctx.input.keys = vec![Key::Right];
            ctx.frame(&mut target, &mut harness);
            ctx.input.keys.clear();
            ctx.frame(&mut target, &mut harness);
            assert_eq!(harness.value, expected);
        }
        ctx.input.keys = vec![Key::Left];
        ctx.frame(&mut target, &mut harness);
        ctx.input.keys.clear();
        ctx.frame(&mut target, &mut harness);
        assert_eq!(harness.value, 4, "Left arrow decrements");
    }

    #[test]
    fn release_notes_render_markdown_translate_collapse_and_resize() {
        i18n::set_lang(Lang::En);
        let mut app = seeded_app("notes-markdown");
        let key = RepoKey::new("zen", "focus-clock", None);
        seed_details(&mut app, &key);
        // Rich Markdown release notes for the selected stable release: headings, emphasis,
        // strikethrough, inline/fenced code, task list, blockquote, table and links.
        let body = "# Highlights\n\nSee **Manga paper** and [release notes](docs/notes.md).\n\nKormi Store keeps every release note readable with rich Markdown rendering, including headings, lists, tables, links and code blocks, so long paragraphs wrap naturally across the available width without showing raw syntax. When the window gets narrower the same paragraph has to wrap onto additional lines, which makes the measured height grow and pushes the Release list and README further down the scrollable Details page in a predictable way.\n\n- [x] Ship release\n- [ ] Update docs\n\n```rust\nfn main() {}\n```\n\n| Platform | Status |\n| --- | --- |\n| Windows | Stable |\n\n> Tip: press Ctrl+F\n\n### Fixes\n\n- Fixed [crash](#crash) handling\n- *Smaller* ~~old~~ `inline` code\n";
        {
            let state = app.details.get_mut(&key).unwrap();
            let rel = state.releases.as_mut().unwrap().iter_mut().find(|r| r.id == 201).unwrap();
            rel.body = Some(body.to_string());
        }
        let mut target = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // The notes view is built and laid out from `ui` (offscreen measurement), so its structured
        // content and collapsed height are known before/without painting it.
        let state = app.details.get(&key).unwrap();
        let view = state.notes_markdown.as_ref().expect("release notes Markdown view");
        assert!(view.content_height > 200.0, "content height = {}", view.content_height);
        assert!(state.notes_long, "rich release notes are long");
        assert!((state.notes_area_height - NOTES_COLLAPSED_HEIGHT).abs() < 0.5, "collapsed height = {}", state.notes_area_height);
        assert!(state.notes_full_height > NOTES_COLLAPSED_HEIGHT + 20.0, "full height = {}", state.notes_full_height);
        assert_eq!(view.layout_count(), 1, "paint must reuse the ui-measured layout (same width)");
        let anchors: Vec<&str> = view.outline().iter().map(|e| e.anchor.as_str()).collect();
        assert_eq!(anchors, vec!["highlights", "fixes"]);
        let laid = view.rendered_text();
        for needle in [
            "Highlights",
            "See Manga paper and release notes.",
            "Ship release",
            "Update docs",
            "fn main() {}",
            "Platform",
            "Status",
            "Windows",
            "Stable",
            "Tip: press Ctrl+F",
            "Fixes",
            "Fixed crash handling",
            "Smaller old inline code",
        ] {
            assert!(laid.contains(needle), "missing {needle:?} in laid notes: {laid}");
        }
        for marker in ["**", "##", "```", "~~", "](", "- [x]", "> Tip", "| ---"] {
            assert!(!laid.contains(marker), "raw Markdown {marker:?} visible in laid notes: {laid}");
        }
        let (links, tables, codes, checks, images) = view.item_counts();
        assert!(links >= 2, "links = {links}");
        assert_eq!(tables, 1);
        assert_eq!(codes, 1);
        assert_eq!(checks, 2);
        assert_eq!(images, 0);

        // Expanding grows the in-flow area to the full rendered height without relayouting.
        let collapsed_height = state.notes_area_height;
        app.apply_action(Action::DetailsExpandNotes(true));
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        let expanded = app.details.get(&key).unwrap();
        assert!(expanded.notes_expanded);
        assert!(expanded.notes_area_height > collapsed_height + 20.0, "expanded = {}", expanded.notes_area_height);
        assert!((expanded.notes_area_height - expanded.notes_full_height).abs() < 0.5);
        assert_eq!(expanded.notes_markdown.as_ref().unwrap().layout_count(), 1, "expand only changes the reserved height");
        // Collapsing goes back to the cap.
        app.apply_action(Action::DetailsExpandNotes(false));
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!((app.details.get(&key).unwrap().notes_area_height - NOTES_COLLAPSED_HEIGHT).abs() < 0.5);

        // Translation: a cached Markdown translation switches the rendered view to Chinese.
        app.settings.translation = kormi_core::TranslationSettings {
            provider: TranslationProvider::Google,
            auto_translate_enabled: false,
            auto_translate_target_lang: Some("zh-CN".into()),
            ..Default::default()
        };
        app.tweaks.translation_draft = app.settings.translation.clone();
        let body_hash = crate::translate::content_hash(body.trim());
        let translated = "# 亮点\n\n查看 **漫画纸张** 与 [发布说明](docs/notes.md)。\n\n- [x] 发布版本\n- [ ] 更新文档\n\n```rust\nfn main() {}\n```\n\n### 修复\n\n- *更小* 的 `内联` 代码\n";
        app.translation_cache.insert(
            TranslationKey::new(format!("{}#notes", key.slug()), body_hash, "zh-CN", TranslationProvider::Google),
            translated.to_string(),
        );
        app.apply_action(Action::DetailsToggleNotesTranslation);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        {
            let state = app.details.get(&key).unwrap();
            assert!(state.notes_translation.show_translated && state.notes_translation.is_ready());
            assert_eq!(state.notes_markdown_key.as_ref().map(|(_, translated, _)| *translated), Some(true));
            let view = state.notes_markdown.as_ref().expect("translated notes view");
            let laid = view.rendered_text();
            for needle in ["亮点", "漫画纸张", "发布说明", "发布版本", "更新文档", "修复", "更小", "内联"] {
                assert!(laid.contains(needle), "missing {needle:?} in translated laid notes: {laid}");
            }
            for unwanted in ["Manga paper", "**", "##", "`", "###", "]("] {
                assert!(!laid.contains(unwanted), "unexpected {unwanted:?} in translated notes: {laid}");
            }
            let (links, _tables, _codes, checks, _images) = view.item_counts();
            assert!(links >= 1, "translated links = {links}");
            assert_eq!(checks, 2, "translated task list");
        }
        // Toggling back to Original rebuilds the view from the original Markdown.
        app.apply_action(Action::DetailsToggleNotesTranslation);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        {
            let state = app.details.get(&key).unwrap();
            assert_eq!(state.notes_markdown_key.as_ref().map(|(_, translated, _)| *translated), Some(false));
            let laid = state.notes_markdown.as_ref().unwrap().rendered_text();
            assert!(laid.contains("Highlights") && !laid.contains("亮点"));
        }

        // Expand so the Fixes section is painted, then scroll What's New into view: its rich
        // links are painted, hit-tested and routed (anchors only toast, never open the browser).
        app.apply_action(Action::DetailsExpandNotes(true));
        let mut anchor_hit = None;
        for scroll in [300.0, 500.0, 700.0, 900.0, 1100.0] {
            if let Some(state) = app.details.get_mut(&key) {
                state.scroll = scroll;
                state.scroll_restore = true;
            }
            assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
            let view = app.details.get(&key).unwrap().notes_markdown.as_ref().unwrap();
            if let Some((rect, _url)) = view.hits.links.iter().find(|(_, url)| &**url == "#crash") {
                anchor_hit = Some(*rect);
                break;
            }
        }
        let hit = anchor_hit.expect("anchor link hit rect in painted release notes");
        let view = app.details.get(&key).unwrap().notes_markdown.as_ref().unwrap();
        assert!(view.hits.clickable_at((hit.x + hit.w / 2.0, hit.y + hit.h / 2.0)));
        assert_eq!(crate::markdown::resolve_notes_link(view, "#crash"), crate::markdown::NotesLinkAction::MissingAnchor);
        assert_eq!(
            crate::markdown::resolve_notes_link(view, "docs/notes.md"),
            crate::markdown::NotesLinkAction::Open("https://github.com/zen/focus-clock/blob/main/docs/notes.md".into())
        );

        // Dark theme and a narrow window relayout the notes view without panics.
        let light_height = app.details.get(&key).unwrap().notes_full_height;
        let mut dark_ctx = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark_ctx, &mut target, 2) >= 1);
        assert!(app.details.get(&key).unwrap().notes_markdown.as_ref().unwrap().layout_count() >= 2, "theme change relayouts");
        let mut narrow = Offscreen::new(620.0, 720.0, 1.0).expect("narrow offscreen");
        let mut narrow_ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut narrow_ctx, &mut narrow, 2) >= 1);
        {
            let state = app.details.get(&key).unwrap();
            let view = state.notes_markdown.as_ref().unwrap();
            assert!(view.content_height > 100.0);
            assert_eq!(view.layout_count(), 3, "initial + theme + width relayout; paint reuses the measured layout");
            assert!(
                state.notes_full_height > light_height,
                "narrow wraps more: {} vs {light_height}; layout_count={}; content={}; key widths wide={} narrow={}",
                state.notes_full_height,
                view.layout_count(),
                view.content_height,
                notes_area_width(details_width(&app.settings, 1180.0)),
                notes_area_width(details_width(&app.settings, 620.0))
            );
            assert!(distinct_colors(&narrow) > 30);
        }
    }

    #[test]
    fn clicking_account_and_review_controls_works_offscreen() {
        // Other tests may switch the global UI language while running in parallel: pin English so
        // the click coordinates (laid out from English labels) are deterministic.
        i18n::set_lang(Lang::En);
        let mut app = seeded_app("ui-account-clicks");
        let mut target = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        app.nav.select_top(Screen::Account);
        app.sync_active_screens();
        render(&mut app, &mut ctx, &mut target, 3);
        assert!(!app.account.show_options);

        // "More sign-in options" expands the sign-in methods panel.
        click_at(&mut app, &mut ctx, &mut target, 520.0, 560.0);
        assert!(app.account.show_options, "clicking More sign-in options expands the panel");
        render(&mut app, &mut ctx, &mut target, 2);

        // Switch tabs: Access token, Device code, Browser.
        click_at(&mut app, &mut ctx, &mut target, 965.0, 473.0);
        assert_eq!(app.account.tab, AuthTab::Token, "clicking the Access token tab switches tabs");
        render(&mut app, &mut ctx, &mut target, 2);
        click_at(&mut app, &mut ctx, &mut target, 760.0, 473.0);
        assert_eq!(app.account.tab, AuthTab::Device, "clicking the Device code tab switches tabs");
        render(&mut app, &mut ctx, &mut target, 2);
        click_at(&mut app, &mut ctx, &mut target, 545.0, 473.0);
        assert_eq!(app.account.tab, AuthTab::Browser, "clicking the Browser tab switches tabs");
        render(&mut app, &mut ctx, &mut target, 2);

        // Reviews on Details: the signed-out hint's button jumps to Account.
        let key = RepoKey::new("zen", "focus-clock", None);
        app.nav = Nav::new();
        seed_details(&mut app, &key);
        seed_reviews(&mut app, &key, false);
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.summary = Some(fake_summary());
            rs.items = vec![fake_review(
                "rv_1",
                "alice",
                5,
                12,
                "Love it — replaced three apps for me. The timer is simple and the Manga paper theme is easy on the eyes.",
            )];
            rs.loading = false;
        }
        // What's New renders as a collapsed 220dp Markdown area; scroll a little further so the
        // public review's vote button sits at the same click coordinate as before.
        app.details.get_mut(&key).unwrap().scroll = 1150.0;
        app.details.get_mut(&key).unwrap().scroll_restore = true;
        let mut tall = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        i18n::set_lang(Lang::En);
        render(&mut app, &mut ctx, &mut tall, 4);
        // Click the vote button on the public review while signed out -> sign-in prompt on Account.
        // (y accounts for the release-notes translation toolbar row added to What's New above.)
        click_at(&mut app, &mut ctx, &mut tall, 425.0, 596.0);
        assert_eq!(*app.nav.current(), Screen::Account, "voting signed out opens Account");
        assert!(app.return_after_sign_in);
        assert!(app.details.get(&key).unwrap().reviews.votes.is_empty());
        // Top-bar Back returns to the Details page.
        click_at(&mut app, &mut ctx, &mut tall, 240.0, 66.0);
        assert_eq!(*app.nav.current(), Screen::Details(key.clone()), "back returns to Details");
        assert_eq!(app.nav.sidebar_active(), crate::nav::SidebarItem::Explore);
    }

    #[test]
    fn update_launch_waits_for_registry_scan_and_fresh_installs_keep_current_behavior() {
        let mut app = seeded_app("update-launch-scan");
        let repo = fake_repo(41, "acme", "orca-slicer", "Slicer", 100, 200);
        let key = RepoKey::from_summary(&repo);
        let reg_key = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Orca".to_string();
        let install_loc = "C:\\Users\\me\\AppData\\Local\\Programs\\Orca".to_string();
        let uninstall = format!("\"{install_loc}\\Uninstall Orca.exe\"");
        let mut rec = InstalledAppRecord::new_for_repo(&repo, "Orca", "1.4.305", 1_700_000_000_000);
        let record_id = rec.id.clone();
        rec.registry_key = Some(reg_key.clone());
        rec.install_location = Some(install_loc.clone());
        rec.uninstall_string = Some(uninstall.clone());
        rec.latest_version = Some("1.4.315".into());
        rec.latest_release_tag = Some("v1.4.315".into());
        rec.latest_asset_id = Some(3151);
        rec.latest_asset_name = Some("orca-windows-setup.exe".into());
        rec.latest_asset_url = Some("https://example.test/orca-windows-setup.exe".into());
        rec.latest_asset_size = Some(223_363_328);
        rec.update_available = true;
        app.records = vec![rec];
        let old_registry = || InstalledApp {
            name: "Orca".into(),
            version: Some("1.4.305".into()),
            registry_key: reg_key.clone(),
            install_location: Some(install_loc.clone()),
            uninstall_string: Some(uninstall.clone()),
            ..Default::default()
        };
        app.installed = vec![old_registry()];

        let task_id = 501;
        app.tasks.insert(
            key.clone(),
            DownloadTask {
                id: task_id,
                repo_id: repo.id,
                repo_summary: Some(repo.clone()),
                app_name: "Orca".into(),
                tag: "v1.4.315".into(),
                version: "1.4.315".into(),
                asset_id: 3151,
                asset_name: "orca-windows-setup.exe".into(),
                asset_url: "https://example.test/orca-windows-setup.exe".into(),
                asset_digest: None,
                asset_size: 223_363_328,
                dest: PathBuf::from("orca-windows-setup.exe"),
                stage: TaskStage::Installing,
                downloaded: 223_363_328,
                total: Some(223_363_328),
                digest_verified: false,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        app.on_install_launched(task_id, Ok(()));
        let updated = app.record_by_id(&record_id).expect("existing record retained");
        assert_eq!(app.records.len(), 1, "update must not create a duplicate record");
        assert_eq!(updated.installed_version, "1.4.305", "new version must not be claimed before registry confirms it");
        assert!(updated.update_available, "pending update stays visible until the scan sees the new version");
        assert_eq!(updated.registry_key.as_deref(), Some(reg_key.as_str()));
        assert_eq!(updated.install_location.as_deref(), Some(install_loc.as_str()));
        assert_eq!(updated.latest_asset_name.as_deref(), Some("orca-windows-setup.exe"));
        assert!(app.tasks.is_empty());

        // Installer cancelled / still running: the AfterInstall scan still reports the old
        // registry version, so installed_version stays and the update remains available.
        app.on_installed(ScanReason::AfterInstall, Ok(vec![old_registry()]));
        let updated = app.record_by_id(&record_id).expect("record kept");
        assert_eq!(updated.installed_version, "1.4.305");
        assert!(updated.update_available, "cancelled update keeps update_available");

        // Later scan sees the new version: installed_version advances and update_available clears.
        app.on_installed(
            ScanReason::AfterInstall,
            Ok(vec![InstalledApp {
                version: Some("1.4.315".into()),
                ..old_registry()
            }]),
        );
        let updated = app.record_by_id(&record_id).expect("record kept");
        assert_eq!(updated.installed_version, "1.4.315");
        assert!(!updated.update_available, "scan clears the update once the new version is installed");

        // Fresh install (no existing record) keeps creating the tracked record immediately.
        let fresh_repo = fake_repo(42, "acme", "new-app", "New app", 10, 20);
        let fresh_key = RepoKey::from_summary(&fresh_repo);
        let fresh_task_id = 502;
        app.tasks.insert(
            fresh_key,
            DownloadTask {
                id: fresh_task_id,
                repo_id: fresh_repo.id,
                repo_summary: Some(fresh_repo.clone()),
                app_name: "New App".into(),
                tag: "v2.0.0".into(),
                version: "2.0.0".into(),
                asset_id: 4201,
                asset_name: "new-app-setup.exe".into(),
                asset_url: "https://example.test/new-app-setup.exe".into(),
                asset_digest: None,
                asset_size: 10_000,
                dest: PathBuf::from("new-app-setup.exe"),
                stage: TaskStage::Installing,
                downloaded: 10_000,
                total: Some(10_000),
                digest_verified: false,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        app.on_install_launched(fresh_task_id, Ok(()));
        let fresh = app.record_by_id("acme/new-app").expect("fresh record created on launch");
        assert_eq!(fresh.installed_version, "2.0.0");
        assert!(!fresh.update_available);
        assert!(fresh.registry_key.is_none());
        assert_eq!(fresh.latest_release_tag.as_deref(), Some("v2.0.0"));

        // Stale cached update target that is a runtime payload: never starts a download task.
        let mut stale = InstalledAppRecord::new_for_repo(&repo, "Orca", "1.4.305", 1_700_000_000_000);
        stale.latest_release_tag = Some("v1.4.315".into());
        stale.latest_asset_name = Some("orca-runtime-win32-x64.exe".into());
        stale.latest_asset_url = Some("https://example.test/orca-runtime-win32-x64.exe".into());
        stale.update_available = true;
        app.records = vec![stale.clone()];
        app.tasks.clear();
        app.start_record_update(&stale.id);
        assert!(app.tasks.is_empty(), "payload update target must not start a download");
    }

    #[test]
    fn repo_pages_navigation_state_and_offscreen_rendering() {
        let mut app = seeded_app("wave5-repo-pages");
        let mut target = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        let key = RepoKey::new("zen", "focus-clock", None);

        // ---- Navigation: Details → Issues → Pulls, and Back.
        seed_details(&mut app, &key);
        app.apply_action(Action::OpenRepoIssues(key.clone()));
        assert_eq!(*app.nav.current(), Screen::Issues(key.clone()));
        assert!(app.nav.can_back());
        app.apply_action(Action::OpenRepoPulls(key.clone()));
        assert_eq!(*app.nav.current(), Screen::Pulls(key.clone()));
        app.apply_action(Action::Back);
        assert_eq!(*app.nav.current(), Screen::Issues(key.clone()));

        // ---- Page replies: stale reqs ignored, rows merged/deduped, 10-page cap, errors kept.
        {
            let state = &mut app.issues;
            state.repo = Some(key.clone());
            state.rows.clear();
            state.page = 0;
            state.has_more = false;
            state.loaded_once = false;
            state.req = 100;
            state.loading = true;
        }
        app.on_repo_pages(
            RepoPagesKind::Issues,
            key.clone(),
            99,
            1,
            Ok((rows_from_issues(vec![fake_issue(9, "open", "Stale", "alice")]), false)),
        );
        assert!(app.issues.rows.is_empty() && app.issues.loading, "stale page reply dropped");
        app.on_repo_pages(
            RepoPagesKind::Issues,
            RepoKey::new("other", "repo", None),
            100,
            1,
            Ok((Vec::new(), false)),
        );
        assert!(app.issues.loading, "reply for another repository dropped");
        app.on_repo_pages(
            RepoPagesKind::Issues,
            key.clone(),
            100,
            1,
            Ok((
                rows_from_issues(vec![
                    fake_issue(1, "open", "Timer skips break", "alice"),
                    fake_issue(2, "closed", "Tray icon lost", "bob"),
                ]),
                true,
            )),
        );
        assert_eq!(app.issues.rows.len(), 2);
        assert_eq!(app.issues.page, 1);
        assert!(app.issues.has_more && app.issues.loaded_once && !app.issues.loading && app.issues.error.is_none());
        assert!(!app.issues.is_busy());
        app.issues.more_req = 101;
        app.issues.loading_more = true;
        app.on_repo_pages(
            RepoPagesKind::Issues,
            key.clone(),
            101,
            2,
            Ok((
                rows_from_issues(vec![
                    fake_issue(2, "closed", "Tray icon lost", "bob"),
                    fake_issue(3, "open", "Dark theme contrast", "carol"),
                ]),
                true,
            )),
        );
        let numbers: Vec<u32> = app.issues.rows.iter().map(|r| r.number()).collect();
        assert_eq!(numbers, vec![1, 2, 3], "page 2 merged and deduped");
        assert_eq!(app.issues.page, 2);
        assert!(app.issues.has_more);
        app.issues.more_req = 102;
        app.issues.loading_more = true;
        app.on_repo_pages(RepoPagesKind::Issues, key.clone(), 102, 10, Ok((Vec::new(), true)));
        assert_eq!(app.issues.page, 10);
        assert!(!app.issues.has_more, "pagination capped at 10 pages");
        app.issues.req = 103;
        app.issues.loading = true;
        app.on_repo_pages(RepoPagesKind::Issues, key.clone(), 103, 1, Err(KormiError::Network("offline".into())));
        assert_eq!(app.issues.rows.len(), 3, "rows stay visible after a failed refresh");
        assert!(app.issues.error.is_some() && !app.issues.loading);
        // Filter change while Issues is not the active screen resets only the list (no network).
        app.nav.select_top(Screen::Explore);
        app.issues.req = 77;
        app.apply_action(Action::RepoPagesFilter(RepoPagesKind::Issues, IssueState::Closed));
        assert_eq!(app.issues.filter, IssueState::Closed);
        assert!(app.issues.rows.is_empty() && !app.issues.has_more && !app.issues.loaded_once && app.issues.error.is_none());
        assert_eq!(app.issues.repo.as_ref(), Some(&key));
        // Filter action for the same state is a no-op.
        app.issues.filter = IssueState::Open;
        app.apply_action(Action::RepoPagesFilter(RepoPagesKind::Issues, IssueState::Open));
        assert_eq!(app.issues.filter, IssueState::Open);

        // ---- Issues screen: loaded (has more), closed filtered, skeleton, error, refresh error, empty.
        app.nav.push(Screen::Issues(key.clone()));
        app.sync_active_screens();
        {
            let state = &mut app.issues;
            state.repo = Some(key.clone());
            state.filter = IssueState::Open;
            state.rows = rows_from_issues(vec![
                fake_issue(148, "open", "Timer keeps running after sleep/resume on Windows 11", "alice"),
                fake_issue(141, "open", "Add compact widget mode for the tray", "hubber"),
            ]);
            state.page = 1;
            state.has_more = true;
            state.loading = false;
            state.loading_more = false;
            state.error = None;
            state.loaded_once = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(distinct_colors(&target) > 30);
        let mut dark_ctx = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark_ctx, &mut target, 2) >= 1);
        // Closed filter, loaded, no more pages.
        app.issues.filter = IssueState::Closed;
        app.issues.rows = rows_from_issues(vec![fake_issue(132, "closed", "Tray icon missing after display change", "bob")]);
        app.issues.has_more = false;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        // Empty.
        app.issues.rows.clear();
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        // Loading skeleton (state.loading true keeps ensure from spawning a request).
        app.issues.loaded_once = false;
        app.issues.loading = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        // First-load error.
        app.issues.loading = false;
        app.issues.error = Some(KormiError::Network("offline".into()));
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        // Refresh error with rows still visible + load-more spinner.
        app.issues.rows = rows_from_issues(vec![fake_issue(148, "open", "Timer keeps running after sleep/resume", "alice")]);
        app.issues.has_more = true;
        app.issues.loading_more = true;
        app.issues.loaded_once = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.issues.loading_more = false;
        app.issues.error = None;

        // ---- Pull requests: open (draft + regular), closed/merged, empty, loading.
        app.nav = Nav::new();
        app.nav.push(Screen::Details(key.clone()));
        app.nav.push(Screen::Pulls(key.clone()));
        app.sync_active_screens();
        {
            let state = &mut app.pulls;
            state.repo = Some(key.clone());
            state.filter = IssueState::Open;
            state.rows = rows_from_pulls(vec![
                fake_pull(152, "open", "feat: add compact widget mode", false, None, "hubber"),
                fake_pull(149, "open", "wip: migrate stats to Manga panels", true, None, "inkwell"),
            ]);
            state.page = 1;
            state.has_more = true;
            state.loading = false;
            state.error = None;
            state.loaded_once = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(distinct_colors(&target) > 30);
        app.pulls.filter = IssueState::Closed;
        app.pulls.rows = rows_from_pulls(vec![
            fake_pull(144, "closed", "fix: tray icon after display change", false, Some("2026-11-28T10:00:00Z"), "bob"),
            fake_pull(143, "closed", "chore: drop legacy theme", false, None, "alice"),
        ]);
        app.pulls.has_more = false;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.pulls.rows.clear();
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.pulls.loaded_once = false;
        app.pulls.loading = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.pulls.loading = false;

        // ---- Forgejo repositories show the localized GitHub-only notice instead of a list.
        let forge_key = RepoKey::new("lumen", "forge-notes", Some("codeberg.org".into()));
        app.issues.reset_for(&forge_key);
        app.nav.push(Screen::Issues(forge_key.clone()));
        app.sync_active_screens();
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(app.issues.rows.is_empty() && !app.issues.loading);
    }

    #[test]
    fn developer_profile_state_cache_and_offscreen_rendering() {
        let mut app = seeded_app("wave5-dev-profile");
        let mut target = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        let profile = fake_profile("OctoCat", Some("The Octocat"));

        // ---- Pending load renders the skeleton without spawning a request.
        app.nav.push(Screen::DeveloperProfile { username: "octocat".into() });
        app.sync_active_screens();
        app.dev_profile.reset_for("octocat");
        app.dev_profile.req = 7;
        app.dev_profile.loading = true;
        app.dev_profile.repos_loading = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // Stale reply ignored; matching reply fills profile + first repos page + cache.
        app.on_dev_profile("octocat".into(), 6, Ok(profile.clone()), Some(Ok(seeded_items())));
        assert!(app.dev_profile.loading, "stale profile reply dropped");
        app.on_dev_profile("octocat".into(), 7, Ok(profile.clone()), Some(Ok(seeded_items())));
        assert!(!app.dev_profile.loading && !app.dev_profile.repos_loading && !app.dev_profile.is_busy());
        assert_eq!(app.dev_profile.display_login(), "OctoCat");
        assert_eq!(app.dev_profile.repos.len(), 6);
        assert!(!app.dev_profile.repos_has_more);
        assert!(app.profile_cache.peek("octocat").is_some());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(distinct_colors(&target) > 30);
        let mut dark_ctx = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark_ctx, &mut target, 2) >= 1);

        // ---- Load more page: stale reply ignored, page merges, 10-page cap updates cache.
        {
            let state = &mut app.dev_profile;
            state.repos.clear();
            state.repos_page = 1;
            state.repos_has_more = true;
            state.repos_req = 20;
            state.repos_loading = true;
        }
        app.on_dev_profile_repos("octocat".into(), 19, 2, Ok(seeded_items()));
        assert!(app.dev_profile.repos_loading && app.dev_profile.repos.is_empty(), "stale repos reply dropped");
        let page2: Vec<RepoSummary> = (0..30)
            .map(|i| fake_repo(100 + i, "octocat", &format!("repo-{i}"), "desc", 1, 1))
            .collect();
        app.on_dev_profile_repos("octocat".into(), 20, 2, Ok(page2));
        assert!(!app.dev_profile.repos_loading);
        assert_eq!(app.dev_profile.repos.len(), 30);
        assert_eq!(app.dev_profile.repos_page, 2);
        assert!(app.dev_profile.repos_has_more);
        app.dev_profile.repos_req = 21;
        app.dev_profile.repos_loading = true;
        app.on_dev_profile_repos("octocat".into(), 21, 10, Ok(Vec::new()));
        assert_eq!(app.dev_profile.repos_page, 10);
        assert!(!app.dev_profile.repos_has_more, "profile repos capped at 10 pages");
        assert!(app.profile_cache.peek("octocat").is_some());

        // ---- Repos error keeps the profile visible; load-more spinner renders.
        app.dev_profile.req = 30;
        app.dev_profile.loading = true;
        app.dev_profile.repos_loading = true;
        app.on_dev_profile("octocat".into(), 30, Ok(profile.clone()), Some(Err(KormiError::Network("offline".into()))));
        assert!(app.dev_profile.profile.is_some() && app.dev_profile.repos_error.is_some() && app.dev_profile.repos.is_empty());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.dev_profile.repos_error = None;
        app.dev_profile.repos = vec![fake_repo(1, "octocat", "hello", "d", 1, 1)];
        app.dev_profile.repos_has_more = true;
        app.dev_profile.repos_loading = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.dev_profile.repos_loading = false;

        // ---- Another user with no bio/meta/name and no repos renders the minimal/empty state.
        app.dev_profile.reset_for("hubber");
        app.dev_profile.req = 40;
        app.dev_profile.loading = true;
        app.dev_profile.repos_loading = true;
        app.nav.push(Screen::DeveloperProfile { username: "Hubber".into() });
        app.sync_active_screens();
        let mut other = fake_profile("hubber", None);
        other.account_type = Some("User".into());
        other.bio = None;
        other.company = None;
        other.location = None;
        other.blog = None;
        other.created_at = None;
        app.on_dev_profile("hubber".into(), 40, Ok(other), Some(Ok(Vec::new())));
        assert_eq!(app.dev_profile.repos.len(), 0);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // ---- Opening a cached profile applies it synchronously (no loading flags, no network).
        app.nav.select_top(Screen::Explore);
        app.sync_active_screens();
        app.apply_action(Action::OpenDeveloperProfile("@OctoCat".into()));
        assert_eq!(*app.nav.current(), Screen::DeveloperProfile { username: "OctoCat".into() });
        assert_eq!(app.dev_profile.username, "OctoCat");
        assert_eq!(app.dev_profile.profile.as_ref().map(|p| p.login.as_str()), Some("OctoCat"));
        assert!(!app.dev_profile.loading && !app.dev_profile.repos_loading && app.dev_profile.error.is_none());
        assert_eq!(app.dev_profile.repos_page, 10, "cached entry keeps its loaded pages");
        // Clicking a repo card of the same profile keeps state; back returns to Explore.
        app.apply_action(Action::Back);
        assert_eq!(*app.nav.current(), Screen::Explore);
        // Opening the same profile again reuses loaded state.
        app.apply_action(Action::OpenDeveloperProfile("octocat".into()));
        assert_eq!(*app.nav.current(), Screen::DeveloperProfile { username: "octocat".into() });
        assert!(app.dev_profile.profile.is_some() && !app.dev_profile.loading);

        // ---- Profile error renders with Retry / Open on GitHub (no network on render).
        app.dev_profile.req = 55;
        app.dev_profile.loading = true;
        app.dev_profile.repos_loading = true;
        app.on_dev_profile("octocat".into(), 55, Err(KormiError::NotFound("octocat".into())), None);
        assert!(app.dev_profile.profile.is_none() && app.dev_profile.error.is_some() && !app.dev_profile.loading);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        // Unknown username normalization: invalid handles don't navigate.
        app.nav.select_top(Screen::Explore);
        app.apply_action(Action::OpenDeveloperProfile("not a login".into()));
        assert_eq!(*app.nav.current(), Screen::Explore);
        // Self profile cache TTL boundary is covered by profile unit tests.
        let _ = PROFILE_CACHE_TTL_MS;
    }

    #[test]
    fn sources_tokens_and_tweaks_sources_without_network() {
        let mut app = seeded_app("wave5-sources");
        let mut target = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);

        // ---- Tweaks → Sources lazily loads stored tokens (in-memory store: no disk/DPAPI/network).
        app.nav.select_top(Screen::Tweaks);
        app.sync_active_screens();
        app.tweaks.section = TweaksSection::Sources;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(pump_until(&mut app, |a| !a.tweaks.host_tokens_loading && a.tweaks.host_tokens.is_some()));
        assert!(app.tweaks.host_tokens.as_ref().unwrap().is_empty());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);

        // ---- Custom host validation.
        app.tweaks.source_host_input = "  ".into();
        app.apply_action(Action::AddCustomHost);
        assert_eq!(app.tweaks.source_error, Some("sources_error_empty"));
        app.tweaks.source_host_input = "https://git.example.com/path".into();
        app.apply_action(Action::AddCustomHost);
        assert_eq!(app.tweaks.source_error, Some("sources_error_invalid"));
        app.tweaks.source_host_input = "codeberg.org".into();
        app.apply_action(Action::AddCustomHost);
        assert_eq!(app.tweaks.source_error, Some("sources_error_builtin"));
        app.tweaks.source_host_input = "  Git.Example.com  ".into();
        app.apply_action(Action::AddCustomHost);
        assert_eq!(app.tweaks.source_host_input, "");
        assert_eq!(app.tweaks.source_error, None);
        assert_eq!(app.settings.custom_forge_hosts, vec!["git.example.com".to_string()]);
        app.tweaks.source_host_input = "git.example.com".into();
        app.apply_action(Action::AddCustomHost);
        assert_eq!(app.tweaks.source_error, Some("sources_error_duplicate"));
        assert!(pump_until(&mut app, |a| {
            a.store.load_settings().custom_forge_hosts.iter().any(|h| h == "git.example.com")
        }), "custom host persisted");

        // ---- Token form validation.
        app.tweaks.token_host = "codeberg.org".into();
        app.tweaks.token_input = "   ".into();
        app.apply_action(Action::SaveHostToken);
        assert_eq!(app.tweaks.token_error, Some("host_tokens_validation_token_required"));
        app.tweaks.token_input = "short".into();
        app.apply_action(Action::SaveHostToken);
        assert_eq!(app.tweaks.token_error, Some("host_tokens_validation_token_short"));
        app.tweaks.token_input = "has space inside".into();
        app.apply_action(Action::SaveHostToken);
        assert_eq!(app.tweaks.token_error, Some("host_tokens_validation_token_invalid"));
        app.tweaks.token_host = "not-in-options.example".into();
        app.tweaks.token_input = "cb_pat_1234567890".into();
        app.apply_action(Action::SaveHostToken);
        assert_eq!(app.tweaks.token_error, Some("host_tokens_validation_host_invalid"));
        assert!(!app.tweaks.token_saving);

        // ---- Valid save: stored + client token map updated + list refreshed with a masked token.
        app.tweaks.token_host = "codeberg.org".into();
        app.tweaks.token_label = "Work laptop".into();
        app.tweaks.token_input = "cb_pat_1234567890".into();
        app.apply_action(Action::SaveHostToken);
        assert!(app.tweaks.token_saving);
        assert!(pump_until(&mut app, |a| {
            !a.tweaks.token_saving
                && a.tweaks.host_tokens.as_ref().is_some_and(|rows| rows.iter().any(|r| r.host == "codeberg.org"))
        }), "token saved + list refreshed");
        let rows = app.tweaks.host_tokens.clone().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].host, "codeberg.org");
        assert_eq!(rows[0].name, "Work laptop");
        assert_eq!(rows[0].masked, "cb_p…7890");
        assert!(!rows[0].masked.contains("123456"));
        assert!(rows[0].created_ms.is_some());
        assert_eq!(app.client.host_token("codeberg.org").as_deref(), Some("cb_pat_1234567890"));
        assert_eq!(app.token_store.host_tokens().len(), 1);
        assert_eq!(app.tweaks.token_input, "");
        assert_eq!(app.tweaks.token_label, "");
        assert_eq!(app.tweaks.token_error, None);
        assert_eq!(app.tweaks.token_error_line, None);
        let saved_toast = tf("host_tokens_saved", &["codeberg.org"]);
        assert_eq!(app.toasts.last().map(|t| t.text.as_str()), Some(saved_toast.as_str()));

        // Second token on the custom host (unnamed) → populated Sources section renders light/dark.
        app.tweaks.token_host = "git.example.com".into();
        app.tweaks.token_label.clear();
        app.tweaks.token_input = "ghp_abcdefghijklmnop".into();
        app.apply_action(Action::SaveHostToken);
        assert!(pump_until(&mut app, |a| {
            !a.tweaks.token_saving && a.tweaks.host_tokens.as_ref().is_some_and(|rows| rows.len() == 2)
        }), "second token saved");
        assert_eq!(app.client.host_token("git.example.com").as_deref(), Some("ghp_abcdefghijklmnop"));
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(distinct_colors(&target) > 30);
        let mut dark_ctx = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark_ctx, &mut target, 2) >= 1);

        // ---- Inline error + loading/error list states render.
        app.tweaks.source_error = Some("sources_error_invalid");
        app.tweaks.token_error = Some("host_tokens_validation_token_short");
        app.tweaks.token_error_line = Some("Couldn't save token for codeberg.org: offline".into());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.tweaks.source_error = None;
        app.tweaks.token_error = None;
        app.tweaks.token_error_line = None;
        app.tweaks.host_tokens = None;
        app.tweaks.host_tokens_error = Some("Couldn't decrypt tokens".into());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.tweaks.host_tokens_error = None;
        app.tweaks.host_tokens_loading = true;
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.tweaks.host_tokens_loading = false;
        app.apply_action(Action::RefreshHostTokens);
        assert!(pump_until(&mut app, |a| {
            !a.tweaks.host_tokens_loading && a.tweaks.host_tokens.as_ref().is_some_and(|r| r.len() == 2)
        }));

        // ---- Removing custom hosts: built-ins ignored; host with token confirms then removes both.
        app.apply_action(Action::RemoveCustomHost("codeberg.org".into()));
        assert!(app.dialog_request.is_none(), "built-in hosts are not custom sources");
        assert!(app.settings.custom_forge_hosts.iter().any(|h| h == "git.example.com"));
        app.apply_action(Action::RemoveCustomHost("git.example.com".into()));
        assert_eq!(app.dialog_request, Some(DialogKind::RemoveCustomSource { host: "git.example.com".into() }));
        app.dialog_request = None;
        app.dialog = Some(DialogKind::RemoveCustomSource { host: "git.example.com".into() });
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.dialog = None;
        app.confirm_dialog(DialogKind::RemoveCustomSource { host: "git.example.com".into() });
        assert!(app.settings.custom_forge_hosts.is_empty());
        assert!(pump_until(&mut app, |a| {
            a.client.host_token("git.example.com").is_none()
                && a.tweaks.host_tokens.as_ref().is_some_and(|rows| rows.len() == 1 && rows[0].host == "codeberg.org")
        }), "custom host token deleted + list refreshed");
        assert!(pump_until(&mut app, |a| a.store.load_settings().custom_forge_hosts.is_empty()), "host removal persisted");

        // Custom host without a token is removed immediately (no dialog).
        app.tweaks.source_host_input = "forge.example.org".into();
        app.apply_action(Action::AddCustomHost);
        assert_eq!(app.settings.custom_forge_hosts, vec!["forge.example.org".to_string()]);
        assert!(pump_until(&mut app, |a| {
            a.store.load_settings().custom_forge_hosts.iter().any(|h| h == "forge.example.org")
        }));
        app.apply_action(Action::RemoveCustomHost("forge.example.org".into()));
        assert!(app.settings.custom_forge_hosts.is_empty());
        assert!(app.dialog_request.is_none());
        assert!(pump_until(&mut app, |a| a.store.load_settings().custom_forge_hosts.is_empty()));

        // ---- Deleting a stored token uses the confirm dialog.
        app.apply_action(Action::DeleteHostTokenRequest("codeberg.org".into()));
        assert_eq!(app.dialog_request, Some(DialogKind::DeleteHostToken { host: "codeberg.org".into() }));
        app.dialog_request = None;
        app.dialog = Some(DialogKind::DeleteHostToken { host: "codeberg.org".into() });
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.dialog = None;
        app.confirm_dialog(DialogKind::DeleteHostToken { host: "codeberg.org".into() });
        assert!(pump_until(&mut app, |a| {
            a.client.host_token("codeberg.org").is_none()
                && a.tweaks.host_tokens.as_ref().is_some_and(|rows| rows.is_empty())
        }), "token deleted + list refreshed");
        assert!(app.token_store.host_tokens().is_empty());
    }

    #[test]
    fn hidden_repos_filter_discovery_persist_and_search_source_without_network() {
        let mut app = seeded_app("wave5-hidden-source");
        let mut target = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        let items = seeded_items();
        let hidden_repo = items[0].clone(); // zen/focus-clock, id 11
        let key = RepoKey::from_summary(&hidden_repo);
        let title = hidden_repo.display_title().to_string();

        // Seed discovery surfaces + non-discovery lists.
        app.explore.items = items.clone();
        let chart_kind = ChartKind::Category(crate::state::ChartTab::Trending.category());
        app.charts.slots.insert(
            (chart_kind, app.browse_platform),
            crate::state::ChartSlot { items: items.clone(), loaded: true, ..Default::default() },
        );
        app.search.items = items.clone();
        app.search.query = "clock".into();
        app.search.submitted = "clock".into();
        app.search.searched = true;
        app.search.total = Some(items.len() as u32);
        app.search.origin = Some(kormi_core::SearchOrigin::Backend);
        app.favourites = vec![FavoriteRepo {
            repo_id: hidden_repo.id,
            repo_name: hidden_repo.name.clone(),
            repo_owner: hidden_repo.owner.login.clone(),
            repo_url: "https://github.com/zen/focus-clock".into(),
            ..Default::default()
        }];
        let now = now_ms();
        app.starred = vec![StarredRepository::from_summary(&hidden_repo, Some(now), now)];
        app.recent = vec![RecentlyViewed::from_summary(&hidden_repo, now)];

        // ---- Hide request opens the confirm dialog with the repository title.
        app.apply_action(Action::HideRepoRequest(key.clone()));
        match app.dialog_request.clone() {
            Some(DialogKind::HideRepo { key: k, app_name }) => {
                assert_eq!(k, key);
                assert_eq!(app_name, title);
            }
            other => panic!("unexpected dialog request: {other:?}"),
        }
        app.dialog_request = None;
        app.dialog = Some(DialogKind::HideRepo { key: key.clone(), app_name: title.clone() });
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        app.dialog = None;

        // ---- Confirm: hidden immediately, removed from discovery, other lists untouched.
        seed_details(&mut app, &key);
        app.confirm_dialog(DialogKind::HideRepo { key: key.clone(), app_name: title.clone() });
        assert_eq!(app.settings.hidden_repos.len(), 1);
        assert_eq!(app.settings.hidden_repos[0].repo_id, 11);
        assert_eq!(app.settings.hidden_repos[0].repo_name, "focus-clock");
        assert_eq!(app.settings.hidden_repos[0].repo_owner, "zen");
        assert!(app.explore.items.iter().all(|r| r.id != 11));
        assert_eq!(app.explore.items.len(), items.len() - 1);
        assert!(app.search.items.iter().all(|r| r.id != 11));
        assert!(app.charts.slots.values().all(|s| s.items.iter().all(|r| r.id != 11)));
        assert_eq!(app.favourites.len(), 1, "favourites untouched");
        assert_eq!(app.starred.len(), 1, "starred untouched");
        assert_eq!(app.recent.len(), 1, "recent untouched");
        assert!(app.is_key_hidden(&key));
        let hidden_toast = tf("hide_repository_done", &[&title]);
        assert_eq!(app.toasts.last().map(|t| t.text.as_str()), Some(hidden_toast.as_str()));
        // Details stays reachable and renders with the Hidden badge + Unhide action.
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(pump_until(&mut app, |a| {
            a.store.load_settings().hidden_repos.iter().any(|h| h.repo_id == 11 && h.repo_name == "focus-clock")
        }), "hidden repo persisted");
        assert_eq!(app.settings.hidden_repos.len(), 1);

        // ---- Discovery results are filtered on arrival.
        app.explore.req = 700;
        app.on_explore(1, 700, Ok(kormi_core::ExplorePage { repos: items.clone(), page: 1, has_more: false }));
        assert_eq!(app.explore.items.len(), items.len() - 1);
        app.search.req = 701;
        app.on_search(
            1,
            701,
            Ok(kormi_core::SearchResult {
                items: items.clone(),
                page: 1,
                total_count: Some(items.len() as u32),
                origin: kormi_core::SearchOrigin::GitHub,
                ..Default::default()
            }),
        );
        assert_eq!(app.search.items.len(), items.len() - 1);
        if let Some(slot) = app.charts.slots.get_mut(&(chart_kind, app.browse_platform)) {
            slot.req = 702;
            slot.loading = true;
            slot.items.clear();
        }
        app.on_chart(chart_kind, app.browse_platform, 702, Ok(items.clone()));
        let slot = app.charts.slots.get(&(chart_kind, app.browse_platform)).unwrap();
        assert!(slot.items.iter().all(|r| r.id != 11) && slot.items.len() == items.len() - 1);

        // ---- Hidden repositories list in Tweaks → Storage renders and unhide persists.
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Storage;
        app.sync_active_screens();
        app.tweaks.host_tokens = Some(Vec::new());
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        let mut dark_ctx = seeded_context(&app, true);
        assert!(render(&mut app, &mut dark_ctx, &mut target, 2) >= 1);
        app.apply_action(Action::UnhideRepo(11));
        assert!(app.settings.hidden_repos.is_empty());
        assert!(!app.is_key_hidden(&key));
        assert!(pump_until(&mut app, |a| a.store.load_settings().hidden_repos.is_empty()), "unhide persisted");
        // Unhide all clears multiple hidden entries in one go.
        app.settings.add_hidden(crate::sources::hidden_from_summary(&items[0], now_ms()));
        app.settings.add_hidden(crate::sources::hidden_from_summary(&items[1], now_ms()));
        app.apply_action(Action::UnhideAllRepos);
        assert!(app.settings.hidden_repos.is_empty());
        assert!(pump_until(&mut app, |a| a.store.load_settings().hidden_repos.is_empty()));
        assert_eq!(app.toasts.last().map(|t| t.text.as_str()), Some(tr("hidden_repositories_unhidden_all_snackbar")));

        // ---- Search source selector: options + state-only switch when no query is submitted.
        let mut fresh = seeded_app("wave5-search-source");
        fresh.nav.select_top(Screen::Search);
        fresh.sync_active_screens();
        let options = source_options(&fresh.settings.custom_forge_hosts);
        assert_eq!(options[0].0, "github.com");
        assert!(options.iter().any(|(h, _)| h == "codeberg.org"));
        fresh.apply_action(Action::SearchSource("Codeberg.org".into()));
        assert_eq!(fresh.search.source, "codeberg.org");
        assert!(!fresh.search.loading && fresh.search.items.is_empty());
        fresh.apply_action(Action::SearchSource("not a host".into()));
        assert_eq!(fresh.search.source, "codeberg.org", "invalid host ignored");
        // Seeded Forgejo results render with the source selector + note (no load spawned).
        fresh.search.query = "focus".into();
        fresh.search.submitted = "focus".into();
        fresh.search.searched = true;
        fresh.search.items = seeded_items();
        fresh.search.origin = Some(kormi_core::SearchOrigin::Forgejo);
        let mut target2 = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        let mut ctx2 = seeded_context(&fresh, false);
        assert!(render(&mut fresh, &mut ctx2, &mut target2, 2) >= 1);
        // Platform / sort toggles are ignored for Forgejo sources (no reload, no network).
        fresh.apply_action(Action::SearchPlatform(kormi_core::DiscoveryPlatform::Windows));
        fresh.apply_action(Action::SearchSort(kormi_core::SortBy::MostStars));
        assert!(!fresh.search.loading);
        assert_eq!(fresh.search.items.len(), seeded_items().len());
        // Removing a custom host that the search screen points at resets the source (no reload here
        // because the submitted query is cleared first).
        fresh.search.searched = false;
        fresh.settings.custom_forge_hosts = vec!["git.example.com".into()];
        fresh.apply_action(Action::SearchSource("git.example.com".into()));
        assert_eq!(fresh.search.source, "git.example.com");
        fresh.apply_action(Action::RemoveCustomHost("git.example.com".into()));
        assert_eq!(fresh.search.source, "github.com");
        assert_eq!(*fresh.nav.current(), Screen::Search);
        assert!(render(&mut fresh, &mut ctx2, &mut target2, 1) >= 1);
    }

    #[test]
    fn wave6_readme_outline_prefs_and_notification_hooks_in_tests() {
        let mut app = seeded_app("wave6-outline-prefs");
        let mut target = Offscreen::new(1240.0, 960.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);

        // ---- README outline is populated by layout; the Details toolbar renders it.
        let key = RepoKey::new("zen", "focus-clock", None);
        seed_details(&mut app, &key);
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        // The README is below the fold: scroll down so the custom area paints and lays out.
        if let Some(state) = app.details.get_mut(&key) {
            state.scroll = 6000.0;
            state.scroll_restore = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 4) >= 1);
        {
            let view = app.details.get(&key).and_then(|s| s.markdown.as_ref()).expect("README view");
            let anchors: Vec<&str> = view.outline().iter().map(|e| e.anchor.as_str()).collect();
            assert_eq!(anchors, vec!["focus-clock", "features", "install", "notes"], "outline = {anchors:?}");
            assert!(view.anchor_offset("install").is_some());
            assert!(view.anchor_offset("nope").is_none());
            let install = view.anchor_offset("install").unwrap();
            let features = view.anchor_offset("features").unwrap();
            assert!(install > features);
        }
        // Re-render back near the README: the Outline trigger is shown in its toolbar.
        if let Some(state) = app.details.get_mut(&key) {
            state.scroll = 1500.0;
            state.scroll_restore = true;
        }
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        assert!(distinct_colors(&target) > 30);
        // Missing-anchor links show a toast (never open the browser).
        app.apply_action(Action::DetailsAnchorMissing);
        let missing_toast = tr("readme_anchor_missing");
        assert_eq!(app.toasts.last().map(|t| t.text.as_str()), Some(missing_toast));

        // ---- Notification hooks are safe in tests: notifications are never created.
        assert!(app.notifications.is_none() && app.tray.is_none());
        let repo = app.explore.items[0].clone();
        app.records = vec![InstalledAppRecord::new_for_repo(&repo, "Focus Clock", "1.0.0", now_ms())];
        app.library.checking = true;
        app.library.checks_pending = 1;
        app.library.checks_total = 1;
        app.library.checks_found = 0;
        app.on_update_checked(
            RepoKey::from_summary(&repo),
            Ok(Some(UpdatePick {
                release_id: 9,
                tag: "v2.0.0".into(),
                asset_id: 90,
                asset_name: "focus-clock_2.0.0_x64.msi".into(),
                asset_url: "https://example.test/focus-clock_2.0.0_x64.msi".into(),
                asset_size: 1_000_000,
                asset_digest: None,
                published_at: None,
            })),
        );
        assert!(!app.library.checking);
        assert_eq!(app.library.checks_found, 1);
        assert!(app.notifications.is_none(), "tests never touch system notifications");
        let updates_toast = tf("toast_updates_found", &["1"]);
        assert_eq!(app.toasts.last().map(|t| t.text.as_str()), Some(updates_toast.as_str()));
        for key in [
            "readme_outline",
            "readme_anchor_missing",
            "notify_installer_title",
            "notify_installer_body",
            "notify_updates_title",
            "notify_updates_body",
            "tray_show",
            "tray_quit",
        ] {
            assert!(crate::i18n::has_key(key), "missing {key}");
        }

        // ---- App-local sidecar: saved window geometry + search source are loaded at startup.
        let root = app.store.root().to_path_buf();
        assert!(app.saved_window().is_none());
        let saved = WindowState { width: 1440.0, height: 900.0, x: Some(40.0), y: Some(60.0) };
        crate::prefs::save_prefs(
            &root,
            &AppPrefs { window: Some(saved.clone()), search_source: Some("codeberg.org".into()) },
        )
        .expect("save sidecar");
        let reloaded = KormiApp::new_with(Store::open(root.clone()).expect("temp store"), false);
        assert_eq!(reloaded.saved_window(), Some(saved.clone()));
        assert_eq!(reloaded.search.source, "codeberg.org");
        assert!(reloaded.notifications.is_none() && reloaded.tray.is_none());
        // Unknown / removed search source in the sidecar falls back to GitHub at startup.
        crate::prefs::save_prefs(
            &root,
            &AppPrefs { window: None, search_source: Some("not-configured.example".into()) },
        )
        .unwrap();
        let fallback = KormiApp::new_with(Store::open(root.clone()).unwrap(), false);
        assert_eq!(fallback.search.source, "github.com");
        assert!(fallback.saved_window().is_none());

        // ---- Search source selection persists asynchronously in window.json.
        let mut fresh = seeded_app("wave6-search-source-prefs");
        fresh.nav.select_top(Screen::Search);
        fresh.sync_active_screens();
        fresh.tweaks.source_host_input = "git.example.com".into();
        fresh.apply_action(Action::AddCustomHost);
        fresh.apply_action(Action::SearchSource("git.example.com".into()));
        assert_eq!(fresh.search.source, "git.example.com");
        let fresh_root = fresh.store.root().to_path_buf();
        assert!(pump_until(&mut fresh, |_| {
            crate::prefs::load_prefs(&fresh_root).search_source.as_deref() == Some("git.example.com")
        }), "search source persisted");
        // Removing the custom host resets the source to GitHub and persists that too.
        fresh.apply_action(Action::RemoveCustomHost("git.example.com".into()));
        assert_eq!(fresh.search.source, "github.com");
        assert!(pump_until(&mut fresh, |_| {
            crate::prefs::load_prefs(&fresh_root).search_source.as_deref() == Some("github.com")
        }), "reset search source persisted");
    }

    #[test]
    fn classic_personality_switches_renders_and_persists_offscreen() {
        use kormi_core::{Accent, Personality, ThemeMode};
        let mut app = seeded_app("wave6-classic");
        let mut target = Offscreen::new(1240.0, 820.0, 1.0).expect("offscreen");
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Appearance;
        let mut ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert_eq!(app.resolved.light.personality, Personality::Manga);

        // Switch to Classic (light) and persist.
        app.settings.personality = Personality::Classic;
        app.settings.is_dark_theme = Some(false);
        app.settings.accent = Accent::Cobalt;
        app.settings.theme_mode = ThemeMode::System;
        app.on_settings_changed();
        assert_eq!(app.resolved.light.personality, Personality::Classic);
        assert_eq!(app.resolved.appearance, cpui::Appearance::Light);
        assert!(app.resolved.light.is_classic());
        assert_eq!(app.resolved.light.cpui_theme().radius, 12.0);
        assert_eq!(app.resolved.light.screentone_opacity, 0.0);
        let root = app.store.root().to_path_buf();
        assert!(pump_until(&mut app, |_a| {
            app_store_personality(&root) == Personality::Classic
        }), "personality persisted to settings.json");
        assert!(render(&mut app, &mut ctx, &mut target, 3) >= 1);
        assert!(distinct_colors(&target) > 30, "classic appearance renders");
        // Classic controls: Mode + AMOLED are available; Explore renders in Classic light.
        app.nav.select_top(Screen::Explore);
        app.sync_active_screens();
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(distinct_colors(&target) > 30);
        // Classic dark with True black (AMOLED).
        app.settings.is_dark_theme = Some(true);
        app.settings.amoled = true;
        app.on_settings_changed();
        assert_eq!(app.resolved.appearance, cpui::Appearance::Dark);
        assert_eq!(app.resolved.dark.background, cpui::Color::hex(0x000000));
        assert_eq!(app.resolved.dark.panel, cpui::Color::hex(0x000000));
        assert_eq!(app.resolved.dark.personality, Personality::Classic);
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 2);
        settle_theme(&mut app, &mut dark_ctx, &mut target);
        assert!(render(&mut app, &mut dark_ctx, &mut target, 3) >= 1);
        assert!(distinct_colors(&target) > 30, "classic AMOLED dark renders");
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Appearance;
        assert!(render(&mut app, &mut dark_ctx, &mut target, 2) >= 1);
        // Switching back to Manga restores square corners and screentone and persists.
        app.settings.personality = Personality::Manga;
        app.settings.theme_mode = ThemeMode::Light;
        app.settings.manga_paper = kormi_core::MangaPaper::Day;
        app.on_settings_changed();
        assert_eq!(app.resolved.light.personality, Personality::Manga);
        assert_eq!(app.resolved.light.cpui_theme().radius, 0.0);
        assert_eq!(app.resolved.light.screentone_opacity, 0.16);
        let mut light_ctx = seeded_context(&app, false);
        settle_theme(&mut app, &mut light_ctx, &mut target);
        assert!(render(&mut app, &mut light_ctx, &mut target, 3) >= 1);
        assert!(pump_until(&mut app, |_a| app_store_personality(&root) == Personality::Manga));
    }

    #[test]
    fn prefs_async_saves_and_close_flush_are_serialized() {
        let mut app = seeded_app("wave6-prefs-race");
        let root = app.store.root().to_path_buf();
        // Occupy the shared store-writer queue so an older async prefs snapshot is still pending
        // when the synchronous close flush is requested.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        spawn_store_write(move || {
            let _ = entered_tx.send(());
            let _ = gate_rx.recv_timeout(Duration::from_secs(5));
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).expect("gate job entered");

        app.prefs.search_source = Some("codeberg.org".into());
        app.save_prefs_async(); // stale snapshot queued behind the gate
        // Newer state (as if the window moved) followed by a synchronous close flush.
        app.prefs.search_source = Some("github.com".into());
        app.prefs.window = Some(WindowState { width: 900.0, height: 640.0, x: Some(12.0), y: Some(34.0) });
        let _ = gate_tx.send(());
        app.flush_prefs();

        let loaded = crate::prefs::load_prefs(&root);
        assert_eq!(loaded.search_source.as_deref(), Some("github.com"), "older async snapshot ran first");
        assert_eq!(
            loaded.window,
            Some(WindowState { width: 900.0, height: 640.0, x: Some(12.0), y: Some(34.0) }),
            "close flush is the last write"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temp files left: {leftovers:?}");
    }

    #[test]
    fn title_row_divider_is_uniform_across_width_at_scale_1_5() {
        use crate::ui::shell::{CAPTION_BUTTON_WIDTH, CAPTION_HEIGHT};
        let mut app = seeded_app("wave6-title-divider-150");
        let (w, h, scale) = (1180.0_f32, 760.0_f32, 1.5_f32);
        let mut target = Offscreen::new(w, h, scale).expect("offscreen 1.5x");
        let mut ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        let snap = target.snapshot();
        let sw = snap.width as usize;
        assert_eq!((snap.width, snap.height), ((w * scale) as u32, (h * scale) as u32));
        // Manga Day page background and CPUI MenuBar's own 1px rule colour (theme border).
        let bg = 0x00f1_eadc;
        let rule = 0x0069_5f50;
        let pixel = |x: usize, y: usize| snap.pixels[y * sw + x] & 0x00ff_ffff;
        // One column under the (empty stretch of the) menu bar and one in the padding of each
        // caption button, away from its glyph.
        let cap_left = w - CAPTION_BUTTON_WIDTH * 3.0;
        let mut columns = vec![(300.0 * scale) as usize];
        for i in 0..3 {
            let x = cap_left + i as f32 * CAPTION_BUTTON_WIDTH + 3.5;
            columns.push((x * scale) as usize);
        }
        let band_top = (30.0 * scale) as usize;
        let band_bottom = ((CAPTION_HEIGHT + 0.9) * scale).ceil() as usize; // through the rule
        let mut reference: Option<Vec<usize>> = None;
        for &x in &columns {
            let rows: Vec<usize> = (band_top..band_bottom).filter(|&y| pixel(x, y) == rule).collect();
            assert_eq!(rows.len(), 1, "column x={x}: expected one 1-physical-px divider row, got {rows:?}");
            // Directly above the rule is the plain row background: no extra thicker line.
            assert_eq!(pixel(x, rows[0] - 1), bg, "column x={x} above divider");
            match &reference {
                None => reference = Some(rows),
                Some(ref_rows) => assert_eq!(&rows, ref_rows, "divider row differs at x={x}"),
            }
        }
        assert_eq!(reference, Some(vec![(CAPTION_HEIGHT * scale) as usize]));
    }

    #[test]
    fn custom_title_row_renders_caption_buttons_and_close_flushes_prefs_offscreen() {
        use crate::ui::shell::{CAPTION_BUTTON_WIDTH, CAPTION_HEIGHT};
        assert_eq!(CAPTION_BUTTON_WIDTH, 46.0);
        assert_eq!(CAPTION_HEIGHT, 38.0);
        for key in ["window_minimize", "window_maximize", "window_restore", "window_close"] {
            assert!(crate::i18n::has_key(key), "missing {key}");
        }

        let mut app = seeded_app("wave6-title-row");
        let (w, h) = (1180.0, 760.0);
        let mut target = Offscreen::new(w, h, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut ctx, &mut target, 2) >= 1);
        assert!(distinct_colors(&target) > 40);
        // Dark and narrow windows render the same menu row + caption buttons without panicking.
        let mut dark_ctx = seeded_context(&app, true);
        let mut target_dark = Offscreen::new(w, h, 1.0).expect("offscreen");
        assert!(render(&mut app, &mut dark_ctx, &mut target_dark, 2) >= 1);
        assert!(distinct_colors(&target_dark) > 40);
        let mut narrow = Offscreen::new(700.0, 640.0, 1.0).expect("offscreen");
        let mut narrow_ctx = seeded_context(&app, false);
        assert!(render(&mut app, &mut narrow_ctx, &mut narrow, 2) >= 1);
        assert!(distinct_colors(&narrow) > 30);

        // Hovering the far-right close button paints a red hover background with a white glyph.
        render(&mut app, &mut ctx, &mut target, 2);
        ctx.input.pointer = Some((w - CAPTION_BUTTON_WIDTH / 2.0, CAPTION_HEIGHT / 2.0));
        for _ in 0..8 {
            render(&mut app, &mut ctx, &mut target, 1);
            std::thread::sleep(Duration::from_millis(25));
        }
        render(&mut app, &mut ctx, &mut target, 2);
        assert!(app.caption_close_hovered, "close hover state tracked");
        let snap = target.snapshot();
        let (mut red, mut white) = (0usize, 0usize);
        for y in 0..CAPTION_HEIGHT as usize {
            for x in (w as usize - CAPTION_BUTTON_WIDTH as usize)..w as usize {
                let p = snap.pixels[y * snap.width as usize + x];
                let (r, g, b) = ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
                if r > 150 && g < 100 && b < 100 {
                    red += 1;
                }
                if r > 235 && g > 235 && b > 235 {
                    white += 1;
                }
            }
        }
        assert!(red > 500, "close hover red pixels = {red}");
        assert!(white > 10, "white close glyph pixels = {white}");
        // Moving away clears the hover state; minimize/maximize caption clicks are safe offscreen.
        ctx.input.pointer = Some((600.0, 420.0));
        render(&mut app, &mut ctx, &mut target, 3);
        assert!(!app.caption_close_hovered);
        click_at(&mut app, &mut ctx, &mut target, w - 1.5 * CAPTION_BUTTON_WIDTH, CAPTION_HEIGHT / 2.0);
        click_at(&mut app, &mut ctx, &mut target, w - 0.5 * CAPTION_BUTTON_WIDTH, CAPTION_HEIGHT / 2.0);
        assert_eq!(*app.nav.current(), Screen::Explore);

        // Clicking the close caption button asks CPUI to close, which runs `close_requested` and
        // flushes app-local prefs synchronously (exactly like the system close button).
        let mut closing = seeded_app("wave6-title-row-close");
        let root = closing.store.root().to_path_buf();
        let mut close_target = Offscreen::new(w, h, 1.0).expect("offscreen");
        let mut close_ctx = seeded_context(&closing, false);
        render(&mut closing, &mut close_ctx, &mut close_target, 2);
        closing.prefs.search_source = Some("codeberg.org".into());
        click_at(
            &mut closing,
            &mut close_ctx,
            &mut close_target,
            w - CAPTION_BUTTON_WIDTH / 2.0,
            CAPTION_HEIGHT / 2.0,
        );
        assert_eq!(
            crate::prefs::load_prefs(&root).search_source.as_deref(),
            Some("codeberg.org"),
            "close button flushes prefs through close_requested"
        );
    }

    fn app_store_personality(root: &std::path::Path) -> kormi_core::Personality {
        Store::open(root)
            .map(|s| s.load_settings().personality)
            .unwrap_or(kormi_core::Personality::Manga)
    }

    #[test]
    fn cancelled_download_cleanup_never_deletes_a_newer_tasks_file() {
        let mut app = seeded_app("download-cleanup-race");
        let dest = app.downloads_dir().join("zen").join("focus-clock").join("focus-clock.exe");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"new installer bytes").unwrap();
        // Task 2 (a retry after cancel) is active and owns `dest`.
        let outcome = kormi_core::DownloadOutcome {
            path: dest.clone(),
            bytes: 19,
            sha256: "ab".repeat(32),
            digest_verified: false,
        };
        app.tasks.insert(
            RepoKey::new("zen", "focus-clock", None),
            DownloadTask {
                id: 2,
                repo_id: 11,
                repo_summary: None,
                app_name: "Focus Clock".into(),
                tag: "v1.4.2".into(),
                version: "1.4.2".into(),
                asset_id: 1,
                asset_name: "focus-clock.exe".into(),
                asset_url: "https://example.test/focus-clock.exe".into(),
                asset_digest: None,
                asset_size: 19,
                dest: dest.clone(),
                stage: TaskStage::Installing,
                downloaded: 19,
                total: Some(19),
                digest_verified: false,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        // The cancelled task 1 finishes later with the same outcome path: it must be ignored.
        app.on_download_done(1, Ok(outcome.clone()));
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(std::fs::read(&dest).unwrap(), b"new installer bytes");
        assert!(app.tasks.values().any(|t| t.id == 2));

        // With no task owning the path any more, a stale completion is cleaned up.
        app.tasks.clear();
        let stale = app.downloads_dir().join("zen").join("focus-clock").join("stale.exe");
        std::fs::write(&stale, b"stale").unwrap();
        app.on_download_done(
            1,
            Ok(kormi_core::DownloadOutcome {
                path: stale.clone(),
                ..outcome
            }),
        );
        let mut removed = false;
        for _ in 0..100 {
            if !stale.exists() {
                removed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(removed, "stale download file should be removed when no task owns it");
        assert!(dest.exists(), "the active task's file is untouched");
    }

    #[test]
    fn rapid_store_writes_keep_order_and_disk_and_ui_agree() {
        let mut app = seeded_app("store-write-order");
        let items = seeded_items();

        // Five favourite toggles fired without pumping in between (4 adds, then remove `items[1]`).
        for repo in items.iter().take(4) {
            app.apply_action(Action::ToggleFavourite(repo.clone()));
        }
        app.apply_action(Action::ToggleFavourite(items[1].clone()));
        // Search history: three adds and one removal, likewise back to back.
        app.add_history("alpha".to_string());
        app.add_history("beta".to_string());
        app.add_history("gamma".to_string());
        app.remove_history("beta".to_string());
        // Hide two repositories back to back (each rewrites settings.json on a worker thread).
        for repo in items.iter().take(2) {
            app.confirm_dialog(DialogKind::HideRepo {
                key: RepoKey::from_summary(repo),
                app_name: repo.display_title().to_string(),
            });
        }

        let fav_ids = |list: &[FavoriteRepo]| -> Vec<i64> { list.iter().map(|f| f.repo_id).collect() };
        let expected_favs = vec![items[3].id, items[2].id, items[0].id];
        let hist = |list: &[SearchHistoryEntry]| -> Vec<String> { list.iter().map(|e| e.query.clone()).collect() };
        let ok = pump_until(&mut app, |a| {
            fav_ids(&a.store.load_favourites()) == expected_favs
                && hist(&a.store.load_search_history()) == ["gamma".to_string(), "alpha".to_string()]
                && a.store.load_settings().hidden_repos.len() == 2
        });
        assert!(
            ok,
            "store state diverged: favs={:?} history={:?} hidden={:?}",
            fav_ids(&app.store.load_favourites()),
            hist(&app.store.load_search_history()),
            app.store.load_settings().hidden_repos.len()
        );
        // Drain the rest of the ordered messages, then UI and disk must agree.
        for _ in 0..20 {
            app.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fav_ids(&app.favourites), expected_favs);
        assert_eq!(hist(&app.history), ["gamma".to_string(), "alpha".to_string()]);
        let mut ui_hidden: Vec<i64> = app.settings.hidden_repos.iter().map(|h| h.repo_id).collect();
        ui_hidden.sort_unstable();
        let mut disk_hidden: Vec<i64> = app.store.load_settings().hidden_repos.iter().map(|h| h.repo_id).collect();
        disk_hidden.sort_unstable();
        assert_eq!(ui_hidden, disk_hidden);
        assert_eq!(disk_hidden, vec![items[0].id, items[1].id]);
    }

    /// Live network smoke test (ignored by default): fetches a real repository, releases and
    /// README, renders the Details page off screen and drives the async README image pipeline
    /// (download → disk cache → decode → rasterize → paint). Writes `%TEMP%\kormi-store-shots\live-readme.png`.
    /// Run with `cargo test -p kormi-store live_details_pipeline -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs network access"]
    fn live_details_pipeline_smoke() {
        let client = KormiClient::new();
        let mut picked = None;
        for (owner, name) in [("komi-store", "komi-store"), ("BurntSushi", "ripgrep"), ("starship", "starship")] {
            match client.get_repo(owner, name, None) {
                Ok(repo) => {
                    let branch = if repo.default_branch.trim().is_empty() {
                        "main".to_string()
                    } else {
                        repo.default_branch.trim().to_string()
                    };
                    let readme = client.get_readme(owner, name, &branch, None).ok().flatten();
                    let releases = client.get_releases(owner, name, None, false).unwrap_or_default();
                    println!(
                        "live: {owner}/{name} stars={} releases={} readme={:?} bytes",
                        repo.stargazers_count,
                        releases.len(),
                        readme.as_ref().map(|r| r.content.len())
                    );
                    if let Some(doc) = readme.filter(|d| d.content.len() > 400) {
                        picked = Some((repo, releases, doc, branch));
                        break;
                    }
                }
                Err(e) => println!("live: {owner}/{name} failed: {}", error_brief(&e)),
            }
        }
        let Some((repo, releases, doc, branch)) = picked else {
            println!("live: no candidate repo reachable; skipping");
            return;
        };
        for line in doc.content.lines().filter(|l| l.contains("![")).take(30) {
            println!("live img line: {}", line.trim().chars().take(200).collect::<String>());
        }
        let mut app = seeded_app("live-details-app");
        app.explore.loaded = false;
        app.explore.items.clear();
        app.nav = Nav::new();
        let key = RepoKey::from_summary(&repo);
        let resolver = app.resolver_for(&key, &branch);
        let mut state = DetailsState::new(Some(repo.clone()));
        state.started = true;
        state.recorded = true;
        state.repo_req = 1;
        state.rel_req = 2;
        state.readme_req = 3;
        state.releases = Some(releases);
        state.readme = Some(Some(doc.clone()));
        state.markdown = Some(MarkdownView::with_resolver(&doc.content, resolver));
        state.reviews.started = true;
        state.reviews.loaded_with_token = Some(false);
        // show the tracked record for the repo if it is installed on this machine
        app.details.insert(key.clone(), state);
        app.details_order.push(key.clone());
        app.nav.push(Screen::Details(key.clone()));
        app.sync_active_screens();

        let mut target = Offscreen::new(1280.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        let start = Instant::now();
        let mut last_report = Instant::now();
        let mut readme_scroll = 0.0f32;
        for step in 0..200 {
            // Phase 1: jump to the bottom so the README area is painted and its height is measured.
            // Phase 2: scroll so the README starts near the top and let images load and rasterize.
            if step >= 1 && step < 30 && step % 5 == 1 {
                if let Some(state) = app.details.get_mut(&key) {
                    state.scroll = 60_000.0;
                    state.scroll_restore = true;
                }
            } else if step >= 30 && step < 150 && step % 5 == 0 {
                if let Some(state) = app.details.get_mut(&key) {
                    if step == 30 {
                        // Bottom scroll offset + viewport − README height ≈ top of the README.
                        let bottom = state.scroll;
                        let md_h = state.md_area_height;
                        readme_scroll = (bottom + 900.0 - md_h - 140.0).max(0.0);
                        println!("live: bottom={bottom:.0} md_h={md_h:.0} readme_scroll={readme_scroll:.0}");
                    }
                    state.scroll = readme_scroll;
                    state.scroll_restore = true;
                }
            }
            let _ = ctx.frame(&mut target, &mut app);
            std::thread::sleep(Duration::from_millis(60));
            if last_report.elapsed() > Duration::from_secs(4) {
                last_report = Instant::now();
                if let Some(md) = app.details.get(&key).and_then(|s| s.markdown.as_ref()) {
                    let (queued, inflight, renders, failed) = md.debug_counts();
                    println!(
                        "live t={:.1}s scroll={:.0} area_h={:.0} md_h={:.0} images={} held_pixels={} queued={queued} inflight={inflight} renders={renders} failed={failed}",
                        start.elapsed().as_secs_f32(),
                        app.details.get(&key).map(|s| s.scroll).unwrap_or(0.0),
                        app.details.get(&key).map(|s| s.md_area_height).unwrap_or(0.0),
                        md.content_height,
                        md.image_count(),
                        md.held_pixel_sets()
                    );
                }
            }
            if step > 12 && start.elapsed() > Duration::from_secs(14) {
                break;
            }
        }
        let dir = std::env::temp_dir().join("kormi-store-shots");
        let _ = std::fs::create_dir_all(&dir);
        let snap = target.snapshot();
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &p in &snap.pixels {
            rgba.extend_from_slice(&[((p >> 16) & 0xff) as u8, ((p >> 8) & 0xff) as u8, (p & 0xff) as u8, 0xff]);
        }
        let png = cpui_render::png::encode(snap.width, snap.height, &rgba);
        std::fs::write(dir.join("live-readme.png"), png).expect("write png");
        if let Some(md) = app.details.get(&key).and_then(|s| s.markdown.as_ref()) {
            println!(
                "live done: area_h={:.0} md_h={:.0} images={} held_pixels={}",
                app.details.get(&key).map(|s| s.md_area_height).unwrap_or(0.0),
                md.content_height,
                md.image_count(),
                md.held_pixel_sets()
            );
            assert!(md.content_height > 200.0, "README laid out");
        }
    }

    /// Writes PNG screenshots of the main screens into `%TEMP%\kormi-store-shots` for visual review.
    /// Run with `cargo test -p kormi-store dump_screenshots -- --ignored --nocapture`.
    #[test]
    #[ignore = "writes screenshot files for manual visual review"]
    fn dump_screenshots() {
        let dir = std::env::temp_dir().join("kormi-store-shots");
        let _ = std::fs::create_dir_all(&dir);
        let save = |target: &Offscreen, name: &str| {
            let snap = target.snapshot();
            let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
            for &p in &snap.pixels {
                rgba.extend_from_slice(&[((p >> 16) & 0xff) as u8, ((p >> 8) & 0xff) as u8, (p & 0xff) as u8, 0xff]);
            }
            let png = cpui_render::png::encode(snap.width, snap.height, &rgba);
            std::fs::write(dir.join(format!("{name}.png")), png).expect("write png");
        };

        let mut app = seeded_app("shots");
        let (w, h) = (1280.0, 820.0);
        let mut target = Offscreen::new(w, h, 1.0).expect("offscreen");
        let mut ctx = seeded_context(&app, false);
        render(&mut app, &mut ctx, &mut target, 2);
        save(&target, "01-explore-light");
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 2);
        save(&target, "02-explore-dark");

        // Charts
        for tab in [crate::state::ChartTab::Trending, crate::state::ChartTab::Releases, crate::state::ChartTab::Popular] {
            let kind = ChartKind::Category(tab.category());
            app.charts.slots.insert((kind, app.browse_platform), crate::state::ChartSlot {
                items: seeded_items(),
                loaded: true,
                ..Default::default()
            });
        }
        app.nav.select_top(Screen::Charts);
        let mut ctx = seeded_context(&app, false);
        render(&mut app, &mut ctx, &mut target, 2);
        save(&target, "03-charts-light");

        // Details
        let key = RepoKey::new("zen", "focus-clock", None);
        app.nav = Nav::new();
        seed_details(&mut app, &key);
        let mut ctx = seeded_context(&app, false);
        render(&mut app, &mut ctx, &mut target, 3);
        save(&target, "04-details-light");
        // Scrolled down: What's New, releases/assets and the README area painting.
        for (scroll, name) in [(640.0, "04a-details-mid-light"), (1250.0, "04b-details-releases-light"), (2400.0, "04c-details-readme-light")] {
            if let Some(state) = app.details.get_mut(&key) {
                state.scroll = scroll;
                state.scroll_restore = true;
            }
            render(&mut app, &mut ctx, &mut target, 3);
            save(&target, name);
        }
        if let Some(state) = app.details.get_mut(&key) {
            state.scroll = 0.0;
            state.scroll_restore = true;
        }
        let mut ctx = seeded_context(&app, true);
        render(&mut app, &mut ctx, &mut target, 3);
        save(&target, "05-details-dark");

        // Search with results + history
        app.nav.select_top(Screen::Search);
        app.history = vec![
            SearchHistoryEntry { query: "markdown notes".into(), searched_at: 1 },
            SearchHistoryEntry { query: "pomodoro".into(), searched_at: 2 },
        ];
        let mut ctx = seeded_context(&app, false);
        render(&mut app, &mut ctx, &mut target, 1);
        save(&target, "06-search-start-light");
        app.search.query = "focus".into();
        app.search.submitted = "focus".into();
        app.search.searched = true;
        app.search.items = seeded_items();
        app.search.total = Some(42);
        app.search.has_more = true;
        app.search.origin = Some(kormi_core::SearchOrigin::Backend);
        render(&mut app, &mut ctx, &mut target, 2);
        save(&target, "07-search-results-light");

        // Library
        app.nav.select_top(Screen::Library);
        let repo = app.explore.items[0].clone();
        let mut rec = InstalledAppRecord::new_for_repo(&repo, "Focus Clock", "1.3.0", 1_700_000_000_000);
        rec.update_available = true;
        rec.latest_version = Some("1.4.2".into());
        rec.latest_release_tag = Some("v1.4.2".into());
        rec.latest_asset_name = Some("focus-clock_1.4.2_x64.msi".into());
        rec.latest_asset_url = Some("https://example.test/focus-clock_1.4.2_x64.msi".into());
        rec.latest_asset_size = Some(4_800_000);
        rec.latest_asset_id = Some(2012);
        let rec2 = InstalledAppRecord::new_for_repo(&app.explore.items[1], "Note Forge", "0.9.0", 1_700_000_100_000);
        app.records = vec![rec, rec2];
        app.installed = vec![InstalledApp {
            name: "Focus Clock".into(),
            publisher: Some("zen".into()),
            version: Some("1.3.0".into()),
            registry_key: "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\FocusClock".into(),
            ..Default::default()
        }];
        app.reconcile_records(false);
        app.library.last_checked = Some(now_ms() - 3_600_000);
        render(&mut app, &mut ctx, &mut target, 2);
        save(&target, "08-library-light");

        // Favourites + recent
        app.favourites = vec![
            FavoriteRepo {
                repo_id: 11,
                repo_name: "focus-clock".into(),
                repo_owner: "zen".into(),
                repo_description: Some("A pomodoro timer with Manga-panel stats and Windows widgets.".into()),
                primary_language: Some("Rust".into()),
                repo_url: "https://github.com/zen/focus-clock".into(),
                latest_version: Some("v1.4.2".into()),
                added_at: now_ms() - 2 * 86_400_000,
                ..Default::default()
            },
            FavoriteRepo {
                repo_id: 12,
                repo_name: "note-forge".into(),
                repo_owner: "inkwell".into(),
                repo_description: Some("Local-first Markdown notes with backlinks, tables and code fences.".into()),
                primary_language: Some("TypeScript".into()),
                repo_url: "https://github.com/inkwell/note-forge".into(),
                latest_version: Some("v0.9.0".into()),
                added_at: now_ms() - 30 * 3_600_000,
                ..Default::default()
            },
        ];
        app.nav.select_top(Screen::Favourites);
        render(&mut app, &mut ctx, &mut target, 2);
        save(&target, "09-favourites-light");

        app.recent = vec![RecentlyViewed {
            repo_id: 11,
            owner: "zen".into(),
            name: "focus-clock".into(),
            full_name: "zen/focus-clock".into(),
            description: Some("A pomodoro timer with Manga-panel stats and Windows widgets.".into()),
            avatar_url: String::new(),
            html_url: "https://github.com/zen/focus-clock".into(),
            language: Some("Rust".into()),
            stargazers_count: 12_400,
            viewed_at: now_ms() - 25 * 60_000,
        }];
        app.nav.select_top(Screen::Recent);
        render(&mut app, &mut ctx, &mut target, 2);
        save(&target, "10-recent-light");

        // Tweaks sections
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.cache_bytes = Some(18_400_000);
        app.tweaks.downloads_bytes = Some(53_000_000);
        for (section, name) in [
            (TweaksSection::Appearance, "11-tweaks-appearance-light"),
            (TweaksSection::Language, "12-tweaks-language-light"),
            (TweaksSection::Connectivity, "13-tweaks-connectivity-light"),
            (TweaksSection::Storage, "14-tweaks-storage-light"),
            (TweaksSection::About, "15-tweaks-about-light"),
        ] {
            app.tweaks.section = section;
            render(&mut app, &mut ctx, &mut target, 2);
            save(&target, name);
        }
        // Dark tweaks (Night) and Nord paper, Chinese language.
        app.tweaks.section = TweaksSection::Appearance;
        app.apply_action(Action::LanguageChanged(Lang::ZhCn));
        app.settings.language = "zh-CN".into();
        app.settings.theme_mode = kormi_core::ThemeMode::Dark;
        app.settings.manga_paper = kormi_core::MangaPaper::Night;
        app.settings.accent = kormi_core::Accent::Crimson;
        app.on_settings_changed();
        settle_theme(&mut app, &mut ctx, &mut target);
        save(&target, "16-tweaks-appearance-dark-zh");
        app.settings.manga_paper = kormi_core::MangaPaper::Nord;
        app.settings.accent = kormi_core::Accent::Frost;
        app.on_settings_changed();
        settle_theme(&mut app, &mut ctx, &mut target);
        save(&target, "17-tweaks-appearance-nord-zh");
        app.nav.select_top(Screen::Explore);
        render(&mut app, &mut ctx, &mut target, 2);
        save(&target, "18-explore-nord-zh");

        // ---- Wave 3: Account (signed out, flows, profile) and Details reviews.
        app.apply_action(Action::LanguageChanged(Lang::En));
        app.settings.language = "en".into();
        app.settings.theme_mode = kormi_core::ThemeMode::Light;
        app.settings.manga_paper = kormi_core::MangaPaper::Day;
        app.settings.accent = kormi_core::Accent::Crimson;
        app.on_settings_changed();
        let mut light_ctx = seeded_context(&app, false);
        settle_theme(&mut app, &mut light_ctx, &mut target);

        app.session.clear();
        app.client.set_github_token(None);
        app.account = AuthUiState::default();
        app.nav.select_top(Screen::Account);
        app.sync_active_screens();
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "19-account-signed-out-light");

        app.account.show_options = true;
        app.account.web = WebAuthState::Waiting {
            pending: PendingWebOAuth {
                state: "state-abc".into(),
                auth_url: "https://github.com/login/oauth/authorize?client_id=demo&state=state-abc".into(),
                started_at_ms: now_ms(),
            },
            callback_input: String::new(),
            paste_error: None,
        };
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "20-account-web-waiting-light");
        app.account.web = WebAuthState::Failed { error: AuthErrorKind::Denied };
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "21-account-web-failed-light");
        app.account.web = WebAuthState::Idle;

        app.account.tab = AuthTab::Device;
        let start = kormi_core::DeviceStart {
            device_code: "d".into(),
            user_code: "ABCD-1234".into(),
            verification_uri: "https://github.com/login/device".into(),
            verification_uri_complete: Some("https://github.com/login/device?user_code=ABCD-1234".into()),
            interval: 5,
            expires_in: 900,
        };
        let started = now_ms();
        let mut prompt = DevicePrompt::from_start(&start, started, false, 1);
        prompt.next_poll_at_ms = started + 600_000;
        app.account.device = DeviceFlowState::Prompt(prompt);
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "22-account-device-prompt-light");
        app.account.device = DeviceFlowState::Idle;

        app.account.tab = AuthTab::Token;
        app.account.pat.token = "ghp_example".into();
        app.account.pat.error = Some("pat_error_bad_credentials");
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "23-account-token-light");
        app.account = AuthUiState::default();

        set_signed_in(&mut app, "octocat");
        app.session.repos = seeded_items();
        app.session.repos_page = 1;
        app.session.repos_has_more = true;
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "24-account-profile-light");
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 3);
        save(&target, "25-account-profile-dark");
        app.session.expired = true;
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "26-account-expired-light");
        app.session.clear();
        app.client.set_github_token(None);

        // Details reviews: signed-out list, signed-in own review, composer and report dialogs.
        app.nav = Nav::new();
        seed_details(&mut app, &key);
        seed_reviews(&mut app, &key, false);
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.summary = Some(fake_summary());
            let mut second = fake_review(
                "rv_2",
                "hubber",
                4,
                9,
                "Solid focus timer. The Manga panels are a nice touch and the tray widget works.",
            );
            second.edited = true;
            second.reply = Some(kormi_core::ReviewReply {
                author: kormi_core::ReviewAuthor { id: 3, login: "zen".into(), avatar_url: None },
                text: "Thanks! More widgets are on the way.".into(),
                created_at: Some("2026-12-16T09:00:00Z".into()),
                updated_at: None,
            });
            rs.items = vec![
                fake_review(
                    "rv_1",
                    "alice",
                    5,
                    12,
                    "Love it — replaced three apps for me. The timer is simple and the Manga paper theme is easy on the eyes.",
                ),
                second,
                fake_review(
                    "rv_3",
                    "bob",
                    2,
                    -1,
                    "Works, but the tray icon sometimes hides after a display change. Please add a setting to pin it.",
                ),
            ];
            rs.has_more = true;
            rs.loading = false;
        }
        app.details.get_mut(&key).unwrap().scroll = 1090.0;
        app.details.get_mut(&key).unwrap().scroll_restore = true;
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "27-details-reviews-signed-out-light");

        set_signed_in(&mut app, "octocat");
        seed_reviews(&mut app, &key, true);
        {
            let rs = &mut app.details.get_mut(&key).unwrap().reviews;
            rs.summary = Some(fake_summary());
            rs.items = vec![
                fake_review("rv_1", "alice", 5, 12, "Love it — replaced three apps for me."),
                fake_review("rv_3", "bob", 2, -1, "Works, but the tray icon sometimes hides."),
            ];
            rs.mine = MineLoad::Loaded(MyReviewState {
                review: Some(fake_review(
                    "rv_own",
                    "octocat",
                    4,
                    1,
                    "Great little timer. I'd love a compact widget mode.",
                )),
                votes: [("rv_1".to_string(), 1)].into_iter().collect(),
                can_review: true,
                ..Default::default()
            });
            rs.has_more = false;
            rs.loading = false;
        }
        app.details.get_mut(&key).unwrap().scroll = 1090.0;
        app.details.get_mut(&key).unwrap().scroll_restore = true;
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "28-details-reviews-signed-in-light");
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 3);
        save(&target, "29-details-reviews-signed-in-dark");

        // Composer dialog (new review); let the dialog fade in.
        app.details.get_mut(&key).unwrap().reviews.mine = MineLoad::Loaded(MyReviewState {
            review: None,
            can_review: true,
            ..Default::default()
        });
        app.open_review_composer(key.clone(), 4);
        for _ in 0..8 {
            render(&mut app, &mut light_ctx, &mut target, 1);
            std::thread::sleep(Duration::from_millis(60));
        }
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "30-review-composer-light");
        app.details.get_mut(&key).unwrap().reviews.composer = None;
        app.close_dialog_keys.push(COMPOSER_DIALOG);
        for _ in 0..6 {
            render(&mut app, &mut light_ctx, &mut target, 1);
            std::thread::sleep(Duration::from_millis(50));
        }

        // Report dialog.
        app.open_report_dialog(key.clone(), "rv_3".into(), "bob".into());
        for _ in 0..8 {
            render(&mut app, &mut light_ctx, &mut target, 1);
            std::thread::sleep(Duration::from_millis(60));
        }
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "31-review-report-light");
        app.details.get_mut(&key).unwrap().reviews.report = None;
        app.close_dialog_keys.push(REPORT_DIALOG);
        render(&mut app, &mut light_ctx, &mut target, 3);

        // Delete confirmation.
        app.details.get_mut(&key).unwrap().reviews.mine = MineLoad::Loaded(MyReviewState {
            review: Some(fake_review(
                "rv_own",
                "octocat",
                4,
                1,
                "Great little timer. I'd love a compact widget mode.",
            )),
            can_review: true,
            ..Default::default()
        });
        app.apply_action(Action::ReviewsDeleteRequest(key.clone()));
        for _ in 0..8 {
            render(&mut app, &mut light_ctx, &mut target, 1);
            std::thread::sleep(Duration::from_millis(60));
        }
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "32-review-delete-confirm-light");
        app.details.get_mut(&key).unwrap().reviews.delete_confirm = false;
        render(&mut app, &mut light_ctx, &mut target, 2);
        app.session.clear();
        app.client.set_github_token(None);

        // ---- Wave 4: Starred, README translation, Tweaks → Translation.
        app.settings.translation = kormi_core::TranslationSettings {
            provider: TranslationProvider::Google,
            auto_translate_enabled: false,
            auto_translate_target_lang: Some("zh-CN".into()),
            ..Default::default()
        };
        app.tweaks.translation_draft = app.settings.translation.clone();
        app.nav.select_top(Screen::Starred);
        app.sync_active_screens();
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "33-starred-empty-light");
        let now_s = now_ms();
        app.starred = vec![
            StarredRepository::from_summary(
                &fake_repo(11, "zen", "focus-clock", "A pomodoro timer with Manga-panel stats and Windows widgets.", 12_400, 88_000),
                Some(now_s - 3_600_000),
                now_s,
            ),
            StarredRepository::from_summary(
                &fake_repo(12, "inkwell", "note-forge", "Local-first Markdown notes with backlinks, tables and code fences.", 4_820, 21_300),
                Some(now_s - 86_400_000),
                now_s,
            ),
            StarredRepository::from_summary(
                &fake_repo(13, "acme", "packet-peek", "Inspect network streams from the tray. Fast, square, keyboard-driven.", 980, 5_600),
                Some(now_s - 5 * 86_400_000),
                now_s,
            ),
            StarredRepository::from_summary(
                &fake_repo(21, "lumen", "forge-notes", "Notes synced to a self-hosted Forgejo instance.", 210, 900),
                Some(now_s - 9 * 86_400_000),
                now_s,
            ),
        ];
        if let Some(f) = app.starred.last_mut() {
            f.repo_url = "https://codeberg.org/lumen/forge-notes".into();
            f.primary_language = Some("Rust".into());
            f.is_installed = true;
            f.forks_count = 12;
            f.latest_version = Some("v0.4.0".into());
        }
        set_signed_in(&mut app, "octocat");
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "34-starred-list-light");
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 3);
        save(&target, "35-starred-list-dark");
        app.session.clear();
        app.client.set_github_token(None);

        // Details README translated (cache entry so no network is touched).
        app.nav = Nav::new();
        seed_details(&mut app, &key);
        seed_reviews(&mut app, &key, false);
        let readme_text = app.readme_doc_content(&key).expect("seeded readme");
        let readme_hash = crate::translate::content_hash(&readme_text);
        app.translation_cache.insert(
            TranslationKey::new(key.slug(), readme_hash, "zh-CN", TranslationProvider::Google),
            "# 专注时钟\n\n一个适用于 Windows 的 **番茄钟** 计时器，带有漫画风格面板统计。\n\n## 功能\n\n- 25/5 番茄钟，自动切换\n- 每周专注图表\n- 方正、硬朗的界面\n\n## 安装\n\n1. 在上方选择一个版本。\n2. 下载 `.msi` 或 `.exe`。\n3. 运行安装程序，并在 **应用库** 中启动。\n\n[项目网站](https://example.test/focus-clock)\n".to_string(),
        );
        app.apply_action(Action::DetailsToggleReadmeTranslation);
        app.details.get_mut(&key).unwrap().scroll = 60_000.0;
        app.details.get_mut(&key).unwrap().scroll_restore = true;
        for _ in 0..6 {
            render(&mut app, &mut light_ctx, &mut target, 1);
            std::thread::sleep(Duration::from_millis(40));
        }
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "36-details-readme-translated-light");
        app.details.get_mut(&key).unwrap().scroll = 1500.0;
        app.details.get_mut(&key).unwrap().scroll_restore = true;
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "37-details-readme-toolbar-light");

        // Tweaks → Translation (English, light).
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Translation;
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "38-tweaks-translation-light");
        app.tweaks.translation_draft.provider = TranslationProvider::DeepL;
        app.tweaks.translation_draft.deepl_auth_key = "demo-key:fx".into();
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "39-tweaks-translation-deepl-light");
        app.tweaks.translation_draft.provider = TranslationProvider::Microsoft;
        render(&mut app, &mut light_ctx, &mut target, 3);
        save(&target, "40-tweaks-translation-microsoft-light");

        // ---- Wave 5: Issues, Pull requests, Developer profile, Sources & tokens, hidden repos.
        app.apply_action(Action::LanguageChanged(Lang::En));
        app.settings.language = "en".into();
        app.settings.theme_mode = kormi_core::ThemeMode::Light;
        app.settings.manga_paper = kormi_core::MangaPaper::Day;
        app.settings.accent = kormi_core::Accent::Crimson;
        app.on_settings_changed();
        let mut light_ctx = seeded_context(&app, false);
        settle_theme(&mut app, &mut light_ctx, &mut target);
        let wk = RepoKey::new("zen", "focus-clock", None);
        app.nav = Nav::new();
        seed_details(&mut app, &wk);
        {
            let state = &mut app.issues;
            state.repo = Some(wk.clone());
            state.filter = IssueState::Open;
            state.rows = rows_from_issues(vec![
                fake_issue(148, "open", "Timer keeps running after sleep/resume on Windows 11", "alice"),
                fake_issue(141, "open", "Add compact widget mode for the tray", "hubber"),
                fake_issue(137, "open", "Weekly chart exports to CSV", "carol"),
            ]);
            state.page = 1;
            state.has_more = true;
            state.loaded_once = true;
            state.loading = false;
            state.error = None;
        }
        app.nav.push(Screen::Issues(wk.clone()));
        app.sync_active_screens();
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "41-issues-open-light");
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 2);
        save(&target, "42-issues-open-dark");
        app.issues.filter = IssueState::Closed;
        app.issues.rows = rows_from_issues(vec![
            fake_issue(132, "closed", "Tray icon missing after display change", "bob"),
            fake_issue(128, "closed", "Crash when resizing the floating widget", "alice"),
        ]);
        app.issues.has_more = false;
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "43-issues-closed-light");

        // Pull requests.
        {
            let state = &mut app.pulls;
            state.repo = Some(wk.clone());
            state.filter = IssueState::Open;
            state.rows = rows_from_pulls(vec![
                fake_pull(152, "open", "feat: add compact widget mode for the tray", false, None, "hubber"),
                fake_pull(149, "open", "wip: migrate stats to Manga panels", true, None, "inkwell"),
            ]);
            state.page = 1;
            state.has_more = true;
            state.loaded_once = true;
            state.loading = false;
            state.error = None;
        }
        app.nav.push(Screen::Pulls(wk.clone()));
        app.sync_active_screens();
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "44-pulls-open-light");
        app.pulls.filter = IssueState::Closed;
        app.pulls.rows = rows_from_pulls(vec![
            fake_pull(144, "closed", "fix: tray icon after display change", false, Some("2026-11-28T10:00:00Z"), "bob"),
            fake_pull(143, "closed", "chore: drop legacy theme tokens", false, None, "alice"),
        ]);
        app.pulls.has_more = false;
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "45-pulls-closed-merged-light");

        // Developer profile.
        let dev_repos = vec![
            fake_repo(201, "octocat", "hello-world", "My first repository on GitHub.", 2_300, 1_400),
            fake_repo(202, "octocat", "spoon-knife", "A tasty web component.", 1_100, 300),
            fake_repo(203, "octocat", "linguist", "Language savant for the Manga paper UI.", 5_800, 7_200),
            fake_repo(204, "octocat", "octocat.github.io", "Personal site and notes.", 420, 80),
        ];
        app.nav.push(Screen::DeveloperProfile { username: "octocat".into() });
        app.sync_active_screens();
        app.dev_profile = DeveloperProfileState {
            username: "octocat".into(),
            login: Some("octocat".into()),
            profile: Some(fake_profile("octocat", Some("The Octocat"))),
            repos: dev_repos,
            repos_page: 1,
            repos_has_more: true,
            scroll_restore: true,
            ..Default::default()
        };
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "46-developer-profile-light");
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 2);
        save(&target, "47-developer-profile-dark");

        // Tweaks → Sources (custom host + stored tokens).
        app.settings.custom_forge_hosts = vec!["git.example.com".into()];
        app.tweaks.token_host = "codeberg.org".into();
        app.tweaks.token_label = "Personal laptop".into();
        app.tweaks.host_tokens = Some(vec![
            HostTokenRow {
                host: "codeberg.org".into(),
                name: "Work laptop".into(),
                masked: "cb_p…7890".into(),
                created_ms: Some(now_ms() - 3 * 86_400_000),
            },
            HostTokenRow {
                host: "git.example.com".into(),
                name: String::new(),
                masked: "ghp_…mnop".into(),
                created_ms: Some(now_ms() - 86_400_000),
            },
        ]);
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Sources;
        app.tweaks.cache_bytes = Some(18_400_000);
        app.tweaks.downloads_bytes = Some(53_000_000);
        app.sync_active_screens();
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "48-tweaks-sources-light");
        let mut dark_ctx = seeded_context(&app, true);
        render(&mut app, &mut dark_ctx, &mut target, 2);
        save(&target, "49-tweaks-sources-dark");

        // Tweaks → Storage & data with hidden repositories.
        app.settings.hidden_repos = vec![
            crate::sources::hidden_from_summary(&seeded_items()[1], now_ms() - 2 * 86_400_000),
            crate::sources::hidden_from_summary(&seeded_items()[2], now_ms() - 5 * 86_400_000),
        ];
        app.tweaks.section = TweaksSection::Storage;
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "50-tweaks-storage-hidden-light");

        // Search with a Forgejo source selected.
        app.search.query = "focus".into();
        app.search.submitted = "focus".into();
        app.search.searched = true;
        app.search.source = "codeberg.org".into();
        app.search.items = seeded_items();
        app.search.origin = Some(kormi_core::SearchOrigin::Forgejo);
        app.search.total = None;
        app.search.has_more = false;
        app.nav.select_top(Screen::Search);
        app.sync_active_screens();
        render(&mut app, &mut light_ctx, &mut target, 2);
        save(&target, "51-search-forge-source-light");

        // ---- Wave 6: Classic personality (light, dark, AMOLED).
        app.settings.personality = kormi_core::Personality::Classic;
        app.settings.is_dark_theme = Some(false);
        app.settings.accent = kormi_core::Accent::Cobalt;
        app.on_settings_changed();
        let mut classic_ctx = seeded_context(&app, false);
        settle_theme(&mut app, &mut classic_ctx, &mut target);
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Appearance;
        app.sync_active_screens();
        render(&mut app, &mut classic_ctx, &mut target, 2);
        save(&target, "52-tweaks-classic-light");
        app.nav.select_top(Screen::Explore);
        app.sync_active_screens();
        render(&mut app, &mut classic_ctx, &mut target, 2);
        save(&target, "53-explore-classic-light");
        app.settings.is_dark_theme = Some(true);
        app.settings.amoled = false;
        app.on_settings_changed();
        let mut classic_dark_ctx = seeded_context(&app, true);
        settle_theme(&mut app, &mut classic_dark_ctx, &mut target);
        app.nav.select_top(Screen::Tweaks);
        app.tweaks.section = TweaksSection::Appearance;
        app.sync_active_screens();
        render(&mut app, &mut classic_dark_ctx, &mut target, 2);
        save(&target, "54-tweaks-classic-dark");
        app.settings.amoled = true;
        app.on_settings_changed();
        let mut classic_amoled_ctx = seeded_context(&app, true);
        settle_theme(&mut app, &mut classic_amoled_ctx, &mut target);
        app.nav.select_top(Screen::Explore);
        app.sync_active_screens();
        render(&mut app, &mut classic_amoled_ctx, &mut target, 2);
        save(&target, "55-explore-classic-amoled-dark");

        println!("screenshots written to {}", dir.display());
    }
}
