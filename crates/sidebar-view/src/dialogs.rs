//! The dialogs a thread's and a project's menus open: a new name for either,
//! and the questions before a thread is deleted or a project is removed.
//! The caller sends what the user chose to the server.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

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

/// Asks for a new title in a dialog, with `title` selected, and passes what
/// the user saves to `save`.
fn rename(
    heading: &'static str,
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut App) + 'static,
) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
    let focus = Cell::new(true);
    let save = Rc::new(save);
    // Return can open the dialog, from the sidebar or its menu, and also saves
    // in it. Held a moment too long it repeats, which must not save the old
    // title and close the dialog again, so it saves only once it was let go.
    let held = window.last_input_was_keyboard() && !window.modifiers().modified();
    let held = Rc::new(Cell::new(held));
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            input.focus_handle(cx).focus(window, cx);
            // Typing replaces the old title, as in other rename fields.
            input.update(cx, |input, cx| input.select_all(window, cx));
        }
        let field = div()
            .capture_key_up({
                let held = held.clone();
                move |_, _, _| held.set(false)
            })
            .child(Input::new(&input));
        let held = held.clone();
        let (input, save) = (input.clone(), save.clone());
        let confirm = move |window: &mut Window, cx: &mut App| {
            let value = input.read(cx).value();
            save(&value, cx);
            window.close_dialog(cx);
        };
        let on_button = confirm.clone();
        tern_ui::surfaces::dialog(dialog, heading, field, cx)
            // A plain dialog draws no buttons of its own, but Enter confirms it.
            .on_ok(move |_, window, cx| {
                if !held.get() {
                    confirm(window, cx);
                }
                false
            })
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t(cx).cancel))
                    .child(
                        Button::new("rename")
                            .primary()
                            .label(t(cx).save)
                            .on_click(move |_, window, cx| on_button(window, cx)),
                    ),
            )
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
