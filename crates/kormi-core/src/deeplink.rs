//! Deep-link parsing ported from upstream `DeepLinkParser.kt` (plus `extractSupportedUrl`).
//!
//! Accepted URIs: `githubstore://home`, `githubstore://apps`, `githubstore://auth?...`,
//! `githubstore://repo/<owner>/<repo>`, `githubstore://tweaks[/feedback|/app-info|/licenses]`,
//! `githubstore://feedback`, `githubstore://about`, `githubstore://search`,
//! `githubstore://favourites`, `githubstore://recent`, `https://github.com/<owner>/<repo>[/...]`
//! and `https://github-store.org/app/?repo=<owner>/<repo>`.

/// Result of parsing one deep-link URI (upstream `DeepLinkDestination`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DeepLinkDestination {
    Home,
    Apps,
    AuthHandoff { handoff_id: String, state: String },
    AuthError { reason: String, state: String },
    Repository { owner: String, repo: String },
    Feedback,
    Tweaks,
    About,
    TweaksLicenses,
    Search,
    Favourites,
    RecentlyViewed,
    None,
}

impl DeepLinkDestination {
    pub fn is_none(&self) -> bool {
        matches!(self, DeepLinkDestination::None)
    }
}

const SCHEME_PREFIX: &str = "githubstore://";
const AUTH_PREFIX: &str = "githubstore://auth?";
const AUTH_SLASH_PREFIX: &str = "githubstore://auth/?";
const REPO_PREFIX: &str = "githubstore://repo/";
const GITHUB_WEB_PREFIX: &str = "https://github.com/";
const APP_LINK_PREFIX: &str = "https://github-store.org/app/";
const INVALID_CHARS: &[char] = &[
    '/', '\\', '?', '#', '@', ':', '*', '"', '<', '>', '|', '%', '&', '=',
];
const FORBIDDEN_PATTERNS: &[&str] = &["..", "~", "\0"];
/// Owner names that are GitHub routes rather than users/orgs (upstream `EXCLUDED_PATHS`).
const EXCLUDED_PATHS: &[&str] = &[
    "about",
    "account",
    "admin",
    "api",
    "apps",
    "articles",
    "blog",
    "business",
    "collections",
    "contact",
    "dashboard",
    "enterprises",
    "events",
    "explore",
    "features",
    "home",
    "issues",
    "marketplace",
    "new",
    "notifications",
    "orgs",
    "pricing",
    "pulls",
    "search",
    "security",
    "settings",
    "showcases",
    "site",
    "sponsors",
    "topics",
    "trending",
    "team",
];

/// Parses a deep-link URI exactly like upstream `DeepLinkParser.parse`.
pub fn parse_deep_link(uri: &str) -> DeepLinkDestination {
    if uri == "githubstore://home" || uri == "githubstore://home/" {
        DeepLinkDestination::Home
    } else if uri == "githubstore://apps"
        || uri == "githubstore://apps/"
        || uri.starts_with("githubstore://apps?")
    {
        DeepLinkDestination::Apps
    } else if uri.starts_with(AUTH_PREFIX) || uri.starts_with(AUTH_SLASH_PREFIX) {
        parse_auth_callback(uri)
    } else if let Some(path) = uri.strip_prefix(REPO_PREFIX) {
        let decoded = url_decode(path);
        parse_owner_repo(&decoded)
    } else if let Some(rest) = uri.strip_prefix(GITHUB_WEB_PREFIX) {
        let path = rest.split('?').next().unwrap_or(rest);
        let path = path.split('#').next().unwrap_or(path);
        let decoded = url_decode(path);
        let parts: Vec<&str> = decoded.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() >= 2 && is_valid_owner_repo(parts[0], parts[1]) {
            DeepLinkDestination::Repository {
                owner: parts[0].to_string(),
                repo: parts[1].to_string(),
            }
        } else {
            DeepLinkDestination::None
        }
    } else if uri == "githubstore://tweaks/feedback" || uri == "githubstore://feedback" {
        DeepLinkDestination::Feedback
    } else if uri == "githubstore://tweaks" || uri == "githubstore://tweaks/" {
        DeepLinkDestination::Tweaks
    } else if uri == "githubstore://about" || uri == "githubstore://tweaks/app-info" {
        DeepLinkDestination::About
    } else if uri == "githubstore://tweaks/licenses" {
        DeepLinkDestination::TweaksLicenses
    } else if uri == "githubstore://search" || uri == "githubstore://search/" {
        DeepLinkDestination::Search
    } else if uri == "githubstore://favourites" || uri == "githubstore://favourites/" {
        DeepLinkDestination::Favourites
    } else if uri == "githubstore://recent" || uri == "githubstore://recent/" {
        DeepLinkDestination::RecentlyViewed
    } else if uri.starts_with(APP_LINK_PREFIX) {
        match extract_query_param(uri, "repo").map(|raw| url_decode(&raw)) {
            Some(decoded) => parse_owner_repo(&decoded),
            None => DeepLinkDestination::None,
        }
    } else {
        DeepLinkDestination::None
    }
}

