//! Developer profile: screen state, bounded cache, username normalization and repo merging
//! helpers. Network calls live in `app.rs`; rendering lives in `ui/profile.rs`.

use std::collections::VecDeque;

use kormi_core::{KormiError, RepoSummary, UserProfile};

/// Repositories requested per profile page.
pub const PROFILE_REPOS_PER_PAGE: u32 = 30;
/// Pagination cap for the profile repositories grid.
pub const PROFILE_REPOS_MAX_PAGES: u32 = 10;
/// Entries kept in the in-memory profile cache.
pub const PROFILE_CACHE_CAP: usize = 8;
/// Cached profiles/repos are reused for this long before refetching.
pub const PROFILE_CACHE_TTL_MS: i64 = 10 * 60 * 1000;

/// Normalizes a GitHub username (`@name`, surrounding spaces) and rejects values that cannot be
/// a login (empty, > 39 chars, invalid characters, leading/trailing/double hyphens).
pub fn normalize_username(raw: &str) -> Option<String> {
    let s = raw.trim().trim_start_matches('@').trim();
    if s.is_empty() || s.len() > 39 {
        return None;
    }
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    if s.starts_with('-') || s.ends_with('-') || s.contains("--") {
        return None;
    }
    Some(s.to_string())
}

/// Canonical lowercase cache key for a username.
pub fn cache_key(username: &str) -> String {
    username.trim().trim_start_matches('@').to_ascii_lowercase()
}

/// Web URL of a GitHub user profile.
pub fn profile_web_url(username: &str) -> String {
    format!("https://github.com/{}", username.trim().trim_start_matches('@'))
}

/// Turns a profile blog value (`example.com`, `https://example.com/blog`) into an http(s) URL, or
/// `None` when it doesn't look like a web address.
pub fn normalize_blog_url(raw: &str) -> Option<String> {
    let text = raw.trim();
    if text.is_empty() || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        let rest = lower.split_once("://").map(|(_, r)| r).unwrap_or("");
        return if rest.trim_matches('/').is_empty() { None } else { Some(text.to_string()) };
    }
    if text.contains('.') && !text.contains("://") {
        Some(format!("https://{text}"))
    } else {
        None
    }
}

/// Merges a new page of repositories into `existing` (deduplicated by repo id, falling back to
/// owner/name) and returns how many rows were added.
pub fn merge_profile_repos(existing: &mut Vec<RepoSummary>, incoming: Vec<RepoSummary>) -> usize {
    let mut added = 0;
    for repo in incoming {
        let dup = existing.iter().any(|r| {
            (r.id != 0 && r.id == repo.id)
                || (r.owner.login.eq_ignore_ascii_case(&repo.owner.login)
                    && r.name.eq_ignore_ascii_case(&repo.name)
                    && r.source_host.as_deref().map(str::to_ascii_lowercase)
                        == repo.source_host.as_deref().map(str::to_ascii_lowercase))
        });
        if !dup {
            existing.push(repo);
            added += 1;
        }
    }
    added
}

/// State of the single Developer Profile screen. Reopening the same user keeps its scroll and
/// loaded pages; opening another user resets everything.
#[derive(Clone, Debug, Default)]
pub struct DeveloperProfileState {
    /// Normalized username being shown (as requested).
    pub username: String,
    /// Login reported by the loaded profile (canonical case).
    pub login: Option<String>,
    pub profile: Option<UserProfile>,
    pub loading: bool,
    pub error: Option<KormiError>,
    pub req: u64,
    pub repos: Vec<RepoSummary>,
    pub repos_page: u32,
    pub repos_has_more: bool,
    pub repos_loading: bool,
    pub repos_error: Option<KormiError>,
    pub repos_req: u64,
    pub scroll: f32,
    pub scroll_restore: bool,
}

impl DeveloperProfileState {
    pub fn reset_for(&mut self, username: &str) {
        let had_user = !self.username.is_empty();
        let same_user = had_user && cache_key(&self.username) == cache_key(username);
        *self = DeveloperProfileState {
            username: username.to_string(),
            scroll_restore: had_user && !same_user,
            ..Default::default()
        };
    }

    /// Login used for follow-up repo requests and labels.
    pub fn display_login(&self) -> &str {
        self.login
            .as_deref()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or(&self.username)
    }

    pub fn is_busy(&self) -> bool {
        self.loading || self.repos_loading
    }

