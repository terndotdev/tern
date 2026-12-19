//! The setting the Git views read and change. The app keeps it in step with
//! its own settings and saves what the views change.

use gpui_kit::{App, Global};

/// The Git settings as the app last set them, and how to save a change.
#[derive(Clone)]
pub struct Prefs {
    /// The `git` CLI the user pointed tern at, tried before tern looks for
    /// one itself.
    pub git_cli: Option<String>,
    /// Saves a change to `git_cli`.
    pub save_git_cli: fn(Option<String>, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}

pub fn set_git_cli(path: Option<String>, cx: &mut App) {
    let save = cx.global::<Prefs>().save_git_cli;
    save(path, cx);
}
