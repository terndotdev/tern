//! The chips in the composer's text: an attachment's, as upstream's
//! `ImageChipButton` and `FileChip`, and a file mention's, what draws them in
//! the text field, the text with its chips in place, and what puts one in the
//! text or takes it out.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{
    InlineToken, InlineTokenContext, InputContent, InputToken, TextareaState,
};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::attachments::format_size;
use tern_composer::composer_attachments::{ComposerAttachments, Kind, State, chip_links};
use tern_composer::composer_menu;
use tern_core::label_text::composed;
use tern_l10n::Locale;
use tern_ui::look::{Lucide, Spinner};
use tern_ui::pictures::cover;

use crate::intake::Preview;

/// What a chip in the text shows of its attachment.
#[derive(Clone)]
pub struct ChipView {
    pub name: SharedString,
    pub size: Option<SharedString>,
    pub preview: Option<Preview>,
    pub kind: Kind,
    pub preparing: bool,
}

/// An attachment's chip in the text, as upstream's `ImageChipButton` and
/// `FileChip`: a preview or icon the height of the text, the name, and the
/// size in smaller type, all in the chip's accent with no fill. Upstream's
/// image and file accent (`oklch(0.62 0.136 237)`) has no tern theme color;
/// `link`, tern's blue, stands in for it.
pub fn attachment_chip(
    token: &InlineTokenContext,
    view: Option<&ChipView>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let icon = |kind| match kind {
        Kind::Image => Lucide::Image,
        Kind::File => Lucide::File,
    };
    let lead = match view {
        Some(view) if view.preparing => Spinner::new()
            .xsmall()
            .color(theme.muted_foreground)
            .into_any_element(),
        Some(ChipView {
            preview: Some(preview),
            ..
        }) => img(cover(
            preview,
            size(token.line_height(), token.line_height()),
        ))
        .flex_none()
        .size(rems(0.8125))
        .rounded_sm()
        .object_fit(ObjectFit::Cover)
        .into_any_element(),
        Some(view) => Icon::new(icon(view.kind))
            .size(rems(0.8125))
            .flex_none()
            .into_any_element(),
        None => Icon::new(Lucide::Image)
            .size(rems(0.8125))
            .flex_none()
            .into_any_element(),
    };
    let name = view
        .map(|view| view.name.clone())
        .unwrap_or_else(|| token.token().label().clone());
    let name = SharedString::from(composed(&name).into_owned());
    h_flex()
        .id("attachment-chip")
        .gap(rems(0.17))
        .h(token.line_height())
        .max_w(token.available_width())
        .rounded_sm()
        .font_medium()
        .text_color(if view.is_some() {
            theme.link
        } else {
            theme.muted_foreground
        })
        .when(token.is_selected(), |this| this.bg(theme.selection))
        .child(lead)
        .child(div().min_w_0().max_w(px(288.)).truncate().child(name))
        .children(
            view.and_then(|view| view.size.clone())
                .map(|size| div().flex_none().text_size(rems(0.625)).child(size)),
        )
}

/// `text` for the composer, with its file mentions and attachments as
/// chips.
pub fn with_mention_chips(text: String) -> InputContent {
    let mentions = composer_menu::file_mentions(&text)
        .into_iter()
        .map(|mention| {
            let label = composer_menu::file_label(&mention.path);
            (mention.range, mention.path, label)
        });
    let attachments = chip_links(&text)
        .into_iter()
        .map(|chip| (chip.range, chip.context_id, chip.label));
    let mut tokens: Vec<_> = mentions.chain(attachments).collect();
    tokens.sort_by_key(|(range, _, _)| range.start);
    let mut content = InputContent::new(text.clone());
    for (range, id, label) in tokens {
        let token = InlineToken::new(id, text[range.clone()].to_owned()).with_label(label);
        match content.clone().with_token(range, token) {
            Ok(next) => content = next,
            Err(_) => continue,
        }
    }
    content
}

/// A file mention in the composer: a chip with the file's icon and name.
pub fn mention_chip(
    token: &gpui_kit::component::input::InlineTokenContext,
    _: &mut Window,
    _: &mut App,
) -> impl IntoElement + use<> {
    InputToken::new(token).icon(Icon::new(Lucide::File))
}

/// Draws a token of the composer's text: the chip of one of `attachments`,
/// with its size in `locale`, or a file mention.
pub fn token_renderer(
    attachments: &ComposerAttachments<Preview>,
    locale: Locale,
) -> impl Fn(&InlineTokenContext, &mut Window, &mut App) -> AnyElement + 'static {
    let chips: Rc<HashMap<String, ChipView>> = Rc::new(
        attachments
            .items()
            .iter()
            .map(|staged| {
                let view = ChipView {
                    name: staged.name.clone().into(),
                    size: staged
                        .size_bytes()
                        .map(|bytes| format_size(bytes, locale).into()),
                    preview: staged.preview.clone(),
                    kind: staged.kind,
                    preparing: staged.state == State::Preparing,
                };
                (staged.context_id(), view)
            })
            .collect(),
    );
    move |token, window, cx| {
        if tern_protocol::context_links::contains(token.token().text()) {
            attachment_chip(token, chips.get(token.token().id().as_ref()), cx).into_any_element()
        } else {
            mention_chip(token, window, cx).into_any_element()
        }
    }
}

