//! Translation providers ported from upstream `feature/details/data/.../translation/**` and
//! `TranslationRepositoryImpl` (`komi-store/docs/agents/translation.md`).
//!
//! Supported providers: Google (keyless), Youdao v3 (signed with app key/secret), LibreTranslate
//! (blank URL falls back to `https://translate.disroot.org`), DeepL (keys ending in `:fx` use
//! `api-free.deepl.com`, others `api.deepl.com`) and Microsoft Translator (No-Trace stays the
//! caller's choice via the subscription region; `global` omits the region header).
//!
//! [`translate`] chunks long input on paragraph/line boundaries under each provider's chunk
//! limit (upstream `chunkText`), joins the translated chunks with the original separators so
//! line breaks survive, and returns the first detected source language. [`translate_text`]
//! returns just the translated string. Keys are never logged: [`TranslationSettings`] redacts
//! them in `Debug`.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::client::{KormiClient, encode_query_value};
use crate::models::KormiError;

/// LibreTranslate instance used when the user's URL setting is blank (upstream
/// `LIBRE_TRANSLATE_DEFAULT_URL`).
pub const LIBRE_TRANSLATE_DEFAULT_URL: &str = "https://translate.disroot.org";
pub const GOOGLE_TRANSLATE_ENDPOINT: &str = "https://translate.googleapis.com/translate_a/single";
pub const YOUDAO_TRANSLATE_ENDPOINT: &str = "https://openapi.youdao.com/api";
pub const DEEPL_FREE_ORIGIN: &str = "https://api-free.deepl.com";
pub const DEEPL_PRO_ORIGIN: &str = "https://api.deepl.com";
pub const MICROSOFT_TRANSLATOR_ENDPOINT: &str =
    "https://api.cognitive.microsofttranslator.com/translate";

/// Safety cap for one `translate` call, in characters (not bytes).
pub const MAX_TRANSLATION_TEXT_CHARS: usize = 200_000;

/// Per-provider chunk limits from upstream translators.
pub const GOOGLE_MAX_CHUNK_SIZE: usize = 4_500;
pub const YOUDAO_MAX_CHUNK_SIZE: usize = 4_500;
pub const LIBRE_MAX_CHUNK_SIZE: usize = 2_000;
pub const DEEPL_MAX_CHUNK_SIZE: usize = 30_000;
pub const MICROSOFT_MAX_CHUNK_SIZE: usize = 45_000;

/// Provider enum matching upstream `TranslationProvider` (wire names are the Kotlin enum
/// names: `GOOGLE`, `YOUDAO`, `LIBRE_TRANSLATE`, `DEEPL`, `MICROSOFT`; default `GOOGLE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TranslationProvider {
    #[default]
    #[serde(rename = "GOOGLE")]
    Google,
    #[serde(rename = "YOUDAO")]
    Youdao,
    #[serde(rename = "LIBRE_TRANSLATE")]
    LibreTranslate,
    #[serde(rename = "DEEPL")]
    DeepL,
    #[serde(rename = "MICROSOFT")]
    Microsoft,
}

impl TranslationProvider {
    pub const ALL: [TranslationProvider; 5] = [
        TranslationProvider::Google,
        TranslationProvider::Youdao,
        TranslationProvider::LibreTranslate,
        TranslationProvider::DeepL,
        TranslationProvider::Microsoft,
    ];

    pub fn as_wire(self) -> &'static str {
        match self {
            TranslationProvider::Google => "GOOGLE",
            TranslationProvider::Youdao => "YOUDAO",
            TranslationProvider::LibreTranslate => "LIBRE_TRANSLATE",
            TranslationProvider::DeepL => "DEEPL",
            TranslationProvider::Microsoft => "MICROSOFT",
        }
    }

    /// Mirrors upstream `TranslationProvider.fromName`: exact enum name, unknown -> `Google`.
    pub fn from_name(name: Option<&str>) -> Self {
        match name {
            Some("GOOGLE") => TranslationProvider::Google,
            Some("YOUDAO") => TranslationProvider::Youdao,
            Some("LIBRE_TRANSLATE") => TranslationProvider::LibreTranslate,
            Some("DEEPL") => TranslationProvider::DeepL,
            Some("MICROSOFT") => TranslationProvider::Microsoft,
            _ => TranslationProvider::Google,
        }
    }

    pub fn max_chunk_size(self) -> usize {
        match self {
            TranslationProvider::Google => GOOGLE_MAX_CHUNK_SIZE,
            TranslationProvider::Youdao => YOUDAO_MAX_CHUNK_SIZE,
            TranslationProvider::LibreTranslate => LIBRE_MAX_CHUNK_SIZE,
            TranslationProvider::DeepL => DEEPL_MAX_CHUNK_SIZE,
            TranslationProvider::Microsoft => MICROSOFT_MAX_CHUNK_SIZE,
        }
    }
}

/// Translation provider settings (upstream Tweaks keys `translation_provider`, `youdao_app_key`,
/// `youdao_app_secret`, `libre_translate_base_url`, `libre_translate_api_key`, `deepl_auth_key`,
/// `microsoft_translator_key`, `microsoft_translator_region`, plus the auto-translate target).
///
/// `Debug` redacts every credential. The optional `*_endpoint` fields default to the upstream
/// URLs and exist for self-hosted gateways and local mock-server tests.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranslationSettings {
    pub provider: TranslationProvider,
    pub youdao_app_key: String,
    pub youdao_app_secret: String,
    /// Blank uses [`LIBRE_TRANSLATE_DEFAULT_URL`].
    pub libre_translate_base_url: String,
    pub libre_translate_api_key: String,
    /// Keys ending in `:fx` use the free DeepL host.
    pub deepl_auth_key: String,
    pub microsoft_translator_key: String,
    /// `global` (or blank) omits the `Ocp-Apim-Subscription-Region` header.
    pub microsoft_translator_region: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub youdao_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deepl_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microsoft_endpoint: Option<String>,
    /// Auto-translate the README / What's New text when opening Details.
    pub auto_translate_enabled: bool,
    /// Explicit auto-translate target code; `None` follows the app/device language.
    pub auto_translate_target_lang: Option<String>,
}

