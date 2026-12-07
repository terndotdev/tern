//! The languages tern speaks, and picking a feature's text by them. GPUI-free:
//! `tern-ui`'s `text` module reads the language a window shows.

mod locale;

pub use locale::Locale;

/// The table of `locale`'s language, from a feature's English and Korean
/// tables.
pub fn pick<'a, T: ?Sized>(locale: Locale, en: &'a T, ko: &'a T) -> &'a T {
    match locale {
        Locale::English => en,
        Locale::Korean => ko,
    }
}

/// Text for actions whose native name differs on the Linux desktop.
pub const fn desktop_text(macos: &'static str, linux: &'static str) -> &'static str {
    if cfg!(target_os = "linux") {
        linux
    } else {
        macos
    }
}