    /// Shows a cached profile + first repos page without a fetch.
    pub fn apply_cached(&mut self, username: &str, cached: &CachedProfile) {
        let same_user = cache_key(&self.username) == cache_key(username);
        self.username = username.to_string();
        self.login = Some(cached.profile.login.clone()).filter(|l| !l.trim().is_empty());
        self.profile = Some(cached.profile.clone());
        self.loading = false;
        self.error = None;
        self.repos = cached.repos.clone();
        self.repos_page = cached.repos_page;
        self.repos_has_more = cached.repos_has_more;
        self.repos_loading = false;
        self.repos_error = None;
        if !same_user {
            self.scroll = 0.0;
            self.scroll_restore = true;
        }
    }
}

/// Cached profile + first page of repositories.
#[derive(Clone, Debug)]
pub struct CachedProfile {
    pub profile: UserProfile,
    pub repos: Vec<RepoSummary>,
    pub repos_page: u32,
    pub repos_has_more: bool,
    pub fetched_at_ms: i64,
}

/// Small bounded LRU-ish cache of developer profiles (keyed by lowercase username).
#[derive(Debug)]
pub struct ProfileCache {
    capacity: usize,
    entries: VecDeque<(String, CachedProfile)>,
}

impl ProfileCache {
    pub fn new(capacity: usize) -> Self {
        ProfileCache {
            capacity,
            entries: VecDeque::new(),
        }
    }

    /// Returns a fresh cached entry (moving it to the front); expired entries are dropped.
    pub fn get(&mut self, username: &str, now_ms: i64, ttl_ms: i64) -> Option<CachedProfile> {
        let key = cache_key(username);
        let index = self.entries.iter().position(|(k, _)| *k == key)?;
        let entry = self.entries.remove(index)?;
        if now_ms.saturating_sub(entry.1.fetched_at_ms) > ttl_ms {
            return None;
        }
        let out = entry.1.clone();
        self.entries.push_front(entry);
        Some(out)
    }

    /// Stores (or replaces) a cache entry, newest first, evicting past `capacity`.
    pub fn insert(&mut self, username: &str, entry: CachedProfile) {
        if self.capacity == 0 {
            return;
        }
        let key = cache_key(username);
        self.entries.retain(|(k, _)| *k != key);
        self.entries.push_front((key, entry));
        while self.entries.len() > self.capacity {
            self.entries.pop_back();
        }
    }

    #[cfg(test)]
    pub fn peek(&self, username: &str) -> Option<&CachedProfile> {
        let key = cache_key(username);
        self.entries.iter().find(|(k, _)| *k == key).map(|(_, c)| c)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kormi_core::{RepoOwner, UserProfile};

    fn user(login: &str) -> UserProfile {
        UserProfile {
            id: 7,
            login: login.to_string(),
            name: Some("Ada Lovelace".into()),
            bio: Some("Analytical engines".into()),
            avatar_url: "https://example.test/ada.png".into(),
            html_url: format!("https://github.com/{login}"),
            followers: 10,
            following: 2,
            public_repos: 5,
            ..Default::default()
        }
    }

    fn repo(id: i64, owner: &str, name: &str) -> RepoSummary {
        RepoSummary {
            id,
            name: name.to_string(),
            full_name: format!("{owner}/{name}"),
            owner: RepoOwner { id, login: owner.to_string(), ..Default::default() },
            html_url: format!("https://github.com/{owner}/{name}"),
            ..Default::default()
        }
    }

    fn cached(login: &str, fetched_at_ms: i64) -> CachedProfile {
        CachedProfile {
            profile: user(login),
            repos: vec![repo(1, login, "one")],
            repos_page: 1,
            repos_has_more: true,
            fetched_at_ms,
        }
    }

    #[test]
    fn username_normalization_and_urls() {
        assert_eq!(normalize_username("  @Octocat "), Some("Octocat".into()));
        assert_eq!(normalize_username("a"), Some("a".into()));
        assert_eq!(normalize_username("my-org-1"), Some("my-org-1".into()));
        assert_eq!(normalize_username(&"a".repeat(39)), Some("a".repeat(39)));
        for bad in ["", "   ", "@", &"a".repeat(40), "-lead", "trail-", "double--dash", "has space", "a/b", "a.b", "a_b"] {
            assert_eq!(normalize_username(bad), None, "bad username {bad:?}");
        }
        assert_eq!(cache_key(" @OctoCat "), "octocat");
        assert_eq!(profile_web_url("@OctoCat"), "https://github.com/OctoCat");
        assert_eq!(normalize_blog_url("  example.com/blog "), Some("https://example.com/blog".into()));
        assert_eq!(normalize_blog_url("https://example.com"), Some("https://example.com".into()));
        assert_eq!(normalize_blog_url("http://example.com/x"), Some("http://example.com/x".into()));
        for bad in ["", "   ", "not a url", "localhost", "https://", "ftp://example.com", "a b.com"] {
            assert_eq!(normalize_blog_url(bad), None, "bad blog {bad:?}");
        }
        for key in ["dev_profile_joined", "dev_profile_no_repos", "dev_profile_repos_load_failed"] {
            assert!(crate::i18n::has_key(key));
        }
    }

    #[test]
    fn merge_profile_repos_dedupes_by_id_and_name() {
        let mut items = vec![repo(1, "ada", "one"), repo(2, "ada", "two")];
        let added = merge_profile_repos(
            &mut items,
            vec![repo(1, "ada", "renamed-by-id"), repo(0, "ADA", "TWO"), repo(3, "ada", "three")],
        );
        assert_eq!(added, 1);
        let names: Vec<&str> = items.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["one", "two", "three"]);
        // A zero-id repo with the same owner/name as an existing zero-id repo is skipped too.
        let mut zero = vec![repo(0, "ada", "same")];
        assert_eq!(merge_profile_repos(&mut zero, vec![repo(0, "Ada", "Same")]), 0);
        assert_eq!(zero.len(), 1);
    }