/// True when `uri` starts with the `githubstore://` scheme (case-insensitive).
pub fn is_deep_link_uri(uri: &str) -> bool {
    let trimmed = uri.trim().trim_matches('"');
    trimmed.len() >= SCHEME_PREFIX.len()
        && trimmed.as_bytes()[..SCHEME_PREFIX.len()].eq_ignore_ascii_case(SCHEME_PREFIX.as_bytes())
}

fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                match (hi, lo) {
                    (Some(hi), Some(lo)) => {
                        out.push(((hi << 4) | lo) as u8);
                        i += 3;
                    }
                    _ => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_owner_repo(path: &str) -> DeepLinkDestination {
    let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 && is_valid_owner_repo(parts[0], parts[1]) {
        DeepLinkDestination::Repository {
            owner: parts[0].to_string(),
            repo: parts[1].to_string(),
        }
    } else {
        DeepLinkDestination::None
    }
}

/// Owner/repo validation from upstream `DeepLinkParser.isStrictlyValidOwnerRepo`.
pub fn is_valid_owner_repo(owner: &str, repo: &str) -> bool {
    if owner.is_empty() || repo.is_empty() {
        return false;
    }
    if owner.chars().any(|c| INVALID_CHARS.contains(&c))
        || repo.chars().any(|c| INVALID_CHARS.contains(&c))
    {
        return false;
    }
    if FORBIDDEN_PATTERNS
        .iter()
        .any(|pattern| owner.contains(pattern) || repo.contains(pattern))
    {
        return false;
    }
    if owner.chars().any(char::is_control) || repo.chars().any(char::is_control) {
        return false;
    }
    if owner.contains(' ') || repo.contains(' ') {
        return false;
    }
    if EXCLUDED_PATHS.contains(&owner.to_lowercase().as_str()) {
        return false;
    }
    // Kotlin String.length counts UTF-16 code units.
    if owner.encode_utf16().count() > 39 || repo.encode_utf16().count() > 100 {
        return false;
    }
    let owner_first = owner.chars().next().is_some_and(char::is_alphanumeric);
    let repo_first = repo.chars().next().is_some_and(char::is_alphanumeric);
    owner_first && repo_first
}

fn is_base64url(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn parse_auth_callback(uri: &str) -> DeepLinkDestination {
    let Some(state) = extract_query_param(uri, "state").map(|raw| url_decode(&raw)) else {
        return DeepLinkDestination::None;
    };
    if state.is_empty() || state.len() > 256 || !is_base64url(&state) {
        return DeepLinkDestination::None;
    }
    if let Some(handoff) = extract_query_param(uri, "handoff").map(|raw| url_decode(&raw)) {
        if handoff.is_empty() || handoff.len() > 256 || !is_base64url(&handoff) {
            return DeepLinkDestination::None;
        }
        return DeepLinkDestination::AuthHandoff {
            handoff_id: handoff,
            state,
        };
    }
    if let Some(error) = extract_query_param(uri, "error").map(|raw| url_decode(&raw)) {
        let sanitized: String = error
            .chars()
            .take(64)
            .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if sanitized.is_empty() {
            return DeepLinkDestination::None;
        }
        return DeepLinkDestination::AuthError {
            reason: sanitized,
            state,
        };
    }
    DeepLinkDestination::None
}

fn extract_query_param(uri: &str, key: &str) -> Option<String> {
    let query_start = uri.find('?')?;
    let query = &uri[query_start + 1..];
    for param in query.split('&') {
        if let Some((k, v)) = param.split_once('=')
            && k == key
        {
            return Some(v.to_string());
        }
    }
    None
}

/// Finds the first `http(s)://(www.)?(github.com|github-store.org)...` link inside `text`,
/// mirroring upstream `DeepLinkParser.extractSupportedUrl` (used for clipboard detection).
pub fn extract_supported_url(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    for (start, _) in text.char_indices() {
        let rest = &lower[start..];
        let scheme_len = if rest.starts_with("https://") {
            8
        } else if rest.starts_with("http://") {
            7
        } else {
            continue;
        };
        let mut cursor = start + scheme_len;
        if lower[cursor..].starts_with("www.") {
            cursor += 4;
        }
        let host_len = if lower[cursor..].starts_with("github.com") {
            "github.com".len()
        } else if lower[cursor..].starts_with("github-store.org") {
            "github-store.org".len()
        } else {
            continue;
        };
        cursor += host_len;
        let lookahead_ok = match text[cursor..].chars().next() {
            None => true,
            Some(c) => c == '/' || c == '?' || c == '#' || c.is_whitespace(),
        };
        if !lookahead_ok {
            continue;
        }
        let mut end = cursor;
        for (offset, c) in text[cursor..].char_indices() {
            if c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | ')' | ']' | ',' | ';' | '.' | '!') {
                break;
            }
            end = cursor + offset + c.len_utf8();
        }
        return Some(text[start..end].to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(owner: &str, repo: &str) -> DeepLinkDestination {
        DeepLinkDestination::Repository {
            owner: owner.to_string(),
            repo: repo.to_string(),
        }
    }

    #[test]
    fn simple_routes_match_upstream() {
        assert_eq!(parse_deep_link("githubstore://home"), DeepLinkDestination::Home);
        assert_eq!(parse_deep_link("githubstore://home/"), DeepLinkDestination::Home);
        assert_eq!(parse_deep_link("githubstore://apps"), DeepLinkDestination::Apps);
        assert_eq!(parse_deep_link("githubstore://apps/"), DeepLinkDestination::Apps);
        assert_eq!(parse_deep_link("githubstore://apps?x=1"), DeepLinkDestination::Apps);
        assert_eq!(parse_deep_link("githubstore://tweaks"), DeepLinkDestination::Tweaks);
        assert_eq!(parse_deep_link("githubstore://tweaks/"), DeepLinkDestination::Tweaks);
        assert_eq!(parse_deep_link("githubstore://tweaks/feedback"), DeepLinkDestination::Feedback);
        assert_eq!(parse_deep_link("githubstore://feedback"), DeepLinkDestination::Feedback);
        assert_eq!(parse_deep_link("githubstore://about"), DeepLinkDestination::About);
        assert_eq!(parse_deep_link("githubstore://tweaks/app-info"), DeepLinkDestination::About);
        assert_eq!(parse_deep_link("githubstore://tweaks/licenses"), DeepLinkDestination::TweaksLicenses);
        assert_eq!(parse_deep_link("githubstore://search"), DeepLinkDestination::Search);
        assert_eq!(parse_deep_link("githubstore://search/"), DeepLinkDestination::Search);
        assert_eq!(parse_deep_link("githubstore://favourites"), DeepLinkDestination::Favourites);
        assert_eq!(parse_deep_link("githubstore://recent"), DeepLinkDestination::RecentlyViewed);
        assert_eq!(parse_deep_link("githubstore://unknown"), DeepLinkDestination::None);
        assert_eq!(parse_deep_link("https://example.com/a/b"), DeepLinkDestination::None);
        assert_eq!(parse_deep_link(""), DeepLinkDestination::None);
    }

    #[test]
    fn auth_handoff_and_error_callbacks() {
        assert_eq!(
            parse_deep_link("githubstore://auth?handoff=abc_DEF-123&state=state_456-XYZ"),
            DeepLinkDestination::AuthHandoff {
                handoff_id: "abc_DEF-123".into(),
                state: "state_456-XYZ".into(),
            }
        );
        // `githubstore://auth/?...` is accepted as well.
        assert_eq!(
            parse_deep_link("githubstore://auth/?state=abc&handoff=xyz"),
            DeepLinkDestination::AuthHandoff {
                handoff_id: "xyz".into(),
                state: "abc".into(),
            }
        );
        assert_eq!(
            parse_deep_link("githubstore://auth?error=access_denied&state=abc"),
            DeepLinkDestination::AuthError {
                reason: "access_denied".into(),
                state: "abc".into(),
            }
        );
        // Error reasons are truncated to the first 64 chars, then stripped to [A-Za-z0-9_-].
        let long = format!("githubstore://auth?error={}&state=abc", "a-b_1!@#".repeat(20));
        match parse_deep_link(&long) {
            DeepLinkDestination::AuthError { reason, state } => {
                assert_eq!(state, "abc");
                // 64 input chars hold 8 repetitions of "a-b_1" plus "!@#".
                assert_eq!(reason, "a-b_1".repeat(8));
            }
            other => panic!("unexpected {other:?}"),
        }
        let long_valid = format!("githubstore://auth?error={}&state=abc", "a".repeat(100));
        match parse_deep_link(&long_valid) {
            DeepLinkDestination::AuthError { reason, .. } => assert_eq!(reason, "a".repeat(64)),
            other => panic!("unexpected {other:?}"),
        }
        // Missing or invalid state.
        assert_eq!(parse_deep_link("githubstore://auth?handoff=abc"), DeepLinkDestination::None);
        assert_eq!(parse_deep_link("githubstore://auth?handoff=abc&state="), DeepLinkDestination::None);
        assert_eq!(parse_deep_link("githubstore://auth?handoff=abc&state=a%2Fb"), DeepLinkDestination::None);
        assert_eq!(parse_deep_link("githubstore://auth?state=abc"), DeepLinkDestination::None);
        // State longer than 256 chars / non-base64url handoff / empty reason.
        let long_state = "a".repeat(257);
        assert_eq!(
            parse_deep_link(&format!("githubstore://auth?handoff=abc&state={long_state}")),
            DeepLinkDestination::None
        );
        assert_eq!(
            parse_deep_link(&format!("githubstore://auth?handoff=abc&state={}", "a".repeat(256))),
            DeepLinkDestination::AuthHandoff {
                handoff_id: "abc".into(),
                state: "a".repeat(256),
            }
        );
        assert_eq!(parse_deep_link("githubstore://auth?handoff=a+b&state=abc"), DeepLinkDestination::None);
        assert_eq!(parse_deep_link("githubstore://auth?error=!!!&state=abc"), DeepLinkDestination::None);
        // Handoff wins when both handoff and error are present.
        assert_eq!(
            parse_deep_link("githubstore://auth?error=denied&handoff=xyz&state=abc"),
            DeepLinkDestination::AuthHandoff {
                handoff_id: "xyz".into(),
                state: "abc".into(),
            }
        );
    }

    #[test]
    fn repository_links_and_owner_repo_validation() {
        assert_eq!(parse_deep_link("githubstore://repo/komi-store/komi-store"), repo("komi-store", "komi-store"));
        assert_eq!(
            parse_deep_link("githubstore://repo/komi-store/komi-store/extra?x=1"),
            repo("komi-store", "komi-store")
        );
        assert_eq!(parse_deep_link("githubstore://repo/a%20b/c"), DeepLinkDestination::None);
        assert_eq!(
            parse_deep_link("https://github.com/owner/repo/releases/latest?tab=readme#top"),
            repo("owner", "repo")
        );
        assert_eq!(parse_deep_link("https://github.com/owner"), DeepLinkDestination::None);
        assert_eq!(parse_deep_link("https://github.com/about/repo"), DeepLinkDestination::None);
        assert_eq!(
            parse_deep_link("https://github-store.org/app/?repo=owner%2Frepo"),
            repo("owner", "repo")
        );
        assert_eq!(
            parse_deep_link("https://github-store.org/app/?x=1&repo=owner/repo&y=2"),
            repo("owner", "repo")
        );
        assert_eq!(parse_deep_link("https://github-store.org/app/?repo=about/repo"), DeepLinkDestination::None);
        assert_eq!(parse_deep_link("https://github-store.org/app/?x=1"), DeepLinkDestination::None);

        assert!(is_valid_owner_repo("Owner", "repo.name-1"));
        assert!(!is_valid_owner_repo("", "repo"));
        assert!(!is_valid_owner_repo("owner", ""));
        for bad in [
            "a/b", "a\\b", "a?b", "a#b", "a@b", "a:b", "a*b", "a\"b", "a<b", "a>b", "a|b", "a%b",
            "a&b", "a=b", "a b", "a..b", "a~b", "a\tb", "a\nb",
        ] {
            assert!(!is_valid_owner_repo(bad, "repo"), "owner should be invalid: {bad:?}");
            assert!(!is_valid_owner_repo("owner", bad), "repo should be invalid: {bad:?}");
        }
        assert!(!is_valid_owner_repo("-owner", "repo"));
        assert!(!is_valid_owner_repo("owner", ".repo"));
        assert!(is_valid_owner_repo("a", "b"));
        assert!(!is_valid_owner_repo(&"a".repeat(40), "repo"));
        assert!(is_valid_owner_repo(&"a".repeat(39), "repo"));
        assert!(!is_valid_owner_repo("owner", &"r".repeat(101)));
        assert!(is_valid_owner_repo("owner", &"r".repeat(100)));
        for reserved in ["About", "HOME", "search", "settings", "sponsors", "trending", "team", "business"] {
            assert!(!is_valid_owner_repo(reserved, "repo"), "reserved owner: {reserved}");
        }
    }

    #[test]
    fn extract_supported_url_mirrors_upstream_regex() {
        assert_eq!(
            extract_supported_url("see https://github.com/owner/repo.").as_deref(),
            Some("https://github.com/owner/repo")
        );
        assert_eq!(
            extract_supported_url("(https://github.com/owner/repo)").as_deref(),
            Some("https://github.com/owner/repo")
        );
        assert_eq!(
            extract_supported_url("repo: https://www.github-store.org/app/?repo=a%2Fb, ok").as_deref(),
            Some("https://www.github-store.org/app/?repo=a%2Fb")
        );
        assert_eq!(
            extract_supported_url("HTTP://GITHUB.COM/Owner/Repo#readme").as_deref(),
            Some("HTTP://GITHUB.COM/Owner/Repo#readme")
        );
        assert_eq!(
            extract_supported_url("<https://github.com/a/b>").as_deref(),
            Some("https://github.com/a/b")
        );
        assert_eq!(extract_supported_url("https://github.com.evil.com/a"), None);
        assert_eq!(extract_supported_url("https://gitlab.com/a/b"), None);
        assert_eq!(extract_supported_url("no links here"), None);
        assert_eq!(
            extract_supported_url("first https://github.com/a/b then https://github.com/c/d").as_deref(),
            Some("https://github.com/a/b")
        );
    }

    #[test]
    fn deep_link_uri_scheme_check() {
        assert!(is_deep_link_uri("githubstore://home"));
        assert!(is_deep_link_uri("  \"GitHubStore://auth?x=1\" "));
        assert!(!is_deep_link_uri("https://github.com/a/b"));
        assert!(!is_deep_link_uri("githubstore:/home"));
    }
}
