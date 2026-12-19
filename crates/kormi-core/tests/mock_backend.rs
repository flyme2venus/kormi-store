//! Mock-server tests for backend discovery, search fallback, rate limits, repo/release/readme
//! lookups and Forgejo reads. No external network is used.

mod common;

use common::*;
use kormi_core::*;

#[test]
fn backend_reads_send_expected_paths_queries_and_headers() {
    let backend = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("GET", "/v1/search/explore") => MockResponse::json(200, &fixture("backend_explore.json")),
        ("GET", "/v1/feed") => MockResponse::json(200, &fixture("backend_feed.json"))
            .header("X-RateLimit-Limit", "60")
            .header("X-RateLimit-Remaining", "7")
            .header("X-RateLimit-Reset", "1700000000")
            .header("X-RateLimit-Resource", "feed"),
        ("GET", "/v1/search") => MockResponse::json(200, &fixture("backend_search.json")),
        ("GET", "/v1/repo/komi-store/komi-store") => MockResponse::json(200, &fixture("backend_repo.json")),
        ("GET", "/v1/announcements") => MockResponse::json(200, &fixture("backend_announcements.json")),
        ("GET", "/v1/categories/trending/windows") => MockResponse::json(200, &fixture("backend_category.json")),
        _ => MockResponse::json(404, r#"{"error":"not_found"}"#),
    });
    let cfg = test_config(&backend.base(), &closed_local_base());
    let client = KormiClient::with_config(cfg).unwrap();
    client.set_github_token(Some("  ghp_test_token  "));

    // Explore: GET /v1/search/explore?q=&platform=&page= with X-GitHub-Token.
    let explore = client.explore("komi", DiscoveryPlatform::Windows, 2).unwrap();
    assert_eq!(explore.page, 1);
    assert!(explore.has_more);
    assert_eq!(explore.repos.len(), 3);
    assert_eq!(explore.repos[0].full_name, "komi-store/komi-store");
    assert!(explore.repos[0].source_host.is_none());

    // Feed: GET /v1/feed?platform=&page=&limit=20, never sends the user token.
    let feed = client.get_feed(DiscoveryPlatform::Windows, 1).unwrap();
    assert_eq!(feed.page, 1);
    assert!(feed.has_more);
    assert_eq!(feed.rotation, "2026-12-19");
    assert_eq!(feed.items.len(), 3);
    assert!(feed.generated_at.is_some());
    assert!(matches!(
        client.get_feed(DiscoveryPlatform::Ios, 1),
        Err(KormiError::InvalidInput(_))
    ));

    // Backend search: q, limit, offset, platform, sort.
    let req = SearchRequest {
        query: "komi".into(),
        platform: DiscoveryPlatform::Windows,
        sort: SortBy::MostStars,
        page: 2,
        page_size: 20,
        ..SearchRequest::default()
    };
    let result = client.search(&req).unwrap();
    assert_eq!(result.origin, SearchOrigin::Backend);
    assert_eq!(result.items.len(), 4);
    assert_eq!(result.total_count, Some(4));
    assert!(!result.has_more, "offset 20 + 4 fetched is beyond totalHits 4");
    assert_eq!(result.passthrough_attempted, Some(true));
    assert_eq!(result.page, 2);

    // Backend repo lookup uses /v1/repo/{owner}/{name}.
    let repo = client.get_repo("komi-store", "komi-store", None).unwrap();
    assert_eq!(repo.full_name, "komi-store/komi-store");
    assert!(!repo.from_github_direct);

    // Announcements.
    let ann = client.get_announcements().unwrap();
    assert_eq!(ann.items.len(), 1);
    assert_eq!(ann.items[0].id, "komi-store-volunteer-job");

    // Category list.
    let category = client.get_category(HomeCategory::Trending, DiscoveryPlatform::Windows).unwrap();
    assert!(category.len() > 5);
    assert!(category.iter().all(|r| r.available_platforms.contains(&DiscoveryPlatform::Windows)));

    let requests = backend.requests();
    assert_eq!(requests.len(), 6, "requests: {requests:#?}");

    let explore_req = backend.requests_to("/v1/search/explore").remove(0);
    assert_eq!(explore_req.target, "/v1/search/explore?q=komi&platform=windows&page=2");
    assert_eq!(explore_req.header("x-github-token"), Some("ghp_test_token"));
    assert_eq!(explore_req.header("accept"), Some("application/json"));
    assert_eq!(explore_req.header("user-agent").unwrap(), "Kormi-Store/0.1 (kormi-store)");

    let feed_req = backend.requests_to("/v1/feed").remove(0);
    assert_eq!(feed_req.target, "/v1/feed?platform=windows&page=1&limit=20");
    assert_eq!(feed_req.header("x-github-token"), None, "feed is public");

    let search_req = backend.requests_to("/v1/search").remove(0);
    let pairs = search_req.query_pairs();
    assert!(pairs.contains(&("q".into(), "komi".into())));
    assert!(pairs.contains(&("platform".into(), "windows".into())));
    assert!(pairs.contains(&("sort".into(), "stars".into())));
    assert!(pairs.contains(&("limit".into(), "20".into())));
    assert!(pairs.contains(&("offset".into(), "20".into())));
    assert_eq!(search_req.header("x-github-token"), Some("ghp_test_token"));

    let repo_req = backend.requests_to("/v1/repo/komi-store/komi-store").remove(0);
    assert_eq!(repo_req.header("x-github-token"), Some("ghp_test_token"));

    let ann_req = backend.requests_to("/v1/announcements").remove(0);
    assert_eq!(ann_req.header("x-github-token"), None);

    let cat_req = backend.requests_to("/v1/categories/trending/windows").remove(0);
    assert_eq!(cat_req.header("x-github-token"), None);

    // Rate-limit readings from the feed response stay exposed.
    let info = client.last_rate_limit().unwrap();
    assert_eq!(info.source, RateLimitSource::Backend);
    assert_eq!(info.limit, Some(60));
    assert_eq!(info.remaining, Some(7));
    assert_eq!(info.reset_epoch_secs, Some(1_700_000_000));
    assert_eq!(info.resource.as_deref(), Some("feed"));
    client.clear_rate_limit();
    assert!(client.last_rate_limit().is_none());
}

