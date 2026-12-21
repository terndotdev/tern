//! The thread panel's card, upstream's `ThreadDetailsPanel`: the top bar's
//! button and the popover it opens, the card pinned beside the
//! conversation, its header with the pin and the sections menu, each
//! section's heading that folds it, the rows sections draw, the task list
//! section, and the panel's text. The workspace keeps whether the panel is
//! open, closes the popover as the pointer leaves it, and gives each
//! section's rows (see `docs/crates.md`).

pub mod card;
pub mod tasks;
pub mod text;

pub mod resources;
