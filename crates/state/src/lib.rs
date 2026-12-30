//! What the window knows, and the one place that changes it: an [`Input`]
//! comes in, and [`State::apply`] takes it (docs/state.md). It uses no GPUI,
//! so a test needs no window.
//!
//! The app is checked a second time with this file as a private module of its
//! own, where rustc finds what nobody uses (docs/ci.md, "The app's second
//! check"). So the paths in here start with `super::`, not `crate::`, and where
//! a lint on a public item fires in only one of the two checks and has to be
//! silenced, that takes `#[allow]`: the other check would leave `#[expect]`
//! unfulfilled.
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::wildcard_enum_match_arm
)]

mod for_window;

use for_window::ForWindow;
use tern_l10n::Locale;

/// What reaches the window and changes what it knows.
pub enum Input {
    /// The language tern shows is another one now.
    Language(Locale),
    /// The person opened a tab in a specific profile. Only that thread's
    /// previous choice is superseded. Tab numbers are unique in the window.
    ProfilePicked {
        tab: u64,
        siblings: Vec<u64>,
    },
    BrowserClosed(u64),
}

/// What the window knows, grouped by how long it lasts.
pub struct State {
    window: ForWindow,
    selected_profiles: std::collections::HashSet<u64>,
}

impl State {
    pub fn new(locale: Locale) -> Self {
        Self {
            window: ForWindow::new(locale),
            selected_profiles: Default::default(),
        }
    }

    /// Takes one input in. Nothing else changes the state.
    pub fn apply(&mut self, input: Input) {
        match input {
            Input::Language(locale) => self.window.speak(locale),
            Input::ProfilePicked { tab, siblings } => {
                for old in siblings {
                    self.selected_profiles.remove(&old);
                }
                self.selected_profiles.insert(tab);
            }
            Input::BrowserClosed(tab) => {
                self.selected_profiles.remove(&tab);
            }
        }
    }

    /// Whether this live tab supplies the profile for its thread's new agent tabs.
    pub fn picked_profile(&self, tab: u64) -> bool {
        self.selected_profiles.contains(&tab)
    }

    /// The language the window was last told to show.
    pub fn locale(&self) -> Locale {
        self.window.locale()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selecting_a_profile_only_affects_its_thread_until_the_tab_closes() {
        let mut state = State::new(Locale::English);
        for (tab, siblings) in [(1, vec![]), (2, vec![]), (3, vec![1])] {
            state.apply(Input::ProfilePicked { tab, siblings });
        }
        assert!(!state.picked_profile(1));
        assert!(state.picked_profile(2));
        assert!(state.picked_profile(3));
        state.apply(Input::BrowserClosed(3));
        assert!(!state.picked_profile(1));
        assert!(!state.picked_profile(3));
        assert!(state.picked_profile(2));
    }

    #[test]
    fn the_window_keeps_its_language_until_another_is_chosen() {
        let mut state = State::new(Locale::Korean);
        assert_eq!(state.locale(), Locale::Korean);
        state.apply(Input::Language(Locale::English));
        assert_eq!(state.locale(), Locale::English);
    }
}