#[test]
fn search_backend_params_for_each_sort_and_offset() {
    let backend = MockServer::start(|_req| MockResponse::json(200, &fixture("backend_search.json")));
    let cfg = test_config(&backend.base(), &closed_local_base());
    let client = KormiClient::with_config(cfg).unwrap();

    let cases = [
        (SortBy::MostStars, Some("stars")),
        (SortBy::BestMatch, Some("relevance")),
        (SortBy::RecentlyUpdated, Some("updated")),
        (SortBy::RecentlyReleased, Some("releases")),
        (SortBy::MostForks, None),
    ];
    for (sort, expected) in cases {
        backend.clear();
        let req = SearchRequest {
            query: "komi".into(),
            platform: DiscoveryPlatform::All,
            sort,
            page: 3,
            page_size: 30,
            ..SearchRequest::default()
        };
        let outcome = client.search(&req);
        if sort == SortBy::MostForks {
            // Backend skipped; GitHub is unreachable in this config -> network error, no backend call.
            assert!(backend.count() == 0, "MostForks must skip the backend");
            assert!(matches!(outcome, Err(KormiError::Network(_))));
        } else {
            let result = outcome.unwrap();
            assert_eq!(result.origin, SearchOrigin::Backend);
            let r = backend.last();
            assert_eq!(r.query("q").as_deref(), Some("komi"));
            assert_eq!(r.query("sort").as_deref(), expected);
            assert_eq!(r.query("limit").as_deref(), Some("30"));
            assert_eq!(r.query("offset").as_deref(), Some("60"));
            assert_eq!(r.query("platform"), None, "All sends no platform");
        }
    }
}

