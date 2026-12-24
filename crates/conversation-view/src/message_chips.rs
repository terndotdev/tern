//! The chips in a sent message's text, as upstream's `ImageChipButton`,
//! `FileChip` and `ThreadContextChip`
//! (`upstream/apps/web/src/components/contextChipParts.tsx` and
//! `ThreadContextChip.tsx`): a preview or icon the height of the text, the
//! name, and an attachment's size in smaller type, all in the chip's accent
//! with no fill. They sit in the text's lines, where a text view lays them
//! out as one piece each.
//!
//! A message's text goes to the text view as Markdown with its words
//! escaped (`tern_conversation::message_context::markdown`), so it shows as
//! typed, and each chip as a link to `tern-chip:<n>`, which [`MessageChips`]
//! draws as the `n`th of its chips.

use std::sync::Arc;

use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast,
};
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::look::Lucide;
use tern_ui::pictures::cover;

/// The name the chips parse under.
const NAME: &str = "tern-message-chip";

/// What a chip shows.
#[derive(Clone)]
pub enum ChipLook {
    /// An image the message carries, with its preview once loaded.
    Image {
        name: SharedString,
        size: SharedString,
        preview: Option<Arc<Image>>,
    },
    /// A file the message carries.
    File {
        name: SharedString,
        size: SharedString,
    },
    /// A thread the agent reads as reference.
    Thread { title: SharedString },
    /// A file the message mentions, on a fill as the message has always
    /// shown it.
    Mention { name: SharedString },
}

impl ChipLook {
    /// What the chip stands for as text, which a copy of the message takes.
    fn text(&self) -> &SharedString {
        match self {
            Self::Image { name, .. } | Self::File { name, .. } | Self::Mention { name } => name,
            Self::Thread { title } => title,
        }
    }
}

/// What a click on the `n`th chip does.
pub type OnChip = Arc<dyn Fn(usize, &mut Window, &mut App) + Send + Sync>;

/// Draws the chips of one message's text.
pub struct MessageChips {
    /// The message, which names its chips' elements.
    message: SharedString,
    chips: Arc<[ChipLook]>,
    /// For each chip, whether a click opens what it stands for.
    clickable: Arc<[bool]>,
    on_click: OnChip,
}

impl MessageChips {
    pub fn new(
        message: SharedString,
        chips: Arc<[ChipLook]>,
        clickable: Arc<[bool]>,
        on_click: OnChip,
    ) -> Self {
        Self {
            message,
            chips,
            clickable,
            on_click,
        }
    }
}

/// The Markdown the `n`th chip goes in the text as, with `label` as what
/// a copy of the text takes for it.
pub fn chip_link(index: usize, label: &str) -> String {
    format!(
        "[{}](tern-chip:{index})",
        tern_conversation::message_context::escape(label, false)
    )
}

impl MarkdownPlugin for MessageChips {
    fn name(&self) -> &str {
        NAME
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Link(link) = node else {
            return None;
        };
        let index: usize = link.url.strip_prefix("tern-chip:")?.parse().ok()?;
        let label: String = link
            .children
            .iter()
            .filter_map(|child| match child {
                markdown_ast::Node::Text(text) => Some(text.value.as_str()),
                _ => None,
            })
            .collect();
        Some(MarkdownNode::new(NAME, index).text(label))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let index = *node.data::<usize>()?;
        let look = self.chips.get(index)?;
        let clickable = self.clickable.get(index).copied().unwrap_or(false);
        let line = context.line_height();
        let font = context.font_size();
        let id = SharedString::from(format!("chip-{}-{index}", self.message));
        let element = chip(id, look, font, line, cx).when(clickable, |this| {
            let on_click = self.on_click.clone();
            this.cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(index, window, cx)
                })
                .hover(|style| style.underline())
        });
        // The text's baseline sits where a line of the same size puts it.
        let baseline = (line - font) / 2. + font * 0.8;
        Some(InlineElement::new(element).with_baseline(baseline))
    }
}

/// One chip, as tall as a line of its text.
fn chip(id: SharedString, look: &ChipLook, font: Pixels, line: Pixels, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    // Upstream's image and file accent (`oklch(0.62 0.136 237)`) has no
    // tern theme color; `link`, tern's blue, stands in for it, as in the
    // composer's chips.
    let lead = match look {
        ChipLook::Image {
            preview: Some(preview),
            ..
        } => img(cover(preview, size(font, font)))
            .flex_none()
            .size(font)
            .rounded_sm()
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        ChipLook::Image { .. } => icon(Lucide::Image, font),
        ChipLook::File { .. } | ChipLook::Mention { .. } => icon(Lucide::File, font),
        ChipLook::Thread { .. } => icon(Lucide::MessagesSquare, font),
    };
    let size = match look {
        ChipLook::Image { size, .. } | ChipLook::File { size, .. } => Some(size.clone()),
        _ => None,
    };
    let mention = matches!(look, ChipLook::Mention { .. });
    h_flex()
        .id(id)
        .flex_none()
        .h(line)
        .gap(font * 0.2)
        .rounded_sm()
        .font_weight(FontWeight::MEDIUM)
        .when(mention, |this| this.px(font * 0.2).bg(theme.input))
        .when(!mention, |this| this.text_color(theme.link))
        .child(lead)
        .child(
            div()
                .min_w_0()
                .max_w(px(288.))
                .truncate()
                .child(look.text().clone()),
        )
        .children(size.map(|size| div().flex_none().text_size(font * 0.75).child(size)))
}

fn icon(name: Lucide, font: Pixels) -> AnyElement {
    Icon::new(name).size(font).flex_none().into_any_element()
}
