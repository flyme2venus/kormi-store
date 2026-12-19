//! Reviews UI state for the Details page plus pure helpers (draft validation, vote arithmetic,
//! list merging, typed error mapping). Network calls live in `app.rs`.

use std::collections::{BTreeMap, HashSet};

use kormi_core::{
    KormiError, MyReviewState, RatingSummary, ReportReason, Review, ReviewDraft, ReviewErrorKind, ReviewFailure,
    ReviewSort,
};

use crate::account::review_error_key;
use crate::nav::RepoKey;

/// Maximum review text length in Unicode code points (docs/agents/reviews.md).
pub const REVIEW_TEXT_MAX: usize = 2000;
/// Maximum report note length in Unicode code points.
pub const REPORT_NOTE_MAX: usize = 500;
/// Maximum app label length.
pub const APP_LABEL_MAX: usize = 128;
/// Platform tag stored with reviews written from this client.
pub const REVIEW_PLATFORM: &str = "windows";

/// State of the viewer's personal review state (`GET .../mine`).
#[derive(Clone, Debug, Default)]
pub enum MineLoad {
    #[default]
    NotLoaded,
    Loading,
    Loaded(MyReviewState),
    Error(KormiError),
}

impl MineLoad {
    pub fn state(&self) -> Option<&MyReviewState> {
        match self {
            MineLoad::Loaded(state) => Some(state),
            _ => None,
        }
    }
}

/// Review editor state (new review or editing the existing one).
#[derive(Clone, Debug)]
pub struct ReviewComposer {
    pub editing: bool,
    /// 0 = no rating picked yet, 1..=5 = stars.
    pub rating: u8,
    pub text: String,
    pub app_label: String,
    pub version: String,
    pub submitting: bool,
    pub error: Option<&'static str>,
}

impl ReviewComposer {
    /// A new review pre-filled with a picked rating (0 = none yet) and the version being reviewed.
    pub fn new(rating: u8, version: Option<&str>) -> Self {
        ReviewComposer {
            editing: false,
            rating: rating.min(5),
            text: String::new(),
            app_label: String::new(),
            version: version.unwrap_or("").to_string(),
            submitting: false,
            error: None,
        }
    }

    /// Editing an existing review: pre-fills rating, text, version and app label.
    pub fn from_existing(review: &Review, version_fallback: Option<&str>) -> Self {
        ReviewComposer {
            editing: true,
            rating: review.rating.clamp(1, 5) as u8,
            text: review.text.clone().unwrap_or_default(),
            app_label: review.app_label.clone().unwrap_or_default(),
            version: review
                .version
                .clone()
                .filter(|v| !v.trim().is_empty())
                .or_else(|| version_fallback.map(str::to_string))
                .unwrap_or_default(),
            submitting: false,
            error: None,
        }
    }

    /// Character counter shown under the text field: `(used, max)` in Unicode code points.
    pub fn counter(&self) -> (usize, usize) {
        (self.text.chars().count(), REVIEW_TEXT_MAX)
    }
}

/// Report dialog state for one review.
#[derive(Clone, Debug)]
pub struct ReportDialog {
    pub review_id: String,
    pub author: String,
    pub reason: ReportReason,
    pub note: String,
    pub submitting: bool,
    pub error: Option<&'static str>,
}

/// Reviews section state inside one Details page.
#[derive(Clone, Debug, Default)]
pub struct ReviewsState {
    /// Auth state (`client.github_token().is_some()`) the current data was fetched with; when it
    /// changes (sign-in / sign-out) the data is reloaded.
    pub loaded_with_token: Option<bool>,
    pub started: bool,
    pub summary: Option<RatingSummary>,
    pub items: Vec<Review>,
    pub page: u32,
    pub has_more: bool,
    pub sort: ReviewSort,
    /// Optional star filter (1..=5) applied by the backend.
    pub rating_filter: Option<u8>,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<KormiError>,
    /// Backend unreachable: show the quiet "unavailable" line instead of an error card.
    pub unavailable: bool,
    pub req: u64,
    pub more_req: u64,
    /// After the viewer's own write, public reads pass a `fresh` nonce until this timestamp.
    pub fresh_until_ms: i64,
    pub mine: MineLoad,
    pub mine_loading: bool,
    pub mine_req: u64,
    /// Viewer's votes by review id (`1` up, `-1` down).
    pub votes: BTreeMap<String, i32>,
    /// Review ids with a vote request in flight (buttons disabled meanwhile).
    pub vote_pending: HashSet<String>,
    pub composer: Option<ReviewComposer>,
    pub delete_confirm: bool,
    pub deleting: bool,
    pub delete_req: u64,
    pub report: Option<ReportDialog>,
    /// Review ids whose long text is expanded.
    pub expanded: HashSet<String>,
    /// Transient inline notice (a failed action), mapped to an i18n key.
    pub notice: Option<&'static str>,
    pub write_req: u64,
}