fn redacted(value: &str) -> &'static str {
    if value.trim().is_empty() { "" } else { "<redacted>" }
}

impl fmt::Debug for TranslationSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TranslationSettings")
            .field("provider", &self.provider)
            .field("youdao_app_key", &redacted(&self.youdao_app_key))
            .field("youdao_app_secret", &redacted(&self.youdao_app_secret))
            .field("libre_translate_base_url", &self.libre_translate_base_url)
            .field("libre_translate_api_key", &redacted(&self.libre_translate_api_key))
            .field("deepl_auth_key", &redacted(&self.deepl_auth_key))
            .field("microsoft_translator_key", &redacted(&self.microsoft_translator_key))
            .field("microsoft_translator_region", &self.microsoft_translator_region)
            .field("google_endpoint", &self.google_endpoint)
            .field("youdao_endpoint", &self.youdao_endpoint)
            .field("deepl_endpoint", &self.deepl_endpoint)
            .field("microsoft_endpoint", &self.microsoft_endpoint)
            .field("auto_translate_enabled", &self.auto_translate_enabled)
            .field("auto_translate_target_lang", &self.auto_translate_target_lang)
            .finish()
    }
}

impl TranslationSettings {
    /// Configured LibreTranslate base URL, or the bundled disroot mirror when blank.
    pub fn libre_base_url(&self) -> &str {
        let configured = self.libre_translate_base_url.trim();
        if configured.is_empty() {
            LIBRE_TRANSLATE_DEFAULT_URL
        } else {
            configured
        }
    }

    /// Whether the selected provider has the credentials/URL it needs.
    pub fn is_provider_configured(&self) -> bool {
        match self.provider {
            TranslationProvider::Google => true,
            TranslationProvider::Youdao => {
                !self.youdao_app_key.trim().is_empty() && !self.youdao_app_secret.trim().is_empty()
            }
            TranslationProvider::LibreTranslate => !self.libre_base_url().is_empty(),
            TranslationProvider::DeepL => !self.deepl_auth_key.trim().is_empty(),
            TranslationProvider::Microsoft => !self.microsoft_translator_key.trim().is_empty(),
        }
    }
}

/// A target/source language choice from upstream `SupportedTranslationLanguages.all`
/// (`SupportedLanguage(code, displayName)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SupportedLanguage {
    pub code: &'static str,
    pub display_name: &'static str,
}

/// Upstream `SupportedTranslationLanguages.all`, in the same order.
pub const SUPPORTED_LANGUAGES: &[SupportedLanguage] = &[
    SupportedLanguage { code: "ar", display_name: "Arabic" },
    SupportedLanguage { code: "bn", display_name: "Bengali" },
    SupportedLanguage { code: "zh-CN", display_name: "Chinese (Simplified)" },
    SupportedLanguage { code: "zh-TW", display_name: "Chinese (Traditional)" },
    SupportedLanguage { code: "cs", display_name: "Czech" },
    SupportedLanguage { code: "da", display_name: "Danish" },
    SupportedLanguage { code: "nl", display_name: "Dutch" },
    SupportedLanguage { code: "en", display_name: "English" },
    SupportedLanguage { code: "fi", display_name: "Finnish" },
    SupportedLanguage { code: "fr", display_name: "French" },
    SupportedLanguage { code: "de", display_name: "German" },
    SupportedLanguage { code: "el", display_name: "Greek" },
    SupportedLanguage { code: "he", display_name: "Hebrew" },
    SupportedLanguage { code: "hi", display_name: "Hindi" },
    SupportedLanguage { code: "hu", display_name: "Hungarian" },
    SupportedLanguage { code: "id", display_name: "Indonesian" },
    SupportedLanguage { code: "it", display_name: "Italian" },
    SupportedLanguage { code: "ja", display_name: "Japanese" },
    SupportedLanguage { code: "ko", display_name: "Korean" },
    SupportedLanguage { code: "ms", display_name: "Malay" },
    SupportedLanguage { code: "no", display_name: "Norwegian" },
    SupportedLanguage { code: "pl", display_name: "Polish" },
    SupportedLanguage { code: "pt", display_name: "Portuguese" },
    SupportedLanguage { code: "pt-BR", display_name: "Portuguese (Brazil)" },
    SupportedLanguage { code: "ro", display_name: "Romanian" },
    SupportedLanguage { code: "ru", display_name: "Russian" },
    SupportedLanguage { code: "es", display_name: "Spanish" },
    SupportedLanguage { code: "sv", display_name: "Swedish" },
    SupportedLanguage { code: "th", display_name: "Thai" },
    SupportedLanguage { code: "tr", display_name: "Turkish" },
    SupportedLanguage { code: "uk", display_name: "Ukrainian" },
    SupportedLanguage { code: "uz", display_name: "Uzbek" },
    SupportedLanguage { code: "vi", display_name: "Vietnamese" },
];

/// Case-insensitive lookup of a supported language code (upstream `findByCode`).
pub fn find_supported_language(code: &str) -> Option<&'static SupportedLanguage> {
    let code = code.trim();
    SUPPORTED_LANGUAGES
        .iter()
        .find(|language| language.code.eq_ignore_ascii_case(code))
}

/// Result of a translation (upstream `TranslationResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranslationResult {
    pub translated_text: String,
    pub detected_source_language: Option<String>,
}

/// Translates `text` into `target_lang` (default source `"auto"` when `source_lang` is `None` or
/// blank) and returns the translated string.
pub fn translate_text(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target_lang: &str,
    source_lang: Option<&str>,
) -> Result<String, KormiError> {
    translate(client, settings, text, target_lang, source_lang).map(|result| result.translated_text)
}

