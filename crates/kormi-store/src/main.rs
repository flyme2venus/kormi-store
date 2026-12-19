//! kormi-store — Kormi Store for Windows (Rust + CPUI 0.4.0).
//!
//! Entry point: opens the local store (`%LOCALAPPDATA%\Kormi-Store-Rust`), claims single-instance
//! ownership (later launches hand their arguments, e.g. `githubstore://…` deep links, to the
//! running window), builds the persisted Manga theme and launches the CPUI window. The UI lives
//! in [`app`] and [`ui`].

// Release builds use the Windows GUI subsystem so no console window appears.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod account;
mod actions;
mod app;
mod bg;
mod deeplink;
mod i18n;
mod images;
mod markdown;
mod nav;
mod prefs;
mod profile;
mod repopages;
mod reviews;
mod sources;
mod starred;
mod state;
mod sys_locale;
mod theme;
mod translate;
mod ui;
mod util;

use cpui::{Bitmap, FontSet, Options};
use cpui_desktop::{Acquired, SingleInstance};
use kormi_core::Store;

use app::KormiApp;
use theme::ResolvedTheme;

/// Single-instance / AppUserModelID / tray key: reverse-DNS name owned by this application.
pub(crate) const INSTANCE_NAME: &str = "app.kormistore.windows";
/// Window icon shipped with the packaging assets (also embedded in the exe via `build.rs`).
pub(crate) const APP_ICON_PNG: &[u8] = include_bytes!("../../../packaging/icons/icon.png");

fn open_store() -> Store {
    Store::open_default()
        .or_else(|_| Store::open(std::env::temp_dir().join("Kormi-Store-Rust")))
        .expect("a writable local store directory")
}

fn main() -> Result<(), cpui::Error> {
    // Claim the instance before the store or any window exists: a second launch forwards its
    // arguments to this process and exits without leaving a trace.
    let instance = match SingleInstance::acquire(INSTANCE_NAME) {
        Ok(Acquired::Held(instance)) => Some(instance),
        Ok(Acquired::Forwarded) => return Ok(()),
        // Unavailable / Unreachable: running without the guarantee beats not starting.
        Err(_) => None,
    };

    let store = open_store();
    let mut app = KormiApp::new(store);
    app.attach_instance(instance);
    if let Some(uri) = kormi_core::find_deep_link_arg(std::env::args().skip(1)) {
        app.set_startup_deep_link(uri);
    }

    let resolved = ResolvedTheme::from_settings(app.settings());
    let (light, dark) = resolved.cpui_themes();
    let mut fonts = FontSet::default();
    fonts.cjk_language = Some(match i18n::lang() {
        i18n::Lang::ZhCn => "zh-CN".to_string(),
        i18n::Lang::En => "en".to_string(),
    });

    let mut options = Options::new("Kormi Store")
        .app_id(INSTANCE_NAME)
        .size(prefs::DEFAULT_WIDTH, prefs::DEFAULT_HEIGHT)
        .min_size(prefs::MIN_WIDTH, prefs::MIN_HEIGHT)
        // Custom in-app title/menu row carries the caption buttons; CPUI keeps shadow, rounded
        // corners and edge resizing on Windows for undecorated resizable windows.
        .decorations(false)
        .centered()
        .themes(light, dark)
        .appearance(resolved.appearance)
        .fonts(fonts);
    if let Some(saved) = app.saved_window() {
        options = options.size(saved.width, saved.height);
        if let (Some(x), Some(y)) = (saved.x, saved.y) {
            options = options.position(x, y);
        }
    }
    if let Ok(icon) = Bitmap::from_png(APP_ICON_PNG) {
        options = options.icon(icon);
    }

    cpui::run(options, app)
}