impl ReviewsState {
    /// Resets everything that depends on the signed-in identity (keeps sort preference).
    pub fn reset_for_auth_change(&mut self) {
        let sort = self.sort;
        *self = ReviewsState { sort, ..ReviewsState::default() };
    }

    /// The viewer's own review id, when `/mine` has one.
    pub fn own_review(&self) -> Option<&Review> {
        self.mine.state().and_then(|s| s.review.as_ref())
    }

    /// The viewer's vote on `review_id` (0 = none).
    pub fn vote_of(&self, review_id: &str) -> i32 {
        self.votes.get(review_id).copied().unwrap_or(0)
    }
}

/// Whether the reviews section should offer the "rate this app" controls: signed in normally
/// (never when the session is known to be expired).
pub fn can_rate(signed_in: bool, session_expired: bool) -> bool {
    signed_in && !session_expired
}

// ---------------------------------------------------------------------------
// Pure validation / arithmetic helpers
// ---------------------------------------------------------------------------

/// Builds a [`ReviewDraft`] from the composer fields; validates rating, text and label limits
/// (Unicode code points, matching the backend's 2000/128 limits) and trims optional fields.
pub fn build_review_draft(rating: u8, text: &str, version: &str, app_label: &str) -> Result<ReviewDraft, &'static str> {
    if !(1..=5).contains(&rating) {
        return Err("reviews_error_rating_required");
    }
    // The backend trims before storing, so surrounding whitespace does not count against limits.
    let text = text.trim();
    if text.chars().count() > REVIEW_TEXT_MAX {
        return Err("reviews_error_text_too_long");
    }
    let label = app_label.trim();
    if label.chars().count() > APP_LABEL_MAX {
        return Err("reviews_error_app_label_too_long");
    }
    let version = version.trim();
    Ok(ReviewDraft {
        rating: i32::from(rating),
        text: if text.is_empty() { None } else { Some(text.to_string()) },
        version: if version.is_empty() { None } else { Some(version.to_string()) },
        platform: Some(REVIEW_PLATFORM.to_string()),
        app_label: if label.is_empty() { None } else { Some(label.to_string()) },
    })
}

/// Validates the optional report note: blank becomes `None`; over 500 code points is rejected.
pub fn validate_report_note(note: &str) -> Result<Option<String>, &'static str> {
    if note.chars().count() > REPORT_NOTE_MAX {
        return Err("reviews_error_note_too_long");
    }
    let trimmed = note.trim();
    Ok(if trimmed.is_empty() { None } else { Some(trimmed.to_string()) })
}

/// Computes the new vote value when the user taps `clicked` (`1` up, `-1` down): tapping the
/// current vote takes it back (`None`).
pub fn next_vote(current: i32, clicked: i8) -> Option<i8> {
    if clicked != 1 && clicked != -1 {
        return None;
    }
    if current == i32::from(clicked) { None } else { Some(clicked) }
}

/// Net score change applied to a review displayed with `score` when the viewer's vote moves from
/// `previous` (0, 1 or -1) to `next`.
pub fn score_after_vote(score: i32, previous: i32, next: Option<i8>) -> i32 {
    score - previous + i32::from(next.unwrap_or(0))
}

/// Appends `incoming` page items to `existing`, skipping duplicate ids and (when given) the
/// viewer's own pinned review id so it never shows twice.
pub fn merge_review_page(existing: &mut Vec<Review>, incoming: Vec<Review>, own_id: Option<&str>) {
    for review in incoming {
        if own_id.is_some_and(|own| own == review.id) {
            continue;
        }
        if !existing.iter().any(|r| r.id == review.id) {
            existing.push(review);
        }
    }
}

/// Reviews to display in the public list: everything except the viewer's own pinned review.
pub fn visible_reviews<'a>(state: &'a ReviewsState) -> Vec<&'a Review> {
    let own_id = state.own_review().map(|r| r.id.as_str());
    state.items.iter().filter(|r| Some(r.id.as_str()) != own_id).collect()
}

