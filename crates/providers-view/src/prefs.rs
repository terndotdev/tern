//! The settings the providers views read and change. The app keeps them in
//! step with its own settings and saves what the views change.

use gpui_kit::{App, Global};
use tern_providers::accounts::order::DisplayOrders;
use tern_providers::claude_switch::Mode;

/// Local order of account cards, independent of provider configuration.
pub struct AccountOrderPrefs {
    pub orders: std::sync::Arc<DisplayOrders>,
    pub save: fn(DisplayOrders, &mut App) -> std::io::Result<()>,
}

impl Global for AccountOrderPrefs {}

/// The Claude account settings as the app last set them, and how to save a
/// change.
#[derive(Clone)]
pub struct Prefs {
    /// Whether tern switches to another Claude account on its own when the
    /// one signed in hits a usage limit.
    pub auto_switch_claude: bool,
    /// How tern chooses the Claude account to switch to, and when it
    /// switches on its own.
    pub claude_switch_mode: Mode,
    /// Whether tern goes back to the first Claude account in the user's
    /// order once its limit resets.
    pub claude_return_to_higher: bool,
    /// Saves a change to `auto_switch_claude`.
    pub save_auto_switch_claude: fn(bool, &mut App),
    /// Saves a change to `claude_switch_mode`.
    pub save_claude_switch_mode: fn(Mode, &mut App),
    /// Saves a change to `claude_return_to_higher`.
    pub save_claude_return_to_higher: fn(bool, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}

pub fn set_auto_switch_claude(on: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_auto_switch_claude;
    save(on, cx);
}

pub fn set_claude_switch_mode(mode: Mode, cx: &mut App) {
    let save = cx.global::<Prefs>().save_claude_switch_mode;
    save(mode, cx);
}

pub fn set_claude_return_to_higher(on: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_claude_return_to_higher;
    save(on, cx);
}