/// Puts `token` in the place of `range`, with the caret after the space that
/// follows it, which it gets where the text has none.
pub(crate) fn put(
    field: &mut TextareaState,
    range: Range<usize>,
    token: InlineToken,
    window: &mut Window,
    cx: &mut Context<TextareaState>,
) {
    let spaced = field.value()[range.end..].starts_with(' ');
    let end = range.start + token.text().len();
    if field
        .replace_range_with_token(range, token, window, cx)
        .is_err()
    {
        return;
    }
    if spaced {
        field.set_selected_range(end + 1..end + 1, cx);
    } else {
        field.set_selected_range(end..end, cx);
        field.insert(" ", window, cx);
    }
}

/// Puts `chips` at the caret of `field`, each spaced from the words around
/// it.
pub(crate) fn insert(
    field: &Entity<TextareaState>,
    chips: Vec<InlineToken>,
    window: &mut Window,
    cx: &mut App,
) {
    if chips.is_empty() {
        return;
    }
    field.update(cx, |field, cx| {
        for chip in chips {
            let start = field.selected_range().start;
            let text = field.value();
            if !text[..start].is_empty() && !text[..start].ends_with(char::is_whitespace) {
                field.replace(" ", window, cx);
            }
            put(field, field.selected_range(), chip, window, cx);
        }
    });
}

/// Puts `text`, which comes back from a message that did not go, in the place of `at`. The
/// caret, the selection and what the user can undo stay, unless it takes the place of all.
pub(crate) fn bring_back(
    field: &Entity<TextareaState>,
    at: Range<usize>,
    text: String,
    window: &mut Window,
    cx: &mut App,
) {
    field.update(cx, |field, cx| {
        let back = with_mention_chips(text);
        if at == (0..field.value().len()) {
            field.set_value(back, window, cx);
            return;
        }
        let start = at.start;
        // All that is there goes after it then, so the caret does too.
        let is_above = at == (0..0);
        let (selected, reversed) = (field.selected_range(), field.is_selection_reversed());
        field.set_selected_range(at, cx);
        field.insert(back.text().clone(), window, cx);
        let chips = back.tokens().iter();
        let content = chips.fold(field.content(), |content, chip| {
            let range = start + chip.range().start..start + chip.range().end;
            let with_chip = content.clone().with_token(range, chip.token().clone());
            with_chip.unwrap_or(content)
        });
        // Nothing is composed and the caret is after them all, so the field takes them. One
        // that it did not take would show as the link that it is.
        let _ = field.set_tokens(content, cx);
        let moved = |offset| {
            if offset > start || is_above {
                offset + back.text().len()
            } else {
                offset
            }
        };
        let selected = moved(selected.start)..moved(selected.end);
        field.set_selected_range_with_direction(selected, reversed, cx);
    });
}

/// Takes the chips of the attachment `context_id` out of `field`, with a
/// space beside each.
pub(crate) fn remove(
    field: &Entity<TextareaState>,
    context_id: &str,
    window: &mut Window,
    cx: &mut App,
) {
    field.update(cx, |field, cx| {
        let text = field.value().to_string();
        let ranges: Vec<Range<usize>> = chip_links(&text)
            .into_iter()
            .filter(|chip| chip.context_id == context_id)
            .map(|chip| chip.range)
            .collect();
        for mut range in ranges.into_iter().rev() {
            if text[range.end..].starts_with(' ') {
                range.end += 1;
            } else if text[..range.start].ends_with(' ') {
                range.start -= 1;
            }
            field.set_selected_range(range, cx);
            field.replace("", window, cx);
        }
    });
}

/// The chip that mentions the project's file at `path`, sent as a link.
pub(crate) fn file_token(path: &str) -> InlineToken {
    InlineToken::new(path.to_owned(), composer_menu::file_link(path))
        .with_label(composer_menu::file_label(path))
}

/// Puts a mention of the project's file at `path` at the end of `field`, as
/// upstream's "Add to chat" in its file tree does, with the caret after it.
pub fn mention_file(field: &Entity<TextareaState>, path: &str, window: &mut Window, cx: &mut App) {
    field.update(cx, |field, cx| {
        let end = field.value().len();
        field.set_selected_range(end..end, cx);
    });
    insert(field, vec![file_token(path)], window, cx);
}
