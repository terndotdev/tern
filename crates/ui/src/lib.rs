//! tern's look, shared by every view: the theme and its colors, the shared
//! controls and sizes, the settings' row for a number, how Markdown looks and
//! its code blocks, GitHub's labels, people's pictures, the find bar of a panel,
//! the message list, the icons, the hover card, the tooltip that keeps up with
//! its row, a line of text that is cut and has all of it in its tooltip, a long
//! text of which only the lines in view are laid out, the banners over a panel,
//! the edge dragged to resize a pane, where palettes and dialogs open, the
//! language a window shows its text in, drawing a part of a view by the room
//! there is for it, drawing a view again from what it measured, drawing a part
//! of one smaller than the rest, and the pictures views draw, held no larger and
//! no longer than they show.

pub mod assets;
pub mod avatar;
pub mod banner;
pub mod code_block;
pub mod copy_feedback;
pub mod find_bar;
pub mod github_label;
pub mod hover_card;
pub mod live_tooltip;
pub mod long_text;
pub mod look;
pub mod markdown_style;
pub mod number_setting;
pub mod one_line;
pub mod pictures;
pub mod redraw;
pub mod rename_dialog;
pub mod resize;
pub mod room;
pub mod scroller;
mod sends;
pub mod shortcut;
pub mod surfaces;
pub mod text;
pub mod textures;
pub mod theme;
pub mod zoom;

pub use sends::Sends;
