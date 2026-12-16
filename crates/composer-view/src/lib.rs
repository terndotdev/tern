//! The composer's views that stand apart from the thread view: what it takes
//! in to attach, the chips in its text, the catalog of the `/` and `$` menu,
//! the web links in its text, and the composer's text. The card, its menu,
//! its attachments and the queue draw in the thread view, whose state they
//! share (see `docs/crates.md`).

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod catalog;
pub mod chips;
pub mod intake;
pub mod links;
pub mod text;
