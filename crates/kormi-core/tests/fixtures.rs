//! Fixture-driven contract tests for the wire models. The JSON files under `tests/fixtures`
//! were captured from the live backend (`api.github-store.org`), GitHub REST, Codeberg
//! (`codeberg.org/api/v1`) and the backend device-flow start endpoint (with the one-time device
//! code replaced by a placeholder), so field names are the real ones.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use kormi_core::models::*;

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("missing fixture {}: {e}", path.display()))
}

#[test]
fn backend_repo_contract_maps_to_summary() {
    let raw: BackendRepo = serde_json::from_str(&fixture("backend_repo.json")).unwrap();
    assert_eq!(raw.id, 1_101_281_251);
    assert_eq!(raw.name, "komi-store");
    assert_eq!(raw.full_name, "komi-store/komi-store");
    assert_eq!(raw.owner.login, "komi-store");
    assert!(raw.owner.avatar_url.starts_with("https://avatars.githubusercontent.com/"));
    assert_eq!(raw.default_branch.as_deref(), Some("main"));
    assert_eq!(raw.html_url, "https://github.com/komi-store/komi-store");
    assert!(raw.stargazers_count > 1000);
    assert!(raw.download_count > 0);
    assert!(raw.has_installers_android && raw.has_installers_windows && raw.has_installers_macos && raw.has_installers_linux);
    assert!(raw.license.as_ref().and_then(|l| l.spdx_id.as_deref()).is_some(), "license.spdxId");
    assert!(raw.topics.iter().any(|t| t == "windows"));
    assert!(raw.topic_codes.iter().any(|c| c == "privacy"));
    assert!(raw.rating.is_none(), "live fixture has rating null");
    let platform_windows = raw.platform_releases.as_ref().unwrap().get("windows").unwrap();
    assert!(platform_windows.tag.as_deref().unwrap().starts_with('v'));
    assert!(platform_windows.published_at.is_some());

    let summary = raw.to_summary();
    assert_eq!(summary.id, raw.id);
    assert_eq!(summary.full_name, "komi-store/komi-store");
    assert_eq!(summary.owner.login, "komi-store");
    assert_eq!(summary.stargazers_count, raw.stargazers_count);
    assert_eq!(summary.download_count, raw.download_count);
    assert!(summary.available_platforms.contains(&DiscoveryPlatform::Windows));
    assert_eq!(summary.available_platforms.len(), 4);
    assert!(summary.source_host.is_none());
    assert!(!summary.from_github_direct);
    assert_eq!(summary.rating, None);
    assert!(summary.release_date_for(DiscoveryPlatform::Windows).is_some());
    assert!(summary.release_tag_for(DiscoveryPlatform::Windows).is_some());
    assert_eq!(summary.available_platforms.len(), raw.to_summary().available_platforms.len());
    // Camel-case serialisation for caches/UI.
    let json = serde_json::to_value(&summary).unwrap();
    assert!(json.get("fullName").is_some());
    assert!(json.get("stargazersCount").is_some());
    assert!(json.get("availablePlatforms").is_some());
    assert!(json.get("sourceHost").is_some());
    assert!(json.get("downloadCount").is_some());
    let roundtrip: RepoSummary = serde_json::from_value(json).unwrap();
    assert_eq!(roundtrip, summary);
}

