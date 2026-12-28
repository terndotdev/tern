//! The threads and workflow runs whose notifications the user muted, as the
//! window reads and changes them. Each is named by its key, `ServerThread::key`
//! or `ServerRun::key` in `tern-connections`, since ids repeat across servers.

use gpui_kit::{App, Global};
use tern_notifications::mutes::{self, Mutes};
use tern_notifications::present::DismissToasts;

#[derive(Debug, Default)]
struct Muted(Mutes);

impl Global for Muted {}

/// Reads what was muted at the last launch.
pub fn load(cx: &mut App) {
    cx.set_global(Muted(mutes::load()));
}

/// Whether what has this key is muted, or the run that the need with this key
/// is of.
pub fn is_muted(key: &str, cx: &App) -> bool {
    cx.try_global::<Muted>()
        .is_some_and(|muted| muted.0.contains(key))
}

/// Mutes the thread or run with this key or unmutes it, and keeps that for the
/// next launch. A muted one leaves the Dock icon's count.
pub fn toggle(key: String, cx: &mut App) {
    cx.default_global::<Muted>().0.toggle(key.clone());
    if is_muted(&key, cx) {
        // The alerts of a run are named by what it needs.
        for muted in [DismissToasts::Alert(key.clone()), DismissToasts::Run(key)] {
            crate::notify::forget(|counted| muted.matches(counted), cx);
            crate::toast::forget(muted, cx);
        }
    }
}