/// i18n key of a sort option.
pub fn sort_label_key(sort: ReviewSort) -> &'static str {
    match sort {
        ReviewSort::Top => "reviews_sort_top",
        ReviewSort::Newest => "reviews_sort_newest",
        ReviewSort::Highest => "reviews_sort_highest",
        ReviewSort::Lowest => "reviews_sort_lowest",
    }
}

/// All sort options in display order.
pub const REVIEW_SORTS: [ReviewSort; 4] = [ReviewSort::Top, ReviewSort::Newest, ReviewSort::Highest, ReviewSort::Lowest];

/// i18n key for the descriptive level of a rating (`reviews_level_1..5`).
pub fn rating_level_key(rating: i32) -> Option<&'static str> {
    match rating {
        1 => Some("reviews_level_1"),
        2 => Some("reviews_level_2"),
        3 => Some("reviews_level_3"),
        4 => Some("reviews_level_4"),
        5 => Some("reviews_level_5"),
        _ => None,
    }
}

/// i18n key for a report reason choice.
pub fn report_reason_key(reason: ReportReason) -> &'static str {
    match reason {
        ReportReason::Spam => "reviews_report_spam",
        ReportReason::Offensive => "reviews_report_offensive",
        ReportReason::OffTopic => "reviews_report_off_topic",
        ReportReason::Other => "reviews_report_other",
    }
}

/// All report reasons in display order.
pub const REPORT_REASONS: [ReportReason; 4] = [
    ReportReason::Spam,
    ReportReason::Offensive,
    ReportReason::OffTopic,
    ReportReason::Other,
];

/// i18n key for the "cannot review" reason returned by `/mine`.
pub fn cannot_review_key(reason: &str) -> Option<&'static str> {
    match reason.trim() {
        "own_repo" => Some("reviews_cannot_own_repo"),
        "account_too_new" => Some("reviews_cannot_account_too_new"),
        "banned" => Some("reviews_cannot_banned"),
        _ => None,
    }
}

/// Whether `err` means the viewer's session is no longer valid (`auth_invalid` from reviews).
pub fn is_session_expiry(err: &KormiError) -> bool {
    matches!(err, KormiError::Review(ReviewFailure { kind: ReviewErrorKind::AuthInvalid, .. }))
}

/// Whether `err` means the viewer must sign in (either no token was sent or the token is bad).
pub fn needs_sign_in(err: &KormiError) -> bool {
    matches!(
        err,
        KormiError::Review(ReviewFailure { kind: ReviewErrorKind::AuthRequired | ReviewErrorKind::AuthInvalid, .. })
    )
}

/// Message key for a failed review page load: `None` means the quiet "unavailable" state.
pub fn page_error_key(err: &KormiError) -> Option<&'static str> {
    if crate::account::review_error_is_unavailable(err) {
        None
    } else {
        Some(review_error_key(err))
    }
}

/// Summary average formatted to one decimal (`4.3`), or `None` when there are no reviews.
pub fn average_text(summary: &RatingSummary) -> Option<String> {
    if summary.count == 0 {
        return None;
    }
    summary.average.map(|a| format!("{a:.1}"))
}

