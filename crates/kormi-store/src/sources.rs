//! Sources & access tokens and hidden-repository helpers: pure validation, formatting and
//! identity helpers shared by Tweaks and Search. Disk/DPAPI/network work lives in `app.rs`.

use kormi_core::{HiddenRepo, RepoSummary, StoredToken};

/// Built-in Forgejo/Gitea hosts searched by default (GitHub is handled by the GitHub API).
pub const BUILTIN_FORGE_HOSTS: [&str; 3] = ["codeberg.org", "gitea.com", "git.disroot.org"];
/// Host name of GitHub itself.
pub const GITHUB_HOST: &str = "github.com";

/// Whether `host` is one of the built-in hosts (GitHub or a bundled forge host), ignoring any
/// `:port` suffix and case.
pub fn is_builtin_host(host: &str) -> bool {
    let bare = host.trim().to_ascii_lowercase();
    let bare = bare.split(':').next().unwrap_or(&bare).to_string();
    bare == GITHUB_HOST || BUILTIN_FORGE_HOSTS.contains(&bare.as_str())
}

/// Syntax check for `host[:port]`: lowercase letters/digits/hyphens in dot-separated labels, at
/// least one dot, no scheme/path/whitespace; optional numeric port 1..=65535.
pub fn valid_host_syntax(raw: &str) -> bool {
    let text = raw.trim();
    if text.is_empty() || text.len() > 253 + 6 {
        return false;
    }
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let (host_part, port_part) = match text.rsplit_once(':') {
        Some((h, p)) => {
            if h.contains(':') || p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            match p.parse::<u32>() {
                Ok(port) if (1..=65535).contains(&port) => (h, Some(port)),
                _ => return false,
            }
        }
        None => (text, None),
    };
    let _ = port_part;
    let host = host_part.to_ascii_lowercase();
    if host.len() > 253 || host.starts_with('.') || host.ends_with('.') || !host.contains('.') {
        return false;
    }
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') {
            return false;
        }
    }
    true
}

/// Normalizes a syntactically valid host to lowercase (keeps an explicit port).
pub fn normalize_host(raw: &str) -> Option<String> {
    if !valid_host_syntax(raw) {
        return None;
    }
    Some(raw.trim().to_ascii_lowercase())
}

/// Validates a custom forge host typed by the user. Returns the normalized host or an i18n error
/// key (empty / invalid syntax / built-in host / duplicate of an existing custom host).
pub fn validate_forge_host(raw: &str, existing: &[String]) -> Result<String, &'static str> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("sources_error_empty");
    }
    let Some(host) = normalize_host(text) else {
        return Err("sources_error_invalid");
    };
    if is_builtin_host(&host) {
        return Err("sources_error_builtin");
    }
    if existing.iter().any(|h| h.trim().eq_ignore_ascii_case(&host)) {
        return Err("sources_error_duplicate");
    }
    Ok(host)
}

/// Search source choices `(host, label)`: GitHub first, then built-in forge hosts, then custom
/// hosts (deduplicated, lowercase).
pub fn source_options(custom_hosts: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![(GITHUB_HOST.to_string(), "GitHub".to_string())];
    for host in BUILTIN_FORGE_HOSTS {
        out.push((host.to_string(), host.to_string()));
    }
    for raw in custom_hosts {
        let Some(host) = normalize_host(raw) else { continue };
        if !out.iter().any(|(h, _)| h.eq_ignore_ascii_case(&host)) {
            out.push((host.clone(), host));
        }
    }
    out
}

/// Display label of a search source host ("GitHub" for github.com / empty).
pub fn source_label(host: &str) -> String {
    let h = host.trim();
    if h.is_empty() || h.eq_ignore_ascii_case(GITHUB_HOST) {
        "GitHub".to_string()
    } else {
        h.to_ascii_lowercase()
    }
}

/// Whether `host` searches through a Forgejo/Gitea instance rather than GitHub.
pub fn is_forge_source(host: &str) -> bool {
    let h = host.trim();
    !h.is_empty() && !h.eq_ignore_ascii_case(GITHUB_HOST)
}

/// Validates the add-token form: host required + syntactically valid, token non-empty, at least
/// 8 characters and without whitespace/control characters. Returns the trimmed token.
pub fn validate_token_form(host: &str, token: &str) -> Result<String, &'static str> {
    let host = host.trim();
    if host.is_empty() {
        return Err("host_tokens_validation_host_required");
    }
    if !valid_host_syntax(host) {
        return Err("host_tokens_validation_host_invalid");
    }
    let token = token.trim();
    if token.is_empty() {
        return Err("host_tokens_validation_token_required");
    }
    if token.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("host_tokens_validation_token_invalid");
    }
    if token.chars().count() < 8 {
        return Err("host_tokens_validation_token_short");
    }
    Ok(token.to_string())
}

/// Redacted display form of a stored token: never reveals the full token (`ghp_…mnop`, or dots
/// for very short values).
pub fn redact_token(token: &str) -> String {
    let chars: Vec<char> = token.trim().chars().collect();
    if chars.len() < 12 {
        return "••••••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}…{tail}")
}

