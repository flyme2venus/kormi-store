//! Repo pages (Issues & Pull requests): row model, per-screen state and pure helpers. Network
//! calls live in `app.rs`; rendering lives in `ui/issues.rs`.

use cpui::Color;
use kormi_core::{IssueLabel, IssueState, IssueSummary, KormiError, PullRequestSummary};

use crate::nav::{RepoKey, Screen};

/// Rows requested per GitHub page (mirrors core's per-page constant).
pub const REPO_PAGES_PER_PAGE: u32 = 30;
/// Pagination cap: at most 10 pages (300 rows) per list.
pub const REPO_PAGES_MAX_PAGES: u32 = 10;

/// Which repo page list a screen shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RepoPagesKind {
    Issues,
    Pulls,
}

impl RepoPagesKind {
    #[cfg(test)]
    pub const ALL: [RepoPagesKind; 2] = [RepoPagesKind::Issues, RepoPagesKind::Pulls];

    pub fn title_key(self) -> &'static str {
        match self {
            RepoPagesKind::Issues => "repo_pages_issues_title",
            RepoPagesKind::Pulls => "repo_pages_pulls_title",
        }
    }

    pub fn empty_key(self, filter: IssueState) -> &'static str {
        match (self, filter) {
            (RepoPagesKind::Issues, IssueState::Open) => "repo_pages_issues_empty_open",
            (RepoPagesKind::Issues, IssueState::Closed) => "repo_pages_issues_empty_closed",
            (RepoPagesKind::Pulls, IssueState::Open) => "repo_pages_pulls_empty_open",
            (RepoPagesKind::Pulls, IssueState::Closed) => "repo_pages_pulls_empty_closed",
        }
    }

    pub fn screen(self, repo: RepoKey) -> Screen {
        match self {
            RepoPagesKind::Issues => Screen::Issues(repo),
            RepoPagesKind::Pulls => Screen::Pulls(repo),
        }
    }

    pub fn from_screen(screen: &Screen) -> Option<(Self, RepoKey)> {
        match screen {
            Screen::Issues(key) => Some((RepoPagesKind::Issues, key.clone())),
            Screen::Pulls(key) => Some((RepoPagesKind::Pulls, key.clone())),
            _ => None,
        }
    }
}

/// One issue or pull request row, unified for rendering and merging.
#[derive(Clone, Debug)]
pub enum RepoRow {
    Issue(IssueSummary),
    Pull(PullRequestSummary),
}

impl RepoRow {
    pub fn number(&self) -> u32 {
        match self {
            RepoRow::Issue(i) => i.number,
            RepoRow::Pull(p) => p.number,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            RepoRow::Issue(i) => &i.title,
            RepoRow::Pull(p) => &p.title,
        }
    }

    pub fn author_login(&self) -> &str {
        match self {
            RepoRow::Issue(i) => &i.user_login,
            RepoRow::Pull(p) => &p.user_login,
        }
    }

    pub fn avatar_url(&self) -> Option<&str> {
        match self {
            RepoRow::Issue(i) => i.user_avatar_url.as_deref(),
            RepoRow::Pull(p) => p.user_avatar_url.as_deref(),
        }
        .filter(|u| !u.trim().is_empty())
    }

    pub fn created_at(&self) -> &str {
        match self {
            RepoRow::Issue(i) => &i.created_at,
            RepoRow::Pull(p) => &p.created_at,
        }
    }

    pub fn comments(&self) -> u32 {
        match self {
            RepoRow::Issue(i) => i.comments,
            RepoRow::Pull(p) => p.comments,
        }
    }

    pub fn labels(&self) -> &[IssueLabel] {
        match self {
            RepoRow::Issue(i) => &i.labels,
            RepoRow::Pull(p) => &p.labels,
        }
    }

    pub fn html_url(&self) -> &str {
        match self {
            RepoRow::Issue(i) => &i.html_url,
            RepoRow::Pull(p) => &p.html_url,
        }
    }

