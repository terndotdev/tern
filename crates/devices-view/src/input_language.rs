//! The language the computer types in, which an iOS simulator is set to.

use gpui_kit::{App, Global};

#[cfg(target_os = "macos")]
mod macos;

/// How the language is read, which a test replaces.
pub(crate) struct Source(pub fn(&App) -> Option<String>);

impl Global for Source {}

/// The language of the computer's input source now, such as `ko` while it is
/// 두벌식, as BCP 47 writes it. `None` where tern cannot tell.
///
/// Only macOS tells it. Windows and Linux tell tern of a change of the keyboard
/// layout alone, and a switch to Hangul is none: the input method makes it
/// inside itself. Nothing is lost yet, as tern shows a simulator's screen, and
/// so types into one, only on a Mac.
pub(crate) fn current(cx: &App) -> Option<String> {
    (cx.try_global::<Source>()?.0)(cx)
}

/// Reads the language from the system from now on.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(Source(read));
}

#[cfg(target_os = "macos")]
fn read(cx: &App) -> Option<String> {
    macos::read(cx)
}

#[cfg(not(target_os = "macos"))]
fn read(_: &App) -> Option<String> {
    None
}
