//! A code block's Markdown as it reads, in place of its source.
//!
//! The words are others', such as a reviewer's, so nothing in them acts on its
//! own or stays out of sight: HTML shows as it is written, its comments too,
//! an image shows as its text and is not loaded, and a link opens only a web
//! page and says which under the pointer.

use std::sync::Arc;

use gpui_kit::base::text::{Link, TextView};
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::*;

use super::{Extras, NAME, draw, frame, parse};
use crate::look::Lucide;
use crate::markdown_style::chat_style;

#[cfg(test)]
mod tests;

/// The name images parse under.
const IMAGE: &str = "tern-unloaded-image";

/// How wide an image's text gets before it is cut. A line of text cannot break
/// it.
const IMAGE_WIDTH: Rems = rems(20.);

/// How much of an address shows. One that holds the image itself has no end.
const ADDRESS_SHOWN: usize = 200;

/// The Markdown `source` as it reads. No other view on screen is named `id`.
pub(super) fn preview(id: SharedString, source: SharedString, cx: &App) -> TextView {
    dressed(TextView::markdown(id.clone(), source), id, cx)
}

/// `view`, which is named `id`, of Markdown that others wrote.
fn dressed(view: TextView, id: SharedString, cx: &App) -> TextView {
    let foreground = cx.theme().foreground;
    view.selectable(true)
        .style(chat_style(foreground, cx))
        .list_style(StyleRefinement::default().text_color(foreground))
        .markdown_raw_html(false)
        .plugin(UnloadedImage)
        // Whatever image the plugin does not see is not loaded either.
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(web_link)
        .link_tooltip(|url, window, cx| Tooltip::new(address(url)).build(window, cx))
        .markdown_block_parser(parse)
        .markdown_block_renderer(NAME, move |node, window, cx| {
            let extras = Extras {
                bare: true,
                ..Extras::default()
            };
            // On the surface of the block it is in, its own would not show.
            let theme = cx.theme();
            let frame = frame(cx).bg(theme.background).border_color(theme.border);
            draw(&id, node, extras, frame, window, cx)
        })
}

/// `link`, if it is to the web. What others wrote opens nothing else.
pub fn web_link(link: &Link, _: &App) -> Option<Link> {
    let web = link.url.starts_with("https://") || link.url.starts_with("http://");
    web.then(|| link.clone())
}

/// `url` for a person to read, without the rest of a long one.
fn address(url: &str) -> SharedString {
    match url.char_indices().nth(ADDRESS_SHOWN) {
        Some((end, _)) => format!("{}…", &url[..end]).into(),
        None => url.to_owned().into(),
    }
}

/// Shows an image as a mark and its text, or its address when it has none, as
/// the conversation shows one that it cannot load.
struct UnloadedImage;

impl MarkdownPlugin for UnloadedImage {
    fn name(&self) -> &str {
        IMAGE
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        parse: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let (alt, url) = match node {
            markdown_ast::Node::Image(image) => (&image.alt, image.url.as_str()),
            // Its address stands elsewhere in the text.
            markdown_ast::Node::ImageReference(image) => {
                (&image.alt, parse.node_source(node).unwrap_or_default())
            }
            _ => return None,
        };
        let address = address(url);
        let text = match alt.trim() {
            "" => address.clone(),
            alt => alt.to_owned().into(),
        };
        Some(MarkdownNode::new(IMAGE, address).text(text))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        _: &InlineRenderContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let address = node.data::<SharedString>()?.clone();
        let start = node.source_range()?.start;
        let image = h_flex()
            .id(("unloaded-image", start))
            .max_w(IMAGE_WIDTH)
            .gap_1p5()
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(Lucide::ImageOff).size_3p5().flex_none())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(SharedString::from(node.as_text().to_owned())),
            )
            .tooltip(move |window, cx| Tooltip::new(address.clone()).build(window, cx));
        Some(InlineElement::new(image))
    }
}
