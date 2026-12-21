//! The thread panel, upstream's `ThreadDetailsPanel`, without its views:
//! its sections, which the user shows, hides and folds (`sections`), and
//! where its card shows, as a popover under the top bar's button or pinned
//! beside the conversation (`card`).

pub mod card;
pub mod sections;
#[cfg(feature = "testing")]
pub mod testing;

pub mod resources;
