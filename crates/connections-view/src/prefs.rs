//! The settings the servers views read and change. The app keeps them in
//! step with its own settings and saves what the views change.

use std::collections::BTreeSet;

use gpui_kit::{App, Global};
use tern_connections::node;

/// The server settings as the app last set them, and how to save a change.
#[derive(Clone)]
pub struct Prefs {
    /// The port this Mac's server was saved under by an earlier tern.
    pub local_port: Option<u16>,
    /// The Node the user chose to run tern's server; `None` finds it.
    pub node_path: Option<String>,
    /// Saves a change to `node_path`.
    pub save_node_path: fn(Option<String>, &mut App),
    /// The origins of this Mac's server the user removed.
    pub dismissed_local: BTreeSet<String>,
    /// Saves whether the server at an origin is in `dismissed_local`.
    pub save_local_dismissed: fn(&str, bool, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}

pub fn set_local_dismissed(origin: &str, dismissed: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_local_dismissed;
    save(origin, dismissed, cx);
}

/// Saves the Node path the user typed or chose, by a way that stays
/// ([`node::path_to_save`]).
pub fn set_node_path(path: Option<String>, cx: &mut App) {
    let save = cx.global::<Prefs>().save_node_path;
    save(path.map(node::path_to_save), cx);
}
