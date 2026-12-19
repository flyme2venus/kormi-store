//! Mirror URL rewriting ported from upstream `MirrorRewriter.kt` and `BundledMirrors.kt`.
//!
//! Only `http(s)` URLs hosted on `github.com`, `raw.githubusercontent.com` or
//! `objects.githubusercontent.com` that classify as a release asset or raw file are rewritten.
//! Templates either wrap the whole URL (`{url}`) or decompose it into
//! `{owner}`/`{repo}`/`{ref}`/`{path}`. A direct preference (`enabled == false`), a blank
//! template or a non-rewritable URL leaves the original URL untouched.

use serde::{Deserialize, Serialize};

use crate::store::MirrorSettings;

/// Hosts whose URLs are eligible for mirror rewriting (upstream `MirrorRewriter.rewriteHosts`).
pub const MIRROR_REWRITE_HOSTS: [&str; 3] = [
    "github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
];

/// Traffic kind carried by a rewritable URL (upstream `TrafficKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrafficKind {
    ReleaseAsset,
    RawFile,
}

impl TrafficKind {
    pub fn from_wire(value: &str) -> Option<TrafficKind> {
        match value.trim().to_ascii_lowercase().as_str() {
            "release_asset" => Some(TrafficKind::ReleaseAsset),
            "raw_file" => Some(TrafficKind::RawFile),
            _ => None,
        }
    }

    pub fn as_wire(self) -> &'static str {
        match self {
            TrafficKind::ReleaseAsset => "release_asset",
            TrafficKind::RawFile => "raw_file",
        }
    }
}

/// Mirror provenance (upstream `MirrorType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MirrorType {
    Official,
    Community,
}

/// One entry of the bundled mirror catalog (upstream `BundledMirrors.ALL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BundledMirror {
    pub id: &'static str,
    pub name: &'static str,
    /// `None` for `direct`.
    pub url_template: Option<&'static str>,
    pub mirror_type: MirrorType,
    pub traffic_kinds: &'static [TrafficKind],
}

const FULL_PROXY_KINDS: &[TrafficKind] = &[TrafficKind::ReleaseAsset, TrafficKind::RawFile];
const RAW_FILE_ONLY: &[TrafficKind] = &[TrafficKind::RawFile];

/// Default mirrors offered by the picker, in upstream order. `direct` is the first entry.
pub const BUNDLED_MIRRORS: &[BundledMirror] = &[
    BundledMirror {
        id: "direct",
        name: "Direct GitHub",
        url_template: None,
        mirror_type: MirrorType::Official,
        traffic_kinds: FULL_PROXY_KINDS,
    },
    BundledMirror {
        id: "fastly_jsdelivr",
        name: "fastly.jsdelivr.net",
        url_template: Some("https://fastly.jsdelivr.net/gh/{owner}/{repo}@{ref}/{path}"),
        mirror_type: MirrorType::Community,
        traffic_kinds: RAW_FILE_ONLY,
    },
    BundledMirror {
        id: "ghfast_top",
        name: "ghfast.top",
        url_template: Some("https://ghfast.top/{url}"),
        mirror_type: MirrorType::Community,
        traffic_kinds: FULL_PROXY_KINDS,
    },
    BundledMirror {
        id: "gh_proxy_com",
        name: "gh-proxy.com",
        url_template: Some("https://gh-proxy.com/{url}"),
        mirror_type: MirrorType::Community,
        traffic_kinds: FULL_PROXY_KINDS,
    },
    BundledMirror {
        id: "moeyy_xyz",
        name: "github.moeyy.xyz",
        url_template: Some("https://github.moeyy.xyz/{url}"),
        mirror_type: MirrorType::Community,
        traffic_kinds: FULL_PROXY_KINDS,
    },
    BundledMirror {
        id: "ghps_cc",
        name: "ghps.cc",
        url_template: Some("https://ghps.cc/{url}"),
        mirror_type: MirrorType::Community,
        traffic_kinds: FULL_PROXY_KINDS,
    },
    BundledMirror {
        id: "gh_99988866_xyz",
        name: "gh.api.99988866.xyz",
        url_template: Some("https://gh.api.99988866.xyz/{url}"),
        mirror_type: MirrorType::Community,
        traffic_kinds: FULL_PROXY_KINDS,
    },
];

