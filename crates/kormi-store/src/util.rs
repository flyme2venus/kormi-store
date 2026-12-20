//! Small pure helpers shared by the app: formatting, version comparison, time math and error
//! mapping to localized messages.

use kormi_core::{DiscoveryPlatform, KormiError, WindowsAssetKind};

use crate::i18n::{tr, tf};

/// 64-bit FNV-1a hash (stable across runs and Rust versions; used for cache file names).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Lowercase hex of a 64-bit hash.
pub fn hex64(value: u64) -> String {
    format!("{value:016x}")
}

/// Compact number formatting as on Manga cards: `999`, `1.2k`, `12k`, `1.2M`, `12M`.
pub fn compact_number(n: u64) -> String {
    if n >= 1_000_000 {
        let v = n as f64 / 1_000_000.0;
        if n >= 10_000_000 {
            format!("{v:.0}M")
        } else {
            format!("{v:.1}M")
        }
    } else if n >= 1_000 {
        let v = n as f64 / 1_000.0;
        if n >= 10_000 {
            format!("{v:.0}k")
        } else {
            format!("{v:.1}k")
        }
    } else {
        n.to_string()
    }
}

/// Human-readable byte size (`0 B`, `532 B`, `1.4 KB`, `12.3 MB`, `1.1 GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let f = bytes as f64;
    if f < KB * KB {
        format!("{:.1} KB", f / KB)
    } else if f < KB * KB * KB {
        format!("{:.1} MB", f / (KB * KB))
    } else {
        format!("{:.1} GB", f / (KB * KB * KB))
    }
}

/// Strips a leading `v`/`V` (and whitespace) from a release tag: `v1.2.3` → `1.2.3`.
pub fn strip_tag(tag: &str) -> String {
    let t = tag.trim();
    let t = t.strip_prefix(['v', 'V']).filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(t);
    t.to_string()
}

/// Best-effort version comparison: whether `latest` (a release tag) is newer than `installed`.
pub fn version_is_newer(latest: &str, installed: &str) -> bool {
    let a = strip_tag(latest).to_ascii_lowercase();
    let b = strip_tag(installed).to_ascii_lowercase();
    if a.is_empty() {
        return false;
    }
    if b.is_empty() {
        return true;
    }
    if a == b {
        return false;
    }
    let (na, sa) = parse_version(&a);
    let (nb, sb) = parse_version(&b);
    if na.is_empty() || nb.is_empty() {
        // Non-numeric tags (e.g. "nightly"): any different tag counts as an update.
        return true;
    }
    let len = na.len().max(nb.len());
    for i in 0..len {
        let x = na.get(i).copied().unwrap_or(0);
        let y = nb.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    // Same numeric core: a suffix (beta/rc) is older than the plain release; two suffixes compare
    // as strings (beta.2 > beta.1).
    match (sa, sb) {
        (false, true) => true,
        (true, false) => false,
        (true, true) => a > b,
        (false, false) => false,
    }
}

/// Splits a version into its leading numeric components and whether it carries a pre-release
/// suffix (`1.2.0-beta.1`, `1.2.0b1`, `1.2.0+meta`).
fn parse_version(s: &str) -> (Vec<u64>, bool) {
    let core = s.split(['-', '+']).next().unwrap_or(s);
    let mut nums = Vec::new();
    let mut suffix = core.len() < s.len();
    for piece in core.split('.') {
        let digits: String = piece.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            suffix |= !nums.is_empty();
            break;
        }
        nums.push(digits.parse().unwrap_or(0));
        if piece.len() > digits.len() {
            suffix = true;
        }
    }
    (nums, suffix)
}

/// First two alphanumeric characters of a name, uppercased (monogram for icon tiles).
pub fn initials(name: &str) -> String {
    let out: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if out.is_empty() { "?".to_string() } else { out }
}

