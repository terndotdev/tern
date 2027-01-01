//! The composer's views: the card with its controls and the lines above it
//! (`card`), its text field (`field`), what is attached (`attachments`), the
//! `@`, `/` and `$` menu (`menu`) with its catalog, taking in files to attach
//! (`intake`), the chips and web links in its text, what an input method
//! composes in it (`composition`), browsing sent prompts (`history`), what it
//! holds (`held`), the rows of its settings (`settings`), and its words
//! (`text`). `composer` is the entity that all of them are parts of. The queue
//! draws in the conversation (see `docs/crates.md`).

pub mod attachments;
pub mod card;
pub mod catalog;
pub mod chips;
pub mod composer;
mod composition;
mod field;
mod held;
mod history;
pub mod intake;
pub mod links;
mod menu;
pub mod settings;
pub mod text;

#[cfg(any(test, feature = "testing"))]
pub mod testing;