/// Translates `text` with the provider configured in `settings`, returning the translated text
/// and the first detected source language. Empty/whitespace-only input, empty target language
/// and input over [`MAX_TRANSLATION_TEXT_CHARS`] are rejected with `KormiError::InvalidInput`
/// before any request is made.
pub fn translate(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target_lang: &str,
    source_lang: Option<&str>,
) -> Result<TranslationResult, KormiError> {
    if text.trim().is_empty() {
        return Err(KormiError::InvalidInput("translation text is empty".to_string()));
    }
    let char_count = text.chars().count();
    if char_count > MAX_TRANSLATION_TEXT_CHARS {
        return Err(KormiError::InvalidInput(format!(
            "translation text is too long ({char_count} chars, max {MAX_TRANSLATION_TEXT_CHARS})"
        )));
    }
    let target = target_lang.trim();
    if target.is_empty() {
        return Err(KormiError::InvalidInput("target language is required".to_string()));
    }
    let source = source_lang.map(str::trim).filter(|value| !value.is_empty()).unwrap_or("auto");
    ensure_provider_configured(settings)?;

    let chunks = chunk_text(text, settings.provider.max_chunk_size());
    let mut translated_parts: Vec<(String, String)> = Vec::with_capacity(chunks.len());
    let mut detected: Option<String> = None;
    for (chunk, delimiter) in chunks {
        let result = translate_chunk(client, settings, &chunk, target, source)?;
        if detected.is_none() {
            detected = result.detected_source_language;
        }
        translated_parts.push((result.translated_text, delimiter));
    }
    let last_index = translated_parts.len().saturating_sub(1);
    let mut joined = String::new();
    for (index, (part, delimiter)) in translated_parts.iter().enumerate() {
        joined.push_str(part);
        if index != last_index {
            joined.push_str(delimiter);
        }
    }
    Ok(TranslationResult {
        translated_text: joined,
        detected_source_language: detected,
    })
}

fn ensure_provider_configured(settings: &TranslationSettings) -> Result<(), KormiError> {
    match settings.provider {
        TranslationProvider::Google => Ok(()),
        TranslationProvider::Youdao => {
            if settings.youdao_app_key.trim().is_empty() || settings.youdao_app_secret.trim().is_empty() {
                Err(KormiError::InvalidInput("Youdao appKey/appSecret not configured".to_string()))
            } else {
                Ok(())
            }
        }
        TranslationProvider::LibreTranslate => {
            if settings.libre_base_url().trim().is_empty() {
                Err(KormiError::InvalidInput("LibreTranslate instance URL not configured".to_string()))
            } else {
                Ok(())
            }
        }
        TranslationProvider::DeepL => {
            if settings.deepl_auth_key.trim().is_empty() {
                Err(KormiError::InvalidInput("DeepL auth key not configured".to_string()))
            } else {
                Ok(())
            }
        }
        TranslationProvider::Microsoft => {
            if settings.microsoft_translator_key.trim().is_empty() {
                Err(KormiError::InvalidInput(
                    "Microsoft Translator subscription key not configured".to_string(),
                ))
            } else {
                Ok(())
            }
        }
    }
}

/// Splits `text` into `(chunk, trailing_delimiter)` pairs, each chunk at most `max_chunk_size`
/// characters. Ported from upstream `TranslationRepositoryImpl.chunkText`: paragraphs are kept
/// together while they fit, oversized paragraphs split on line boundaries and oversized lines
/// are hard-split. Joining the chunks with every delimiter except the last restores the input
/// (line breaks and paragraph breaks are preserved).
pub fn chunk_text(text: &str, max_chunk_size: usize) -> Vec<(String, String)> {
    let max = max_chunk_size.max(1);
    let paragraphs: Vec<&str> = text.split("\n\n").collect();
    let mut chunks: Vec<(String, String)> = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    for (index, paragraph) in paragraphs.iter().enumerate() {
        let next_paragraph_follows = index + 1 < paragraphs.len();
        let paragraph_len = paragraph.chars().count();
        if paragraph_len > max {
            if !current.is_empty() {
                chunks.push((std::mem::take(&mut current), "\n\n".to_string()));
                current_len = 0;
            }
            chunk_large_paragraph(paragraph, max, next_paragraph_follows, &mut chunks);
        } else if !current.is_empty() && current_len + paragraph_len + 2 > max {
            chunks.push((std::mem::take(&mut current), "\n\n".to_string()));
            current.push_str(paragraph);
            current_len = paragraph_len;
        } else {
            if !current.is_empty() {
                current.push_str("\n\n");
                current_len += 2;
            }
            current.push_str(paragraph);
            current_len += paragraph_len;
        }
    }
    if !current.is_empty() {
        chunks.push((current, "\n\n".to_string()));
    }
    chunks
}

fn chunk_large_paragraph(
    paragraph: &str,
    max: usize,
    next_paragraph_follows: bool,
    chunks: &mut Vec<(String, String)>,
) {
    let lines: Vec<&str> = paragraph.split('\n').collect();
    let mut current = String::new();
    let mut current_len = 0usize;
    for (line_index, line) in lines.iter().enumerate() {
        let has_next_line = line_index + 1 < lines.len();
        let line_len = line.chars().count();
        if line_len > max {
            if !current.is_empty() {
                chunks.push((std::mem::take(&mut current), "\n".to_string()));
                current_len = 0;
            }
            let chars: Vec<char> = line.chars().collect();
            let mut start = 0usize;
            while start < chars.len() {
                let end = (start + max).min(chars.len());
                let piece: String = chars[start..end].iter().collect();
                start = end;
                let delimiter = if start < chars.len() {
                    String::new()
                } else if has_next_line {
                    "\n".to_string()
                } else if next_paragraph_follows {
                    "\n\n".to_string()
                } else {
                    String::new()
                };
                chunks.push((piece, delimiter));
            }
        } else if !current.is_empty() && current_len + line_len + 1 > max {
            chunks.push((std::mem::take(&mut current), "\n".to_string()));
            current.push_str(line);
            current_len = line_len;
        } else {
            if !current.is_empty() {
                current.push('\n');
                current_len += 1;
            }
            current.push_str(line);
            current_len += line_len;
        }
    }
    if !current.is_empty() {
        let delimiter = if next_paragraph_follows { "\n\n" } else { "\n" };
        chunks.push((current, delimiter.to_string()));
    }
}