    pub fn is_draft(&self) -> bool {
        match self {
            RepoRow::Issue(_) => false,
            RepoRow::Pull(p) => p.is_draft,
        }
    }

    pub fn is_merged(&self) -> bool {
        match self {
            RepoRow::Issue(_) => false,
            RepoRow::Pull(p) => p.is_merged(),
        }
    }

    /// Closed (or merged) as opposed to open / draft-open.
    pub fn is_closed(&self) -> bool {
        match self {
            RepoRow::Issue(i) => i.is_closed(),
            RepoRow::Pull(p) => p.is_merged() || p.state.eq_ignore_ascii_case("closed"),
        }
    }
}

pub fn rows_from_issues(issues: Vec<IssueSummary>) -> Vec<RepoRow> {
    issues
        .into_iter()
        .filter(|issue| !issue.is_pull_request)
        .map(RepoRow::Issue)
        .collect()
}

pub fn rows_from_pulls(pulls: Vec<PullRequestSummary>) -> Vec<RepoRow> {
    pulls.into_iter().map(RepoRow::Pull).collect()
}

/// Parses a GitHub label colour (`d73a4a`, `#d73a4a`, `#fff`) into an opaque RGB colour; invalid
/// values return `None` (the caller falls back to a neutral dot).
pub fn parse_label_color(raw: &str) -> Option<Color> {
    let hex = raw.trim().trim_start_matches('#');
    let full = if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        hex.to_string()
    } else if hex.len() == 3 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(6);
        for ch in hex.chars() {
            out.push(ch);
            out.push(ch);
        }
        out
    } else {
        return None;
    };
    u32::from_str_radix(&full, 16).ok().map(Color::hex)
}

/// Label text colour that stays readable on a coloured chip: dark ink on light labels, white on
/// dark ones (perceived luminance; colour components are 0..1).
pub fn label_text_color(bg: Color, light: Color, dark: Color) -> Color {
    let lum = 0.299 * bg.r + 0.587 * bg.g + 0.114 * bg.b;
    if lum > 0.6 { dark } else { light }
}

/// Appends `incoming` rows to `existing`, skipping duplicate numbers.
pub fn merge_rows(existing: &mut Vec<RepoRow>, incoming: Vec<RepoRow>) {
    for row in incoming {
        if !existing.iter().any(|r| r.number() == row.number()) {
            existing.push(row);
        }
    }
}

/// Web URL of a repository's issue / pull request list on GitHub (fallback link).
pub fn pages_web_url(owner: &str, name: &str, kind: RepoPagesKind) -> String {
    match kind {
        RepoPagesKind::Issues => format!("https://github.com/{owner}/{name}/issues"),
        RepoPagesKind::Pulls => format!("https://github.com/{owner}/{name}/pulls"),
    }
}

/// i18n key of a state filter option.
pub fn filter_label_key(state: IssueState) -> &'static str {
    match state {
        IssueState::Open => "repo_pages_issues_filter_open",
        IssueState::Closed => "repo_pages_issues_filter_closed",
    }
}

/// State of one Issues or Pulls screen (each kind keeps its own instance so navigating between
/// them, or back to an already loaded repo, preserves filter/scroll/rows).
#[derive(Clone, Debug)]
pub struct RepoPagesState {
    pub kind: RepoPagesKind,
    pub repo: Option<RepoKey>,
    pub filter: IssueState,
    pub rows: Vec<RepoRow>,
    pub page: u32,
    pub has_more: bool,
    pub loading: bool,
    pub loading_more: bool,
    pub error: Option<KormiError>,
    pub req: u64,
    pub more_req: u64,
    pub loaded_once: bool,
    pub scroll: f32,
    pub scroll_restore: bool,
}

impl RepoPagesState {
    pub fn new(kind: RepoPagesKind) -> Self {
        RepoPagesState {
            kind,
            repo: None,
            filter: IssueState::Open,
            rows: Vec::new(),
            page: 0,
            has_more: false,
            loading: false,
            loading_more: false,
            error: None,
            req: 0,
            more_req: 0,
            loaded_once: false,
            scroll: 0.0,
            scroll_restore: false,
        }
    }

