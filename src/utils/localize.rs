use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

pub const LANG_ZH_CN: &str = "zh-CN";
pub const LANG_EN: &str = "en";

type LocaleMap = HashMap<String, String>;
type LocaleCatalog = HashMap<String, LocaleMap>;

static LOCALES: OnceLock<LocaleCatalog> = OnceLock::new();
/// The active language, auto-detected from the system or set manually.
static ACTIVE_LANG: OnceLock<RwLock<String>> = OnceLock::new();

fn active_lang_lock() -> &'static RwLock<String> {
    ACTIVE_LANG.get_or_init(|| RwLock::new(detect_system_lang().to_string()))
}

/// Detect system UI language via Windows API.
fn detect_system_lang() -> &'static str {
    // Try LANG / LANGUAGE env vars first (e.g. "zh_CN.UTF-8")
    for var in &["LANG", "LANGUAGE", "LC_ALL"] {
        if let Ok(val) = std::env::var(var) {
            if val.to_ascii_lowercase().starts_with("zh") {
                return LANG_ZH_CN;
            }
            if !val.is_empty() {
                return LANG_EN;
            }
        }
    }

    // Windows: use kernel32 GetUserDefaultLocaleName
    #[cfg(target_os = "windows")]
    {
        unsafe extern "system" {
            fn GetUserDefaultLocaleName(lp_locale_name: *mut u16, cch_locale_name: i32) -> i32;
        }
        let mut buf = [0u16; 85];
        let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if len > 0 {
            let name = String::from_utf16_lossy(&buf[..(len as usize).saturating_sub(1)]);
            if name.to_ascii_lowercase().starts_with("zh") {
                return LANG_ZH_CN;
            }
        }
    }
    LANG_EN
}

/// Get the currently active language.
pub fn current_lang() -> String {
    active_lang_lock().read().map(|g| g.clone()).unwrap_or_else(|_| LANG_EN.to_string())
}

/// Set the active language globally.
pub fn set_lang(lang: &str) {
    if let Ok(mut g) = active_lang_lock().write() {
        *g = normalize_lang(lang).to_string();
    }
}

pub fn normalize_lang(input: &str) -> &'static str {
    let low = input.trim().to_ascii_lowercase();
    if low.starts_with("zh") {
        LANG_ZH_CN
    } else {
        LANG_EN
    }
}

pub fn tr(lang: &str, key: &str) -> String {
    let catalog = LOCALES.get_or_init(build_locale_catalog);
    let lang = normalize_lang(lang);

    if let Some(text) = catalog
        .get(lang)
        .and_then(|bundle| bundle.get(key))
        .or_else(|| catalog.get(LANG_EN).and_then(|bundle| bundle.get(key)))
    {
        return text.clone();
    }

    key.to_string()
}

/// Translate using the current active language. Supports `{{key}}` template
/// substitution when `params` is provided.
///
/// # Examples
/// ```
/// t("greeting", None)                          // "Hello"
/// t("greeting", Some(&[("name", "World")]))    // "Hello, {{name}}" → "Hello, World"
/// ```
pub fn t(key: &str, params: Option<&[(&str, &str)]>) -> String {
    let lang = current_lang();
    let mut text = tr(&lang, key);
    if let Some(pairs) = params {
        for (k, v) in pairs {
            let placeholder = format!("{{{{{}}}}}", k);
            text = text.replace(&placeholder, v);
        }
    }
    text
}

/// Convenience macro for translating with the current active language.
///
/// # Examples
/// ```
/// t!("greeting")                              // Simple key lookup
/// t!("greeting", &[("name", "World")])        // With {{key}} substitution
/// ```
#[macro_export]
macro_rules! t {
    ($key:expr) => {
        $crate::utils::localize::t($key, None)
    };
    ($key:expr, $params:expr) => {
        $crate::utils::localize::t($key, Some($params))
    };
}

pub fn pointer_action_label(action: &str) -> String {
    t(&format!("pointer.action.{action}"), None)
}

pub fn hotkey_action_label(action: &str) -> String {
    t(&format!("hotkey.action.{action}"), None)
}

fn build_locale_catalog() -> LocaleCatalog {
    let mut catalog = HashMap::new();

    catalog.insert(
        LANG_EN.to_string(),
        parse_locale_json(include_str!("../../data/locales/en.json")),
    );
    catalog.insert(
        LANG_ZH_CN.to_string(),
        parse_locale_json(include_str!("../../data/locales/zh-CN.json")),
    );

    let locale_dir = discover_locale_dir();
    load_external_locale_file(&locale_dir.join("en.json"), LANG_EN, &mut catalog);
    load_external_locale_file(&locale_dir.join("zh-CN.json"), LANG_ZH_CN, &mut catalog);

    catalog
}

fn discover_locale_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let candidate = parent.join("../../data").join("locales");
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from("../../data").join("locales")
}

fn load_external_locale_file(path: &Path, lang: &str, catalog: &mut LocaleCatalog) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };

    let parsed = parse_locale_json(&raw);
    if parsed.is_empty() {
        return;
    }

    catalog.entry(lang.to_string()).or_default().extend(parsed);
}

fn parse_locale_json(raw: &str) -> LocaleMap {
    serde_json::from_str(raw).unwrap_or_default()
}
