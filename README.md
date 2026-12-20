# Kormi Store — kormi-store for Windows

[![GitHub](https://img.shields.io/badge/GitHub-flyme2venus%2Fkormi--store-181717?logo=github)](https://github.com/flyme2venus/kormi-store)

**Kormi Store** (`kormi-store`) is a native Windows desktop client and Rust rewrite of
[Komi Store](https://github.com/komi-store/komi-store): discover, browse, install and review
open-source desktop apps published as releases on GitHub, Codeberg and Forgejo forges.
Source code, issues and releases live at <https://github.com/flyme2venus/kormi-store>.

`kormi-store` is a Rust rewrite of the Komi Store desktop UI on top of
[CPUI](https://github.com/DEEIX-AI/cpui) 0.4.0. It renders entirely on the CPU, uses system fonts
and ships as a single executable of roughly 13 MB — no JVM, WebView or GPU required. Upstream
Komi Store attribution and API contracts remain intact (see [License](#license)).

## Features

The current app (`v0.1.2`) includes:

- **Shell** — Manga-styled sidebar (expanded, or an icon rail on narrow windows) with Explore,
  Top Charts, Search, Library, Favourites, Starred, Recently viewed and Tweaks, plus an Account
  row (avatar/login when signed in, "Sign in" otherwise); back/forward history; in-window menu bar
  (File / Go / Help); `Ctrl+F` jumps to Search and focuses the field, `Esc` or `Backspace` (and
  mouse back/forward) navigates history. The chosen window size/position is persisted in
  `window.json` (clamped on load, debounced 500 ms, flushed on close/quit).
- **Tray icon and notifications** — the packaged app icon in the notification area with a
  Show / Quit menu (clicking the tray icon or Show focuses the window; the menu follows the UI
  language). Native notifications report a started installer and newly found updates; clicking
  one focuses the main window.
- **Explore** — paginated discovery feed with platform filters (All, Android, Windows, macOS,
  Linux) and categories (All, AI, Privacy, Networking, Media, Social, Reading, Tools). Repo
  cards show avatars, stamps (New, rank, trending), an Installed pill, a favourite heart and
  star / download / rating stats, with a context menu (open on the forge, toggle favourite); grid
  or list layout.
- **Top Charts** — Trending, Releases and Popular tabs plus topic chips (Privacy, Media,
  Productivity, Networking, DevTools), following the selected platform.
- **Search** — CPUI text field with IME support, sort options (best match, most stars, recently
  updated, recently released), platform filter, persisted recent-search history, pagination.
  A source selector searches GitHub (Komi Store backend with direct-GitHub fallback), the bundled
  Forgejo/Gitea hosts (Codeberg, gitea.com, Disroot) or custom hosts you add; the chosen source
  is remembered in `window.json` and resets to GitHub if its host is removed.
- **Repository Details** — summary and stats, README rendered from Markdown (including
  asynchronously loaded, cached images), What's New / release notes, release list and release
  picker, stable / pre-release channel toggle, Windows asset picker (`.msi` / `.exe`,
  architecture-aware classification, `.exe` preference), download with progress, optional
  SHA-256 verification, cooperative cancellation (stops the transfer and removes the partial file)
  and mirror fallback, installer launch with UAC, launch / uninstall for matched installed apps,
  task cancellation and refresh cooldown. Links in the README only ever open `http(s)` URLs.
- **README outline and anchors** — a heading outline popover in the README toolbar and working
  `#fragment` links (including duplicate-heading suffixes): picking an entry or clicking an
  anchor link scrolls to that heading, and a missing heading shows a toast instead of opening
  the browser.
- **Translation (README and release notes)** — translate the README or the selected release's
  notes into the target language (follows the UI language by default), switch between original
  and translation, and optionally auto-translate both. Providers: Google, Youdao, LibreTranslate,
  DeepL and Microsoft Translator, with per-provider validation and a small bounded in-memory
  cache; documents over 200,000 characters are rejected locally.
- **Reviews and ratings** — rating summary and review list on Details with sort (Top, Newest,
  Highest rated, Lowest rated), star filter, pagination, up/down votes, expandable long reviews,
  report dialog (reason + note) and sign-in prompts. Signed-in users can write, edit and delete
  their own review (rating, text, app version, platform label) and votes / own review reload
  after sign-in or sign-out.
- **Account and sign-in** — three sign-in methods: browser web OAuth (PKCE S256 + handoff, with
  watchdog, 11-minute timeout, paste-callback fallback and an on-disk pending request so a
  cold-start `githubstore://auth?...` callback still completes), GitHub device flow (backend
  first, direct GitHub fallback, slow-down / backoff handling) and a personal access token
  (format check, live GitHub validation, optimistic fallback offline). The Account screen shows
  the profile, rate-limit status and the user's repositories with load-more, plus sign-out with
  confirmation. Tokens are encrypted with Windows DPAPI and never shown again; host tokens are
  only displayed in redacted form.
- **Starred repositories** — local starred list with search and sort (recently added, name, most
  stars), star toggles on Details, optimistic remote sync to GitHub when signed in (rolled back
  on failure unless superseded), reconciliation with GitHub when a Details page opens, and
  "Import GitHub stars" (up to 500 entries, partial-import reporting); the Starred screen also
  supports removal and star counts.
- **Library** — installed apps tracked by Kormi Store and matched against Windows Uninstall
  registry entries; active downloads/installs with progress; update checks per app or for all;
  launch, uninstall, open details, remove a record; search and sort. Installed apps are scanned
  at startup, after installs/uninstalls, and when you refresh the Library.
- **Favourites and Recently viewed** — local lists. Favourites supports search, sort (recently
  added / name) and removal; Recently viewed records repositories as they are opened (latest
  50), with per-item removal and clear-all. Local store writes are queued on one FIFO worker so
  rapid toggles land on disk in order.
- **Repository pages (GitHub)** — Issues and Pull requests screens pushed from Details, with
  Open / Closed filters, pagination (30 per page, up to 10 pages), labels with contrast-aware
  colours, author avatars, draft/merged/closed badges, relative dates and an "open on GitHub"
  action. Forgejo repositories show an explanatory unavailable state.
- **Developer profiles** — a Developer Profile screen (pushed from Details and other author
  links) with avatar, name, login, bio, company, location, blog link, join date, followers /
  following / public repositories and a paginated repository grid; results are held in a small
  bounded cache with a 10-minute TTL.
- **Hidden repositories** — hide a repository from Details (with confirmation): it is removed
  immediately from Explore, Top Charts and Search results, and listed under Tweaks → Storage with
  Unhide and Unhide all.
- **Sources and host tokens** — Tweaks → Sources manages custom Forgejo/Gitea hosts (syntax
  validation, built-in and duplicate rejection, removal with confirmation) and per-host access
  tokens (optional display name, redacted masked list, confirmation before delete). Host tokens
  are stored encrypted, sent only to their own host (Forgejo API calls and download requests,
  including hosts with an explicit `:port`), and removing a host that owns a token removes both.
- **Tweaks** — Appearance (Manga or Classic personality, System / Light / Dark and Manga paper
  Day / Night / Nord, five accents, Classic AMOLED true black, grid or list cards, optional
  scrollbars, content width), Language (English, 简体中文, Follow system; first launch
  auto-detects the Windows display language), Translation (provider credentials, target language,
  auto-translate), Connectivity (proxy mode None / System / HTTP / SOCKS5 with host, port and
  optional credentials; test and save; read-only Windows system proxy readout; download mirror
  Auto / Direct / Custom), Sources, Storage & data (cache size and clearing, downloaded-installer
  folder, hidden repositories, clear viewed history), About (version, links, license note).
- **Classic personality (preview)** — an approximate Material 3-style Classic palette (soft
  rounded corners, elevation shadows, tonal accents) alongside Manga: Light / Dark / System,
  AMOLED true black and five accent colours, persisted in settings. Manga remains the default.
- **Local-first storage** — plain JSON under `%LOCALAPPDATA%\Kormi-Store-Rust\` (tokens are
  DPAPI-encrypted); see [Storage](#storage).
- **Deep links and single instance** — `githubstore://` routes (home, apps, repo, search,
  favourites, recent, tweaks/about/licenses/feedback, auth callbacks), `https://github.com/...`
  repo links and `https://github-store.org/app/?repo=...` links are dispatched; a second launch
  forwards its arguments to the running window. The protocol handler is registered under HKCU
  when missing.
- **English and Simplified Chinese** UI.

### Not in the app yet

- **Classic personality full fidelity** — the Classic palette is an approximation of upstream's
  Material 3 TonalSpot generation (and Manga-only paper choices are left untouched while Classic
  is active).
- **Adaptive list–detail layout** — wide windows still push Details as a separate screen instead
  of splitting into a list pane plus a live detail pane (Explore / Top Charts / Search /
  Library).
- **Moderation and replies** — the upstream review moderation queue, moderator actions and review
  replies are not ported (deleting/reporting your own review and reporting others are).
- **Announcements and extra screens** — announcements / What's New history, the repository
  Security advisories page, the standalone Markdown viewer, and skipped-update management are not
  wired into the UI.
- **External import / adopt** — upstream's external import screen is Android-only; adopting
  installs that Kormi Store did not install, and WinGet / Scoop manifests, are still planned.
- **Remaining upstream locales** — Komi Store ships 14 locales; kormi-store currently ships English
  and Simplified Chinese.
- **Self-update** for `kormi-store` itself.

## Build and run

Requirements: Windows 10 or later (64-bit), Rust 1.89+ with the MSVC toolchain (Visual Studio
Build Tools with the C++ workload). Run from the `kormi-store` directory:

```powershell
cargo run -p kormi-store                    # debug build (keeps the console and line tables)
cargo build --release -p kormi-store        # release build -> target\release\kormi-store.exe
cargo test --workspace                      # unit tests
```

The release profile uses `opt-level = "s"`, fat LTO, one codegen unit, `strip = true` and
`panic = "abort"` (with `cpui-render` at `opt-level = 2`), so the first release build takes a
while and produces one executable of about 12–13 MB.

### Packaging

Windows installers (NSIS setup `.exe`, WiX `.msi`) are configured in `Packager.toml` and built
with [cargo-packager](https://github.com/crabnebula-dev/cargo-packager) 0.11.x:

```powershell
cargo install cargo-packager --locked
cargo packager --release -p kormi-store --formats nsis   # target\release\kormi-store_0.1.2_x64-setup.exe
cargo packager --release -p kormi-store --formats wix    # target\release\kormi-store_0.1.2_x64_en-US.msi
```

See [`packaging/README.md`](packaging/README.md) for prerequisites, the installer behaviour,
code signing (certificate, custom sign command, SignPath Foundation), `githubstore://` protocol
registration, icon provenance and release checks. `packaging\verify.ps1` is a read-only check
for the built exe, icons and installers.

## Storage

Data lives in `%LOCALAPPDATA%\Kormi-Store-Rust\` (the app falls back to `%TEMP%\Kormi-Store-Rust`
if that folder cannot be written):

| Entry | Contents |
|---|---|
| `settings.json` | Appearance and personality (Manga / Classic, accent, AMOLED), language, proxy, mirror, install preferences, translation provider settings, custom forge hosts, hidden/seen repositories |
| `favourites.json`, `starred.json` | Saved repository cards (favourites and local stars / imported GitHub stars) |
| `recently_viewed.json`, `search_history.json` | Recently viewed repositories (max 50) and search history (max 20) |
| `installed_cache.json` | Apps installed through Kormi Store and their update state |
| `tokens.json` | GitHub session token and per-host Forgejo access tokens, encrypted with Windows DPAPI (`KOMI-DPAPI-1` envelope kept from earlier builds; a legacy plaintext file is read and re-encrypted on the next save) |
| `window.json` | Window size and position plus the selected search source |
| `oauth_pending.txt` | In-flight web sign-in request (state, start time, authorize URL) so a cold-start auth callback can finish; removed on completion, cancel or expiry |
| `cache\` | TTL-cached API responses, plus `cache\images\` for avatars and README images |
| `downloads\` | Downloaded installers, cached until cleared |

The NSIS uninstaller offers to delete `%LOCALAPPDATA%\Kormi-Store-Rust`; the MSI leaves it in
place.

## Architecture

Workspace members live under `crates/`:

| Crate | Role |
|---|---|
| `kormi-store` | Binary `kormi-store`. Immediate-mode CPUI app: `app.rs` (state, actions, background orchestration, `App` implementation and Markdown `paint`), `ui/*` screen renderers, `markdown.rs` (Markdown view, outline/anchors and links built on the vendored Winc crates), `images.rs` (async avatar / README image loading and bounded caches), `account.rs`, `reviews.rs`, `starred.rs`, `profile.rs`, `repopages.rs`, `sources.rs`, `translate.rs` (pure flows and state), `deeplink.rs` (routing + pending OAuth record), `prefs.rs` (`window.json`), `bg.rs` (worker messages), `theme.rs`, `i18n.rs`, `state.rs`, `nav.rs`. |
| `kormi-core` | UI-free foundation: blocking API client (Komi Store backend, GitHub REST fallback, Forgejo), serde models, plain-JSON `Store` with TTL cache, mirrors, Windows proxy detection, Windows integration (Uninstall registry scan, installed-app matching, installer launch, uninstall, `githubstore://` parser/protocol helpers, single-instance argument parsing), web-OAuth/PKCE/device-flow helpers, review and translation clients, token stores (plain file and DPAPI). |
| `winc-preview`, `winc-typeset`, `winc-syntax`, `winc-emoji`, `winc-i18n`, `winc-core` | Pruned, vendored subsets of Winc crates (GPL-3.0-or-later): Markdown parsing and image/SVG decoding, typesetting, syntax highlighting and text helpers. |
| `cpui`, `cpui-render`, `cpui-desktop`, `cpui-notify` (crates.io, `=0.4.0`) | CPU-rendered UI toolkit, renderer, desktop integration (single instance, tray) and notifications. |

UI code declares widgets from borrowed state and pushes `Action` values; `KormiApp` applies them
after the UI pass. Blocking work (network, downloads, image decoding, registry scans, file I/O)
runs on `std::thread` workers and reports back over `mpsc` channels, waking the UI through the
CPUI waker. Local-store read-modify-write mutations (favourites, recent, history, starred,
installed records, hidden repos, settings) are queued on one FIFO store-writer thread so rapid
actions apply in order without lost updates. There is no async runtime.

Reference material in this workspace:

- [`PLAN.md`](PLAN.md) — architecture and working agreement.
- [`docs/ui-spec.md`](docs/ui-spec.md) — UI specification extracted from the upstream Komi Store
  source (screens, tokens, deep links, strings).

Upstream projects (reference clones kept outside this workspace, never modified):
[Winc](https://github.com/DEEIX-AI/Winc) · [CPUI](https://github.com/DEEIX-AI/cpui) ·
[Komi Store](https://github.com/komi-store/komi-store).

## License

Kormi Store (`kormi-store`) is licensed under the **GNU General Public License, version 3 or (at
your option) any later version** (`GPL-3.0-or-later`). Kormi Store is a Windows rewrite of
[Komi Store](https://github.com/komi-store/komi-store). See [`LICENSE`](LICENSE) for the full text
and [`NOTICE`](NOTICE) for the complete third-party attribution. In summary:

- **Komi Store** (<https://github.com/komi-store/komi-store>) — licensed under the Apache
  License, Version 2.0. Design tokens, UI strings, API contracts and the application icon are
  ported from it; see `packaging/README.md` for icon provenance.
- **Winc** (<https://github.com/DEEIX-AI/Winc>), Copyright 2026 Chenyme and DEEIX AI — licensed
  under GPL-3.0-or-later. The vendored `crates/winc-*` crates are derived from Winc and
  modified (pruned to what kormi-store needs); the GPL Markdown engine is why the combined work is
  distributed under GPL-3.0-or-later.
- **CPUI** (<https://github.com/DEEIX-AI/cpui>), Copyright 2026 Chenyme and DEEIX AI — licensed
  under the Apache License, Version 2.0. Used as a dependency (`cpui` / `cpui-render` 0.4.0).

The combined work is distributed under GPL-3.0-or-later. When redistributing binaries, include
`LICENSE` and `NOTICE` and make the corresponding source available.
