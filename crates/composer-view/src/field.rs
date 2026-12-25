//! The composer's text field: how it is made, how it draws its chips and
//! web links, its right-click menu, Markdown newlines, and the keys that take
//! or put away the suggested prompt.

use std::ops::Range;

use gpui_kit::component::input::{self, Enter, TextDecoration, Textarea, TextareaState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::markdown;
use tern_l10n::Locale;
use tern_ui::look;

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
) -> (Textarea, Option<AnyElement>) {
    let draft = field.read(cx).value();
    let blocks: Vec<_> = markdown::blocks(&draft).collect();
    let mut decorations = links::decorations(&draft, cx.theme().link);
    let selection = field.read(cx).selected_range();
    for block in &blocks {
        decorate_block(
            block,
            &selection,
            &mut decorations,
            cx.theme().muted_foreground,
        );
    }
    // The textarea shapes all rows in one font. Use its own layout so
    // hit testing, soft wraps and the IME follow the displayed glyphs.
    let mono = blocks.iter().any(|block| block.backticks.is_some());
    field.update(cx, |field, cx| field.set_decorations(decorations, cx));
    let background = code_background(field, blocks);
    let shown = field.clone();
    let textarea = Textarea::new(field)
        .appearance(false)
        .when(mono, |text| {
            text.font_family(cx.theme().mono_font_family.clone())
        })
        .token(chips::token_renderer(attachments, locale))
        .on_paste(intake::paste_handler(cx.weak_entity()))
        .context_menu(move |menu, _, cx| {
            let selected = !shown.read(cx).selected_range().is_empty();
            context_menu(menu, selected, cx)
        });
    (textarea, background)
}

// At either outer edge the caret is still outside the marker. One more
// arrow key reveals the whole run without skipping a source position.
fn editing(ticks: &Range<usize>, selection: &Range<usize>) -> bool {
    selection.start < ticks.end && ticks.start < selection.end
}

/// Keep the Markdown in the native editing buffer, including its undo
/// history and clipboard. Reveal a delimiter as soon as the caret enters
/// it or a selection touches it so every source character can be edited.
fn decorate_block(
    block: &markdown::Block,
    selection: &Range<usize>,
    decorations: &mut Vec<TextDecoration>,
    label: Hsla,
) {
    let Some(pair) = &block.backticks else { return };
    for (ticks, show) in [
        (&pair.open, editing(&pair.open, selection)),
        (&pair.close, pair.editing_close(selection)),
    ] {
        if show {
            continue;
        }
        decorations.push(TextDecoration::new(
            ticks.clone(),
            HighlightStyle {
                fade_out: Some(1.),
                ..Default::default()
            },
        ));
    }
    let info = pair.open.end..block.opening_end;
    if !info.is_empty() {
        decorations.push(TextDecoration::new(
            info,
            HighlightStyle {
                color: Some(label),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            },
        ));
    }
}

/// Paint behind the textarea after it has laid out this frame. Its visible
/// row bounds include soft wraps and empty lines and move with the scroll.
fn code_background(
    field: &Entity<TextareaState>,
    blocks: Vec<markdown::Block>,
) -> Option<AnyElement> {
    if blocks.is_empty() {
        return None;
    }
    let field = field.clone();
    Some(
        canvas(
            |_, _, _| (),
            move |viewport, _, window, cx| {
                let field = field.read(cx);
                let selection = field.selected_range();
                // The composer itself is close to the chat code surface.
                let tint = if cx.theme().is_dark() { 0.10 } else { 0.045 };
                let fill_color = look::code_surface(cx).blend(cx.theme().foreground.opacity(tint));
                for block in &blocks {
                    let Some(bounds) = code_bounds(field, &block.range, viewport) else {
                        continue;
                    };
                    window.paint_quad(
                        fill(bounds, fill_color)
                            .corner_radii(px(look::RADIUS_LG))
                            .border_widths(px(1.))
                            .border_color(look::code_border(cx)),
                    );
                    // The small code glyph occupies the first three hidden
                    // ticks, even on a block with no language.
                    if let Some(pair) = &block.backticks
                        && !editing(&pair.open, &selection)
                        && let Some(slot) =
                            field.range_to_bounds(&(pair.open.start..pair.open.start + 3))
                        && bounds.contains(&slot.center())
                    {
                        let side = px(14.).min(slot.size.height).min(slot.size.width);
                        let _ = window.paint_svg(
                            Bounds::centered_at(slot.center(), size(side, side)),
                            look::Lucide::CodeXml.path(),
                            None,
                            Default::default(),
                            cx.theme().muted_foreground,
                            cx,
                        );
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element(),
    )
}

/// Clip a block to the visible rows before looking up its ends. Either
/// fence may have scrolled out of the ten-line field.
fn code_bounds(
    field: &TextareaState,
    range: &Range<usize>,
    viewport: Bounds<Pixels>,
) -> Option<Bounds<Pixels>> {
    let visible = field.visible_row_range()?;
    let first = field
        .text()
        .offset_to_point(range.start)
        .row
        .max(visible.start);
    let end = (field.text().offset_to_point(range.end).row + 1).min(visible.end);
    if first >= end {
        return None;
    }
    // The closing marker can have no display row. Keep real empty
    // lines in the body, which still have their own row bounds.
    let last = (first..end).rev().find_map(|row| field.row_bounds(row))?;
    let rows = field.row_bounds(first)?.union(&last);
    let bounds = rows.intersect(&viewport);
    if bounds.is_empty() {
        return None;
    }
    Some(bounds.extend(gpui_kit::Edges {
        left: px(6.),
        right: px(6.),
        ..Default::default()
    }))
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

    use super::{Enter, TextareaState, code_bounds, markdown_newline, new};

    #[gpui_kit::test]
    fn background_covers_the_empty_line_and_both_fences_only(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let draft = "Before\n```rust\n\n```\nAfter";
        let (field, cx) =
            cx.add_window_view(|window, cx| TextareaState::new(window, cx).auto_grow(2, 10));
        cx.update(|window, cx| {
            field.update(cx, |field, cx| field.set_value(draft, window, cx));
        });
        cx.run_until_parked();
        field.read_with(cx, |field, _| {
            let range = tern_composer::markdown::code_ranges(draft).next().unwrap();
            let bounds = code_bounds(field, &range, field.input_bounds()).unwrap();
            assert_eq!(bounds.top(), field.row_bounds(1).unwrap().top());
            assert_eq!(bounds.bottom(), field.row_bounds(3).unwrap().bottom());
            let middle = field.row_bounds(2).unwrap();
            let clipped = code_bounds(field, &range, middle).unwrap();
            assert_eq!(clipped.top(), middle.top());
            assert_eq!(clipped.bottom(), middle.bottom());
            assert!(code_bounds(field, &range, field.row_bounds(4).unwrap()).is_none());
        });
    }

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