fn translate_chunk(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target: &str,
    source: &str,
) -> Result<TranslationResult, KormiError> {
    match settings.provider {
        TranslationProvider::Google => translate_google(client, settings, text, target, source),
        TranslationProvider::Youdao => translate_youdao(client, settings, text, target, source),
        TranslationProvider::LibreTranslate => translate_libre(client, settings, text, target, source),
        TranslationProvider::DeepL => translate_deepl(client, settings, text, target, source),
        TranslationProvider::Microsoft => translate_microsoft(client, settings, text, target, source),
    }
}

fn form_encode(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(key, value)| format!("{}={}", encode_query_value(key), encode_query_value(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn take_chars(body: &str, max: usize) -> String {
    body.chars().take(max).collect()
}

fn non_blank(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn http_error(label: &str, status: u16, detail: &str) -> KormiError {
    KormiError::Http {
        status,
        code: None,
        message: format!("{label} HTTP {status}: {detail}"),
        retry_after_secs: None,
    }
}

/// Extracts a non-empty string field from a JSON error body by object keys.
fn json_string_field(body: &str, path: &[&str]) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let mut current = &value;
    for key in path {
        current = current.get(*key)?;
    }
    current
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn scalar_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn non_blank_lower(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .map(|text| text.to_lowercase())
}

// ----- Google -----

fn translate_google(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target: &str,
    source: &str,
) -> Result<TranslationResult, KormiError> {
    let endpoint = non_blank(settings.google_endpoint.as_deref()).unwrap_or(GOOGLE_TRANSLATE_ENDPOINT);
    let form = form_encode(&[("client", "gtx"), ("sl", source), ("tl", target), ("dt", "t"), ("q", text)]);
    let (status, body) = client.external_post_form(endpoint, &form, &[])?;
    if !(200..300).contains(&status) {
        return Err(http_error("Google Translate", status, &take_chars(&body, 200)));
    }
    let root: Value = serde_json::from_str(&body).map_err(|_| {
        KormiError::Decode(format!("Google Translate returned non-JSON response: {}", take_chars(&body, 200)))
    })?;
    let segments = root
        .get(0)
        .and_then(Value::as_array)
        .ok_or_else(|| KormiError::Decode("Google Translate response missing segments".to_string()))?;
    let mut translated = String::new();
    for segment in segments {
        let piece = segment
            .get(0)
            .and_then(Value::as_str)
            .ok_or_else(|| KormiError::Decode("Google Translate response segment missing text".to_string()))?;
        translated.push_str(piece);
    }
    let detected = non_blank(root.get(2).and_then(Value::as_str)).map(str::to_string);
    Ok(TranslationResult {
        translated_text: translated,
        detected_source_language: detected,
    })
}

// ----- Youdao (v3 signing) -----

fn youdao_sign_input(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= 20 {
        text.to_string()
    } else {
        let first: String = chars[..10].iter().collect();
        let last: String = chars[chars.len() - 10..].iter().collect();
        format!("{first}{}{last}", chars.len())
    }
}

fn youdao_sign(app_key: &str, text: &str, salt: &str, curtime: &str, app_secret: &str) -> String {
    let input = format!("{app_key}{}{salt}{curtime}{app_secret}", youdao_sign_input(text));
    hex::encode(Sha256::digest(input.as_bytes()))
}

fn uuid_v4() -> Result<String, KormiError> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|e| KormiError::Io(format!("OS random generator failed: {e}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn youdao_map_language(code: &str) -> String {
    match code.to_lowercase().as_str() {
        "" | "auto" => "auto".to_string(),
        "zh" | "zh-cn" | "zh-hans" => "zh-CHS".to_string(),
        "zh-tw" | "zh-hant" => "zh-CHT".to_string(),
        _ => code.to_string(),
    }
}

fn youdao_reverse_detected(code: &str) -> String {
    match code {
        "zh-CHS" => "zh".to_string(),
        "zh-CHT" => "zh-TW".to_string(),
        other => other.to_string(),
    }
}

fn translate_youdao(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target: &str,
    source: &str,
) -> Result<TranslationResult, KormiError> {
    let app_key = settings.youdao_app_key.trim();
    let app_secret = settings.youdao_app_secret.trim();
    if app_key.is_empty() || app_secret.is_empty() {
        return Err(KormiError::InvalidInput("Youdao appKey/appSecret not configured".to_string()));
    }
    let salt = uuid_v4()?;
    let curtime = crate::models::now_secs().to_string();
    let sign = youdao_sign(app_key, text, &salt, &curtime, app_secret);
    let from = youdao_map_language(source);
    let to = youdao_map_language(target);
    let endpoint = non_blank(settings.youdao_endpoint.as_deref()).unwrap_or(YOUDAO_TRANSLATE_ENDPOINT);
    let form = form_encode(&[
        ("q", text),
        ("from", &from),
        ("to", &to),
        ("appKey", app_key),
        ("salt", &salt),
        ("sign", &sign),
        ("signType", "v3"),
        ("curtime", &curtime),
    ]);
    let (status, body) = client.external_post_form(endpoint, &form, &[])?;
    if !(200..300).contains(&status) {
        return Err(http_error("Youdao", status, &take_chars(&body, 200)));
    }
    let root: Value = serde_json::from_str(&body).map_err(|_| {
        KormiError::Decode(format!("Youdao returned non-JSON response: {}", take_chars(&body, 200)))
    })?;
    let obj = root
        .as_object()
        .ok_or_else(|| KormiError::Decode("Youdao response is not a JSON object".to_string()))?;
    let error_code = obj
        .get("errorCode")
        .map(scalar_string)
        .filter(|code| !code.is_empty())
        .unwrap_or_else(|| "missing".to_string());
    if error_code != "0" {
        return Err(KormiError::Decode(format!("Youdao translate error: {error_code}")));
    }
    let translation = obj
        .get("translation")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(scalar_string)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let detected = obj
        .get("l")
        .map(scalar_string)
        .map(|combined| combined.split('2').next().unwrap_or("").to_string())
        .filter(|code| !code.trim().is_empty())
        .map(|code| youdao_reverse_detected(&code));
    Ok(TranslationResult {
        translated_text: translation,
        detected_source_language: detected,
    })
}

// ----- LibreTranslate -----

fn libre_map_source(code: &str) -> String {
    match code.to_lowercase().as_str() {
        "" | "auto" => "auto".to_string(),
        "zh-cn" | "zh-hans" => "zh".to_string(),
        "zh-tw" | "zh-hant" => "zt".to_string(),
        other => other.split('-').next().unwrap_or(other).to_string(),
    }
}

fn libre_map_target(code: &str) -> Option<String> {
    match code.to_lowercase().as_str() {
        "" | "auto" => None,
        "zh-cn" | "zh-hans" => Some("zh".to_string()),
        "zh-tw" | "zh-hant" => Some("zt".to_string()),
        other => Some(other.split('-').next().unwrap_or(other).to_string()),
    }
}

fn libre_endpoint(settings: &TranslationSettings) -> String {
    format!("{}/translate", settings.libre_base_url().trim_end_matches('/'))
}

fn translate_libre(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target: &str,
    source: &str,
) -> Result<TranslationResult, KormiError> {
    let target_code = libre_map_target(target)
        .ok_or_else(|| KormiError::InvalidInput(format!("LibreTranslate target language required (got '{target}')")))?;
    let source_code = libre_map_source(source);
    let endpoint = libre_endpoint(settings);
    let api_key = settings.libre_translate_api_key.trim();
    let mut params: Vec<(&str, &str)> = vec![
        ("q", text),
        ("source", &source_code),
        ("target", &target_code),
        ("format", "text"),
    ];
    if !api_key.is_empty() {
        params.push(("api_key", api_key));
    }
    let form = form_encode(&params);
    let (status, body) = client.external_post_form(&endpoint, &form, &[])?;
    if !(200..300).contains(&status) {
        let message = json_string_field(&body, &["error"])
            .unwrap_or_else(|| take_chars(&body, 200));
        return Err(http_error("LibreTranslate", status, &message));
    }
    let root: Value = serde_json::from_str(&body).map_err(|_| {
        KormiError::Decode(format!("LibreTranslate returned non-JSON response: {}", take_chars(&body, 200)))
    })?;
    let obj = root
        .as_object()
        .ok_or_else(|| KormiError::Decode(format!("LibreTranslate returned non-object response: {}", take_chars(&body, 200))))?;
    if let Some(error) = obj.get("error").filter(|value| !value.is_null()).map(scalar_string)
        && !error.is_empty()
    {
        return Err(KormiError::Decode(format!("LibreTranslate error: {error}")));
    }
    let translation = obj
        .get("translatedText")
        .and_then(Value::as_str)
        .ok_or_else(|| KormiError::Decode("LibreTranslate response missing translatedText".to_string()))?
        .to_string();
    let detected = obj
        .get("detectedLanguage")
        .and_then(Value::as_object)
        .and_then(|language| language.get("language"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|language| !language.is_empty())
        .map(str::to_string);
    Ok(TranslationResult {
        translated_text: translation,
        detected_source_language: detected,
    })
}

// ----- DeepL -----

fn deepl_map_target(code: &str) -> String {
    match code.to_lowercase().as_str() {
        "en" => "EN-US".to_string(),
        "pt" => "PT-PT".to_string(),
        "pt-br" => "PT-BR".to_string(),
        "zh" | "zh-cn" | "zh-hans" => "ZH-HANS".to_string(),
        "zh-tw" | "zh-hant" => "ZH-HANT".to_string(),
        _ => code.to_uppercase(),
    }
}

fn deepl_map_source(code: &str) -> Option<String> {
    match code.to_lowercase().as_str() {
        "" | "auto" => None,
        "zh" | "zh-cn" | "zh-hans" => Some("ZH".to_string()),
        "zh-tw" | "zh-hant" => Some("ZH".to_string()),
        "pt-br" | "pt" => Some("PT".to_string()),
        _ => Some(code.to_uppercase().split('-').next().unwrap_or("").to_string()),
    }
}

fn deepl_endpoint_for(auth_key: &str, override_endpoint: Option<&str>) -> String {
    if let Some(endpoint) = non_blank(override_endpoint) {
        return endpoint.to_string();
    }
    let origin = if auth_key.trim().ends_with(":fx") {
        DEEPL_FREE_ORIGIN
    } else {
        DEEPL_PRO_ORIGIN
    };
    format!("{origin}/v2/translate")
}

fn translate_deepl(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target: &str,
    source: &str,
) -> Result<TranslationResult, KormiError> {
    let auth_key = settings.deepl_auth_key.trim();
    if auth_key.is_empty() {
        return Err(KormiError::InvalidInput("DeepL auth key not configured".to_string()));
    }
    let endpoint = deepl_endpoint_for(auth_key, settings.deepl_endpoint.as_deref());
    let target_code = deepl_map_target(target);
    let source_code = deepl_map_source(source);
    let mut params: Vec<(&str, &str)> = vec![("text", text), ("target_lang", &target_code)];
    if let Some(source_code) = source_code.as_deref() {
        params.push(("source_lang", source_code));
    }
    params.push(("preserve_formatting", "1"));
    let form = form_encode(&params);
    let auth_header = format!("DeepL-Auth-Key {auth_key}");
    let headers: Vec<(&str, &str)> = vec![("Authorization", auth_header.as_str())];
    let (status, body) = client.external_post_form(&endpoint, &form, &headers)?;
    if !(200..300).contains(&status) {
        let message = json_string_field(&body, &["message"]).unwrap_or_else(|| take_chars(&body, 200));
        return Err(http_error("DeepL", status, &message));
    }
    let root: Value = serde_json::from_str(&body).map_err(|_| {
        KormiError::Decode(format!("DeepL returned non-JSON response: {}", take_chars(&body, 200)))
    })?;
    let obj = root
        .as_object()
        .ok_or_else(|| KormiError::Decode("DeepL response is not a JSON object".to_string()))?;
    let error_message = obj
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|message| !message.is_empty());
    let translations = obj
        .get("translations")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty());
    let Some(translations) = translations else {
        return Err(KormiError::Decode(match error_message {
            Some(message) => format!("DeepL error: {message}"),
            None => "DeepL response missing translations".to_string(),
        }));
    };
    let first = translations[0]
        .as_object()
        .ok_or_else(|| KormiError::Decode("DeepL response missing translations".to_string()))?;
    let translation = first
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| KormiError::Decode("DeepL response missing translation text".to_string()))?;
    let detected = non_blank_lower(first.get("detected_source_language").and_then(Value::as_str));
    Ok(TranslationResult {
        translated_text: translation.to_string(),
        detected_source_language: detected,
    })
}

// ----- Microsoft Translator -----

fn microsoft_map_language(code: &str) -> String {
    match code.to_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-hans" => "zh-Hans".to_string(),
        "zh-tw" | "zh-hant" => "zh-Hant".to_string(),
        "pt" | "pt-br" => "pt-br".to_string(),
        "pt-pt" => "pt-pt".to_string(),
        "no" => "nb".to_string(),
        "sr-cyrl" => "sr-Cyrl".to_string(),
        "sr-latn" => "sr-Latn".to_string(),
        other => other.to_string(),
    }
}

fn microsoft_map_source(code: &str) -> Option<String> {
    match code.to_lowercase().as_str() {
        "" | "auto" => None,
        _ => Some(microsoft_map_language(code)),
    }
}

fn microsoft_url(base: &str, target: &str, source: Option<&str>) -> String {
    let mut url = format!(
        "{base}?api-version=3.0&to={}",
        encode_query_value(target)
    );
    if let Some(source) = source {
        url.push_str(&format!("&from={}", encode_query_value(source)));
    }
    url
}

fn translate_microsoft(
    client: &KormiClient,
    settings: &TranslationSettings,
    text: &str,
    target: &str,
    source: &str,
) -> Result<TranslationResult, KormiError> {
    let key = settings.microsoft_translator_key.trim();
    if key.is_empty() {
        return Err(KormiError::InvalidInput(
            "Microsoft Translator subscription key not configured".to_string(),
        ));
    }
    let base = non_blank(settings.microsoft_endpoint.as_deref()).unwrap_or(MICROSOFT_TRANSLATOR_ENDPOINT);
    let target_code = microsoft_map_language(target);
    let source_code = microsoft_map_source(source);
    let url = microsoft_url(base, &target_code, source_code.as_deref());
    let request_body = serde_json::to_vec(&serde_json::json!([{ "Text": text }]))?;
    let region = settings.microsoft_translator_region.trim();
    let region_header = region.to_lowercase();
    let mut headers: Vec<(&str, &str)> = vec![("Ocp-Apim-Subscription-Key", key)];
    if !region.is_empty() && !region.eq_ignore_ascii_case("global") {
        headers.push(("Ocp-Apim-Subscription-Region", region_header.as_str()));
    }
    let (status, body) = client.external_post_json(&url, &request_body, &headers)?;
    if !(200..300).contains(&status) {
        let message = json_string_field(&body, &["error", "message"])
            .unwrap_or_else(|| take_chars(&body, 200));
        return Err(http_error("Microsoft Translator", status, &message));
    }
    let parsed: Value = serde_json::from_str(&body).map_err(|_| {
        KormiError::Decode(format!(
            "Microsoft Translator returned non-JSON response: {}",
            take_chars(&body, 200)
        ))
    })?;
    if let Some(obj) = parsed.as_object() {
        let message = obj
            .get("error")
            .and_then(Value::as_object)
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| body.clone());
        return Err(KormiError::Decode(format!("Microsoft Translator error: {message}")));
    }
    let first = parsed
        .as_array()
        .and_then(|items| items.first())
        .and_then(Value::as_object)
        .ok_or_else(|| KormiError::Decode("Microsoft Translator response empty".to_string()))?;
    let translation = first
        .get("translations")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
        .and_then(Value::as_object)
        .and_then(|item| item.get("text"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            KormiError::Decode("Microsoft Translator response missing translation text".to_string())
        })?;
    let detected = non_blank_lower(
        first
            .get("detectedLanguage")
            .and_then(Value::as_object)
            .and_then(|language| language.get("language"))
            .and_then(Value::as_str),
    );
    Ok(TranslationResult {
        translated_text: translation.to_string(),
        detected_source_language: detected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_wire_names_and_limits_match_upstream() {
        assert_eq!(TranslationProvider::default(), TranslationProvider::Google);
        assert_eq!(serde_json::to_string(&TranslationProvider::Google).unwrap(), "\"GOOGLE\"");
        assert_eq!(serde_json::to_string(&TranslationProvider::Youdao).unwrap(), "\"YOUDAO\"");
        assert_eq!(serde_json::to_string(&TranslationProvider::LibreTranslate).unwrap(), "\"LIBRE_TRANSLATE\"");
        assert_eq!(serde_json::to_string(&TranslationProvider::DeepL).unwrap(), "\"DEEPL\"");
        assert_eq!(serde_json::to_string(&TranslationProvider::Microsoft).unwrap(), "\"MICROSOFT\"");
        for provider in TranslationProvider::ALL {
            let parsed: TranslationProvider = serde_json::from_str(&format!("\"{}\"", provider.as_wire())).unwrap();
            assert_eq!(parsed, provider);
            assert_eq!(TranslationProvider::from_name(Some(provider.as_wire())), provider);
        }
        assert_eq!(TranslationProvider::from_name(None), TranslationProvider::Google);
        assert_eq!(TranslationProvider::from_name(Some("deepl")), TranslationProvider::Google);
        assert_eq!(TranslationProvider::from_name(Some("UNKNOWN")), TranslationProvider::Google);
        assert_eq!(TranslationProvider::Google.max_chunk_size(), 4_500);
        assert_eq!(TranslationProvider::Youdao.max_chunk_size(), 4_500);
        assert_eq!(TranslationProvider::LibreTranslate.max_chunk_size(), 2_000);
        assert_eq!(TranslationProvider::DeepL.max_chunk_size(), 30_000);
        assert_eq!(TranslationProvider::Microsoft.max_chunk_size(), 45_000);
    }

    #[test]
    fn supported_languages_match_upstream_list() {
        assert_eq!(SUPPORTED_LANGUAGES.len(), 33);
        assert_eq!(SUPPORTED_LANGUAGES[0].code, "ar");
        assert_eq!(SUPPORTED_LANGUAGES[0].display_name, "Arabic");
        assert_eq!(SUPPORTED_LANGUAGES[2].code, "zh-CN");
        assert_eq!(SUPPORTED_LANGUAGES[2].display_name, "Chinese (Simplified)");
        assert_eq!(SUPPORTED_LANGUAGES[3].code, "zh-TW");
        assert_eq!(SUPPORTED_LANGUAGES[3].display_name, "Chinese (Traditional)");
        assert_eq!(SUPPORTED_LANGUAGES.last().unwrap().code, "vi");
        assert_eq!(find_supported_language("zh-cn").unwrap().code, "zh-CN");
        assert_eq!(find_supported_language("PT-br").unwrap().display_name, "Portuguese (Brazil)");
        assert_eq!(find_supported_language("xx"), None);
    }

    #[test]
    fn provider_language_mappings_match_upstream() {
        // Youdao
        assert_eq!(youdao_map_language("auto"), "auto");
        assert_eq!(youdao_map_language(""), "auto");
        assert_eq!(youdao_map_language("zh"), "zh-CHS");
        assert_eq!(youdao_map_language("zh-cn"), "zh-CHS");
        assert_eq!(youdao_map_language("zh-Hans"), "zh-CHS");
        assert_eq!(youdao_map_language("zh-TW"), "zh-CHT");
        assert_eq!(youdao_map_language("zh-hant"), "zh-CHT");
        assert_eq!(youdao_map_language("EN"), "EN");
        assert_eq!(youdao_reverse_detected("zh-CHS"), "zh");
        assert_eq!(youdao_reverse_detected("zh-CHT"), "zh-TW");
        assert_eq!(youdao_reverse_detected("en"), "en");

        // LibreTranslate
        assert_eq!(libre_map_source(""), "auto");
        assert_eq!(libre_map_source("auto"), "auto");
        assert_eq!(libre_map_source("zh-CN"), "zh");
        assert_eq!(libre_map_source("zh-Hans"), "zh");
        assert_eq!(libre_map_source("zh-TW"), "zt");
        assert_eq!(libre_map_source("zh-Hant"), "zt");
        assert_eq!(libre_map_source("pt-BR"), "pt");
        assert_eq!(libre_map_target(""), None);
        assert_eq!(libre_map_target("auto"), None);
        assert_eq!(libre_map_target("zh-CN").as_deref(), Some("zh"));
        assert_eq!(libre_map_target("zh-TW").as_deref(), Some("zt"));
        assert_eq!(libre_map_target("en").as_deref(), Some("en"));
        assert_eq!(libre_map_target("es-MX").as_deref(), Some("es"));

        // DeepL
        assert_eq!(deepl_map_target("en"), "EN-US");
        assert_eq!(deepl_map_target("pt"), "PT-PT");
        assert_eq!(deepl_map_target("pt-BR"), "PT-BR");
        assert_eq!(deepl_map_target("zh"), "ZH-HANS");
        assert_eq!(deepl_map_target("zh-CN"), "ZH-HANS");
        assert_eq!(deepl_map_target("zh-TW"), "ZH-HANT");
        assert_eq!(deepl_map_target("de"), "DE");
        assert_eq!(deepl_map_target("fr-CA"), "FR-CA");
        assert_eq!(deepl_map_source(""), None);
        assert_eq!(deepl_map_source("auto"), None);
        assert_eq!(deepl_map_source("zh-CN").as_deref(), Some("ZH"));
        assert_eq!(deepl_map_source("zh-tw").as_deref(), Some("ZH"));
        assert_eq!(deepl_map_source("pt-br").as_deref(), Some("PT"));
        assert_eq!(deepl_map_source("pt").as_deref(), Some("PT"));
        assert_eq!(deepl_map_source("en-US").as_deref(), Some("EN"));

        // Microsoft
        assert_eq!(microsoft_map_language("zh"), "zh-Hans");
        assert_eq!(microsoft_map_language("zh-CN"), "zh-Hans");
        assert_eq!(microsoft_map_language("zh-TW"), "zh-Hant");
        assert_eq!(microsoft_map_language("pt"), "pt-br");
        assert_eq!(microsoft_map_language("pt-BR"), "pt-br");
        assert_eq!(microsoft_map_language("pt-PT"), "pt-pt");
        assert_eq!(microsoft_map_language("no"), "nb");
        assert_eq!(microsoft_map_language("sr-cyrl"), "sr-Cyrl");
        assert_eq!(microsoft_map_language("sr-latn"), "sr-Latn");
        assert_eq!(microsoft_map_language("EN"), "en");
        assert_eq!(microsoft_map_source(""), None);
        assert_eq!(microsoft_map_source("auto"), None);
        assert_eq!(microsoft_map_source("zh-TW").as_deref(), Some("zh-Hant"));
    }

    #[test]
    fn deepl_endpoint_uses_free_host_for_fx_keys() {
        assert_eq!(
            deepl_endpoint_for("abc:fx", None),
            "https://api-free.deepl.com/v2/translate"
        );
        assert_eq!(deepl_endpoint_for("abc", None), "https://api.deepl.com/v2/translate");
        assert_eq!(
            deepl_endpoint_for("abc:fx", Some("http://127.0.0.1:9/deepl")),
            "http://127.0.0.1:9/deepl"
        );
        let settings = TranslationSettings::default();
        assert_eq!(settings.libre_base_url(), "https://translate.disroot.org");
        let custom = TranslationSettings {
            libre_translate_base_url: " https://lt.example/ ".to_string(),
            ..Default::default()
        };
        assert_eq!(custom.libre_base_url(), "https://lt.example/");
        assert_eq!(libre_endpoint(&custom), "https://lt.example/translate");
        assert_eq!(libre_endpoint(&settings), "https://translate.disroot.org/translate");
    }

    #[test]
    fn youdao_sign_input_and_uuid_format_match_upstream() {
        assert_eq!(youdao_sign_input("short text"), "short text");
        assert_eq!(youdao_sign_input(&"a".repeat(20)), "a".repeat(20));
        let long = format!("0123456789{}abcdefghij", "middle");
        assert_eq!(youdao_sign_input(&long), format!("0123456789{}abcdefghij", long.len()));
        // Known SHA-256 of a fixed concatenation.
        let sign = youdao_sign("key", "short", "salt", "1700000000", "secret");
        assert_eq!(sign, hex::encode(Sha256::digest(b"keyshortsalt1700000000secret")));
        assert_eq!(sign.len(), 64);

        let uuid = uuid_v4().unwrap();
        assert_eq!(uuid.len(), 36);
        let parts: Vec<&str> = uuid.split('-').collect();
        assert_eq!(parts.iter().map(|p| p.len()).collect::<Vec<_>>(), vec![8, 4, 4, 4, 12]);
        assert_eq!(&parts[2][0..1], "4");
        assert!(uuid.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
        assert_ne!(uuid, uuid_v4().unwrap());
    }

    #[test]
    fn settings_debug_redacts_keys_and_wire_shape_is_camel_case() {
        let settings = TranslationSettings {
            provider: TranslationProvider::DeepL,
            youdao_app_key: "youdao-key-secret".to_string(),
            youdao_app_secret: "youdao-secret-value".to_string(),
            libre_translate_api_key: "libre-secret".to_string(),
            deepl_auth_key: "deepl-secret:fx".to_string(),
            microsoft_translator_key: "ms-secret".to_string(),
            ..Default::default()
        };
        let debug = format!("{settings:?}");
        for secret in ["youdao-key-secret", "youdao-secret-value", "libre-secret", "deepl-secret", "ms-secret"] {
            assert!(!debug.contains(secret), "secret leaked in Debug: {debug}");
        }
        assert!(debug.contains("DeepL"));
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains("\"provider\":\"DEEPL\""));
        assert!(json.contains("\"deeplAuthKey\":\"deepl-secret:fx\""));
        let roundtrip: TranslationSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, settings);
        let defaults: TranslationSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults.provider, TranslationProvider::Google);
        assert!(!defaults.is_provider_configured() || defaults.provider == TranslationProvider::Google);
    }

    #[test]
    fn chunker_splits_on_paragraph_and_line_boundaries_and_roundtrips() {
        // Short text stays in one chunk.
        let single = chunk_text("hello\n\nworld", 100);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].0, "hello\n\nworld");

        // Paragraphs combine until the next would exceed max, then split with "\n\n".
        let chunks = chunk_text("aaaa\n\nbbbb\n\ncccc", 10);
        assert_eq!(
            chunks,
            vec![
                ("aaaa\n\nbbbb".to_string(), "\n\n".to_string()),
                ("cccc".to_string(), "\n\n".to_string()),
            ]
        );

        // Oversized paragraph splits on line boundaries.
        let chunks = chunk_text("line1\nline2\nline3", 8);
        assert_eq!(
            chunks,
            vec![
                ("line1".to_string(), "\n".to_string()),
                ("line2".to_string(), "\n".to_string()),
                ("line3".to_string(), "\n".to_string()),
            ]
        );

        // Oversized line is hard-split at char boundaries (no delimiter inside the line).
        let chunks = chunk_text("abcdefghij", 4);
        assert_eq!(
            chunks,
            vec![
                ("abcd".to_string(), String::new()),
                ("efgh".to_string(), String::new()),
                ("ij".to_string(), String::new()),
            ]
        );

        fn join(chunks: &[(String, String)]) -> String {
            let mut out = String::new();
            let last = chunks.len().saturating_sub(1);
            for (index, (text, delimiter)) in chunks.iter().enumerate() {
                out.push_str(text);
                if index != last {
                    out.push_str(delimiter);
                }
            }
            out
        }

        // Every chunk respects the limit and joining restores the original text exactly,
        // including a large paragraph followed by another paragraph and multi-byte chars.
        let samples = [
            "First paragraph line one.\nFirst paragraph line two.\n\nSecond paragraph.\n\nThird.",
            "0123456789abcdefghijklmnopqrstuvwxyz\n\nshort\n\n中文段落一二三四五六七八九十\n\nend",
            &format!("{}\n\n{}", "x".repeat(120), "y\n".repeat(30)),
            &format!("{}-{}-{}", "αβγδεζηθικλμνξοπρστυφχψω".repeat(10), "line\n".repeat(12), "end"),
        ];
        for sample in samples {
            for max in [8usize, 13, 40, 64] {
                let chunks = chunk_text(sample, max);
                assert!(!chunks.is_empty());
                for (text, _) in &chunks {
                    assert!(text.chars().count() <= max, "chunk over limit {max}: {text:?}");
                    assert!(!text.is_empty());
                }
                assert_eq!(join(&chunks), sample, "roundtrip failed for max={max}");
            }
        }
    }
}
