//! tern's look, shared by every view: the theme and its colors, the shared
//! controls and sizes, the message list, the icons, the hover card, where
//! palettes and dialogs open, and the language a window shows its text in.

pub mod assets;
pub mod hover_card;
pub mod look;
pub mod scroller;
pub mod surfaces;
pub mod text;
pub mod theme;

/// A static shortcut using the desktop's primary accelerator.
#[macro_export]
macro_rules! primary_key {
    ($key:literal) => {
        if cfg!(target_os = "linux") {
            concat!("ctrl-", $key)
        } else {
            concat!("cmd-", $key)
        }
    };
}