fn is_http_url_ci(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Returns `(lowercase host, encoded path without query/fragment)` for an http(s) URL.
fn host_and_path(url: &str) -> Option<(String, String)> {
    if !is_http_url_ci(url) {
        return None;
    }
    let (_, rest) = url.split_once("://")?;
    let path = match rest.find(['/', '?', '#']) {
        Some(idx) if rest.as_bytes()[idx] == b'/' => {
            let after = &rest[idx..];
            let end = after.find(['?', '#']).unwrap_or(after.len());
            &after[..end]
        }
        _ => "/",
    };
    let host = crate::client::url_host(url)?;
    Some((host, path.to_string()))
}

/// True when `url` is an http(s) GitHub download/raw URL eligible for mirror rewriting.
pub fn should_rewrite(url: &str) -> bool {
    host_and_path(url)
        .is_some_and(|(host, _)| MIRROR_REWRITE_HOSTS.contains(&host.as_str()))
}

/// Classifies a rewritable URL as a release asset or raw file (upstream `MirrorRewriter.classify`).
pub fn classify_traffic(url: &str) -> Option<TrafficKind> {
    let (host, path) = host_and_path(url)?;
    match host.as_str() {
        "objects.githubusercontent.com" => Some(TrafficKind::ReleaseAsset),
        "github.com" if path.contains("/releases/download/") => Some(TrafficKind::ReleaseAsset),
        "raw.githubusercontent.com" => Some(TrafficKind::RawFile),
        "github.com" if path.contains("/raw/") || path.contains("/blob/") => Some(TrafficKind::RawFile),
        _ => None,
    }
}

struct Decomposed {
    owner: String,
    repo: String,
    reference: String,
    path: String,
}

fn decompose(url: &str) -> Option<Decomposed> {
    let (host, path) = host_and_path(url)?;
    let segments: Vec<&str> = path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    match host.as_str() {
        "raw.githubusercontent.com" => {
            if segments.len() < 4 {
                return None;
            }
            Some(Decomposed {
                owner: segments[0].to_string(),
                repo: segments[1].to_string(),
                reference: segments[2].to_string(),
                path: segments[3..].join("/"),
            })
        }
        "github.com" => {
            if segments.len() < 5 {
                return None;
            }
            let verb = segments[2];
            if verb != "raw" && verb != "blob" {
                return None;
            }
            Some(Decomposed {
                owner: segments[0].to_string(),
                repo: segments[1].to_string(),
                reference: segments[3].to_string(),
                path: segments[4..].join("/"),
            })
        }
        _ => None,
    }
}

/// Applies a mirror template to `github_url` (upstream `MirrorRewriter.applyTemplate`).
///
/// `{url}` templates wrap the whole URL. Otherwise a `{owner}` template requires a
/// `raw.githubusercontent.com/{owner}/{repo}/{ref}/{path}` or
/// `github.com/{owner}/{repo}/(raw|blob)/{ref}/{path}` URL. Returns `None` when the template
/// has no supported placeholder or the URL cannot be decomposed.
pub fn rewrite_url_with_template(template: &str, github_url: &str) -> Option<String> {
    if !is_http_url_ci(github_url) {
        return None;
    }
    if template.contains("{url}") {
        return Some(template.replace("{url}", github_url));
    }
    if template.contains("{owner}") {
        let parts = decompose(github_url)?;
        return Some(
            template
                .replace("{owner}", &parts.owner)
                .replace("{repo}", &parts.repo)
                .replace("{ref}", &parts.reference)
                .replace("{path}", &parts.path),
        );
    }
    None
}

/// Rewrites `url` through the configured mirror, or returns `None` to keep the direct URL.
///
/// Precedence mirrors upstream: disabled/direct or blank template -> `None`; non-http(s) URLs,
/// non-GitHub hosts and URLs that are neither release assets nor raw files -> `None`; a template
/// that cannot produce a valid http(s) URL -> `None`.
pub fn apply_mirror(url: &str, settings: &MirrorSettings) -> Option<String> {
    if !settings.enabled {
        return None;
    }
    let template = settings.url_template.as_deref()?.trim();
    if template.is_empty() {
        return None;
    }
    classify_traffic(url)?;
    let rewritten = rewrite_url_with_template(template, url)?;
    if is_http_url_ci(&rewritten) {
        Some(rewritten)
    } else {
        None
    }
}

/// The URL a download should try first: the mirrored URL when applicable, else the original.
pub fn resolve_download_url(url: &str, settings: &MirrorSettings) -> String {
    apply_mirror(url, settings).unwrap_or_else(|| url.to_string())
}

/// Applies a template only when the URL's traffic kind is allowed by the mirror entry.
pub fn apply_mirror_for_kinds(url: &str, template: &str, allowed: &[TrafficKind]) -> Option<String> {
    let kind = classify_traffic(url)?;
    if !allowed.contains(&kind) {
        return None;
    }
    let rewritten = rewrite_url_with_template(template, url)?;
    if is_http_url_ci(&rewritten) {
        Some(rewritten)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enabled(template: &str) -> MirrorSettings {
        MirrorSettings {
            enabled: true,
            url_template: Some(template.to_string()),
        }
    }

    const ASSET: &str = "https://github.com/komi-store/komi-store/releases/download/v1.2.3/Komi.msi";
    const RAW: &str = "https://raw.githubusercontent.com/octocat/Hello-World/master/README";

    #[test]
    fn url_template_wraps_release_assets_and_raw_files() {
        let settings = enabled("https://ghfast.top/{url}");
        assert_eq!(
            apply_mirror(ASSET, &settings).as_deref(),
            Some("https://ghfast.top/https://github.com/komi-store/komi-store/releases/download/v1.2.3/Komi.msi")
        );
        assert_eq!(
            apply_mirror(RAW, &settings).as_deref(),
            Some("https://ghfast.top/https://raw.githubusercontent.com/octocat/Hello-World/master/README")
        );
        assert_eq!(
            rewrite_url_with_template("https://ghfast.top/{url}", RAW).as_deref(),
            Some("https://ghfast.top/https://raw.githubusercontent.com/octocat/Hello-World/master/README")
        );
    }

    #[test]
    fn decomposed_template_gets_owner_repo_ref_path() {
        let template = "https://fastly.jsdelivr.net/gh/{owner}/{repo}@{ref}/{path}";
        assert_eq!(
            rewrite_url_with_template(template, RAW).as_deref(),
            Some("https://fastly.jsdelivr.net/gh/octocat/Hello-World@master/README")
        );
        assert_eq!(
            rewrite_url_with_template(template, "https://raw.githubusercontent.com/o/r/main/docs/a%20b.md").as_deref(),
            Some("https://fastly.jsdelivr.net/gh/o/r@main/docs/a%20b.md")
        );
        assert_eq!(
            rewrite_url_with_template(template, "https://github.com/o/r/blob/v2/README.md?plain=1").as_deref(),
            Some("https://fastly.jsdelivr.net/gh/o/r@v2/README.md")
        );
        assert_eq!(
            rewrite_url_with_template(template, "https://github.com/o/r/raw/v2/src/lib.rs").as_deref(),
            Some("https://fastly.jsdelivr.net/gh/o/r@v2/src/lib.rs")
        );
        // Too few segments or a non-raw/blob github.com path cannot be decomposed.
        assert_eq!(rewrite_url_with_template(template, "https://raw.githubusercontent.com/octocat/README"), None);
        assert_eq!(
            rewrite_url_with_template(template, "https://github.com/o/r/releases/download/v1/app.msi"),
            None
        );
        // A release-asset URL is skipped by a raw-file-only template.
        assert_eq!(apply_mirror(ASSET, &enabled(template)), None);
        // GitHub blob/raw links still classify as raw files and may be rewritten.
        assert_eq!(classify_traffic("https://github.com/o/r/blob/main/x.md"), Some(TrafficKind::RawFile));
        assert_eq!(classify_traffic("https://github.com/o/r/raw/main/x.md"), Some(TrafficKind::RawFile));
    }

    #[test]
    fn template_without_placeholders_is_skipped() {
        assert_eq!(rewrite_url_with_template("https://example.com/proxy", RAW), None);
        assert_eq!(apply_mirror(RAW, &enabled("https://example.com/proxy")), None);
        assert_eq!(resolve_download_url(RAW, &enabled("https://example.com/proxy")), RAW);
        // Upstream probe case: no placeholder -> skip instead of probing GitHub directly.
        let broken = BundledMirror {
            id: "broken",
            name: "broken",
            url_template: Some("https://example.com/proxy"),
            mirror_type: MirrorType::Community,
            traffic_kinds: FULL_PROXY_KINDS,
        };
        assert_eq!(apply_mirror(RAW, &enabled(broken.url_template.unwrap())), None);
    }

    #[test]
    fn direct_selection_and_disabled_mirror_skip_rewriting() {
        let direct = MirrorSettings::default();
        assert_eq!(apply_mirror(ASSET, &direct), None);
        assert_eq!(resolve_download_url(ASSET, &direct), ASSET);
        let explicit_direct = MirrorSettings {
            enabled: false,
            url_template: Some("https://ghfast.top/{url}".to_string()),
        };
        assert_eq!(apply_mirror(ASSET, &explicit_direct), None);
        let blank = MirrorSettings {
            enabled: true,
            url_template: Some("   ".to_string()),
        };
        assert_eq!(apply_mirror(ASSET, &blank), None);
        let none = MirrorSettings {
            enabled: true,
            url_template: None,
        };
        assert_eq!(apply_mirror(ASSET, &none), None);
    }

    #[test]
    fn only_http_github_download_urls_are_rewritten() {
        let settings = enabled("https://ghfast.top/{url}");
        assert!(should_rewrite(ASSET));
        assert!(should_rewrite("http://github.com/o/r/releases/download/v1/a.exe"));
        assert!(should_rewrite("https://objects.githubusercontent.com/github-production-release-asset/1"));
        assert!(should_rewrite(RAW));
        assert!(should_rewrite("https://github.com/o/r"));
        // Non-download GitHub pages classify as no traffic kind and are skipped.
        assert_eq!(classify_traffic("https://github.com/o/r"), None);
        assert_eq!(apply_mirror("https://github.com/o/r", &settings), None);
        // Other hosts, non-http schemes and malformed URLs stay direct.
        assert_eq!(apply_mirror("https://example.com/a/releases/download/v1/x.exe", &settings), None);
        assert_eq!(apply_mirror("ftp://github.com/o/r/releases/download/v1/x.exe", &settings), None);
        assert_eq!(apply_mirror("file:///github.com/x", &settings), None);
        assert_eq!(apply_mirror("not a url", &settings), None);
        // A non-http mirror template is rejected instead of producing a broken download URL.
        let bad_template = enabled("ftp://mirror.example/{url}");
        assert_eq!(apply_mirror(ASSET, &bad_template), None);
        assert_eq!(resolve_download_url(ASSET, &bad_template), ASSET);
        // Objects asset URL rewrites with {url}.
        let objects = "https://objects.githubusercontent.com/github-production-release-asset/123?X-Amz-Algorithm=AWS4";
        assert_eq!(
            apply_mirror(objects, &settings).as_deref(),
            Some(format!("https://ghfast.top/{objects}").as_str())
        );
    }

    #[test]
    fn bundled_mirrors_match_upstream_catalog() {
        assert_eq!(BUNDLED_MIRRORS.len(), 7);
        assert_eq!(BUNDLED_MIRRORS[0].id, "direct");
        assert_eq!(BUNDLED_MIRRORS[0].url_template, None);
        let ids: Vec<&str> = BUNDLED_MIRRORS.iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            vec![
                "direct",
                "fastly_jsdelivr",
                "ghfast_top",
                "gh_proxy_com",
                "moeyy_xyz",
                "ghps_cc",
                "gh_99988866_xyz"
            ]
        );
        let jsdelivr = BUNDLED_MIRRORS.iter().find(|m| m.id == "fastly_jsdelivr").unwrap();
        assert_eq!(jsdelivr.traffic_kinds, RAW_FILE_ONLY);
        assert_eq!(
            apply_mirror_for_kinds(ASSET, jsdelivr.url_template.unwrap(), jsdelivr.traffic_kinds),
            None
        );
        assert_eq!(
            apply_mirror_for_kinds(RAW, jsdelivr.url_template.unwrap(), jsdelivr.traffic_kinds).as_deref(),
            Some("https://fastly.jsdelivr.net/gh/octocat/Hello-World@master/README")
        );
        let ghfast = BUNDLED_MIRRORS.iter().find(|m| m.id == "ghfast_top").unwrap();
        assert_eq!(ghfast.traffic_kinds, FULL_PROXY_KINDS);
        assert_eq!(
            apply_mirror_for_kinds(ASSET, ghfast.url_template.unwrap(), ghfast.traffic_kinds).as_deref(),
            Some(format!("https://ghfast.top/{ASSET}").as_str())
        );
    }
}
