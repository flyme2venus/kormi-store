//! Mock-server tests for reviews, auth helpers (device flow + PAT validation) and downloads.

mod common;

use std::fs;

use common::*;
use kormi_core::*;
use sha2::{Digest, Sha256};

// ===========================================================================
// reviews
// ===========================================================================

const REVIEW_JSON: &str = r#"{
  "id": "rv_1",
  "rating": 4,
  "text": "Great app",
  "version": "v1.9.4",
  "platform": "windows",
  "appLabel": "Desktop",
  "author": { "id": 583231, "login": "octocat", "avatarUrl": "https://avatars.githubusercontent.com/u/583231?v=4" },
  "createdAt": "2026-10-25T10:00:00Z",
  "updatedAt": "2026-10-25T10:00:00Z",
  "edited": false,
  "score": 3,
  "hidden": false,
  "reply": null
}"#;

const REPLY_JSON: &str = r#"{
  "author": { "id": 9, "login": "maintainer", "avatarUrl": null },
  "text": "Thanks!",
  "createdAt": "2026-10-26T10:00:00Z",
  "updatedAt": "2026-10-26T10:00:00Z"
}"#;

#[test]
fn reviews_public_reads_personal_state_writes_and_moderation() {
    let backend = MockServer::start(|req| {
        let path = req.path();
        match (req.method.as_str(), path) {
            ("GET", "/v1/reviews/repo/acme/app") => MockResponse::json(
                200,
                r#"{
                  "summary": { "average": 4.3, "count": 128, "histogram": { "1": 3, "2": 4, "3": 10, "4": 30, "5": 81 } },
                  "reviews": [{
                    "id": "rv_1", "rating": 5, "text": "Works great.", "version": "v1.9.3", "platform": "android", "appLabel": "Auth",
                    "author": { "id": 583231, "login": "octocat", "avatarUrl": "https://avatars.githubusercontent.com/u/583231?v=4" },
                    "createdAt": "2026-10-25T10:00:00Z", "updatedAt": "2026-10-25T10:00:00Z",
                    "edited": false, "score": 9, "hidden": false, "reply": null
                  }],
                  "page": 1, "hasMore": true
                }"#,
            ),
            ("GET", "/v1/reviews/summaries") => {
                MockResponse::json(200, r#"{"summaries":{"acme/app":{"average":4.3,"count":128}}}"#)
            }
            ("GET", "/v1/reviews/repo/komi-store/komi-store/mine") => MockResponse::json(
                200,
                r#"{
                  "review": null,
                  "votes": { "rv_a": 1, "rv_b": -1 },
                  "canReview": false,
                  "cannotReviewReason": "own_repo",
                  "canReply": true,
                  "isModerator": true
                }"#,
            ),
            ("PUT", "/v1/reviews/repo/komi-store/komi-store") => MockResponse::json(200, REVIEW_JSON),
            ("PUT", "/v1/reviews/repo/acme/app") => MockResponse::json(200, REVIEW_JSON),
            ("DELETE", "/v1/reviews/repo/komi-store/komi-store") => MockResponse::empty(204),
            ("PUT", "/v1/reviews/item/rv_1/vote") => MockResponse::empty(204),
            ("DELETE", "/v1/reviews/item/rv_1/vote") => MockResponse::empty(204),
            ("POST", "/v1/reviews/item/rv_1/report") => MockResponse::empty(202),
            ("PUT", "/v1/reviews/item/rv_1/reply") => MockResponse::json(200, REPLY_JSON),
            ("DELETE", "/v1/reviews/item/rv_1/reply") => MockResponse::empty(204),
            ("GET", "/v1/reviews/moderation/queue") => MockResponse::json(
                200,
                r#"{
                  "items": [{
                    "review": { "id": "rv_1", "rating": 1, "text": "spam", "author": { "id": 5, "login": "spammer" } },
                    "repo": { "host": "codeberg.org", "owner": "acme", "name": "app" },
                    "reportCount": 2,
                    "reports": [ { "reason": "spam", "note": null, "createdAt": "2026-10-25T10:00:00Z" } ],
                    "lastReportedAt": "2026-10-25T10:00:00Z",
                    "hidden": false,
                    "hiddenReason": null
                  }],
                  "page": 2, "hasMore": false
                }"#,
            ),
            ("POST", "/v1/reviews/moderation/item/rv_1/hide") => MockResponse::empty(204),
            ("POST", "/v1/reviews/moderation/item/rv_1/unhide") => MockResponse::empty(204),
            ("POST", "/v1/reviews/moderation/item/rv_1/dismiss") => MockResponse::empty(204),
            ("DELETE", "/v1/reviews/moderation/item/rv_1") => MockResponse::empty(204),
            ("POST", "/v1/reviews/moderation/users/42/ban") => MockResponse::empty(204),
            ("DELETE", "/v1/reviews/moderation/users/42/ban") => MockResponse::empty(204),
            ("GET", _) if path.starts_with("/v1/reviews/repo/") && path.ends_with("/app") => {
                let case = &path["/v1/reviews/repo/".len()..path.len() - "/app".len()];
                match case {
                    "autherr" => MockResponse::json(401, r#"{"error":"auth_invalid"}"#),
                    "authreq" => MockResponse::json(401, r#"{"error":"auth_required"}"#),
                    "empty401" => MockResponse::empty(401),
                    "new" => MockResponse::json(403, r#"{"error":"account_too_new"}"#),
                    "ownrepo" => MockResponse::json(403, r#"{"error":"own_repo"}"#),
                    "ownreview" => MockResponse::json(403, r#"{"error":"own_review"}"#),
                    "banned" => MockResponse::json(403, r#"{"error":"banned"}"#),
                    "maintainer" => MockResponse::json(403, r#"{"error":"not_maintainer"}"#),
                    "moderator" => MockResponse::json(403, r#"{"error":"not_moderator"}"#),
                    "norepo" => MockResponse::json(404, r#"{"error":"repo_not_found"}"#),
                    "noreview" => MockResponse::json(404, r#"{"error":"review_not_found"}"#),
                    "plain404" => MockResponse::new(404, b"<html>404</html>".to_vec()),
                    "empty404" => MockResponse::empty(404),
                    "bad" => MockResponse::json(400, r#"{"error":"invalid_owner"}"#),
                    "long" => MockResponse::json(422, r#"{"error":"text_too_long"}"#),
                    "invalidjson" => MockResponse::json(400, r#"{"error":"invalid_request"}"#),
                    "limited" => MockResponse::json(429, r#"{"error":"rate_limited"}"#).header("Retry-After", "7"),
                    "upstream" => MockResponse::json(502, r#"{"error":"upstream_unavailable"}"#),
                    "server" => MockResponse::json(500, r#"{"error":"boom"}"#),
                    _ => MockResponse::json(404, r#"{"error":"review_not_found"}"#),
                }
            }
            _ => MockResponse::json(404, r#"{"error":"not_found"}"#),
        }
    });
    let cfg = test_config(&backend.base(), &closed_local_base());
    let client = KormiClient::with_config(cfg.clone()).unwrap();
    client.set_github_token(Some("ghp_reviews"));

    // Public page with every optional query param.
    let target = ReviewTarget::new("acme", "app").with_host("https://codeberg.org");
    let page = client.get_reviews(&target, ReviewSort::Top, Some(5), 1, Some(12_345)).unwrap();
    assert_eq!(page.summary.average, Some(4.3));
    assert_eq!(page.summary.count, 128);
    assert_eq!(page.summary.stars(5), 81);
    assert_eq!(page.reviews.len(), 1);
    assert_eq!(page.reviews[0].id, "rv_1");
    assert_eq!(page.reviews[0].app_label.as_deref(), Some("Auth"));
    assert_eq!(page.reviews[0].score, 9);
    assert!(page.has_more);
    assert_eq!(page.page, 1);
    let req = backend.last();
    assert_eq!(
        req.target,
        "/v1/reviews/repo/acme/app?host=codeberg.org&sort=top&rating=5&page=1&limit=20&fresh=12345"
    );
    assert_eq!(req.header("x-github-token"), None, "public reads never send the token");
    let before = backend.count();
    assert!(matches!(
        client.get_reviews(&target, ReviewSort::Top, Some(6), 1, None),
        Err(KormiError::InvalidInput(_))
    ));
    assert_eq!(backend.count(), before, "rating filter validated before any request");

    // Summaries: repeated r params + optional host.
    let summaries = client
        .get_review_summaries(&["acme/app".to_string(), "acme/other".to_string()], Some("codeberg.org"))
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries["acme/app"], RepoRating { average: 4.3, count: 128 });
    let req = backend.last();
    assert_eq!(req.path(), "/v1/reviews/summaries");
    assert_eq!(
        req.query_pairs(),
        vec![
            ("r".to_string(), "acme/app".to_string()),
            ("r".to_string(), "acme/other".to_string()),
            ("host".to_string(), "codeberg.org".to_string()),
        ]
    );
    assert_eq!(req.header("x-github-token"), None);
    let summaries = client
        .get_review_summaries(&["acme/app".to_string()], Some("github.com"))
        .unwrap();
    assert_eq!(summaries.len(), 1);
    let req = backend.last();
    assert_eq!(req.query_pairs(), vec![("r".to_string(), "acme/app".to_string())], "github.com host is omitted");
    let before = backend.count();
    let too_many: Vec<String> = (0..51).map(|i| format!("o/r{i}")).collect();
    assert!(matches!(client.get_review_summaries(&too_many, None), Err(KormiError::InvalidInput(_))));
    assert_eq!(backend.count(), before);

    // Signed-out: authed calls fail locally with AUTH_REQUIRED and send nothing.
    let anon = KormiClient::with_config(cfg.clone()).unwrap();
    let gh_target = ReviewTarget::new("komi-store", "komi-store");
    let before = backend.count();
    for res in [
        anon.get_my_review(&gh_target).map(|_| ()),
        anon.submit_review(&gh_target, &ReviewDraft { rating: 5, ..Default::default() }).map(|_| ()),
        anon.delete_review(&gh_target),
        anon.set_review_vote("rv_1", Some(1)),
        anon.report_review("rv_1", ReportReason::Spam, None),
        anon.reply_to_review("rv_1", "hi").map(|_| ()),
        anon.delete_review_reply("rv_1"),
        anon.get_moderation_queue(ModerationStatus::Reported, 1).map(|_| ()),
        anon.moderate_review("rv_1", ModerationDecision::Hide),
        anon.set_user_banned(42, true),
    ] {
        match res {
            Err(KormiError::Review(f)) => assert_eq!(f.kind, ReviewErrorKind::AuthRequired),
            other => panic!("expected AUTH_REQUIRED, got {other:?}"),
        }
    }
    assert_eq!(backend.count(), before, "authed calls without a token never hit the network");
    assert!(anon.get_reviews(&target, ReviewSort::Newest, None, 1, None).is_ok(), "public reads work signed out");
    backend.clear();

    // Personal state (GET .../mine) with X-GitHub-Token.
    let mine = client.get_my_review(&gh_target).unwrap();
    assert!(mine.review.is_none());
    assert_eq!(mine.votes["rv_a"], 1);
    assert_eq!(mine.votes["rv_b"], -1);
    assert!(!mine.can_review);
    assert_eq!(mine.cannot_review_reason.as_deref(), Some("own_repo"));
    assert!(mine.can_reply && mine.is_moderator);
    let req = backend.last();
    assert_eq!(req.target, "/v1/reviews/repo/komi-store/komi-store/mine");
    assert_eq!(req.header("x-github-token"), Some("ghp_reviews"));

    // Submit / replace review: PUT with camelCase draft, None fields omitted.
    let draft = ReviewDraft {
        rating: 4,
        text: Some("Great app".into()),
        version: Some("v1.9.4".into()),
        platform: Some(ReviewPlatform::Windows.as_str().to_string()),
        app_label: None,
    };
    let review = client.submit_review(&gh_target, &draft).unwrap();
    assert_eq!(review.id, "rv_1");
    assert_eq!(review.app_label.as_deref(), Some("Desktop"));
    let req = backend.last();
    assert_eq!(req.method, "PUT");
    assert_eq!(req.target, "/v1/reviews/repo/komi-store/komi-store");
    assert_eq!(req.header("x-github-token"), Some("ghp_reviews"));
    assert!(req.header("content-type").unwrap().starts_with("application/json"));
    assert_eq!(
        req.json_body(),
        serde_json::json!({"rating":4,"text":"Great app","version":"v1.9.4","platform":"windows"})
    );
    // Forgejo target carries host=... query.
    let forge_target = ReviewTarget::new("acme", "app").with_host("codeberg.org");
    let forge_draft = ReviewDraft {
        rating: 5,
        text: None,
        version: None,
        platform: None,
        app_label: Some("Desktop".into()),
    };
    client.submit_review(&forge_target, &forge_draft).unwrap();
    let req = backend.last();
    assert_eq!(req.target, "/v1/reviews/repo/acme/app?host=codeberg.org");
    assert_eq!(req.json_body(), serde_json::json!({"rating":5,"appLabel":"Desktop"}));

    // Delete own review.
    client.delete_review(&gh_target).unwrap();
    let req = backend.last();
    assert_eq!(req.method, "DELETE");
    assert_eq!(req.target, "/v1/reviews/repo/komi-store/komi-store");
    assert_eq!(req.header("x-github-token"), Some("ghp_reviews"));

    // Votes: PUT {value} and DELETE to take back; invalid values rejected locally.
    client.set_review_vote("rv_1", Some(1)).unwrap();
    let req = backend.last();
    assert_eq!(req.method, "PUT");
    assert_eq!(req.target, "/v1/reviews/item/rv_1/vote");
    assert_eq!(req.json_body(), serde_json::json!({"value":1}));
    assert_eq!(req.header("x-github-token"), Some("ghp_reviews"));
    client.set_review_vote("rv_1", Some(-1)).unwrap();
    assert_eq!(backend.last().json_body(), serde_json::json!({"value":-1}));
    let before = backend.count();
    for bad in [0i8, 2, -2, 127] {
        assert!(matches!(client.set_review_vote("rv_1", Some(bad)), Err(KormiError::InvalidInput(_))));
    }
    assert_eq!(backend.count(), before);
    client.set_review_vote("rv_1", None).unwrap();
    let req = backend.last();
    assert_eq!(req.method, "DELETE");
    assert_eq!(req.target, "/v1/reviews/item/rv_1/vote");

    // Report: blank note omitted, non-blank trimmed.
    client.report_review("rv_1", ReportReason::OffTopic, Some("   ")).unwrap();
    let req = backend.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/v1/reviews/item/rv_1/report");
    assert_eq!(req.json_body(), serde_json::json!({"reason":"off_topic"}));
    client.report_review("rv_1", ReportReason::Spam, Some("  link spam ")).unwrap();
    assert_eq!(backend.last().json_body(), serde_json::json!({"reason":"spam","note":"link spam"}));
    client.report_review("rv_1", ReportReason::Offensive, None).unwrap();
    assert_eq!(backend.last().json_body(), serde_json::json!({"reason":"offensive"}));

    // Reply + delete reply.
    let reply = client.reply_to_review("rv_1", "Thanks!").unwrap();
    assert_eq!(reply.author.login, "maintainer");
    assert_eq!(reply.text, "Thanks!");
    let req = backend.last();
    assert_eq!(req.method, "PUT");
    assert_eq!(req.target, "/v1/reviews/item/rv_1/reply");
    assert_eq!(req.json_body(), serde_json::json!({"text":"Thanks!"}));
    client.delete_review_reply("rv_1").unwrap();
    let req = backend.last();
    assert_eq!(req.method, "DELETE");
    assert_eq!(req.target, "/v1/reviews/item/rv_1/reply");

    // Moderation queue + decisions + bans.
    let queue = client.get_moderation_queue(ModerationStatus::Reported, 2).unwrap();
    assert_eq!(queue.page, 2);
    assert!(!queue.has_more);
    assert_eq!(queue.items.len(), 1);
    assert_eq!(queue.items[0].report_count, 2);
    assert_eq!(queue.items[0].target().host.as_deref(), Some("codeberg.org"));
    let req = backend.last();
    assert_eq!(req.target, "/v1/reviews/moderation/queue?status=reported&page=2");
    assert_eq!(req.header("x-github-token"), Some("ghp_reviews"));
    client.moderate_review("rv_1", ModerationDecision::Hide).unwrap();
    assert_eq!(backend.last().method, "POST");
    assert_eq!(backend.last().target, "/v1/reviews/moderation/item/rv_1/hide");
    client.moderate_review("rv_1", ModerationDecision::Unhide).unwrap();
    assert_eq!(backend.last().target, "/v1/reviews/moderation/item/rv_1/unhide");
    client.moderate_review("rv_1", ModerationDecision::Dismiss).unwrap();
    assert_eq!(backend.last().target, "/v1/reviews/moderation/item/rv_1/dismiss");
    client.moderate_review("rv_1", ModerationDecision::Delete).unwrap();
    assert_eq!(backend.last().method, "DELETE");
    assert_eq!(backend.last().target, "/v1/reviews/moderation/item/rv_1");
    client.set_user_banned(42, true).unwrap();
    assert_eq!(backend.last().method, "POST");
    assert_eq!(backend.last().target, "/v1/reviews/moderation/users/42/ban");
    client.set_user_banned(42, false).unwrap();
    assert_eq!(backend.last().method, "DELETE");
    assert_eq!(backend.last().target, "/v1/reviews/moderation/users/42/ban");

    // Error mapping table from docs/agents/reviews.md.
    let cases: &[(&str, u16, ReviewErrorKind, Option<u64>)] = &[
        ("autherr", 401, ReviewErrorKind::AuthInvalid, None),
        ("authreq", 401, ReviewErrorKind::AuthRequired, None),
        ("empty401", 401, ReviewErrorKind::AuthInvalid, None),
        ("new", 403, ReviewErrorKind::AccountTooNew, None),
        ("ownrepo", 403, ReviewErrorKind::OwnRepo, None),
        ("ownreview", 403, ReviewErrorKind::OwnReview, None),
        ("banned", 403, ReviewErrorKind::Banned, None),
        ("maintainer", 403, ReviewErrorKind::NotMaintainer, None),
        ("moderator", 403, ReviewErrorKind::NotModerator, None),
        ("norepo", 404, ReviewErrorKind::RepoNotFound, None),
        ("noreview", 404, ReviewErrorKind::ReviewNotFound, None),
        ("plain404", 404, ReviewErrorKind::Unavailable, None),
        ("empty404", 404, ReviewErrorKind::Unavailable, None),
        ("bad", 400, ReviewErrorKind::InvalidInput, None),
        ("long", 422, ReviewErrorKind::InvalidInput, None),
        ("invalidjson", 400, ReviewErrorKind::InvalidInput, None),
        ("limited", 429, ReviewErrorKind::RateLimited, Some(7)),
        ("upstream", 502, ReviewErrorKind::Unavailable, None),
        ("server", 500, ReviewErrorKind::Unavailable, None),
    ];
    for (case, _status, expected, retry) in cases {
        let target = ReviewTarget::new(*case, "app");
        match client.get_reviews(&target, ReviewSort::Top, None, 1, None) {
            Err(KormiError::Review(f)) => {
                assert_eq!(f.kind, *expected, "case {case}");
                assert_eq!(f.retry_after_secs, *retry, "case {case}");
            }
            other => panic!("case {case}: expected review error {expected:?}, got {other:?}"),
        }
        let req = backend.last();
        assert_eq!(req.header("x-github-token"), None, "public read {case} stayed anonymous");
    }

    // Backend disabled -> UNAVAILABLE; unreachable backend -> NETWORK.
    let mut disabled_cfg = cfg.clone();
    disabled_cfg.backend_enabled = false;
    let disabled = KormiClient::with_config(disabled_cfg).unwrap();
    disabled.set_github_token(Some("ghp_reviews"));
    match disabled.get_reviews(&target, ReviewSort::Top, None, 1, None) {
        Err(KormiError::Review(f)) => assert_eq!(f.kind, ReviewErrorKind::Unavailable),
        other => panic!("expected UNAVAILABLE, got {other:?}"),
    }
    match disabled.get_my_review(&gh_target) {
        Err(KormiError::Review(f)) => assert_eq!(f.kind, ReviewErrorKind::Unavailable),
        other => panic!("expected UNAVAILABLE, got {other:?}"),
    }
    let offline = KormiClient::with_config(test_config(&closed_local_base(), &closed_local_base())).unwrap();
    offline.set_github_token(Some("ghp_reviews"));
    match offline.get_my_review(&gh_target) {
        Err(KormiError::Review(f)) => assert_eq!(f.kind, ReviewErrorKind::Network),
        other => panic!("expected NETWORK, got {other:?}"),
    }
}

// ===========================================================================
// auth
// ===========================================================================

#[test]
fn device_flow_backend_direct_and_token_validation() {
    let backend = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("POST", "/v1/auth/device/start") => MockResponse::json(200, &fixture("backend_device_start.json")),
        ("POST", "/v1/auth/device/poll") => match req.form("device_code").as_deref() {
            Some("good-code") => MockResponse::json(
                200,
                r#"{"access_token":"gho_device_token","token_type":"bearer","scope":"repo","expires_in":28800,"refresh_token":"ghr_1","refresh_token_expires_in":15811200}"#,
            ),
            Some("pending-code") => {
                MockResponse::json(200, r#"{"error":"authorization_pending","error_description":"Waiting"}"#)
            }
            Some("slow-code") => MockResponse::json(200, r#"{"error":"slow_down"}"#),
            Some("denied-code") => MockResponse::json(200, r#"{"error":"access_denied"}"#),
            Some("expired-code") => MockResponse::json(200, r#"{"error":"expired_token"}"#),
            Some("weird-code") => {
                MockResponse::json(200, r#"{"error":"bad_thing","error_description":"broken"}"#)
            }
            Some("limited-code") => {
                MockResponse::json(429, r#"{"error":"rate_limited"}"#).header("Retry-After", "9")
            }
            Some("broken-code") => MockResponse::json(503, r#"{"error":"upstream_unavailable"}"#),
            Some("garbage-code") => MockResponse::new(200, b"not json".to_vec()),
            _ => MockResponse::json(400, r#"{"error":"invalid_request"}"#),
        },
        _ => MockResponse::json(404, r#"{"error":"not_found"}"#),
    });

    let github = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("POST", "/login/device/code") => MockResponse::json(
            200,
            r#"{"device_code":"dev-direct","user_code":"WXYZ-9876","verification_uri":"https://github.com/login/device","verification_uri_complete":"https://github.com/login/device?user_code=WXYZ-9876","interval":5,"expires_in":900}"#,
        ),
        ("POST", "/login/oauth/access_token") => match req.form("device_code").as_deref() {
            Some("good") => MockResponse::json(
                200,
                r#"{"access_token":"gho_direct","token_type":"bearer","scope":"repo"}"#,
            ),
            Some("pending") => MockResponse::json(
                200,
                r#"{"error":"authorization_pending","error_description":"pending","error_uri":"https://docs.github.com"}"#,
            ),
            Some("expired") => {
                MockResponse::json(400, r#"{"error":"expired_token","error_description":"expired"}"#)
            }
            Some("goaway") => MockResponse::json(500, r#"{"message":"boom"}"#),
            _ => MockResponse::json(400, r#"{"error":"bad_verification_code"}"#),
        },
        ("GET", "/user") => {
            let auth = req.header("authorization").unwrap_or("");
            match auth {
                "Bearer ghp_good" => MockResponse::json(200, r#"{"login":"octocat","id":583231,"name":"The Octocat"}"#)
                    .header("X-OAuth-Scopes", "repo, read:user, gist")
                    .header("X-RateLimit-Limit", "5000")
                    .header("X-RateLimit-Remaining", "4998")
                    .header("X-RateLimit-Reset", "1800000000")
                    .header("X-RateLimit-Resource", "core"),
                "Bearer ghp_bad" => MockResponse::json(401, r#"{"message":"Bad credentials"}"#),
                "Bearer ghp_scope" => MockResponse::json(403, r#"{"message":"Forbidden"}"#),
                "Bearer ghp_teapot" => MockResponse::json(418, r#"{"message":"teapot"}"#),
                "Bearer ghp_down" => MockResponse::json(503, r#"{"message":"unavailable"}"#),
                "Bearer ghp_profile" => MockResponse::json(200, &fixture("github_user.json")),
                _ => MockResponse::json(401, r#"{"message":"Requires authentication"}"#),
            }
        }
        _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
    });

    let cfg = test_config(&backend.base(), &github.base());
    let client = KormiClient::with_config(cfg).unwrap();

    // Backend device start: POST with no body, no token header.
    let start = client.device_start_backend().unwrap();
    assert_eq!(start.device_code, "device-code-placeholder");
    assert_eq!(start.user_code, "ABCD-1234");
    assert_eq!(start.verification_uri, "https://github.com/login/device");
    assert_eq!(start.interval, 5);
    assert_eq!(start.expires_in, 900);
    let req = backend.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/v1/auth/device/start");
    assert_eq!(req.body, "");
    assert_eq!(req.header("x-github-token"), None);

    // Backend poll with form-encoded device_code.
    match client.device_poll_backend("good-code").unwrap() {
        DevicePollOutcome::Success(token) => {
            assert_eq!(token.access_token, "gho_device_token");
            assert_eq!(token.token_type, "bearer");
            assert_eq!(token.scope.as_deref(), Some("repo"));
            assert_eq!(token.expires_in_secs, Some(28800));
            assert_eq!(token.refresh_token.as_deref(), Some("ghr_1"));
            assert_eq!(token.refresh_token_expires_in_secs, Some(15811200));
            assert!(token.saved_at_epoch_ms.is_some());
            assert!(!token.is_expired(now_ms()));
        }
        other => panic!("expected success, got {other:?}"),
    }
    let req = backend.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/v1/auth/device/poll");
    assert_eq!(req.body, "device_code=good-code");
    assert_eq!(
        req.header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert_eq!(client.device_poll_backend("pending-code").unwrap(), DevicePollOutcome::Pending);
    assert_eq!(client.device_poll_backend("slow-code").unwrap(), DevicePollOutcome::SlowDown);
    assert_eq!(client.device_poll_backend("denied-code").unwrap(), DevicePollOutcome::Denied);
    assert_eq!(client.device_poll_backend("expired-code").unwrap(), DevicePollOutcome::Expired);
    match client.device_poll_backend("weird-code").unwrap() {
        DevicePollOutcome::Failed(msg) => assert_eq!(msg, "bad_thing: broken"),
        other => panic!("expected failure, got {other:?}"),
    }
    match client.device_poll_backend("limited-code") {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.source, RateLimitSource::Backend);
            assert_eq!(info.retry_after_secs, Some(9));
            assert_eq!(info.error_code.as_deref(), Some("rate_limited"));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    match client.device_poll_backend("broken-code") {
        Err(KormiError::Http { status: 503, .. }) => {}
        other => panic!("expected Http 503, got {other:?}"),
    }
    assert!(matches!(client.device_poll_backend("garbage-code"), Err(KormiError::Decode(_))));

    // Direct GitHub device flow.
    let direct = client.device_start_direct("test-client").unwrap();
    assert_eq!(direct.device_code, "dev-direct");
    assert_eq!(direct.verification_uri_complete.as_deref(), Some("https://github.com/login/device?user_code=WXYZ-9876"));
    let req = github.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.target, "/login/device/code");
    assert_eq!(req.form("client_id").as_deref(), Some("test-client"));
    assert_eq!(req.form("scope").as_deref(), Some("repo"));
    assert_eq!(req.header("accept"), Some("application/json"));
    assert_eq!(req.header("content-type"), Some("application/x-www-form-urlencoded"));

    match client.device_poll_direct("test-client", "good").unwrap() {
        DevicePollOutcome::Success(t) => {
            assert_eq!(t.access_token, "gho_direct");
            assert_eq!(t.scope.as_deref(), Some("repo"));
            assert_eq!(t.token_type, "bearer");
        }
        other => panic!("expected success, got {other:?}"),
    }
    let req = github.last();
    assert_eq!(req.target, "/login/oauth/access_token");
    assert_eq!(req.form("client_id").as_deref(), Some("test-client"));
    assert_eq!(req.form("device_code").as_deref(), Some("good"));
    assert_eq!(
        req.form("grant_type").as_deref(),
        Some("urn:ietf:params:oauth:grant-type:device_code")
    );
    assert_eq!(client.device_poll_direct("test-client", "pending").unwrap(), DevicePollOutcome::Pending);
    assert_eq!(client.device_poll_direct("test-client", "expired").unwrap(), DevicePollOutcome::Expired);
    match client.device_poll_direct("test-client", "goaway") {
        Err(KormiError::Http { status: 500, .. }) => {}
        other => panic!("expected Http 500, got {other:?}"),
    }
    match client.device_poll_direct("test-client", "other").unwrap() {
        DevicePollOutcome::Failed(msg) => assert_eq!(msg, "bad_verification_code"),
        other => panic!("expected failure, got {other:?}"),
    }

    // PAT validation: GET /user with the given token.
    match client.validate_token("  Bearer ghp_good  ") {
        PatValidation::Valid { login, scopes, rate_limit_remaining } => {
            assert_eq!(login.as_deref(), Some("octocat"));
            assert_eq!(scopes, vec!["repo", "read:user", "gist"]);
            assert_eq!(rate_limit_remaining, Some(4998));
        }
        other => panic!("expected valid, got {other:?}"),
    }
    let req = github.last();
    assert_eq!(req.method, "GET");
    assert_eq!(req.target, "/user");
    assert_eq!(req.header("authorization"), Some("Bearer ghp_good"));
    assert_eq!(req.header("accept"), Some("application/vnd.github+json"));
    assert_eq!(req.header("x-github-api-version"), Some("2022-11-28"));
    assert_eq!(client.validate_token("ghp_bad"), PatValidation::Rejected(PatRejectedKind::BadCredentials));
    assert_eq!(client.validate_token("ghp_scope"), PatValidation::Rejected(PatRejectedKind::InsufficientScope));
    assert_eq!(client.validate_token("ghp_teapot"), PatValidation::Rejected(PatRejectedKind::Other(418)));
    match client.validate_token("ghp_down") {
        PatValidation::Unreachable(msg) => assert!(msg.contains("503"), "msg: {msg}"),
        other => panic!("expected unreachable, got {other:?}"),
    }
    // Empty token is rejected without a request.
    let before = github.count();
    assert_eq!(client.validate_token("   "), PatValidation::Rejected(PatRejectedKind::BadCredentials));
    assert_eq!(github.count(), before);
    // Network failure -> Unreachable.
    let offline = KormiClient::with_config(test_config(&closed_local_base(), &closed_local_base())).unwrap();
    assert!(matches!(offline.validate_token("ghp_good"), PatValidation::Unreachable(_)));

    // Authenticated profile fetch with the stored token; missing token sends no Authorization.
    client.set_github_token(Some("ghp_profile"));
    let me = client.fetch_authenticated_user().unwrap();
    assert_eq!(me.login, "komi-store");
    assert_eq!(me.name.as_deref(), Some("Komi Store Foundation"));
    assert_eq!(github.last().header("authorization"), Some("Bearer ghp_profile"));
    client.set_github_token(None);
    assert!(matches!(client.fetch_authenticated_user(), Err(KormiError::Http { status: 401, .. })));
    assert_eq!(github.last().header("authorization"), None);
}

// ===========================================================================
// downloads
// ===========================================================================

fn pattern_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

#[test]
fn download_streams_with_progress_digest_verification_and_host_tokens() {
    let payload = pattern_bytes(256 * 1024 + 77);
    let payload_hex = sha256_hex(&payload);
    let body_for_server = payload.clone();

    let server = MockServer::start(move |req| match (req.method.as_str(), req.path()) {
        ("GET", "/asset.bin") | ("GET", "/bad.bin") | ("GET", "/no-digest.bin") => {
            MockResponse::new(200, body_for_server.clone())
        }
        ("GET", "/small.bin") => MockResponse::new(200, b"0123456789".to_vec()),
        ("GET", "/missing.bin") => MockResponse::json(404, r#"{"message":"Not Found"}"#),
        ("GET", "/flaky.bin") => MockResponse::json(500, r#"{"message":"boom"}"#),
        ("GET", "/protected.bin") => {
            if req.header("authorization") == Some("token local-pat") {
                MockResponse::new(200, b"secret-bytes".to_vec())
            } else {
                MockResponse::json(401, r#"{"message":"Requires authentication"}"#)
            }
        }
        _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
    });
    let url = format!("{}/asset.bin", server.base());
    let root = temp_root("downloads");
    let client = KormiClient::new();

    // 1. Good download with expected sha256:<hex>, progress and parent directory creation.
    let dest = root.join("nested").join("dir").join("komi.msi");
    let mut progress = Vec::new();
    let outcome = client
        .download_asset(&url, &dest, Some(&format!("sha256:{payload_hex}")), |p| progress.push(p))
        .unwrap();
    assert_eq!(outcome.path, dest);
    assert_eq!(outcome.bytes, payload.len() as u64);
    assert_eq!(outcome.sha256, payload_hex);
    assert!(outcome.digest_verified);
    assert_eq!(fs::read(&dest).unwrap(), payload);
    assert_eq!(progress.first().unwrap().downloaded, 0);
    assert_eq!(progress.first().unwrap().total, Some(payload.len() as u64));
    assert_eq!(progress.last().unwrap().downloaded, payload.len() as u64);
    assert_eq!(progress.last().unwrap().total, Some(payload.len() as u64));
    assert!(progress.windows(2).all(|w| w[0].downloaded <= w[1].downloaded));
    assert!(progress.len() >= 2, "progress callbacks fired");
    // Only the final file remains (no temp `.part` files).
    let names: Vec<String> = fs::read_dir(dest.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["komi.msi".to_string()]);

    // 2. Uppercase `SHA256:` and bare hex digests are accepted; no digest -> unverified.
    let dest_upper = root.join("upper.msi");
    let outcome = client
        .download_asset(&url, &dest_upper, Some(&format!("SHA256:{}", payload_hex.to_uppercase())), |_| {})
        .unwrap();
    assert!(outcome.digest_verified);
    assert_eq!(outcome.sha256, payload_hex);
    let dest_bare = root.join("bare.msi");
    let outcome = client
        .download_asset(&url, &dest_bare, Some(&payload_hex), |_| {})
        .unwrap();
    assert!(outcome.digest_verified);
    let dest_none = root.join("none.msi");
    let outcome = client.download_asset(&url, &dest_none, None, |_| {}).unwrap();
    assert!(!outcome.digest_verified);
    assert_eq!(outcome.sha256, payload_hex);
    assert_eq!(fs::read(&dest_none).unwrap(), payload);

    // 3. Digest mismatch: error carries both digests, existing destination is untouched, temp removed.
    let dest_existing = root.join("existing.msi");
    fs::write(&dest_existing, b"keep me").unwrap();
    let wrong = "0".repeat(64);
    match client.download_asset(&format!("{}/bad.bin", server.base()), &dest_existing, Some(&wrong), |_| {}) {
        Err(KormiError::DigestMismatch { expected, actual }) => {
            assert_eq!(expected, wrong);
            assert_eq!(actual, payload_hex);
        }
        other => panic!("expected digest mismatch, got {other:?}"),
    }
    assert_eq!(fs::read(&dest_existing).unwrap(), b"keep me");
    let leftovers: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".part"))
        .collect();
    assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");

    // 4. Invalid digest is rejected before any request.
    let before = server.count();
    let dest_invalid = root.join("invalid.msi");
    assert!(matches!(
        client.download_asset(&url, &dest_invalid, Some("md5:abc"), |_| {}),
        Err(KormiError::InvalidInput(_))
    ));
    assert_eq!(server.count(), before);
    assert!(!dest_invalid.exists());

    // 5. HTTP errors surface cleanly and create no destination file.
    let dest_missing = root.join("missing.msi");
    match client.download_asset(&format!("{}/missing.bin", server.base()), &dest_missing, None, |_| {}) {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 404);
            assert_eq!(message, "Not Found");
        }
        other => panic!("expected Http 404, got {other:?}"),
    }
    assert!(!dest_missing.exists());
    let dest_flaky = root.join("flaky.msi");
    match client.download_asset(&format!("{}/flaky.bin", server.base()), &dest_flaky, None, |_| {}) {
        Err(KormiError::Http { status: 500, .. }) => {}
        other => panic!("expected Http 500, got {other:?}"),
    }
    assert!(!dest_flaky.exists());

    // 6. Tokens: GitHub tokens are never attached to non-GitHub hosts; host tokens are.
    let protected_url = format!("{}/protected.bin", server.base());
    let dest_protected = root.join("protected.bin");
    client.set_github_token(Some("ghp_should_not_leak"));
    match client.download_asset(&protected_url, &dest_protected, None, |_| {}) {
        Err(KormiError::Http { status: 401, .. }) => {}
        other => panic!("expected 401 without host token, got {other:?}"),
    }
    assert_eq!(server.last().header("authorization"), None, "GitHub token must not leak to other hosts");
    client.set_host_token("127.0.0.1", Some("local-pat"));
    let outcome = client.download_asset(&protected_url, &dest_protected, None, |_| {}).unwrap();
    assert_eq!(outcome.bytes, 12);
    assert_eq!(fs::read(&dest_protected).unwrap(), b"secret-bytes");
    assert_eq!(server.last().header("authorization"), Some("token local-pat"));
    assert!(!server.last().target.is_empty());
    // A host token saved with an explicit port (custom forge hosts allow `host:port`) is
    // attached on downloads too, even though `url_host` strips the port.
    client.set_host_token("127.0.0.1", None);
    client.set_host_token(&server.host_port(), Some("local-pat"));
    let outcome = client.download_asset(&protected_url, &dest_protected, None, |_| {}).unwrap();
    assert_eq!(outcome.bytes, 12);
    assert_eq!(server.last().header("authorization"), Some("token local-pat"));
    client.set_host_token(&server.host_port(), None);

    // 7. Small single-chunk transfer still reports progress and total.
    let mut small_progress = Vec::new();
    let dest_small = root.join("small.bin");
    let outcome = client
        .download_asset(&format!("{}/small.bin", server.base()), &dest_small, None, |p| small_progress.push(p))
        .unwrap();
    assert_eq!(outcome.bytes, 10);
    assert_eq!(small_progress.first().unwrap().total, Some(10));
    assert_eq!(small_progress.last().unwrap().downloaded, 10);

    // 8. Unsupported URL scheme rejected without I/O.
    assert!(matches!(
        client.download_asset("file:///etc/passwd", &root.join("nope"), None, |_| {}),
        Err(KormiError::InvalidInput(_))
    ));

    // 9. Free-function wrappers use a default client.
    let dest_free = root.join("free.bin");
    let outcome = download_to_file(&url, &dest_free, |_| {}).unwrap();
    assert!(!outcome.digest_verified);
    assert_eq!(outcome.sha256, payload_hex);
    assert_eq!(fs::read(&dest_free).unwrap(), payload);
    let dest_free_digest = root.join("free-digest.bin");
    let outcome = download_to_file_with_digest(&url, &dest_free_digest, Some(&format!("sha256:{payload_hex}")), |_| {}).unwrap();
    assert!(outcome.digest_verified);
    assert!(matches!(
        download_to_file_with_digest(&format!("{}/bad.bin", server.base()), &root.join("free-bad.bin"), Some(&wrong), |_| {}),
        Err(KormiError::DigestMismatch { .. })
    ));
    assert!(!root.join("free-bad.bin").exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn download_cancellation_stops_early_and_removes_the_partial_file() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    // 4 MiB so the client needs many 64 KiB reads; the progress callback flips the cancel flag
    // after the first chunk arrives.
    let payload = pattern_bytes(4 * 1024 * 1024);
    let server = MockServer::start(move |_| MockResponse::new(200, payload.clone()));
    let url = format!("{}/big.bin", server.base());
    let root = temp_root("download-cancel");
    let dest = root.join("big.msi");
    let client = KormiClient::new();

    // Already-cancelled flag: rejected before touching the network or creating files.
    let pre = Arc::new(AtomicBool::new(true));
    let before = server.count();
    assert!(client
        .download_asset_with_mirror_cancellable(
            &url,
            &dest,
            None,
            &MirrorSettings::default(),
            Some(Arc::clone(&pre)),
            |_| {}
        )
        .is_err());
    assert_eq!(server.count(), before, "no request once cancellation is requested");
    assert!(!dest.exists());

    // Cancel from the progress callback: stops mid-stream, leaves no destination or `.part`.
    let cancel = Arc::new(AtomicBool::new(false));
    let seen = cancel.clone();
    let mut last_downloaded = 0u64;
    let result = client.download_asset_with_mirror_cancellable(
        &url,
        &dest,
        None,
        &MirrorSettings::default(),
        Some(cancel),
        |p| {
            last_downloaded = p.downloaded;
            if p.downloaded > 0 {
                seen.store(true, Ordering::Relaxed);
            }
        },
    );
    assert!(result.is_err(), "cancelled download must fail: {result:?}");
    assert!(last_downloaded > 0 && last_downloaded < 4 * 1024 * 1024, "stopped early: {last_downloaded}");
    assert!(!dest.exists(), "destination must not be created");
    let leftovers: Vec<String> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(leftovers.is_empty(), "temp files left behind: {leftovers:?}");

    let _ = fs::remove_dir_all(&root);
}
