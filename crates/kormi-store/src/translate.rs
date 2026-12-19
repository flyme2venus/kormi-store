//! Translation helpers shared by Tweaks and the Details README/release notes: target-language
//! resolution, provider validation/readiness, error mapping, a small bounded in-memory cache and
//! the per-README translation view state. Network calls live in `app.rs`.

use std::collections::VecDeque;

use kormi_core::{
    KormiError, SUPPORTED_LANGUAGES, TranslationProvider, TranslationSettings, find_supported_language,
};

use crate::i18n::Lang;

/// Default target language when the user has not stored one: follows the UI language.
pub fn default_target_for_ui(lang: Lang) -> &'static str {
    match lang {
        Lang::ZhCn => "zh-CN",
        Lang::En => "en",
    }
}

/// Effective target language code: the stored code when it names a supported language, otherwise
/// the UI-language default.
pub fn effective_target_lang(settings: &TranslationSettings, lang: Lang) -> String {
    if let Some(stored) = settings
        .auto_translate_target_lang
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
        && let Some(found) = find_supported_language(stored)
    {
        return found.code.to_string();
    }
    default_target_for_ui(lang).to_string()
}

/// Human-readable language name for a supported code (falls back to the code itself).
pub fn language_display_name(code: &str) -> &str {
    find_supported_language(code).map(|l| l.display_name).unwrap_or(code)
}

/// All target-language choices as `(code, display name)` pairs.
pub fn language_options() -> Vec<(String, &'static str)> {
    SUPPORTED_LANGUAGES
        .iter()
        .map(|language| (language.code.to_string(), language.display_name))
        .collect()
}

/// i18n key of a provider name.
pub fn provider_label_key(provider: TranslationProvider) -> &'static str {
    match provider {
        TranslationProvider::Google => "translation_provider_google",
        TranslationProvider::Youdao => "translation_provider_youdao",
        TranslationProvider::LibreTranslate => "translation_provider_libre",
        TranslationProvider::DeepL => "translation_provider_deepl",
        TranslationProvider::Microsoft => "translation_provider_microsoft",
    }
}

/// i18n key of the provider's help text.
pub fn provider_help_key(provider: TranslationProvider) -> &'static str {
    match provider {
        TranslationProvider::Google => "translation_google_help",
        TranslationProvider::Youdao => "translation_youdao_help",
        TranslationProvider::LibreTranslate => "translation_libre_help",
        TranslationProvider::DeepL => "translation_deepl_help",
        TranslationProvider::Microsoft => "translation_microsoft_help",
    }
}

/// Validates the provider credentials in a translation settings draft before saving.
pub fn validate_translation_settings(settings: &TranslationSettings) -> Result<(), &'static str> {
    match settings.provider {
        TranslationProvider::Google => Ok(()),
        TranslationProvider::Youdao => {
            if settings.youdao_app_key.trim().is_empty() || settings.youdao_app_secret.trim().is_empty() {
                Err("translation_error_youdao_required")
            } else {
                Ok(())
            }
        }
        TranslationProvider::LibreTranslate => {
            let url = settings.libre_translate_base_url.trim();
            if url.is_empty() {
                return Ok(()); // blank uses the bundled disroot instance
            }
            if url.chars().any(char::is_whitespace) {
                return Err("translation_error_libre_url");
            }
            let lower = url.to_ascii_lowercase();
            let rest = lower
                .strip_prefix("https://")
                .or_else(|| lower.strip_prefix("http://"))
                .unwrap_or("");
            if rest.trim_matches('/').is_empty() {
                Err("translation_error_libre_url")
            } else {
                Ok(())
            }
        }
        TranslationProvider::DeepL => {
            if settings.deepl_auth_key.trim().is_empty() {
                Err("translation_error_deepl_key")
            } else {
                Ok(())
            }
        }
        TranslationProvider::Microsoft => {
            if settings.microsoft_translator_key.trim().is_empty() {
                Err("translation_error_microsoft_key")
            } else {
                Ok(())
            }
        }
    }
}

