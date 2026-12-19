//! The chips in the composer's text: an attachment's, as upstream's
//! `ImageChipButton` and `FileChip`, and a file mention's, what draws them in
//! the text field, and the text with its chips in place.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::input::{InlineToken, InlineTokenContext, InputContent, InputToken};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::attachments::format_size;
use tern_composer::composer_attachments::{ComposerAttachments, Kind, State};
use tern_composer::composer_menu;
use tern_core::label_text::composed;
use tern_l10n::Locale;
use tern_ui::look::{Lucide, Spinner};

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
        }) => img(preview.clone())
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
    let attachments = tern_composer::composer_attachments::chip_links(&text)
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
