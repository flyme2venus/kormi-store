//! Mock-server tests for Wave 3 core capabilities: GitHub starring, issues/pulls models and
//! translation providers (all endpoints overridden to the local mock server).

mod common;

use common::*;
use kormi_core::*;
use sha2::{Digest, Sha256};

// ===========================================================================
// GitHub starring
// ===========================================================================

fn repo_json(id: i64, name: &str) -> String {
    format!(
        r#"{{"id":{id},"name":"{name}","full_name":"octo/{name}","owner":{{"login":"octo","avatar_url":"https://avatars.example/u/1"}},"description":"desc","language":"Rust","html_url":"https://github.com/octo/{name}","stargazers_count":12,"forks_count":3,"open_issues_count":1,"default_branch":"main"}}"#
    )
}

#[test]
fn starring_endpoints_parse_pages_and_handle_auth_errors() {
    let wrapped = format!(
        r#"[{{"starred_at":"2026-10-12T03:48:30Z","repo":{}}}]"#,
        repo_json(42, "alpha")
    );
    let bare = format!(r#"[{}]"#, repo_json(43, "beta"));
    let wrapped_for_handler = wrapped.clone();
    let bare_for_handler = bare.clone();

    let server = MockServer::start(move |req| {
        let auth = req.header("authorization");
        let authed = auth == Some("Bearer ghp_star");
        match (req.method.as_str(), req.path()) {
            ("GET", "/users/octocat/starred") => match req.query("page").as_deref() {
                Some("1") => MockResponse::json(200, &wrapped_for_handler),
                Some("2") => MockResponse::json(200, &bare_for_handler),
                _ => MockResponse::json(200, "[]"),
            },
            ("GET", "/users/ghost/starred") => MockResponse::json(404, r#"{"message":"Not Found"}"#),
            ("GET", "/users/forbidden/starred") => {
                MockResponse::json(403, r#"{"message":"API rate limit exceeded"}"#)
                    .header("X-RateLimit-Limit", "60")
                    .header("X-RateLimit-Remaining", "0")
                    .header("X-RateLimit-Reset", "1800000000")
            }
            ("GET", "/user/starred") => {
                if authed {
                    MockResponse::json(200, &wrapped_for_handler)
                } else {
                    MockResponse::json(401, r#"{"message":"Requires authentication"}"#)
                }
            }
            ("GET", "/user/starred/owner/repo") => {
                if authed {
                    MockResponse::new(204, Vec::new())
                } else {
                    MockResponse::json(401, r#"{"message":"Requires authentication"}"#)
                }
            }
            ("GET", "/user/starred/owner/unstarred") => {
                if authed {
                    MockResponse::json(404, r#"{"message":"Not Found"}"#)
                } else {
                    MockResponse::json(401, r#"{"message":"Requires authentication"}"#)
                }
            }
            ("PUT", "/user/starred/owner/repo") => {
                if authed {
                    MockResponse::new(204, Vec::new())
                } else {
                    MockResponse::json(401, r#"{"message":"Requires authentication"}"#)
                }
            }
            ("PUT", "/user/starred/owner/missing") => MockResponse::json(404, r#"{"message":"Not Found"}"#),
            ("DELETE", "/user/starred/owner/repo") => {
                if authed {
                    MockResponse::new(204, Vec::new())
                } else {
                    MockResponse::json(401, r#"{"message":"Requires authentication"}"#)
                }
            }
            _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
        }
    });

    // configure backend origin at a closed port, GitHub API at the mock server.
    let client = KormiClient::with_config(test_config(&closed_local_base(), &server.base())).unwrap();
    client.set_github_token(Some("ghp_star"));

    // list_starred: sanitises "@user", sends the star media type + per_page/page, parses wrapper.
    let page = client.list_starred("  @octocat ", 1, 100).unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].starred_at.as_deref(), Some("2026-10-12T03:48:30Z"));
    assert_eq!(page[0].repo.id, 42);
    assert_eq!(page[0].repo.full_name, "octo/alpha");
    assert_eq!(page[0].repo.owner.login, "octo");
    assert_eq!(page[0].repo.stargazers_count, 12);
    assert!(page[0].repo.from_github_direct);
    let req = server.last();
    assert_eq!(req.method, "GET");
    assert_eq!(req.path(), "/users/octocat/starred");
    assert_eq!(req.query("per_page").as_deref(), Some("100"));
    assert_eq!(req.query("page").as_deref(), Some("1"));
    assert_eq!(req.header("accept"), Some("application/vnd.github.star+json"));
    assert_eq!(req.header("x-github-api-version"), Some("2022-11-28"));
    assert_eq!(req.header("authorization"), Some("Bearer ghp_star"));

    // Page 2 returns bare repository entries (host ignoring the star media type).
    let page2 = client.list_starred("octocat", 2, 50).unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0].starred_at, None);
    assert_eq!(page2[0].repo.id, 43);
    assert_eq!(page2[0].repo.name, "beta");
    let req = server.last();
    assert_eq!(req.query("per_page").as_deref(), Some("50"));
    assert_eq!(req.query("page").as_deref(), Some("2"));

    // Empty account is rejected before any request; 404 and rate limit are typed errors.
    let before = server.count();
    assert!(matches!(client.list_starred("   @ ", 1, 100), Err(KormiError::InvalidInput(_))));
    assert_eq!(server.count(), before);
    match client.list_starred("ghost", 1, 100) {
        Err(KormiError::Http { status, .. }) => assert_eq!(status, 404),
        other => panic!("expected Http 404, got {other:?}"),
    }
    match client.list_starred("forbidden", 1, 100) {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.source, RateLimitSource::GitHub);
            assert_eq!(info.remaining, Some(0));
            assert_eq!(info.limit, Some(60));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    // list_own_starred: /user/starred; 401 when not signed in.
    let own = client.list_own_starred(1, 100).unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].repo.id, 42);
    let req = server.last();
    assert_eq!(req.path(), "/user/starred");
    assert_eq!(req.query("per_page").as_deref(), Some("100"));
    assert_eq!(req.query("page").as_deref(), Some("1"));
    assert_eq!(req.header("accept"), Some("application/vnd.github.star+json"));

    // is_repo_starred: 204 -> true, 404 -> false.
    assert!(client.is_repo_starred("owner", "repo").unwrap());
    let req = server.last();
    assert_eq!(req.method, "GET");
    assert_eq!(req.path(), "/user/starred/owner/repo");
    assert_eq!(req.header("accept"), Some("application/vnd.github+json"));
    assert!(!client.is_repo_starred("owner", "unstarred").unwrap());

    // star_repo: PUT with Authorization, Content-Length: 0 and no body.
    client.star_repo("owner", "repo").unwrap();
    let req = server.last();
    assert_eq!(req.method, "PUT");
    assert_eq!(req.path(), "/user/starred/owner/repo");
    assert_eq!(req.body, "");
    assert_eq!(req.header("content-length"), Some("0"));
    assert_eq!(req.header("authorization"), Some("Bearer ghp_star"));
    assert_eq!(req.header("accept"), Some("application/vnd.github+json"));
    assert!(matches!(
        client.star_repo("owner", "missing"),
        Err(KormiError::Http { status: 404, .. })
    ));

    // unstar_repo: DELETE with auth, no body.
    client.unstar_repo("owner", "repo").unwrap();
    let req = server.last();
    assert_eq!(req.method, "DELETE");
    assert_eq!(req.path(), "/user/starred/owner/repo");
    assert_eq!(req.body, "");
    assert_eq!(req.header("authorization"), Some("Bearer ghp_star"));

    // Without a token every authenticated call returns a typed 401.
    client.set_github_token(None);
    assert!(matches!(client.star_repo("owner", "repo"), Err(KormiError::Http { status: 401, .. })));
    assert_eq!(server.last().header("authorization"), None);
    assert_eq!(server.last().header("content-length"), Some("0"));
    assert!(matches!(client.unstar_repo("owner", "repo"), Err(KormiError::Http { status: 401, .. })));
    assert!(matches!(client.is_repo_starred("owner", "repo"), Err(KormiError::Http { status: 401, .. })));
    assert!(matches!(client.list_own_starred(1, 100), Err(KormiError::Http { status: 401, .. })));

    // Tolerant page parser: wrapped, bare, empty, malformed.
    let parsed = parse_starred_page(&wrapped).unwrap();
    assert_eq!(parsed[0].starred_at.as_deref(), Some("2026-10-12T03:48:30Z"));
    assert_eq!(parsed[0].repo.name, "alpha");
    let parsed = parse_starred_page(&bare).unwrap();
    assert_eq!(parsed[0].starred_at, None);
    assert_eq!(parsed[0].repo.id, 43);
    assert!(parse_starred_page("[]").unwrap().is_empty());
    assert!(matches!(parse_starred_page("not json"), Err(KormiError::Decode(_))));
    assert!(matches!(parse_starred_page("[123]"), Err(KormiError::Decode(_))));
}

// ===========================================================================
// GitHub issues & pull requests
// ===========================================================================

const ISSUES_JSON: &str = r#"[
  {"number": 7, "title": "Crash on start", "state": "open", "user": {"login": "alice", "avatar_url": "https://avatars/a.png"}, "comments": 3, "created_at": "2026-10-01T00:00:00Z", "updated_at": "2026-10-02T00:00:00Z", "html_url": "https://github.com/owner/repo/issues/7", "labels": [{"name": "bug", "color": "d73a4a"}, {"name": "no-color"}, {"name": "null-color", "color": null}], "pull_request": null},
  {"number": 8, "title": "Feature request", "state": "Closed", "user": null, "comments": null, "created_at": null, "updated_at": null, "html_url": null, "labels": null},
  {"number": 9, "title": "A pull request", "state": "open", "user": {"login": "bob", "avatar_url": null}, "comments": 0, "created_at": "2026-10-03T00:00:00Z", "html_url": "https://github.com/owner/repo/pull/9", "labels": [], "pull_request": {"url": "https://api.github.com/repos/owner/repo/pulls/9"}}
]"#;

const PULLS_JSON: &str = r#"[
  {"number": 11, "title": "Open PR", "state": "open", "user": {"login": "carol", "avatar_url": "https://avatars/c.png"}, "comments": 2, "draft": false, "created_at": "2026-10-04T00:00:00Z", "updated_at": "2026-10-05T00:00:00Z", "html_url": "https://github.com/owner/repo/pull/11", "labels": [{"name": "enhancement", "color": "a2eeef"}], "merged_at": null},
  {"number": 12, "title": "Merged PR", "state": "closed", "user": {"login": "dave"}, "comments": 5, "draft": false, "created_at": "2026-09-01T00:00:00Z", "merged_at": "2026-09-02T00:00:00Z", "html_url": "https://github.com/owner/repo/pull/12", "labels": []},
  {"number": 13, "title": "Closed PR", "state": "closed", "user": null, "comments": 0, "draft": true, "created_at": "2026-09-03T00:00:00Z", "merged_at": null, "html_url": "https://github.com/owner/repo/pull/13"}
]"#;

#[test]
fn issues_and_pulls_listing_matches_repo_pages_contract() {
    let mut thirty: Vec<String> = (1..=29)
        .map(|i| format!(r#"{{"number":{i},"title":"Issue {i}","state":"open","pull_request":null}}"#))
        .collect();
    thirty.push(r#"{"number":30,"title":"PR on page 2","state":"open","pull_request":{}}"#.to_string());
    let thirty = format!("[{}]", thirty.join(","));

    let server = MockServer::start(move |req| match (req.method.as_str(), req.path()) {
        ("GET", "/repos/owner/repo/issues") => match req.query("page").as_deref() {
            Some("2") => MockResponse::json(200, &thirty),
            _ => MockResponse::json(200, ISSUES_JSON),
        },
        ("GET", "/repos/owner/repo/pulls") => MockResponse::json(200, PULLS_JSON),
        _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
    });

    let client = KormiClient::with_config(test_config(&closed_local_base(), &server.base())).unwrap();
    client.set_github_token(Some("ghp_pages"));

    // Issues page 1: PR entries are dropped, tolerant defaults applied.
    let page = client.list_issues("owner", "repo", IssueState::Open, 1).unwrap();
    assert!(!page.has_more);
    assert_eq!(page.issues.len(), 2);
    let first = &page.issues[0];
    assert_eq!(first.number, 7);
    assert_eq!(first.title, "Crash on start");
    assert_eq!(first.state, "open");
    assert_eq!(first.user_login, "alice");
    assert_eq!(first.user_avatar_url.as_deref(), Some("https://avatars/a.png"));
    assert_eq!(first.comments, 3);
    assert_eq!(first.created_at, "2026-10-01T00:00:00Z");
    assert_eq!(first.updated_at.as_deref(), Some("2026-10-02T00:00:00Z"));
    assert_eq!(first.html_url, "https://github.com/owner/repo/issues/7");
    assert!(!first.is_pull_request);
    assert_eq!(first.labels.len(), 3);
    assert_eq!(first.labels[0].name, "bug");
    assert_eq!(first.labels[0].color, "d73a4a");
    assert_eq!(first.labels[1].color, "888888", "missing color defaults to 888888");
    assert_eq!(first.labels[2].color, "888888", "null color defaults to 888888");
    let second = &page.issues[1];
    assert_eq!(second.number, 8);
    assert_eq!(second.state, "closed");
    assert!(second.is_closed());
    assert_eq!(second.user_login, "");
    assert_eq!(second.user_avatar_url, None);
    assert_eq!(second.comments, 0);
    assert_eq!(second.created_at, "");
    assert!(second.labels.is_empty());
    let req = server.last();
    assert_eq!(req.method, "GET");
    assert_eq!(req.path(), "/repos/owner/repo/issues");
    assert_eq!(req.query("state").as_deref(), Some("open"));
    assert_eq!(req.query("per_page").as_deref(), Some("30"));
    assert_eq!(req.query("page").as_deref(), Some("1"));
    assert_eq!(req.query("sort").as_deref(), Some("created"));
    assert_eq!(req.query("direction").as_deref(), Some("desc"));
    assert_eq!(req.header("accept"), Some("application/vnd.github+json"));
    assert_eq!(req.header("x-github-api-version"), Some("2022-11-28"));
    assert_eq!(req.header("authorization"), Some("Bearer ghp_pages"));

    // Page 2 has 30 raw entries (29 issues + 1 PR): has_more mirrors the raw page size.
    let page2 = client.list_issues("owner", "repo", IssueState::Closed, 2).unwrap();
    assert!(page2.has_more);
    assert_eq!(page2.issues.len(), 29);
    let req = server.last();
    assert_eq!(req.query("state").as_deref(), Some("closed"));
    assert_eq!(req.query("page").as_deref(), Some("2"));

    match client.list_issues("owner", "missing", IssueState::Open, 1) {
        Err(KormiError::Http { status, .. }) => assert_eq!(status, 404),
        other => panic!("expected Http 404, got {other:?}"),
    }

    // Pull requests: normalized states, labels, draft, params.
    let pulls = client.list_pulls("owner", "repo", IssueState::Closed).unwrap();
    assert_eq!(pulls.len(), 3);
    assert_eq!(pulls[0].number, 11);
    assert_eq!(pulls[0].state, "open");
    assert!(!pulls[0].is_merged());
    assert_eq!(pulls[0].user_login, "carol");
    assert_eq!(pulls[0].user_avatar_url.as_deref(), Some("https://avatars/c.png"));
    assert_eq!(pulls[0].labels[0].color, "a2eeef");
    assert_eq!(pulls[1].number, 12);
    assert_eq!(pulls[1].state, "merged");
    assert!(pulls[1].is_merged());
    assert_eq!(pulls[1].merged_at.as_deref(), Some("2026-09-02T00:00:00Z"));
    assert_eq!(pulls[1].user_login, "dave");
    assert_eq!(pulls[1].user_avatar_url, None);
    assert_eq!(pulls[1].comments, 5);
    assert_eq!(pulls[2].number, 13);
    assert_eq!(pulls[2].state, "closed");
    assert!(!pulls[2].is_merged());
    assert!(pulls[2].is_draft);
    assert_eq!(pulls[2].user_login, "");
    let req = server.last();
    assert_eq!(req.method, "GET");
    assert_eq!(req.path(), "/repos/owner/repo/pulls");
    assert_eq!(req.query("state").as_deref(), Some("closed"));
    assert_eq!(req.query("per_page").as_deref(), Some("30"));
    assert_eq!(req.query("page").as_deref(), Some("1"));
    assert_eq!(req.query("sort").as_deref(), Some("created"));
    assert_eq!(req.query("direction").as_deref(), Some("desc"));
    assert_eq!(req.header("authorization"), Some("Bearer ghp_pages"));

    let pulls_page3 = client.list_pulls_page("owner", "repo", IssueState::Open, 3).unwrap();
    assert_eq!(pulls_page3.len(), 3);
    let req = server.last();
    assert_eq!(req.query("state").as_deref(), Some("open"));
    assert_eq!(req.query("page").as_deref(), Some("3"));

    match client.list_pulls("owner", "missing", IssueState::Open) {
        Err(KormiError::Http { status, .. }) => assert_eq!(status, 404),
        other => panic!("expected Http 404, got {other:?}"),
    }

    assert_eq!(IssueState::default(), IssueState::Open);
    assert_eq!(IssueState::Closed.as_api_value(), "closed");
    assert_eq!(IssueState::from_api_value("CLOSED"), IssueState::Closed);
    assert_eq!(IssueState::from_api_value("open"), IssueState::Open);
    assert_eq!(IssueLabel::default().color, "888888");
}

// ===========================================================================
// Translation providers (mock endpoints through settings overrides)
// ===========================================================================

fn form_params(req: &MockRequest) -> Vec<(String, String)> {
    if req.form_pairs().is_empty() {
        req.query_pairs()
    } else {
        req.form_pairs()
    }
}

#[test]
fn translation_providers_send_upstream_requests_and_parse_responses() {
    let server = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("POST", "/google") => MockResponse::json(
            200,
            r#"[[["你好，世界","Hello, world",null,null,10],["第二行","second line",null,null,10]],null,"en",null,null,null,1.0,[],[[["en"],null,[1.0],["en"]]]]"#,
        ),
        ("POST", "/youdao") => match req.form("q").as_deref() {
            Some("trigger-http") => MockResponse::new(500, b"boom".to_vec()),
            Some("trigger-garbage") => MockResponse::new(200, b"not json".to_vec()),
            Some("trigger-error") => MockResponse::json(200, r#"{"errorCode":"108"}"#),
            _ => MockResponse::json(
                200,
                r#"{"errorCode":"0","translation":["你好","世界"],"l":"en2zh-CHS"}"#,
            ),
        },
        ("POST", "/libre/translate") => match req.form("q").as_deref() {
            Some("trigger-error") => MockResponse::json(200, r#"{"error":"Invalid API key"}"#),
            Some("trigger-http") => MockResponse::json(400, r#"{"error":"Slowdown"}"#),
            Some("trigger-http-plain") => MockResponse::new(502, b"bad gateway".to_vec()),
            Some("trigger-garbage") => MockResponse::new(200, b"not json".to_vec()),
            Some("trigger-missing") => {
                MockResponse::json(200, r#"{"detectedLanguage":{"language":"en"}}"#)
            }
            Some(q) => MockResponse::json(
                200,
                &serde_json::json!({
                    "translatedText": q,
                    "detectedLanguage": {"language": "en", "confidence": 99}
                })
                .to_string(),
            ),
            None => MockResponse::json(400, r#"{"error":"missing q"}"#),
        },
        ("POST", "/deepl") => match req.form("text").as_deref() {
            Some("trigger-http") => MockResponse::json(456, r#"{"message":"Quota exceeded"}"#),
            Some("trigger-empty") => MockResponse::json(200, r#"{"message":"Bad request"}"#),
            Some("trigger-garbage") => MockResponse::new(200, b"not json".to_vec()),
            _ => MockResponse::json(
                200,
                r#"{"translations":[{"detected_source_language":"EN","text":"你好"}]}"#,
            ),
        },
        ("POST", "/microsoft") => {
            let body = req.body.clone();
            let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
            let text = parsed
                .get(0)
                .and_then(|item| item.get("Text"))
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string();
            match text.as_str() {
                "trigger-http" => {
                    MockResponse::json(401, r#"{"error":{"code":"401","message":"Invalid key"}}"#)
                }
                "trigger-object" => MockResponse::json(200, r#"{"error":{"message":"bad"}}"#),
                "trigger-empty" => MockResponse::json(200, "[]"),
                "trigger-garbage" => MockResponse::new(200, b"not json".to_vec()),
                _ => MockResponse::json(
                    200,
                    r#"[{"translations":[{"text":"你好","to":"zh-Hans"}],"detectedLanguage":{"language":"EN","score":1.0}}]"#,
                ),
            }
        }
        _ => MockResponse::json(404, r#"{"error":"not_found"}"#),
    });
    let base = server.base();
    let client = KormiClient::new();

    // ----- Google: keyless form post, segments joined, detected language -----
    let google = TranslationSettings {
        provider: TranslationProvider::Google,
        google_endpoint: Some(format!("{base}/google")),
        ..Default::default()
    };
    assert!(google.is_provider_configured());
    let result = client.translate(&google, "Hello, world\nsecond line", "zh-CN", None).unwrap();
    assert_eq!(result.translated_text, "你好，世界第二行");
    assert_eq!(result.detected_source_language.as_deref(), Some("en"));
    let req = server.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path(), "/google");
    assert!(req
        .header("content-type")
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded")));
    let form = form_params(&req);
    assert!(form.contains(&("client".into(), "gtx".into())));
    assert!(form.contains(&("sl".into(), "auto".into())));
    assert!(form.contains(&("tl".into(), "zh-CN".into())));
    assert!(form.contains(&("dt".into(), "t".into())));
    assert!(form.contains(&("q".into(), "Hello, world\nsecond line".into())));
    // Free `translate_text(client, ...)` returns only the text; explicit source passes through.
    let text = translate_text(&client, &google, "Hello", "ja", Some("en")).unwrap();
    assert_eq!(text, "你好，世界第二行");
    let req = server.last();
    assert!(form_params(&req).contains(&("sl".into(), "en".into())));
    assert!(form_params(&req).contains(&("tl".into(), "ja".into())));

    // ----- Youdao v3: signed form post, newline-joined translation, detected language -----
    let youdao = TranslationSettings {
        provider: TranslationProvider::Youdao,
        youdao_app_key: "yd-key".into(),
        youdao_app_secret: "yd-secret".into(),
        youdao_endpoint: Some(format!("{base}/youdao")),
        ..Default::default()
    };
    let long_text = "Hello world, this is a longer translation text.";
    let result = client.translate(&youdao, long_text, "zh-CN", Some("en")).unwrap();
    assert_eq!(result.translated_text, "你好\n世界");
    assert_eq!(result.detected_source_language.as_deref(), Some("en"));
    let req = server.last();
    let form = form_params(&req);
    let field = |name: &str| {
        form.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| panic!("missing form field {name} in {form:?}"))
    };
    assert_eq!(field("q"), long_text);
    assert_eq!(field("from"), "en");
    assert_eq!(field("to"), "zh-CHS");
    assert_eq!(field("appKey"), "yd-key");
    assert_eq!(field("signType"), "v3");
    let salt = field("salt");
    let curtime = field("curtime");
    assert!(curtime.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(salt.len(), 36);
    // Upstream signInput: first 10 + length + last 10 for strings longer than 20 chars.
    let text_len = long_text.len();
    assert!(text_len > 20);
    let sign_input = format!("{}{}{}", &long_text[..10], text_len, &long_text[text_len - 10..]);
    let expected_sign = hex::encode(Sha256::digest(
        format!("yd-key{sign_input}{salt}{curtime}yd-secret").as_bytes(),
    ));
    assert_eq!(field("sign"), expected_sign);
    assert_eq!(expected_sign.len(), 64);
    assert!(!req.body.contains("yd-secret"), "app secret must never be sent or logged");
    // Short strings are signed verbatim; zh-TW target maps to zh-CHT; auto source stays auto.
    client.translate(&youdao, "short", "zh-TW", None).unwrap();
    let req = server.last();
    let form = form_params(&req);
    let salt = form.iter().find(|(k, _)| k == "salt").unwrap().1.clone();
    let curtime = form.iter().find(|(k, _)| k == "curtime").unwrap().1.clone();
    let expected_short = hex::encode(Sha256::digest(
        format!("yd-keyshort{salt}{curtime}yd-secret").as_bytes(),
    ));
    assert!(form.contains(&("sign".into(), expected_short)));
    assert!(form.contains(&("to".into(), "zh-CHT".into())));
    assert!(form.contains(&("from".into(), "auto".into())));
    // Youdao errors: provider errorCode != 0, HTTP error, non-JSON.
    match client.translate(&youdao, "trigger-error", "zh-CN", None) {
        Err(KormiError::Decode(message)) => assert!(message.contains("Youdao translate error: 108"), "{message}"),
        other => panic!("expected Decode, got {other:?}"),
    }
    match client.translate(&youdao, "trigger-http", "zh-CN", None) {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 500);
            assert!(message.starts_with("Youdao HTTP 500:"), "{message}");
        }
        other => panic!("expected Http 500, got {other:?}"),
    }
    assert!(matches!(
        client.translate(&youdao, "trigger-garbage", "zh-CN", None),
        Err(KormiError::Decode(_))
    ));
    // Unconfigured Youdao fails locally without a request.
    let before = server.count();
    let unconfigured = TranslationSettings {
        provider: TranslationProvider::Youdao,
        ..Default::default()
    };
    assert!(!unconfigured.is_provider_configured());
    match client.translate(&unconfigured, "hello", "zh-CN", None) {
        Err(KormiError::InvalidInput(message)) => assert!(message.contains("Youdao appKey/appSecret not configured")),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!(server.count(), before);

    // ----- LibreTranslate: configurable base URL + /translate, api_key optional -----
    let mut libre = TranslationSettings {
        provider: TranslationProvider::LibreTranslate,
        libre_translate_base_url: format!("{base}/libre/"),
        libre_translate_api_key: "libre-key".into(),
        ..Default::default()
    };
    let result = client.translate(&libre, "Hello", "zh-CN", Some("zh-TW")).unwrap();
    assert_eq!(result.translated_text, "Hello");
    assert_eq!(result.detected_source_language.as_deref(), Some("en"));
    let req = server.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path(), "/libre/translate");
    let form = form_params(&req);
    assert!(form.contains(&("q".into(), "Hello".into())));
    assert!(form.contains(&("source".into(), "zt".into())));
    assert!(form.contains(&("target".into(), "zh".into())));
    assert!(form.contains(&("format".into(), "text".into())));
    assert!(form.contains(&("api_key".into(), "libre-key".into())));
    libre.libre_translate_api_key.clear();
    client.translate_text(&libre, "Hello", "en", None).unwrap();
    let req = server.last();
    let form = form_params(&req);
    assert!(!form.iter().any(|(key, _)| key == "api_key"));
    assert!(form.contains(&("source".into(), "auto".into())));
    // Target "auto" is rejected locally.
    assert!(matches!(
        client.translate(&libre, "Hello", "auto", None),
        Err(KormiError::InvalidInput(_))
    ));

    // Long input is chunked under 2000 chars on paragraph/line boundaries and rejoined with the
    // original separators (echo server returns each chunk unchanged).
    let libre_requests_before = server.requests_to("/libre/translate").len();
    let long_text = format!(
        "{}{}\n{}\n\n{}\n\n{}",
        "A".repeat(700),
        "b".repeat(300),
        "c".repeat(600),
        "D".repeat(1500),
        "tail"
    );
    assert!(long_text.chars().count() > 3_000);
    let result = client.translate(&libre, &long_text, "fr", None).unwrap();
    assert_eq!(result.translated_text, long_text, "line breaks and paragraph breaks survive chunking");
    assert_eq!(result.detected_source_language.as_deref(), Some("en"));
    let sent = server.requests_to("/libre/translate");
    let chunk_requests = &sent[libre_requests_before..];
    assert_eq!(chunk_requests.len(), 2, "long text splits into two chunks under 2000 chars");
    for req in chunk_requests {
        let q = req.form("q").unwrap();
        assert!(!q.is_empty());
        assert!(q.chars().count() <= 2000, "chunk of {} chars exceeds the limit", q.chars().count());
    }
    assert!(chunk_requests[0].form("q").unwrap().contains("\n"));

    // LibreTranslate errors.
    match client.translate(&libre, "trigger-error", "en", None) {
        Err(KormiError::Decode(message)) => assert!(message.contains("LibreTranslate error: Invalid API key"), "{message}"),
        other => panic!("expected Decode, got {other:?}"),
    }
    match client.translate(&libre, "trigger-http", "en", None) {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 400);
            assert_eq!(message, "LibreTranslate HTTP 400: Slowdown");
        }
        other => panic!("expected Http 400, got {other:?}"),
    }
    match client.translate(&libre, "trigger-http-plain", "en", None) {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 502);
            assert_eq!(message, "LibreTranslate HTTP 502: bad gateway");
        }
        other => panic!("expected Http 502, got {other:?}"),
    }
    assert!(matches!(
        client.translate(&libre, "trigger-garbage", "en", None),
        Err(KormiError::Decode(_))
    ));
    match client.translate(&libre, "trigger-missing", "en", None) {
        Err(KormiError::Decode(message)) => assert!(message.contains("missing translatedText"), "{message}"),
        other => panic!("expected Decode, got {other:?}"),
    }

    // ----- DeepL: auth header, form fields, free/pro endpoint choice, detected language -----
    let deepl = TranslationSettings {
        provider: TranslationProvider::DeepL,
        deepl_auth_key: "deepl-key:fx".into(),
        deepl_endpoint: Some(format!("{base}/deepl")),
        ..Default::default()
    };
    let result = client.translate(&deepl, "Hello", "zh-CN", None).unwrap();
    assert_eq!(result.translated_text, "你好");
    assert_eq!(result.detected_source_language.as_deref(), Some("en"));
    let req = server.last();
    assert_eq!(req.path(), "/deepl");
    assert_eq!(req.header("authorization"), Some("DeepL-Auth-Key deepl-key:fx"));
    assert!(req
        .header("content-type")
        .is_some_and(|value| value.starts_with("application/x-www-form-urlencoded")));
    let form = form_params(&req);
    assert!(form.contains(&("text".into(), "Hello".into())));
    assert!(form.contains(&("target_lang".into(), "ZH-HANS".into())));
    assert!(form.contains(&("preserve_formatting".into(), "1".into())));
    assert!(!form.iter().any(|(key, _)| key == "source_lang"));
    client.translate(&deepl, "Hello", "en", Some("en-US")).unwrap();
    let req = server.last();
    let form = form_params(&req);
    assert!(form.contains(&("target_lang".into(), "EN-US".into())));
    assert!(form.contains(&("source_lang".into(), "EN".into())));
    match client.translate(&deepl, "trigger-http", "en", None) {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 456);
            assert_eq!(message, "DeepL HTTP 456: Quota exceeded");
        }
        other => panic!("expected Http 456, got {other:?}"),
    }
    match client.translate(&deepl, "trigger-empty", "en", None) {
        Err(KormiError::Decode(message)) => assert_eq!(message, "DeepL error: Bad request"),
        other => panic!("expected Decode, got {other:?}"),
    }
    assert!(matches!(
        client.translate(&deepl, "trigger-garbage", "en", None),
        Err(KormiError::Decode(_))
    ));
    let before = server.count();
    let unconfigured = TranslationSettings {
        provider: TranslationProvider::DeepL,
        ..Default::default()
    };
    match client.translate(&unconfigured, "hello", "en", None) {
        Err(KormiError::InvalidInput(message)) => assert!(message.contains("DeepL auth key not configured")),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!(server.count(), before);

    // ----- Microsoft: JSON body, subscription headers, region handling -----
    let mut microsoft = TranslationSettings {
        provider: TranslationProvider::Microsoft,
        microsoft_translator_key: "ms-key".into(),
        microsoft_translator_region: "WestEurope".into(),
        microsoft_endpoint: Some(format!("{base}/microsoft")),
        ..Default::default()
    };
    let result = client.translate(&microsoft, "Hello", "zh-CN", None).unwrap();
    assert_eq!(result.translated_text, "你好");
    assert_eq!(result.detected_source_language.as_deref(), Some("en"));
    let req = server.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path(), "/microsoft");
    assert_eq!(req.query("api-version").as_deref(), Some("3.0"));
    assert_eq!(req.query("to").as_deref(), Some("zh-Hans"));
    assert_eq!(req.query("from"), None);
    assert_eq!(req.header("ocp-apim-subscription-key"), Some("ms-key"));
    assert_eq!(req.header("ocp-apim-subscription-region"), Some("westeurope"));
    assert!(req.header("content-type").is_some_and(|value| value.starts_with("application/json")));
    assert_eq!(req.json_body(), serde_json::json!([{"Text": "Hello"}]));
    microsoft.microsoft_translator_region = "global".into();
    client.translate(&microsoft, "Hello", "zh-TW", Some("zh-TW")).unwrap();
    let req = server.last();
    assert_eq!(req.header("ocp-apim-subscription-region"), None, "global region omits the header");
    assert_eq!(req.query("to").as_deref(), Some("zh-Hant"));
    assert_eq!(req.query("from").as_deref(), Some("zh-Hant"));
    match client.translate(&microsoft, "trigger-http", "en", None) {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 401);
            assert_eq!(message, "Microsoft Translator HTTP 401: Invalid key");
        }
        other => panic!("expected Http 401, got {other:?}"),
    }
    match client.translate(&microsoft, "trigger-object", "en", None) {
        Err(KormiError::Decode(message)) => assert_eq!(message, "Microsoft Translator error: bad"),
        other => panic!("expected Decode, got {other:?}"),
    }
    match client.translate(&microsoft, "trigger-empty", "en", None) {
        Err(KormiError::Decode(message)) => assert_eq!(message, "Microsoft Translator response empty"),
        other => panic!("expected Decode, got {other:?}"),
    }
    assert!(matches!(
        client.translate(&microsoft, "trigger-garbage", "en", None),
        Err(KormiError::Decode(_))
    ));
    assert!(!format!("{microsoft:?}").contains("ms-key"));

    // ----- Input validation happens before any request -----
    let before = server.count();
    for (text, target) in [("", "en"), ("   \n\t ", "en"), ("hello", "  ")] {
        let err = translate_text(&client, &libre, text, target, None).unwrap_err();
        assert!(matches!(err, KormiError::InvalidInput(_)), "text={text:?} target={target:?}: {err:?}");
    }
    let oversized = "a".repeat(MAX_TRANSLATION_TEXT_CHARS + 1);
    match translate_text(&client, &libre, &oversized, "en", None) {
        Err(KormiError::InvalidInput(message)) => assert!(message.contains("too long"), "{message}"),
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!(server.count(), before, "rejected input must not reach any provider");
    // Exactly-at-limit input is accepted (DeepL chunks it into 7 requests under its 30k limit).
    let at_limit = "a".repeat(MAX_TRANSLATION_TEXT_CHARS);
    let deepl_requests_before = server.requests_to("/deepl").len();
    let translated = client.translate_text(&deepl, &at_limit, "en", None).unwrap();
    // ceil(200_000 / 30_000) = 7 chunks, each answered with "你好" by the mock server.
    assert_eq!(translated, "你好".repeat(7));
    let deepl_sent = server.requests_to("/deepl");
    let limit_requests = &deepl_sent[deepl_requests_before..];
    assert_eq!(limit_requests.len(), 7);
    assert!(limit_requests
        .iter()
        .all(|req| req.form("text").unwrap().chars().count() <= 30_000));
}
