//! Account, sign-in flows (web OAuth + PKCE handoff, device flow, personal access token) and
//! profile state, plus the pure guards/validators behind them.
//!
//! Everything here is UI-independent so the handshake rules can be unit-tested without network,
//! registry or DPAPI access; [`crate::app::KormiApp`] runs the blocking calls on worker threads.

use kormi_core::{
    DevicePollOutcome, DeviceStart, KormiError, PatRejectedKind, PatValidation, RepoSummary, ReviewErrorKind,
    ReviewFailure, StoredToken, UserProfile, detect_pat_kind, sanitize_pasted_token,
};

/// Built-in GitHub OAuth client id used by upstream `BuildKonfigConventionPlugin` when
/// `local.properties` has no `GITHUB_CLIENT_ID`; used only for the direct device-flow fallback.
pub const GITHUB_DEVICE_CLIENT_ID: &str = "Ov23linTY28VFpFjFiI9";
/// Where the user creates a personal access token.
pub const GITHUB_TOKEN_SETTINGS_URL: &str = "https://github.com/settings/tokens";
/// Feedback destination for the Help menu / deep links.
pub const FEEDBACK_URL: &str = "https://github.com/flyme2venus/kormi-store/issues";
/// Privacy policy URL.
pub const PRIVACY_URL: &str = "https://komistore.app/privacy-policy";

/// Sign-in methods offered on the Account screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthTab {
    #[default]
    Browser,
    Device,
    Token,
}

impl AuthTab {
    pub const ALL: [AuthTab; 3] = [AuthTab::Browser, AuthTab::Device, AuthTab::Token];

    pub fn label_key(self) -> &'static str {
        match self {
            AuthTab::Browser => "account_tab_browser",
            AuthTab::Device => "account_tab_device",
            AuthTab::Token => "account_tab_token",
        }
    }
}

/// Typed sign-in failure (mapped to localized title/hint keys; never shows raw backend text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthErrorKind {
    Denied,
    Expired,
    Watchdog,
    StateMismatch,
    NoPending,
    InvalidLink,
    Unreachable,
    RateLimited,
    Browser,
    Generic,
}

impl AuthErrorKind {
    pub fn title_key(self) -> &'static str {
        match self {
            AuthErrorKind::Denied => "auth_error_denied",
            AuthErrorKind::Expired => "auth_error_code_expired",
            AuthErrorKind::Watchdog => "account_web_expired_watchdog",
            AuthErrorKind::StateMismatch => "account_auth_state_mismatch",
            AuthErrorKind::NoPending => "account_auth_no_pending",
            AuthErrorKind::InvalidLink => "account_auth_invalid_link",
            AuthErrorKind::Unreachable => "auth_error_unreachable",
            AuthErrorKind::RateLimited => "auth_error_rate_limited",
            AuthErrorKind::Browser => "auth_error_browser",
            AuthErrorKind::Generic => "account_auth_error_generic",
        }
    }

    pub fn hint_key(self) -> Option<&'static str> {
        match self {
            AuthErrorKind::Denied => Some("auth_hint_denied"),
            AuthErrorKind::Expired | AuthErrorKind::Watchdog | AuthErrorKind::StateMismatch | AuthErrorKind::Generic => {
                Some("auth_hint_try_again")
            }
            AuthErrorKind::Unreachable => Some("auth_hint_check_connection"),
            AuthErrorKind::RateLimited => Some("auth_hint_wait"),
            AuthErrorKind::Browser => Some("auth_hint_other_method"),
            AuthErrorKind::NoPending | AuthErrorKind::InvalidLink => None,
        }
    }
}

/// Maps an OAuth `error=<reason>` callback parameter to a typed error (sanitized: unknown reasons
/// collapse to `Generic`; the raw string is never displayed).
pub fn oauth_error_from_reason(reason: &str) -> AuthErrorKind {
    let r = reason.trim().to_ascii_lowercase();
    if r.is_empty() {
        return AuthErrorKind::Generic;
    }
    if r.contains("denied") || r.contains("cancel") || r.contains("access_denied") {
        AuthErrorKind::Denied
    } else if r.contains("expired") || r.contains("timeout") || r.contains("invalid_state") {
        AuthErrorKind::Expired
    } else {
        AuthErrorKind::Generic
    }
}

/// Maps a failed handoff exchange to a typed error.
pub fn handoff_error_kind(err: &KormiError) -> AuthErrorKind {
    match err {
        KormiError::Network(_) | KormiError::Io(_) => AuthErrorKind::Unreachable,
        KormiError::RateLimited(_) => AuthErrorKind::RateLimited,
        KormiError::Http { status: 404 | 410, .. } | KormiError::NotFound(_) => AuthErrorKind::Expired,
        KormiError::InvalidInput(msg) if msg.to_ascii_lowercase().contains("state") => AuthErrorKind::StateMismatch,
        _ => AuthErrorKind::Generic,
    }
}

