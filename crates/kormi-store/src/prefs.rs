//! App-local preferences stored beside the core store in `window.json`: the last window
//! size/position and the chosen search source. `kormi-core`'s `Settings` stays untouched.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use kormi_core::KormiError;
use serde::{Deserialize, Serialize};

/// Sidecar file name inside the store root.
pub const FILE_NAME: &str = "window.json";
/// Default window content size (logical pixels).
pub const DEFAULT_WIDTH: f32 = 1180.0;
pub const DEFAULT_HEIGHT: f32 = 760.0;
/// Smallest window content size the app allows.
pub const MIN_WIDTH: f32 = 480.0;
pub const MIN_HEIGHT: f32 = 560.0;
/// Upper bound keeping a corrupted `window.json` from asking for an absurd window.
pub const MAX_WIDTH: f32 = 3840.0;
pub const MAX_HEIGHT: f32 = 2160.0;
/// Positions beyond this distance from the origin are treated as garbage and dropped.
const POSITION_LIMIT: f32 = 20_000.0;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Persisted window content size and optional top-left position (logical pixels).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowState {
    pub width: f32,
    pub height: f32,
    pub x: Option<f32>,
    pub y: Option<f32>,
}

impl Default for WindowState {
    fn default() -> Self {
        WindowState {
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            x: None,
            y: None,
        }
    }
}

/// App-local sidecar preferences.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppPrefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<WindowState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_source: Option<String>,
}

fn clamp_dimension(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if !value.is_finite() || value <= 0.0 {
        fallback
    } else {
        value.clamp(min, max).round()
    }
}

/// Clamps size to the supported range and drops positions that are non-finite, absurd, or
/// incomplete.
pub fn sanitize_window(state: &WindowState) -> WindowState {
    let (x, y) = match (state.x, state.y) {
        (Some(x), Some(y))
            if x.is_finite() && y.is_finite() && x.abs() <= POSITION_LIMIT && y.abs() <= POSITION_LIMIT =>
        {
            (Some(x.round()), Some(y.round()))
        }
        _ => (None, None),
    };
    WindowState {
        width: clamp_dimension(state.width, MIN_WIDTH, MAX_WIDTH, DEFAULT_WIDTH),
        height: clamp_dimension(state.height, MIN_HEIGHT, MAX_HEIGHT, DEFAULT_HEIGHT),
        x,
        y,
    }
}

/// Whether two sanitized window states differ enough to schedule a save (1 px size / 2 px
/// position thresholds absorb sub-pixel layout jitter).
pub fn window_changed(a: &WindowState, b: &WindowState) -> bool {
    if (a.width - b.width).abs() >= 1.0 || (a.height - b.height).abs() >= 1.0 {
        return true;
    }
    match (a.x, a.y, b.x, b.y) {
        (Some(ax), Some(ay), Some(bx), Some(by)) => (ax - bx).abs() >= 2.0 || (ay - by).abs() >= 2.0,
        (None, None, None, None) => false,
        _ => true,
    }
}

/// Reads `window.json` from `root`; missing or corrupt files yield defaults (never an error).
pub fn load_prefs(root: &Path) -> AppPrefs {
    let path = root.join(FILE_NAME);
    let Ok(bytes) = std::fs::read(&path) else {
        return AppPrefs::default();
    };
    let mut prefs: AppPrefs = serde_json::from_slice(&bytes).unwrap_or_default();
    prefs.window = prefs.window.as_ref().map(sanitize_window);
    prefs.search_source = prefs
        .search_source
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    prefs
}

