//! The GPUI side of tern's text: which language a window shows, and picking
//! a feature's table by it. `tern-l10n` holds the languages themselves.

use gpui_kit::{App, Global};
use tern_l10n::Locale;

/// The language macOS prefers for tern, read once at launch.
pub struct SystemLocale(pub Locale);

impl Global for SystemLocale {}

/// The language chosen in View > Language, or `None` to follow macOS. The
/// app keeps it in step with its settings.
pub struct ChosenLocale(pub Option<Locale>);

impl Global for ChosenLocale {}

/// Reads the user's preferred languages from macOS.
#[cfg(target_os = "macos")]
// The binding returns an untyped CFArray. Restoring the CFString element
// type guaranteed by CFLocaleCopyPreferredLanguages needs an unsafe cast.
#[allow(unsafe_code)]
pub fn system_locale() -> Locale {
    use objc2_core_foundation::{CFArray, CFLocale, CFRetained, CFString};
    let Some(languages) = CFLocale::preferred_languages() else {
        return Locale::default();
    };
    // SAFETY: CFLocaleCopyPreferredLanguages returns an array of CFStrings.
    let languages: CFRetained<CFArray<CFString>> = unsafe { CFRetained::cast_unchecked(languages) };
    let tags: Vec<String> = languages.iter().map(|tag| tag.to_string()).collect();
    Locale::resolve(tags.iter().map(String::as_str))
}

/// Reads the language from the environment, as other Unix programs do.
#[cfg(not(target_os = "macos"))]
pub fn system_locale() -> Locale {
    let tags = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .collect::<Vec<_>>();
    Locale::resolve(tags.iter().map(String::as_str))
}

/// The language tern shows now: the one chosen in View > Language, or the
/// one macOS prefers.
pub fn locale(cx: &App) -> Locale {
    match cx.try_global::<ChosenLocale>().and_then(|chosen| chosen.0) {
        Some(locale) => locale,
        None => cx
            .try_global::<SystemLocale>()
            .map_or_else(Locale::default, |system| system.0),
    }
}

/// The table of the language tern shows now, from a feature's English and
/// Korean tables.
pub fn pick<'a, T: ?Sized>(cx: &App, en: &'a T, ko: &'a T) -> &'a T {
    tern_l10n::pick(locale(cx), en, ko)
}