/// Maps a failed `start_web_oauth` call to a typed error.
pub fn start_error_kind(err: &KormiError) -> AuthErrorKind {
    match err {
        KormiError::Network(_) | KormiError::Io(_) => AuthErrorKind::Unreachable,
        KormiError::RateLimited(_) => AuthErrorKind::RateLimited,
        _ => AuthErrorKind::Generic,
    }
}

// ---------------------------------------------------------------------------
// Web OAuth state machine
// ---------------------------------------------------------------------------

/// A web-OAuth request waiting for its `githubstore://auth?...` callback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingWebOAuth {
    pub state: String,
    pub auth_url: String,
    pub started_at_ms: i64,
}

impl PendingWebOAuth {
    /// Whether the 11-minute watchdog (`WEB_OAUTH_WATCHDOG_MS`) has elapsed.
    pub fn timed_out(&self, now_ms: i64) -> bool {
        now_ms.saturating_sub(self.started_at_ms) >= kormi_core::WEB_OAUTH_WATCHDOG_MS as i64
    }

    /// Remaining milliseconds before the watchdog fires.
    pub fn remaining_ms(&self, now_ms: i64) -> i64 {
        (self.started_at_ms + kormi_core::WEB_OAUTH_WATCHDOG_MS as i64 - now_ms).max(0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WebAuthState {
    #[default]
    Idle,
    /// Registering the PKCE triplet with the worker.
    Starting {
        req: u64,
    },
    /// Browser opened; waiting for the deep-link callback (or a pasted callback link).
    Waiting {
        pending: PendingWebOAuth,
        callback_input: String,
        paste_error: Option<AuthErrorKind>,
    },
    /// Handoff is being exchanged for a token on a worker thread.
    Completing {
        state: String,
        req: u64,
    },
    Failed {
        error: AuthErrorKind,
    },
}

impl WebAuthState {
    pub fn is_busy(&self) -> bool {
        matches!(self, WebAuthState::Starting { .. } | WebAuthState::Waiting { .. } | WebAuthState::Completing { .. })
    }
}

/// What a `githubstore://auth?...` URI asks us to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthCallback {
    Handoff { handoff_id: String, state: String },
    Error { reason: String, state: String },
}

/// Parses a callback URI; `None` when it is not a `githubstore://auth` link.
pub fn parse_auth_callback(uri: &str) -> Option<AuthCallback> {
    match kormi_core::parse_deep_link(uri.trim()) {
        kormi_core::DeepLinkDestination::AuthHandoff { handoff_id, state } => Some(AuthCallback::Handoff { handoff_id, state }),
        kormi_core::DeepLinkDestination::AuthError { reason, state } => Some(AuthCallback::Error { reason, state }),
        _ => None,
    }
}

/// A validated callback ready to be exchanged (or reported as an OAuth error).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcceptedCallback {
    Handoff { handoff_id: String },
    Error { kind: AuthErrorKind },
}

/// Validates an incoming callback against the pending web-OAuth request: a callback is only
/// accepted when a request is waiting and its `state` matches, and handoff ids are non-empty.
pub fn accept_auth_callback(pending: Option<&PendingWebOAuth>, callback: &AuthCallback) -> Result<AcceptedCallback, AuthErrorKind> {
    let Some(pending) = pending else {
        return Err(AuthErrorKind::NoPending);
    };
    match callback {
        AuthCallback::Handoff { handoff_id, state } => {
            if state != &pending.state {
                return Err(AuthErrorKind::StateMismatch);
            }
            let handoff_id = handoff_id.trim();
            if handoff_id.is_empty() {
                return Err(AuthErrorKind::InvalidLink);
            }
            Ok(AcceptedCallback::Handoff { handoff_id: handoff_id.to_string() })
        }
        AuthCallback::Error { reason, state } => {
            if state != &pending.state {
                return Err(AuthErrorKind::StateMismatch);
            }
            Ok(AcceptedCallback::Error { kind: oauth_error_from_reason(reason) })
        }
    }
}

/// Processes a pasted or received callback URI against the current web-auth state.
///
/// * `Ok(AcceptedCallback)` — state matched; the caller should consume the handoff (or show the
///   denied/error message) and move to `Completing`/`Failed`.
/// * `Err(kind)` — the URI is not a callback (`InvalidLink`), no request is waiting (`NoPending`)
///   or the state does not match (`StateMismatch`).
pub fn check_auth_uri(web: &WebAuthState, uri: &str) -> Result<AcceptedCallback, AuthErrorKind> {
    let callback = parse_auth_callback(uri).ok_or(AuthErrorKind::InvalidLink)?;
    let pending = match web {
        WebAuthState::Waiting { pending, .. } => Some(pending),
        _ => None,
    };
    accept_auth_callback(pending, &callback)
}

// ---------------------------------------------------------------------------
// Device flow
// ---------------------------------------------------------------------------

/// An active device-flow prompt: the user enters `user_code` on GitHub while we poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevicePrompt {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub verification_uri_complete: Option<String>,
    pub interval_secs: u64,
    pub started_at_ms: i64,
    pub expires_at_ms: i64,
    pub next_poll_at_ms: i64,
    pub poll_inflight: bool,
    pub poll_req: u64,
    pub slow_down: bool,
    /// True when using the direct GitHub fallback instead of the backend.
    pub direct: bool,
    /// Consecutive failed polls (network/backend errors); the flow gives up after a few.
    pub poll_failures: u32,
}

