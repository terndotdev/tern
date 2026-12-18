//! The Color themes settings section, which `tern-themes-view` draws, over
//! the theme library the prefs keep.

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::ThemeMode;
use gpui_kit::{App, AppContext as _, Context, Entity, EntityId, Subscription};
use tern_themes_view::library::{Change, Error, Library};
use tern_themes_view::{Host, ThemesView};
use tern_ui::theme::custom::Palette;

use crate::prefs::{self, Prefs, themes};

#[cfg(test)]
pub(super) use tern_themes_view::every_language;
pub(super) use tern_themes_view::text;

/// The section over the prefs.
pub(super) fn view(cx: &mut App) -> Entity<ThemesView> {
    cx.new(|cx| ThemesView::new(Rc::new(PrefsHost), cx))
}

/// The section's way to the prefs.
struct PrefsHost;

impl Host for PrefsHost {
    fn library(&self, cx: &App) -> Arc<Library> {
        prefs::get(cx).themes
    }

    fn update(&self, change: Change<'_>, cx: &mut App) -> Result<(), Error> {
        themes::update(cx, change)
    }

    fn preview_in_use(&self, owner: EntityId, cx: &App) -> bool {
        themes::preview_in_use(owner, cx)
    }

    fn preview(&self, owner: EntityId, mode: ThemeMode, palette: Palette, cx: &mut App) {
        themes::preview(owner, mode, palette, cx);
    }

    fn clear_preview(&self, owner: EntityId, cx: &mut App) {
        themes::clear_preview(owner, cx);
    }

    fn observe(&self, cx: &mut Context<ThemesView>) -> Subscription {
        cx.observe_global::<Prefs>(|_, cx| cx.notify())
    }
}
