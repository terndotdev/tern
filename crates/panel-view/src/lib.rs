//! The panel beside the conversation, upstream's right panel: its launcher
//! (`launcher`), which shows in the panel with no tab open and as the menu
//! of the "+" after its tabs, and the panel's text. Which tabs the panel
//! has and what the launcher offers are `tern_core::panel`; the workspace
//! keeps the panel and opens what the launcher picks (see `docs/crates.md`).

pub mod launcher;
pub mod text;