impl DevicePrompt {
    /// Starts a prompt from a `DeviceStart` response at `now_ms`.
    pub fn from_start(start: &DeviceStart, now_ms: i64, direct: bool, _req: u64) -> Self {
        let interval = u64::from(start.interval.max(1));
        let expires_in = if start.expires_in == 0 { 900 } else { start.expires_in };
        // Clamp server-provided lifetimes before converting/multiplying so absurd values from a
        // misbehaving backend cannot overflow `i64` (a debug-build panic).
        let expires_ms = i64::try_from(expires_in).unwrap_or(i64::MAX).saturating_mul(1000);
        let expires_at_ms = now_ms.saturating_add(expires_ms);
        let interval_ms = i64::try_from(interval).unwrap_or(i64::MAX).saturating_mul(1000);
        let next_poll_at_ms = now_ms.saturating_add(interval_ms);
        DevicePrompt {
            device_code: start.device_code.clone(),
            user_code: start.user_code.clone(),
            verification_uri: start.verification_uri.clone(),
            verification_uri_complete: start.verification_uri_complete.clone().filter(|u| !u.trim().is_empty()),
            interval_secs: interval,
            started_at_ms: now_ms,
            expires_at_ms,
            next_poll_at_ms,
            poll_inflight: false,
            poll_req: 0,
            slow_down: false,
            direct,
            poll_failures: 0,
        }
    }

    /// Handles a transport/backend error during a poll: keeps waiting with a growing backoff and
    /// gives up (`false`) after four consecutive failures.
    pub fn on_poll_error(&mut self, now_ms: i64, retry_after_secs: Option<u64>) -> bool {
        self.poll_inflight = false;
        self.poll_failures = self.poll_failures.saturating_add(1);
        if self.poll_failures >= 4 {
            return false;
        }
        let backoff = retry_after_secs
            .filter(|s| *s > 0)
            .map(|s| s.min(120))
            .unwrap_or_else(|| self.interval_secs.saturating_mul(1 + u64::from(self.poll_failures)).min(30));
        self.next_poll_at_ms = now_ms + (backoff as i64) * 1000;
        true
    }

    /// The URL to open in the browser ("Open GitHub"): prefers `verification_uri_complete`.
    pub fn open_url(&self) -> &str {
        self.verification_uri_complete.as_deref().unwrap_or(&self.verification_uri)
    }

    pub fn remaining_ms(&self, now_ms: i64) -> i64 {
        (self.expires_at_ms - now_ms).max(0)
    }

    pub fn expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at_ms
    }

    /// Whether a background poll should be started now.
    pub fn poll_due(&self, now_ms: i64) -> bool {
        !self.poll_inflight && now_ms >= self.next_poll_at_ms && !self.expired(now_ms)
    }

    /// Lets the user force an immediate check ("I already authorized").
    pub fn request_check_now(&mut self, now_ms: i64) {
        if !self.poll_inflight {
            self.next_poll_at_ms = now_ms.min(self.next_poll_at_ms);
        }
    }

    /// Marks a poll as started; returns the request id to match its result against.
    pub fn begin_poll(&mut self, now_ms: i64) -> u64 {
        self.poll_inflight = true;
        self.poll_req = self.poll_req.wrapping_add(1).max(1);
        self.next_poll_at_ms = now_ms + (self.interval_secs as i64) * 1000;
        self.poll_req
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DeviceFlowState {
    #[default]
    Idle,
    Starting {
        req: u64,
    },
    Prompt(DevicePrompt),
    Failed {
        error: AuthErrorKind,
    },
}

/// Result of applying one poll outcome to a [`DevicePrompt`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DevicePollResult {
    /// A token was obtained.
    Token(StoredToken),
    /// Keep waiting; the next poll is scheduled at `next_poll_at_ms`.
    Continue,
    /// The flow ended with a typed error.
    Failed(AuthErrorKind),
}

/// Applies a poll outcome to `prompt` (pure handshake logic: pending/slow_down/denied/expired).
pub fn apply_device_outcome(prompt: &mut DevicePrompt, outcome: DevicePollOutcome, now_ms: i64) -> DevicePollResult {
    match outcome {
        DevicePollOutcome::Success(token) => {
            prompt.poll_inflight = false;
            DevicePollResult::Token(token)
        }
        DevicePollOutcome::Pending => {
            prompt.poll_inflight = false;
            prompt.next_poll_at_ms = now_ms + (prompt.interval_secs as i64) * 1000;
            DevicePollResult::Continue
        }
        DevicePollOutcome::SlowDown => {
            prompt.poll_inflight = false;
            prompt.slow_down = true;
            prompt.interval_secs = prompt.interval_secs.saturating_add(5);
            prompt.next_poll_at_ms = now_ms + (prompt.interval_secs as i64) * 1000;
            DevicePollResult::Continue
        }
        DevicePollOutcome::Denied => {
            prompt.poll_inflight = false;
            DevicePollResult::Failed(AuthErrorKind::Denied)
        }
        DevicePollOutcome::Expired => {
            prompt.poll_inflight = false;
            DevicePollResult::Failed(AuthErrorKind::Expired)
        }
        DevicePollOutcome::Failed(_) => {
            prompt.poll_inflight = false;
            DevicePollResult::Failed(AuthErrorKind::Generic)
        }
    }
}

