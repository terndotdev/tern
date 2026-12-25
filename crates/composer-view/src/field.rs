//! The composer's text field: how it is made, how it draws its chips and
//! web links, its right-click menu, Markdown newlines, and the keys that take
//! or put away the suggested prompt.

use gpui_kit::component::input::{self, Enter, Textarea, TextareaState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::markdown;
use tern_l10n::Locale;

use crate::intake::{self, Preview};
use crate::text::t;
use crate::{chips, links};

/// An empty text field for a composer: two lines tall until the text needs
/// more, up to ten. Enter sends and Shift+Enter adds a line, as in other
/// chat clients.
pub fn new(window: &mut Window, cx: &mut App) -> Entity<TextareaState> {
    let placeholder = t(cx).composer_placeholder;
    cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(2, 10)
            .submit_on_enter(true)
            .placeholder(placeholder)
    })
}

/// `field` as the composer's card shows it: with the chips of `attachments`,
/// its web links in the color the conversation gives a link, and what is
/// pasted attached to the view when it is a file or an image.
pub(crate) fn render<V: intake::Host>(
    field: &Entity<TextareaState>,
    attachments: &ComposerAttachments<Preview>,
    locale: Locale,
    cx: &mut Context<V>,
) -> Textarea {
    let link_color = cx.theme().link;
    field.update(cx, |field, cx| {
        let decorations = links::decorations(&field.value(), link_color);
        field.set_decorations(decorations, cx);
    });
    let shown = field.clone();
    Textarea::new(field)
        .appearance(false)
        .token(chips::token_renderer(attachments, locale))
        .on_paste(intake::paste_handler(cx.weak_entity()))
        .context_menu(move |menu, _, cx| {
            let selected = !shown.read(cx).selected_range().is_empty();
            context_menu(menu, selected, cx)
        })
}

/// The text's right-click menu, in tern's language. The text is plain
/// already, so Paste pastes plain text.
fn context_menu(menu: NativeMenu, selected: bool, cx: &App) -> NativeMenu {
    let t = t(cx);
    menu.menu_with_disabled(t.cut, !selected, Box::new(input::Cut))
        .menu_with_disabled(t.copy, !selected, Box::new(input::Copy))
        .menu(t.paste, Box::new(input::Paste))
        .separator()
        .menu(t.select_all, Box::new(input::SelectAll))
}

/// Handles a Markdown newline as one undoable textarea edit. Leaves both
/// send gestures and ordinary newlines to the field.
pub(crate) fn markdown_newline(
    field: &Entity<TextareaState>,
    action: &Enter,
    lists: bool,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    if !action.shift || action.secondary {
        return false;
    }
    field.update(cx, |field, cx| {
        if !field.is_editable() || field.marked_text_range(window, cx).is_some() {
            return false;
        }
        let Some(edit) = markdown::at_newline(&field.value(), field.selected_range(), lists) else {
            return false;
        };
        // The input records one undo step and restores the original caret.
        let text = field.text();
        let range = text.offset_to_offset_utf16(edit.range.start)
            ..text.offset_to_offset_utf16(edit.range.end);
        field.replace_text_in_range(Some(range), &edit.replacement, window, cx);
        if field.cursor() != edit.caret {
            field.set_selected_range(edit.caret..edit.caret, cx);
        }
        true
    })
}

/// What a key does to the suggested prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SuggestionKey {
    /// Right Arrow puts it in the text field.
    Take,
    /// Escape puts it away.
    Dismiss,
}

impl SuggestionKey {
    /// What `keystroke` does to the suggested prompt, if anything. Tab stays
    /// for moving focus.
    pub(crate) fn of(keystroke: &Keystroke) -> Option<Self> {
        if keystroke.modifiers.modified() {
            return None;
        }
        match keystroke.key.as_str() {
            "right" => Some(Self::Take),
            "escape" => Some(Self::Dismiss),
            _ => None,
        }
    }
}

/// Puts the suggested prompt `text` in `field`, with the caret at its end.
pub(crate) fn take_suggestion(
    field: &Entity<TextareaState>,
    text: String,
    window: &mut Window,
    cx: &mut App,
) {
    let end = text.len();
    field.update(cx, |field, cx| {
        field.set_value(text, window, cx);
        field.set_selected_range(end..end, cx);
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::{EntityInputHandler as _, TestAppContext};

    use super::{Enter, markdown_newline, new};

    #[gpui_kit::test]
    fn markdown_newline_leaves_ime_preedit_to_the_textarea(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        cx.add_empty_window().update(|window, cx| {
            let field = new(window, cx);
            field.update(cx, |field, cx| {
                field.set_value("```", window, cx);
                field.set_selected_range(3..3, cx);
                field.replace_and_mark_text_in_range(None, "한", Some(1..1), window, cx);
            });
            let action = Enter {
                shift: true,
                secondary: false,
            };
            assert!(!markdown_newline(&field, &action, true, window, cx));
            field.update(cx, |field, cx| {
                assert_eq!(field.value(), "```한");
                assert_eq!(field.marked_text_range(window, cx), Some(3..4));
            });
        });
    }
}