/// Maximum byte length of a sanitized file name. Keeps `downloads\<owner>\<repo>\<file>` near
/// Windows' MAX_PATH budget while leaving room for the directory prefix.
pub const MAX_FILE_NAME_BYTES: usize = 200;

/// Truncates `text` to at most `max_bytes` bytes on a UTF-8 character boundary.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    &text[..end]
}

/// Shortens an over-long sanitized file name: keeps the extension, truncates the stem on a char
/// boundary and appends a short FNV hash so distinct long names stay distinct.
fn cap_file_name(name: &str) -> String {
    if name.len() <= MAX_FILE_NAME_BYTES {
        return name.to_string();
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && e.len() <= 24 => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    let hash = hex64(fnv1a64(name.as_bytes()));
    let suffix = format!("-{}", &hash[..8]);
    let stem_budget = MAX_FILE_NAME_BYTES.saturating_sub(ext.len() + suffix.len());
    let stem = truncate_utf8(stem, stem_budget).trim_end_matches(['.', '-', '_']);
    let stem = if stem.is_empty() { "file" } else { stem };
    format!("{stem}{suffix}{ext}")
}

/// Makes `name` safe to use as a single file name (no path separators, no `..`, no Windows
/// reserved device names such as `CON` or `NUL.exe`) and caps its length (≤ 200 bytes, keeping the
/// extension and appending a short hash when truncated).
pub fn safe_file_name(name: &str) -> String {
    // Drop any directory components first, then replace unsafe characters.
    let base = name.trim().rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let cleaned: String = base
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '(' | ')') { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim_matches('.').trim();
    if trimmed.is_empty() {
        return "download.bin".to_string();
    }
    // Windows treats these stems as devices even with a directory prefix, extension or trailing
    // spaces ("C:\dir\NUL.exe" opens the device). Prefix them so they become ordinary files.
    let stem = trimmed.split('.').next().unwrap_or(trimmed).trim_end();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && matches!(upper.as_bytes()[3], b'1'..=b'9'));
    let safe = if reserved { format!("_{trimmed}") } else { trimmed.to_string() };
    cap_file_name(&safe)
}

/// Seconds since the Unix epoch to milliseconds.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Days since the Unix epoch to `(year, month, day)`.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Formats a Unix millisecond timestamp as `YYYY-MM-DD` (UTC).
pub fn format_date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Parses an ISO-8601 timestamp (`2026-01-02T15:04:05Z`, fraction and offsets tolerated) to Unix
/// milliseconds. Returns `None` when the string does not start with a date.
pub fn parse_iso_ms(iso: &str) -> Option<i64> {
    let s = iso.trim();
    let bytes = s.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: u32 = s.get(5..7)?.parse().ok()?;
    let d: u32 = s.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || s.as_bytes()[4] != b'-' || s.as_bytes()[7] != b'-' {
        return None;
    }
    let mut ms = days_from_civil(y, m, d) * 86_400_000;
    if let Some(rest) = s.get(10..) {
        let rest = rest.trim_start_matches(['T', 't', ' ']);
        let time = rest.get(0..8);
        if let Some(time) = time
            && time.as_bytes()[2] == b':'
            && time.as_bytes()[5] == b':'
            && let (Ok(hh), Ok(mm), Ok(ss)) = (
                time.get(0..2).unwrap_or("").parse::<i64>(),
                time.get(3..5).unwrap_or("").parse::<i64>(),
                time.get(6..8).unwrap_or("").parse::<i64>(),
            )
        {
            ms += (hh * 3600 + mm * 60 + ss) * 1000;
            let after = &rest[8..];
            // Timezone offset `+HH:MM` / `-HH:MM` (Z and missing offsets mean UTC).
            let sign = if after.contains('+') { 1 } else if after.matches('-').count() > 0 { -1 } else { 0 };
            if sign != 0 {
                let pos = after.rfind(['+', '-']).unwrap_or(0);
                let tz = &after[pos + 1..];
                if let (Ok(oh), Ok(om)) = (tz.get(0..2).unwrap_or("").parse::<i64>(), tz.get(3..5).unwrap_or("").parse::<i64>()) {
                    ms -= sign * (oh * 3600 + om * 60) * 1000;
                }
            }
        }
    }
    Some(ms)
}

