//! System UI locale detection, used to pick the default language on first launch.

use crate::i18n::{default_lang_from_locale, Lang};

/// The system's preferred UI locale name (e.g. `zh-CN`, `en-US`).
pub fn system_locale() -> String {
    #[cfg(windows)]
    if let Some(name) = windows_locale_name() {
        return name;
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(key)
            && !value.trim().is_empty()
        {
            return value;
        }
    }
    "en-US".to_string()
}

/// Default UI language for this machine (Chinese → `zh-CN`, everything else → English).
pub fn default_ui_lang() -> Lang {
    default_lang_from_locale(&system_locale())
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_locale_name() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    // SAFETY: `buf` is a valid writable buffer of `buf.len()` UTF-16 code units.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 1 {
        return None;
    }
    let n = (len as usize - 1).min(buf.len());
    String::from_utf16(buf.get(..n)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_detection_returns_something_usable() {
        let locale = system_locale();
        assert!(!locale.is_empty());
        let _ = default_ui_lang();
        // Sanity: Chinese locale names map to Simplified Chinese.
        assert_eq!(default_lang_from_locale("zh-CN"), Lang::ZhCn);
    }
}
