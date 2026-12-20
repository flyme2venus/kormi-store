//! Windows integration: installed-app registry scan, repo <-> installed-app matching, launching,
//! uninstalling, installing release assets and the small pure helpers behind them.
//!
//! Pure logic (asset classification/selection, command-line and registry parsing, name matching)
//! is unit-tested without touching the real registry, file system or installing anything.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::models::{KormiError, ReleaseAsset, RepoSummary};

// ---------------------------------------------------------------------------
// data types
// ---------------------------------------------------------------------------

/// Installed application entry read from the Windows Uninstall registry keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct InstalledApp {
    pub name: String,
    pub publisher: Option<String>,
    pub version: Option<String>,
    pub install_location: Option<String>,
    pub display_icon: Option<String>,
    pub uninstall_string: Option<String>,
    pub quiet_uninstall_string: Option<String>,
    /// Full registry path, e.g. `HKLM\SOFTWARE\...\Uninstall\{GUID}`.
    pub registry_key: String,
    /// `EstimatedSize` in KB as written by the installer.
    pub estimated_size_kb: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowsAssetKind {
    Msi,
    Exe,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum WindowsArch {
    X64,
    Arm64,
    X86,
    Arm32,
    #[default]
    Unknown,
}

impl WindowsArch {
    /// Architecture of the running process (`std::env::consts::ARCH`).
    pub fn current() -> Self {
        match std::env::consts::ARCH {
            "x86_64" => WindowsArch::X64,
            "aarch64" => WindowsArch::Arm64,
            "x86" => WindowsArch::X86,
            "arm" => WindowsArch::Arm32,
            _ => WindowsArch::Unknown,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WindowsArch::X64 => "x86_64",
            WindowsArch::Arm64 => "aarch64",
            WindowsArch::X86 => "x86",
            WindowsArch::Arm32 => "arm",
            WindowsArch::Unknown => "unknown",
        }
    }
}

/// Parsed uninstall/launch command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallCommand {
    pub program: String,
    pub args: Vec<String>,
    pub is_msi: bool,
    /// `{GUID}` product code for MSI uninstalls.
    pub product_code: Option<String>,
    pub silent: bool,
}

// ---------------------------------------------------------------------------
// pure helpers: asset classification, architecture, selection
// ---------------------------------------------------------------------------

/// Bounded filename tokens that mark `.exe` payloads/dependencies rather than application
/// installers. Matched case-insensitively with non-alphanumeric boundaries and checked before
/// installer tokens, so `runtime-setup.exe` / `windowsdesktop-runtime-setup.exe` are treated as
/// runtime installers (dependencies), never as the application's own installer.
const PAYLOAD_EXE_TOKENS: &[&str] = &[
    "runtime",
    "runtimes",
    "portable",
    "unpacked",
    "helper",
    "sidecar",
    "daemon",
    "updater",
    "elevate",
    "crashpad",
    "crashreporter",
    "crash-handler",
    "symbols",
    "resources",
    "locales",
    "blockmap",
    "payload",
    "redist",
    "redistributable",
];

/// Bounded filename tokens that mark an installable asset as an explicit installer
/// (`Foo-setup.exe`, `Foo-installer.exe`, `foo_install_x64.exe`).
const INSTALLER_NAME_TOKENS: &[&str] = &["setup", "installer", "install"];

/// True when `name` is a `.exe` whose bounded filename tokens identify a payload/dependency
/// (runtime, portable bundle, helper, updater, symbols, ...) instead of an app installer.
pub fn is_payload_windows_exe(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.ends_with(".exe") && has_any_bounded(&lower, PAYLOAD_EXE_TOKENS)
}

/// True when `name` carries an explicit installer token (`setup` / `installer` / `install`),
/// matched as a bounded, case-insensitive token.
pub fn has_installer_name_token(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    has_any_bounded(&lower, INSTALLER_NAME_TOKENS)
}

/// `.msi` -> Msi; `.exe` without payload tokens -> Exe; `.exe` payload/dependency names (see
/// [`is_payload_windows_exe`]) and anything else -> Other (case-insensitive).
pub fn classify_windows_asset(name: &str) -> WindowsAssetKind {
    let lower = name.trim().to_ascii_lowercase();
    if lower.ends_with(".msi") {
        WindowsAssetKind::Msi
    } else if lower.ends_with(".exe") {
        if is_payload_windows_exe(&lower) {
            WindowsAssetKind::Other
        } else {
            WindowsAssetKind::Exe
        }
    } else {
        WindowsAssetKind::Other
    }
}

/// True when `name` is an installable Windows installer (`.msi`, or a non-payload `.exe`).
pub fn is_installable_windows_asset(name: &str) -> bool {
    classify_windows_asset(name) != WindowsAssetKind::Other
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowsArchMatch {
    Known(WindowsArch),
    Universal,
    Foreign,
}

/// True when `token` appears in `haystack` (lowercase) delimited by non-alphanumeric chars.
fn has_bounded_token(haystack: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut from = 0usize;
    while from <= haystack.len() {
        let Some(rel) = haystack[from..].find(token) else { break };
        let start = from + rel;
        let end = start + token.len();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let after_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
        if from >= haystack.len() {
            break;
        }
    }
    false
}

fn has_any_bounded(haystack: &str, tokens: &[&str]) -> bool {
    tokens.iter().any(|t| has_bounded_token(haystack, t))
}

/// Classifies the architecture markers in an asset file name (mirrors upstream
/// `AssetArchitectureMatcher.matchArchitecture`).
pub fn match_windows_arch(asset_name: &str) -> WindowsArchMatch {
    let lower = asset_name.to_ascii_lowercase();
    if has_any_bounded(&lower, &["universal", "noarch", "all-arch", "fat"]) {
        return WindowsArchMatch::Universal;
    }
    if has_any_bounded(&lower, &["x86-64", "x86_64", "amd64", "win64", "x64"]) {
        return WindowsArchMatch::Known(WindowsArch::X64);
    }
    if has_any_bounded(
        &lower,
        &["aarch64", "arm64", "arm64-v8a", "armv8a", "armv8l", "armv8", "arm-v8", "v8a"],
    ) {
        return WindowsArchMatch::Known(WindowsArch::Arm64);
    }
    if has_any_bounded(&lower, &["i386", "i586", "i686", "ia32", "win32", "x86", "386"]) {
        return WindowsArchMatch::Known(WindowsArch::X86);
    }
    if has_any_bounded(
        &lower,
        &[
            "armeabi-v7a", "armeabi", "armv7l", "armv7a", "armv7", "armv6l", "armv6", "armhf",
            "armel", "arm-v7", "arm32", "v7a", "arm",
        ],
    ) {
        return WindowsArchMatch::Known(WindowsArch::Arm32);
    }
    if has_any_bounded(
        &lower,
        &[
            "riscv64", "riscv", "ppc64le", "ppc64", "powerpc", "ppc", "s390x", "loong64",
            "loongarch", "mips64", "mips", "sparc64", "sparc",
        ],
    ) {
        return WindowsArchMatch::Foreign;
    }
    WindowsArchMatch::Universal
}

/// Whether `asset_name` can run on `device`: exact, universal/unknown, or a 32-bit fallback on
/// a 64-bit device (x86 on x64, arm32 on arm64).
pub fn asset_arch_compatible(asset_name: &str, device: WindowsArch) -> bool {
    match match_windows_arch(asset_name) {
        WindowsArchMatch::Universal => true,
        WindowsArchMatch::Foreign => false,
        WindowsArchMatch::Known(arch) => arch == device || arch_fallback_compatible(arch, device),
    }
}

fn arch_fallback_compatible(asset: WindowsArch, device: WindowsArch) -> bool {
    matches!(
        (device, asset),
        (WindowsArch::X64, WindowsArch::X86) | (WindowsArch::Arm64, WindowsArch::Arm32)
    )
}

fn arch_rank(asset_name: &str, device: WindowsArch) -> i32 {
    match match_windows_arch(asset_name) {
        WindowsArchMatch::Known(arch) if arch == device => 3,
        WindowsArchMatch::Universal => 2,
        WindowsArchMatch::Known(arch) if arch_fallback_compatible(arch, device) => 1,
        _ => 0,
    }
}

fn has_prerelease_token(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    for marker in ["alpha", "beta", "rc", "preview", "pre"] {
        let mut from = 0usize;
        while from < lower.len() {
            let Some(rel) = lower[from..].find(marker) else { break };
            let start = from + rel;
            let end = start + marker.len();
            let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
            // Optional separator and version digits directly after the marker (`rc1`, `beta.2`),
            // but only consume the separator when digits follow (so `preview.exe` keeps its `.`).
            let mut cursor = end;
            if cursor < bytes.len()
                && matches!(bytes[cursor], b'-' | b'_' | b'.')
                && cursor + 1 < bytes.len()
                && bytes[cursor + 1].is_ascii_digit()
            {
                cursor += 1;
            }
            while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            let after_ok = cursor == bytes.len() || !bytes[cursor].is_ascii_alphanumeric();
            if before_ok && after_ok {
                return true;
            }
            from = start + 1;
        }
    }
    false
}

/// Flavor rank: 3 stable, 2 pre-release, 1 nightly/canary/snapshot, 0 debug.
pub fn asset_flavor_rank(asset_name: &str) -> i32 {
    let lower = asset_name.to_ascii_lowercase();
    if has_any_bounded(&lower, &["debug"]) {
        0
    } else if has_any_bounded(&lower, &["nightly", "canary", "snapshot"]) {
        1
    } else if has_prerelease_token(&lower) {
        2
    } else {
        3
    }
}

fn extension_rank(asset_name: &str, prefer_exe: bool) -> i32 {
    match (classify_windows_asset(asset_name), prefer_exe) {
        (WindowsAssetKind::Msi, false) => 2,
        (WindowsAssetKind::Exe, true) => 2,
        (WindowsAssetKind::Msi, true) => 1,
        (WindowsAssetKind::Exe, false) => 1,
        (WindowsAssetKind::Other, _) => 0,
    }
}

/// Installer-name rank: 3 for explicit installer names (`setup` / `installer` / `install`),
/// 2 for generic/unknown installable names.
fn installer_name_rank(asset_name: &str) -> i32 {
    if has_installer_name_token(asset_name) {
        3
    } else {
        2
    }
}

/// Picks the best Windows installer asset: only installable `.msi`/`.exe` (payload `.exe` names
/// are excluded); MSI over EXE unless `prefer_exe` is set; stable builds over pre-release,
/// unstable and debug names; explicit installer names (`setup`/`installer`/`install`) over generic
/// names; exact architecture, then universal, then 32-bit fallback; ties go to the larger file,
/// then the lexicographically smaller name.
pub fn choose_windows_asset<'a>(assets: &'a [ReleaseAsset], arch: WindowsArch) -> Option<&'a ReleaseAsset> {
    choose_windows_asset_with_priority(assets, arch, false)
}