/// The `YYYY-MM-DD` prefix of an ISO timestamp (or the string itself when shorter).
pub fn iso_date(iso: &str) -> String {
    let s = iso.trim();
    // `get` (not `s[..10]`) so timestamps with multibyte text before byte 10 never panic.
    s.get(..10).map(str::to_string).unwrap_or_else(|| s.to_string())
}

/// "added …" label for favourites.
pub fn added_ago(added_ms: i64, now_ms: i64) -> String {
    let delta = (now_ms - added_ms).max(0);
    let hour = 3_600_000i64;
    let day = 24 * hour;
    if delta < hour {
        tr("added_just_now").to_string()
    } else if delta < day {
        tf("added_hours_ago", &[&(delta / hour).to_string()])
    } else if delta < 2 * day {
        tr("added_yesterday").to_string()
    } else if delta < 14 * day {
        tf("added_days_ago", &[&(delta / day).to_string()])
    } else {
        tf("added_on_date", &[&format_date(added_ms)])
    }
}

/// "viewed … ago" label for recently viewed.
pub fn viewed_ago(viewed_ms: i64, now_ms: i64) -> String {
    let delta = (now_ms - viewed_ms).max(0);
    let minute = 60_000i64;
    let hour = 60 * minute;
    let day = 24 * hour;
    if delta < minute {
        tr("just_now").to_string()
    } else if delta < hour {
        tf("minutes_ago", &[&(delta / minute).to_string()])
    } else if delta < day {
        tf("hours_ago", &[&(delta / hour).to_string()])
    } else {
        tf("days_ago", &[&(delta / day).to_string()])
    }
}

/// Relative label for an ISO-8601 timestamp (`3 d ago`), falling back to its date prefix.
pub fn relative_iso(iso: &str, now_ms: i64) -> String {
    match parse_iso_ms(iso) {
        Some(ms) => viewed_ago(ms, now_ms),
        None => iso_date(iso),
    }
}

/// Localized title for a failed request (error state cards).
pub fn error_title(err: &KormiError) -> &'static str {
    match err {
        KormiError::Network(_) | KormiError::Io(_) => tr("error_state_title_offline"),
        KormiError::RateLimited(_) => tr("error_state_title_rate_limit"),
        KormiError::Http { status: 404, .. } | KormiError::NotFound(_) => tr("error_state_title_not_found"),
        _ => tr("error_state_title_generic"),
    }
}

/// Localized detail line for a failed request.
pub fn error_detail(err: &KormiError) -> &'static str {
    match err {
        KormiError::Network(_) | KormiError::Io(_) => tr("error_offline_detail"),
        KormiError::RateLimited(_) => tr("error_rate_limit_detail"),
        KormiError::Http { status: 404, .. } | KormiError::NotFound(_) => tr("error_not_found_detail"),
        _ => tr("error_generic_detail"),
    }
}

/// Short localized message for toasts (downloads, installs, proxy tests).
pub fn error_brief(err: &KormiError) -> String {
    match err {
        KormiError::DigestMismatch { .. } => tr("toast_digest_failed").to_string(),
        KormiError::Network(_) | KormiError::Io(_) => tr("error_state_title_offline").to_string(),
        KormiError::RateLimited(_) => tr("error_state_title_rate_limit").to_string(),
        KormiError::Http { status: 404, .. } | KormiError::NotFound(_) => tr("error_state_title_not_found").to_string(),
        KormiError::Http { status, .. } => format!("HTTP {status}"),
        KormiError::InvalidInput(m) | KormiError::Unsupported(m) => m.clone(),
        other => other.to_string(),
    }
}