/// Reviews target for a repository key (`host` is normalized: `github.com` is the default).
pub fn review_target(key: &RepoKey) -> kormi_core::ReviewTarget {
    let mut target = kormi_core::ReviewTarget::new(key.owner.clone(), key.name.clone());
    if let Some(host) = key.source_host.as_deref() {
        target = target.with_host(host);
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(id: &str, rating: i32) -> Review {
        Review { id: id.into(), rating, ..Default::default() }
    }

    #[test]
    fn review_draft_validation_boundaries() {
        // Rating must be 1..=5.
        assert_eq!(build_review_draft(0, "text", "", ""), Err("reviews_error_rating_required"));
        assert_eq!(build_review_draft(6, "text", "", ""), Err("reviews_error_rating_required"));
        // A rating alone is a valid review (text is optional and trimmed to None when blank).
        let draft = build_review_draft(5, "   ", " v1.4.2 ", "  ").unwrap();
        assert_eq!(draft.rating, 5);
        assert_eq!(draft.text, None);
        assert_eq!(draft.version.as_deref(), Some("v1.4.2"));
        assert_eq!(draft.app_label, None);
        assert_eq!(draft.platform.as_deref(), Some("windows"));

        let draft = build_review_draft(4, "  Great app\nworks well  ", "v1.0", " Desktop ").unwrap();
        assert_eq!(draft.rating, 4);
        assert_eq!(draft.text.as_deref(), Some("Great app\nworks well"));
        assert_eq!(draft.app_label.as_deref(), Some("Desktop"));

        // 2000 code points fit; 2001 do not. Multi-byte characters count as one each.
        let max_ok = "é".repeat(REVIEW_TEXT_MAX);
        assert!(build_review_draft(3, &max_ok, "", "").is_ok());
        let too_long = "é".repeat(REVIEW_TEXT_MAX + 1);
        assert_eq!(build_review_draft(3, &too_long, "", ""), Err("reviews_error_text_too_long"));
        // Surrounding whitespace does not count against the limit.
        let padded = format!("  {}  ", "a".repeat(REVIEW_TEXT_MAX));
        assert!(build_review_draft(3, &padded, "", "").is_ok());

        // App label limit is 128 code points.
        assert!(build_review_draft(1, "", "", &"x".repeat(APP_LABEL_MAX)).is_ok());
        assert_eq!(
            build_review_draft(1, "", "", &"x".repeat(APP_LABEL_MAX + 1)),
            Err("reviews_error_app_label_too_long")
        );
        for key in [
            "reviews_error_rating_required", "reviews_error_text_too_long", "reviews_error_app_label_too_long",
            "reviews_error_note_too_long",
        ] {
            assert!(crate::i18n::has_key(key));
        }
    }

    #[test]
    fn report_note_validation() {
        assert_eq!(validate_report_note("   "), Ok(None));
        assert_eq!(validate_report_note("  spam links "), Ok(Some("spam links".to_string())));
        assert!(validate_report_note(&"n".repeat(REPORT_NOTE_MAX)).is_ok());
        assert_eq!(validate_report_note(&"n".repeat(REPORT_NOTE_MAX + 1)), Err("reviews_error_note_too_long"));
    }

    #[test]
    fn vote_toggle_and_score_arithmetic() {
        // No previous vote → click up adds +1; clicking up again takes it back.
        assert_eq!(next_vote(0, 1), Some(1));
        assert_eq!(next_vote(1, 1), None);
        // Switching from up to down flips the vote.
        assert_eq!(next_vote(1, -1), Some(-1));
        assert_eq!(next_vote(-1, 1), Some(1));
        assert_eq!(next_vote(-1, -1), None);
        assert_eq!(next_vote(0, 0), None);
        assert_eq!(next_vote(0, 2), None);

        assert_eq!(score_after_vote(3, 0, Some(1)), 4);
        assert_eq!(score_after_vote(4, 1, None), 3);
        assert_eq!(score_after_vote(4, 1, Some(-1)), 2);
        assert_eq!(score_after_vote(-2, -1, Some(1)), 0);
        assert_eq!(score_after_vote(0, 0, None), 0);
    }

    #[test]
    fn merging_and_visibility_skip_own_review_and_duplicates() {
        let mut state = ReviewsState::default();
        state.items = vec![review("a", 5), review("b", 4)];
        merge_review_page(&mut state.items, vec![review("b", 4), review("c", 3), review("a", 5)], None);
        let ids: Vec<&str> = state.items.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);

        // With an own review pinned from /mine, the public copy is hidden.
        let mut mine = MyReviewState::default();
        mine.review = Some(review("own", 5));
        state.mine = MineLoad::Loaded(mine);
        state.items.push(review("own", 5));
        merge_review_page(&mut state.items, vec![review("d", 2), review("own", 5)], Some("own"));
        let visible: Vec<&str> = visible_reviews(&state).iter().map(|r| r.id.as_str()).collect();
        assert_eq!(visible, vec!["a", "b", "c", "d"]);
        assert_eq!(state.own_review().map(|r| r.id.as_str()), Some("own"));
    }

    #[test]
    fn composer_prefill_and_counter() {
        let mut existing = review("rv_1", 4);
        existing.text = Some("Nice".into());
        existing.version = Some("v2.0.0".into());
        existing.app_label = Some("Desktop".into());
        let c = ReviewComposer::from_existing(&existing, Some("v1.0.0"));
        assert!(c.editing);
        assert_eq!(c.rating, 4);
        assert_eq!(c.text, "Nice");
        assert_eq!(c.version, "v2.0.0");
        assert_eq!(c.app_label, "Desktop");
        assert_eq!(c.counter(), (4, 2000));

        let existing = review("rv_2", 9); // out-of-range rating is clamped defensively
        let c = ReviewComposer::from_existing(&existing, Some("v1.2.3"));
        assert_eq!(c.rating, 5);
        assert_eq!(c.version, "v1.2.3");
        assert!(c.text.is_empty());

        let c = ReviewComposer::new(3, Some("v1.0"));
        assert!(!c.editing);
        assert_eq!(c.rating, 3);
        assert_eq!(c.version, "v1.0");
        let c = ReviewComposer::new(9, None);
        assert_eq!(c.rating, 5);
        assert!(c.version.is_empty());
        assert_eq!(ReviewComposer::new(0, None).rating, 0);
    }

    #[test]
    fn labels_and_state_guards() {
        for sort in REVIEW_SORTS {
            assert!(crate::i18n::has_key(sort_label_key(sort)));
            assert_eq!(sort_label_key(sort), sort_label_key(sort));
        }
        assert_eq!(sort_label_key(ReviewSort::Top), "reviews_sort_top");
        assert_eq!(sort_label_key(ReviewSort::Lowest), "reviews_sort_lowest");
        for rating in 1..=5 {
            assert!(crate::i18n::has_key(rating_level_key(rating).unwrap()));
        }
        assert_eq!(rating_level_key(0), None);
        for reason in REPORT_REASONS {
            assert!(crate::i18n::has_key(report_reason_key(reason)));
        }
        assert_eq!(report_reason_key(ReportReason::OffTopic), "reviews_report_off_topic");
        assert_eq!(cannot_review_key("own_repo"), Some("reviews_cannot_own_repo"));
        assert_eq!(cannot_review_key("account_too_new"), Some("reviews_cannot_account_too_new"));
        assert_eq!(cannot_review_key("banned"), Some("reviews_cannot_banned"));
        assert_eq!(cannot_review_key("whatever"), None);

        // Auth gating helper.
        assert!(can_rate(true, false));
        assert!(!can_rate(true, true));
        assert!(!can_rate(false, false));

        // Reset keeps the sort but clears data and dialogs.
        let mut s = ReviewsState { sort: ReviewSort::Newest, page: 3, has_more: true, ..Default::default() };
        s.votes.insert("a".into(), 1);
        s.expanded.insert("a".into());
        s.reset_for_auth_change();
        assert_eq!(s.sort, ReviewSort::Newest);
        assert_eq!(s.page, 0);
        assert!(!s.has_more);
        assert!(s.votes.is_empty());
        assert!(s.expanded.is_empty());
        assert_eq!(s.loaded_with_token, None);

        // Vote lookup defaults to 0.
        assert_eq!(s.vote_of("missing"), 0);
        s.votes.insert("rv".into(), -1);
        assert_eq!(s.vote_of("rv"), -1);

        // Error guards.
        let auth = KormiError::Review(ReviewFailure::new(ReviewErrorKind::AuthInvalid));
        let required = KormiError::Review(ReviewFailure::new(ReviewErrorKind::AuthRequired));
        let unavailable = KormiError::Review(ReviewFailure::new(ReviewErrorKind::Unavailable));
        let banned = KormiError::Review(ReviewFailure::new(ReviewErrorKind::Banned));
        assert!(is_session_expiry(&auth));
        assert!(!is_session_expiry(&required));
        assert!(needs_sign_in(&auth) && needs_sign_in(&required) && !needs_sign_in(&banned));
        assert_eq!(page_error_key(&unavailable), None);
        assert_eq!(page_error_key(&banned), Some("reviews_cannot_banned"));

        let summary = RatingSummary { average: Some(4.26), count: 10, ..Default::default() };
        assert_eq!(average_text(&summary).as_deref(), Some("4.3"));
        let empty = RatingSummary { average: None, count: 0, ..Default::default() };
        assert_eq!(average_text(&empty), None);

        let target = review_target(&crate::nav::RepoKey::new("acme", "app", Some("codeberg.org".into())));
        assert_eq!(target.key(), "acme/app");
        assert_eq!(target.host.as_deref(), Some("codeberg.org"));
        assert_eq!(review_target(&crate::nav::RepoKey::new("acme", "app", None)).host, None);
        assert_eq!(review_target(&crate::nav::RepoKey::new("acme", "app", Some("github.com".into()))).host, None);
    }
}