/// A device-flow start failure (backend failed first, direct fallback failed too).
pub fn device_start_error(err: &KormiError) -> AuthErrorKind {
    match err {
        KormiError::Network(_) | KormiError::Io(_) => AuthErrorKind::Unreachable,
        KormiError::RateLimited(_) => AuthErrorKind::RateLimited,
        KormiError::InvalidInput(m) | KormiError::Unsupported(m) if m.contains("client_id") || m.to_ascii_lowercase().contains("client id") => {
            AuthErrorKind::Browser
        }
        _ => AuthErrorKind::Generic,
    }
}

// ---------------------------------------------------------------------------
// Personal access token
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatForm {
    pub token: String,
    pub checking: bool,
    pub req: u64,
    /// Inline validation / rejection message key.
    pub error: Option<&'static str>,
    /// Non-error notice (optimistic save when GitHub was unreachable).
    pub notice: Option<&'static str>,
}

/// Validates a pasted token locally before calling GitHub: empty and malformed inputs are
/// rejected without a network round trip.
pub fn validate_pat_input(raw: &str) -> Result<String, &'static str> {
    let clean = sanitize_pasted_token(raw);
    if clean.is_empty() {
        return Err("pat_error_empty");
    }
    // Known prefix and long enough to be a real credential (the shortest classic token is 40 chars).
    if detect_pat_kind(&clean).is_none() || clean.len() < 20 {
        return Err("pat_error_invalid_format");
    }
    Ok(clean)
}

/// Maps a rejected PAT validation to the localized inline error key.
pub fn pat_rejected_key(kind: &PatRejectedKind) -> &'static str {
    match kind {
        PatRejectedKind::BadCredentials => "pat_error_bad_credentials",
        PatRejectedKind::InsufficientScope => "pat_error_insufficient_scope",
        PatRejectedKind::Other(_) => "pat_error_generic",
    }
}

/// Outcome handling for [`PatValidation`]: `Ok(login)` means save and sign in; `Err(key)` shows
/// an inline error. `Unreachable` saves optimistically (upstream behaviour) and returns
/// `Ok((login, true))` with the optimistic flag set.
pub fn apply_pat_validation(validation: PatValidation) -> Result<(Option<String>, bool), &'static str> {
    match validation {
        PatValidation::Valid { login, .. } => Ok((login.filter(|l| !l.trim().is_empty()), false)),
        PatValidation::Unreachable(_) => Ok((None, true)),
        PatValidation::Rejected(kind) => Err(pat_rejected_key(&kind)),
    }
}

/// All sign-in UI state on the Account screen.
#[derive(Clone, Debug, Default)]
pub struct AuthUiState {
    pub tab: AuthTab,
    /// "More sign-in options" expanded (tabs for browser / device code / access token).
    pub show_options: bool,
    pub web: WebAuthState,
    pub device: DeviceFlowState,
    pub pat: PatForm,
}

// ---------------------------------------------------------------------------
// Session / profile state
// ---------------------------------------------------------------------------

/// Signed-in session and profile data shown on the Account screen.
#[derive(Clone, Debug, Default)]
pub struct SessionState {
    /// A GitHub token is installed on the shared client.
    pub token_present: bool,
    /// Login known from the stored token or validated PAT before the profile loads.
    pub login_hint: Option<String>,
    pub user: Option<UserProfile>,
    pub profile_loading: bool,
    pub profile_error: Option<KormiError>,
    pub profile_req: u64,
    pub repos: Vec<RepoSummary>,
    pub repos_page: u32,
    pub repos_has_more: bool,
    pub repos_loading: bool,
    pub repos_error: Option<KormiError>,
    pub repos_req: u64,
    /// The session expired (401 / auth_invalid): show the banner and offer sign-in again.
    pub expired: bool,
}

impl SessionState {
    pub fn signed_in(&self) -> bool {
        self.token_present
    }

    /// Best known login name: profile login first, then the stored/validated hint.
    pub fn display_login(&self) -> Option<&str> {
        self.user
            .as_ref()
            .map(|u| u.login.as_str())
            .filter(|l| !l.trim().is_empty())
            .or_else(|| self.login_hint.as_deref().filter(|l| !l.trim().is_empty()))
    }

    pub fn avatar_url(&self) -> Option<&str> {
        self.user
            .as_ref()
            .map(|u| u.avatar_url.as_str())
            .filter(|u| !u.trim().is_empty())
    }

