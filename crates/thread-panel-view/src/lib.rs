//! The thread panel's card, upstream's `ThreadDetailsPanel`: the top bar's
//! button and the popover it opens, which closes as the pointer leaves it
//! (`hover`), the card pinned beside the conversation, its header with the
//! pin and the sections menu, each section's heading that folds it, the rows
//! sections draw, the task list section, the agents section and the tab a
//! subagent of it opens in, and the panel's text, with the Performance
//! settings section (`performance`), which shows what the resources section
//! does for the server and tern. The workspace keeps whether the panel is
//! open, and gives each section's rows (see `docs/crates.md`).

pub mod agents;
pub mod card;
pub mod hover;
pub mod performance;
pub mod resources;
pub mod subagent_tab;
pub mod tasks;
pub mod text;
