//! The setting the browser tabs go by. The app keeps it in step with its own
//! settings and saves what the row changes.

use std::time::Duration;

use gpui_kit::{App, Global};
use tern_protocol::limits::HIDDEN_TAB_MINUTES;

/// The Browser settings as the app last set them, and how to save a change.
#[derive(Clone)]
pub struct Prefs {
    /// After how many minutes a tab that does not show is unloaded, `None` for
    /// never.
    pub unload_after_minutes: Option<u32>,
    /// Saves a change to `unload_after_minutes`.
    pub save_unload_after: fn(Option<u32>, &mut App),
}

impl Global for Prefs {}

/// How long a tab that does not show keeps its page, `None` for good.
pub(crate) fn unload_after(cx: &App) -> Option<Duration> {
    let usual = Some(HIDDEN_TAB_MINUTES.default);
    let minutes = cx
        .try_global()
        .map_or(usual, |prefs: &Prefs| prefs.unload_after_minutes);
    minutes.map(|minutes| Duration::from_secs(u64::from(minutes) * 60))
}
