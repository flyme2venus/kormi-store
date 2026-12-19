//! Mock-server tests proving GitHub bearer tokens only go to the configured GitHub API host and
//! that crafted owner/path inputs cannot pivot requests (or the token) to another host.

mod common;

use common::*;
use kormi_core::*;

#[test]
fn relative_github_calls_get_bearer_and_crafted_inputs_never_reach_other_hosts() {
    let api = MockServer::start(|req| match (req.method.as_str(), req.path()) {
        ("GET", "/repos/owner/repo") => MockResponse::json(
            200,
            r#"{"id":1,"name":"repo","full_name":"owner/repo","owner":{"login":"owner","avatar_url":"https://avatars.example/o"},"default_branch":"main","html_url":"https://github.com/owner/repo","stargazers_count":1,"forks_count":0,"open_issues_count":0}"#,
        ),
        ("GET", "/user") => MockResponse::json(200, r#"{"login":"octocat","id":1}"#),
        _ => MockResponse::json(404, r#"{"message":"Not Found"}"#),
    });
    let evil = MockServer::start(|_| MockResponse::json(200, r#"{"stolen":true}"#));

    let client = KormiClient::with_config(test_config(&closed_local_base(), &api.base())).unwrap();
    client.set_github_token(Some("ghp_relative_secret"));

    // (a) Normal relative GitHub API calls keep Authorization: Bearer on the configured host.
    let repo = client.github_repo("owner", "repo").unwrap();
    assert_eq!(repo.full_name, "owner/repo");
    let req = api.last();
    assert_eq!(req.method, "GET");
    assert_eq!(req.path(), "/repos/owner/repo");
    assert_eq!(req.header("authorization"), Some("Bearer ghp_relative_secret"));
    assert_eq!(req.header("accept"), Some("application/vnd.github+json"));
    assert_eq!(req.header("x-github-api-version"), Some("2022-11-28"));

    let me = client.fetch_authenticated_user().unwrap();
    assert_eq!(me.login, "octocat");
    assert_eq!(api.last().header("authorization"), Some("Bearer ghp_relative_secret"));

    // (b) A crafted owner that looks like an absolute URL is percent-encoded into a path on the
    // configured API host; the other host is never contacted and never sees the token.
    let crafted_owner = format!("{}/steal", evil.base());
    let result = client.github_repo(&crafted_owner, "x");
    assert!(matches!(result, Err(KormiError::Http { status: 404, .. })), "{result:?}");
    assert_eq!(evil.count(), 0, "crafted absolute URL must not reach another host");
    let req = api.last();
    assert_eq!(req.header("authorization"), Some("Bearer ghp_relative_secret"));
    assert!(
        req.path().starts_with("/repos/http%3A%2F%2F127.0.0.1%3A"),
        "encoded owner must stay on the configured API host: {}",
        req.path()
    );

    // Listing endpoints percent-encode the account the same way.
    let crafted_account = format!("{}/steal", evil.base());
    assert!(matches!(client.list_starred(&crafted_account, 1, 100), Err(KormiError::Http { status: 404, .. })));
    assert_eq!(evil.count(), 0);
    assert_eq!(api.last().header("authorization"), Some("Bearer ghp_relative_secret"));
    assert!(api.last().path().starts_with("/users/http%3A%2F%2F127.0.0.1%3A"));

    // Without a token the same relative call carries no Authorization header at all.
    client.set_github_token(None);
    client.github_repo("owner", "repo").unwrap();
    assert_eq!(api.last().header("authorization"), None);
    assert_eq!(evil.count(), 0);
}
