//! The locale a terminal starts in when its environment names none.
//!
//! An app opened from Finder gets no `LANG`, and a shell without one runs in
//! the `C` locale, where typing a character outside ASCII shows its bytes.
//! Terminal.app sets `LANG` from the system's language and region for this.

use std::collections::BTreeMap;

/// What decides how a program reads characters, strongest first.
const CHARACTER_LOCALE: [&str; 3] = ["LC_ALL", "LC_CTYPE", "LANG"];

/// Whether `env` says how programs read characters. An empty value counts as
/// none, as the C library takes it.
pub(super) fn names_locale(env: &BTreeMap<String, String>) -> bool {
    CHARACTER_LOCALE
        .iter()
        .any(|name| env.get(*name).is_some_and(|value| !value.is_empty()))
}

/// The UTF-8 locale of this system's language and region.
#[cfg(target_os = "macos")]
pub fn system_utf8_locale() -> String {
    use objc2_core_foundation::CFLocale;
    let identifier = CFLocale::current()
        .and_then(|locale| locale.identifier())
        .map(|identifier| identifier.to_string())
        .unwrap_or_default();
    utf8_locale(&identifier, |locale| {
        std::path::Path::new("/usr/share/locale")
            .join(locale)
            .is_dir()
    })
}

/// The UTF-8 locale every Linux has, whatever languages it has installed. A
/// desktop session names the user's own.
#[cfg(not(target_os = "macos"))]
pub fn system_utf8_locale() -> String {
    "C.UTF-8".to_owned()
}

/// The UTF-8 locale for a macOS locale such as `ko_KR` or
/// `zh-Hans_CN@calendar=gregorian`. Many pairs of a language and a region,
/// such as `en_KR`, have no locale `installed`, and get `en_US`.
#[cfg(any(target_os = "macos", test))]
fn utf8_locale(identifier: &str, installed: impl Fn(&str) -> bool) -> String {
    let name = identifier.split('@').next().unwrap_or_default();
    name.split_once('_')
        .map(|(language, region)| {
            // The script, as in `zh-Hans`, is not part of a locale's name.
            let language = language.split('-').next().unwrap_or_default();
            format!("{language}_{region}.UTF-8")
        })
        .filter(|locale| installed(locale))
        .unwrap_or_else(|| "en_US.UTF-8".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_locale_without_an_installed_one_falls_back_to_english() {
        let installed = |locale: &str| ["ko_KR.UTF-8", "zh_CN.UTF-8"].contains(&locale);
        for (identifier, locale) in [
            ("ko_KR", "ko_KR.UTF-8"),
            ("ko_KR@calendar=gregorian", "ko_KR.UTF-8"),
            ("zh-Hans_CN", "zh_CN.UTF-8"),
            ("en_KR", "en_US.UTF-8"),
            ("ko", "en_US.UTF-8"),
            ("", "en_US.UTF-8"),
        ] {
            assert_eq!(utf8_locale(identifier, installed), locale, "{identifier}");
        }
    }
}