/// Trims the credential fields of a draft before it is stored.
pub fn trimmed_settings(settings: &TranslationSettings) -> TranslationSettings {
    let mut out = settings.clone();
    out.youdao_app_key = out.youdao_app_key.trim().to_string();
    out.youdao_app_secret = out.youdao_app_secret.trim().to_string();
    out.libre_translate_base_url = out.libre_translate_base_url.trim().trim_end_matches('/').to_string();
    out.libre_translate_api_key = out.libre_translate_api_key.trim().to_string();
    out.deepl_auth_key = out.deepl_auth_key.trim().to_string();
    out.microsoft_translator_key = out.microsoft_translator_key.trim().to_string();
    out.microsoft_translator_region = out.microsoft_translator_region.trim().to_string();
    out.auto_translate_target_lang = out
        .auto_translate_target_lang
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(|code| find_supported_language(code).map(|l| l.code.to_string()).unwrap_or_else(|| code.to_string()));
    out
}

/// Maps a translation failure to the localized message key shown in the README toolbar.
pub fn translation_error_key(err: &KormiError) -> &'static str {
    match err {
        KormiError::InvalidInput(message) if message.to_ascii_lowercase().contains("not configured") => {
            "translation_error_not_configured"
        }
        KormiError::InvalidInput(_) => "translation_error_input",
        KormiError::Network(_) | KormiError::Io(_) => "translation_error_network",
        KormiError::RateLimited(_) => "translation_error_rate_limited",
        _ => "translation_error_provider",
    }
}

/// Stable content hash used in cache keys (`fnv1a64`).
pub fn content_hash(text: &str) -> u64 {
    crate::util::fnv1a64(text.as_bytes())
}

/// Cache identity of one translated document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranslationKey {
    pub repo: String,
    pub content_hash: u64,
    pub target: String,
    pub provider: TranslationProvider,
}

impl TranslationKey {
    pub fn new(repo: impl Into<String>, content_hash: u64, target: impl Into<String>, provider: TranslationProvider) -> Self {
        TranslationKey {
            repo: repo.into(),
            content_hash,
            target: target.into(),
            provider,
        }
    }
}

/// Small bounded in-memory cache (most recently used first; oldest evicted past `capacity`).
#[derive(Debug)]
pub struct TranslationCache {
    capacity: usize,
    entries: VecDeque<(TranslationKey, String)>,
}

impl TranslationCache {
    pub fn new(capacity: usize) -> Self {
        TranslationCache {
            capacity,
            entries: VecDeque::new(),
        }
    }

    /// Returns a copy of the cached translation and marks it most recently used.
    pub fn get(&mut self, key: &TranslationKey) -> Option<String> {
        let index = self.entries.iter().position(|(k, _)| k == key)?;
        let entry = self.entries.remove(index)?;
        let text = entry.1.clone();
        self.entries.push_front(entry);
        Some(text)
    }

