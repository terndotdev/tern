//! The thread panel, upstream's `ThreadDetailsPanel`, without its views:
//! its sections, which the user shows, hides and folds (`sections`), where
//! its card shows, as a popover under the top bar's button or pinned beside
//! the conversation (`card`), and the subagents its agents section lists
//! (`agents`). What a thread and a server use of the computer's memory and CPU
//! is here too: how it reads (`resources`), and what a server's readings say
//! (`performance`).

pub mod agents;
pub mod card;
pub mod performance;
pub mod resources;
pub mod sections;
#[cfg(feature = "testing")]
pub mod testing;
