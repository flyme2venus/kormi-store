//! Deep-link routing (`githubstore://...`, GitHub repo URLs) and the small on-disk record that
//! lets a web-OAuth callback finish after the app was restarted.

use std::path::{Path, PathBuf};

use kormi_core::{DeepLinkDestination, parse_deep_link};

use crate::account::FEEDBACK_URL;
use crate::nav::{RepoKey, Screen};
use crate::state::TweaksSection;

/// Where a deep link sends the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepLinkRoute {
    /// Top-level screen to switch to.
    Screen(Screen),
    /// Tweaks, opened on a specific section (About / licenses).
    TweaksSection(TweaksSection),
    /// Repository Details page (GitHub / forge resolved when the repo loads).
    Details(RepoKey),
    /// `githubstore://auth?...`: handled by the web-OAuth state machine.
    AuthCallback,
    /// Open a fixed external page (feedback).
    OpenUrl(&'static str),
    /// Unknown or unsupported link.
    Ignore,
}

/// Routes a parsed deep-link destination. Pure: no state, no I/O.
///
/// `Apps` maps to the Library screen (upstream `AppsScreen`), which is the app's Library in
/// kormi-store; `TweaksLicenses` and `About` open the Tweaks → About section (which carries the
/// license and version information); `Feedback` opens the issue tracker in the browser.
pub fn route_deep_link(dest: &DeepLinkDestination) -> DeepLinkRoute {
    match dest {
        DeepLinkDestination::Home => DeepLinkRoute::Screen(Screen::Explore),
        DeepLinkDestination::Apps => DeepLinkRoute::Screen(Screen::Library),
        DeepLinkDestination::Search => DeepLinkRoute::Screen(Screen::Search),
        DeepLinkDestination::Favourites => DeepLinkRoute::Screen(Screen::Favourites),
        DeepLinkDestination::RecentlyViewed => DeepLinkRoute::Screen(Screen::Recent),
        DeepLinkDestination::Tweaks => DeepLinkRoute::Screen(Screen::Tweaks),
        DeepLinkDestination::About | DeepLinkDestination::TweaksLicenses => {
            DeepLinkRoute::TweaksSection(TweaksSection::About)
        }
        DeepLinkDestination::Repository { owner, repo } => {
            if owner.trim().is_empty() || repo.trim().is_empty() {
                DeepLinkRoute::Ignore
            } else {
                DeepLinkRoute::Details(RepoKey::new(owner.clone(), repo.clone(), None))
            }
        }
        DeepLinkDestination::Feedback => DeepLinkRoute::OpenUrl(FEEDBACK_URL),
        DeepLinkDestination::AuthHandoff { .. } | DeepLinkDestination::AuthError { .. } => DeepLinkRoute::AuthCallback,
        DeepLinkDestination::None => DeepLinkRoute::Ignore,
    }
}

/// Parses and routes a raw URI.
pub fn route_deep_link_uri(uri: &str) -> DeepLinkRoute {
    route_deep_link(&parse_deep_link(uri.trim()))
}

// ---------------------------------------------------------------------------
// Pending web-OAuth record (survives an app restart before the browser callback arrives)
// ---------------------------------------------------------------------------

/// The saved web-OAuth request: `state` to match callbacks, the authorize URL and when it began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingOAuth {
    pub state: String,
    pub auth_url: String,
    pub started_at_ms: i64,
}

fn pending_oauth_path(root: &Path) -> PathBuf {
    root.join("oauth_pending.txt")
}

/// Serializes `pending` as three lines: state, start time (ms), authorize URL.
pub fn serialize_pending_oauth(pending: &PendingOAuth) -> String {
    format!("{}\n{}\n{}\n", pending.state.trim(), pending.started_at_ms, pending.auth_url.trim())
}

/// Parses the record written by [`serialize_pending_oauth`]; malformed records are ignored.
pub fn parse_pending_oauth(text: &str) -> Option<PendingOAuth> {
    let mut lines = text.lines();
    let state = lines.next()?.trim().to_string();
    let started_at_ms: i64 = lines.next()?.trim().parse().ok()?;
    let auth_url = lines.next()?.trim().to_string();
    if state.is_empty() || auth_url.is_empty() || started_at_ms <= 0 {
        return None;
    }
    Some(PendingOAuth { state, auth_url, started_at_ms })
}

pub fn save_pending_oauth(root: &Path, pending: &PendingOAuth) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    kormi_core::store::write_atomic(&pending_oauth_path(root), serialize_pending_oauth(pending).as_bytes())
        .map_err(|e| std::io::Error::other(e.to_string()))
}

pub fn load_pending_oauth(root: &Path) -> Option<PendingOAuth> {
    let text = std::fs::read_to_string(pending_oauth_path(root)).ok()?;
    parse_pending_oauth(&text)
}

