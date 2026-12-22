//! The composer's views: the card with its controls and the lines above it
//! (`card`), its text field (`field`), what is attached (`attachments`), the
//! `@`, `/` and `$` menu (`menu`) with its catalog, what it takes in to
//! attach, the chips and web links in its text, where the caret browses sent
//! prompts, and the composer's text. The thread view holds their state and
//! acts on them through each module's `Host`; the queue draws in the
//! conversation (see `docs/crates.md`).

pub mod attachments;
pub mod card;
pub mod catalog;
pub mod chips;
pub mod field;
pub mod history;
pub mod intake;
pub mod links;
pub mod menu;
pub mod text;

#[cfg(feature = "testing")]
pub mod testing;
