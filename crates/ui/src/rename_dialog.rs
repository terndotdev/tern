//! A dialog that asks for the title of something, as the menus and the rename
//! key open it. What the title is of, and where it is kept, is the caller's.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogDescription, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::*;
use gpui_kit::*;

use crate::surfaces;

/// What the dialog says.
pub struct Words {
    pub heading: &'static str,
    /// What a title has to be, over the field.
    pub help: Option<&'static str>,
    pub save: &'static str,
    pub cancel: &'static str,
    /// What shows in the field once it is empty.
    pub placeholder: SharedString,
}

/// Asks for a new title, with `title` selected, and passes what the user saves
/// to `save`, which answers whether the dialog closes. After a `false` it stays
/// with what was typed, and the caller says what is wrong with it.
///
/// `closes_outside` lets a press beside the dialog, or on its ×, put it away.
pub fn open(
    words: Words,
    title: SharedString,
    closes_outside: bool,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut Window, &mut App) -> bool + 'static,
) {
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(title)
            .placeholder(words.placeholder)
    });
    let focus = Cell::new(true);
    let save = Rc::new(save);
    // Return can open the dialog, by the rename key or in a menu, and also saves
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
        let field = v_flex()
            .gap_2()
            .capture_key_up({
                let held = held.clone();
                move |_, _, _| held.set(false)
            })
            .children(words.help.map(|help| DialogDescription::new().child(help)))
            .child(Input::new(&input));
        let held = held.clone();
        let (input, save) = (input.clone(), save.clone());
        let confirm = move |window: &mut Window, cx: &mut App| {
            let value = input.read(cx).value();
            if save(&value, window, cx) {
                window.close_dialog(cx);
            }
        };
        let on_button = confirm.clone();
        surfaces::dialog(dialog, words.heading, field, cx)
            .close_button(closes_outside)
            .overlay_closable(closes_outside)
            // A plain dialog draws no buttons of its own, but Enter confirms it.
            .on_ok(move |_, window, cx| {
                if !held.get() {
                    confirm(window, cx);
                }
                false
            })
            .footer(
                DialogFooter::new()
                    .child(surfaces::dialog_cancel(words.cancel))
                    .child(
                        Button::new("rename")
                            .primary()
                            .label(words.save)
                            .on_click(move |_, window, cx| on_button(window, cx)),
                    ),
            )
    });
}

#[cfg(test)]
mod tests;
