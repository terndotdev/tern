//! The composer's text field: how it is made, how it draws its chips and
//! web links, its right-click menu, Markdown newlines, and the keys that take
//! or put away the suggested prompt.

use std::ops::Range;

use gpui_kit::component::input::{self, Enter, TextDecoration, Textarea, TextareaState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::markdown;
use tern_l10n::Locale;
use tern_ui::look;

use crate::composer::Composer;
use crate::intake::{self, Preview};
use crate::text::t;
use crate::{chips, links};

/// An empty text field for a composer: two lines tall until the text needs
/// more, up to ten. Enter sends and Shift+Enter adds a line, as in other
/// chat clients.
pub(crate) fn new(window: &mut Window, cx: &mut App) -> Entity<TextareaState> {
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
/// pasted attached when it is a file or an image.
pub(crate) fn render(
    field: &Entity<TextareaState>,
    attachments: &ComposerAttachments<Preview>,
    locale: Locale,
    cx: &mut Context<Composer>,
) -> (Textarea, Option<AnyElement>) {
    let draft = field.read(cx).value();
    let blocks: Vec<_> = markdown::blocks(&draft).collect();
    let mut decorations = links::decorations(&draft, cx.theme().link);
    let selection = field.read(cx).selected_range();
    let mut fonts = Vec::new();
    let mut hidden = Vec::new();
    let mut collapsed = Vec::new();
    let mut surfaces = Vec::with_capacity(blocks.len());
    let mut padding = Vec::new();
    let spacing = cx.theme().spacing_tokens();
    let text = field.read(cx).text();
    for (index, block) in blocks.iter().enumerate() {
        let icon = decorate_block(
            &draft,
            block,
            &mut collapsed,
            &selection,
            &mut decorations,
            cx.theme().muted_foreground,
        );
        // Three transparent ticks leave a four-pixel optical gap in the UI
        // font. Add 4.5 logical pixels when showing a language.
        let label_inset = if icon.is_some()
            && block
                .backticks
                .as_ref()
                .is_some_and(|pair| !draft[pair.open.end..block.opening_end].trim().is_empty())
        {
            px(4.5)
        } else {
            px(0.)
        };
        surfaces.push(CodeSurface {
            range: block.range.clone(),
            icon,
            label_inset,
        });
        let header = text.offset_to_point(block.range.start).row;
        let end = text.offset_to_point(block.range.end).row;
        let mut last = end;
        if let Some(pair) = &block.backticks {
            if !pair.body_rows.is_empty() {
                fonts.push((pair.body_rows.clone(), cx.theme().mono_font_family.clone()));
            }
            if !pair.editing_close(&selection) {
                hidden.push(last);
                last -= 1;
            }
        }
        // Each block owns the gap above it. Add a gap below only if
        // ordinary text follows, so adjacent blocks share one gap.
        let next_block = blocks
            .get(index + 1)
            .is_some_and(|next| text.offset_to_point(next.range.start).row == end + 1);
        let top = if header == 0 {
            spacing.sm
        } else {
            spacing.sm * 2.
        };
        let bottom = if next_block || block.range.end == draft.len() {
            spacing.sm
        } else {
            spacing.sm * 2.
        };
        // The surface already reaches half a medium inset beyond the text.
        let side = spacing.md.half();
        let edges = |top, bottom| gpui_kit::Edges {
            top,
            bottom,
            left: side,
            right: side,
        };
        let mut head = edges(
            top,
            if last > header {
                spacing.xs + spacing.xxs
            } else {
                bottom
            },
        );
        head.left += label_inset;
        padding.push((header..header + 1, head));
        if last > header {
            padding.push((header + 1..last + 1, edges(px(0.), bottom)));
        }
    }
    field.update(cx, |field, cx| {
        field.set_line_layout(fonts, padding, hidden, cx);
        field.set_collapsed_ranges(collapsed, cx);
        field.set_decorations(decorations, cx);
    });
    let background = code_background(field, surfaces);
    let shown = field.clone();
    let textarea = Textarea::new(field)
        .appearance(false)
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
    draft: &str,
    block: &markdown::Block,
    collapsed: &mut Vec<Range<usize>>,
    selection: &Range<usize>,
    decorations: &mut Vec<TextDecoration>,
    label: Hsla,
) -> Option<Range<usize>> {
    let pair = block.backticks.as_ref()?;
    // Reserve exactly three ticks for the icon. The extra ticks and the
    // separator before the language reappear together when edited.
    let info = &draft[pair.open.end..block.opening_end];
    let label_start = block.opening_end - info.trim_start_matches([' ', '\t']).len();
    let show_open = editing(&(pair.open.start..label_start), selection);
    let slot = pair.open.start..pair.open.start + 3;
    if !show_open && slot.end < label_start {
        collapsed.push(slot.end..label_start);
    }
    for (ticks, show) in [
        (&pair.open, show_open),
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
    let info = label_start..block.opening_end;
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
    (!show_open).then_some(slot)
}

struct CodeSurface {
    range: Range<usize>,
    icon: Option<Range<usize>>,
    label_inset: Pixels,
}

/// Paint behind the textarea after it has laid out this frame. Its visible
/// row bounds include soft wraps and empty lines and move with the scroll.
fn code_background(field: &Entity<TextareaState>, blocks: Vec<CodeSurface>) -> Option<AnyElement> {
    if blocks.is_empty() {
        return None;
    }
    let field = field.clone();
    Some(
        canvas(
            |_, _, _| (),
            move |viewport, _, window, cx| {
                let field = field.read(cx);
                // The composer itself is close to the chat code surface.
                let tint = if cx.theme().is_dark() { 0.10 } else { 0.045 };
                let fill_color = look::code_surface(cx).blend(cx.theme().foreground.opacity(tint));
                let spacing = cx.theme().spacing_tokens();
                for block in &blocks {
                    let Some(bounds) =
                        code_bounds(field, &block.range, viewport, spacing.sm, spacing.md.half())
                    else {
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
                    if let Some(icon) = &block.icon
                        && let Some(slot) = field.range_to_bounds(icon)
                        && bounds.contains(&slot.center())
                    {
                        // The label inset moves the text, not the icon.
                        let side = px(12.).min(slot.size.height).min(slot.size.width);
                        let center = slot.center() - point(px(2.) + block.label_inset, px(0.));
                        let _ = window.paint_svg(
                            Bounds::centered_at(center, size(side, side)),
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
    vertical: Pixels,
    side: Pixels,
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
    let bounds = rows
        .extend(gpui_kit::Edges {
            top: vertical,
            bottom: vertical,
            ..Default::default()
        })
        .intersect(&viewport);
    if bounds.is_empty() {
        return None;
    }
    Some(bounds.extend(gpui_kit::Edges {
        left: side,
        right: side,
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
    use gpui_kit::{EntityInputHandler as _, TestAppContext, px};

    use super::{Enter, TextareaState, code_bounds, markdown_newline, new};

    #[gpui_kit::test]
    fn background_covers_the_empty_line_and_both_fences_only(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let draft = "Before\n```rust\n\n```\nAfter";
        let (field, cx) =
            cx.add_window_view(|window, cx| TextareaState::new(window, cx).auto_grow(2, 10));
        cx.update(|window, cx| {
            field.update(cx, |field, cx| {
                field.set_value(draft, window, cx);
                let edges = gpui_kit::Edges {
                    top: px(16.),
                    bottom: px(16.),
                    ..Default::default()
                };
                field.set_line_layout(vec![], vec![(1..4, edges)], vec![], cx);
            });
        });
        cx.run_until_parked();
        field.read_with(cx, |field, _| {
            let range = tern_composer::markdown::code_ranges(draft).next().unwrap();
            let surface = |viewport| code_bounds(field, &range, viewport, px(8.), px(6.));
            let bounds = surface(field.input_bounds()).unwrap();
            assert_eq!(bounds.top(), field.row_bounds(1).unwrap().top() - px(8.));
            assert_eq!(
                bounds.bottom(),
                field.row_bounds(3).unwrap().bottom() + px(8.)
            );
            let middle = field.row_bounds(2).unwrap();
            let clipped = surface(middle).unwrap();
            assert_eq!(clipped.top(), middle.top());
            assert_eq!(clipped.bottom(), middle.bottom());
            assert!(surface(field.row_bounds(4).unwrap()).is_none());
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