pub fn clear_pending_oauth(root: &Path) {
    let _ = std::fs::remove_file(pending_oauth_path(root));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(uri: &str) -> DeepLinkRoute {
        route_deep_link_uri(uri)
    }

    #[test]
    fn routes_every_documented_destination() {
        assert_eq!(route("githubstore://home"), DeepLinkRoute::Screen(Screen::Explore));
        assert_eq!(route("githubstore://apps"), DeepLinkRoute::Screen(Screen::Library));
        assert_eq!(route("githubstore://search"), DeepLinkRoute::Screen(Screen::Search));
        assert_eq!(route("githubstore://favourites"), DeepLinkRoute::Screen(Screen::Favourites));
        assert_eq!(route("githubstore://recent"), DeepLinkRoute::Screen(Screen::Recent));
        assert_eq!(route("githubstore://tweaks"), DeepLinkRoute::Screen(Screen::Tweaks));
        assert_eq!(route("githubstore://about"), DeepLinkRoute::TweaksSection(TweaksSection::About));
        assert_eq!(route("githubstore://tweaks/app-info"), DeepLinkRoute::TweaksSection(TweaksSection::About));
        assert_eq!(route("githubstore://tweaks/licenses"), DeepLinkRoute::TweaksSection(TweaksSection::About));
        assert_eq!(route("githubstore://feedback"), DeepLinkRoute::OpenUrl(FEEDBACK_URL));
        assert_eq!(route("githubstore://tweaks/feedback"), DeepLinkRoute::OpenUrl(FEEDBACK_URL));
        assert_eq!(
            route("githubstore://repo/acme/focus-clock"),
            DeepLinkRoute::Details(RepoKey::new("acme", "focus-clock", None))
        );
        assert_eq!(
            route("https://github.com/acme/focus-clock/releases/latest"),
            DeepLinkRoute::Details(RepoKey::new("acme", "focus-clock", None))
        );
        assert_eq!(
            route("https://github-store.org/app/?repo=zen%2Fnote-forge"),
            DeepLinkRoute::Details(RepoKey::new("zen", "note-forge", None))
        );
        assert_eq!(route("githubstore://auth?handoff=h1&state=s1"), DeepLinkRoute::AuthCallback);
        assert_eq!(route("githubstore://auth?error=access_denied&state=s1"), DeepLinkRoute::AuthCallback);
        assert_eq!(route("githubstore://nope"), DeepLinkRoute::Ignore);
        assert_eq!(route("https://example.com/whatever"), DeepLinkRoute::Ignore);
    }

    #[test]
    fn parser_rejects_bad_repo_links_and_routing_guards_empty_parts() {
        // Reserved owners / traversal are rejected by the parser, so they never reach Details.
        assert_eq!(route("githubstore://repo/settings/anything"), DeepLinkRoute::Ignore);
        assert_eq!(route("githubstore://repo/../etc"), DeepLinkRoute::Ignore);
        assert_eq!(route("https://github.com/"), DeepLinkRoute::Ignore);
        // Direct routing guards empty repositories.
        let dest = DeepLinkDestination::Repository { owner: " ".into(), repo: "app".into() };
        assert_eq!(route_deep_link(&dest), DeepLinkRoute::Ignore);
        let dest = DeepLinkDestination::Repository { owner: "acme".into(), repo: "".into() };
        assert_eq!(route_deep_link(&dest), DeepLinkRoute::Ignore);
    }

    #[test]
    fn pending_oauth_record_round_trips_in_a_temp_dir() {
        let dir = std::env::temp_dir().join("kormi-store-tests").join("pending-oauth");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_pending_oauth(&dir), None);

        let pending = PendingOAuth {
            state: "abc_DEF-123".to_string(),
            auth_url: "https://github.com/login/oauth/authorize?client_id=x&state=abc_DEF-123".to_string(),
            started_at_ms: 1_700_000_000_000,
        };
        // Pure round trip.
        assert_eq!(parse_pending_oauth(&serialize_pending_oauth(&pending)), Some(pending.clone()));
        assert_eq!(parse_pending_oauth(""), None);
        assert_eq!(parse_pending_oauth("only\none"), None);
        assert_eq!(parse_pending_oauth("state\nnot-a-number\nhttps://x"), None);
        assert_eq!(parse_pending_oauth("\n123\nhttps://x"), None);
        assert_eq!(parse_pending_oauth("state\n123\n"), None);

        save_pending_oauth(&dir, &pending).expect("save pending oauth");
        assert_eq!(load_pending_oauth(&dir), Some(pending.clone()));
        // Overwriting keeps only the latest request.
        let second = PendingOAuth { state: "second".into(), started_at_ms: 2, ..pending.clone() };
        save_pending_oauth(&dir, &second).expect("overwrite");
        assert_eq!(load_pending_oauth(&dir), Some(second));
        clear_pending_oauth(&dir);
        assert_eq!(load_pending_oauth(&dir), None);
        // Clearing twice is harmless.
        clear_pending_oauth(&dir);
    }
}
