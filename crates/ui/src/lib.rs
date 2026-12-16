//! tern's look, shared by every view: the theme and its colors, the shared
//! controls and sizes, GitHub's labels, people's pictures, the find bar of a
//! panel, the message list, the icons, the hover card, the banners over a
//! panel, where palettes and dialogs open, the language a window shows its
//! text in, and drawing a view again from what it measured.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod assets;
pub mod avatar;
pub mod banner;
pub mod copy_feedback;
pub mod find_bar;
pub mod github_label;
pub mod github_state;
pub mod hover_card;
pub mod look;
pub mod redraw;
pub mod scroller;
#[cfg(target_os = "linux")]
pub mod shortcut;
pub mod surfaces;
pub mod text;
pub mod theme;
