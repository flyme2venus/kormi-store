//! Windows system (WinINET) proxy detection.
//!
//! Reads `ProxyEnable`, `ProxyServer` and `ProxyOverride` from
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings` and parses them with pure
//! helpers (unit-tested without touching the registry):
//! - `ProxyServer` is either a single `host:port` or a protocol map such as
//!   `http=host:8080;https=host:8443;socks=host:1080`.
//! - `ProxyOverride` is a semicolon-separated bypass list (`<local>`, `*` wildcards, hosts).
//!
//! [`SystemProxyConfig::to_proxy_settings`] picks the HTTPS endpoint first, then HTTP, then the
//! single default endpoint, then SOCKS (the HTTP client supports one proxy per agent; HTTPS is
//! preferred because all API/download origins are HTTPS). [`should_bypass`] implements the basic
//! bypass matching used to choose a direct agent for bypassed hosts.

use crate::store::{ProxyMode, ProxySettings};

/// Network proxy endpoint (`host:port`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProxyEndpoint {
    pub host: String,
    pub port: u16,
}

impl ProxyEndpoint {
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        ProxyEndpoint {
            host: host.into(),
            port,
        }
    }
}

/// Parsed WinINET proxy configuration. Empty when no usable proxy endpoint was configured.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxyConfig {
    /// Single `host:port` without protocol prefix; applies to every protocol.
    pub default: Option<ProxyEndpoint>,
    pub http: Option<ProxyEndpoint>,
    pub https: Option<ProxyEndpoint>,
    pub socks: Option<ProxyEndpoint>,
    /// Raw `ProxyOverride` entries (trimmed, non-empty, original order).
    pub bypass: Vec<String>,
}

/// Parses WinINET `ProxyServer` into per-protocol endpoints (no bypass list).
pub fn parse_proxy_server(raw: &str) -> SystemProxyConfig {
    let raw = raw.trim();
    let mut config = SystemProxyConfig::default();
    if raw.is_empty() {
        return config;
    }
    if raw.contains('=') {
        for entry in raw.split(';') {
            let Some((protocol, value)) = entry.split_once('=') else {
                continue;
            };
            let Some(endpoint) = parse_proxy_endpoint(value) else {
                continue;
            };
            match protocol.trim().to_ascii_lowercase().as_str() {
                "http" => config.http = Some(endpoint),
                "https" => config.https = Some(endpoint),
                "socks" | "socks4" | "socks4a" | "socks5" | "socks5h" if config.socks.is_none() => {
                    config.socks = Some(endpoint);
                }
                _ => {}
            }
        }
    } else {
        config.default = parse_proxy_endpoint(raw);
    }
    config
}

/// Parses one endpoint value: `host:port`, `[ipv6]:port`, optionally prefixed with a scheme
/// (`http://host:port`). Missing/invalid/zero ports and whitespace are rejected.
pub fn parse_proxy_endpoint(raw: &str) -> Option<ProxyEndpoint> {
    let mut value = raw.trim();
    if value.is_empty() {
        return None;
    }
    if let Some((_, rest)) = value.split_once("://") {
        value = rest;
    }
    let value = value.split(['/', '?', '#']).next().unwrap_or(value).trim();
    if value.is_empty() {
        return None;
    }
    let (host, port_str) = if let Some(rest) = value.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':')?;
        (host, port)
    } else {
        let (host, port) = value.rsplit_once(':')?;
        if host.contains(':') {
            // Bare IPv6 without brackets is ambiguous; require `[addr]:port`.
            return None;
        }
        (host, port)
    };
    let host = host.trim();
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return None;
    }
    let port: u16 = port_str.trim().parse().ok()?;
    if port == 0 {
        return None;
    }
    Some(ProxyEndpoint::new(host, port))
}