/// Localized platform name.
pub fn platform_label(p: DiscoveryPlatform) -> &'static str {
    match p {
        DiscoveryPlatform::All => tr("category_all"),
        DiscoveryPlatform::Android => tr("platform_android"),
        DiscoveryPlatform::Windows => tr("platform_windows"),
        DiscoveryPlatform::Macos => tr("platform_macos"),
        DiscoveryPlatform::Linux => tr("platform_linux"),
        DiscoveryPlatform::Ios => tr("platform_ios"),
    }
}

/// Short asset-kind tag (`MSI`, `EXE`, `FILE`).
pub fn asset_kind_label(name: &str) -> &'static str {
    match kormi_core::classify_windows_asset(name) {
        WindowsAssetKind::Msi => "MSI",
        WindowsAssetKind::Exe => "EXE",
        WindowsAssetKind::Other => "FILE",
    }
}

/// Guesses an architecture tag from an asset name (`x64`, `ARM64`, `x86`, `x64 · ARM64`…).
pub fn asset_arch_label(name: &str) -> &'static str {
    let n = name.to_ascii_lowercase();
    let has = |needle: &str| n.contains(needle);
    let arm = has("arm64") || has("aarch64");
    let x64 = has("x64") || has("x86_64") || has("amd64") || has("win64") || has("64bit");
    let x86 = has("x86") || has("i686") || has("win32") || has("32bit");
    match (x64, arm, x86) {
        (true, true, _) => "x64 · ARM64",
        (true, false, _) => "x64",
        (false, true, _) => "ARM64",
        (false, false, true) => "x86",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kormi_core::{RateLimit, RateLimitSource};

    #[test]
    fn hash_is_stable() {
        assert_eq!(hex64(fnv1a64(b"")), "cbf29ce484222325");
        assert_eq!(hex64(fnv1a64(b"hello")), "a430d84680aabd0b");
        assert_eq!(fnv1a64(b"a"), fnv1a64(b"a"));
        assert_ne!(fnv1a64(b"a"), fnv1a64(b"b"));
    }

    #[test]
    fn compact_numbers_follow_manga_rules() {
        assert_eq!(compact_number(0), "0");
        assert_eq!(compact_number(999), "999");
        assert_eq!(compact_number(1_000), "1.0k");
        assert_eq!(compact_number(1_250), "1.2k");
        assert_eq!(compact_number(9_999), "10.0k");
        assert_eq!(compact_number(10_000), "10k");
        assert_eq!(compact_number(999_000), "999k");
        assert_eq!(compact_number(1_000_000), "1.0M");
        assert_eq!(compact_number(10_000_000), "10M");
    }

    #[test]
    fn byte_sizes_are_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024 + 512 * 1024), "5.5 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn versions_compare_by_numeric_components() {
        assert!(version_is_newer("v1.2.0", "1.1.9"));
        assert!(version_is_newer("1.10.0", "1.9.0"));
        assert!(!version_is_newer("v1.2.0", "1.2.0"));
        assert!(!version_is_newer("1.1.9", "1.1.10"));
        assert!(version_is_newer("2.0", "1.9.9.1"));
        assert!(version_is_newer("v3.0.1", ""));
        assert!(!version_is_newer("", "1.0"));
        assert!(version_is_newer("1.2.0", "1.2.0-beta.1"));
        assert!(!version_is_newer("1.2.0-beta.1", "1.2.0"));
        assert!(version_is_newer("1.2.0-beta.2", "1.2.0-beta.1"));
        assert_eq!(strip_tag("v1.2.3"), "1.2.3");
        assert_eq!(strip_tag("V2.0"), "2.0");
        assert_eq!(strip_tag("release-1"), "release-1");
    }

    #[test]
    fn initials_and_file_names() {
        assert_eq!(initials("komi store"), "KO");
        assert_eq!(initials("  zen-browser"), "ZE");
        assert_eq!(initials("应用"), "应用");
        assert_eq!(initials("!!!"), "?");
        assert_eq!(safe_file_name("app-1.2_x64.exe"), "app-1.2_x64.exe");
        assert_eq!(safe_file_name("../../evil name.exe"), "evil_name.exe");
        assert_eq!(safe_file_name("C:\\tmp\\..\\x.exe"), "x.exe");
        assert_eq!(safe_file_name("   "), "download.bin");
        // Windows reserved device names are defused, even with an extension or lowercase.
        assert_eq!(safe_file_name("CON"), "_CON");
        assert_eq!(safe_file_name("nul.exe"), "_nul.exe");
        assert_eq!(safe_file_name("Com1.msi"), "_Com1.msi");
        assert_eq!(safe_file_name("LPT9"), "_LPT9");
        assert_eq!(safe_file_name("console.exe"), "console.exe");
        assert_eq!(safe_file_name("COM0.exe"), "COM0.exe");

        // Extremely long names are capped, keep their extension and gain a short hash.
        let long = format!("{}.exe", "a".repeat(500));
        let capped = safe_file_name(&long);
        assert!(capped.len() <= MAX_FILE_NAME_BYTES, "len = {}", capped.len());
        assert!(capped.ends_with(".exe"), "extension kept: {capped}");
        assert!(capped.contains('-'));
        assert_eq!(capped, safe_file_name(&long), "deterministic");
        // Names differing only past the cut still differ thanks to the hash suffix.
        let sibling = format!("{}.exe", "a".repeat(499) + "b");
        assert_ne!(capped, safe_file_name(&sibling));
        // Exactly at the limit is untouched.
        let at_limit = format!("{}.exe", "z".repeat(MAX_FILE_NAME_BYTES - 4));
        assert_eq!(at_limit.len(), MAX_FILE_NAME_BYTES);
        assert_eq!(safe_file_name(&at_limit), at_limit);
        // Long multibyte name: cut on a char boundary, no panic, still within the byte cap.
        let multibyte = format!("{}.msi", "测试安装包".repeat(80));
        let safe_mb = safe_file_name(&multibyte);
        assert!(safe_mb.len() <= MAX_FILE_NAME_BYTES, "len = {}", safe_mb.len());
        assert!(safe_mb.ends_with(".msi"));
        assert!(safe_mb.trim_end_matches(".msi").chars().all(|c| c.is_ascii() || c.is_alphanumeric()));
        assert!(std::str::from_utf8(safe_mb.as_bytes()).is_ok());
        // No extension, and an absurd "extension": both stay bounded.
        let no_ext = safe_file_name(&"x".repeat(400));
        assert!(no_ext.len() <= MAX_FILE_NAME_BYTES);
        let weird_ext = safe_file_name(&format!("{}.{}", "y".repeat(50), "z".repeat(300)));
        assert!(weird_ext.len() <= MAX_FILE_NAME_BYTES);
        // Directory traversal and reserved names stay sanitized even when long.
        let long_traversal = safe_file_name(&format!("../../{}/CON.exe", "d".repeat(400)));
        assert!(!long_traversal.contains("..") && !long_traversal.contains('/') && !long_traversal.contains('\\'));
        assert!(long_traversal.len() <= MAX_FILE_NAME_BYTES);
    }

    #[test]
    fn dates_round_trip() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(86_400_000), "1970-01-02");
        // 2026-12-19T12:34:56Z
        let ms = parse_iso_ms("2026-12-19T12:34:56Z").unwrap();
        assert_eq!(format_date(ms), "2026-12-19");
        assert_eq!(ms, parse_iso_ms("2026-12-19T12:34:56").unwrap());
        assert_eq!(parse_iso_ms("2026-12-19T14:34:56+02:00"), Some(ms));
        assert_eq!(parse_iso_ms("2024-02-29T00:00:00Z").map(format_date).as_deref(), Some("2024-02-29"));
        assert_eq!(parse_iso_ms("not a date"), None);
        assert_eq!(iso_date("2026-12-19T12:34:56Z"), "2026-12-19");
        // Multibyte text before byte 10 must not panic on the slice boundary.
        assert_eq!(iso_date("abcdefghi😀tail"), "abcdefghi😀tail");
        assert_eq!(iso_date("2026-12-1😀"), "2026-12-1😀");
        assert_eq!(relative_iso("abcdefghi😀tail", 0), "abcdefghi😀tail");
        for days in [-100_000i64, -1, 0, 1, 20_000, 20_800] {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn relative_ago_labels() {
        crate::i18n::set_lang(crate::i18n::Lang::En);
        let now = 1_700_000_000_000i64;
        assert_eq!(added_ago(now - 60_000, now), "added just now");
        assert_eq!(added_ago(now - 3 * 3_600_000, now), "added 3 hour(s) ago");
        assert_eq!(added_ago(now - 30 * 3_600_000, now), "added yesterday");
        assert_eq!(added_ago(now - 5 * 86_400_000, now), "added 5 day(s) ago");
        assert!(added_ago(0, now).starts_with("added on "));
        assert_eq!(viewed_ago(now - 10_000, now), "Just now");
        assert_eq!(viewed_ago(now - 5 * 60_000, now), "5 min ago");
        assert_eq!(viewed_ago(now - 2 * 3_600_000, now), "2 h ago");
        assert_eq!(viewed_ago(now - 3 * 86_400_000, now), "3 d ago");
    }

    #[test]
    fn errors_map_to_typed_messages() {
        crate::i18n::set_lang(crate::i18n::Lang::En);
        let offline = KormiError::Network("dns".into());
        assert_eq!(error_title(&offline), "You're offline");
        assert_eq!(error_detail(&offline), "Check your connection and try again.");
        let limited = KormiError::RateLimited(RateLimit {
            source: RateLimitSource::GitHub,
            limit: Some(60),
            remaining: Some(0),
            reset_epoch_secs: None,
            retry_after_secs: None,
            resource: None,
            error_code: None,
        });
        assert_eq!(error_title(&limited), "Rate limit hit");
        let missing = KormiError::Http { status: 404, code: None, message: String::new(), retry_after_secs: None };
        assert_eq!(error_title(&missing), "Repository not found");
        let other = KormiError::Decode("bad".into());
        assert_eq!(error_title(&other), "Something went wrong");
        assert_eq!(error_brief(&other), "decode error: bad");
        let mismatch = KormiError::DigestMismatch { expected: "a".into(), actual: "b".into() };
        assert_eq!(error_brief(&mismatch), "Checksum verification failed.");
    }

    #[test]
    fn asset_and_platform_labels() {
        assert_eq!(platform_label(DiscoveryPlatform::Windows), "Windows");
        assert_eq!(platform_label(DiscoveryPlatform::Macos), "macOS");
        assert_eq!(asset_kind_label("App_1.0_x64-setup.exe"), "EXE");
        assert_eq!(asset_kind_label("App_1.0_arm64.msi"), "MSI");
        assert_eq!(asset_kind_label("App-1.0.AppImage"), "FILE");
        assert_eq!(asset_kind_label("orca-windows-setup.exe"), "EXE");
        assert_eq!(asset_kind_label("orca-runtime-win32-x64.exe"), "FILE", "payload EXEs are not installers");
        assert_eq!(asset_kind_label("windowsdesktop-runtime-setup.exe"), "FILE", "runtime setup stays a payload");
        assert_eq!(asset_arch_label("App_1.0_x64-setup.exe"), "x64");
        assert_eq!(asset_arch_label("App_1.0_arm64.dmg"), "ARM64");
        assert_eq!(asset_arch_label("App_x64_arm64.exe"), "x64 · ARM64");
        assert_eq!(asset_arch_label("App_windows.exe"), "");
    }
}
