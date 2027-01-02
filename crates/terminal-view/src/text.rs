//! The terminal views' text in the language the window shows. Its table is
//! `tern_terminal::text`, without GPUI, as the web client is to read it too.

use gpui_kit::App;
pub use tern_terminal::text::{Text, text};

pub fn t(cx: &App) -> &'static Text {
    text(tern_ui::text::locale(cx))
}