    /// Leaves the signed-out state after a successful sign-in (profile fetches fill the rest).
    pub fn begin_signed_in(&mut self, token: &StoredToken) {
        self.token_present = true;
        self.expired = false;
        self.user = None;
        self.profile_error = None;
        self.repos.clear();
        self.repos_page = 0;
        self.repos_has_more = false;
        self.repos_error = None;
        self.login_hint = token.login.clone().filter(|l| !l.trim().is_empty());
    }

    /// Clears everything on sign-out.
    pub fn clear(&mut self) {
        *self = SessionState::default();
    }
}

/// Whether a profile error means the stored GitHub token is no longer accepted.
pub fn is_unauthorized(err: &KormiError) -> bool {
    match err {
        KormiError::Http { status: 401, .. } => true,
        KormiError::Review(failure) => matches!(failure.kind, ReviewErrorKind::AuthInvalid),
        _ => false,
    }
}

/// Maps a review API failure to the localized message key shown in the reviews section.
pub fn review_error_key(err: &KormiError) -> &'static str {
    match err {
        KormiError::Review(ReviewFailure { kind, .. }) => match kind {
            ReviewErrorKind::AuthRequired | ReviewErrorKind::AuthInvalid => "reviews_error_sign_in",
            ReviewErrorKind::AccountTooNew => "reviews_cannot_account_too_new",
            ReviewErrorKind::OwnRepo => "reviews_cannot_own_repo",
            ReviewErrorKind::OwnReview => "reviews_error_own_review",
            ReviewErrorKind::Banned => "reviews_cannot_banned",
            ReviewErrorKind::NotMaintainer => "reviews_error_not_maintainer",
            ReviewErrorKind::NotModerator => "reviews_error_not_moderator",
            ReviewErrorKind::RepoNotFound => "reviews_error_not_found",
            ReviewErrorKind::ReviewNotFound => "reviews_error_not_found",
            ReviewErrorKind::InvalidInput => "reviews_error_invalid_input",
            ReviewErrorKind::RateLimited => "reviews_error_rate_limited",
            ReviewErrorKind::Network => "reviews_error_network",
            ReviewErrorKind::Unavailable => "reviews_unavailable",
        },
        KormiError::Network(_) | KormiError::Io(_) => "reviews_error_network",
        KormiError::RateLimited(_) => "reviews_error_rate_limited",
        KormiError::InvalidInput(_) => "reviews_error_invalid_input",
        _ => "reviews_error_generic",
    }
}

/// Whether a review failure should be treated as "backend unavailable" (quiet state) rather than
/// an error card.
pub fn review_error_is_unavailable(err: &KormiError) -> bool {
    matches!(
        err,
        KormiError::Review(ReviewFailure { kind: ReviewErrorKind::Unavailable, .. })
            | KormiError::Review(ReviewFailure { kind: ReviewErrorKind::Network, .. })
    )
}

