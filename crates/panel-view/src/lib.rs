//! The panel beside the conversation, upstream's right panel: the strip of
//! its tabs with the header row that holds it (`tabs`), its launcher
//! (`launcher`), which shows in the panel with no tab open and as the menu
//! of the "+" after its tabs, the window's top bar (`top_bar`), which holds
//! the panel's buttons and the tabs of a wide right panel, the panel and the
//! terminal drawer docked around the conversation (`docks`), and the text of
//! these. How the docks are set to show is `placement`, which the app keeps
//! in its settings. Which tabs the panel has and what the launcher offers
//! are `tern_core::panel`; the workspace keeps the panel, names its tabs, and
//! opens what the launcher picks (see `docs/crates.md`).

pub mod docks;
pub mod launcher;
pub mod placement;
pub mod tabs;
pub mod text;
pub mod top_bar;
mod window_controls;