    #[test]
    fn cache_is_bounded_expires_and_moves_hits_to_front() {
        let mut cache = ProfileCache::new(3);
        for name in ["a", "b", "c"] {
            cache.insert(name, cached(name, 1_000));
        }
        assert_eq!(cache.len(), 3);
        // Touch "a" so "b" becomes the oldest.
        assert!(cache.get("A", 2_000, 10_000).is_some());
        cache.insert("d", cached("d", 2_000));
        assert_eq!(cache.len(), 3);
        assert!(cache.peek("a").is_some());
        assert!(cache.peek("b").is_none(), "oldest entry evicted");
        assert!(cache.peek("c").is_some() && cache.peek("d").is_some());
        // Replacing an existing key keeps one entry with the new data.
        cache.insert("a", cached("a", 5_000));
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.peek("a").unwrap().fetched_at_ms, 5_000);
        // TTL: exactly at the boundary is still fresh, one ms over expires and drops the entry.
        assert!(cache.get("a", 5_000 + 10_000, 10_000).is_some());
        assert!(cache.get("a", 5_000 + 10_001, 10_000).is_none());
        assert!(cache.peek("a").is_none());
        // Unknown users and zero capacity.
        assert!(cache.get("nobody", 1, 10_000).is_none());
        let mut zero = ProfileCache::new(0);
        zero.insert("x", cached("x", 1));
        assert_eq!(zero.len(), 0);
        assert!(zero.get("x", 1, 10_000).is_none());
    }

    #[test]
    fn state_resets_apply_cached_and_display_login() {
        let mut state = DeveloperProfileState::default();
        state.reset_for("octocat");
        assert_eq!(state.username, "octocat");
        assert_eq!(state.display_login(), "octocat");
        assert!(!state.is_busy() && !state.scroll_restore);
        state.scroll = 320.0;
        state.loading = true;
        state.apply_cached("octocat", &cached("OctoCat", 1_000));
        assert_eq!(state.display_login(), "OctoCat");
        assert_eq!(state.profile.as_ref().map(|p| p.login.as_str()), Some("OctoCat"));
        assert_eq!(state.repos.len(), 1);
        assert_eq!(state.repos_page, 1);
        assert!(state.repos_has_more);
        assert!(!state.loading && !state.is_busy());
        assert_eq!(state.scroll, 320.0, "same user keeps scroll offset");
        // A different user resets via reset_for and scroll_restore is set when cached data applies.
        state.reset_for("hubber");
        assert_eq!(state.username, "hubber");
        assert!(state.profile.is_none() && state.repos.is_empty() && state.scroll_restore);
        state.apply_cached("hubber", &cached("hubber", 2_000));
        assert!(state.scroll_restore);
        assert_eq!(state.display_login(), "hubber");
        assert_eq!(PROFILE_REPOS_PER_PAGE, 30);
        assert_eq!(PROFILE_REPOS_MAX_PAGES, 10);
        assert_eq!(PROFILE_CACHE_CAP, 8);
    }
}