/// Like [`choose_windows_asset`] but with `.exe` preferred over `.msi` when `prefer_exe` is true.
pub fn choose_windows_asset_with_priority<'a>(
    assets: &'a [ReleaseAsset],
    arch: WindowsArch,
    prefer_exe: bool,
) -> Option<&'a ReleaseAsset> {
    assets
        .iter()
        .filter(|a| classify_windows_asset(&a.name) != WindowsAssetKind::Other)
        .max_by(|a, b| {
            let ka = (
                extension_rank(&a.name, prefer_exe),
                asset_flavor_rank(&a.name),
                installer_name_rank(&a.name),
                arch_rank(&a.name, arch),
                a.size,
            );
            let kb = (
                extension_rank(&b.name, prefer_exe),
                asset_flavor_rank(&b.name),
                installer_name_rank(&b.name),
                arch_rank(&b.name, arch),
                b.size,
            );
            // Larger key wins; for the final tie the lexicographically smaller name wins.
            ka.cmp(&kb)
                .then_with(|| b.name.to_ascii_lowercase().cmp(&a.name.to_ascii_lowercase()))
        })
}

// ---------------------------------------------------------------------------
// pure helpers: registry decoding, command lines, MSI product codes
// ---------------------------------------------------------------------------

const REG_SZ_TYPE: u32 = 1;
const REG_EXPAND_SZ_TYPE: u32 = 2;

/// Decodes `REG_SZ` / `REG_EXPAND_SZ` bytes (UTF-16LE, NUL terminated). Returns `None` for other
/// value types or odd byte lengths.
pub fn decode_reg_string(vtype: u32, bytes: &[u8]) -> Option<String> {
    if vtype != REG_SZ_TYPE && vtype != REG_EXPAND_SZ_TYPE {
        return None;
    }
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&units);
    let text = text.trim_end_matches('\0');
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// Expands `%VAR%` references using `lookup`; unknown variables stay literal.
pub fn expand_env_vars_with(input: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match lookup(name) {
                    Some(value) => out.push_str(&value),
                    None => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Expands `%VAR%` from the process environment.
pub fn expand_env_vars(input: &str) -> String {
    expand_env_vars_with(input, |name| std::env::var(name).ok())
}

/// Splits a Windows command line into arguments, honouring double quotes and `\"` escapes.
pub fn split_command_line(command: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_token = false;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_token = true;
            }
            '\\' if in_quotes && chars.peek() == Some(&'"') => {
                chars.next();
                current.push('"');
                has_token = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_token {
                    args.push(std::mem::take(&mut current));
                    has_token = false;
                }
            }
            other => {
                current.push(other);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(current);
    }
    args
}

/// Extracts the first token of a registry command as a program path (if it looks executable).
pub fn first_command_program(command: &str) -> Option<String> {
    let parts = split_command_line(command);
    let program = parts.first()?.trim();
    if program.is_empty() {
        return None;
    }
    let lower = program.to_ascii_lowercase();
    if lower.ends_with(".exe") || lower.ends_with(".com") || lower.ends_with(".bat") || lower.ends_with(".cmd") {
        Some(expand_env_vars(program))
    } else {
        None
    }
}

/// Extracts the file path shown in a `DisplayIcon` value, stripping `,index` suffixes and quotes.
pub fn parse_display_icon(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = if let Some(rest) = trimmed.strip_prefix('"') {
        match rest.find('"') {
            Some(end) => rest[..end].to_string(),
            None => rest.to_string(),
        }
    } else {
        // Unquoted: strip a trailing `,0` / `,-123` icon index, keeping commas inside the path.
        match trimmed.rfind(',') {
            Some(idx) => {
                let tail = trimmed[idx + 1..].trim();
                let numeric = !tail.is_empty()
                    && tail.strip_prefix('-').unwrap_or(tail).chars().all(|c| c.is_ascii_digit())
                    && tail.chars().any(|c| c.is_ascii_digit());
                if numeric {
                    trimmed[..idx].trim().to_string()
                } else {
                    trimmed.to_string()
                }
            }
            None => trimmed.to_string(),
        }
    };
    let expanded = expand_env_vars(path.trim().trim_matches('"').trim());
    if expanded.is_empty() { None } else { Some(expanded) }
}

fn is_guid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 38 || bytes[0] != b'{' || bytes[37] != b'}' {
        return false;
    }
    for (i, b) in bytes.iter().enumerate().skip(1).take(36) {
        if matches!(i, 9 | 14 | 19 | 24) {
            if *b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Finds the first `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` MSI product code in `text`.
pub fn find_msi_product_code(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let end = i + 38;
            if end <= text.len() && text.is_char_boundary(end) && is_guid(&text[i..end]) {
                return Some(text[i..end].to_ascii_uppercase());
            }
        }
        i += 1;
    }
    None
}

/// Product code from a registry key's last component (`...\Uninstall\{GUID}`).
pub fn product_code_from_registry_key(registry_key: &str) -> Option<String> {
    let last = registry_key.rsplit('\\').next()?.trim();
    if is_guid(last) {
        Some(last.to_ascii_uppercase())
    } else {
        None
    }
}

fn basename_lower(program: &str) -> String {
    program
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase()
}

/// Builds the command used to uninstall an app. MSI products become
/// `msiexec.exe /x {GUID} [/qn /norestart]`; other entries run their `UninstallString`
/// (or `QuietUninstallString` when `silent`). `silent` has no effect on non-MSI commands that
/// lack a quiet string.
pub fn parse_uninstall_command(app: &InstalledApp, silent: bool) -> Result<UninstallCommand, KormiError> {
    let primary = app
        .uninstall_string
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let quiet = app
        .quiet_uninstall_string
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw = if silent {
        quiet.or(primary)
    } else {
        primary.or(quiet)
    }
    .ok_or_else(|| KormiError::NotFound(format!("no uninstall command recorded for '{}'", app.name)))?;
    let raw = expand_env_vars(raw);

    // A bare `.msi` path: treat as an MSI product if a code is known, otherwise run msiexec /i.
    if raw.to_ascii_lowercase().ends_with(".msi") {
        let code = find_msi_product_code(&raw)
            .or_else(|| product_code_from_registry_key(&app.registry_key))
            .ok_or_else(|| KormiError::InvalidInput(format!("MSI entry '{}' has no product code", app.name)))?;
        let mut args = vec!["/x".to_string(), code.clone()];
        if silent {
            args.push("/qn".to_string());
            args.push("/norestart".to_string());
        }
        return Ok(UninstallCommand {
            program: "msiexec.exe".to_string(),
            args,
            is_msi: true,
            product_code: Some(code),
            silent,
        });
    }

    let parts = split_command_line(&raw);
    let program = parts
        .first()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| KormiError::InvalidInput(format!("empty uninstall command for '{}'", app.name)))?;
    let program_name = basename_lower(&program);
    if program_name == "msiexec" || program_name == "msiexec.exe" {
        let code = find_msi_product_code(&raw)
            .or_else(|| product_code_from_registry_key(&app.registry_key))
            .ok_or_else(|| {
                KormiError::InvalidInput(format!("msiexec uninstall command for '{}' has no product code", app.name))
            })?;
        let mut args = vec!["/x".to_string(), code.clone()];
        if silent {
            args.push("/qn".to_string());
            args.push("/norestart".to_string());
        }
        return Ok(UninstallCommand {
            program: "msiexec.exe".to_string(),
            args,
            is_msi: true,
            product_code: Some(code),
            silent,
        });
    }

    Ok(UninstallCommand {
        program,
        args: parts[1..].to_vec(),
        is_msi: false,
        product_code: None,
        silent,
    })
}

// ---------------------------------------------------------------------------
// pure helpers: installed-app matching
// ---------------------------------------------------------------------------

/// Lowercase alphanumeric-only normalization ("Kormi Store" -> "kormistore").
pub fn normalize_app_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
        }
    }
    out
}

/// Executables that are never the app itself (uninstallers, setup bootstrappers, redistributables).
pub fn is_uninstaller_stem(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    const HINTS: &[&str] = &[
        "unins",
        "uninstall",
        "setup",
        "installer",
        "maintenancetool",
        "vcredist",
        "vc_redist",
        "dxsetup",
        "dotnet",
        "msiexec",
    ];
    HINTS.iter().any(|hint| lower.contains(hint))
}

/// Secondary executables (helpers, updaters, crash reporters) that are only used when nothing
/// better exists, unless their name matches the app itself.
fn is_helper_stem(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    const HINTS: &[&str] = &["helper", "crash", "reporter", "update", "updater", "elevate", "repair"];
    HINTS.iter().any(|hint| lower.contains(hint))
}

fn looks_like_exe_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("exe"))
        .unwrap_or(false)
}

