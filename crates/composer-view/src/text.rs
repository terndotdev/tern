//! The composer's text in the language the window shows. Its table is
//! `tern_composer::text`, without GPUI, so that the web client can read it too.

use gpui_kit::App;
pub use tern_composer::text::{Text, text};

pub fn t(cx: &App) -> &'static Text {
    text(tern_ui::text::locale(cx))
}
