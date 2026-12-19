//! Mock-server tests for web OAuth (PKCE register + handoff + deep-link completion),
//! mirror download fallback wiring and settings-driven client proxy updates.

mod common;

use std::fs;

use common::*;
use kormi_core::*;

fn json_body_string(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| panic!("missing string field {key} in {value}"))
        .to_string()
}

#[test]
fn web_oauth_register_handoff_and_deep_link_login() {
    let server = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("POST", "/auth/register") => {
            let body = req.json_body();
            let state = json_body_string(&body, "state");
            let challenge = json_body_string(&body, "code_challenge");
            MockResponse::json(
                200,
                &format!(
                    r#"{{"auth_url":"https://github.com/login/oauth/authorize?client_id=Ov23linTY28VFpFjFiI9&redirect_uri=https%3A%2F%2Fgithub-store.org%2Fauth%2Fcallback&state={state}&code_challenge={challenge}&code_challenge_method=S256"}}"#
                ),
            )
        }
        ("POST", "/v1/oauth/handoff/good-handoff") => {
            MockResponse::json(200, r#"{"access_token":"gho_web_token"}"#)
        }
        ("POST", "/v1/oauth/handoff/second-handoff") => {
            MockResponse::json(200, r#"{"access_token":"gho_second_token","extra":true}"#)
        }
        ("POST", "/v1/oauth/handoff/expired-handoff") => {
            MockResponse::json(404, r#"{"error":"handoff_not_found"}"#)
        }
        ("POST", "/v1/oauth/handoff/garbage-handoff") => MockResponse::new(200, b"not json".to_vec()),
        ("POST", "/v1/oauth/handoff/empty-handoff") => MockResponse::json(200, r#"{"access_token":"   "}"#),
        ("POST", "/v1/oauth/handoff/limited-handoff") => {
            MockResponse::json(429, r#"{"error":"rate_limited"}"#).header("Retry-After", "7")
        }
        _ => MockResponse::json(404, r#"{"error":"not_found"}"#),
    });

    let cfg = test_config(&server.base(), &closed_local_base());
    let client = KormiClient::with_config(cfg).unwrap();

    // 1. start_web_oauth: PKCE triple + POST /auth/register with snake_case JSON body.
    let start = client.start_web_oauth().unwrap();
    assert_eq!(start.state.len(), 43);
    assert_eq!(start.code_verifier.len(), 64);
    assert_eq!(start.code_challenge.len(), 43);
    assert_eq!(start.code_challenge, code_challenge_s256(&start.code_verifier));
    assert!(start
        .auth_url
        .starts_with("https://github.com/login/oauth/authorize?client_id=Ov23linTY28VFpFjFiI9"));
    assert!(start.auth_url.contains(&format!("state={}", start.state)));
    assert!(start.auth_url.contains(&format!("code_challenge={}", start.code_challenge)));
    assert!(start.auth_url.contains("code_challenge_method=S256"));
    assert!(!format!("{start:?}").contains(&start.code_verifier), "verifier leaked in Debug");

    let req = server.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/auth/register");
    assert_eq!(req.header("accept"), Some("application/json"));
    assert_eq!(req.header("user-agent"), Some("GithubStore/1.0 (WebAuth)"));
    assert!(req
        .header("content-type")
        .is_some_and(|v| v.starts_with("application/json")));
    let body = req.json_body();
    assert_eq!(body.as_object().unwrap().len(), 3, "register body has exactly 3 fields: {body}");
    assert_eq!(json_body_string(&body, "state"), start.state);
    assert_eq!(json_body_string(&body, "code_challenge"), start.code_challenge);
    assert_eq!(json_body_string(&body, "code_verifier"), start.code_verifier);

    // 2. consume_handoff: POST /v1/oauth/handoff/{id}, no body, WebAuth UA.
    let token = client.consume_handoff("good-handoff").unwrap();
    assert_eq!(token.access_token, "gho_web_token");
    assert_eq!(token.token_type, "Bearer");
    assert!(token.saved_at_epoch_ms.is_some());
    assert_eq!(token.login, None);
    assert_eq!(token.scope, None);
    let req = server.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/v1/oauth/handoff/good-handoff");
    assert_eq!(req.body, "");
    assert_eq!(req.header("accept"), Some("application/json"));
    assert_eq!(req.header("user-agent"), Some("GithubStore/1.0 (WebAuth)"));
    assert_eq!(req.header("x-github-token"), None);

    // 3. complete_login_from_deep_link: valid handoff + matching state.
    let link = format!("githubstore://auth?handoff=second-handoff&state={}", start.state);
    let token = client.complete_login_from_deep_link(&link, &start.state).unwrap();
    assert_eq!(token.access_token, "gho_second_token");
    assert_eq!(token.token_type, "Bearer");
    assert_eq!(server.last().target, "/v1/oauth/handoff/second-handoff");

    // State mismatch never sends a request.
    let before = server.count();
    let mismatch = client.complete_login_from_deep_link(&link, "different-state").unwrap_err();
    assert!(matches!(mismatch, KormiError::InvalidInput(_)), "got {mismatch:?}");
    assert!(mismatch.to_string().contains("state mismatch"));
    assert_eq!(server.count(), before, "handoff must not be consumed on state mismatch");

    // Error callback with matching state surfaces the reason without any request.
    let error_link = format!("githubstore://auth?error=access_denied&state={}", start.state);
    let err = client.complete_login_from_deep_link(&error_link, &start.state).unwrap_err();
    assert!(matches!(err, KormiError::InvalidInput(_)));
    assert!(err.to_string().contains("access_denied"), "{err}");
    assert_eq!(server.count(), before);
    // Error callback with mismatched state is still rejected as a state mismatch.
    let err = client.complete_login_from_deep_link(&error_link, "wrong-state").unwrap_err();
    assert!(err.to_string().contains("state mismatch"));
    // Non-auth deep links and malformed auth links are rejected.
    for bad in [
        "githubstore://home",
        "https://github.com/owner/repo",
        "githubstore://auth?handoff=good-handoff",
        "githubstore://auth?handoff=bad+id&state=abc",
    ] {
        let err = client.complete_login_from_deep_link(bad, &start.state).unwrap_err();
        assert!(matches!(err, KormiError::InvalidInput(_)), "{bad}: {err:?}");
    }
    assert_eq!(server.count(), before);

    // 4. Handoff error mapping.
    match client.consume_handoff("expired-handoff") {
        Err(KormiError::Http { status, code, message, .. }) => {
            assert_eq!(status, 404);
            assert_eq!(code.as_deref(), Some("handoff_not_found"));
            assert_eq!(message, "oauth/handoff HTTP 404: handoff_not_found");
        }
        other => panic!("expected Http 404, got {other:?}"),
    }
    assert!(matches!(client.consume_handoff("garbage-handoff"), Err(KormiError::Decode(_))));
    assert!(matches!(client.consume_handoff("empty-handoff"), Err(KormiError::Decode(_))));
    let before = server.count();
    assert!(matches!(client.consume_handoff("   "), Err(KormiError::InvalidInput(_))));
    assert_eq!(server.count(), before);
    match client.consume_handoff("limited-handoff") {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.source, RateLimitSource::Backend);
            assert_eq!(info.retry_after_secs, Some(7));
            assert_eq!(info.error_code.as_deref(), Some("rate_limited"));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
}

#[test]
fn web_oauth_register_and_handoff_errors_and_disabled_backend() {
    let web = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("POST", "/auth/register") => {
            let state = req
                .json_body()
                .get("state")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            match state.as_str() {
                "err400" => MockResponse::json(400, r#"{"error":"invalid_pkce"}"#),
                "err502" => MockResponse::new(502, b"<html>bad gateway</html>".to_vec()),
                "nourl" => MockResponse::json(200, r#"{}"#),
                "badjson" => MockResponse::new(200, b"nope".to_vec()),
                "limited" => MockResponse::json(429, r#"{"error":"slow_down"}"#).header("Retry-After", "3"),
                _ => MockResponse::json(200, r#"{"auth_url":"https://github.com/login/oauth/authorize?x=1"}"#),
            }
        }
        _ => MockResponse::json(404, r#"{"error":"not_found"}"#),
    });
    let backend = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("POST", "/v1/oauth/handoff/gone") => MockResponse::new(410, b"gone".to_vec()),
        ("POST", "/v1/oauth/handoff/limited") => {
            MockResponse::json(429, r#"{"error":"rate_limited"}"#).header("Retry-After", "11")
        }
        ("POST", "/v1/oauth/handoff/html") => MockResponse::new(500, b"<html>oops</html>".to_vec()),
        _ => MockResponse::json(200, r#"{"access_token":"gho_x"}"#),
    });

    let mut cfg = test_config(&backend.base(), &closed_local_base());
    cfg.web_origin = web.base();
    let client = KormiClient::with_config(cfg).unwrap();

    // Worker lives on web_origin; handoff lives on backend_origin.
    assert_eq!(
        client.web_oauth_register("s", "c", "v").unwrap(),
        "https://github.com/login/oauth/authorize?x=1"
    );
    assert_eq!(web.last().target, "/auth/register");

    match client.web_oauth_register("err400", "c", "v") {
        Err(KormiError::Http { status, code, message, .. }) => {
            assert_eq!(status, 400);
            assert_eq!(code.as_deref(), Some("invalid_pkce"));
            assert_eq!(message, "auth/register HTTP 400: invalid_pkce");
        }
        other => panic!("expected Http 400, got {other:?}"),
    }
    match client.web_oauth_register("err502", "c", "v") {
        Err(KormiError::Http { status, code, message, .. }) => {
            assert_eq!(status, 502);
            assert_eq!(code, None);
            assert_eq!(message, "auth/register HTTP 502: <html>bad gateway</html>");
        }
        other => panic!("expected Http 502, got {other:?}"),
    }
    assert!(matches!(client.web_oauth_register("nourl", "c", "v"), Err(KormiError::Decode(_))));
    assert!(matches!(client.web_oauth_register("badjson", "c", "v"), Err(KormiError::Decode(_))));
    match client.web_oauth_register("limited", "c", "v") {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.retry_after_secs, Some(3));
            assert_eq!(info.error_code.as_deref(), Some("slow_down"));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    match client.consume_handoff("gone") {
        Err(KormiError::Http { status, code, message, .. }) => {
            assert_eq!(status, 410);
            assert_eq!(code, None);
            assert_eq!(message, "oauth/handoff HTTP 410: gone");
        }
        other => panic!("expected Http 410, got {other:?}"),
    }
    match client.consume_handoff("limited") {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.source, RateLimitSource::Backend);
            assert_eq!(info.retry_after_secs, Some(11));
            assert_eq!(info.error_code.as_deref(), Some("rate_limited"));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    match client.consume_handoff("html") {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 500);
            assert_eq!(message, "oauth/handoff HTTP 500: <html>oops</html>");
        }
        other => panic!("expected Http 500, got {other:?}"),
    }

    // Backend disabled: handoff fails fast without a request; the Worker register endpoint is a
    // separate origin and still reachable.
    let mut disabled_cfg = test_config(&backend.base(), &closed_local_base());
    disabled_cfg.web_origin = web.base();
    disabled_cfg.backend_enabled = false;
    let disabled = KormiClient::with_config(disabled_cfg).unwrap();
    let before = backend.count();
    match disabled.consume_handoff("gone") {
        Err(KormiError::Network(msg)) => assert!(msg.contains("backend disabled")),
        other => panic!("expected Network, got {other:?}"),
    }
    assert_eq!(backend.count(), before);
    assert!(disabled.web_oauth_register("s", "c", "v").is_ok());

    // Unreachable endpoints surface as network errors.
    let offline = KormiClient::with_config(test_config(&closed_local_base(), &closed_local_base())).unwrap();
    assert!(matches!(offline.web_oauth_register("s", "c", "v"), Err(KormiError::Network(_))));
    assert!(matches!(offline.consume_handoff("some-id"), Err(KormiError::Network(_))));
}

#[test]
fn mirror_download_uses_template_and_falls_back_without_mirror() {
    let payload = b"mirrored-installer-bytes".to_vec();
    let body = payload.clone();
    let server = MockServer::start(move |req| match req.method.as_str() {
        "GET" if req.target.starts_with("/https://github.com/") => {
            MockResponse::new(200, body.clone())
        }
        _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
    });
    let root = temp_root("mirror-download");
    let client = KormiClient::new();
    let github_url = "https://github.com/komi-store/komi-store/releases/download/v1.0.0/Komi.msi";
    let mirror = MirrorSettings {
        enabled: true,
        url_template: Some(format!("{}/{{url}}", server.base())),
    };
    let dest = root.join("Komi.msi");
    let outcome = client
        .download_asset_with_mirror(github_url, &dest, None, &mirror, |_| {})
        .unwrap();
    assert_eq!(outcome.path, dest);
    assert_eq!(outcome.bytes, payload.len() as u64);
    assert_eq!(fs::read(&dest).unwrap(), payload);
    let req = server.last();
    assert_eq!(
        req.target,
        "/https://github.com/komi-store/komi-store/releases/download/v1.0.0/Komi.msi"
    );
    // The GitHub token is never sent to a mirror host.
    assert_eq!(req.header("authorization"), None);

    // Direct selection (`MirrorSettings::default()`, enabled=false) resolves to the original URL.
    let direct = MirrorSettings::default();
    assert_eq!(apply_mirror(github_url, &direct), None);
    assert_eq!(resolve_download_url(github_url, &direct), github_url);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn client_proxy_settings_update_explicit_modes() {
    let mut settings = Settings {
        proxy: ProxySettings::http("127.0.0.1", 7890),
        ..Default::default()
    };
    let mut cfg = ClientConfig::default();
    cfg.apply_settings(&settings);
    assert_eq!(cfg.proxy.as_deref(), Some("http://127.0.0.1:7890"));
    let client = KormiClient::with_config(cfg.clone()).unwrap();
    assert_eq!(client.config().proxy.as_deref(), Some("http://127.0.0.1:7890"));

    client.apply_settings(&settings).unwrap();
    assert_eq!(client.config().proxy.as_deref(), Some("http://127.0.0.1:7890"));

    settings.proxy = ProxySettings {
        mode: ProxyMode::None,
        ..Default::default()
    };
    cfg.apply_settings(&settings);
    assert_eq!(cfg.proxy, None);
    client.apply_settings(&settings).unwrap();
    assert_eq!(client.config().proxy, None);

    // System mode resolves through the Windows proxy detection (None or a proxy URL).
    let system = Settings::default();
    let mut sys_cfg = ClientConfig::default();
    sys_cfg.apply_settings(&system);
    assert_eq!(sys_cfg.proxy, system_proxy().and_then(|c| c.proxy_url()));
    client.apply_settings(&system).unwrap();
    assert_eq!(client.config().proxy, sys_cfg.proxy);
}
