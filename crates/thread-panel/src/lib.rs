//! The thread panel, upstream's `ThreadDetailsPanel`, without its views:
//! its sections, which the user shows, hides and folds (`sections`), where
//! its card shows, as a popover under the top bar's button or pinned beside
//! the conversation (`card`), and the subagents its agents section lists
//! (`agents`).

pub mod agents;
pub mod card;
pub mod sections;
#[cfg(feature = "testing")]
pub mod testing;

pub mod resources;