    /// Reads a cached translation without changing recency.
    #[cfg(test)]
    pub fn peek(&self, key: &TranslationKey) -> Option<&str> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, text)| text.as_str())
    }

    /// Stores a translation, replacing an existing entry for the same key.
    pub fn insert(&mut self, key: TranslationKey, text: String) {
        if self.capacity == 0 {
            return;
        }
        self.entries.retain(|(k, _)| k != &key);
        self.entries.push_front((key, text));
        while self.entries.len() > self.capacity {
            self.entries.pop_back();
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

// ---------------------------------------------------------------------------
// Per-README translation view state
// ---------------------------------------------------------------------------

/// Translation status of the README currently shown on a Details page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TranslationStatus {
    #[default]
    Idle,
    Loading {
        req: u64,
        target: String,
    },
    Ready {
        target: String,
        source_lang: Option<String>,
    },
    Failed {
        target: String,
        error_key: &'static str,
    },
}

/// Translation state inside one Details page (paired with `state.markdown`, which holds the view
/// currently displayed: original or translated).
#[derive(Clone, Debug, Default)]
pub struct ReadmeTranslation {
    /// Hash of the README content `status`/`text` belong to.
    pub content_hash: Option<u64>,
    /// Target language code `status`/`text` belong to.
    pub active_target: Option<String>,
    /// The viewer asked for the translated view (kept true while loading; reset on failure).
    pub show_translated: bool,
    pub status: TranslationStatus,
    /// Translated Markdown for `active_target` (kept so toggling back is instant).
    pub text: Option<String>,
    /// First detected source language reported by the provider.
    pub source_lang: Option<String>,
}

impl ReadmeTranslation {
    pub fn is_loading(&self) -> bool {
        matches!(self.status, TranslationStatus::Loading { .. })
    }

    /// True when a translated text for the active target/content is available.
    pub fn is_ready(&self) -> bool {
        matches!(self.status, TranslationStatus::Ready { .. }) && self.text.is_some()
    }

    /// True when `status`/`text` already belong to this content hash and target.
    pub fn matches(&self, content_hash: u64, target: &str) -> bool {
        self.content_hash == Some(content_hash) && self.active_target.as_deref() == Some(target)
    }

    pub fn error_key(&self) -> Option<&'static str> {
        match &self.status {
            TranslationStatus::Failed { error_key, .. } => Some(*error_key),
            _ => None,
        }
    }

    /// Clears everything (original view, idle).
    pub fn reset(&mut self) {
        *self = ReadmeTranslation::default();
    }
}

/// Prefix of the Markdown body beyond which translation is refused locally (matches core's
/// `MAX_TRANSLATION_TEXT_CHARS`), kept here so the UI can hint before spawning a request.
pub const TRANSLATION_MAX_CHARS: usize = kormi_core::translation::MAX_TRANSLATION_TEXT_CHARS;

#[cfg(test)]
mod tests {
    use super::*;
    use kormi_core::{RateLimit, TranslationResult};

    #[test]
    fn target_language_defaults_follow_ui_and_keep_valid_stored_codes() {
        let mut settings = TranslationSettings::default();
        assert_eq!(effective_target_lang(&settings, Lang::En), "en");
        assert_eq!(effective_target_lang(&settings, Lang::ZhCn), "zh-CN");
        // Stored code wins, case-insensitively normalized to the canonical code.
        settings.auto_translate_target_lang = Some("ja".into());
        assert_eq!(effective_target_lang(&settings, Lang::En), "ja");
        settings.auto_translate_target_lang = Some("pt-br".into());
        assert_eq!(effective_target_lang(&settings, Lang::ZhCn), "pt-BR");
        // Blank or unknown codes fall back to the UI default.
        settings.auto_translate_target_lang = Some("  ".into());
        assert_eq!(effective_target_lang(&settings, Lang::ZhCn), "zh-CN");
        settings.auto_translate_target_lang = Some("xx-unknown".into());
        assert_eq!(effective_target_lang(&settings, Lang::En), "en");
        // Blank stored code is trimmed to None when saving.
        let mut draft = TranslationSettings { auto_translate_target_lang: Some(" fr ".into()), ..Default::default() };
        assert_eq!(trimmed_settings(&draft).auto_translate_target_lang.as_deref(), Some("fr"));
        draft.auto_translate_target_lang = Some("  ".into());
        assert_eq!(trimmed_settings(&draft).auto_translate_target_lang, None);

        assert_eq!(language_display_name("zh-CN"), "Chinese (Simplified)");
        assert_eq!(language_display_name("en"), "English");
        assert_eq!(language_display_name("zz"), "zz");
        let options = language_options();
        assert_eq!(options.len(), SUPPORTED_LANGUAGES.len());
        assert!(options.iter().any(|(code, name)| code == "zh-CN" && *name == "Chinese (Simplified)"));
        assert!(options.iter().any(|(code, _)| code == "en"));
    }