/// Writes `window.json` atomically (temp sibling + rename).
pub fn save_prefs(root: &Path, prefs: &AppPrefs) -> Result<(), KormiError> {
    std::fs::create_dir_all(root).map_err(|e| KormiError::Io(format!("{}: {e}", root.display())))?;
    let bytes = serde_json::to_vec_pretty(prefs)?;
    let path = root.join(FILE_NAME);
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = root.join(format!(".{FILE_NAME}.{}.{n}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(KormiError::Io(format!("{}: {e}", tmp.display())));
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(KormiError::Io(format!("{}: {e}", path.display())));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join("kormi-store-prefs-tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn clamping_handles_defaults_bounds_and_garbage() {
        assert_eq!(clamp_dimension(f32::NAN, MIN_WIDTH, MAX_WIDTH, DEFAULT_WIDTH), DEFAULT_WIDTH);
        assert_eq!(clamp_dimension(f32::INFINITY, MIN_WIDTH, MAX_WIDTH, DEFAULT_WIDTH), DEFAULT_WIDTH);
        assert_eq!(clamp_dimension(-5.0, MIN_WIDTH, MAX_WIDTH, DEFAULT_WIDTH), DEFAULT_WIDTH);
        assert_eq!(clamp_dimension(100.0, MIN_WIDTH, MAX_WIDTH, DEFAULT_WIDTH), MIN_WIDTH);
        assert_eq!(clamp_dimension(9999.0, MIN_WIDTH, MAX_WIDTH, DEFAULT_WIDTH), MAX_WIDTH);
        assert_eq!(clamp_dimension(800.4, MIN_WIDTH, MAX_WIDTH, DEFAULT_WIDTH), 800.0);

        let sane = WindowState { width: 1000.0, height: 700.0, x: Some(120.0), y: Some(-40.0) };
        assert_eq!(sanitize_window(&sane), sane);
        let tiny = WindowState { width: 10.0, height: 10.0, x: Some(0.0), y: Some(0.0) };
        assert_eq!(
            sanitize_window(&tiny),
            WindowState { width: MIN_WIDTH, height: MIN_HEIGHT, x: Some(0.0), y: Some(0.0) }
        );
        let huge = WindowState { width: 90_000.0, height: 90_000.0, x: None, y: None };
        assert_eq!(
            sanitize_window(&huge),
            WindowState { width: MAX_WIDTH, height: MAX_HEIGHT, x: None, y: None }
        );
        // Invalid / partial / NaN positions are dropped entirely.
        for (x, y) in [(Some(f32::NAN), Some(0.0)), (Some(0.0), None), (Some(1e9), Some(0.0)), (None, Some(5.0))] {
            let s = sanitize_window(&WindowState { width: 800.0, height: 600.0, x, y });
            assert_eq!((s.x, s.y), (None, None), "x={x:?} y={y:?}");
            assert_eq!((s.width, s.height), (800.0, 600.0));
        }
        assert_eq!(sanitize_window(&WindowState::default()).width, DEFAULT_WIDTH);
    }

    #[test]
    fn change_detection_uses_pixel_thresholds() {
        let a = WindowState { width: 800.0, height: 600.0, x: Some(100.0), y: Some(100.0) };
        assert!(!window_changed(&a, &a));
        let mut b = a.clone();
        b.width += 0.4;
        assert!(!window_changed(&a, &b), "sub-pixel jitter ignored");
        b.width += 0.6;
        assert!(window_changed(&a, &b), "1 px size change detected");
        let mut c = a.clone();
        c.x = Some(101.0);
        assert!(!window_changed(&a, &c), "1 px move ignored");
        c.x = Some(102.0);
        assert!(window_changed(&a, &c), "2 px move detected");
        let mut d = a.clone();
        d.x = None;
        d.y = None;
        assert!(window_changed(&a, &d), "position appearing");
        assert!(!window_changed(&d, &d));
    }

    #[test]
    fn json_round_trip_and_corrupt_files_fall_back() {
        let root = temp_root("round-trip");
        // Missing file → defaults.
        assert_eq!(load_prefs(&root), AppPrefs::default());
        let prefs = AppPrefs {
            window: Some(WindowState { width: 1440.0, height: 900.0, x: Some(40.0), y: Some(60.0) }),
            search_source: Some("Codeberg.org".into()),
        };
        save_prefs(&root, &prefs).expect("save");
        let loaded = load_prefs(&root);
        assert_eq!(loaded.window, prefs.window);
        assert_eq!(loaded.search_source.as_deref(), Some("codeberg.org"));
        let raw = std::fs::read_to_string(root.join(FILE_NAME)).expect("file written");
        assert!(raw.contains("\"searchSource\""), "camelCase JSON: {raw}");
        assert!(raw.contains("\"width\": 1440.0"), "pretty JSON: {raw}");
        // Windows-only prefs omit searchSource when absent.
        let only_window = AppPrefs {
            window: Some(WindowState { width: 900.0, height: 640.0, x: None, y: None }),
            search_source: None,
        };
        save_prefs(&root, &only_window).expect("save2");
        let raw = std::fs::read_to_string(root.join(FILE_NAME)).unwrap();
        assert!(!raw.contains("searchSource"));
        assert_eq!(load_prefs(&root), only_window);
        // Corrupt / truncated JSON and bad values fall back to defaults / clamps.
        std::fs::write(root.join(FILE_NAME), b"{ not json").unwrap();
        assert_eq!(load_prefs(&root), AppPrefs::default());
        std::fs::write(root.join(FILE_NAME), br#"{"window":{"width":10,"height":99999,"x":5},"searchSource":"  "}"#).unwrap();
        let loaded = load_prefs(&root);
        let w = loaded.window.expect("window parsed with defaults for missing fields");
        assert_eq!(w.width, MIN_WIDTH);
        assert_eq!(w.height, MAX_HEIGHT);
        assert_eq!((w.x, w.y), (None, None));
        assert_eq!(loaded.search_source, None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
