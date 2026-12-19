//! Web OAuth (PKCE S256 + handoff) helpers mirroring upstream `feature/auth/data`.
//!
//! Flow (see `komi-store/docs/agents/sign-in.md`):
//! 1. [`PkceTriplet::generate`] mints `(state, code_verifier, code_challenge)`.
//! 2. `POST {WEB_ORIGIN}/auth/register` with JSON `{state, code_challenge, code_verifier}` returns
//!    `{auth_url}` ([`crate::KormiClient::start_web_oauth`]).
//! 3. The browser finishes on GitHub and the Worker redirects to
//!    `githubstore://auth?handoff=<id>&state=<state>` (or `?error=<reason>&state=<state>`).
//! 4. `POST {BACKEND_ORIGIN}/v1/oauth/handoff/{id}` returns `{access_token}` (single use, 60 s
//!    server-side TTL); [`crate::KormiClient::complete_login_from_deep_link`] validates `state`
//!    and exchanges it for a [`crate::StoredToken`].

use std::fmt;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::models::KormiError;

/// Random bytes in the OAuth `state` (32 bytes -> 43 base64url chars, upstream `STATE_BYTES`).
pub const PKCE_STATE_BYTES: usize = 32;
/// Random bytes in the PKCE verifier (48 bytes -> 64 base64url chars, upstream `VERIFIER_BYTES`).
pub const PKCE_VERIFIER_BYTES: usize = 48;
/// Callback watchdog used by upstream `AuthenticationViewModel` (11 min, 60 s past the server's
/// 600 s OAuth ceiling for both the Worker verifier and the backend state).
pub const WEB_OAUTH_WATCHDOG_MS: u64 = 660_000;
/// `User-Agent` sent on web-OAuth register and handoff requests (upstream `WebAuthApi`).
pub const WEB_AUTH_USER_AGENT: &str = "GithubStore/1.0 (WebAuth)";
/// Path of the Worker registration endpoint, appended to `ClientConfig::web_origin`.
pub const WEB_OAUTH_REGISTER_PATH: &str = "/auth/register";

/// PKCE S256 triplet (upstream `PkceTriplet`). `Debug` redacts the verifier.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PkceTriplet {
    pub state: String,
    pub code_verifier: String,
    pub code_challenge: String,
}

impl fmt::Debug for PkceTriplet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PkceTriplet")
            .field("state", &self.state)
            .field("code_verifier", &"<redacted>")
            .field("code_challenge", &self.code_challenge)
            .finish()
    }
}

impl PkceTriplet {
    /// Generates a fresh triplet from the OS RNG using base64url without padding.
    pub fn generate() -> Result<Self, KormiError> {
        let mut state_bytes = [0u8; PKCE_STATE_BYTES];
        let mut verifier_bytes = [0u8; PKCE_VERIFIER_BYTES];
        getrandom::getrandom(&mut state_bytes)
            .map_err(|e| KormiError::Io(format!("OS random generator failed: {e}")))?;
        getrandom::getrandom(&mut verifier_bytes)
            .map_err(|e| KormiError::Io(format!("OS random generator failed: {e}")))?;
        let engine = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let state = engine.encode(state_bytes);
        let code_verifier = engine.encode(verifier_bytes);
        let code_challenge = code_challenge_s256(&code_verifier);
        Ok(PkceTriplet {
            state,
            code_verifier,
            code_challenge,
        })
    }
}

/// RFC 7636 S256 challenge: `BASE64URL(SHA256(ASCII(verifier)))` without padding.
pub fn code_challenge_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

/// Result of [`crate::KormiClient::start_web_oauth`]: the GitHub authorize URL to open in the
/// browser, the `state` to keep until the deep-link callback arrives, and the registered PKCE
/// pair. `Debug` redacts the verifier.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WebOAuthStart {
    pub auth_url: String,
    pub state: String,
    pub code_verifier: String,
    pub code_challenge: String,
}

impl fmt::Debug for WebOAuthStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebOAuthStart")
            .field("auth_url", &self.auth_url)
            .field("state", &self.state)
            .field("code_verifier", &"<redacted>")
            .field("code_challenge", &self.code_challenge)
            .finish()
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct RegisterRequest<'a> {
    pub state: &'a str,
    pub code_challenge: &'a str,
    pub code_verifier: &'a str,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct RegisterResponse {
    #[serde(default)]
    pub auth_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct HandoffResponse {
    #[serde(default)]
    pub access_token: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc7636_s256_test_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            code_challenge_s256(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_triplet_matches_upstream_sizes_and_charset() {
        let pkce = PkceTriplet::generate().unwrap();
        // 32 bytes -> ceil(32 * 4 / 3) = 43 chars; 48 bytes -> 64 chars; SHA-256 -> 43 chars.
        assert_eq!(pkce.state.len(), 43);
        assert_eq!(pkce.code_verifier.len(), 64);
        assert_eq!(pkce.code_challenge.len(), 43);
        assert_eq!(pkce.code_challenge, code_challenge_s256(&pkce.code_verifier));
        for value in [&pkce.state, &pkce.code_verifier, &pkce.code_challenge] {
            assert!(
                value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                "not base64url without padding: {value}"
            );
        }
        // 48 random bytes base64url-encode to 64 chars: verifier is within RFC 7636's 43..=128.
        assert!((43..=128).contains(&pkce.code_verifier.len()));

        let other = PkceTriplet::generate().unwrap();
        assert_ne!(pkce.state, other.state);
        assert_ne!(pkce.code_verifier, other.code_verifier);
    }

    #[test]
    fn debug_redacts_verifier_and_json_is_camel_case() {
        let start = WebOAuthStart {
            auth_url: "https://github.com/login/oauth/authorize?state=s".into(),
            state: "s".into(),
            code_verifier: "super-secret-verifier".into(),
            code_challenge: "c".into(),
        };
        let debug = format!("{start:?}");
        assert!(!debug.contains("super-secret-verifier"), "verifier leaked: {debug}");
        let json = serde_json::to_string(&start).unwrap();
        assert!(json.contains("\"authUrl\""), "{json}");
        let roundtrip: WebOAuthStart = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, start);

        let pkce = PkceTriplet {
            state: "s".into(),
            code_verifier: "verifier-secret".into(),
            code_challenge: "c".into(),
        };
        assert!(!format!("{pkce:?}").contains("verifier-secret"));
    }
}
