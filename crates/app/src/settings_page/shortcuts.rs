//! The keyboard shortcuts settings section, which `tern-shortcuts-view`
//! draws, over the commands the key map binds and the prefs.

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, FocusHandle, Subscription, Window};
use tern_l10n::Locale;
use tern_shortcuts_view::keybindings::{Command, Group, Overrides};
use tern_shortcuts_view::{Host, ShortcutsView};

use crate::keymap::{self, SHORTCUTS};
use crate::prefs::{self, Prefs};

/// The section over the key map, recording keys with the page's `focus`.
pub(super) fn view(focus: FocusHandle, window: &mut Window, cx: &mut App) -> Entity<ShortcutsView> {
    cx.new(|cx| ShortcutsView::new(Rc::new(KeymapHost), focus, window, cx))
}

/// The section's way to the key map and the prefs.
struct KeymapHost;

impl Host for KeymapHost {
    fn commands(&self) -> &'static [Command] {
        keymap::commands()
    }

    fn group(&self, index: usize) -> Group {
        SHORTCUTS[index].group
    }

    fn group_title(&self, group: Group, locale: Locale) -> &'static str {
        let t = crate::l10n::strings(locale);
        match group {
            Group::General => t.shortcut_group_general,
            Group::Threads => t.shortcut_group_threads,
            Group::Composer => tern_composer_view::text::text(locale).shortcut_group_composer,
            Group::View => t.shortcut_group_view,
            Group::Terminal => tern_terminal_view::text::text(locale).shortcut_group_terminal,
        }
    }

    fn label(&self, index: usize, locale: Locale) -> String {
        SHORTCUTS[index].label(locale)
    }

    fn overrides(&self, cx: &App) -> Overrides {
        prefs::get(cx).keybindings
    }

    fn set(&self, overrides: Overrides, cx: &mut App) {
        keymap::set(overrides, cx);
    }

    fn observe(&self, cx: &mut Context<ShortcutsView>) -> Subscription {
        cx.observe_global::<Prefs>(|_, cx| cx.notify())
    }
}
