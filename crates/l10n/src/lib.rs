//! The languages tern speaks, and picking a feature's text by them. GPUI-free:
//! `tern-ui`'s `text` module reads the language a window shows.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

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
