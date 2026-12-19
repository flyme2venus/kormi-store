# Packaging komi-win (Komi Store for Windows)

This directory holds the Windows packaging assets for `komi-win`:

| Path | Purpose |
|---|---|
| `../Packager.toml` | [cargo-packager](https://github.com/crabnebula-dev/cargo-packager) configuration (NSIS `.exe` + WiX `.msi`) |
| `icons/` | App / installer icons (multi-size `.ico` and PNGs) |
| `verify.ps1` | Read-only sanity check for the release exe, icons and built installers |
| `README.md` | This document |

The binary is `komi-win.exe`, built from package `komi-app` (`crates/komi-app`). It is a single
self-contained executable: CPUI renders on the CPU, fonts come from the system, and there is no
JVM, WebView or additional runtime file to ship.

## 1. Prerequisites

- **Windows 10 (64-bit) or later.** CPUI's minimum supported Windows version is Windows 10
  (`cpui/docs/versioning.md`); Windows 11 is fine too.
- **Rust 1.89 or newer** (workspace `rust-version = "1.89"`, edition 2024). Install from
  <https://rustup.rs>.
- **A Windows Rust toolchain** — either is supported:
  - **MSVC:** `x86_64-pc-windows-msvc` (the usual rustup host on Windows) with the Visual
    Studio 2022 Build Tools, the "Desktop development with C++" workload and the Windows SDK
    (`rc.exe` embeds the icon and version resource through `winresource`).
  - **GNU:** `x86_64-pc-windows-gnu` with MinGW-w64, including `windres` (used by
    `crates/komi-app/build.rs` to embed the icon and version resource). The current 0.1.0
    release exe and both installers were built with this toolchain (rustc 1.98.1).
- **cargo-packager 0.11.8** (only needed for installers; the config targets the 0.11.x schema),
  installed with:
  ```powershell
  cargo install cargo-packager --version 0.11.8 --locked
  ```
- Network access on the **first** packaging run. cargo-packager downloads its own installer
  tools into `%LOCALAPPDATA%\.cargo-packager`:
  - NSIS 3.09 plus the `ApplicationID` plugin and `nsis_tauri_utils.dll`, and
  - the WiX 3.11 binaries (`candle.exe` / `light.exe`, which need the .NET Framework that ships
    with Windows 10/11).
- No administrator rights are needed to build, or to run the NSIS installer. Installing the
  `.msi` elevates (it is a per-machine MSI).

## 2. Build the app

Run from the `komi-win` workspace root (the directory containing `Cargo.toml`):

```powershell
cargo run -p komi-app                                # debug build with console output
cargo build --release -p komi-app                    # release build
cargo test --workspace                               # unit tests
```

The release executable lands at `target\release\komi-win.exe`.

The release profile in the root `Cargo.toml` is tuned for a small single-file binary:

```toml
[profile.release]
opt-level = "s"
lto = "fat"
codegen-units = 1
strip = true
panic = "abort"
```

`cpui-render` overrides `opt-level = 2` for acceptable rendering speed. The result is roughly
**13 MB**: the current 0.1.0 `target\release\komi-win.exe` is 13,273,600 bytes (12.66 MiB),
SHA-256 `a69e7e37a12e3b232d1ac08d0840885a5e10d269e5430f8d31de673a706cef0c`. Because
`lto = "fat"` and `panic = "abort"` are enabled, the release build is slow and the process
aborts instead of unwinding on a panic; debug builds keep line tables and the console
subsystem.

Release-only Windows presentation is wired in `crates/komi-app`: `main.rs` starts with
`#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` (PE subsystem Windows GUI,
no console window), sets the AppUserModelID and CPUI window icon from `packaging/icons/icon.png`,
and `build.rs` embeds `packaging/icons/icon.ico` plus the `VERSIONINFO` resource (ProductName
`Komi Store`, FileVersion/ProductVersion `0.1.0`) into `komi-win.exe` via `windres` (GNU) or
`winresource`/`rc.exe` (MSVC). `packaging\verify.ps1` confirms the subsystem, version resource
and icons. The packager only wraps the executable it finds in `target\release`; it does not
modify it.

## 3. Package with cargo-packager

`Packager.toml` lives at the workspace root. `before-packaging-command` runs
`cargo build --release -p komi-app` for you, so a separate release build is optional.

```powershell
# from komi-win/
cargo packager --release -p komi-app --formats nsis   # NSIS setup .exe
cargo packager --release -p komi-app --formats wix    # WiX .msi
cargo packager --release -p komi-app                  # both formats (formats = ["nsis", "wix"])
```

The MSI format is named **`wix`** in cargo-packager and on the command line (not `msi`).
Outputs are written to `target\release\`:

| Format | File | Behaviour |
|---|---|---|
| `nsis` | `komi-win_0.1.0_x64-setup.exe` | Per-user install into `%LOCALAPPDATA%\Komi Store`, no administrator prompt. Start Menu shortcut, optional desktop shortcut on the finish page. Uninstaller offers to delete `%LOCALAPPDATA%\Komi-Store-Rust` (via `appdata-paths`). Installs the `githubstore://` handler under `HKCU`. |
| `wix` | `komi-win_0.1.0_x64_en-US.msi` | Per-machine MSI into `Program Files\Komi Store`, requires elevation. Start Menu + desktop shortcuts. Installs the `githubstore://` handler under `HKLM`. One MSI per language in `[wix] languages`. |

The file names are fixed by cargo-packager from the **binary name** (`komi-win`), the version,
the architecture (`x64`) and, for MSI, the language. `ProductName` in Add/Remove Programs is
`Komi Store` (`product-name`).

### Current 0.1.0 artifacts (built 2026-12-19, unsigned)

| Artifact | Size | SHA-256 |
|---|---|---|
| `target\release\komi-win_0.1.0_x64-setup.exe` | 6,084,798 bytes (5.80 MiB) | `ab7fe41baaf59cfeb2692d0aadb723d972234b8517e3e27eae54d7ab719062ae` |
| `target\release\komi-win_0.1.0_x64_en-US.msi` | 6,688,768 bytes (6.38 MiB) | `a16c8d8717d070b23ba9062afc104443052f6c39252ebc8ba53c472cf27dc1a9` |

Both were checked statically (not installed): `Get-AuthenticodeSignature` reports `NotSigned`.
The NSIS setup is an NSIS-3 Unicode (LZMA solid) GUI executable containing `komi-win.exe`
(13,273,600 bytes), `[LICENSE].txt` and the uninstaller. The MSI is a compound file whose
`app.cab` contains `komi-win.exe`; its Property table has ProductName `Komi Store`, version
`0.1.0`, Manufacturer `komi-win contributors`, language 1033 (`en-US`), `ALLUSERS = 1`
(per-machine) and the Start Menu / desktop / uninstall shortcuts.

### What `Packager.toml` sets

- `name = "komi-app"`, `product-name = "Komi Store"`, `version = "0.1.0"`,
  `identifier = "app.komistore.desktop"`, `publisher = "komi-win contributors"`,
  `homepage = "https://komistore.app"` (the upstream Komi Store site linked from the app's
  About section; update it if komi-win gets its own homepage).
- `before-packaging-command = "cargo build --release -p komi-app"`.
- `out-dir` / `binaries-dir = "target/release"`, `binaries = [{ path = "komi-win", main = true }]`.
- `formats = ["nsis", "wix"]`.
- `icons` list pointing at `packaging/icons/`.
- `license-file = "LICENSE"` (GPL-3.0-or-later). NSIS shows it on the license page; for WiX,
  cargo-packager converts the plain-text license into `LICENSE.rtf` for the MSI license dialog.
- `[[deep-link-protocols]] schemes = ["githubstore"]`.
- `[nsis]`: `installer-mode = "currentUser"`, `installer-icon = "packaging/icons/icon.ico"`,
  `appdata-paths = ["$LOCALAPPDATA/Komi-Store-Rust"]`.
- `[wix]`: `languages = ["en-US"]`. Add `"zh-CN"` to produce a Simplified Chinese MSI as well
  (the MSI UI language is independent of the app's own English / 简体中文 language setting).
- `[windows]`: signing options, commented out by default (see [Code signing](#5-code-signing)).

### Notes on the standalone `Packager.toml`

These points were verified against **cargo-packager 0.11.8** source and JSON schema
(`crate cargo-packager-0.11.8`, `schema.json`); re-check if you upgrade cargo-packager:

- The workspace-root `Cargo.toml` is virtual (no `[package]`), so cargo-packager cannot derive
  a package name for a root-level `Packager.toml`. `name = "komi-app"` is therefore explicit
  and is what makes `-p komi-app` select this config. Without it, `-p komi-app` would skip the
  config and cargo-packager would exit with "Couldn't detect a valid configuration file".
- For a standalone `Packager.toml`, cargo-packager does **not** inherit `version`, `binaries`,
  `out-dir` or `binaries-dir` from Cargo metadata. They are set explicitly above. Keep
  `version` in `Packager.toml` in sync with `[workspace.package].version` and
  `crates/komi-app/Cargo.toml`.
- Keys use the kebab-case aliases accepted by cargo-packager (`product-name`, `out-dir`,
  `before-packaging-command`, `installer-mode`, `appdata-paths`, ...). The JSON schema uses
  camelCase; both forms deserialize to the same fields.
- `cargo-packager 0.11.8` has no field for a minimum Windows version on NSIS or WiX
  (`minimum-system-version` exists only for macOS). Windows 10 64-bit is a documented
  requirement, not an installer-enforced check.
- `file-associations` exists in the schema but is intentionally not used: komi-win does not
  open any file type. Only the `githubstore` URL scheme is registered.
- No extra `resources` are packaged. `NOTICE` is not copied into the install directory by
  `Packager.toml`; ship it next to the installers in your release (or add
  `resources = ["NOTICE"]` if you want it installed alongside `komi-win.exe`).

### First run and troubleshooting

- Run `cargo packager` from `komi-win\`; all relative paths in `Packager.toml` resolve from
  there. (cargo-packager changes its working directory to the config file's directory.)
- `cargo build --release -p komi-app` runs again inside cargo-packager; with `lto = "fat"` the
  first packaging run can take several minutes.
- `cargo-packager` stores tools and temporary files in `%LOCALAPPDATA%\.cargo-packager`
  (global tools) and `target\release\.cargo-packager` (per-run intermediates).
- If cargo-packager reports "Couldn't detect a valid configuration file", make sure you are in
  `komi-win\` and that `Packager.toml` keeps `name = "komi-app"`.
- If a release uses a different version, update `Packager.toml`'s `version`.

## 4. What gets installed and where data lives

- App files: `komi-win.exe` only.
- App data (created on first run, not by the installer):
  `%LOCALAPPDATA%\Komi-Store-Rust\` — `settings.json`, `favourites.json`, `starred.json`,
  `recently_viewed.json`, `search_history.json`, `installed_cache.json`, `tokens.json`
  (DPAPI-encrypted), `window.json`, `oauth_pending.txt`, `cache\` (API responses and README
  images) and `downloads\` for cached installers. If the default location is not writable, the
  app falls back to `%TEMP%\Komi-Store-Rust`.
- Uninstall: NSIS removes the installed files, Start Menu shortcut and (if it still points at
  this install) the `HKCU\Software\Classes\githubstore` key; it then offers to delete
  `%LOCALAPPDATA%\Komi-Store-Rust`. The MSI removes its per-machine files and the
  `HKLM\Software\Classes\githubstore` key but leaves `%LOCALAPPDATA%\Komi-Store-Rust` alone.

## 5. Code signing

Unsigned installers trigger Microsoft Defender SmartScreen ("Windows protected your PC").
Signing is opt-in and all signing keys are commented out in `Packager.toml` so local builds
never fail on a missing certificate.

**Option A — certificate in the user certificate store** (SHA-1 thumbprint):

```toml
[windows]
certificate-thumbprint = "A1B2C3D4E5F6..."          # SHA-1 thumbprint of the code-signing cert
digest-algorithm = "sha256"
timestamp-url = "http://timestamp.digicert.com"
```

cargo-packager signs the installer with `signtool.exe` using that certificate. The timestamp
keeps the signature valid after the certificate expires. A newly issued certificate still has
to build SmartScreen reputation over its first downloads.

**Option B — custom signing command** (cloud KMS, hardware token, SignPath signing tool, ...):

```toml
[windows]
sign-command = "provider-sign-tool sign --file %1"
```

`%1` is replaced with the file to sign. cargo-packager invokes this for the installer and for
the uninstaller it generates (NSIS); you can point it at any tool that signs a PE file.

**Option C — SignPath Foundation (recommended for open-source releases).** Upstream Komi Store
signs its Windows installers through the SignPath Foundation in GitHub Actions: CI builds
unsigned artifacts, uploads them, and a post-build SignPath step returns signed files before
they are attached to a draft release (see `komi-store/docs/agents/distribution.md`; secrets
`SIGNPATH_API_TOKEN` and `SIGNPATH_ORGANIZATION_ID`, policy slug `test-signing` until the
production certificate is issued, then `release-signing`). For komi-win, run cargo-packager in
the workflow, then hand the `.exe` / `.msi` to SignPath. Note that signing the outer installer
does not sign `komi-win.exe` inside it; if you need a signed inner executable too, sign the
release exe in a separate step before packaging (or point `sign-command` at your signing tool).
Signing the installer is what clears the SmartScreen prompt at download time.

**Distribution channels.** Upstream Komi Store publishes its desktop MSI to WinGet
(`zed.rainxch.githubstore` via `winget-releaser`) and dispatches a Scoop manifest to its bucket
(see `komi-store/docs/agents/distribution.md`). komi-win has no WinGet or Scoop manifests yet;
when releases exist, publish the MSI produced here as the WinGet installer and keep
`identifier` (`app.komistore.desktop`) and `publisher` (`komi-win contributors`) stable so
package identity does not churn.

## 6. `githubstore://` protocol registration

komi-win handles deep links in the `githubstore://` scheme (repository pages, search,
favourites, recent, tweaks, auth callbacks, and `https://github.com/<owner>/<repo>` links via
the parser in `crates/komi-core/src/deeplink.rs`).

- **Installer registration:** `[[deep-link-protocols]] schemes = ["githubstore"]` makes
  cargo-packager add the protocol handler. The NSIS per-user installer writes
  `HKCU\Software\Classes\githubstore` with command `"<install dir>\komi-win.exe" "%1"` and
  removes it on uninstall when it still matches. The per-machine MSI writes the same layout
  under `HKLM\Software\Classes\githubstore` and removes it on uninstall.
- **Runtime registration:** `komi-core::windows` also provides HKCU registration and
  inspection helpers (`ensure_deep_link_protocol_registered`,
  `register_deep_link_protocol_for`, `parse_deep_link`, ...). An `HKCU` entry takes precedence
  over `HKLM`, so a per-user registration made by the app and a per-machine MSI registration
  can coexist; both point at the installed `komi-win.exe`.
- **Launch-argument handling:** `main.rs` acquires a `cpui-desktop` single-instance handle
  (instance name `app.komistore.windows`), passes startup arguments through
  `komi_core::find_deep_link_arg`, and `deeplink.rs` routes `githubstore://` (repo, home, apps,
  search, favourites, recent, tweaks/about/licenses/feedback, auth callbacks),
  `https://github.com/<owner>/<repo>` and `https://github-store.org/app/?repo=...` links. A
  second launch forwards its arguments to the running window. On startup `KomiApp` also calls
  `komi_core::ensure_deep_link_protocol_registered()`, which writes the HKCU handler (default
  value `URL:Komi Store Protocol`) only when no handler pointing at this exe exists.
- **cargo-packager 0.11.8 description quirk (cosmetic):** the installer templates do not fill
  in a protocol description — the NSIS template writes the literal string
  `URL:${BUNDLEID} protocol` as the key's default value and the MSI table stores `URL: protocol`.
  The `URL Protocol` marker, `DefaultIcon` and `shell\open\command`
  (`"<path>\komi-win.exe" "%1"`) are written correctly, so the scheme resolves and launches the
  app normally; only the human-readable description text differs from the
  `URL:Komi Store Protocol` value the runtime helper writes.
- **Testing without installing:** register the scheme manually for a development build, using
  the same layout as `register_deep_link_protocol_for` in `komi-core`:
  ```powershell
  $exe = (Resolve-Path "target\release\komi-win.exe").Path
  reg add "HKCU\Software\Classes\githubstore" /ve /d "URL:Komi Store Protocol" /f
  reg add "HKCU\Software\Classes\githubstore" /v "URL Protocol" /d "" /f
  reg add "HKCU\Software\Classes\githubstore\DefaultIcon" /ve /d "`"$exe`",1" /f
  reg add "HKCU\Software\Classes\githubstore\shell\open\command" /ve /d "`"$exe`" `"%1`"" /f
  ```
  Undo with `reg delete "HKCU\Software\Classes\githubstore" /f`.

## 7. Icons

All icons live in `packaging/icons/`:

| File | Size | Notes |
|---|---|---|
| `icon.ico` | 16, 32, 48, 64, 128, 256 (32-bit) | Multi-size application/installer icon; 120,539 bytes. 16–128 are uncompressed BMP/DIB entries (widest compatibility with NSIS/WiX and the shell), 256 is a PNG-compressed entry |
| `icon.png`, `512x512.png` | 512 × 512 RGBA | Verbatim copy of the upstream 512 px PNG |
| `256x256.png`, `128x128.png`, `48x48.png`, `32x32.png`, `16x16.png` | square RGBA | Downscaled from the 512 px PNG |

**Provenance.** The artwork is the Komi Store project icon taken from the upstream Komi Store
repository (`komi-store/`, Apache-2.0):

- Source PNG: `komi-store/media-resources/app_icon.png` (512 × 512, 88,966 bytes) → copied to
  `icon.png` and `512x512.png`.
- Upstream desktop resources `komi-store/composeApp/src/jvmMain/resources/logo/app_icon.png`
  and `app_icon.ico` contain the same artwork (the PNG has slightly different framing; the ICO
  holds a single 256 × 256 PNG-compressed entry).
- The size variants were generated with PowerShell `System.Drawing` (high-quality bicubic
  resampling, 32-bit ARGB). `icon.ico` was rebuilt as a six-entry ICO (16–128 as BMP/DIB,
  256 as PNG) because the upstream ICO has only the 256 px entry; Windows Explorer, NSIS and
  WiX read the multi-size ICO directly.
- In `Packager.toml`, `icon.ico` is used as the NSIS installer icon (`installer-icon`) and is
  the icon cargo-packager picks for the WiX `ARPPRODUCTICON` (it prefers an `.ico` from the
  `icons` list, otherwise the first PNG).

The upstream icon is used here to identify this port of Komi Store. If the Komi Store project
asks for branding changes, or if you fork komi-win under a different name, replace the files
in `packaging/icons/` (keep the file names, or update the `icons` and `installer-icon` paths in
`Packager.toml`) and regenerate the sizes. The artwork is distributed with the same attribution
as in `NOTICE`.

To regenerate the size variants on Windows (from `komi-win`):

```powershell
Add-Type -AssemblyName System.Drawing
$src = "packaging\icons\icon.png"
foreach ($s in 16, 32, 48, 128, 256) {
    $img = [System.Drawing.Image]::FromFile((Resolve-Path $src).Path)
    $bmp = New-Object System.Drawing.Bitmap($s, $s, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.DrawImage($img, 0, 0, $s, $s)
    $bmp.Save((Join-Path (Get-Location) "packaging\icons\${s}x${s}.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose(); $img.Dispose()
}
# icon.ico is an ICO container (ICONDIR + ICONDIRENTRY[6]) holding 32-bit BMP/DIB images for
# 16, 32, 48, 64 and 128 px and the PNG-compressed 256 px image (256x256.png).
```

(64 × 64 is only embedded in `icon.ico`, not stored as a separate PNG.)

## 8. Licensing and notices

- komi-win is licensed under **GPL-3.0-or-later** (`../LICENSE`). The complete combined work is
  distributed under GPL-3.0-or-later because the vendored Winc crates are GPL-3.0-or-later;
  CPUI and the ported Komi Store UI/API contracts are Apache-2.0. Full attribution is in
  `../NOTICE`; keep it with every release. The NSIS/WiX installers display `LICENSE` on their
  license page.
- CPUI's docs recommend shipping third-party license notices for the Rust dependencies
  (`cargo install --locked cargo-about --features cli`). That is not automated here yet; at
  minimum attach `LICENSE` and `NOTICE` to each release and link to the corresponding source
  for the GPL obligations.
- Dependency versions are pinned in `Cargo.lock`; commit it with releases.

## 9. Remaining gaps and limitations

The earlier console-subsystem and exe-icon gaps are resolved in the 0.1.0 binary
(`windows_subsystem = "windows"`, `build.rs` embeds `icon.ico` + version resource, `main.rs`
sets `Options::icon`; `verify.ps1` reports PE subsystem Windows GUI, FileVersion 0.1.0,
ProductName `Komi Store`). What remains:

1. **Unsigned installers.** The 0.1.0 `.exe` and `.msi` are unsigned (`NotSigned`), so
   SmartScreen warns until the artifacts are signed (§5). The inner `komi-win.exe` is unsigned
   too.
2. **Static verification only.** The 0.1.0 installers were inspected without running them
   (7-Zip/NanaZip listing, MSI database queries, PE headers, signatures); install, uninstall,
   upgrade and the NSIS uninstaller's optional app-data deletion (`appdata-paths`) have not
   been exercised on a clean machine/VM yet (§11).
3. **Protocol description text.** cargo-packager 0.11.8 writes a placeholder description for
   the installer-registered `githubstore` key (see §6); functionality is unaffected.
4. **Third-party notice bundle** is not yet generated automatically with `cargo-about` (see §8);
   attach `LICENSE` and `NOTICE` to releases in the meantime.
5. **Version constants outside `Cargo.toml`.** Besides `Packager.toml`, `crates/komi-app/build.rs`
   hard-codes the `0.1.0` version resource; bump it alongside `Packager.toml`.

## 10. Verify the output

```powershell
powershell -ExecutionPolicy Bypass -File packaging\verify.ps1
```

The script is read-only. It checks that `target\release\komi-win.exe` exists, prints its size,
SHA-256, version resource and PE subsystem, validates every icon (PNG dimensions and ICO
entries), checks the paths referenced from `Packager.toml`, and lists any `komi-win_*-setup.exe`
or `.msi` files already built in `target\release` with their sizes and SHA-256 hashes. It exits
non-zero only when a required file is missing or invalid. On the current 0.1.0 build it reports
the GUI subsystem, version resource `0.1.0` / `Komi Store`, and both installers listed above.

## 11. Release checklist

1. Bump the version in `Cargo.toml` (`[workspace.package].version`), `crates/komi-app/Cargo.toml`,
   `crates/komi-app/build.rs` (version resource) and `Packager.toml`.
2. Run `cargo test --workspace`, `cargo build --release -p komi-app`, and confirm
   `packaging\verify.ps1` reports the release exe as Windows GUI with the new version resource.
3. `cargo packager --release -p komi-app --formats nsis` and `--formats wix`.
4. Sign the outputs (§5), record their SHA-256 hashes, and run `packaging\verify.ps1` again so
   it lists both installers.
5. Install each package on a clean Windows 10/11 machine or VM, launch from the Start menu,
   check the `githubstore://` registration and uninstall; confirm GPL source and notices are
   reachable from the release page.
6. Attach the installers, `LICENSE` and `NOTICE` to the release; update WinGet/Scoop channels
   when those manifests exist.
