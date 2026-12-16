//! The conversation's views that stand apart from the thread view: the
//! images it shows and their menu, the chips in a sent message's text, the image viewer, code blocks, the marks find leaves in the text, the file
//! panel, the notice that a file could not open, and the conversation's
//! text. The thread view itself, with its rows, approvals and questions,
//! stays in the app, where it meets the composer (see `docs/crates.md`).

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod code_block;
pub mod file_panel;
pub mod find_marks;
pub mod images;
pub mod markdown_style;
pub mod message_chips;
pub mod notice;
pub mod text;
pub mod viewer;