/// Reads the `.exe` stem from `DisplayIcon` when it points at an executable.
fn display_icon_exe_stem(app: &InstalledApp) -> Option<String> {
    let icon = app.display_icon.as_deref()?;
    let path = parse_display_icon(icon)?;
    let p = Path::new(&path);
    if !looks_like_exe_path(p) {
        return None;
    }
    p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string())
}

fn install_dir_basename(app: &InstalledApp) -> Option<String> {
    let raw = app.install_location.as_deref()?.trim();
    if raw.is_empty() {
        return None;
    }
    let cleaned = raw.trim_end_matches(['\\', '/']);
    let base = cleaned.rsplit(['\\', '/']).next()?;
    if base.is_empty() { None } else { Some(base.to_string()) }
}

fn repo_name_variants(repo: &RepoSummary) -> Vec<String> {
    let mut out = Vec::new();
    let base = normalize_app_name(&repo.name);
    if !base.is_empty() {
        out.push(base.clone());
    }
    for suffix in ["desktop", "windows", "win", "app", "client", "store"] {
        if let Some(stripped) = base.strip_suffix(suffix) {
            if stripped.len() >= 3 && !out.iter().any(|s| s == stripped) {
                out.push(stripped.to_string());
            }
        }
    }
    out
}

/// Scores how strongly an installed app looks like `repo`; `None` when there is no match.
/// Higher is better. Name/exe/dir equality scores highest, owner-prefixed and token-containment
/// forms lower, and an owner-matching publisher adds a small bonus to an existing name match.
pub fn installed_match_score(repo: &RepoSummary, app: &InstalledApp) -> Option<u32> {
    let repo_norms = repo_name_variants(repo);
    if repo_norms.is_empty() {
        return None;
    }
    let owner_norm = normalize_app_name(&repo.owner.login);
    let display_norm = normalize_app_name(&app.name);
    if display_norm.is_empty() {
        return None;
    }
    let exe_stem_norm = display_icon_exe_stem(app).map(|s| normalize_app_name(&s)).unwrap_or_default();
    let dir_norm = install_dir_basename(app).map(|s| normalize_app_name(&s)).unwrap_or_default();

    let mut best: Option<u32> = None;
    let mut consider = |score: u32| {
        best = Some(best.map_or(score, |b| b.max(score)));
    };

    for r in &repo_norms {
        let r_len = r.chars().count();
        if display_norm == *r {
            consider(100);
        }
        if !exe_stem_norm.is_empty() && exe_stem_norm == *r {
            consider(95);
        }
        if !dir_norm.is_empty() && dir_norm == *r {
            consider(90);
        }
        if !owner_norm.is_empty() {
            let both_a = format!("{owner_norm}{r}");
            let both_b = format!("{r}{owner_norm}");
            if display_norm == both_a || display_norm == both_b {
                consider(86);
            }
            if !exe_stem_norm.is_empty() && (exe_stem_norm == both_a || exe_stem_norm == both_b) {
                consider(84);
            }
            if !dir_norm.is_empty() && (dir_norm == both_a || dir_norm == both_b) {
                consider(83);
            }
            if r_len >= 3 && display_norm.contains(&both_a) {
                consider(74);
            }
        }
        if r_len >= 4 && (display_norm.starts_with(r) || display_norm.ends_with(r)) {
            consider(75);
        }
        if r_len >= 5 && display_norm.contains(r) {
            consider(70);
        }
        if r_len >= 4 && !exe_stem_norm.is_empty() && exe_stem_norm.contains(r) {
            consider(65);
        }
        if r_len >= 4 && !dir_norm.is_empty() && dir_norm.contains(r) {
            consider(60);
        }
    }

    let mut score = best?;
    // Publisher agreement with the repo owner strengthens a name-based match only.
    if !owner_norm.is_empty() && owner_norm.len() >= 3 {
        if let Some(publisher) = app.publisher.as_deref() {
            let publisher_norm = normalize_app_name(publisher);
            if !publisher_norm.is_empty()
                && (publisher_norm == owner_norm || publisher_norm.contains(&owner_norm))
            {
                score += 5;
            }
        }
    }
    Some(score)
}

/// Returns the best installed-app match for `repo`, if any. Ties keep the earlier entry.
pub fn match_installed<'a>(repo: &RepoSummary, installed: &'a [InstalledApp]) -> Option<&'a InstalledApp> {
    let mut best: Option<(u32, &InstalledApp)> = None;
    for app in installed {
        if let Some(score) = installed_match_score(repo, app) {
            let replace = match best {
                Some((best_score, _)) => score > best_score,
                None => true,
            };
            if replace {
                best = Some((score, app));
            }
        }
    }
    best.map(|(_, app)| app)
}

// ---------------------------------------------------------------------------
// pure helpers: launch executable resolution
// ---------------------------------------------------------------------------

fn collect_exes(dir: &Path, depth: u8, out: &mut Vec<PathBuf>, budget: &mut usize) {
    if depth == 0 || *budget == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut names: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .take(500)
        .collect();
    names.sort();
    for path in names {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        if path.is_dir() {
            let dir_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            if matches!(dir_name.as_str(), "uninstall" | "redist" | "vc_redist" | "dotnet" | "installers" | "install") {
                continue;
            }
            collect_exes(&path, depth - 1, out, budget);
        } else if looks_like_exe_path(&path) {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if !is_uninstaller_stem(stem) {
                out.push(path);
            }
        }
    }
}

fn pick_main_exe(candidates: &[PathBuf], app_name: &str) -> Option<PathBuf> {
    let app_norm = normalize_app_name(app_name);
    let mut best: Option<(u32, &PathBuf)> = None;
    for path in candidates {
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let stem_norm = normalize_app_name(stem);
        if stem_norm.is_empty() {
            continue;
        }
        let exact = stem_norm == app_norm;
        let score = if exact {
            100
        } else if is_helper_stem(stem) {
            // Helpers only win when nothing else exists.
            5
        } else if app_norm.len() >= 3 && (app_norm.starts_with(&stem_norm) || stem_norm.starts_with(&app_norm)) {
            80
        } else if app_norm.len() >= 4 && stem_norm.contains(&app_norm) {
            70
        } else if app_norm.len() >= 4 && app_norm.contains(&stem_norm) && stem_norm.len() >= 4 {
            60
        } else {
            10
        };
        let replace = match best {
            Some((b, _)) => score > b,
            None => true,
        };
        if replace {
            best = Some((score, path));
        }
    }
    best.map(|(_, p)| p.clone())
}

fn find_main_exe_in_dir(dir: &Path, app_name: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let mut exes = Vec::new();
    let mut budget = 600usize;
    collect_exes(dir, 2, &mut exes, &mut budget);
    pick_main_exe(&exes, app_name)
}