/// A stored per-host token as shown in Tweaks → Sources (token itself only in redacted form).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostTokenRow {
    pub host: String,
    /// User-chosen display name (stored in `StoredToken::login`).
    pub name: String,
    pub masked: String,
    pub created_ms: Option<i64>,
}

impl HostTokenRow {
    pub fn from_stored(host: &str, token: &StoredToken) -> Self {
        HostTokenRow {
            host: host.trim().to_ascii_lowercase(),
            name: token
                .login
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .unwrap_or("")
                .to_string(),
            masked: redact_token(&token.access_token),
            created_ms: token.saved_at_epoch_ms,
        }
    }
}

/// Builds the [`StoredToken`] persisted for a host token (display name in `login`).
pub fn stored_host_token(token: &str, display_name: &str, now_ms: i64) -> StoredToken {
    let mut stored = StoredToken::new(token.trim(), "token", now_ms);
    stored.login = Some(display_name.trim().to_string()).filter(|n| !n.is_empty());
    stored
}

// ---------------------------------------------------------------------------
// Hidden repositories
// ---------------------------------------------------------------------------

/// Stable id used for hidden-repository records: the repository id when known, else a stable
/// FNV-1a hash of `owner/name`.
pub fn hidden_id_for(repo: &RepoSummary) -> i64 {
    if repo.id != 0 {
        repo.id
    } else {
        let text = format!("{}/{}", repo.owner.login.to_ascii_lowercase(), repo.name.to_ascii_lowercase());
        ((crate::util::fnv1a64(text.as_bytes()) >> 1) as i64).max(1)
    }
}

/// Builds the [`HiddenRepo`] record persisted in settings for a repository summary.
pub fn hidden_from_summary(repo: &RepoSummary, now_ms: i64) -> HiddenRepo {
    HiddenRepo {
        repo_id: hidden_id_for(repo),
        repo_name: repo.name.clone(),
        repo_owner: repo.owner.login.clone(),
        repo_owner_avatar_url: repo.owner.avatar_url.clone(),
        hidden_at: now_ms,
    }
}

/// Whether `repo` is hidden.
pub fn is_hidden(hidden: &[HiddenRepo], repo: &RepoSummary) -> bool {
    let id = hidden_id_for(repo);
    hidden.iter().any(|h| h.repo_id == id)
}

/// Removes hidden repositories from a result list (discovery surfaces: Explore, charts, Search).
pub fn retain_visible(items: &mut Vec<RepoSummary>, hidden: &[HiddenRepo]) {
    if hidden.is_empty() {
        return;
    }
    items.retain(|repo| !is_hidden(hidden, repo));
}

#[cfg(test)]
mod tests {
    use super::*;
    use kormi_core::RepoOwner;

    fn repo(id: i64, owner: &str, name: &str) -> RepoSummary {
        RepoSummary {
            id,
            name: name.to_string(),
            full_name: format!("{owner}/{name}"),
            owner: RepoOwner { id, login: owner.to_string(), ..Default::default() },
            ..Default::default()
        }
    }

    #[test]
    fn host_syntax_and_custom_forge_validation() {
        for good in ["codeberg.org", "git.example.com", "my-git.example.org", "git.example.com:8443", "a.b"] {
            assert!(valid_host_syntax(good), "should be valid: {good}");
            assert_eq!(normalize_host(&format!("  {} ", good.to_uppercase())), Some(good.to_string()));
        }
        for bad in [
            "",
            "https://git.example.com",
            "git.example.com/path",
            "git.example.com:",
            "git.example.com:0",
            "git.example.com:99999",
            "git.example.com:abc",
            "localhost",
            "bad host.com",
            "-bad.example.com",
            "bad-.example.com",
            "bad..example.com",
            "git_example.com",
            "user@git.example.com",
            "git.example.com?x=1",
        ] {
            assert!(!valid_host_syntax(bad), "should be invalid: {bad:?}");
        }

        let existing = vec!["my.forge.example".to_string()];
        assert_eq!(validate_forge_host("  Git.New.Example  ", &existing), Ok("git.new.example".into()));
        assert_eq!(validate_forge_host("   ", &existing), Err("sources_error_empty"));
        assert_eq!(validate_forge_host("https://x.example", &existing), Err("sources_error_invalid"));
        assert_eq!(validate_forge_host("codeberg.org", &existing), Err("sources_error_builtin"));
        assert_eq!(validate_forge_host("GitHub.com", &existing), Err("sources_error_builtin"));
        assert_eq!(validate_forge_host("GIT.DISROOT.ORG", &existing), Err("sources_error_builtin"));
        assert_eq!(validate_forge_host("MY.FORGE.EXAMPLE", &existing), Err("sources_error_duplicate"));
        for key in [
            "sources_error_empty",
            "sources_error_invalid",
            "sources_error_builtin",
            "sources_error_duplicate",
            "host_tokens_validation_host_required",
            "host_tokens_validation_host_invalid",
            "host_tokens_validation_token_required",
            "host_tokens_validation_token_short",
            "host_tokens_validation_token_invalid",
        ] {
            assert!(crate::i18n::has_key(key), "missing {key}");
        }
        assert!(is_builtin_host("github.com"));
        assert!(is_builtin_host("Codeberg.org:443"));
        assert!(!is_builtin_host("git.example.com"));
    }