#[test]
fn search_falls_back_to_github_on_5xx_transport_or_disabled_backend() {
    let backend = MockServer::start(|_req| {
        MockResponse::json(503, r#"{"error":"upstream_unavailable"}"#)
    });
    let github = MockServer::start(|req| match req.path() {
        "/search/repositories" => MockResponse::json(200, &fixture("github_search.json")),
        _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
    });
    let cfg = test_config(&backend.base(), &github.base());
    let client = KormiClient::with_config(cfg).unwrap();
    client.set_github_token(Some("ghp_test_token"));

    let req = SearchRequest {
        query: "  komi \"store\"  ".into(),
        platform: DiscoveryPlatform::All,
        sort: SortBy::MostStars,
        order: SortOrder::Descending,
        language: Some("Kotlin".into()),
        page: 1,
        page_size: 20,
        source: SearchSource::GitHub,
    };
    let result = client.search(&req).unwrap();
    assert_eq!(result.origin, SearchOrigin::GitHub);
    assert_eq!(result.items.len(), 2);
    let total = result.total_count.unwrap();
    assert!(total >= 2, "total comes from GitHub total_count");
    assert_eq!(result.has_more, 100 < total);
    assert_eq!(backend.count(), 1, "backend was tried first");
    let gh = github.last();
    assert_eq!(gh.method, "GET");
    assert_eq!(gh.path(), "/search/repositories");
    assert_eq!(
        gh.query("q").as_deref(),
        Some("\"komi store\" in:name,description archived:false fork:true language:Kotlin")
    );
    assert_eq!(gh.query("per_page").as_deref(), Some("100"));
    assert_eq!(gh.query("page").as_deref(), Some("1"));
    assert_eq!(gh.query("sort").as_deref(), Some("stars"));
    assert_eq!(gh.query("order").as_deref(), Some("desc"));
    assert_eq!(gh.header("authorization"), Some("Bearer ghp_test_token"));
    assert_eq!(gh.header("accept"), Some("application/vnd.github+json"));
    assert_eq!(gh.header("x-github-api-version"), Some("2022-11-28"));

    // Transport failure (closed port) falls back too.
    backend.clear();
    github.clear();
    let cfg = test_config(&closed_local_base(), &github.base());
    let client = KormiClient::with_config(cfg).unwrap();
    let result = client.search(&SearchRequest::for_query("komi")).unwrap();
    assert_eq!(result.origin, SearchOrigin::GitHub);
    // No language qualifier, best-match has no sort/order param.
    let gh = github.last();
    assert_eq!(
        gh.query("q").as_deref(),
        Some("\"komi\" in:name,description archived:false fork:true")
    );
    assert_eq!(gh.query("sort"), None);
    assert_eq!(gh.query("order"), None);
    assert_eq!(gh.header("authorization"), None, "signed out");

    // Backend disabled: straight to GitHub.
    github.clear();
    let mut cfg = test_config(&backend.base(), &github.base());
    cfg.backend_enabled = false;
    let client = KormiClient::with_config(cfg).unwrap();
    let result = client.search(&SearchRequest::for_query("komi")).unwrap();
    assert_eq!(result.origin, SearchOrigin::GitHub);
    assert_eq!(backend.count(), 0);

    // Blank query skips the backend and searches popular installer repos on GitHub.
    backend.clear();
    github.clear();
    let cfg = test_config(&backend.base(), &github.base());
    let client = KormiClient::with_config(cfg).unwrap();
    let req = SearchRequest {
        query: "   ".into(),
        sort: SortBy::MostForks,
        order: SortOrder::Ascending,
        ..SearchRequest::default()
    };
    let result = client.search(&req).unwrap();
    assert_eq!(result.origin, SearchOrigin::GitHub);
    assert_eq!(backend.count(), 0);
    let gh = github.last();
    assert_eq!(gh.query("q").as_deref(), Some("stars:>100 in:name,description archived:false fork:true"));
    assert_eq!(gh.query("sort").as_deref(), Some("forks"));
    assert_eq!(gh.query("order").as_deref(), Some("asc"));

    // iOS sorts and non-most-forks skip the backend as upstream does.
    for (platform, sort, expect_sort) in [
        (DiscoveryPlatform::Ios, SortBy::BestMatch, None),
        (DiscoveryPlatform::Windows, SortBy::MostForks, Some("forks")),
    ] {
        backend.clear();
        github.clear();
        let cfg = test_config(&backend.base(), &github.base());
        let client = KormiClient::with_config(cfg).unwrap();
        let req = SearchRequest {
            query: "komi".into(),
            platform,
            sort,
            ..SearchRequest::default()
        };
        let result = client.search(&req).unwrap();
        assert_eq!(result.origin, SearchOrigin::GitHub);
        assert_eq!(backend.count(), 0);
        assert_eq!(github.last().query("sort").as_deref(), expect_sort);
        if expect_sort.is_none() {
            assert_eq!(github.last().query("platform"), None, "GitHub search has no platform param");
        }
    }
}

#[test]
fn search_4xx_falls_back_only_when_signed_in() {
    let backend = MockServer::start(|req| {
        if req.path() == "/v1/search" {
            MockResponse::json(404, r#"{"error":"repo_not_found","message":"nope"}"#)
        } else if req.path() == "/v1/repo/o/n" {
            MockResponse::json(404, r#"{"error":"repo_not_found"}"#)
        } else {
            MockResponse::json(404, r#"{"error":"not_found"}"#)
        }
    });
    let github = MockServer::start(|_req| MockResponse::json(404, r#"{"message":"Not Found"}"#));
    let cfg = test_config(&backend.base(), &github.base());

    // Signed out: 404 from backend is returned, no GitHub fallback.
    let client = KormiClient::with_config(cfg.clone()).unwrap();
    match client.search(&SearchRequest::for_query("komi")) {
        Err(KormiError::Http { status, code, message, .. }) => {
            assert_eq!(status, 404);
            assert_eq!(code.as_deref(), Some("repo_not_found"));
            assert_eq!(message, "nope");
        }
        other => panic!("expected Http 404, got {other:?}"),
    }
    assert_eq!(backend.count(), 1);
    assert_eq!(github.count(), 0);
    match client.get_repo("o", "n", None) {
        Err(KormiError::Http { status, code, .. }) => {
            assert_eq!(status, 404);
            assert_eq!(code.as_deref(), Some("repo_not_found"));
        }
        other => panic!("expected Http 404, got {other:?}"),
    }
    assert_eq!(github.count(), 0);

    // Signed in: 401/403/404 from the backend fall back to GitHub.
    let client = KormiClient::with_config(cfg).unwrap();
    client.set_github_token(Some("ghp_signed_in"));
    match client.get_repo("o", "n", None) {
        Err(KormiError::Http { status, message, code, .. }) => {
            assert_eq!(status, 404);
            assert_eq!(message, "Not Found");
            assert_eq!(code, None);
        }
        other => panic!("expected GitHub Http 404, got {other:?}"),
    }
    assert_eq!(github.count(), 1);
    assert_eq!(github.last().header("authorization"), Some("Bearer ghp_signed_in"));

    // 400 is never fallback-eligible, even signed in.
    github.clear();
    backend.clear();
    let backend400 = MockServer::start(|_req| MockResponse::json(400, r#"{"error":"invalid_request"}"#));
    let cfg = test_config(&backend400.base(), &github.base());
    let client = KormiClient::with_config(cfg).unwrap();
    client.set_github_token(Some("ghp_signed_in"));
    assert!(matches!(
        client.search(&SearchRequest::for_query("x")),
        Err(KormiError::Http { status: 400, code: Some(ref c), .. }) if c == "invalid_request"
    ));
    assert_eq!(github.count(), 0);
}

#[test]
fn backend_429_never_falls_back_and_exposes_retry_info() {
    let backend = MockServer::start(|req| {
        if req.query("q").as_deref() == Some("no-body") {
            MockResponse::json(429, "").header("Retry-After", "12")
        } else {
            MockResponse::json(429, r#"{"error":"rate_limited","retry_after":45}"#)
                .header("Retry-After", "30")
                .header("X-RateLimit-Limit", "120")
                .header("X-RateLimit-Remaining", "0")
                .header("X-RateLimit-Reset", "1700000100")
        }
    });
    let github = MockServer::start(|_req| MockResponse::json(200, &fixture("github_search.json")));
    let cfg = test_config(&backend.base(), &github.base());
    let client = KormiClient::with_config(cfg).unwrap();
    client.set_github_token(Some("ghp_token"));

    match client.search(&SearchRequest::for_query("komi")) {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.source, RateLimitSource::Backend);
            assert_eq!(info.limit, Some(120));
            assert_eq!(info.remaining, Some(0));
            assert_eq!(info.reset_epoch_secs, Some(1_700_000_100));
            assert_eq!(info.retry_after_secs, Some(45), "body retry_after wins over header");
            assert_eq!(info.error_code.as_deref(), Some("rate_limited"));
            assert_eq!(client.last_rate_limit().as_ref(), Some(&info));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    assert_eq!(github.count(), 0, "429 must never fall back to GitHub");

    // Header-only 429.
    match client.search(&SearchRequest::for_query("no-body")) {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.retry_after_secs, Some(12));
            assert_eq!(info.limit, None);
            assert_eq!(info.error_code, None);
            assert_eq!(info.source, RateLimitSource::Backend);
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    assert_eq!(github.count(), 0);

    // 403 with X-RateLimit-Remaining: 0 on GitHub is a rate limit too.
    let gh_limit = MockServer::start(|_req| {
        MockResponse::json(403, r#"{"message":"API rate limit exceeded"}"#)
            .header("X-RateLimit-Limit", "60")
            .header("X-RateLimit-Remaining", "0")
            .header("X-RateLimit-Reset", "999")
    });
    let mut cfg = test_config(&backend.base(), &gh_limit.base());
    cfg.backend_enabled = false;
    let client = KormiClient::with_config(cfg).unwrap();
    match client.search(&SearchRequest::for_query("komi")) {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.source, RateLimitSource::GitHub);
            assert_eq!(info.limit, Some(60));
            assert_eq!(info.remaining, Some(0));
            assert_eq!(info.reset_epoch_secs, Some(999));
            assert_eq!(info.reset_or_now(10), 999);
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    // 403 without an exhausted limit stays a plain HTTP error.
    let gh_forbidden = MockServer::start(|_req| {
        MockResponse::json(403, r#"{"message":"Forbidden"}"#).header("X-RateLimit-Remaining", "5")
    });
    let mut cfg = test_config(&backend.base(), &gh_forbidden.base());
    cfg.backend_enabled = false;
    let client = KormiClient::with_config(cfg).unwrap();
    match client.search(&SearchRequest::for_query("komi")) {
        Err(KormiError::Http { status, message, .. }) => {
            assert_eq!(status, 403);
            assert_eq!(message, "Forbidden");
        }
        other => panic!("expected Http 403, got {other:?}"),
    }
    // RateLimit::reset_or_now falls back to now + retry.
    let retry_only = RateLimit {
        retry_after_secs: Some(7),
        ..Default::default()
    };
    assert_eq!(retry_only.reset_or_now(100), 107);
    assert_eq!(RateLimit::default().reset_or_now(100), 100);
}

#[test]
fn refresh_repo_posts_and_reports_cooldown_and_budget_errors() {
    let backend = MockServer::start(|req| {
        if req.path() == "/v1/repo/komi-store/komi-store/refresh" {
            MockResponse::json(200, &fixture("backend_repo.json"))
        } else if req.path() == "/v1/repo/cool/app/refresh" {
            MockResponse::json(429, r#"{"error":"cooldown","retry_after":17}"#).header("Retry-After", "20")
        } else if req.path() == "/v1/repo/budget/app/refresh" {
            MockResponse::json(429, r#"{"error":"budget_exhausted","retry_after":30}"#)
        } else if req.path() == "/v1/repo/archived/app/refresh" {
            MockResponse::json(410, r#"{"error":"repo_archived"}"#)
        } else if req.path() == "/v1/repo/gone/app/refresh" {
            MockResponse::json(404, r#"{"error":"repo_not_found"}"#)
        } else {
            MockResponse::json(404, r#"{"error":"not_found"}"#)
        }
    });
    let cfg = test_config(&backend.base(), &closed_local_base());
    let client = KormiClient::with_config(cfg).unwrap();
    client.set_github_token(Some("ghp_refresh"));

    let repo = client.refresh_repo("komi-store", "komi-store").unwrap();
    assert_eq!(repo.full_name, "komi-store/komi-store");
    let req = backend.last();
    assert_eq!(req.method, "POST");
    assert_eq!(req.path(), "/v1/repo/komi-store/komi-store/refresh");
    assert_eq!(req.header("x-github-token"), Some("ghp_refresh"));

    match client.refresh_repo("cool", "app") {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.error_code.as_deref(), Some("cooldown"));
            assert_eq!(info.retry_after_secs, Some(17));
            assert_eq!(info.source, RateLimitSource::Backend);
        }
        other => panic!("expected cooldown RateLimited, got {other:?}"),
    }
    match client.refresh_repo("budget", "app") {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.error_code.as_deref(), Some("budget_exhausted"));
            assert_eq!(info.retry_after_secs, Some(30));
        }
        other => panic!("expected budget RateLimited, got {other:?}"),
    }
    match client.refresh_repo("archived", "app") {
        Err(KormiError::Http { status, code, .. }) => {
            assert_eq!(status, 410);
            assert_eq!(code.as_deref(), Some("repo_archived"));
        }
        other => panic!("expected Http 410, got {other:?}"),
    }
    match client.refresh_repo("gone", "app") {
        Err(KormiError::Http { status: 404, code, .. }) => assert_eq!(code.as_deref(), Some("repo_not_found")),
        other => panic!("expected Http 404, got {other:?}"),
    }
}

#[test]
fn repo_releases_readme_user_and_by_id_flows() {
    let backend = MockServer::start(|req| {
        let path = req.path();
        match (req.method.as_str(), path) {
            ("GET", "/v1/repo/komi-store/komi-store") => MockResponse::json(200, &fixture("backend_repo.json")),
            ("GET", "/v1/releases/komi-store/komi-store") => MockResponse::json(200, &fixture("backend_releases.json")),
            ("GET", "/v1/readme/komi-store/komi-store") => MockResponse::json(200, &fixture("backend_readme.json")),
            ("GET", "/v1/user/komi-store") => MockResponse::json(200, &fixture("backend_user.json")),
            ("GET", "/v1/users/komi-store/repos") => {
                let mut body = String::from("[");
                body.push_str(&fixture("github_repo.json"));
                body.push(']');
                MockResponse::json(200, &body)
            }
            ("GET", "/v1/readme/blocked/repo") => MockResponse::json(404, r#"{"error":"not_found"}"#),
            ("GET", "/v1/readme/rawowner/rawrepo") => {
                MockResponse::json(503, r#"{"error":"upstream_unavailable"}"#)
            }
            ("GET", "/v1/releases/fallback-owner/fallback-repo") => {
                MockResponse::json(503, r#"{"error":"upstream_unavailable"}"#)
            }
            ("GET", "/v1/releases/empty/repo") => MockResponse::json(200, "[]"),
            ("GET", "/v1/releases/limited/repo") => MockResponse::json(200, "[]"),
            _ => MockResponse::json(404, r#"{"error":"not_found"}"#),
        }
    });
    let github = MockServer::start(|req| {
        let path = req.path();
        match path {
            "/repos/komi-store/komi-store/releases" => MockResponse::json(200, &fixture("github_releases.json")),
            "/repos/komi-store/komi-store" => MockResponse::json(200, &fixture("github_repo.json")),
            "/repositories/1101281251" => MockResponse::json(200, &fixture("github_repo.json")),
            "/repos/fallback-owner/fallback-repo" => MockResponse::json(200, &fixture("github_repo.json")),
            "/repos/fallback-owner/fallback-repo/releases" => MockResponse::json(200, &fixture("github_releases.json")),
            "/repos/empty/repo/releases" => MockResponse::json(500, r#"{"message":"boom"}"#),
            "/repos/limited/repo/releases" => {
                MockResponse::json(429, r#"{"message":"rate limited"}"#).header("Retry-After", "11")
            }
            "/rawowner/rawrepo/main/README.md" => MockResponse::new(200, b"# Raw README\n".to_vec()),
            _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
        }
    });
    let cfg = test_config(&backend.base(), &github.base());
    let client = KormiClient::with_config(cfg).unwrap();

    // Backend repo, signed out: no X-GitHub-Token header.
    let repo = client.get_repo("komi-store", "komi-store", None).unwrap();
    assert_eq!(repo.full_name, "komi-store/komi-store");
    assert!(!repo.from_github_direct);
    assert_eq!(backend.last().header("x-github-token"), None);

    // Releases: backend first (page=1&per_page=100), sorted newest first.
    let releases = client.get_releases("komi-store", "komi-store", None, false).unwrap();
    assert_eq!(releases.len(), 2);
    assert_eq!(releases[0].tag_name, "v1.9.4");
    assert_eq!(releases[1].tag_name, "v1.9.3");
    let rel_req = backend.requests_to("/v1/releases/komi-store/komi-store").remove(0);
    assert_eq!(rel_req.query("page").as_deref(), Some("1"));
    assert_eq!(rel_req.query("per_page").as_deref(), Some("100"));
    assert_eq!(github.count(), 0);

    // prefer_direct reads GitHub /releases?per_page=30 first and skips the backend.
    backend.clear();
    let direct = client.get_releases("komi-store", "komi-store", None, true).unwrap();
    assert_eq!(direct.len(), 2);
    assert_eq!(direct[0].tag_name, "v1.9.4");
    assert_eq!(backend.count(), 0);
    let gh_req = github.last();
    assert_eq!(gh_req.target, "/repos/komi-store/komi-store/releases?per_page=30");

    // README from backend (base64 decoded).
    github.clear();
    let readme = client.get_readme("komi-store", "komi-store", "main", None).unwrap().unwrap();
    assert_eq!(readme.path, "README.md");
    assert!(readme.from_backend);
    assert!(readme.content.contains("Komi Store"));
    assert_eq!(backend.last().path(), "/v1/readme/komi-store/komi-store");

    // User profile from backend.
    let user = client.get_user("komi-store").unwrap();
    assert_eq!(user.login, "komi-store");
    assert_eq!(user.name.as_deref(), Some("Komi Store Foundation"));
    assert_eq!(user.followers, 513);
    assert_eq!(user.public_repos, 7);

    // User repos from backend (GitHub-shaped list).
    let repos = client.get_user_repos("komi-store", 2, 30).unwrap();
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].id, 1_101_281_251);
    assert!(repos[0].from_github_direct, "mapped from GitHub repo JSON");
    let ur_req = backend.requests_to("/v1/users/komi-store/repos").remove(0);
    assert_eq!(ur_req.query("page").as_deref(), Some("2"));
    assert_eq!(ur_req.query("per_page").as_deref(), Some("30"));
    assert_eq!(ur_req.query("sort").as_deref(), Some("updated"));

    // Repo by numeric GitHub id (direct), negative ids rejected without a request.
    let by_id = client.get_repo_by_id(1_101_281_251).unwrap();
    assert_eq!(by_id.id, 1_101_281_251);
    assert!(by_id.from_github_direct);
    let before = github.count();
    assert!(matches!(client.get_repo_by_id(-12345), Err(KormiError::InvalidInput(_))));
    assert_eq!(github.count(), before);

    // Raw README fallback when the backend errors (503): raw.githubusercontent.com (mock base).
    let raw = client.get_readme("rawowner", "rawrepo", "main", None).unwrap().unwrap();
    assert_eq!(raw.content, "# Raw README\n");
    assert!(!raw.from_backend);
    assert_eq!(raw.path, "README.md");
    let raw_req = github.requests_to("/rawowner/rawrepo/main/README.md").remove(0);
    assert_eq!(raw_req.header("authorization"), None, "raw fetch must not send tokens");
    // Default branch falls back to "main" when empty.
    github.clear();
    let _ = client.get_readme("rawowner", "rawrepo", "  ", None).unwrap().unwrap();
    assert_eq!(github.requests_to("/rawowner/rawrepo/main/README.md").len(), 1);

    // Signed-out backend 404 for README returns Ok(None) without hitting raw.
    github.clear();
    assert!(client.get_readme("blocked", "repo", "main", None).unwrap().is_none());
    assert_eq!(github.count(), 0, "non-fallback 4xx must not try raw GitHub");

    // Signed-in fallback: backend 404 for a repo -> direct GitHub, with Bearer token.
    github.clear();
    client.set_github_token(Some("ghp_fallback"));
    let fallback = client.get_repo("fallback-owner", "fallback-repo", None).unwrap();
    assert!(fallback.from_github_direct);
    assert_eq!(github.last().path(), "/repos/fallback-owner/fallback-repo");
    assert_eq!(github.last().header("authorization"), Some("Bearer ghp_fallback"));
    // README 503 -> raw even while signed in.
    let _ = client.get_readme("rawowner", "rawrepo", "main", None).unwrap().unwrap();

    // Releases: backend 503 -> direct GitHub fallback.
    github.clear();
    let fb = client.get_releases("fallback-owner", "fallback-repo", None, false).unwrap();
    assert_eq!(fb.len(), 2);
    assert_eq!(github.requests_to("/repos/fallback-owner/fallback-repo/releases")[0].target, "/repos/fallback-owner/fallback-repo/releases?per_page=30");

    // Releases: empty backend consults GitHub; a non-rate-limit GitHub error keeps the empty answer...
    github.clear();
    let empty = client.get_releases("empty", "repo", None, false).unwrap();
    assert!(empty.is_empty());
    assert_eq!(github.requests_to("/repos/empty/repo/releases").len(), 1);
    // ...but a GitHub rate limit propagates.
    match client.get_releases("limited", "repo", None, false) {
        Err(KormiError::RateLimited(info)) => {
            assert_eq!(info.source, RateLimitSource::GitHub);
            assert_eq!(info.retry_after_secs, Some(11));
        }
        other => panic!("expected GitHub RateLimited, got {other:?}"),
    }

    // User fallback on backend 5xx: not exercised by the mock backend (404 is non-fallback when
    // signed out), so use a closed backend port and the GitHub /users fixture.
    let users_gh = MockServer::start(|req| match req.path() {
        "/users/komi-store" => MockResponse::json(200, &fixture("github_user.json")),
        "/users/komi-store/repos" => {
            let mut body = String::from("[");
            body.push_str(&fixture("github_repo.json"));
            body.push(']');
            MockResponse::json(200, &body)
        }
        _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
    });
    let cfg = test_config(&closed_local_base(), &users_gh.base());
    let client = KormiClient::with_config(cfg).unwrap();
    let user = client.get_user("komi-store").unwrap();
    assert_eq!(user.login, "komi-store");
    assert_eq!(user.followers, 541);
    let repos = client.get_user_repos("komi-store", 1, 30).unwrap();
    assert_eq!(repos.len(), 1);
    let req = users_gh.last();
    assert_eq!(req.path(), "/users/komi-store/repos");
    assert_eq!(req.query("sort").as_deref(), Some("updated"));
    assert_eq!(req.query("per_page").as_deref(), Some("30"));
}

#[test]
fn forgejo_reads_search_and_readme_fallback() {
    let server = MockServer::start(|req| {
        let path = req.path();
        let reference = req.query("ref").unwrap_or_default();
        match path {
            "/api/v1/repos/forgejo/forgejo" => MockResponse::json(200, &fixture("forgejo_repo.json")),
            "/api/v1/repos/forgejo/forgejo/releases" => MockResponse::json(200, &fixture("forgejo_releases.json")),
            "/api/v1/repos/forgejo/forgejo/contents/README.md" if reference == "forgejo" => {
                MockResponse::json(200, &fixture("forgejo_readme.json"))
            }
            // Alternate branch: no README.md, README* found via root listing.
            "/api/v1/repos/forgejo/forgejo/contents/README.md" => {
                MockResponse::json(404, r#"{"message":"not found"}"#)
            }
            "/api/v1/repos/forgejo/forgejo/contents" if reference == "main" => {
                let listing = r#"[
                    {"name":"docs","path":"docs","type":"dir"},
                    {"name":"LICENSE","path":"LICENSE","type":"file"},
                    {"name":"README.en.md","path":"README.en.md","type":"file"},
                    {"name":"README.zh.md","path":"docs/README.zh.md","type":"file"}
                ]"#;
                MockResponse::json(200, listing)
            }
            "/api/v1/repos/forgejo/forgejo/contents/README.en.md" => {
                let doc = r#"{"name":"README.en.md","path":"README.en.md","type":"file","encoding":"base64","content":"aGVsbG8gZm9yZ2Vqbwo="}"#;
                MockResponse::json(200, doc)
            }
            "/api/v1/repos/search" => MockResponse::json(200, &fixture("forgejo_search.json")),
            "/api/v1/repos/private/app" => MockResponse::json(404, r#"{"message":"not found"}"#),
            _ => MockResponse::json(404, r#"{"message":"not found"}"#),
        }
    });
    let host = server.host_port();
    let cfg = test_config(&closed_local_base(), &closed_local_base());
    let client = KormiClient::with_config(cfg).unwrap();
    client.set_host_token(&host, Some("forge_pat"));

    // Repo by sourceHost.
    let repo = client.get_repo("forgejo", "forgejo", Some(&host)).unwrap();
    assert!(repo.id < 0);
    assert_eq!(repo_id_codec::raw_id_of(repo.id), Some(73_144));
    assert_eq!(repo.source_host.as_deref(), Some(host.as_str()));
    assert_eq!(repo.full_name, "forgejo/forgejo");
    assert_eq!(repo.stargazers_count, 5952);
    let req = server.last();
    assert_eq!(req.path(), "/api/v1/repos/forgejo/forgejo");
    assert_eq!(req.header("authorization"), Some("token forge_pat"));
    assert_eq!(req.header("accept"), Some("application/json"));

    // Releases: limit=100&page=1, no draft entries.
    let releases = client.get_releases("forgejo", "forgejo", Some(&host), false).unwrap();
    assert!(releases.len() >= 2);
    assert!(releases.iter().all(|r| !r.draft));
    let rel_req = server.requests_to("/api/v1/repos/forgejo/forgejo/releases").remove(0);
    assert_eq!(rel_req.query("limit").as_deref(), Some("100"));
    assert_eq!(rel_req.query("page").as_deref(), Some("1"));
    // Sorted by published_at descending.
    for pair in releases.windows(2) {
        assert!(pair[0].published_or_created() >= pair[1].published_or_created());
    }

    // README direct /contents/README.md?ref=branch.
    let readme = client
        .get_readme("forgejo", "forgejo", "forgejo", Some(&host))
        .unwrap()
        .unwrap();
    assert_eq!(readme.path, "README.md");
    assert!(!readme.from_backend);
    assert!(readme.content.len() > 200);
    assert_eq!(
        server.requests_to("/api/v1/repos/forgejo/forgejo/contents/README.md")[0]
            .query("ref")
            .as_deref(),
        Some("forgejo")
    );

    // README fallback: README.md 404 -> root listing -> first README* file.
    let alt = client
        .get_readme("forgejo", "forgejo", "main", Some(&host))
        .unwrap()
        .unwrap();
    assert_eq!(alt.path, "README.en.md");
    assert_eq!(alt.content, "hello forgejo\n");
    assert_eq!(alt.download_url, None);

    // Forgejo search via SearchRequest{source: Forgejo(host)}.
    let req = SearchRequest {
        query: "forgejo".into(),
        page: 1,
        page_size: 20,
        source: SearchSource::Forgejo(host.clone()),
        ..SearchRequest::default()
    };
    let result = client.search(&req).unwrap();
    assert_eq!(result.origin, SearchOrigin::Forgejo);
    assert_eq!(result.source_host.as_deref(), Some(host.as_str()));
    assert_eq!(result.items.len(), 1);
    assert!(result.items[0].id < 0);
    assert_eq!(result.items[0].full_name, "forgejo/forgejo");
    assert_eq!(result.has_more, false);
    assert_eq!(result.total_count, None);
    let search_req = server.requests_to("/api/v1/repos/search").remove(0);
    assert_eq!(search_req.query("q").as_deref(), Some("forgejo"));
    assert_eq!(search_req.query("limit").as_deref(), Some("100"));
    assert_eq!(search_req.header("authorization"), Some("token forge_pat"));

    // 404 from the forge surfaces as Http 404.
    match client.get_repo("private", "app", Some(&host)) {
        Err(KormiError::Http { status: 404, .. }) => {}
        other => panic!("expected Http 404, got {other:?}"),
    }

    // A GitHub host in source_host is treated as GitHub (backend path), not as Forgejo.
    let gh_backend = MockServer::start(|_req| MockResponse::json(503, "{}"));
    let cfg = test_config(&gh_backend.base(), &closed_local_base());
    let client = KormiClient::with_config(cfg).unwrap();
    let _ = client.get_repo("some", "repo", Some("github.com"));
    assert_eq!(gh_backend.count(), 1);
    assert_eq!(gh_backend.requests()[0].path(), "/v1/repo/some/repo");
}
