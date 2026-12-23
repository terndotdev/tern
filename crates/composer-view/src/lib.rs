//! The composer's views: the card with its controls and the lines above it
//! (`card`), its text field (`field`), what is attached (`attachments`), the
//! `@`, `/` and `$` menu (`menu`) with its catalog, taking in files to attach
//! (`intake`), the chips and web links in its text, browsing sent prompts
//! (`history`), what it holds with the drafts of the places it is not on
//! (`held`), the rows of its settings (`settings`), and the composer's text. The thread view holds their state and
//! acts on them through each module's `Host`; the queue draws in the
//! conversation (see `docs/crates.md`).

pub mod attachments;
pub mod card;
pub mod catalog;
pub mod chips;
pub mod field;
pub mod held;
pub mod history;
pub mod intake;
pub mod links;
pub mod menu;
pub mod settings;
pub mod text;

#[cfg(feature = "testing")]
pub mod testing;