    #[test]
    fn provider_labels_help_and_validation_keys_exist() {
        for provider in TranslationProvider::ALL {
            assert!(crate::i18n::has_key(provider_label_key(provider)));
            assert!(crate::i18n::has_key(provider_help_key(provider)));
        }
        assert_eq!(provider_label_key(TranslationProvider::LibreTranslate), "translation_provider_libre");
        assert_eq!(provider_label_key(TranslationProvider::DeepL), "translation_provider_deepl");
        assert_eq!(provider_help_key(TranslationProvider::Google), "translation_google_help");
        for key in [
            "translation_error_youdao_required",
            "translation_error_libre_url",
            "translation_error_deepl_key",
            "translation_error_microsoft_key",
            "translation_status_ready",
            "translation_status_missing",
            "translation_error_not_configured",
            "translation_error_input",
            "translation_error_network",
            "translation_error_rate_limited",
            "translation_error_provider",
        ] {
            assert!(crate::i18n::has_key(key), "missing {key}");
        }
    }

    #[test]
    fn translation_settings_validation_per_provider() {
        let mut s = TranslationSettings::default();
        // Google needs nothing.
        assert_eq!(validate_translation_settings(&s), Ok(()));
        // Youdao needs both key and secret.
        s.provider = TranslationProvider::Youdao;
        assert_eq!(validate_translation_settings(&s), Err("translation_error_youdao_required"));
        s.youdao_app_key = " key ".into();
        assert_eq!(validate_translation_settings(&s), Err("translation_error_youdao_required"));
        s.youdao_app_secret = "secret".into();
        assert_eq!(validate_translation_settings(&s), Ok(()));
        // LibreTranslate: blank URL is fine (default instance); otherwise http(s)://host.
        s.provider = TranslationProvider::LibreTranslate;
        assert_eq!(validate_translation_settings(&s), Ok(()));
        for bad in ["translate.example", "ftp://x", "https://", "http:///", "https://a b/c"] {
            s.libre_translate_base_url = bad.into();
            assert_eq!(validate_translation_settings(&s), Err("translation_error_libre_url"), "bad url {bad:?}");
        }
        for good in ["https://lt.example", "http://127.0.0.1:5000", " https://translate.disroot.org/ "] {
            s.libre_translate_base_url = good.into();
            assert_eq!(validate_translation_settings(&s), Ok(()), "good url {good:?}");
        }
        // DeepL requires an auth key.
        s.provider = TranslationProvider::DeepL;
        assert_eq!(validate_translation_settings(&s), Err("translation_error_deepl_key"));
        s.deepl_auth_key = "abc:fx".into();
        assert_eq!(validate_translation_settings(&s), Ok(()));
        // Microsoft requires a subscription key; region is optional.
        s.provider = TranslationProvider::Microsoft;
        assert_eq!(validate_translation_settings(&s), Err("translation_error_microsoft_key"));
        s.microsoft_translator_key = "ms-key".into();
        s.microsoft_translator_region = "".into();
        assert_eq!(validate_translation_settings(&s), Ok(()));
        // The trimmed draft keeps secrets intact apart from surrounding whitespace.
        let trimmed = trimmed_settings(&TranslationSettings {
            provider: TranslationProvider::DeepL,
            deepl_auth_key: "  key:fx  ".into(),
            libre_translate_base_url: " https://lt.example/ ".into(),
            ..Default::default()
        });
        assert_eq!(trimmed.deepl_auth_key, "key:fx");
        assert_eq!(trimmed.libre_translate_base_url, "https://lt.example");
    }

    #[test]
    fn translation_errors_map_to_localized_keys() {
        let offline = KormiError::Network("offline".into());
        assert_eq!(translation_error_key(&offline), "translation_error_network");
        assert_eq!(translation_error_key(&KormiError::Io("disk".into())), "translation_error_network");
        assert_eq!(translation_error_key(&KormiError::RateLimited(RateLimit::default())), "translation_error_rate_limited");
        assert_eq!(translation_error_key(&KormiError::InvalidInput("translation text is empty".into())), "translation_error_input");
        assert_eq!(
            translation_error_key(&KormiError::InvalidInput("Youdao appKey/appSecret not configured".into())),
            "translation_error_not_configured"
        );
        assert_eq!(
            translation_error_key(&KormiError::Decode("provider error".into())),
            "translation_error_provider"
        );
        assert_eq!(
            translation_error_key(&KormiError::Http { status: 403, code: None, message: String::new(), retry_after_secs: None }),
            "translation_error_provider"
        );
    }