    /// Drops everything that belonged to the previous repository/filter.
    pub fn reset_list(&mut self) {
        self.rows.clear();
        self.page = 0;
        self.has_more = false;
        self.loading = false;
        self.loading_more = false;
        self.error = None;
        self.more_req = 0;
        self.req = 0;
        self.loaded_once = false;
    }

    /// Resets for a different repository (also resets filter + scroll).
    pub fn reset_for(&mut self, repo: &RepoKey) {
        self.repo = Some(repo.clone());
        self.filter = IssueState::Open;
        self.reset_list();
        self.scroll = 0.0;
        self.scroll_restore = true;
    }

    pub fn is_busy(&self) -> bool {
        self.loading || self.loading_more
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::has_key;

    fn issue(number: u32, state: &str, is_pr: bool) -> IssueSummary {
        IssueSummary {
            number,
            title: format!("Issue {number}"),
            state: state.into(),
            user_login: "alice".into(),
            user_avatar_url: Some("https://example.test/a.png".into()),
            comments: 2,
            created_at: "2026-12-10T08:00:00Z".into(),
            updated_at: None,
            html_url: format!("https://github.com/acme/app/issues/{number}"),
            is_pull_request: is_pr,
            labels: vec![IssueLabel { name: "bug".into(), color: "d73a4a".into() }],
        }
    }

    fn pull(number: u32, state: &str, draft: bool, merged_at: Option<&str>) -> PullRequestSummary {
        PullRequestSummary {
            number,
            title: format!("PR {number}"),
            state: state.into(),
            user_login: "bob".into(),
            user_avatar_url: None,
            comments: 3,
            is_draft: draft,
            merged_at: merged_at.map(str::to_string),
            created_at: "2026-12-11T08:00:00Z".into(),
            updated_at: None,
            html_url: format!("https://github.com/acme/app/pull/{number}"),
            labels: Vec::new(),
        }
    }

    #[test]
    fn kinds_map_to_screens_titles_and_empty_keys() {
        let key = RepoKey::new("acme", "app", None);
        for kind in RepoPagesKind::ALL {
            assert!(has_key(kind.title_key()));
            assert_eq!(kind.screen(key.clone()), match kind {
                RepoPagesKind::Issues => Screen::Issues(key.clone()),
                RepoPagesKind::Pulls => Screen::Pulls(key.clone()),
            });
            assert_eq!(RepoPagesKind::from_screen(&kind.screen(key.clone())), Some((kind, key.clone())));
            for filter in [IssueState::Open, IssueState::Closed] {
                assert!(has_key(kind.empty_key(filter)));
                assert!(has_key(filter_label_key(filter)));
            }
        }
        assert_eq!(RepoPagesKind::from_screen(&Screen::Explore), None);
        assert_eq!(RepoPagesKind::from_screen(&Screen::DeveloperProfile { username: "x".into() }), None);
        let _ = (IssueState::Open.as_api_value(), IssueState::Closed.as_api_value());
        for key in [
            "repo_pages_unavailable_title",
            "repo_pages_unavailable_body",
            "repo_pages_opened_ago",
            "repo_pages_pr_state_merged",
            "repo_pages_pr_draft",
        ] {
            assert!(has_key(key), "missing {key}");
        }
        assert!(pages_web_url("acme", "app", RepoPagesKind::Issues).ends_with("/acme/app/issues"));
        assert!(pages_web_url("acme", "app", RepoPagesKind::Pulls).ends_with("/acme/app/pulls"));
    }

    #[test]
    fn rows_unify_issue_and_pull_fields() {
        // PR entries coming from the issues endpoint are dropped.
        let rows = rows_from_issues(vec![issue(1, "open", false), issue(2, "closed", true), issue(3, "closed", false)]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].number(), 1);
        assert_eq!(rows[1].number(), 3);
        assert!(!rows[0].is_closed() && rows[1].is_closed());
        assert!(!rows[0].is_merged() && !rows[0].is_draft());
        assert_eq!(rows[0].author_login(), "alice");
        assert_eq!(rows[0].avatar_url(), Some("https://example.test/a.png"));
        assert_eq!(rows[0].comments(), 2);
        assert_eq!(rows[0].labels().len(), 1);
        assert_eq!(rows[0].html_url(), "https://github.com/acme/app/issues/1");
        assert_eq!(rows[0].created_at(), "2026-12-10T08:00:00Z");

        let pulls = rows_from_pulls(vec![
            pull(10, "open", true, None),
            pull(11, "open", false, None),
            pull(12, "closed", false, Some("2026-12-12T00:00:00Z")),
            pull(13, "merged", false, None),
            pull(14, "closed", false, None),
        ]);
        assert!(pulls[0].is_draft() && !pulls[0].is_closed());
        assert!(!pulls[1].is_draft() && !pulls[1].is_closed());
        assert!(pulls[2].is_closed() && pulls[2].is_merged());
        assert!(pulls[3].is_merged() && pulls[3].is_closed(), "state 'merged' counts as merged even without merged_at");
        assert!(pulls[4].is_closed() && !pulls[4].is_merged());
        assert_eq!(pulls[0].avatar_url(), None, "empty/None avatar is filtered");
        assert_eq!(pulls[0].author_login(), "bob");
        assert_eq!(pulls[0].comments(), 3);
        assert!(pulls[0].labels().is_empty());
        assert_eq!(pulls[2].html_url(), "https://github.com/acme/app/pull/12");
    }