    #[test]
    fn source_options_put_github_first_and_dedupe_custom_hosts() {
        let opts = source_options(&["Git.Example.com".into(), "codeberg.org".into(), "bad host".into(), "git.example.com".into()]);
        let hosts: Vec<&str> = opts.iter().map(|(h, _)| h.as_str()).collect();
        assert_eq!(
            hosts,
            vec!["github.com", "codeberg.org", "gitea.com", "git.disroot.org", "git.example.com"]
        );
        assert_eq!(opts[0].1, "GitHub");
        assert_eq!(opts[4].1, "git.example.com");
        assert_eq!(source_label("github.com"), "GitHub");
        assert_eq!(source_label(""), "GitHub");
        assert_eq!(source_label("Codeberg.org"), "codeberg.org");
        assert!(is_forge_source("codeberg.org"));
        assert!(!is_forge_source("github.com") && !is_forge_source(" "));
    }

    #[test]
    fn token_form_redaction_and_rows() {
        let tok = "ghp_abcdefghijklmnop";
        assert_eq!(validate_token_form("codeberg.org", &format!("  {tok}  ")), Ok(tok.to_string()));
        assert_eq!(validate_token_form("", tok), Err("host_tokens_validation_host_required"));
        assert_eq!(validate_token_form("bad host", tok), Err("host_tokens_validation_host_invalid"));
        assert_eq!(validate_token_form("codeberg.org", "   "), Err("host_tokens_validation_token_required"));
        assert_eq!(validate_token_form("codeberg.org", "short"), Err("host_tokens_validation_token_short"));
        assert_eq!(validate_token_form("codeberg.org", "has space inside"), Err("host_tokens_validation_token_invalid"));
        assert_eq!(validate_token_form("github.com", "12345678"), Ok("12345678".into()));

        // Redaction never includes the full secret.
        let masked = redact_token(tok);
        assert_eq!(masked, "ghp_…mnop");
        assert!(!masked.contains("abcdefgh"));
        assert_eq!(redact_token("short"), "••••••••");
        assert_eq!(redact_token("12345678901"), "••••••••");
        assert_eq!(redact_token("123456789012"), "1234…9012");

        let stored = stored_host_token("  ghp_secret_token_value  ", "  Work laptop ", 1_700_000_000_000);
        assert_eq!(stored.access_token, "ghp_secret_token_value");
        assert_eq!(stored.login.as_deref(), Some("Work laptop"));
        assert_eq!(stored.saved_at_epoch_ms, Some(1_700_000_000_000));
        assert!(!format!("{stored:?}").contains("ghp_secret_token_value"), "Debug must stay redacted");
        let row = HostTokenRow::from_stored("Codeberg.org", &stored);
        assert_eq!(row.host, "codeberg.org");
        assert_eq!(row.name, "Work laptop");
        assert_eq!(row.created_ms, Some(1_700_000_000_000));
        assert!(!row.masked.contains("secret_token"), "row only carries the redacted form");
        let unnamed = stored_host_token("abcdefghijklmnop", "   ", 5);
        assert_eq!(unnamed.login, None);
        assert_eq!(HostTokenRow::from_stored("github.com", &unnamed).name, "");
    }

    #[test]
    fn hidden_repo_identity_and_filtering() {
        let a = repo(11, "zen", "focus-clock");
        let b = repo(12, "inkwell", "note-forge");
        let c = repo(0, "acme", "zero-id");
        let hidden = vec![hidden_from_summary(&a, 1_700_000_000_000), hidden_from_summary(&c, 1_700_000_000_001)];
        assert_eq!(hidden[0].repo_id, 11);
        assert_eq!(hidden[0].repo_name, "focus-clock");
        assert_eq!(hidden[0].repo_owner, "zen");
        assert_eq!(hidden[0].hidden_at, 1_700_000_000_000);
        // Zero-id repositories get a stable positive synthesized id.
        assert!(hidden[1].repo_id > 0);
        assert_eq!(hidden[1].repo_id, hidden_id_for(&c));
        assert!(is_hidden(&hidden, &a) && !is_hidden(&hidden, &b) && is_hidden(&hidden, &c));

        let mut items = vec![a.clone(), b.clone(), c.clone()];
        retain_visible(&mut items, &hidden);
        let ids: Vec<&str> = items.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(ids, vec!["note-forge"]);
        // An empty hidden list is a no-op.
        let mut untouched = vec![a, b];
        retain_visible(&mut untouched, &[]);
        assert_eq!(untouched.len(), 2);
    }
}