    #[test]
    fn bounded_cache_round_trips_evicts_and_touches() {
        let mut cache = TranslationCache::new(2);
        let key = |repo: &str, target: &str, hash: u64| {
            TranslationKey::new(repo, hash, target, TranslationProvider::Google)
        };
        let a = key("a/b", "zh-CN", 1);
        let b = key("a/b", "ja", 1);
        let c = key("c/d", "zh-CN", 2);
        assert_eq!(cache.get(&a), None);
        cache.insert(a.clone(), "一".into());
        cache.insert(b.clone(), "二".into());
        assert_eq!(cache.len(), 2);
        // Touching `a` makes `b` the oldest, so inserting `c` evicts `b`.
        assert_eq!(cache.get(&a).as_deref(), Some("一"));
        cache.insert(c.clone(), "三".into());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&a).as_deref(), Some("一"));
        assert_eq!(cache.get(&b), None);
        assert_eq!(cache.get(&c).as_deref(), Some("三"));
        assert_eq!(cache.peek(&c), Some("三"));
        // Replacing an existing key keeps one entry and puts it first.
        cache.insert(c.clone(), "三三".into());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get(&c).as_deref(), Some("三三"));
        // Cache key includes provider: a different provider is a different entry.
        let google = key("a/b", "zh-CN", 1);
        let deepl = TranslationKey::new("a/b", 1, "zh-CN", TranslationProvider::DeepL);
        assert_ne!(google, deepl);
        assert_eq!(cache.get(&deepl), None);
        cache.clear();
        assert_eq!(cache.len(), 0);
        // A zero-capacity cache stores nothing.
        let mut zero = TranslationCache::new(0);
        zero.insert(a.clone(), "x".into());
        assert_eq!(zero.len(), 0);
        assert_eq!(zero.get(&a), None);
    }

    #[test]
    fn content_hash_and_readme_state_helpers() {
        assert_eq!(content_hash("hello"), content_hash("hello"));
        assert_ne!(content_hash("hello"), content_hash("hello!"));
        assert_eq!(content_hash("hello"), crate::util::fnv1a64(b"hello"));
        assert_eq!(TRANSLATION_MAX_CHARS, 200_000);

        let mut tr = ReadmeTranslation::default();
        assert!(!tr.is_loading() && !tr.is_ready() && tr.error_key().is_none());
        assert!(!tr.matches(1, "en"));
        tr.content_hash = Some(7);
        tr.active_target = Some("en".into());
        tr.status = TranslationStatus::Loading { req: 3, target: "en".into() };
        assert!(tr.is_loading() && !tr.is_ready());
        assert!(tr.matches(7, "en"));
        assert!(!tr.matches(7, "ja"));
        tr.status = TranslationStatus::Ready { target: "en".into(), source_lang: Some("zh".into()) };
        assert!(!tr.is_ready(), "text is required");
        tr.text = Some("Hello".into());
        tr.show_translated = true;
        assert!(tr.is_ready() && !tr.is_loading());
        tr.status = TranslationStatus::Failed { target: "en".into(), error_key: "translation_error_network" };
        tr.show_translated = false;
        assert_eq!(tr.error_key(), Some("translation_error_network"));
        tr.reset();
        assert!(tr.text.is_none() && tr.active_target.is_none() && tr.error_key().is_none());
        // A TranslationResult can be built in tests without network (shape check).
        let result = TranslationResult { translated_text: "你好".into(), detected_source_language: Some("en".into()) };
        assert_eq!(result.detected_source_language.as_deref(), Some("en"));
    }
}