/// Finds the executable to launch for an installed app:
/// 1. `DisplayIcon` when it points to an existing `.exe`
/// 2. main exe under `InstallLocation` (skipping uninstallers/setup/helpers)
/// 3. main exe in the directory of the `UninstallString` / `QuietUninstallString` program
pub fn resolve_launch_exe(app: &InstalledApp) -> Option<PathBuf> {
    if let Some(icon) = app.display_icon.as_deref() {
        if let Some(path) = parse_display_icon(icon) {
            let candidate = PathBuf::from(path);
            if looks_like_exe_path(&candidate) && candidate.is_file() {
                let stem = candidate.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                if !is_uninstaller_stem(stem) {
                    return Some(candidate);
                }
            }
        }
    }
    if let Some(dir) = app.install_location.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        let expanded = expand_env_vars(dir);
        if let Some(exe) = find_main_exe_in_dir(Path::new(&expanded), &app.name) {
            return Some(exe);
        }
    }
    for cmd in [app.uninstall_string.as_deref(), app.quiet_uninstall_string.as_deref()]
        .into_iter()
        .flatten()
    {
        let Some(program) = first_command_program(cmd) else { continue };
        let program_path = PathBuf::from(&program);
        if looks_like_exe_path(&program_path) {
            let stem = program_path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            if !is_uninstaller_stem(stem) && program_path.is_file() {
                // The uninstall string itself points at the app binary (not an uninstaller).
                return Some(program_path);
            }
        }
        if let Some(dir) = program_path.parent() {
            if let Some(exe) = find_main_exe_in_dir(dir, &app.name) {
                return Some(exe);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// deep-link protocol registration helpers (pure parts)
// ---------------------------------------------------------------------------

/// URI scheme registered for deep links (upstream `DeepLinkParser`: `githubstore://`).
pub const DEEP_LINK_SCHEME: &str = "githubstore";
/// Human-readable protocol name stored as the default value of the scheme key.
pub const DEEP_LINK_PROTOCOL_NAME: &str = "URL:Kormi Store Protocol";
/// `HKCU`-relative registry path of the protocol handler.
pub const DEEP_LINK_REG_PATH: &str = "Software\\Classes\\githubstore";

/// Shell command written to `shell\open\command` (`"<exe>" "%1"`, upstream `commandValue`).
pub fn deep_link_open_command(exe: &Path) -> String {
    format!("\"{}\" \"%1\"", exe.display())
}

/// `DefaultIcon` value for the protocol (`"<exe>",1`, upstream `iconValue`).
pub fn deep_link_icon_value(exe: &Path) -> String {
    format!("\"{}\",1", exe.display())
}

/// Whether an existing `shell\open\command` value already points at `exe` (case-insensitive,
/// matching upstream `windowsRegistrationIsValid`).
pub fn protocol_command_matches(existing: Option<&str>, exe: &Path) -> bool {
    existing
        .map(str::trim)
        .is_some_and(|value| value.eq_ignore_ascii_case(&deep_link_open_command(exe)))
}

/// Returns the first launch argument that is a `githubstore://` URI (surrounding whitespace and
/// quotes stripped). Other arguments and flags are ignored.
pub fn find_deep_link_arg<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for arg in args {
        let trimmed = arg.as_ref().trim().trim_matches('"').trim();
        if crate::deeplink::is_deep_link_uri(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Parses the first launch argument that yields a known deep-link destination.
pub fn deep_link_from_args<I, S>(args: I) -> Option<crate::deeplink::DeepLinkDestination>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    for arg in args {
        let trimmed = arg.as_ref().trim().trim_matches('"').trim();
        if trimmed.is_empty() {
            continue;
        }
        let destination = crate::deeplink::parse_deep_link(trimmed);
        if !destination.is_none() {
            return Some(destination);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Win32 / registry implementations
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};

    const REG_UNINSTALL: &str = "Microsoft\\Windows\\CurrentVersion\\Uninstall";
    const REG_UNINSTALL_32: &str = "WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    #[allow(unsafe_code)]
    fn shell_execute_wide(
        verb: &str,
        file: &str,
        args: Option<&str>,
        dir: Option<&str>,
        show: i32,
    ) -> Result<(), KormiError> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        fn wide(s: &str) -> Vec<u16> {
            std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
        }
        let verb_w = wide(verb);
        let file_w = wide(file);
        let args_w = args.map(wide);
        let dir_w = dir.map(wide);
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb_w.as_ptr(),
                file_w.as_ptr(),
                args_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                dir_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                show,
            )
        };
        let code = result as isize;
        if code > 32 {
            Ok(())
        } else {
            Err(KormiError::Io(format!(
                "ShellExecuteW('{verb}') failed for '{file}' (code {code})"
            )))
        }
    }

    fn reg_string(key: &RegKey, name: &str) -> Option<String> {
        let value = key.get_raw_value(name).ok()?;
        let text = decode_reg_string(value.vtype as u32, &value.bytes)?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(expand_env_vars(trimmed))
        }
    }

    fn reg_u32(key: &RegKey, name: &str) -> Option<u32> {
        let value = key.get_raw_value(name).ok()?;
        if value.bytes.len() < 4 {
            return None;
        }
        Some(u32::from_le_bytes([
            value.bytes[0],
            value.bytes[1],
            value.bytes[2],
            value.bytes[3],
        ]))
    }

    fn is_update_entry(name: &str, release_type: Option<&str>, parent_key: Option<&str>) -> bool {
        if parent_key.is_some() {
            return true;
        }
        if let Some(rt) = release_type {
            let lower = rt.to_ascii_lowercase();
            if lower.contains("update") || lower.contains("hotfix") || lower.contains("security") {
                return true;
            }
        }
        let lower_name = name.trim().to_ascii_lowercase();
        lower_name.starts_with("update for ") || lower_name.starts_with("security update for ")
    }

    fn scan_root(hive: &RegKey, view_flag: u32, path: &str, prefix: &str, out: &mut Vec<InstalledApp>) {
        let Ok(root) = hive.open_subkey_with_flags(path, KEY_READ | view_flag) else {
            return;
        };
        for sub_name in root.enum_keys().flatten() {
            let Ok(sub) = root.open_subkey(&sub_name) else { continue };
            let Some(display_name) = reg_string(&sub, "DisplayName") else { continue };
            if reg_u32(&sub, "SystemComponent") == Some(1) {
                continue;
            }
            let release_type = reg_string(&sub, "ReleaseType");
            let parent_key = reg_string(&sub, "ParentKeyName");
            if is_update_entry(&display_name, release_type.as_deref(), parent_key.as_deref()) {
                continue;
            }
            let uninstall_string = reg_string(&sub, "UninstallString");
            let quiet_uninstall_string = reg_string(&sub, "QuietUninstallString");
            if uninstall_string.is_none() && quiet_uninstall_string.is_none() {
                continue;
            }
            let install_location = reg_string(&sub, "InstallLocation");
            let display_icon = reg_string(&sub, "DisplayIcon");
            let publisher = reg_string(&sub, "Publisher");
            let version = reg_string(&sub, "DisplayVersion");
            let estimated_size_kb = reg_u32(&sub, "EstimatedSize").map(u64::from);
            let full_key = format!("{prefix}\\{path}\\{sub_name}");
            out.push(InstalledApp {
                name: display_name,
                publisher,
                version,
                install_location,
                display_icon,
                uninstall_string,
                quiet_uninstall_string,
                registry_key: full_key,
                estimated_size_kb,
            });
        }
    }

    /// Scans HKCU/HKLM (64-bit and 32-bit views) Uninstall keys for installed applications.
    /// Entries without a display name, system components, updates and entries without any
    /// uninstall string are skipped. Returns apps sorted by lowercase display name.
    pub fn scan_installed_apps() -> Result<Vec<InstalledApp>, KormiError> {
        let mut apps = Vec::new();
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        scan_root(&hklm, KEY_WOW64_64KEY, &format!("SOFTWARE\\{REG_UNINSTALL}"), "HKLM", &mut apps);
        scan_root(&hklm, KEY_WOW64_64KEY, &format!("SOFTWARE\\{REG_UNINSTALL_32}"), "HKLM", &mut apps);
        scan_root(&hkcu, 0, &format!("Software\\{REG_UNINSTALL}"), "HKCU", &mut apps);
        scan_root(&hkcu, 0, &format!("Software\\{REG_UNINSTALL_32}"), "HKCU", &mut apps);
        apps.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
                .then_with(|| a.registry_key.cmp(&b.registry_key))
        });
        apps.dedup_by(|a, b| a.registry_key.eq_ignore_ascii_case(&b.registry_key));
        Ok(apps)
    }

    /// Launches an installed app (DisplayIcon exe, InstallLocation main exe, or the directory of
    /// the uninstall command). Never runs uninstaller/helper executables.
    pub fn launch_app(app: &InstalledApp) -> Result<(), KormiError> {
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let exe = resolve_launch_exe(app).ok_or_else(|| {
            KormiError::NotFound(format!("no launchable executable found for '{}'", app.name))
        })?;
        let exe_str = exe.to_string_lossy().to_string();
        let dir = exe.parent().map(|p| p.to_string_lossy().to_string());
        if shell_execute_wide("open", &exe_str, None, dir.as_deref(), SW_SHOWNORMAL).is_ok() {
            return Ok(());
        }
        let mut command = Command::new(&exe);
        if let Some(dir) = exe.parent() {
            command.current_dir(dir);
        }
        command
            .spawn()
            .map(|_| ())
            .map_err(|e| KormiError::Io(format!("failed to launch '{}': {e}", exe.display())))
    }

    /// Opens an http(s) URL in the default browser via `ShellExecuteW` (no console window).
    pub fn open_url(url: &str) -> Result<(), KormiError> {
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(KormiError::InvalidInput(format!("unsupported URL scheme: {trimmed}")));
        }
        shell_execute_wide("open", trimmed, None, None, SW_SHOWNORMAL)
    }

    /// Shows `path` in Explorer, selecting it when it is a file.
    pub fn open_path_in_explorer(path: &Path) -> Result<(), KormiError> {
        if !path.exists() {
            return Err(KormiError::NotFound(format!("path does not exist: {}", path.display())));
        }
        let mut command = Command::new("explorer.exe");
        if path.is_dir() {
            command.arg(path);
        } else {
            command.raw_arg(format!("/select,\"{}\"", path.display()));
        }
        command
            .spawn()
            .map(|_| ())
            .map_err(|e| KormiError::Io(format!("failed to start explorer.exe: {e}")))
    }

    /// Spawns the uninstall command for `app` interactively and returns immediately.
    pub fn uninstall_app(app: &InstalledApp) -> Result<(), KormiError> {
        uninstall_app_with(app, false)
    }

    /// Spawns the uninstall command (`silent`: MSI gets `/qn /norestart`, others prefer
    /// `QuietUninstallString`) and returns immediately without waiting for it to finish.
    pub fn uninstall_app_with(app: &InstalledApp, silent: bool) -> Result<(), KormiError> {
        let command = parse_uninstall_command(app, silent)?;
        Command::new(&command.program)
            .args(&command.args)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|e| KormiError::Io(format!("failed to start uninstall of '{}': {e}", app.name)))
    }

    /// Starts installing a downloaded `.msi`/`.exe` non-blocking, through `ShellExecuteW` with
    /// the `runas` verb so UAC can prompt. MSI runs `msiexec.exe /i "<path>"` (with `/qn /norestart`
    /// when `silent`).
    pub fn install_asset_with(path: &Path, silent: bool) -> Result<(), KormiError> {
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| KormiError::InvalidInput(format!("invalid installer path: {}", path.display())))?;
        let kind = classify_windows_asset(name);
        if kind == WindowsAssetKind::Other {
            let reason = if is_payload_windows_exe(name) {
                "not an app installer (payload executable)"
            } else {
                "not an installable Windows installer (.msi or .exe)"
            };
            return Err(KormiError::Unsupported(format!("{reason}: {name}")));
        }
        if !path.is_file() {
            return Err(KormiError::NotFound(format!("installer not found: {}", path.display())));
        }
        let path_str = path.to_string_lossy().to_string();
        match kind {
            WindowsAssetKind::Msi => {
                let args = if silent {
                    format!("/i \"{path_str}\" /qn /norestart")
                } else {
                    format!("/i \"{path_str}\"")
                };
                shell_execute_wide("runas", "msiexec.exe", Some(&args), None, SW_SHOWNORMAL)
            }
            WindowsAssetKind::Exe => {
                let dir = path.parent().map(|p| p.to_string_lossy().to_string());
                shell_execute_wide("runas", &path_str, None, dir.as_deref(), SW_SHOWNORMAL)
            }
            WindowsAssetKind::Other => Err(KormiError::Unsupported(format!(
                "not an installable Windows installer (.msi or .exe): {name}"
            ))),
        }
    }

    // ----- deep-link protocol registration (HKCU\Software\Classes\githubstore) -----

    /// Reads the registered `shell\open\command` default value, if present.
    pub fn deep_link_protocol_command() -> Result<Option<String>, KormiError> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let command_path = format!("{DEEP_LINK_REG_PATH}\\shell\\open\\command");
        let key = match hkcu.open_subkey(command_path) {
            Ok(key) => key,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(KormiError::Io(format!("reading deep-link protocol command: {e}"))),
        };
        match key.get_raw_value("") {
            Ok(value) => Ok(decode_reg_string(value.vtype as u32, &value.bytes)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(KormiError::Io(format!("reading deep-link protocol command: {e}"))),
        }
    }

    /// True when `HKCU\Software\Classes\githubstore` has `URL Protocol` and its open command
    /// points at `exe`.
    pub fn is_deep_link_protocol_registered_for(exe: &Path) -> Result<bool, KormiError> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let root = match hkcu.open_subkey(DEEP_LINK_REG_PATH) {
            Ok(key) => key,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(KormiError::Io(format!("reading deep-link protocol key: {e}"))),
        };
        if root.get_raw_value("URL Protocol").is_err() {
            return Ok(false);
        }
        let command = deep_link_protocol_command()?;
        Ok(protocol_command_matches(command.as_deref(), exe))
    }

    /// Writes `URL:Kormi Store Protocol`, `URL Protocol`, `DefaultIcon` and
    /// `shell\open\command` (`"<exe>" "%1"`) under `HKCU\Software\Classes\githubstore`.
    pub fn register_deep_link_protocol_for(exe: &Path) -> Result<(), KormiError> {
        if exe.as_os_str().is_empty() {
            return Err(KormiError::InvalidInput(
                "cannot register deep-link protocol without an executable path".to_string(),
            ));
        }
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let map_err = |context: &str, e: std::io::Error| KormiError::Io(format!("{context}: {e}"));
        let (root, _) = hkcu
            .create_subkey(DEEP_LINK_REG_PATH)
            .map_err(|e| map_err("creating deep-link protocol key", e))?;
        root.set_value("", &DEEP_LINK_PROTOCOL_NAME)
            .map_err(|e| map_err("writing deep-link protocol name", e))?;
        root.set_value("URL Protocol", &"")
            .map_err(|e| map_err("writing URL Protocol marker", e))?;
        let (icon, _) = root
            .create_subkey("DefaultIcon")
            .map_err(|e| map_err("creating DefaultIcon key", e))?;
        icon.set_value("", &deep_link_icon_value(exe))
            .map_err(|e| map_err("writing DefaultIcon value", e))?;
        let (command, _) = root
            .create_subkey("shell\\open\\command")
            .map_err(|e| map_err("creating shell\\open\\command key", e))?;
        command
            .set_value("", &deep_link_open_command(exe))
            .map_err(|e| map_err("writing deep-link open command", e))?;
        Ok(())
    }

    /// Registers the protocol only when the existing registration does not already point at
    /// `exe`. Returns `true` when it wrote (or repaired) the registry entries.
    pub fn ensure_deep_link_protocol_registered_for(exe: &Path) -> Result<bool, KormiError> {
        if is_deep_link_protocol_registered_for(exe)? {
            return Ok(false);
        }
        register_deep_link_protocol_for(exe)?;
        Ok(true)
    }

    /// Removes `HKCU\Software\Classes\githubstore` (idempotent).
    pub fn unregister_deep_link_protocol() -> Result<(), KormiError> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        match hkcu.delete_subkey_all(DEEP_LINK_REG_PATH) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(KormiError::Io(format!("removing deep-link protocol key: {e}"))),
        }
    }
}

