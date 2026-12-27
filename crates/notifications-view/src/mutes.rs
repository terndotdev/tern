//! The threads whose notifications the user muted, as the window reads and
//! changes them. Each is named by its key, `ServerThread::key` in
//! `tern-connections`, since ids repeat across servers.

use gpui_kit::{App, Global};
use tern_notifications::mutes::{self, Mutes};
use tern_notifications::present::DismissToasts;

#[derive(Debug, Default)]
struct Muted(Mutes);

impl Global for Muted {}

/// Reads the muted threads saved at the last launch.
pub fn load(cx: &mut App) {
    cx.set_global(Muted(mutes::load()));
}

pub fn is_muted(key: &str, cx: &App) -> bool {
    cx.try_global::<Muted>()
        .is_some_and(|muted| muted.0.contains(key))
}

/// Mutes the thread with this key or unmutes it, and keeps that for the
/// next launch. A muted thread's alert goes, with its dot and its place in the
/// app icon's count.
pub fn toggle(key: String, cx: &mut App) {
    cx.default_global::<Muted>().0.toggle(key.clone());
    if is_muted(&key, cx) {
        crate::notify::forget(|counted| counted == key, cx);
        crate::toast::forget(DismissToasts::Alert(key), cx);
    }
}
