//! A desktop that takes every notification, for tests: a test binary cannot
//! show one on every platform. What it took counts as unseen, as what the
//! real one shows does. Behind the `testing` feature.

use gpui_kit::{App, Global};

use crate::notify::Unseen;

struct AcceptAll;

impl Global for AcceptAll {}

/// Has the desktop take every notification from here on, without showing it.
pub fn accept_all(cx: &mut App) {
    cx.set_global(AcceptAll);
}

pub(crate) fn accepts(cx: &App) -> bool {
    cx.has_global::<AcceptAll>()
}

/// The count on the app's icon.
pub fn unseen(cx: &App) -> usize {
    cx.try_global::<Unseen>()
        .map_or(0, |unseen| unseen.0.count())
}