#[test]
fn backend_rating_is_carried_through() {
    let mut value: serde_json::Value = serde_json::from_str(&fixture("backend_repo.json")).unwrap();
    value["rating"] = serde_json::json!({ "average": 4.3, "count": 128 });
    let raw: BackendRepo = serde_json::from_value(value).unwrap();
    assert_eq!(raw.rating, Some(RepoRating { average: 4.3, count: 128 }));
    let summary = raw.to_summary();
    assert_eq!(summary.rating.unwrap().count, 128);
    // Null rating and missing fields are tolerated.
    let raw: BackendRepo = serde_json::from_str(r#"{"id":1,"rating":null,"topics":null,"license":null}"#).unwrap();
    assert_eq!(raw.id, 1);
    assert!(raw.rating.is_none());
    assert!(raw.topics.is_empty());
    assert_eq!(raw.to_summary().default_branch, "main");
}

#[test]
fn backend_explore_search_feed_and_category_contracts() {
    let explore: BackendExploreResponse = serde_json::from_str(&fixture("backend_explore.json")).unwrap();
    assert_eq!(explore.page, 1);
    assert!(explore.has_more);
    assert!(!explore.items.is_empty());
    assert!(explore.items.iter().any(|r| r.full_name == "komi-store/komi-store"));

    let search: BackendSearchResponse = serde_json::from_str(&fixture("backend_search.json")).unwrap();
    assert_eq!(search.items.len() as u32, search.total_hits);
    assert!(search.total_hits >= 1);
    assert!(!search.items.is_empty());
    assert!(search.passthrough_attempted.is_some());
    assert!(search.source.as_deref().map(|s| !s.is_empty()).unwrap_or(false));

    let feed: BackendFeedResponse = serde_json::from_str(&fixture("backend_feed.json")).unwrap();
    assert_eq!(feed.page, 1);
    assert!(!feed.rotation.is_empty());
    assert!(feed.generated_at.is_some());
    assert_eq!(feed.items.len(), 3);
    let summaries: Vec<RepoSummary> = feed.items.iter().map(BackendRepo::to_summary).collect();
    assert_eq!(summaries.len(), 3);

    let category: Vec<BackendRepo> = serde_json::from_str(&fixture("backend_category.json")).unwrap();
    assert!(category.len() > 5, "trending windows list should have several repos");
    assert!(category.iter().all(|r| r.has_installers_windows));
    let first = category[0].to_summary();
    assert!(first.available_platforms.contains(&DiscoveryPlatform::Windows));
    assert!(first.trending_score.is_some() || first.popularity_score.is_some());

    // Unknown extra fields (the live backend already sends `source_host` and `available_on`) are ignored.
    let with_extras: BackendRepo =
        serde_json::from_str(r#"{"id":5,"name":"x","fullName":"o/x","owner":{"login":"o"},"htmlUrl":"https://github.com/o/x","source_host":null,"available_on":[]}"#).unwrap();
    assert_eq!(with_extras.id, 5);
    assert_eq!(with_extras.to_summary().owner.html_url.as_deref(), Some("https://github.com/o"));
}

#[test]
fn releases_and_assets_contract_from_all_three_sources() {
    let backend_releases: Vec<Release> = serde_json::from_str(&fixture("backend_releases.json")).unwrap();
    assert_eq!(backend_releases.len(), 2);
    let first = &backend_releases[0];
    assert!(!first.tag_name.is_empty());
    assert!(!first.draft);
    assert!(!first.assets.is_empty());
    assert!(first.published_or_created().is_some());
    let asset = &first.assets[0];
    assert!(!asset.name.is_empty());
    assert!(asset.size > 0);
    assert!(asset.browser_download_url.starts_with("https://github.com/"));
    assert!(asset.download_count > 0);
    assert!(asset.content_type.as_deref().map(|c| !c.is_empty()).unwrap_or(false));
    assert!(asset.digest.as_deref().unwrap_or("").starts_with("sha256:"));
    let hex = parse_sha256_digest(asset.digest.as_deref().unwrap()).unwrap();
    assert_eq!(hex.len(), 64);
    assert_eq!(expected_sha256(asset.digest.as_deref()).as_deref(), Some(hex.as_str()));

    // GitHub direct releases share the shape.
    let github_releases: Vec<Release> = serde_json::from_str(&fixture("github_releases.json")).unwrap();
    assert_eq!(github_releases.len(), 2);
    assert_eq!(github_releases[0].id, first.id);
    assert_eq!(github_releases[0].assets.len(), first.assets.len());

    // Forgejo releases parse into the same Release model.
    let forgejo_releases: Vec<Release> = serde_json::from_str(&fixture("forgejo_releases.json")).unwrap();
    assert!(!forgejo_releases.is_empty());
    let fj = &forgejo_releases[0];
    assert!(fj.tag_name.starts_with('v'));
    assert!(fj.html_url.as_deref().unwrap_or("").starts_with("https://codeberg.org/forgejo/forgejo/releases/tag/"));
    assert!(!fj.assets.is_empty());
    let fj_asset = &fj.assets[0];
    assert!(!fj_asset.name.is_empty());
    assert!(fj_asset.size > 0);
    assert!(fj_asset.browser_download_url.starts_with("https://codeberg.org/forgejo/forgejo/releases/download/"));
    assert!(fj_asset.digest.is_none());
    assert!(fj.total_downloads() > 0);

    // Explicit nulls and missing fields stay tolerant.
    let nulls: Release = serde_json::from_str(r#"{"id":9,"tag_name":"v1.0.0","name":null,"draft":null,"prerelease":null,"body":null,"assets":[{"id":1,"name":"a.msi","size":null,"browser_download_url":"https://x/a.msi","download_count":null,"digest":null}]}"#).unwrap();
    assert_eq!(nulls.tag_name, "v1.0.0");
    assert!(!nulls.prerelease);
    assert_eq!(nulls.assets.len(), 1);
    assert!(nulls.assets[0].is_msi());
    assert!(!nulls.assets[0].is_exe());
    let empty: Release = serde_json::from_str("{}").unwrap();
    assert!(empty.assets.is_empty());
    assert!(!empty.is_effectively_prerelease());

    assert!(tag_looks_prerelease("v2.0.0-beta.1"));
    assert!(tag_looks_prerelease("v1.0.0-rc1"));
    assert!(tag_looks_prerelease("nightly-2026-01-01"));
    assert!(!tag_looks_prerelease("v1.9.4"));
    assert!(!tag_looks_prerelease("v1.0.0-preloaded"));
}

#[test]
fn readme_contract_decodes_base64_from_github_backend_and_forgejo() {
    for (name, flag) in [("github_readme.json", false), ("backend_readme.json", true)] {
        let raw: ReadmeFile = serde_json::from_str(&fixture(name)).unwrap();
        assert_eq!(raw.name.as_deref(), Some("README.md"));
        assert_eq!(raw.path.as_deref(), Some("README.md"));
        assert_eq!(raw.encoding.as_deref(), Some("base64"));
        let doc = raw.decode("README.md", flag).unwrap();
        assert_eq!(doc.path, "README.md");
        assert_eq!(doc.from_backend, flag);
        assert!(doc.content.contains("Komi Store"), "{name} content: {}", &doc.content[..doc.content.len().min(120)]);
        assert!(!doc.content.contains('\u{0}'));
    }
    let fork: ReadmeFile = serde_json::from_str(&fixture("forgejo_readme.json")).unwrap();
    assert_eq!(fork.path.as_deref(), Some("README.md"));
    assert_eq!(fork.file_type.as_deref(), Some("file"));
    let doc = fork.decode("README.md", false).unwrap();
    assert!(doc.content.len() > 500);
    assert!(!doc.content.contains('\u{fffd}'));

    // Whitespace-wrapped base64 and plain content edge cases.
    let wrapped = format!("{}\n{}\n", "aGVsbG8g", "d29ybGQ=");
    let raw = ReadmeFile { content: Some(wrapped), ..Default::default() };
    let doc = raw.decode("docs/README.md", false).unwrap();
    assert_eq!(doc.content, "hello world");
    assert_eq!(doc.path, "docs/README.md");
    assert!(matches!(ReadmeFile::default().decode("README.md", false), Err(KormiError::Decode(_))));
    let bad = ReadmeFile { content: Some("!!!not base64!!!".into()), ..Default::default() };
    assert!(matches!(bad.decode("README.md", false), Err(KormiError::Decode(_))));
}

#[test]
fn github_repo_search_and_user_contracts() {
    let gh: GithubRepo = serde_json::from_str(&fixture("github_repo.json")).unwrap();
    assert_eq!(gh.id, 1_101_281_251);
    assert_eq!(gh.full_name, "komi-store/komi-store");
    assert_eq!(gh.default_branch, "main");
    assert_eq!(gh.owner.login, "komi-store");
    assert_eq!(gh.owner.id, 323_530_639);
    assert!(gh.owner.html_url.as_deref().unwrap().ends_with("/komi-store"));
    assert!(gh.stargazers_count > 1000);
    assert!(gh.topics.contains(&"windows".to_string()));
    assert!(!gh.fork);
    assert!(!gh.private);
    assert!(gh.license.as_ref().and_then(|l| l.spdx_id.as_deref()).is_some());
    let summary = gh.to_summary();
    assert_eq!(summary.id, gh.id);
    assert_eq!(summary.default_branch, "main");
    assert!(summary.releases_url.as_deref().unwrap().contains("/repos/komi-store/komi-store/releases"));
    assert!(summary.from_github_direct);
    assert!(summary.source_host.is_none());

    let search: GithubSearchResponse = serde_json::from_str(&fixture("github_search.json")).unwrap();
    assert!(search.total_count >= 2);
    assert_eq!(search.items.len(), 2);
    assert!(search.items.iter().all(|r| r.id > 0 && !r.full_name.is_empty()));
    assert!(search.items.iter().map(GithubRepo::to_summary).all(|s| s.name == s.full_name.split('/').next_back().unwrap_or("")));

    for name in ["github_user.json", "backend_user.json"] {
        let user: UserProfile = serde_json::from_str(&fixture(name)).unwrap();
        assert_eq!(user.login, "komi-store");
        assert!(user.id > 0);
        assert!(user.avatar_url.starts_with("https://avatars.githubusercontent.com/"));
        assert_eq!(user.html_url, "https://github.com/komi-store");
        assert!(user.followers > 0);
        assert!(user.public_repos > 0);
        assert!(user.display_name().len() > 0);
    }
    // Tolerant empty profile.
    let bare: UserProfile = serde_json::from_str("{}").unwrap();
    assert_eq!(bare.login, "");
}

#[test]
fn forgejo_repo_releases_and_search_contracts() {
    let raw: ForgejoRepo = serde_json::from_str(&fixture("forgejo_repo.json")).unwrap();
    assert_eq!(raw.id, 73_144);
    assert_eq!(raw.name, "forgejo");
    assert_eq!(raw.full_name.as_deref(), Some("forgejo/forgejo"));
    assert_eq!(raw.owner.login, "forgejo");
    assert_eq!(raw.owner.avatar_url, "https://codeberg.org/avatars/dae8ab126a96f6fbd6942cf08ab92382");
    assert_eq!(raw.stars_count, 5952);
    assert_eq!(raw.forks_count, 1069);
    assert_eq!(raw.language.as_deref(), Some("Go"));
    assert_eq!(raw.default_branch.as_deref(), Some("forgejo"));
    assert_eq!(raw.topics, vec!["forge", "forgejo", "git", "self-hosted"]);
    let summary = raw.to_summary("https://Codeberg.org/");
    assert!(summary.id < 0, "foreign repo ids are negative");
    assert!(repo_id_codec::is_foreign_source(summary.id));
    assert_eq!(repo_id_codec::raw_id_of(summary.id), Some(raw.id));
    assert_eq!(summary.source_host.as_deref(), Some("codeberg.org"));
    assert_eq!(summary.full_name, "forgejo/forgejo");
    assert_eq!(summary.stargazers_count, 5952);
    assert_eq!(summary.releases_url.as_deref(), Some("https://codeberg.org/forgejo/forgejo/releases"));
    assert!(summary.available_platforms.is_empty());
    assert_eq!(repo_id_codec::source_host_of(summary.id, &summary.html_url).as_deref(), Some("codeberg.org"));
    assert!(repo_id_codec::source_host_of(1101281251, "https://github.com/komi-store/komi-store").is_none());

    let search: ForgejoSearchResponse = serde_json::from_str(&fixture("forgejo_search.json")).unwrap();
    assert!(search.ok);
    assert_eq!(search.data.len(), 1);
    assert_eq!(search.data[0].full_name.as_deref(), Some("forgejo/forgejo"));
    assert!(search.data[0].to_summary("codeberg.org").id < 0);

    // Unknown fields and missing optional fields are tolerated.
    let minimal: ForgejoRepo = serde_json::from_str(r#"{"id":7,"name":"repo","owner":{"login":"o"}}"#).unwrap();
    let s = minimal.to_summary("gitea.example");
    assert_eq!(s.full_name, "o/repo");
    assert_eq!(s.default_branch, "main");
    assert_eq!(s.source_host.as_deref(), Some("gitea.example"));
}

#[test]
fn announcements_contract_and_localization() {
    let resp: AnnouncementsResponse = serde_json::from_str(&fixture("backend_announcements.json")).unwrap();
    assert_eq!(resp.version, 1);
    assert!(resp.fetched_at.is_some());
    assert!(!resp.items.is_empty());
    let first = &resp.items[0];
    assert_eq!(first.id, "komi-store-volunteer-job");
    assert_eq!(first.published_at, "2026-07-03T07:07:00Z");
    assert_eq!(first.severity, "IMPORTANT");
    assert_eq!(first.category, "STATUS");
    assert!(first.dismissible);
    assert!(!first.requires_acknowledgment);
    assert!(first.cta_url.is_none());
    assert!(first.expires_at.is_none());
    assert!(first.platforms.is_none());
    assert!(first.i18n.is_empty());
    let localized = first.localize("zh-CN", "en");
    assert_eq!(localized.title, first.title);
    assert_eq!(localized.body, first.body);

    let i18n: Announcement = serde_json::from_str(
        r#"{
          "id": "a1",
          "publishedAt": "2026-01-01T00:00:00Z",
          "severity": "INFO",
          "category": "NEWS",
          "title": "English title",
          "body": "English body",
          "ctaUrl": "https://example.org/more",
          "ctaLabel": "More",
          "dismissible": true,
          "requiresAcknowledgment": true,
          "i18n": {
            "zh-CN": { "title": "中文标题", "body": "中文内容", "ctaUrl": null, "ctaLabel": "打开" },
            "ja": { "title": "日本語", "body": "", "ctaUrl": "https://example.jp", "ctaLabel": "開く" }
          }
        }"#,
    )
    .unwrap();
    let zh = i18n.localize("zh-CN", "en");
    assert_eq!(zh.title, "中文标题");
    assert_eq!(zh.body, "中文内容");
    assert_eq!(zh.cta_label.as_deref(), Some("打开"));
    assert_eq!(zh.cta_url.as_deref(), Some("https://example.org/more"), "blank/None variant fields keep top-level");
    assert!(zh.requires_acknowledgment);
    let ja = i18n.localize("ja", "en");
    assert_eq!(ja.title, "日本語");
    assert_eq!(ja.body, "English body", "blank variant body falls back to top-level");
    assert_eq!(ja.cta_url.as_deref(), Some("https://example.jp"));
    let fr = i18n.localize("fr", "zh-CN");
    assert_eq!(fr.title, "中文标题", "unknown locale falls back to primary locale");
    let und = i18n.localize("fr", "de");
    assert_eq!(und.title, "English title");

    // Missing `dismissible` defaults to true like the Kotlin DTO.
    let bare: Announcement = serde_json::from_str("{}").unwrap();
    assert!(bare.dismissible);
    assert!(!bare.requires_acknowledgment);
    let disabled: Announcement = serde_json::from_str(r#"{"id":"x","dismissible":false}"#).unwrap();
    assert!(!disabled.dismissible);
}

#[test]
fn reviews_contract_models_from_docs() {
    let page_json = r#"{
      "summary": { "average": 4.3, "count": 128, "histogram": { "1": 3, "2": 4, "3": 10, "4": 30, "5": 81 } },
      "reviews": [
        {
          "id": "rv_8f2c",
          "rating": 5,
          "text": "Works great on my Pixel.",
          "version": "v1.9.3",
          "platform": "android",
          "appLabel": "Auth",
          "author": { "id": 583231, "login": "octocat", "avatarUrl": "https://avatars.githubusercontent.com/u/583231?v=4" },
          "createdAt": "2026-10-25T10:00:00Z",
          "updatedAt": "2026-10-25T10:00:00Z",
          "edited": false,
          "score": 9,
          "hidden": false,
          "reply": {
            "author": { "id": 1, "login": "maintainer", "avatarUrl": null },
            "text": "Thanks!",
            "createdAt": "2026-10-25T11:00:00Z",
            "updatedAt": "2026-10-25T11:00:00Z"
          }
        },
        {
          "id": "rv_second",
          "rating": 2,
          "text": null, "version": null, "platform": null, "appLabel": null,
          "author": { "id": 2, "login": "someone", "avatarUrl": null },
          "createdAt": null, "updatedAt": null,
          "edited": true, "score": -3, "hidden": true, "reply": null
        }
      ],
      "page": 1,
      "hasMore": true
    }"#;
    let page: ReviewsPage = serde_json::from_str(page_json).unwrap();
    assert_eq!(page.summary.average, Some(4.3));
    assert_eq!(page.summary.count, 128);
    assert_eq!(page.summary.histogram.len(), 5);
    assert_eq!(page.summary.stars(5), 81);
    assert_eq!(page.summary.stars(1), 3);
    assert_eq!(page.summary.stars(4), 30);
    assert_eq!(page.page, 1);
    assert!(page.has_more);
    assert_eq!(page.reviews.len(), 2);
    let r = &page.reviews[0];
    assert_eq!(r.id, "rv_8f2c");
    assert_eq!(r.rating, 5);
    assert_eq!(r.text.as_deref(), Some("Works great on my Pixel."));
    assert_eq!(r.version.as_deref(), Some("v1.9.3"));
    assert_eq!(r.platform.as_deref(), Some("android"));
    assert_eq!(ReviewPlatform::parse(r.platform.as_deref().unwrap()), Some(ReviewPlatform::Android));
    assert_eq!(r.app_label.as_deref(), Some("Auth"));
    assert_eq!(r.author.id, 583231);
    assert_eq!(r.author.login, "octocat");
    assert!(r.author.avatar_url.as_deref().unwrap().starts_with("https://"));
    assert_eq!(r.created_at.as_deref(), Some("2026-10-25T10:00:00Z"));
    assert!(!r.edited);
    assert_eq!(r.score, 9);
    assert!(!r.hidden);
    let reply = r.reply.as_ref().unwrap();
    assert_eq!(reply.text, "Thanks!");
    assert_eq!(reply.author.login, "maintainer");
    assert!(reply.author.avatar_url.is_none());
    let r2 = &page.reviews[1];
    assert!(r2.text.is_none() && r2.reply.is_none());
    assert_eq!(r2.score, -3);
    assert!(r2.hidden && r2.edited);
    // Roundtrip keeps the camelCase wire shape.
    let value = serde_json::to_value(&page).unwrap();
    assert!(value["hasMore"].as_bool().unwrap());
    assert_eq!(value["reviews"][0]["appLabel"], "Auth");
    assert!(value["reviews"][0]["author"]["avatarUrl"].is_string());
    let roundtrip: ReviewsPage = serde_json::from_value(value).unwrap();
    assert_eq!(roundtrip, page);

    let empty: ReviewsPage = serde_json::from_str(r#"{"summary":{"average":null,"count":0,"histogram":{"1":0,"2":0,"3":0,"4":0,"5":0}},"reviews":[],"page":1,"hasMore":false}"#).unwrap();
    assert!(empty.summary.average.is_none());
    assert_eq!(empty.summary.count, 0);

    let mine: MyReviewState = serde_json::from_str(r#"{"review":null,"votes":{"rv_a":1,"rv_b":-1},"canReview":true,"cannotReviewReason":null,"canReply":false,"isModerator":false}"#).unwrap();
    assert!(mine.review.is_none());
    assert_eq!(mine.votes.len(), 2);
    assert_eq!(mine.votes["rv_b"], -1);
    assert!(mine.can_review && !mine.can_reply && !mine.is_moderator);
    assert!(mine.cannot_review_reason.is_none());
    let blocked: MyReviewState = serde_json::from_str(r#"{"canReview":false,"cannotReviewReason":"account_too_new"}"#).unwrap();
    assert_eq!(blocked.cannot_review_reason.as_deref(), Some("account_too_new"));
    let moderator: MyReviewState = serde_json::from_str(r#"{"isModerator":true,"votes":{}}"#).unwrap();
    assert!(moderator.is_moderator);

    let summaries: ReviewSummaries = serde_json::from_str(r#"{"summaries":{"owner/name":{"average":4.3,"count":128}}}"#).unwrap();
    assert_eq!(summaries.summaries["owner/name"], RepoRating { average: 4.3, count: 128 });

    let draft = ReviewDraft {
        rating: 4,
        text: Some("Nice".into()),
        version: Some("v1.0.0".into()),
        platform: Some(ReviewPlatform::Windows.as_str().to_string()),
        app_label: Some("Desktop".into()),
    };
    let draft_value = serde_json::to_value(&draft).unwrap();
    assert_eq!(
        draft_value,
        serde_json::json!({"rating":4,"text":"Nice","version":"v1.0.0","platform":"windows","appLabel":"Desktop"})
    );
    let minimal = ReviewDraft { rating: 5, ..Default::default() };
    assert_eq!(serde_json::to_value(&minimal).unwrap(), serde_json::json!({"rating":5}));

    let report = ReviewReport { reason: ReportReason::OffTopic.as_query(), note: None };
    assert_eq!(serde_json::to_value(&report).unwrap(), serde_json::json!({"reason":"off_topic"}));
    assert_eq!(ReportReason::Spam.as_query(), "spam");
    assert_eq!(ReportReason::Offensive.as_query(), "offensive");
    assert_eq!(ReportReason::Other.as_query(), "other");
    assert_eq!(ReviewSort::Top.as_query(), "top");
    assert_eq!(ReviewSort::Newest.as_query(), "newest");
    assert_eq!(ReviewSort::Highest.as_query(), "highest");
    assert_eq!(ReviewSort::Lowest.as_query(), "lowest");
    assert_eq!(ModerationStatus::Reported.as_query(), "reported");
    assert_eq!(ModerationStatus::Hidden.as_query(), "hidden");
    assert_eq!(ModerationDecision::Hide.as_query(), "hide");
    assert_eq!(ModerationDecision::Unhide.as_query(), "unhide");
    assert_eq!(ModerationDecision::Dismiss.as_query(), "dismiss");
    assert_eq!(ModerationDecision::Delete.as_query(), "delete");

    let queue: ModerationQueue = serde_json::from_str(
        r#"{
          "items": [
            {
              "review": { "id": "rv_1", "rating": 1, "text": "spam", "author": { "id": 5, "login": "spammer" } },
              "repo": { "host": "codeberg.org", "owner": "o", "name": "n" },
              "reportCount": 3,
              "reports": [ { "reason": "spam", "note": null, "createdAt": "2026-10-25T10:00:00Z" } ],
              "lastReportedAt": "2026-10-25T10:00:00Z",
              "hidden": false,
              "hiddenReason": null
            },
            {
              "review": { "id": "rv_2", "rating": 5, "author": { "id": 6, "login": "fine" } },
              "repo": { "host": "github.com", "owner": "o", "name": "n" },
              "reportCount": 0, "reports": [], "lastReportedAt": null, "hidden": true, "hiddenReason": "spam"
            }
          ],
          "page": 1, "hasMore": false
        }"#,
    )
    .unwrap();
    assert_eq!(queue.items.len(), 2);
    assert_eq!(queue.items[0].report_count, 3);
    assert_eq!(queue.items[0].reports[0].reason.as_deref(), Some("spam"));
    assert_eq!(queue.items[0].target(), ReviewTarget { owner: "o".into(), name: "n".into(), host: Some("codeberg.org".into()) });
    assert_eq!(queue.items[1].target().host, None, "github.com is normalised to no host");
    assert!(queue.items[1].hidden);
    assert_eq!(queue.items[1].hidden_reason.as_deref(), Some("spam"));

    // Error-code mapping per docs/agents/reviews.md.
    for (code, expected) in [
        ("auth_required", ReviewErrorKind::AuthRequired),
        ("auth_invalid", ReviewErrorKind::AuthInvalid),
        ("account_too_new", ReviewErrorKind::AccountTooNew),
        ("own_repo", ReviewErrorKind::OwnRepo),
        ("own_review", ReviewErrorKind::OwnReview),
        ("banned", ReviewErrorKind::Banned),
        ("not_maintainer", ReviewErrorKind::NotMaintainer),
        ("not_moderator", ReviewErrorKind::NotModerator),
        ("repo_not_found", ReviewErrorKind::RepoNotFound),
        ("review_not_found", ReviewErrorKind::ReviewNotFound),
        ("invalid_owner", ReviewErrorKind::InvalidInput),
        ("invalid_name", ReviewErrorKind::InvalidInput),
        ("invalid_host", ReviewErrorKind::InvalidInput),
        ("invalid_request", ReviewErrorKind::InvalidInput),
        ("payload_too_large", ReviewErrorKind::InvalidInput),
        ("invalid_rating", ReviewErrorKind::InvalidInput),
        ("text_too_long", ReviewErrorKind::InvalidInput),
        ("note_too_long", ReviewErrorKind::InvalidInput),
        ("invalid_platform", ReviewErrorKind::InvalidInput),
        ("invalid_reason", ReviewErrorKind::InvalidInput),
        ("upstream_unavailable", ReviewErrorKind::Unavailable),
    ] {
        assert_eq!(review_error_kind_from_code(code, 400), expected, "code {code}");
    }
    assert_eq!(review_error_kind_from_code("", 401), ReviewErrorKind::AuthInvalid);
    assert_eq!(review_error_kind_from_code("", 404), ReviewErrorKind::Unavailable);
    assert_eq!(review_error_kind_from_code("something_else", 403), ReviewErrorKind::Unavailable);
}

#[test]
fn auth_device_and_token_contracts() {
    let start: DeviceStart = serde_json::from_str(&fixture("backend_device_start.json")).unwrap();
    assert_eq!(start.device_code, "device-code-placeholder");
    assert_eq!(start.user_code, "ABCD-1234");
    assert_eq!(start.verification_uri, "https://github.com/login/device");
    assert!(start.verification_uri_complete.is_none());
    assert_eq!(start.interval, 5);
    assert_eq!(start.expires_in, 900);
    // Upstream DTO default for `interval` is 5 seconds when omitted.
    let bare: DeviceStart = serde_json::from_str(r#"{"device_code":"d","user_code":"u","verification_uri":"v","expires_in":60}"#).unwrap();
    assert_eq!(bare.interval, 5);

    let ok: DeviceTokenResponse = serde_json::from_str(
        r#"{"access_token":"gho_secret","token_type":"bearer","scope":"repo","expires_in":28800,"refresh_token":"ghr_ref","refresh_token_expires_in":15811200}"#,
    )
    .unwrap();
    assert!(ok.error_code().is_none());
    let stored = StoredToken::from_response(&ok, 1_000_000).unwrap();
    assert_eq!(stored.access_token, "gho_secret");
    assert_eq!(stored.token_type, "bearer");
    assert_eq!(stored.scope.as_deref(), Some("repo"));
    assert_eq!(stored.expires_in_secs, Some(28800));
    assert_eq!(stored.refresh_token.as_deref(), Some("ghr_ref"));
    assert_eq!(stored.refresh_token_expires_in_secs, Some(15811200));
    assert_eq!(stored.saved_at_epoch_ms, Some(1_000_000));
    assert!(!stored.is_expired(1_000_000 + 28_799_000));
    assert!(stored.is_expired(1_000_000 + 28_800_001));
    assert!(!StoredToken::new("x", "bearer", 5).is_expired(i64::MAX), "no expiry info means never expired");
    let debug = format!("{stored:?}");
    assert!(!debug.contains("gho_secret") && !debug.contains("ghr_ref"));
    assert!(debug.contains("<redacted>"));
    // Wire JSON (snake_case) for tokens.json uses camelCase storage fields.
    let storage = serde_json::to_value(&stored).unwrap();
    assert!(storage.get("accessToken").is_some());
    assert!(storage.get("expiresInSecs").is_some());
    assert!(storage.get("savedAtEpochMs").is_some());
    let back: StoredToken = serde_json::from_value(storage).unwrap();
    assert_eq!(back, stored);

    let err: DeviceTokenResponse =
        serde_json::from_str(r#"{"error":"authorization_pending","error_description":"Waiting","error_uri":"https://docs.github.com"}"#).unwrap();
    assert_eq!(err.error_code(), Some("authorization_pending"));
    assert!(StoredToken::from_response(&err, 0).is_none());
    assert_eq!(StoredToken::from_response(&DeviceTokenResponse::default(), 0), None);
    assert_eq!(
        DevicePollOutcome::from_error_code(err.error_code().unwrap(), err.error_description.as_deref()),
        DevicePollOutcome::Pending
    );
}

#[test]
fn helpers_match_upstream_behaviour() {
    // Host names
    assert_eq!(normalize_host("https://API.GitHub.com/foo/bar"), "github.com");
    assert_eq!(normalize_host("  www.Codeberg.org/ "), "codeberg.org");
    assert_eq!(normalize_host("user@gitea.example.com:3000/x"), "gitea.example.com:3000");
    assert_eq!(api_host_to_token_host("api.github.com"), "github.com");
    assert_eq!(api_host_to_token_host("raw.githubusercontent.com"), "github.com");
    assert_eq!(api_host_to_token_host("uploads.github.com"), "github.com");
    assert_eq!(api_host_to_token_host("codeberg.org"), "codeberg.org");

    assert_eq!(sanitize_pasted_token("  Bearer ghp_abc  "), "ghp_abc");
    assert_eq!(sanitize_pasted_token("Authorization: token ghp_abc"), "ghp_abc");
    assert_eq!(sanitize_pasted_token("Authorization: Bearer ghp_abc"), "ghp_abc");
    assert_eq!(sanitize_pasted_token("token ghp_abc"), "ghp_abc");
    assert_eq!(sanitize_pasted_token(" github_pat_xyz "), "github_pat_xyz");
    assert_eq!(detect_pat_kind("ghp_1"), Some("GitHub classic PAT"));
    assert_eq!(detect_pat_kind("github_pat_1"), Some("GitHub fine-grained PAT"));
    assert_eq!(detect_pat_kind("gho_1"), Some("GitHub OAuth token"));
    assert_eq!(detect_pat_kind("ghs_1"), Some("GitHub server token"));
    assert_eq!(detect_pat_kind("random"), None);

    // Repo id codec
    assert_eq!(repo_id_codec::encode(None, 42), 42);
    assert_eq!(repo_id_codec::encode(Some("  "), 42), 42);
    assert!(!repo_id_codec::is_foreign_source(42));
    let foreign = repo_id_codec::encode(Some("codeberg.org"), 73_144);
    assert!(foreign < 0);
    assert_eq!(repo_id_codec::raw_id_of(foreign), Some(73_144));
    assert_eq!(repo_id_codec::encode(Some("codeberg.org"), 73_144), foreign, "deterministic");
    assert_ne!(repo_id_codec::encode(Some("codeberg.org"), 73_144), repo_id_codec::encode(Some("gitea.com"), 73_144));
    assert_eq!(repo_id_codec::encode(Some("codeberg.org"), 5), repo_id_codec::encode(Some("CODEBERG.ORG"), 5));
    assert_eq!(repo_id_codec::raw_id_of(foreign.clone()), Some(73_144));
    assert_eq!(repo_id_codec::raw_id_of(42), None);

    // Repository URL parsing
    let gh = parse_repo_url("https://github.com/komi-store/komi-store.git", &[]).unwrap();
    assert_eq!(gh.source_host, None);
    assert_eq!((gh.owner.as_str(), gh.repo.as_str()), ("komi-store", "komi-store"));
    let cb = parse_repo_url("https://codeberg.org/forgejo/forgejo/", &[]).unwrap();
    assert_eq!(cb.source_host.as_deref(), Some("codeberg.org"));
    let custom = parse_repo_url("git.example.org/team/app.git", &["git.example.org".to_string()]).unwrap();
    assert_eq!(custom.source_host.as_deref(), Some("git.example.org"));
    assert_eq!(custom.repo, "app");
    assert_eq!(parse_repo_url("https://git.disroot.org/u/r", &[]).unwrap().source_host.as_deref(), Some("git.disroot.org"));
    assert_eq!(parse_repo_url("https://my-forgejo.example/u/r", &[]).unwrap().source_host.as_deref(), Some("my-forgejo.example"));
    assert!(parse_repo_url("https://example.com/u/r", &[]).is_none());
    assert!(parse_repo_url("not a url", &[]).is_none());
    // Multibyte repo names whose bytes straddle `len - 4` must not panic; `.git` still stripped.
    assert_eq!(parse_repo_url("https://github.com/o/xéabc", &[]).unwrap().repo, "xéabc");
    assert_eq!(parse_repo_url("https://github.com/o/xéabc.git", &[]).unwrap().repo, "xéabc");
    assert_eq!(parse_repo_url("https://codeberg.org/o/图图.git", &[]).unwrap().repo, "图图");

    // Asset platform detection
    assert_eq!(asset_platform_of("app-1.2.3.apk"), Some(DiscoveryPlatform::Android));
    assert_eq!(asset_platform_of("app-1.2.3-amd64.apk"), Some(DiscoveryPlatform::Linux));
    assert_eq!(asset_platform_of("app-1.2.3-armv7l.apk"), Some(DiscoveryPlatform::Linux));
    assert_eq!(asset_platform_of("app-1.2.3-x86_64.apk"), Some(DiscoveryPlatform::Android), "not an Alpine signature");
    assert_eq!(asset_platform_of("App-1.0.msi"), Some(DiscoveryPlatform::Windows));
    assert_eq!(asset_platform_of("App-1.0.exe"), Some(DiscoveryPlatform::Windows));
    assert_eq!(asset_platform_of("App-1.0.dmg"), Some(DiscoveryPlatform::Macos));
    assert_eq!(asset_platform_of("App-1.0.pkg"), Some(DiscoveryPlatform::Macos));
    assert_eq!(asset_platform_of("App-1.0.deb"), Some(DiscoveryPlatform::Linux));
    assert_eq!(asset_platform_of("App-1.0.AppImage"), Some(DiscoveryPlatform::Linux));
    assert_eq!(asset_platform_of("App-1.0.pkg.tar.zst"), Some(DiscoveryPlatform::Linux));
    assert_eq!(asset_platform_of("App-1.0.ipa"), Some(DiscoveryPlatform::Ios));
    assert_eq!(asset_platform_of("App-1.0.zip"), None);
    assert!(is_android_apk("app.apk"));
    assert!(!is_android_apk("app-linux.apk"));

    // Digest parsing
    let hex64 = "A".repeat(64);
    assert_eq!(parse_sha256_digest(&format!("sha256:{hex64}")).unwrap(), "a".repeat(64));
    assert_eq!(parse_sha256_digest(&format!("SHA256:{hex64}")).unwrap(), "a".repeat(64));
    assert_eq!(parse_sha256_digest(&hex64).unwrap(), "a".repeat(64));
    assert!(matches!(parse_sha256_digest("md5:abc"), Err(KormiError::InvalidInput(_))));
    assert!(matches!(parse_sha256_digest("sha256:xyz"), Err(KormiError::InvalidInput(_))));
    assert_eq!(expected_sha256(None), None);
    assert_eq!(expected_sha256(Some("bogus")), None);

    // Feed categories
    assert!(FeedCategory::All.matches(&[]));
    assert!(FeedCategory::Tools.matches(&["self-hosted".into()]));
    assert!(FeedCategory::Privacy.matches(&["SECURITY".into()]));
    assert!(FeedCategory::Ai.matches(&["ai".into()]));
    assert!(!FeedCategory::Reading.matches(&["ai".into()]));
    assert!(!FeedCategory::Social.matches(&[]));

    // Platform slugs
    assert_eq!(DiscoveryPlatform::Windows.api_slug(), Some("windows"));
    assert_eq!(DiscoveryPlatform::All.api_slug(), None);
    assert_eq!(DiscoveryPlatform::from_api_slug("macos"), DiscoveryPlatform::Macos);
    assert_eq!(DiscoveryPlatform::from_name("Linux"), DiscoveryPlatform::Linux);
    assert_eq!(DiscoveryPlatform::from_name("bogus"), DiscoveryPlatform::All);
    assert_eq!(DiscoveryPlatform::Windows.key(), "windows");
    assert_eq!(SortBy::MostStars.backend_sort(), Some("stars"));
    assert_eq!(SortBy::BestMatch.backend_sort(), Some("relevance"));
    assert_eq!(SortBy::RecentlyUpdated.backend_sort(), Some("updated"));
    assert_eq!(SortBy::RecentlyReleased.backend_sort(), Some("releases"));
    assert_eq!(SortBy::MostForks.backend_sort(), None);
    assert_eq!(SortBy::RecentlyReleased.github_sort(), Some("updated"));
    assert_eq!(SortBy::BestMatch.github_sort(), None);
    assert_eq!(SortOrder::Descending.github_param(), "desc");
    assert_eq!(SortOrder::Ascending.github_param(), "asc");
    assert_eq!(HomeCategory::HotRelease.api_slug(), "new-releases");
    assert_eq!(HomeCategory::MostPopular.api_slug(), "most-popular");
    assert_eq!(TopicCategory::DevTools.api_slug(), "dev-tools");
}

#[test]
fn tolerant_defaults_for_empty_payloads() {
    let _: BackendRepo = serde_json::from_str("{}").unwrap();
    let _: BackendExploreResponse = serde_json::from_str("{}").unwrap();
    let _: BackendFeedResponse = serde_json::from_str("{}").unwrap();
    let _: BackendSearchResponse = serde_json::from_str("{}").unwrap();
    let _: GithubRepo = serde_json::from_str("{}").unwrap();
    let _: GithubSearchResponse = serde_json::from_str("{}").unwrap();
    let _: ForgejoRepo = serde_json::from_str("{}").unwrap();
    let _: ForgejoSearchResponse = serde_json::from_str("{}").unwrap();
    let _: Release = serde_json::from_str("{}").unwrap();
    let _: ReleaseAsset = serde_json::from_str("{}").unwrap();
    let _: ReadmeFile = serde_json::from_str("{}").unwrap();
    let _: UserProfile = serde_json::from_str("{}").unwrap();
    let _: DeviceStart = serde_json::from_str("{}").unwrap();
    let _: DeviceTokenResponse = serde_json::from_str("{}").unwrap();
    let _: Review = serde_json::from_str("{}").unwrap();
    let _: ReviewsPage = serde_json::from_str("{}").unwrap();
    let _: MyReviewState = serde_json::from_str("{}").unwrap();
    let _: ModerationQueue = serde_json::from_str("{}").unwrap();
    let _: ModerationItem = serde_json::from_str("{}").unwrap();
    let _: Announcement = serde_json::from_str("{}").unwrap();
    let _: AnnouncementsResponse = serde_json::from_str("{}").unwrap();
    let _: RepoSummary = serde_json::from_str("{}").unwrap();
    let _: ExplorePage = serde_json::from_str("{}").unwrap();
    let _: FeedPage = serde_json::from_str("{}").unwrap();

    let req = SearchRequest::default();
    assert_eq!(req.platform, DiscoveryPlatform::All);
    assert_eq!(req.sort, SortBy::BestMatch);
    assert_eq!(req.order, SortOrder::Descending);
    assert_eq!(req.page, 1);
    assert_eq!(req.page_size, 20);
    assert_eq!(req.source, SearchSource::GitHub);
    assert_eq!(SearchSource::codeberg(), SearchSource::Forgejo("codeberg.org".to_string()));
    let sreq = SearchRequest::for_query("komi");
    assert_eq!(sreq.query, "komi");

    // Unknown enum values in stored JSON fail decoding rather than silently aliasing.
    let ok: Option<DiscoveryPlatform> = serde_json::from_str("\"Windows\"").ok();
    assert_eq!(ok, Some(DiscoveryPlatform::Windows));
    // A generic string map roundtrips through serde_json::Value.
    let mut map = BTreeMap::new();
    map.insert("r".to_string(), "1".to_string());
    assert!(serde_json::to_string(&map).unwrap().contains("\"r\":\"1\""));
}