// ---------------------------------------------------------------------------
// non-Windows stubs (so pure helpers stay testable on any host)
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
mod platform {
    use super::*;

    fn unsupported() -> KormiError {
        KormiError::Unsupported("Windows-only integration".to_string())
    }

    pub fn scan_installed_apps() -> Result<Vec<InstalledApp>, KormiError> {
        Err(unsupported())
    }

    pub fn launch_app(_app: &InstalledApp) -> Result<(), KormiError> {
        Err(unsupported())
    }

    pub fn open_url(_url: &str) -> Result<(), KormiError> {
        Err(unsupported())
    }

    pub fn open_path_in_explorer(_path: &Path) -> Result<(), KormiError> {
        Err(unsupported())
    }

    pub fn uninstall_app(_app: &InstalledApp) -> Result<(), KormiError> {
        Err(unsupported())
    }

    pub fn uninstall_app_with(_app: &InstalledApp, _silent: bool) -> Result<(), KormiError> {
        Err(unsupported())
    }

    pub fn install_asset_with(_path: &Path, _silent: bool) -> Result<(), KormiError> {
        Err(unsupported())
    }

    pub fn deep_link_protocol_command() -> Result<Option<String>, KormiError> {
        Err(unsupported())
    }

    pub fn is_deep_link_protocol_registered_for(_exe: &Path) -> Result<bool, KormiError> {
        Err(unsupported())
    }

    pub fn register_deep_link_protocol_for(_exe: &Path) -> Result<(), KormiError> {
        Err(unsupported())
    }

    pub fn ensure_deep_link_protocol_registered_for(_exe: &Path) -> Result<bool, KormiError> {
        Err(unsupported())
    }

    pub fn unregister_deep_link_protocol() -> Result<(), KormiError> {
        Err(unsupported())
    }
}

// ---------------------------------------------------------------------------
// public wrappers
// ---------------------------------------------------------------------------

/// Scans the registry for installed applications (HKCU/HKLM, 64/32-bit).
pub fn scan_installed_apps() -> Result<Vec<InstalledApp>, KormiError> {
    platform::scan_installed_apps()
}

/// Launches an installed application.
pub fn launch_app(app: &InstalledApp) -> Result<(), KormiError> {
    platform::launch_app(app)
}

/// Opens an http(s) URL in the default browser.
pub fn open_url(url: &str) -> Result<(), KormiError> {
    platform::open_url(url)
}

/// Reveals a file or folder in Windows Explorer.
pub fn open_path_in_explorer(path: &Path) -> Result<(), KormiError> {
    platform::open_path_in_explorer(path)
}

/// Starts uninstalling an app interactively (non-blocking).
pub fn uninstall_app(app: &InstalledApp) -> Result<(), KormiError> {
    platform::uninstall_app(app)
}

/// Starts uninstalling an app (non-blocking); `silent` requests MSI `/qn /norestart` or the
/// app's `QuietUninstallString`.
pub fn uninstall_app_with(app: &InstalledApp, silent: bool) -> Result<(), KormiError> {
    platform::uninstall_app_with(app, silent)
}

/// Starts installing a downloaded `.msi`/`.exe` interactively (non-blocking; UAC via `runas`).
pub fn install_asset(path: &Path) -> Result<(), KormiError> {
    platform::install_asset_with(path, false)
}

/// Starts installing a downloaded `.msi`/`.exe` silently (MSI `/qn /norestart`; EXE unchanged).
pub fn install_asset_silent(path: &Path) -> Result<(), KormiError> {
    platform::install_asset_with(path, true)
}

/// Starts installing a downloaded `.msi`/`.exe` with explicit silent flag.
pub fn install_asset_with(path: &Path, silent: bool) -> Result<(), KormiError> {
    platform::install_asset_with(path, silent)
}

/// Parses the current process launch arguments (skipping `argv[0]`) for a deep link.
pub fn current_launch_deep_link() -> Option<crate::deeplink::DeepLinkDestination> {
    deep_link_from_args(std::env::args().skip(1))
}

/// Reads the registered `HKCU\Software\Classes\githubstore\shell\open\command` value.
pub fn deep_link_protocol_command() -> Result<Option<String>, KormiError> {
    platform::deep_link_protocol_command()
}

/// Whether the protocol is registered under HKCU and its command points at `exe`.
pub fn is_deep_link_protocol_registered_for(exe: &Path) -> Result<bool, KormiError> {
    platform::is_deep_link_protocol_registered_for(exe)
}

/// Registers `githubstore://` under `HKCU\Software\Classes\githubstore` pointing at `exe`
/// (`shell\open\command` = `"<exe>" "%1"`, `DefaultIcon` = `"<exe>",1`, `URL Protocol`).
pub fn register_deep_link_protocol_for(exe: &Path) -> Result<(), KormiError> {
    platform::register_deep_link_protocol_for(exe)
}

/// Registers `githubstore://` for the current executable.
pub fn register_deep_link_protocol() -> Result<(), KormiError> {
    let exe = std::env::current_exe()
        .map_err(|e| KormiError::Io(format!("resolving current executable: {e}")))?;
    platform::register_deep_link_protocol_for(&exe)
}

/// Registers `githubstore://` for `exe` only when the existing registration is missing or points
/// elsewhere. Returns `true` when the registry was updated.
pub fn ensure_deep_link_protocol_registered_for(exe: &Path) -> Result<bool, KormiError> {
    platform::ensure_deep_link_protocol_registered_for(exe)
}

/// Ensures the `githubstore://` protocol registration points at the current executable.
pub fn ensure_deep_link_protocol_registered() -> Result<bool, KormiError> {
    let exe = std::env::current_exe()
        .map_err(|e| KormiError::Io(format!("resolving current executable: {e}")))?;
    platform::ensure_deep_link_protocol_registered_for(&exe)
}

/// Removes the per-user `githubstore://` protocol registration (idempotent).
pub fn unregister_deep_link_protocol() -> Result<(), KormiError> {
    platform::unregister_deep_link_protocol()
}