    #[test]
    fn label_colors_and_text_contrast() {
        let red = parse_label_color("d73a4a").expect("hex without #");
        assert_eq!(red, Color::hex(0xD73A4A));
        let same = parse_label_color("  #D73A4A ").unwrap();
        assert_eq!(red, same);
        let short = parse_label_color("#fff").unwrap();
        assert_eq!(short, Color::hex(0xFFFFFF));
        for bad in ["", "12345", "1234567", "gggggg", "#12", "red"] {
            assert_eq!(parse_label_color(bad), None, "bad colour {bad:?}");
        }
        let light = Color::hex(0xFFFFFF);
        let dark = Color::hex(0x000000);
        assert_eq!(label_text_color(dark, light, dark), light, "white text on a dark label");
        assert_eq!(label_text_color(light, light, dark), dark, "dark text on a light label");
    }

    #[test]
    fn merge_skips_duplicate_numbers_and_state_resets() {
        let mut rows = rows_from_issues(vec![issue(1, "open", false), issue(2, "open", false)]);
        merge_rows(&mut rows, rows_from_issues(vec![issue(2, "open", false), issue(3, "open", false)]));
        let numbers: Vec<u32> = rows.iter().map(|r| r.number()).collect();
        assert_eq!(numbers, vec![1, 2, 3]);
        // Same number from a different kind would still be treated as duplicate (one kind per state).

        let key = RepoKey::new("acme", "app", None);
        let mut state = RepoPagesState::new(RepoPagesKind::Pulls);
        state.repo = Some(key.clone());
        state.filter = IssueState::Closed;
        state.rows = rows;
        state.page = 3;
        state.has_more = true;
        state.loading = true;
        state.error = Some(KormiError::Network("x".into()));
        state.loaded_once = true;
        state.scroll = 400.0;
        state.reset_for(&RepoKey::new("other", "repo", None));
        assert_eq!(state.repo.as_ref().map(|k| k.slug()).as_deref(), Some("other/repo"));
        assert_eq!(state.filter, IssueState::Open);
        assert!(state.rows.is_empty() && !state.has_more && !state.loading && !state.loaded_once);
        assert_eq!(state.page, 0);
        assert!(state.error.is_none());
        assert_eq!(state.scroll, 0.0);
        assert!(state.scroll_restore);
        assert!(!state.is_busy());
        state.loading = true;
        assert!(state.is_busy());
        assert_eq!(REPO_PAGES_PER_PAGE, 30);
        assert_eq!(REPO_PAGES_MAX_PAGES, 10);
    }
}
