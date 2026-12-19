//! The sidebar settings the settings section reads and changes. The app
//! keeps them in step with its own settings and saves what the section
//! changes.

use gpui_kit::{App, Global};
use tern_sidebar::settings::SidebarSettings;

/// The sidebar settings as the app last set them, and how to save a change.
#[derive(Clone)]
pub struct Prefs {
    pub sidebar: SidebarSettings,
    /// Saves a change to `sidebar`.
    pub save_sidebar: fn(SidebarSettings, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> &Prefs {
    cx.global::<Prefs>()
}

/// Changes the sidebar settings with `change` and saves them.
pub fn update_sidebar(cx: &mut App, change: impl FnOnce(&mut SidebarSettings)) {
    let prefs = get(cx);
    let (mut sidebar, save) = (prefs.sidebar.clone(), prefs.save_sidebar);
    change(&mut sidebar);
    save(sidebar, cx);
}
