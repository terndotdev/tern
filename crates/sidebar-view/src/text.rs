//! The sidebar's text in the language the window shows. Its table is
//! `tern_sidebar::text`, without GPUI, as the web client reads it too.

use gpui_kit::App;
pub use tern_sidebar::text::{Text, text};

pub fn t(cx: &App) -> &'static Text {
    text(tern_ui::text::locale(cx))
}
