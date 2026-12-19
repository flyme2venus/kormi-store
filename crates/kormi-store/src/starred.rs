//! Starred repositories: pure helpers shared by state, UI and the app (host detection, identity
//! matching, sorting/filtering, GitHub import merge). Persistence and network live in `app.rs`.

use kormi_core::{StarredRepo, StarredRepository};

use crate::nav::RepoKey;
use crate::state::StarredSort;

/// Extracts the forge host from a repository URL (`None` for GitHub and `www.github.com`).
pub fn host_from_url(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
    if host.is_empty() || host == "github.com" || host == "www.github.com" {
        None
    } else {
        Some(host)
    }
}

/// Normalized host (lowercase, `github.com` → `None`).
fn normalized_host(host: Option<&str>) -> Option<String> {
    match host.map(str::trim).filter(|h| !h.is_empty()) {
        None => None,
        Some(h) if h.eq_ignore_ascii_case("github.com") || h.eq_ignore_ascii_case("www.github.com") => None,
        Some(h) => Some(h.to_ascii_lowercase()),
    }
}

/// True when the repository lives on github.com (no foreign forge host).
pub fn is_github_key(key: &RepoKey) -> bool {
    normalized_host(key.source_host.as_deref()).is_none()
}

/// Whether a star toggle for `key` should also be sent to GitHub (signed in + GitHub repo).
pub fn can_sync_remote(signed_in: bool, key: &RepoKey) -> bool {
    signed_in && is_github_key(key)
}

/// Repository key of a locally stored starred entry.
pub fn key_for_starred(item: &StarredRepository) -> RepoKey {
    RepoKey::new(item.repo_owner.clone(), item.repo_name.clone(), host_from_url(&item.repo_url))
}

/// Whether `item` is the repository identified by `key`.
pub fn matches_key(item: &StarredRepository, key: &RepoKey) -> bool {
    item.repo_owner.eq_ignore_ascii_case(&key.owner)
        && item.repo_name.eq_ignore_ascii_case(&key.name)
        && normalized_host(host_from_url(&item.repo_url).as_deref()) == normalized_host(key.source_host.as_deref())
}

/// Whether two stored entries refer to the same repository (repo id when both are known, else
/// owner/name/host).
pub fn same_repo(a: &StarredRepository, b: &StarredRepository) -> bool {
    if a.repo_id != 0 && b.repo_id != 0 {
        return a.repo_id == b.repo_id;
    }
    matches_key(a, &key_for_starred(b))
}

/// Finds the stored entry for `key`.
pub fn find_starred<'a>(items: &'a [StarredRepository], key: &RepoKey) -> Option<&'a StarredRepository> {
    items.iter().find(|item| matches_key(item, key))
}

/// Whether `item` matches a search query across name, owner, description and language.
pub fn matches_query(item: &StarredRepository, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let parts = [
        item.repo_name.as_str(),
        item.repo_owner.as_str(),
        item.repo_description.as_deref().unwrap_or(""),
        item.primary_language.as_deref().unwrap_or(""),
    ];
    q.split_whitespace().all(|word| parts.iter().any(|p| p.to_lowercase().contains(word)))
}

/// Timestamp used for the "recently starred" ordering.
pub fn starred_time(item: &StarredRepository) -> i64 {
    item.starred_at.unwrap_or(item.added_at)
}

/// Filters by `query` and sorts by `sort`.
pub fn visible_starred<'a>(items: &'a [StarredRepository], sort: StarredSort, query: &str) -> Vec<&'a StarredRepository> {
    let mut shown: Vec<&StarredRepository> = items.iter().filter(|item| matches_query(item, query)).collect();
    match sort {
        StarredSort::RecentlyAdded => shown.sort_by(|a, b| starred_time(b).cmp(&starred_time(a))),
        StarredSort::Name => shown.sort_by(|a, b| {
            a.repo_name
                .to_lowercase()
                .cmp(&b.repo_name.to_lowercase())
                .then_with(|| a.repo_owner.to_lowercase().cmp(&b.repo_owner.to_lowercase()))
        }),
        StarredSort::MostStars => shown.sort_by(|a, b| {
            b.stargazers_count
                .cmp(&a.stargazers_count)
                .then_with(|| a.repo_name.to_lowercase().cmp(&b.repo_name.to_lowercase()))
        }),
    }
    shown
}

