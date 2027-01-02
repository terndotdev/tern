//! The conversation's text in the language the window shows. Its table is
//! `tern_conversation::text`, without GPUI, so that the web client can read it too.

use gpui_kit::App;
pub use tern_conversation::text::{Text, text};

pub fn t(cx: &App) -> &'static Text {
    text(tern_ui::text::locale(cx))
}
