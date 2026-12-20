//! Live network smoke tests, ignored by default so `cargo test -p kormi-core` stays offline.
//!
//! Run with:
//! `cargo test -p kormi-core --test live_smoke -- --ignored --nocapture`

use std::fs;

use kormi_core::*;

#[test]
#[ignore = "hits the live GitHub API and the Komi backend"]
fn live_github_and_backend_smoke() {
    let client = KormiClient::new();

    // Direct GitHub REST.
    let repo = client.github_repo("komi-store", "komi-store").expect("github repo");
    assert_eq!(repo.full_name, "komi-store/komi-store");
    assert_eq!(repo.id, 1_101_281_251);
    assert!(repo.stargazers_count > 1000, "stars: {}", repo.stargazers_count);

    let releases = client.github_releases("komi-store", "komi-store", 2).expect("github releases");
    assert!(!releases.is_empty());
    assert!(releases[0].assets.iter().any(|a| a.name.ends_with(".msi") || a.name.ends_with(".exe")));

    let readme = client.github_readme("komi-store", "komi-store").expect("github readme");
    assert!(readme.content.contains("Komi Store"));
    assert_eq!(readme.path, "README.md");

    let user = client.github_user("komi-store").expect("github user");
    assert_eq!(user.login, "komi-store");

    // Backend-first search with the real backend.
    let search = client
        .search(&SearchRequest {
            query: "komi".into(),
            sort: SortBy::MostStars,
            ..Default::default()
        })
        .expect("search");
    assert!(!search.items.is_empty());
    assert!(search.items.iter().any(|r| r.full_name == "komi-store/komi-store"));

    // Backend endpoints.
    let backend_repo = client.get_repo("komi-store", "komi-store", None).expect("get_repo");
    assert_eq!(backend_repo.full_name, "komi-store/komi-store");
    let explore = client.explore("komi", DiscoveryPlatform::All, 1).expect("explore");
    assert!(!explore.repos.is_empty());
    let feed = client.get_feed(DiscoveryPlatform::Windows, 1).expect("feed");
    assert!(!feed.items.is_empty());
    let backend_readme = client
        .get_readme("komi-store", "komi-store", "main", None)
        .expect("get_readme")
        .expect("readme present");
    assert!(backend_readme.from_backend);
    assert!(backend_readme.content.contains("Komi Store"));
    let backend_releases = client
        .get_releases("komi-store", "komi-store", None, false)
        .expect("get_releases");
    assert!(!backend_releases.is_empty());
    let announcements = client.get_announcements().expect("announcements");
    assert!(!announcements.items.is_empty());

    println!(
        "live smoke OK: github stars={} releases={} readme={}B; search origin={:?} items={} total={:?}; backend repo stars={} explore={} feed={} releases={} announcements={}",
        repo.stargazers_count,
        releases.len(),
        readme.content.len(),
        search.origin,
        search.items.len(),
        search.total_count,
        backend_repo.stargazers_count,
        explore.repos.len(),
        feed.items.len(),
        backend_releases.len(),
        announcements.items.len(),
    );
}

#[test]
#[ignore = "hits the network (GitHub release asset download)"]
fn live_download_smoke() {
    let client = KormiClient::new();
    let releases = client.github_releases("komi-store", "komi-store", 1).expect("github releases");
    let asset = releases[0]
        .assets
        .iter()
        .filter(|a| a.digest.as_deref().unwrap_or("").starts_with("sha256:") && a.size > 0 && a.size <= 5 * 1024 * 1024)
        .min_by_key(|a| a.size)
        .expect("a small asset with a sha256 digest");
    let dir = std::env::temp_dir().join(format!("kormi-core-live-download-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let dest = dir.join(&asset.name);
    let mut last = 0u64;
    let outcome = client
        .download_asset(&asset.browser_download_url, &dest, asset.digest.as_deref(), |p| {
            last = p.downloaded;
        })
        .expect("download");
    assert!(outcome.digest_verified, "digest should verify");
    assert_eq!(outcome.bytes, asset.size);
    assert_eq!(outcome.sha256, parse_sha256_digest(asset.digest.as_deref().unwrap()).unwrap());
    assert_eq!(last, asset.size);
    assert_eq!(fs::metadata(&dest).unwrap().len(), asset.size);
    println!(
        "live download OK: {} ({} bytes, sha256 verified)",
        asset.name, outcome.bytes
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "hits the live GitHub API (stablyai/orca v1.4.315 asset selection)"]
fn live_orca_release_chooses_setup_installer() {
    let client = KormiClient::new();
    let releases = client
        .github_releases("stablyai", "orca", 100)
        .expect("fetch stablyai/orca releases");
    let release = releases
        .iter()
        .find(|r| r.tag_name == "v1.4.315")
        .expect("stablyai/orca v1.4.315 release present");
    let x64 = choose_windows_asset_with_priority(&release.assets, WindowsArch::X64, false)
        .expect("x64 installer asset");
    assert_eq!(x64.name, "orca-windows-setup.exe", "x64 must pick the real installer, not orca-runtime-win32-x64.exe");
    let arm64 = choose_windows_asset_with_priority(&release.assets, WindowsArch::Arm64, false)
        .expect("arm64 installer asset");
    assert_eq!(arm64.name, "orca-windows-setup-arm64.exe");
    let runtime_x64 = release
        .assets
        .iter()
        .find(|a| a.name == "orca-runtime-win32-x64.exe")
        .expect("orca-runtime-win32-x64.exe present");
    assert_eq!(classify_windows_asset(&runtime_x64.name), WindowsAssetKind::Other, "runtime payload is not installable");
    assert_eq!(classify_windows_asset("orca-windows-setup.exe"), WindowsAssetKind::Exe);
    println!(
        "live Orca v1.4.315 OK: x64={} ({} bytes), arm64={} ({} bytes); runtime payload classified Other",
        x64.name, x64.size, arm64.name, arm64.size
    );
}