/// Splits a WinINET `ProxyOverride` value into non-empty bypass entries.
pub fn parse_proxy_override(raw: &str) -> Vec<String> {
    raw.split(';')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

impl SystemProxyConfig {
    /// Pure equivalent of the registry reader: returns `None` when the proxy is disabled or no
    /// endpoint could be parsed.
    pub fn from_registry_values(
        proxy_enable: bool,
        proxy_server: Option<&str>,
        proxy_override: Option<&str>,
    ) -> Option<SystemProxyConfig> {
        if !proxy_enable {
            return None;
        }
        let mut config = parse_proxy_server(proxy_server?);
        if config.http.is_none()
            && config.https.is_none()
            && config.socks.is_none()
            && config.default.is_none()
        {
            return None;
        }
        config.bypass = proxy_override.map(parse_proxy_override).unwrap_or_default();
        Some(config)
    }

    /// Endpoint and mode chosen for the single-proxy HTTP client.
    pub fn preferred_endpoint(&self) -> Option<(ProxyEndpoint, ProxyMode)> {
        if let Some(endpoint) = &self.https {
            return Some((endpoint.clone(), ProxyMode::Http));
        }
        if let Some(endpoint) = &self.http {
            return Some((endpoint.clone(), ProxyMode::Http));
        }
        if let Some(endpoint) = &self.default {
            return Some((endpoint.clone(), ProxyMode::Http));
        }
        self.socks
            .clone()
            .map(|endpoint| (endpoint, ProxyMode::Socks))
    }

    /// Resolves to explicit [`ProxySettings`] (never `ProxyMode::System`).
    pub fn to_proxy_settings(&self) -> Option<ProxySettings> {
        let (endpoint, mode) = self.preferred_endpoint()?;
        Some(ProxySettings {
            mode,
            host: endpoint.host,
            port: endpoint.port,
            username: None,
            password: None,
        })
    }

    /// Proxy URL (`http://host:port` or `socks5://host:port`) for the HTTP client.
    pub fn proxy_url(&self) -> Option<String> {
        self.to_proxy_settings().and_then(|settings| settings.to_url())
    }

    /// Whether `host` matches the configured `ProxyOverride` bypass list.
    pub fn bypasses(&self, host: &str) -> bool {
        should_bypass(host, &self.bypass)
    }
}

/// Reads the current user's WinINET proxy settings. Returns `None` when no proxy is enabled or
/// the registry key/values are missing or unreadable. On non-Windows always `None`.
pub fn system_proxy() -> Option<SystemProxyConfig> {
    #[cfg(windows)]
    {
        platform::read_system_proxy()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
mod platform {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    use super::SystemProxyConfig;
    use crate::windows::decode_reg_string;

    const INTERNET_SETTINGS: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
    const REG_DWORD_TYPE: u32 = 4;

    fn raw_string(key: &RegKey, name: &str) -> Option<String> {
        let value = key.get_raw_value(name).ok()?;
        let vtype = value.vtype as u32;
        let text = decode_reg_string(vtype, &value.bytes)?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    fn raw_bool(key: &RegKey, name: &str) -> bool {
        let Ok(value) = key.get_raw_value(name) else {
            return false;
        };
        let vtype = value.vtype as u32;
        if vtype == REG_DWORD_TYPE || (value.bytes.len() == 4 && vtype != 1 && vtype != 2) {
            if value.bytes.len() < 4 {
                return false;
            }
            let dword = u32::from_le_bytes([value.bytes[0], value.bytes[1], value.bytes[2], value.bytes[3]]);
            return dword != 0;
        }
        match decode_reg_string(vtype, &value.bytes) {
            Some(text) => {
                let text = text.trim().to_ascii_lowercase();
                text == "1" || text == "true"
            }
            None => false,
        }
    }

    pub fn read_system_proxy() -> Option<SystemProxyConfig> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = hkcu.open_subkey(INTERNET_SETTINGS).ok()?;
        let enabled = raw_bool(&key, "ProxyEnable");
        if !enabled {
            return None;
        }
        let server = raw_string(&key, "ProxyServer");
        let override_list = raw_string(&key, "ProxyOverride");
        SystemProxyConfig::from_registry_values(enabled, server.as_deref(), override_list.as_deref())
    }
}

/// WinINET-style bypass matching: exact host, `*` glob patterns, `<local>` (simple hostnames
/// without a dot plus loopback) and `*`. Matching is case-insensitive; entries may carry a
/// `:port` suffix which is ignored.
pub fn should_bypass(host: &str, bypass: &[String]) -> bool {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    for entry in bypass {
        let entry = entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            continue;
        }
        if entry == "*" {
            return true;
        }
        if entry == "<local>" {
            if !host.contains('.') || host == "localhost" || host == "::1" || host.starts_with("127.") {
                return true;
            }
            continue;
        }
        let pattern = strip_entry_port(&entry);
        if wildcard_match(pattern, &host) {
            return true;
        }
    }
    false
}

fn strip_entry_port(entry: &str) -> &str {
    if let Some(rest) = entry.strip_prefix('[')
        && let Some((inner, _)) = rest.split_once(']')
    {
        return inner;
    }
    match entry.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => entry,
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_proxy_server_applies_to_all_protocols() {
        let parsed = parse_proxy_server("127.0.0.1:7890");
        assert_eq!(parsed.default, Some(ProxyEndpoint::new("127.0.0.1", 7890)));
        assert_eq!(parsed.http, None);
        assert_eq!(parsed.https, None);
        assert_eq!(parsed.socks, None);
        let config = SystemProxyConfig::from_registry_values(true, Some(" proxy.local:8080 "), Some("localhost;*.local;<local>")).unwrap();
        assert_eq!(config.bypass, vec!["localhost", "*.local", "<local>"]);
        let settings = config.to_proxy_settings().unwrap();
        assert_eq!(settings, ProxySettings::http("proxy.local", 8080));
        assert_eq!(config.proxy_url().as_deref(), Some("http://proxy.local:8080"));
        assert!(config.bypasses("LOCALHOST"));
        assert!(config.bypasses("printer.local"));
        assert!(config.bypasses("intranet"));
        assert!(!config.bypasses("api.github-store.org"));
    }

    #[test]
    fn protocol_map_prefers_https_then_http_then_default_then_socks() {
        let parsed = parse_proxy_server("http=127.0.0.1:8080;https=127.0.0.1:8443;ftp=127.0.0.1:21; socks=socks.example:1080");
        assert_eq!(parsed.http, Some(ProxyEndpoint::new("127.0.0.1", 8080)));
        assert_eq!(parsed.https, Some(ProxyEndpoint::new("127.0.0.1", 8443)));
        assert_eq!(parsed.socks, Some(ProxyEndpoint::new("socks.example", 1080)));
        assert_eq!(parsed.default, None);
        let settings = parsed.to_proxy_settings().unwrap();
        assert_eq!(settings.mode, ProxyMode::Http);
        assert_eq!((settings.host.as_str(), settings.port), ("127.0.0.1", 8443));

        // Only http= -> HTTP endpoint used for all traffic.
        let http_only = parse_proxy_server("http=10.0.0.1:3128;ftp=10.0.0.2:21");
        assert_eq!(http_only.to_proxy_settings().unwrap(), ProxySettings::http("10.0.0.1", 3128));

        // Only socks= -> SOCKS mode.
        let socks_only = parse_proxy_server("socks=127.0.0.1:1080");
        let settings = socks_only.to_proxy_settings().unwrap();
        assert_eq!(settings, ProxySettings::socks("127.0.0.1", 1080));
        assert_eq!(socks_only.proxy_url().as_deref(), Some("socks5://127.0.0.1:1080"));

        // Empty or unrecognised entries are ignored.
        assert_eq!(parse_proxy_server(""), SystemProxyConfig::default());
        assert_eq!(parse_proxy_server("   "), SystemProxyConfig::default());
        let junk = parse_proxy_server("ftp=1.2.3.4:21;http=bad;https=:443");
        assert_eq!(junk.preferred_endpoint(), None);
    }

    #[test]
    fn endpoint_parsing_accepts_schemes_ipv6_and_rejects_invalid_ports() {
        assert_eq!(parse_proxy_endpoint("proxy.local:8080"), Some(ProxyEndpoint::new("proxy.local", 8080)));
        assert_eq!(parse_proxy_endpoint(" http://proxy.local:8080/ "), Some(ProxyEndpoint::new("proxy.local", 8080)));
        assert_eq!(parse_proxy_endpoint("socks5://[::1]:1080"), Some(ProxyEndpoint::new("::1", 1080)));
        assert_eq!(parse_proxy_endpoint("[2001:db8::1]:3128"), Some(ProxyEndpoint::new("2001:db8::1", 3128)));
        assert_eq!(parse_proxy_endpoint("proxy.local:0"), None);
        assert_eq!(parse_proxy_endpoint("proxy.local:99999"), None);
        assert_eq!(parse_proxy_endpoint("proxy.local"), None);
        assert_eq!(parse_proxy_endpoint(":8080"), None);
        assert_eq!(parse_proxy_endpoint("bad host:8080"), None);
        assert_eq!(parse_proxy_endpoint("::1:8080"), None);
        assert_eq!(parse_proxy_endpoint(""), None);
    }

    #[test]
    fn registry_values_respect_enable_flag_and_missing_server() {
        assert_eq!(SystemProxyConfig::from_registry_values(false, Some("127.0.0.1:7890"), None), None);
        assert_eq!(SystemProxyConfig::from_registry_values(true, None, None), None);
        assert_eq!(SystemProxyConfig::from_registry_values(true, Some("not-an-endpoint"), None), None);
        let config = SystemProxyConfig::from_registry_values(true, Some("127.0.0.1:7890"), None).unwrap();
        assert!(config.bypass.is_empty());
        assert!(!config.bypasses("127.0.0.1"));
    }

    #[test]
    fn bypass_matching_handles_wildcards_local_and_ports() {
        let bypass: Vec<String> = parse_proxy_override("localhost; 127.0.0.1 ;*.local;192.168.*;example.com:8080; <local> ;;");
        assert_eq!(bypass.len(), 6);
        assert!(should_bypass("localhost", &bypass));
        assert!(should_bypass("127.0.0.1", &bypass));
        assert!(should_bypass("192.168.1.20", &bypass));
        assert!(should_bypass("build.local", &bypass));
        assert!(should_bypass("example.com", &bypass));
        assert!(should_bypass("plainhost", &bypass));
        assert!(!should_bypass("github.com", &bypass));
        assert!(!should_bypass("api.github-store.org", &bypass));
        assert!(!should_bypass("evil-local.example.com", &bypass));
        assert!(should_bypass("anything.example", &["*".to_string()]));
        assert!(should_bypass("::1", &["<local>".to_string()]));
        assert!(should_bypass("127.0.0.1", &["<local>".to_string()]));
        assert!(!should_bypass("127.0.0.1", &["10.0.0.1".to_string()]));
        assert!(!should_bypass("", &bypass));
        assert!(wildcard_match("*.example.com", "a.b.example.com"));
        assert!(!wildcard_match("*.example.com", "example.com"));
    }

    #[cfg(windows)]
    #[test]
    fn system_proxy_registry_read_never_panics() {
        // Read-only smoke against the real HKCU Internet Settings key.
        let _ = system_proxy();
    }
}