// ---------------------------------------------------------------------------
// tests (pure logic + temp-dir launch resolution; no registry access)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::RepoOwner;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("kormi-core-win-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn asset(name: &str, size: u64) -> ReleaseAsset {
        ReleaseAsset {
            id: 1,
            name: name.to_string(),
            size,
            browser_download_url: format!("https://example.invalid/{name}"),
            ..Default::default()
        }
    }

    fn repo(owner: &str, name: &str) -> RepoSummary {
        RepoSummary {
            id: 1,
            name: name.to_string(),
            full_name: format!("{owner}/{name}"),
            owner: RepoOwner {
                login: owner.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn installed(name: &str, extra: impl FnOnce(&mut InstalledApp)) -> InstalledApp {
        let mut app = InstalledApp {
            name: name.to_string(),
            registry_key: format!("HKLM\\SOFTWARE\\...\\Uninstall\\{name}"),
            ..Default::default()
        };
        extra(&mut app);
        app
    }

    #[test]
    fn classify_assets_by_extension() {
        assert_eq!(classify_windows_asset("Komi-Store.msi"), WindowsAssetKind::Msi);
        assert_eq!(classify_windows_asset("komi setup.EXE"), WindowsAssetKind::Exe);
        assert_eq!(classify_windows_asset("komi.msix"), WindowsAssetKind::Other);
        assert_eq!(classify_windows_asset("komi.zip"), WindowsAssetKind::Other);
        assert_eq!(classify_windows_asset("komi.exe.sha256"), WindowsAssetKind::Other);
    }

    #[test]
    fn payload_exe_tokens_are_bounded_and_override_installer_tokens() {
        for name in [
            "orca-runtime-win32-x64.exe",
            "orca-runtime-win32-arm64.exe",
            "Foo-portable.exe",
            "foo_unpacked.exe",
            "Foo-helper.exe",
            "Foo-Sidecar.exe",
            "App-daemon.exe",
            "App-Updater.exe",
            "App-elevate.exe",
            "crashpad.exe",
            "crashreporter.exe",
            "crash-handler.exe",
            "symbols.exe",
            "resources.exe",
            "locales.exe",
            "payload.exe",
            "redist.exe",
            "redistributable.exe",
            "app-Runtime-Setup.exe",
            "runtime-setup.exe",
            "windowsdesktop-runtime-setup.exe",
        ] {
            assert!(is_payload_windows_exe(name), "{name} should be a payload");
            assert_eq!(classify_windows_asset(name), WindowsAssetKind::Other, "{name}");
            assert!(!is_installable_windows_asset(name), "{name}");
        }
        // Tokens are bounded: they must not fire inside ordinary words.
        for name in [
            "Foo.exe",
            "Foo-setup.exe",
            "Foo-installer.exe",
            "foo_install_x64.exe",
            "orca-windows-setup.exe",
            "orca-windows-setup-arm64.exe",
            "helperless.exe",
            "runtimeapp.exe",
            "portableapp.exe",
            "Komi.msi",
        ] {
            assert!(!is_payload_windows_exe(name), "{name} should not be a payload");
            assert!(is_installable_windows_asset(name), "{name}");
        }
        assert_eq!(classify_windows_asset("Foo-setup.exe"), WindowsAssetKind::Exe);
        assert_eq!(classify_windows_asset("Foo-installer.exe"), WindowsAssetKind::Exe);
        assert_eq!(classify_windows_asset("Komi.msi"), WindowsAssetKind::Msi);
        assert!(has_installer_name_token("orca-windows-setup.exe"));
        assert!(has_installer_name_token("Foo-INSTALLER.exe"));
        assert!(has_installer_name_token("foo_install_x64.exe"));
        assert!(!has_installer_name_token("Foo.exe"));
        assert!(!has_installer_name_token("kormi-store.exe"));
    }

    fn orca_assets() -> Vec<ReleaseAsset> {
        let mut id = 0;
        let mut mk = |name: &str, size: u64| {
            id += 1;
            ReleaseAsset { id, ..asset(name, size) }
        };
        vec![
            mk("orca-runtime-win32-x64.exe", 128_050_688),
            mk("orca-runtime-win32-arm64.exe", 128_050_688),
            mk("orca-runtime-win32-x64.exe.sha256", 65),
            mk("orca-windows-setup.exe", 223_363_328),
            mk("orca-windows-setup-arm64.exe", 223_363_328),
            mk("orca-windows-setup.exe.blockmap", 12_345),
            mk("latest.yml", 512),
            mk("latest-mac.yml", 512),
            mk("orca-1.4.315-mac-arm64.dmg", 300_000_000),
            mk("orca-1.4.315-linux-x86_64.AppImage", 300_000_000),
        ]
    }

    #[test]
    fn choose_picks_orca_setup_not_runtime_payloads() {
        let assets = orca_assets();
        for prefer_exe in [false, true] {
            assert_eq!(
                choose_windows_asset_with_priority(&assets, WindowsArch::X64, prefer_exe).unwrap().name,
                "orca-windows-setup.exe",
                "x64 must pick the real installer over orca-runtime-win32-x64.exe"
            );
            assert_eq!(
                choose_windows_asset_with_priority(&assets, WindowsArch::Arm64, prefer_exe).unwrap().name,
                "orca-windows-setup-arm64.exe",
                "arm64 must pick the ARM64 setup over the universal setup and runtime payloads"
            );
        }
        assert_eq!(choose_windows_asset(&assets, WindowsArch::X64).unwrap().name, "orca-windows-setup.exe");
        assert_eq!(choose_windows_asset(&assets, WindowsArch::Arm64).unwrap().name, "orca-windows-setup-arm64.exe");
        // Runtime payloads, checksums and blockmaps alone offer no installable asset.
        let payloads_only = vec![
            asset("orca-runtime-win32-x64.exe", 128_050_688),
            asset("orca-runtime-win32-arm64.exe", 128_050_688),
            asset("orca-runtime-win32-x64.exe.sha256", 65),
            asset("orca-windows-setup.exe.blockmap", 12_345),
            asset("latest.yml", 512),
        ];
        assert!(choose_windows_asset(&payloads_only, WindowsArch::X64).is_none());
    }

    #[test]
    fn choose_prefers_setup_names_over_generic_exes_but_keeps_unknown_exes() {
        // A plain unknown Foo.exe is still installable/selectable when it is the only candidate.
        let only_generic = vec![asset("Foo.exe", 500)];
        assert_eq!(choose_windows_asset(&only_generic, WindowsArch::X64).unwrap().name, "Foo.exe");
        assert_eq!(choose_windows_asset(&only_generic, WindowsArch::Arm64).unwrap().name, "Foo.exe");

        // Foo.exe + Foo-setup.exe picks the setup even if the generic exe is larger and arch-tagged.
        let mixed = vec![
            asset("Foo-x64.exe", 900),
            asset("Foo-setup.exe", 100),
            asset("Foo-runtime-x64.exe", 2_000),
        ];
        for arch in [WindowsArch::X64, WindowsArch::Arm64] {
            assert_eq!(choose_windows_asset(&mixed, arch).unwrap().name, "Foo-setup.exe");
            assert_eq!(choose_windows_asset_with_priority(&mixed, arch, true).unwrap().name, "Foo-setup.exe");
        }

        // Among explicit installer names, matching architecture still beats universal and size.
        let setups = vec![
            asset("Foo-setup.exe", 900),
            asset("Foo-setup-x64.exe", 100),
            asset("Foo-setup-arm64.exe", 100),
        ];
        assert_eq!(choose_windows_asset(&setups, WindowsArch::X64).unwrap().name, "Foo-setup-x64.exe");
        assert_eq!(choose_windows_asset(&setups, WindowsArch::Arm64).unwrap().name, "Foo-setup-arm64.exe");
    }

    #[test]
    fn arch_markers_follow_upstream_matcher() {
        assert_eq!(match_windows_arch("app-1.2.3-amd64.msi"), WindowsArchMatch::Known(WindowsArch::X64));
        assert_eq!(match_windows_arch("app_x86_64-setup.exe"), WindowsArchMatch::Known(WindowsArch::X64));
        assert_eq!(match_windows_arch("app-win64.exe"), WindowsArchMatch::Known(WindowsArch::X64));
        assert_eq!(match_windows_arch("app-arm64.exe"), WindowsArchMatch::Known(WindowsArch::Arm64));
        assert_eq!(match_windows_arch("app-aarch64.msi"), WindowsArchMatch::Known(WindowsArch::Arm64));
        assert_eq!(match_windows_arch("app-x86.exe"), WindowsArchMatch::Known(WindowsArch::X86));
        assert_eq!(match_windows_arch("app-win32.exe"), WindowsArchMatch::Known(WindowsArch::X86));
        assert_eq!(match_windows_arch("app-universal.msi"), WindowsArchMatch::Universal);
        assert_eq!(match_windows_arch("app-setup.exe"), WindowsArchMatch::Universal);
        assert_eq!(match_windows_arch("app-riscv64.AppImage"), WindowsArchMatch::Foreign);
        assert_eq!(match_windows_arch("app-ppc64le.AppImage"), WindowsArchMatch::Foreign);
        // x86_64 must not be misread as x86; arm64 not as arm.
        assert!(asset_arch_compatible("app-x86_64.exe", WindowsArch::X64));
        assert!(asset_arch_compatible("app-x86.exe", WindowsArch::X64));
        assert!(!asset_arch_compatible("app-arm64.exe", WindowsArch::X64));
        assert!(asset_arch_compatible("app-arm64.exe", WindowsArch::Arm64));
        assert!(!asset_arch_compatible("app-x86.exe", WindowsArch::Arm64));
        assert!(asset_arch_compatible("app-arm.exe", WindowsArch::Arm64));
        assert!(asset_arch_compatible("app-universal.exe", WindowsArch::Arm64));
        assert!(!asset_arch_compatible("app-riscv64.exe", WindowsArch::X64));
    }

    #[test]
    fn flavor_rank_prefers_stable_then_prerelease_then_unstable_then_debug() {
        assert_eq!(asset_flavor_rank("app-1.0.exe"), 3);
        assert_eq!(asset_flavor_rank("app-1.0-beta.2.exe"), 2);
        assert_eq!(asset_flavor_rank("app-1.0-rc1.exe"), 2);
        assert_eq!(asset_flavor_rank("app-1.0-nightly.exe"), 1);
        assert_eq!(asset_flavor_rank("app-1.0-debug.exe"), 0);
        assert_eq!(asset_flavor_rank("app-1.0-preview.exe"), 2);
        // "pre" must not match inside a normal word like "premium".
        assert_eq!(asset_flavor_rank("app-premium-1.0.exe"), 3);
    }

    #[test]
    fn choose_prefers_msi_stable_and_matching_arch() {
        let assets = vec![
            asset("app-1.0-x64.exe", 100),
            asset("app-1.0-x64.msi", 50),
            asset("app-1.0-beta1-x64.msi", 200),
            asset("app-1.0-arm64.msi", 300),
            asset("app-1.0.zip", 900),
            asset("app-1.0-x64.exe.sha256", 1),
        ];
        let chosen = choose_windows_asset(&assets, WindowsArch::X64).unwrap();
        assert_eq!(chosen.name, "app-1.0-x64.msi");
        // Preferring exe flips the extension order.
        let chosen = choose_windows_asset_with_priority(&assets, WindowsArch::X64, true).unwrap();
        assert_eq!(chosen.name, "app-1.0-x64.exe");
        // On arm64 the arm build beats the incompatible x64 ones even though it shares rank.
        let chosen = choose_windows_asset(&assets, WindowsArch::Arm64).unwrap();
        assert_eq!(chosen.name, "app-1.0-arm64.msi");
    }

    #[test]
    fn choose_handles_arm_and_generic_assets() {
        let arm_assets = vec![
            asset("app-1.0-x64.msi", 50),
            asset("app-1.0-arm64.msi", 40),
            asset("app-1.0-universal.exe", 60),
        ];
        assert_eq!(choose_windows_asset(&arm_assets, WindowsArch::Arm64).unwrap().name, "app-1.0-arm64.msi");
        let generic = vec![asset("app-setup.exe", 10), asset("app-setup.msi", 10)];
        // Equal rank inputs -> MSI extension preference decides before the name tie-break.
        assert_eq!(choose_windows_asset(&generic, WindowsArch::X64).unwrap().name, "app-setup.msi");
        assert_eq!(
            choose_windows_asset_with_priority(&generic, WindowsArch::X64, true).unwrap().name,
            "app-setup.exe"
        );
        // Losing architecture (x64 on arm64, no arm build) still beats nothing when only option.
        let only_x64 = vec![asset("app-1.0-x64.exe", 10)];
        assert_eq!(choose_windows_asset(&only_x64, WindowsArch::Arm64).unwrap().name, "app-1.0-x64.exe");
        // No installer assets at all -> None.
        let none = vec![asset("app-1.0.zip", 10), asset("app-1.0.tar.gz", 5)];
        assert!(choose_windows_asset(&none, WindowsArch::X64).is_none());
        assert!(choose_windows_asset(&[], WindowsArch::X64).is_none());
        // Equal rank prefers the larger file.
        let sizes = vec![asset("a-x64.msi", 10), asset("b-x64.msi", 20)];
        assert_eq!(choose_windows_asset(&sizes, WindowsArch::X64).unwrap().name, "b-x64.msi");
    }

    #[test]
    fn registry_string_decoding_and_env_expansion() {
        let mut bytes: Vec<u8> = "C:\\Program Files\\Komi".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        bytes.extend_from_slice(&[0, 0]);
        assert_eq!(decode_reg_string(1, &bytes).as_deref(), Some("C:\\Program Files\\Komi"));
        assert_eq!(decode_reg_string(2, &bytes).as_deref(), Some("C:\\Program Files\\Komi"));
        assert_eq!(decode_reg_string(4, &bytes), None);
        assert_eq!(decode_reg_string(1, &[1, 2, 3]), None);
        assert_eq!(decode_reg_string(1, &[]), None);

        let env = expand_env_vars_with("C:\\Users\\%USER%\\%MISSING%\\x", |k| {
            if k == "USER" { Some("alice".to_string()) } else { None }
        });
        assert_eq!(env, "C:\\Users\\alice\\%MISSING%\\x");
        assert_eq!(expand_env_vars_with("100% done %", |_| None), "100% done %");
        let expanded = expand_env_vars("%SystemRoot%\\System32");
        assert!(!expanded.contains("%SystemRoot%") || std::env::var("SystemRoot").is_err());
    }

    #[test]
    fn command_line_splitting_and_display_icon() {
        assert_eq!(
            split_command_line("\"C:\\Program Files\\Komi\\unins000.exe\" /SILENT /NORESTART"),
            vec!["C:\\Program Files\\Komi\\unins000.exe", "/SILENT", "/NORESTART"]
        );
        assert_eq!(
            split_command_line("MsiExec.exe /I{12345678-1234-1234-1234-1234567890AB}"),
            vec!["MsiExec.exe", "/I{12345678-1234-1234-1234-1234567890AB}"]
        );
        assert_eq!(split_command_line("  a   \"b c\"  "), vec!["a", "b c"]);
        assert_eq!(split_command_line("\"say \\\"hi\\\"\" x"), vec!["say \"hi\"", "x"]);

        assert_eq!(
            parse_display_icon("\"C:\\Program Files\\Komi\\komi.exe\",0").as_deref(),
            Some("C:\\Program Files\\Komi\\komi.exe")
        );
        assert_eq!(parse_display_icon("C:\\Apps\\Komi\\komi.exe,0").as_deref(), Some("C:\\Apps\\Komi\\komi.exe"));
        assert_eq!(parse_display_icon("C:\\Apps\\Komi\\komi.exe,-101").as_deref(), Some("C:\\Apps\\Komi\\komi.exe"));
        assert_eq!(parse_display_icon("C:\\Apps\\Komi, Inc\\komi.exe").as_deref(), Some("C:\\Apps\\Komi, Inc\\komi.exe"));
        assert_eq!(parse_display_icon("C:\\Apps\\komi.ico").as_deref(), Some("C:\\Apps\\komi.ico"));
        assert_eq!(parse_display_icon("   "), None);
    }

    #[test]
    fn msi_command_parsing() {
        let app = installed("Komi Store", |a| {
            a.uninstall_string = Some("MsiExec.exe /I{12345678-1234-1234-1234-1234567890ab}".into());
            a.registry_key = "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{12345678-1234-1234-1234-1234567890AB}".into();
        });
        let cmd = parse_uninstall_command(&app, false).unwrap();
        assert!(cmd.is_msi);
        assert_eq!(cmd.program, "msiexec.exe");
        assert_eq!(cmd.args, vec!["/x", "{12345678-1234-1234-1234-1234567890AB}"]);
        assert_eq!(cmd.product_code.as_deref(), Some("{12345678-1234-1234-1234-1234567890AB}"));

        let silent = parse_uninstall_command(&app, true).unwrap();
        assert_eq!(silent.args, vec!["/x", "{12345678-1234-1234-1234-1234567890AB}", "/qn", "/norestart"]);

        // Product code can come from the registry key when the command has none.
        let guid_only_key = installed("FromKey", |a| {
            a.uninstall_string = Some("MsiExec.exe /X".into());
            a.registry_key = "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}".into();
        });
        assert_eq!(
            parse_uninstall_command(&guid_only_key, false).unwrap().product_code.as_deref(),
            Some("{AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE}")
        );
        assert!(find_msi_product_code("no guid here").is_none());
        assert!(find_msi_product_code("{not-a-guid}").is_none());
        assert_eq!(product_code_from_registry_key("HKLM\\Software\\Uninstall\\SomeApp"), None);
    }

    #[test]
    fn non_msi_command_parsing_uses_quiet_when_silent() {
        let app = installed("Plain App", |a| {
            a.uninstall_string = Some("\"C:\\Program Files\\Plain App\\unins000.exe\" /SILENT".into());
            a.quiet_uninstall_string = Some("\"C:\\Program Files\\Plain App\\unins000.exe\" /VERYSILENT".into());
        });
        let cmd = parse_uninstall_command(&app, false).unwrap();
        assert!(!cmd.is_msi);
        assert_eq!(cmd.program, "C:\\Program Files\\Plain App\\unins000.exe");
        assert_eq!(cmd.args, vec!["/SILENT"]);
        let quiet = parse_uninstall_command(&app, true).unwrap();
        assert_eq!(quiet.program, "C:\\Program Files\\Plain App\\unins000.exe");
        assert_eq!(quiet.args, vec!["/VERYSILENT"]);
        // Without a quiet string, silent still runs the normal command.
        let mut no_quiet = app.clone();
        no_quiet.quiet_uninstall_string = None;
        assert_eq!(parse_uninstall_command(&no_quiet, true).unwrap().args, vec!["/SILENT"]);
        // Nothing recorded -> NotFound.
        let empty = installed("Nothing", |_| {});
        assert!(matches!(parse_uninstall_command(&empty, false), Err(KormiError::NotFound(_))));
    }

    #[test]
    fn installed_name_matching_heuristics() {
        let kormi_repo = repo("komi-store", "komi-store");
        let apps = vec![
            installed("Komi Store", |a| {
                a.publisher = Some("Komi Store".into());
                a.display_icon = Some("C:\\Users\\me\\AppData\\Local\\Komi\\komi.exe,0".into());
            }),
            installed("Godot Engine", |_| {}),
            installed("Visual Studio Code", |_| {}),
        ];
        let matched = match_installed(&kormi_repo, &apps).unwrap();
        assert_eq!(matched.name, "Komi Store");

        // Exact normalized equality, owner-prefixed, exe stem, dir name, containment.
        assert!(installed_match_score(&kormi_repo, &installed("KOMI-STORE", |_| {})).unwrap() >= 100);
        assert!(installed_match_score(&kormi_repo, &installed("komistore-komi-store", |_| {})).is_some());
        assert!(installed_match_score(&kormi_repo, &installed("Komi Store Beta", |_| {})).is_some());
        assert!(installed_match_score(
            &repo("obsidianmd", "obsidian"),
            &installed("Something Else", |a| a.install_location = Some("C:\\Program Files\\Obsidian".into()))
        )
        .is_some());
        assert!(installed_match_score(
            &repo("owner", "superapp"),
            &installed("Unrelated", |a| a.display_icon = Some("C:\\Program Files\\X\\superapp.exe,0".into()))
        )
        .is_some());
        assert!(installed_match_score(&kormi_repo, &installed("Godot Engine", |_| {})).is_none());
        // Publisher bonus applies only on top of a name match.
        let base = installed("Komi Store", |a| a.publisher = None);
        let with_pub = installed("Komi Store", |a| a.publisher = Some("Komi Store Team".into()));
        assert_eq!(installed_match_score(&kormi_repo, &with_pub).unwrap(), installed_match_score(&kormi_repo, &base).unwrap() + 5);

        // Best match wins regardless of order.
        let reversed: Vec<InstalledApp> = apps.into_iter().rev().collect();
        assert_eq!(match_installed(&kormi_repo, &reversed).unwrap().name, "Komi Store");
        assert!(match_installed(&repo("x", "unrelated-thing"), &[installed("Godot Engine", |_| {})]).is_none());
    }

    #[test]
    fn repo_name_variants_strip_desktop_suffixes() {
        assert_eq!(repo_name_variants(&repo("a", "Foo-Desktop")), vec!["foodesktop", "foo"]);
        assert_eq!(repo_name_variants(&repo("a", "Bar")), vec!["bar"]);
        let app = installed("Foo", |_| {});
        assert!(installed_match_score(&repo("a", "foo-desktop"), &app).is_some());
    }

    #[test]
    fn resolve_launch_exe_prefers_display_icon_then_install_dir_then_uninstall_dir() {
        let root = temp_dir("launch");
        let app_dir = root.join("App");
        std::fs::create_dir_all(app_dir.join("bin")).unwrap();
        let main_exe = app_dir.join("Komi.exe");
        let uninstaller = app_dir.join("unins000.exe");
        let helper = app_dir.join("setup.exe");
        let nested = app_dir.join("bin").join("komi-helper.exe");
        std::fs::write(&uninstaller, b"x").unwrap();
        std::fs::write(&helper, b"x").unwrap();
        std::fs::write(&main_exe, b"x").unwrap();
        std::fs::write(&nested, b"x").unwrap();

        // DisplayIcon exe wins when it exists.
        let app = installed("Komi", |a| {
            a.install_location = Some(app_dir.to_string_lossy().to_string());
            a.display_icon = Some(format!("\"{}\",0", main_exe.display()));
            a.uninstall_string = Some(format!("\"{}\" /SILENT", uninstaller.display()));
        });
        assert_eq!(resolve_launch_exe(&app).unwrap(), main_exe);

        // Without DisplayIcon, InstallLocation scan skips the uninstaller and setup/helpers.
        let mut no_icon = app.clone();
        no_icon.display_icon = None;
        let resolved = resolve_launch_exe(&no_icon).unwrap();
        assert_eq!(resolved.file_name().unwrap().to_string_lossy(), "Komi.exe");
        assert_ne!(resolved, uninstaller);
        assert_ne!(resolved, helper);

        // DisplayIcon pointing at a missing exe falls through to InstallLocation.
        let mut missing_icon = app.clone();
        missing_icon.display_icon = Some(format!("{}\\gone.exe,0", app_dir.display()));
        assert_eq!(resolve_launch_exe(&missing_icon).unwrap(), main_exe);

        // Uninstaller directory scan when InstallLocation is absent.
        let mut uninstall_only = app.clone();
        uninstall_only.display_icon = None;
        uninstall_only.install_location = None;
        assert_eq!(resolve_launch_exe(&uninstall_only).unwrap(), main_exe);

        // Uninstaller itself is never returned, even when it is the only exe.
        let lonely = root.join("Lonely");
        std::fs::create_dir_all(&lonely).unwrap();
        let only_uninstaller = lonely.join("unins000.exe");
        std::fs::write(&only_uninstaller, b"x").unwrap();
        let barren = installed("Lonely", |a| {
            a.install_location = Some(lonely.to_string_lossy().to_string());
            a.uninstall_string = Some(format!("\"{}\"", only_uninstaller.display()));
        });
        assert_eq!(resolve_launch_exe(&barren), None);

        // DisplayIcon .ico is ignored; nothing else available.
        let ico_only = installed("Ico", |a| a.display_icon = Some(format!("{}\\app.ico", root.display())));
        assert_eq!(resolve_launch_exe(&ico_only), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_asset_validates_kind_and_existence() {
        let root = temp_dir("install");
        let zip = root.join("app.zip");
        std::fs::write(&zip, b"x").unwrap();
        #[cfg(windows)]
        assert!(matches!(install_asset(&zip), Err(KormiError::Unsupported(_))));
        // Payload EXEs (including runtime installers) are rejected as Unsupported before launch/UAC.
        let payload = root.join("orca-runtime-win32-x64.exe");
        std::fs::write(&payload, b"x").unwrap();
        assert!(matches!(install_asset(&payload), Err(KormiError::Unsupported(_))));
        assert!(matches!(install_asset_with(&payload, false), Err(KormiError::Unsupported(_))));
        assert!(matches!(
            install_asset(Path::new("missing/windowsdesktop-runtime-setup.exe")),
            Err(KormiError::Unsupported(_))
        ));
        let missing_msi = root.join("missing.msi");
        #[cfg(windows)]
        assert!(matches!(install_asset(&missing_msi), Err(KormiError::NotFound(_))));
        // Never reached on non-Windows (returns Unsupported before checks).
        #[cfg(not(windows))]
        assert!(matches!(install_asset(&zip), Err(KormiError::Unsupported(_))));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn scan_installed_apps_smoke() {
        // Reads the real registry (read-only) and must never panic.
        let apps = scan_installed_apps().expect("registry scan should succeed");
        for app in &apps {
            assert!(!app.name.trim().is_empty());
            assert!(app.uninstall_string.is_some() || app.quiet_uninstall_string.is_some());
            assert!(app.registry_key.starts_with("HKLM\\") || app.registry_key.starts_with("HKCU\\"));
        }
    }

    #[test]
    fn deep_link_protocol_values_match_upstream_registration() {
        let exe = Path::new(r"C:\Program Files\Kormi Store\kormi-store.exe");
        assert_eq!(
            deep_link_open_command(exe),
            r#""C:\Program Files\Kormi Store\kormi-store.exe" "%1""#
        );
        assert_eq!(deep_link_icon_value(exe), r#""C:\Program Files\Kormi Store\kormi-store.exe",1"#);
        assert_eq!(DEEP_LINK_REG_PATH, r"Software\Classes\githubstore");
        assert!(protocol_command_matches(Some(&deep_link_open_command(exe)), exe));
        assert!(protocol_command_matches(
            Some(&format!("  {}  ", deep_link_open_command(exe).to_uppercase())),
            exe
        ));
        assert!(!protocol_command_matches(None, exe));
        assert!(!protocol_command_matches(Some(r#""C:\Old\komi.exe" "%1""#), exe));
        assert!(!protocol_command_matches(Some(r#""C:\Program Files\Kormi Store\kormi-store.exe""#), exe));
    }

    #[test]
    fn launch_args_deep_link_parsing_is_pure() {
        let args = vec![
            "--autostart".to_string(),
            r#""githubstore://auth?handoff=abc&state=xyz""#.to_string(),
            "githubstore://home".to_string(),
        ];
        assert_eq!(
            find_deep_link_arg(&args).as_deref(),
            Some("githubstore://auth?handoff=abc&state=xyz")
        );
        assert_eq!(
            deep_link_from_args(&args),
            Some(crate::deeplink::DeepLinkDestination::AuthHandoff {
                handoff_id: "abc".into(),
                state: "xyz".into(),
            })
        );
        // No deep link in plain flags.
        assert_eq!(find_deep_link_arg(["--version", "foo"]), None);
        assert_eq!(deep_link_from_args(["--version", "foo"]), None);
        // Quoted and whitespace-padded arguments are trimmed.
        assert_eq!(
            find_deep_link_arg(["  \"githubstore://tweaks/feedback\"  "]).as_deref(),
            Some("githubstore://tweaks/feedback")
        );
        // A URL argument on github.com also parses as a repository destination.
        assert_eq!(
            deep_link_from_args(["https://github.com/owner/repo"]),
            Some(crate::deeplink::DeepLinkDestination::Repository {
                owner: "owner".into(),
                repo: "repo".into(),
            })
        );
        // Unparseable githubstore:// arg is found by find_deep_link_arg but not dispatched.
        assert_eq!(
            find_deep_link_arg(["githubstore://repo/bad%20owner/x"]).as_deref(),
            Some("githubstore://repo/bad%20owner/x")
        );
        assert_eq!(deep_link_from_args(["githubstore://repo/bad%20owner/x"]), None);
        // First parseable argument wins.
        assert_eq!(
            deep_link_from_args(["githubstore://bogus", "githubstore://apps", "githubstore://home"]),
            Some(crate::deeplink::DeepLinkDestination::Apps)
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn deep_link_protocol_registration_is_windows_only() {
        let exe = Path::new("kormi-store.exe");
        assert!(matches!(register_deep_link_protocol_for(exe), Err(KormiError::Unsupported(_))));
        assert!(matches!(unregister_deep_link_protocol(), Err(KormiError::Unsupported(_))));
        assert!(matches!(deep_link_protocol_command(), Err(KormiError::Unsupported(_))));
    }
}