/// Merges a GitHub starred listing into the local list. Imported entries come first (in the
/// order GitHub returned them, most recently starred first), followed by local entries that are
/// not part of the import (local stars on other hosts or starred while signed out). Returns the
/// merged list and how many GitHub entries were converted.
pub fn merge_imported(
    existing: &[StarredRepository],
    entries: &[StarredRepo],
    now_ms: i64,
) -> (Vec<StarredRepository>, usize) {
    let mut merged: Vec<StarredRepository> = Vec::new();
    let mut imported = 0usize;
    for entry in entries {
        let starred_at = entry.starred_at.as_deref().and_then(crate::util::parse_iso_ms);
        let item = StarredRepository::from_summary(&entry.repo, starred_at, now_ms);
        if merged.iter().any(|s| same_repo(s, &item)) {
            continue;
        }
        merged.push(item);
        imported += 1;
    }
    for local in existing {
        if !merged.iter().any(|s| same_repo(s, local)) {
            merged.push(local.clone());
        }
    }
    (merged, imported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::StarredSort;
    use kormi_core::{RepoOwner, RepoSummary};

    fn starred(id: i64, owner: &str, name: &str, stars: u32, starred_at: Option<i64>, url: &str) -> StarredRepository {
        StarredRepository {
            repo_id: id,
            repo_name: name.to_string(),
            repo_owner: owner.to_string(),
            repo_url: url.to_string(),
            stargazers_count: stars,
            starred_at,
            added_at: starred_at.unwrap_or(1_000),
            last_synced_at: 0,
            ..Default::default()
        }
    }

    fn summary(id: i64, owner: &str, name: &str, stars: u32) -> RepoSummary {
        RepoSummary {
            id,
            name: name.to_string(),
            full_name: format!("{owner}/{name}"),
            owner: RepoOwner { id, login: owner.to_string(), ..Default::default() },
            html_url: format!("https://github.com/{owner}/{name}"),
            stargazers_count: stars,
            ..Default::default()
        }
    }

    #[test]
    fn hosts_and_github_detection() {
        assert_eq!(host_from_url("https://github.com/a/b"), None);
        assert_eq!(host_from_url("https://www.github.com/a/b"), None);
        assert_eq!(host_from_url("https://codeberg.org/a/b"), Some("codeberg.org".into()));
        assert_eq!(host_from_url("https://user@git.example:8443/a/b"), Some("git.example".into()));
        assert_eq!(host_from_url("not a url"), None);
        assert_eq!(host_from_url(""), None);

        let github = RepoKey::new("acme", "app", None);
        let www = RepoKey::new("acme", "app", Some("www.github.com".into()));
        let forge = RepoKey::new("acme", "app", Some("codeberg.org".into()));
        assert!(is_github_key(&github) && is_github_key(&www) && !is_github_key(&forge));
        // Only signed-in GitHub repos sync remotely.
        assert!(can_sync_remote(true, &github));
        assert!(!can_sync_remote(false, &github));
        assert!(!can_sync_remote(true, &forge));
        // A GitHub-ish key equals the canonical GitHub key.
        assert!(matches_key(&starred(1, "Acme", "App", 0, None, "https://github.com/acme/app"), &www));
        assert!(!matches_key(&starred(1, "acme", "app", 0, None, "https://codeberg.org/acme/app"), &github));
        assert!(matches_key(&starred(1, "acme", "app", 0, None, "https://codeberg.org/acme/app"), &forge));
    }

    #[test]
    fn identity_matching_and_lookup() {
        let a = starred(10, "zen", "focus-clock", 5, Some(100), "https://github.com/zen/focus-clock");
        let b = starred(11, "zen", "other", 5, None, "https://github.com/zen/other");
        // Same id wins even if the names differ (renamed repository).
        let renamed = starred(10, "zen", "focus-clock-2", 5, None, "https://github.com/zen/focus-clock-2");
        assert!(same_repo(&a, &renamed));
        assert!(!same_repo(&a, &b));
        // With unknown ids, owner/name/host decide.
        let x = starred(0, "zen", "focus-clock", 0, None, "https://github.com/zen/focus-clock");
        let y = starred(0, "ZEN", "Focus-Clock", 0, None, "https://www.github.com/zen/focus-clock");
        let z = starred(0, "zen", "focus-clock", 0, None, "https://codeberg.org/zen/focus-clock");
        assert!(same_repo(&x, &y) && !same_repo(&x, &z));
        assert_eq!(key_for_starred(&z).source_host.as_deref(), Some("codeberg.org"));
        assert_eq!(key_for_starred(&a).source_host, None);

        let items = vec![a.clone(), b.clone(), z.clone()];
        assert_eq!(find_starred(&items, &RepoKey::new("ZEN", "focus-clock", None)).map(|s| s.repo_id), Some(10));
        assert_eq!(
            find_starred(&items, &RepoKey::new("zen", "focus-clock", Some("codeberg.org".into()))).map(|s| s.repo_id),
            Some(0)
        );
        assert!(find_starred(&items, &RepoKey::new("zen", "missing", None)).is_none());
    }

    #[test]
    fn filtering_and_sorting() {
        let mut one = starred(1, "zen", "focus-clock", 120, Some(500), "https://github.com/zen/focus-clock");
        one.repo_description = Some("A pomodoro timer with Manga panels".into());
        one.primary_language = Some("Rust".into());
        let mut two = starred(2, "inkwell", "note-forge", 900, Some(900), "https://github.com/inkwell/note-forge");
        two.repo_description = Some("Local-first Markdown notes".into());
        two.primary_language = Some("TypeScript".into());
        let mut three = starred(3, "acme", "packet-peek", 120, None, "https://github.com/acme/packet-peek");
        three.added_at = 300;
        let items = vec![one, two, three];

        let recent: Vec<i64> = visible_starred(&items, StarredSort::RecentlyAdded, "").iter().map(|s| s.repo_id).collect();
        assert_eq!(recent, vec![2, 1, 3], "newest starred_at/added_at first; ties stable");

        let by_name: Vec<i64> = visible_starred(&items, StarredSort::Name, "").iter().map(|s| s.repo_id).collect();
        assert_eq!(by_name, vec![1, 2, 3]);

        let by_stars: Vec<i64> = visible_starred(&items, StarredSort::MostStars, "").iter().map(|s| s.repo_id).collect();
        assert_eq!(by_stars, vec![2, 1, 3], "most stars first, ties by name");

        // Query matches name/owner/description/language, all words must match.
        let found: Vec<i64> = visible_starred(&items, StarredSort::RecentlyAdded, "  rust timer ").iter().map(|s| s.repo_id).collect();
        assert_eq!(found, vec![1]);
        let found: Vec<i64> = visible_starred(&items, StarredSort::Name, "inkwell notes").iter().map(|s| s.repo_id).collect();
        assert_eq!(found, vec![2]);
        assert!(visible_starred(&items, StarredSort::Name, "nothing-matches").is_empty());
        assert_eq!(visible_starred(&items, StarredSort::Name, "").len(), 3);
        for sort in StarredSort::ALL {
            assert!(crate::i18n::has_key(sort.label_key()));
        }
    }

    #[test]
    fn merge_imported_keeps_import_order_dedupes_and_preserves_local_entries() {
        let now = 1_700_000_000_000i64;
        let local_github = starred(10, "zen", "focus-clock", 5, Some(111), "https://github.com/zen/focus-clock");
        let local_forge = starred(0, "acme", "forge-app", 3, Some(222), "https://codeberg.org/acme/forge-app");
        let entries = vec![
            StarredRepo {
                starred_at: Some("2026-12-10T08:00:00Z".into()),
                repo: summary(10, "zen", "focus-clock", 12_400),
            },
            StarredRepo { starred_at: None, repo: summary(20, "inkwell", "note-forge", 4820) },
            // Duplicate entry in the same import is skipped.
            StarredRepo { starred_at: None, repo: summary(20, "inkwell", "note-forge", 4820) },
        ];
        let (merged, imported) = merge_imported(&[local_github, local_forge.clone()], &entries, now);
        assert_eq!(imported, 2);
        let ids: Vec<i64> = merged.iter().map(|s| s.repo_id).collect();
        assert_eq!(ids, vec![10, 20, 0]);
        assert_eq!(merged[0].repo_id, 10);
        assert_eq!(merged[0].stargazers_count, 12_400, "imported metadata refreshes the local entry");
        assert_eq!(merged[0].starred_at, crate::util::parse_iso_ms("2026-12-10T08:00:00Z"));
        assert_eq!(merged[1].repo_name, "note-forge");
        assert_eq!(merged[1].added_at, now);
        assert_eq!(merged[1].last_synced_at, now);
        assert!(merged[2].repo_url.contains("codeberg.org"), "local forge star is kept after the import");
        assert_eq!(merged[2].added_at, 222);

        // Empty import keeps everything as it was.
        let (merged, imported) = merge_imported(&[local_forge.clone()], &[], now);
        assert_eq!(imported, 0);
        assert_eq!(merged.len(), 1);
        assert!(same_repo(&merged[0], &local_forge));
    }
}
