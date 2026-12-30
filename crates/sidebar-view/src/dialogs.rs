//! The dialogs a thread's and a project's menus open: a new name for either,
//! and the questions before a thread is deleted or a project is removed.
//! The caller sends what the user chose to the server.

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::*;
use tern_ui::rename_dialog::{self, Words};

use crate::text::t;

/// Asks for a thread's new title, with `title` selected, and passes what the
/// user saves to `save`.
pub fn rename_thread(
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut App) + 'static,
) {
    rename(t(cx).rename_thread, title, window, cx, save);
}

/// Asks for a project's new title, as [`rename_thread`] does for a thread's.
pub fn rename_project(
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut App) + 'static,
) {
    rename(t(cx).rename_project, title, window, cx, save);
}

fn rename(
    heading: &'static str,
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut App) + 'static,
) {
    let t = t(cx);
    let words = Words {
        heading,
        help: None,
        save: t.save,
        cancel: t.cancel,
        placeholder: SharedString::default(),
    };
    rename_dialog::open(words, title, true, window, cx, move |title, _, cx| {
        save(title, cx);
        true
    });
}

/// Asks before the thread titled `title` is deleted, and calls `delete` when
/// the user says so.
pub fn delete_thread(
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    delete: impl Fn(&mut App) + 'static,
) {
    let delete = Rc::new(delete);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (delete, t) = (delete.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title(t.delete_thread_title)
            .description((t.delete_thread_body)(&title))
            .ok_text(t.delete)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                delete(cx);
                true
            })
    });
}

/// Asks before the project titled `title` is removed from its server, and
/// calls `remove` when the user says so.
pub fn remove_project(
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    remove: impl Fn(&mut App) + 'static,
) {
    let remove = Rc::new(remove);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (remove, t) = (remove.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title(t.remove_project_title)
            .description((t.remove_project_body)(&title))
            .ok_text(t.remove)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                remove(cx);
                true
            })
    });
}