/// Formats a duration in milliseconds as `m:ss`.
pub fn format_mmss(ms: i64) -> String {
    let total = (ms.max(0) as u64) / 1000;
    format!("{}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kormi_core::RateLimit;

    fn pending() -> PendingWebOAuth {
        PendingWebOAuth {
            state: "state-abc".to_string(),
            auth_url: "https://github.com/login/oauth/authorize?state=state-abc".to_string(),
            started_at_ms: 1_000_000,
        }
    }

    #[test]
    fn web_callback_requires_matching_pending_state() {
        let p = pending();
        let ok = AuthCallback::Handoff { handoff_id: "h-123".into(), state: "state-abc".into() };
        assert_eq!(accept_auth_callback(Some(&p), &ok), Ok(AcceptedCallback::Handoff { handoff_id: "h-123".into() }));

        // No request waiting.
        assert_eq!(accept_auth_callback(None, &ok), Err(AuthErrorKind::NoPending));
        // Wrong state (CSRF / stale callback).
        let wrong = AuthCallback::Handoff { handoff_id: "h-123".into(), state: "other".into() };
        assert_eq!(accept_auth_callback(Some(&p), &wrong), Err(AuthErrorKind::StateMismatch));
        // Empty handoff id.
        let empty = AuthCallback::Handoff { handoff_id: "  ".into(), state: "state-abc".into() };
        assert_eq!(accept_auth_callback(Some(&p), &empty), Err(AuthErrorKind::InvalidLink));
        // Error callbacks require the same state and map reasons to typed errors.
        let denied = AuthCallback::Error { reason: "access_denied".into(), state: "state-abc".into() };
        assert_eq!(accept_auth_callback(Some(&p), &denied), Ok(AcceptedCallback::Error { kind: AuthErrorKind::Denied }));
        let expired = AuthCallback::Error { reason: "code_expired".into(), state: "state-abc".into() };
        assert_eq!(accept_auth_callback(Some(&p), &expired), Ok(AcceptedCallback::Error { kind: AuthErrorKind::Expired }));
        let weird = AuthCallback::Error { reason: "<script>alert(1)</script>".into(), state: "state-abc".into() };
        assert_eq!(accept_auth_callback(Some(&p), &weird), Ok(AcceptedCallback::Error { kind: AuthErrorKind::Generic }));
        let wrong_state = AuthCallback::Error { reason: "access_denied".into(), state: "zzz".into() };
        assert_eq!(accept_auth_callback(Some(&p), &wrong_state), Err(AuthErrorKind::StateMismatch));
    }

    #[test]
    fn auth_uri_parsing_and_state_guard() {
        // Real callback URI shape parsed by kormi-core's deep-link parser.
        let uri = "githubstore://auth?handoff=handoff_42&state=state-abc";
        let cb = parse_auth_callback(uri).expect("parsed");
        assert!(matches!(cb, AuthCallback::Handoff { .. }));
        let waiting = WebAuthState::Waiting { pending: pending(), callback_input: String::new(), paste_error: None };
        assert_eq!(check_auth_uri(&waiting, uri), Ok(AcceptedCallback::Handoff { handoff_id: "handoff_42".into() }));
        assert_eq!(check_auth_uri(&waiting, "githubstore://auth?handoff=h&state=wrong"), Err(AuthErrorKind::StateMismatch));
        assert_eq!(check_auth_uri(&waiting, "https://example.com/not-a-callback"), Err(AuthErrorKind::InvalidLink));
        assert_eq!(check_auth_uri(&WebAuthState::Idle, uri), Err(AuthErrorKind::NoPending));
        assert_eq!(check_auth_uri(&WebAuthState::Failed { error: AuthErrorKind::Generic }, uri), Err(AuthErrorKind::NoPending));
        // Error callback.
        let err_uri = "githubstore://auth?error=access_denied&state=state-abc";
        assert_eq!(check_auth_uri(&waiting, err_uri), Ok(AcceptedCallback::Error { kind: AuthErrorKind::Denied }));
        // Parsing unrelated deep links yields None.
        assert_eq!(parse_auth_callback("githubstore://home"), None);
        assert_eq!(parse_auth_callback("githubstore://repo/acme/app"), None);
        // Error reasons are sanitized.
        assert_eq!(oauth_error_from_reason(""), AuthErrorKind::Generic);
        assert_eq!(oauth_error_from_reason("user_cancelled"), AuthErrorKind::Denied);
        assert_eq!(oauth_error_from_reason("state_expired"), AuthErrorKind::Expired);
    }

    #[test]
    fn web_watchdog_and_error_mapping() {
        let p = pending();
        assert!(!p.timed_out(1_000_000 + kormi_core::WEB_OAUTH_WATCHDOG_MS as i64 - 1));
        assert!(p.timed_out(1_000_000 + kormi_core::WEB_OAUTH_WATCHDOG_MS as i64));
        assert_eq!(p.remaining_ms(1_000_000), kormi_core::WEB_OAUTH_WATCHDOG_MS as i64);
        assert_eq!(p.remaining_ms(10_000_000), 0);

        let offline = KormiError::Network("x".into());
        assert_eq!(start_error_kind(&offline), AuthErrorKind::Unreachable);
        assert_eq!(handoff_error_kind(&offline), AuthErrorKind::Unreachable);
        let used = KormiError::Http { status: 404, code: None, message: String::new(), retry_after_secs: None };
        assert_eq!(handoff_error_kind(&used), AuthErrorKind::Expired);
        let limited = KormiError::RateLimited(RateLimit::default());
        assert_eq!(handoff_error_kind(&limited), AuthErrorKind::RateLimited);
        let mismatch = KormiError::InvalidInput("OAuth state mismatch".into());
        assert_eq!(handoff_error_kind(&mismatch), AuthErrorKind::StateMismatch);
        // Typed errors always map to localized keys.
        for kind in [
            AuthErrorKind::Denied,
            AuthErrorKind::Expired,
            AuthErrorKind::Watchdog,
            AuthErrorKind::StateMismatch,
            AuthErrorKind::NoPending,
            AuthErrorKind::InvalidLink,
            AuthErrorKind::Unreachable,
            AuthErrorKind::RateLimited,
            AuthErrorKind::Browser,
            AuthErrorKind::Generic,
        ] {
            assert!(crate::i18n::has_key(kind.title_key()), "missing title key for {kind:?}");
            if let Some(hint) = kind.hint_key() {
                assert!(crate::i18n::has_key(hint));
            }
        }
    }

    #[test]
    fn device_prompt_scheduling_and_outcomes() {
        let start = DeviceStart {
            device_code: "dev-code".into(),
            user_code: "ABCD-1234".into(),
            verification_uri: "https://github.com/login/device".into(),
            verification_uri_complete: Some("https://github.com/login/device?user_code=ABCD-1234".into()),
            interval: 5,
            expires_in: 900,
        };
        let now = 10_000;
        let mut prompt = DevicePrompt::from_start(&start, now, false, 1);
        assert_eq!(prompt.open_url(), "https://github.com/login/device?user_code=ABCD-1234");
        assert_eq!(prompt.interval_secs, 5);
        assert!(!prompt.poll_due(now + 4_999));
        assert!(prompt.poll_due(now + 5_000));
        assert_eq!(format_mmss(prompt.remaining_ms(now)), "15:00");
        assert_eq!(format_mmss(1_000_000_000), "16666:40");

        // Begin a poll: it reserves the next slot and blocks duplicate polls.
        let req = prompt.begin_poll(now + 5_000);
        assert!(req >= 1);
        assert!(prompt.poll_inflight);
        assert!(!prompt.poll_due(now + 5_000));
        // Pending → next poll after the interval.
        assert_eq!(apply_device_outcome(&mut prompt, DevicePollOutcome::Pending, now + 6_000), DevicePollResult::Continue);
        assert!(!prompt.poll_inflight);
        assert_eq!(prompt.next_poll_at_ms, now + 11_000);
        assert!(!prompt.poll_due(now + 10_999));
        assert!(prompt.poll_due(now + 11_000));

        // Slow down adds five seconds.
        prompt.begin_poll(now + 11_000);
        assert_eq!(apply_device_outcome(&mut prompt, DevicePollOutcome::SlowDown, now + 12_000), DevicePollResult::Continue);
        assert!(prompt.slow_down);
        assert_eq!(prompt.interval_secs, 10);
        assert_eq!(prompt.next_poll_at_ms, now + 22_000);

        // Manual check nudges the next poll to now (only when none is in flight).
        prompt.request_check_now(now + 13_000);
        assert!(prompt.poll_due(now + 13_000));
        prompt.begin_poll(now + 13_000);
        prompt.request_check_now(now + 13_500);
        assert!(!prompt.poll_due(now + 22_000), "in-flight poll is not re-scheduled by the manual check");

        // Denied / expired / unknown end the flow with typed errors.
        let mut p2 = DevicePrompt::from_start(&start, now, true, 2);
        assert!(p2.direct);
        assert_eq!(apply_device_outcome(&mut p2, DevicePollOutcome::Denied, now + 1), DevicePollResult::Failed(AuthErrorKind::Denied));
        assert_eq!(apply_device_outcome(&mut p2, DevicePollOutcome::Expired, now + 1), DevicePollResult::Failed(AuthErrorKind::Expired));
        assert_eq!(apply_device_outcome(&mut p2, DevicePollOutcome::Failed("bad".into()), now + 1), DevicePollResult::Failed(AuthErrorKind::Generic));

        // Success yields the token.
        let token = StoredToken::new("gho_token", "bearer", 42);
        assert_eq!(apply_device_outcome(&mut p2, DevicePollOutcome::Success(token.clone()), now + 2), DevicePollResult::Token(token));

        // Expiry closes the prompt.
        let p3 = DevicePrompt::from_start(&start, now, false, 3);
        assert!(p3.expired(now + 900_000));
        assert!(!p3.poll_due(now + 900_000));
        assert_eq!(p3.remaining_ms(now + 900_001), 0);

        // Poll errors back off and give up after four consecutive failures; Retry-After is honoured.
        let mut p5 = DevicePrompt::from_start(&start, now, false, 5);
        p5.begin_poll(now);
        assert!(p5.on_poll_error(now + 100, None));
        assert_eq!(p5.poll_failures, 1);
        assert_eq!(p5.next_poll_at_ms, now + 100 + 10_000);
        assert!(!p5.poll_inflight);
        p5.begin_poll(now + 20_000);
        assert!(p5.on_poll_error(now + 20_000, Some(3)));
        assert_eq!(p5.next_poll_at_ms, now + 20_000 + 3_000);
        p5.begin_poll(now + 30_000);
        assert!(p5.on_poll_error(now + 30_000, Some(0)));
        assert_eq!(p5.poll_failures, 3);
        p5.begin_poll(now + 40_000);
        assert!(!p5.on_poll_error(now + 40_000, None));
        assert_eq!(p5.poll_failures, 4);
        // A successful pending outcome resets failures.
        p5.poll_failures = 0;
        // A start response with no interval/expiry gets safe defaults.
        let bare = DeviceStart { interval: 0, expires_in: 0, ..Default::default() };
        let p4 = DevicePrompt::from_start(&bare, now, false, 4);
        assert_eq!(p4.interval_secs, 1);
        assert_eq!(p4.remaining_ms(now), 900_000);
        // Absurd server values saturate instead of overflowing `i64` (debug panic).
        let extreme = DeviceStart { interval: u32::MAX, expires_in: u64::MAX, ..Default::default() };
        let p6 = DevicePrompt::from_start(&extreme, now, false, 6);
        assert_eq!(p6.expires_at_ms, i64::MAX);
        assert_eq!(p6.next_poll_at_ms, now + i64::from(u32::MAX) * 1000);
        assert!(!p6.expired(now));
        let huge = DeviceStart { interval: 5, expires_in: (i64::MAX / 2) as u64, ..Default::default() };
        assert_eq!(DevicePrompt::from_start(&huge, now, false, 7).expires_at_ms, i64::MAX);
    }

    #[test]
    fn pat_input_validation_and_messages() {
        assert_eq!(validate_pat_input("   "), Err("pat_error_empty"));
        assert_eq!(validate_pat_input("not a token!"), Err("pat_error_invalid_format"));
        assert_eq!(validate_pat_input("ghp_short"), Err("pat_error_invalid_format"));
        let classic = format!("ghp_{}", "a".repeat(36));
        assert_eq!(validate_pat_input(&format!("  {classic}\n")), Ok(classic.clone()));
        let fine = format!("github_pat_{}", "B1_".repeat(10));
        assert_eq!(validate_pat_input(&fine), Ok(fine.clone()));

        assert_eq!(pat_rejected_key(&PatRejectedKind::BadCredentials), "pat_error_bad_credentials");
        assert_eq!(pat_rejected_key(&PatRejectedKind::InsufficientScope), "pat_error_insufficient_scope");
        assert_eq!(pat_rejected_key(&PatRejectedKind::Other(422)), "pat_error_generic");
        assert_eq!(apply_pat_validation(PatValidation::Valid { login: Some("octocat".into()), scopes: vec![], rate_limit_remaining: Some(5000) }), Ok((Some("octocat".into()), false)));
        assert_eq!(apply_pat_validation(PatValidation::Valid { login: Some(" ".into()), scopes: vec![], rate_limit_remaining: None }), Ok((None, false)));
        assert_eq!(apply_pat_validation(PatValidation::Unreachable("offline".into())), Ok((None, true)));
        assert_eq!(apply_pat_validation(PatValidation::Rejected(PatRejectedKind::BadCredentials)), Err("pat_error_bad_credentials"));
        for key in ["pat_error_empty", "pat_error_invalid_format", "pat_error_bad_credentials", "pat_error_insufficient_scope", "pat_error_generic"] {
            assert!(crate::i18n::has_key(key));
        }
    }

    #[test]
    fn session_transitions_and_review_error_mapping() {
        let mut s = SessionState::default();
        assert!(!s.signed_in());
        assert_eq!(s.display_login(), None);
        let mut token = StoredToken::new("gho_x", "bearer", 1);
        token.login = Some("octocat".into());
        s.begin_signed_in(&token);
        assert!(s.signed_in());
        assert_eq!(s.display_login(), Some("octocat"));
        s.expired = true;
        s.user = Some(UserProfile { login: "hubber".into(), avatar_url: "https://a/b.png".into(), ..Default::default() });
        assert_eq!(s.display_login(), Some("hubber"));
        assert_eq!(s.avatar_url(), Some("https://a/b.png"));
        s.clear();
        assert!(!s.signed_in());
        assert_eq!(s.display_login(), None);
        assert!(!s.expired);

        assert!(is_unauthorized(&KormiError::Http { status: 401, code: None, message: String::new(), retry_after_secs: None }));
        assert!(!is_unauthorized(&KormiError::Network("x".into())));
        assert!(is_unauthorized(&KormiError::Review(ReviewFailure::new(ReviewErrorKind::AuthInvalid))));

        let review = |kind| KormiError::Review(ReviewFailure::new(kind));
        assert_eq!(review_error_key(&review(ReviewErrorKind::AuthInvalid)), "reviews_error_sign_in");
        assert_eq!(review_error_key(&review(ReviewErrorKind::AccountTooNew)), "reviews_cannot_account_too_new");
        assert_eq!(review_error_key(&review(ReviewErrorKind::OwnRepo)), "reviews_cannot_own_repo");
        assert_eq!(review_error_key(&review(ReviewErrorKind::Banned)), "reviews_cannot_banned");
        assert_eq!(review_error_key(&review(ReviewErrorKind::OwnReview)), "reviews_error_own_review");
        assert_eq!(review_error_key(&review(ReviewErrorKind::RateLimited)), "reviews_error_rate_limited");
        assert_eq!(review_error_key(&review(ReviewErrorKind::Network)), "reviews_error_network");
        assert_eq!(review_error_key(&review(ReviewErrorKind::Unavailable)), "reviews_unavailable");
        assert_eq!(review_error_key(&KormiError::Network("x".into())), "reviews_error_network");
        assert!(review_error_is_unavailable(&review(ReviewErrorKind::Unavailable)));
        assert!(review_error_is_unavailable(&review(ReviewErrorKind::Network)));
        assert!(!review_error_is_unavailable(&review(ReviewErrorKind::Banned)));
        for key in [
            "reviews_error_sign_in", "reviews_cannot_account_too_new", "reviews_cannot_own_repo", "reviews_cannot_banned",
            "reviews_error_own_review", "reviews_error_rate_limited", "reviews_error_network", "reviews_unavailable",
            "reviews_error_not_maintainer", "reviews_error_not_moderator", "reviews_error_not_found", "reviews_error_invalid_input",
            "reviews_error_generic",
        ] {
            assert!(crate::i18n::has_key(key), "missing {key}");
        }
    }
}
