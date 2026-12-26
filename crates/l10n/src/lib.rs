//! The languages tern speaks and the systems it runs on, and picking a
//! feature's text by them. GPUI-free: `tern-ui`'s `text` module reads the
//! language a window shows.

mod locale;
mod platform;

pub use locale::Locale;
pub use platform::{Platform, by_platform, mac_or};

/// The table of `locale`'s language, from a feature's English and Korean
/// tables.
pub fn pick<'a, T: ?Sized>(locale: Locale, en: &'a T, ko: &'a T) -> &'a T {
    match locale {
        Locale::English => en,
        Locale::Korean => ko,
    }
}
