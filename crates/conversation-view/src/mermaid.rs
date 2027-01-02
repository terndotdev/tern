//! A Mermaid diagram in Markdown, drawn where its code fence is, as GitHub
//! shows one: the picture on the code block's surface, in the theme's
//! colors. A diagram that cannot be drawn shows as its code block, as any
//! other fence does. `tern-mermaid` draws them.
//!
//! The file panel's preview draws each diagram as it is ([`render`]). The
//! conversation draws one under a code block's header, whose button
//! switches it to its code and back ([`render_in_chat`]). In both a click on
//! the diagram opens it in the image viewer ([`crate::viewer`]), which draws it
//! anew, large and on a background of its own ([`image`]).

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, markdown_ast};
use gpui_kit::component::{ActiveTheme as _, Selectable as _};
use gpui_kit::*;
use tern_conversation::image_viewer::DRAG_SLOP;
use tern_conversation::mermaid;
use tern_mermaid::Palette;
use tern_ui::Sends;
use tern_ui::code_block::{self, Extras};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};
use tern_ui::pictures::{Key, Picture};
use tern_ui::theme::chart_colors;

use crate::file_panel::drawing;
use crate::find_marks::CodeFind;
use crate::fonts::{Fonts, step};
use crate::images::{ImageAsk, ViewerItem};
use crate::text::t;

/// The name diagrams parse under.
pub const NAME: &str = "tern-mermaid";

/// The room around a diagram on its surface.
const PADDING: f32 = 16.;

/// The height kept for a diagram while it is drawn.
const LOADING_HEIGHT: f32 = 120.;

/// A Mermaid fence as parsed: its diagram, and the code block that shows
/// in its place when the diagram cannot be drawn.
struct Diagram {
    source: SharedString,
    code: MarkdownNode,
    /// Whether a fence closes it. One still streaming in has none yet.
    closed: bool,
}

/// Takes a Mermaid fence out of the Markdown, for [`render`] to draw. Other
/// nodes are left to the next parser.
pub fn parse(node: &markdown_ast::Node, parse: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
    let source = mermaid::source(node)?;
    let code = code_block::parse(node, parse)?;
    let markdown = parse.node_source(node).unwrap_or_default().to_owned();
    let closed = code_block::is_closed(&markdown, source);
    Some(
        MarkdownNode::new(
            NAME,
            Diagram {
                source: source.to_owned().into(),
                code,
                closed,
            },
        )
        // A selection copies the diagram as its code.
        .text(source.to_owned())
        .markdown(markdown),
    )
}

/// The diagram `node` of the Markdown `document`, which a click opens with
/// `open`.
pub fn render(
    document: &SharedString,
    node: &MarkdownNode,
    open: Option<&Sends<ImageAsk>>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(diagram) = node.data::<Diagram>() else {
        return div().into_any_element();
    };
    let start = code_block::start(node);
    let picture = picture(&diagram.source, window, cx);
    if picture.failed {
        let extras = Extras {
            start: Some(start),
            ..Extras::default()
        };
        return code_block::render(document, &diagram.code, extras, window, cx);
    }
    let id = SharedString::from(format!("{document}-diagram-{start}"));
    match drawn(&id, &diagram.source, &picture, open, cx) {
        Some(drawn) => surface(cx)
            .flex()
            .justify_center()
            .child(drawn)
            .into_any_element(),
        None => surface(cx)
            .id(id)
            .role(Role::ProgressIndicator)
            .aria_label(t(cx).drawing_diagram)
            .child(
                look::skeleton(look::SkeletonShape::Card, cx)
                    .w_full()
                    .h(px(LOADING_HEIGHT)),
            )
            .into_any_element(),
    }
}

/// What a Mermaid fence in the conversation shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Diagram,
    Code,
}

impl View {
    fn other(self) -> Self {
        match self {
            View::Diagram => View::Code,
            View::Code => View::Diagram,
        }
    }
}

/// How the conversation shows its Mermaid fences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatDiagrams {
    /// Whether a fence shows as its diagram until the user switches it, as
    /// the Chat settings choose.
    pub by_default: bool,
    /// Whether the message is still streaming in.
    pub streaming: bool,
}

/// The fences in the conversation the user switched, by the message and
/// where the fence starts in it, with the view they chose. The others
/// follow the setting. The choice lasts while the app runs.
#[derive(Default)]
struct Chosen(HashMap<(SharedString, usize), View>);

impl Global for Chosen {}

/// What a fence shows, and whether its button can switch it: its code
/// while it is still streaming in, or while find marks a match in it, so
/// the match shows; otherwise the user's choice for it, or the setting's.
fn shown(chosen: Option<View>, by_default: bool, complete: bool, found: bool) -> (View, bool) {
    if !complete || found {
        return (View::Code, false);
    }
    let default = if by_default {
        View::Diagram
    } else {
        View::Code
    };
    (chosen.unwrap_or(default), true)
}

/// The Mermaid fence `node` of the message `message`, as the conversation
/// shows it: its diagram or its code, under a code block's header whose
/// button switches between them. A diagram that cannot be drawn shows its
/// code, with a note saying so. `find` marks the matches of find in it. A
/// click on the diagram itself opens it with `open`.
pub fn render_in_chat(
    message: &SharedString,
    node: &MarkdownNode,
    diagrams: ChatDiagrams,
    find: Option<&CodeFind>,
    open: &Sends<ImageAsk>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(diagram) = node.data::<Diagram>() else {
        return div().into_any_element();
    };
    let start = code_block::start(node);
    let key = (message.clone(), start);
    let chosen = cx
        .try_global::<Chosen>()
        .and_then(|chosen| chosen.0.get(&key).copied());
    let complete = diagram.closed || !diagrams.streaming;
    let found = find.is_some_and(|find| find.is_in(start));
    let (view, switchable) = shown(chosen, diagrams.by_default, complete, found);
    let id = SharedString::from(format!("{message}-diagram-{start}"));
    let toggle = |view: View, cx: &App| {
        let strings = t(cx);
        let (icon, tooltip) = match view {
            View::Diagram => (Lucide::CodeXml, strings.show_diagram_code),
            View::Code => (Lucide::Eye, strings.show_diagram),
        };
        let key = key.clone();
        look::icon_button(SharedString::from(format!("{id}-toggle")), icon, tooltip)
            .selected(view == View::Diagram)
            .on_click(move |_, window, cx| {
                cx.default_global::<Chosen>()
                    .0
                    .insert(key.clone(), view.other());
                window.refresh();
            })
            .into_any_element()
    };
    let code = |note: Option<SharedString>, window: &mut Window, cx: &mut App| {
        let action = switchable.then(|| toggle(view, cx));
        let extras = Extras {
            start: Some(start),
            action,
            note,
            drawn: find.and_then(|find| find.drawn(start)),
            ..Extras::default()
        };
        code_block::render(message, &diagram.code, extras, window, cx)
    };
    if view == View::Code {
        return code(None, window, cx);
    }
    let picture = picture(&diagram.source, window, cx);
    // It cannot be drawn: its code shows, and the button still goes back to
    // the code the user chose to see.
    if picture.failed {
        return code(Some(t(cx).diagram_not_drawn.into()), window, cx);
    }
    let body = match drawn(&id, &diagram.source, &picture, Some(open), cx) {
        Some(drawn) => div()
            .w_full()
            .flex()
            .justify_center()
            .p(px(PADDING))
            .child(drawn)
            .into_any_element(),
        None => div()
            .id(SharedString::from(format!("{id}-loading")))
            .role(Role::ProgressIndicator)
            .aria_label(t(cx).drawing_diagram)
            .p(px(PADDING))
            .child(
                look::skeleton(look::SkeletonShape::Card, cx)
                    .w_full()
                    .h(px(LOADING_HEIGHT)),
            )
            .into_any_element(),
    };
    let header = code_block::header(
        &id,
        "mermaid",
        None,
        [toggle(view, cx)],
        Some(diagram.source.clone()),
        cx,
    );
    code_block::frame(cx)
        .debug_selector(|| "diagram-block".into())
        .child(header)
        .child(body)
        .into_any_element()
}

/// A diagram at its own size, shrunk to fit the column and never grown, for
/// what holds it to center. One whose pixels went while it was out of sight
/// keeps its place until they are back. `None` until it was drawn once. `id`
/// names the block it is in, and a click opens it with `open`.
fn drawn(
    id: &SharedString,
    source: &SharedString,
    picture: &Picture,
    open: Option<&Sends<ImageAsk>>,
    cx: &App,
) -> Option<AnyElement> {
    let natural = picture.natural?;
    let shape = natural.width / natural.height;
    let place = div()
        .relative()
        .w(px(natural.width))
        .h(px(natural.height))
        .max_w_full()
        .aspect_ratio(shape);
    let Some(pixels) = &picture.pixels else {
        return Some(place.into_any_element());
    };
    let place = place
        .id(SharedString::from(format!("{id}-picture")))
        .debug_selector(|| "diagram".into())
        .child(
            img(ImageSource::Render(pixels.clone()))
                .size_full()
                // Its own shape, a whole number of pixels, would set its
                // height a fraction of a point off, and blur it.
                .aspect_ratio(shape)
                .object_fit(ObjectFit::Contain),
        );
    let Some(open) = open.cloned() else {
        return Some(place.into_any_element());
    };
    let source = source.clone();
    let place = place
        .cursor_pointer()
        .live_tooltip(t(cx).enlarge_diagram)
        .on_click(move |event, _, cx| {
            // A drag across it selects text, and opens nothing.
            if let ClickEvent::Mouse(click) = event {
                let moved = click.up.position - click.down.position;
                if moved.magnitude() > f64::from(DRAG_SLOP) {
                    return;
                }
            }
            cx.stop_propagation();
            let diagram = ViewerItem::diagram(source.clone(), cx);
            open.send(ImageAsk::view(diagram), cx);
        });
    Some(place.into_any_element())
}

/// The surface a diagram shows on: a code block's.
fn surface(cx: &App) -> Div {
    div()
        .w_full()
        .overflow_hidden()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(look::code_border(cx))
        .bg(look::code_surface(cx))
        .p(px(PADDING))
}

/// The theme's colors, as a diagram is drawn in them: on the code block's
/// surface, its boxes filled and outlined as the cards of a workflow's diagram.
/// A group and a note are as what those cards lie on, so a box shows in a group.
pub(crate) fn palette(cx: &App) -> Palette {
    let theme = cx.theme();
    // Colors with some transparency are laid over what they show on, which for
    // a code block is the page.
    let surface = theme.background.blend(look::code_surface(cx));
    let fill = surface.blend(theme.popover);
    let css = |color: Hsla| {
        let Rgba { r, g, b, .. } = Rgba::from(color);
        let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
        format!("#{:02x}{:02x}{:02x}", channel(r), channel(g), channel(b))
    };
    Palette {
        dark: theme.is_dark(),
        text: css(surface.blend(theme.foreground)),
        line: css(surface.blend(theme.muted_foreground)),
        background: css(surface),
        fill: css(fill),
        border: css(fill.blend(theme.border)),
        group: css(theme.background.blend(theme.muted)),
        parts: chart_colors(theme.is_dark(), theme.info).map(|part| css(surface.blend(part))),
        info: css(surface.blend(theme.info)),
        danger: css(surface.blend(theme.danger)),
        warning: css(surface.blend(theme.warning)),
    }
}

/// What the drawing of the diagram `source` in the colors of `palette` is held
/// by: a hash of both, so there is one drawing of each.
pub(crate) fn key(source: &SharedString, palette: &Palette) -> Key {
    Key::new("mermaid", (source, palette))
}

/// The diagram `source` in the theme's colors, on its own background, for the
/// image viewer and an image's menu. It is laid out off the UI thread.
pub(crate) fn image(source: &SharedString, cx: &App) -> Task<Option<Arc<Image>>> {
    let (source, palette) = (source.clone(), palette(cx));
    cx.background_spawn(async move {
        let svg = tern_mermaid::render(&source, &palette)?;
        Some(Arc::new(Image::from_bytes(
            ImageFormat::Svg,
            svg.into_bytes(),
        )))
    })
}

/// The drawing of the diagram `source` in the theme's colors, for the element
/// being drawn.
fn picture(source: &SharedString, window: &mut Window, cx: &mut App) -> Picture {
    let palette = palette(cx);
    let key = key(source, &palette);
    let source = source.clone();
    drawing(key, window, cx, |cx| {
        let fonts = Fonts::new(cx);
        async move { svg(&source, &palette, fonts.ready()).await }
    })
}

/// The SVG of the diagram `source`, once `fonts` are read to draw it. One that
/// cannot be drawn does not wait for them, and shows its code at once.
async fn svg(source: &str, palette: &Palette, fonts: impl Future<Output = ()>) -> Option<Vec<u8>> {
    let svg = step("laying it out", || tern_mermaid::render(source, palette))?;
    fonts.await;
    Some(svg.into_bytes())
}

#[cfg(test)]
mod contrast;

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::pin::pin;
    use std::sync::Arc;
    use std::task::{Context, Poll, Waker};

    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::{SvgRenderer, SvgTextFont, TestAppContext};
    use tern_mermaid::{Palette, render};
    use tern_ui::code_block::is_closed;
    use usvg::fontdb::Database;

    use super::{View, palette, shown, svg};

    /// The value of the attribute `name` in the tag `tag` starts with.
    fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let tag = tag.split_once('>')?.0;
        let (_, value) = tag.split_once(&format!(" {name}=\""))?;
        Some(value.split_once('"')?.0)
    }

    fn one_color() -> Palette {
        let color = || "#101010".to_owned();
        Palette {
            dark: false,
            text: color(),
            line: color(),
            background: color(),
            fill: color(),
            border: color(),
            group: color(),
            parts: [(); 6].map(|_| color()),
            info: color(),
            danger: color(),
            warning: color(),
        }
    }

    #[test]
    fn only_a_diagram_that_draws_waits_for_the_fonts() {
        let palette = one_color();
        let mut cx = Context::from_waker(Waker::noop());
        let mut poll = |source| pin!(svg(source, &palette, pending())).poll(&mut cx);
        assert_eq!(poll("not a diagram"), Poll::Ready(None));
        assert_eq!(poll("flowchart LR\n  A --> B"), Poll::Pending);
    }

    // The estimate the layout goes by, against the renderer that draws it in
    // the fonts of the computer the test runs on.
    #[test]
    fn a_label_on_a_line_fits_the_gap_left_for_it() {
        let palette = one_color();
        let labels = [
            "있음",
            "거절",
            "결제 요청이 거절됨",
            "HTTP 요청",
            "200 OK 응답",
            "HTTP",
            "OK",
        ];
        let edges: String = labels
            .iter()
            .enumerate()
            .map(|(at, label)| format!("  A{at} -->|{label}| B{at}\n"))
            .collect();
        let Some(svg) = render(&format!("flowchart LR\n{edges}"), &palette) else {
            panic!("the flowchart draws");
        };
        let family = svg
            .split_once("\ntext { font-family: ")
            .and_then(|(_, rest)| Some(rest.split_once(';')?.0));
        let Some(family) = family else {
            panic!("the text has a font");
        };
        let renderer = SvgRenderer::new(Arc::new(()));
        let font = SvgTextFont {
            family,
            size: 16.,
            weight: "normal",
            style: "normal",
        };
        // Without any of the fonts, as on CI's Linux, another one draws Korean
        // as it can, or as boxes for missing letters, which nothing is sized for.
        let mut installed = Database::new();
        installed.load_system_fonts();
        let has_korean = family.split(", ").any(|name| {
            let mut names = installed.faces().flat_map(|face| &face.families);
            names.any(|(installed, _)| installed == name)
        });
        let mut seen = 0;
        for tag in svg.split("<rect") {
            if attribute(tag, "class") != Some("edge-label-bg") {
                continue;
            }
            let gap = attribute(tag, "width").and_then(|width| width.parse::<f32>().ok());
            let label = labels
                .iter()
                .find(|label| tag.contains(&format!(">{label}<")));
            let (Some(gap), Some(label)) = (gap, label) else {
                panic!("a gap has a width and a label: {tag}");
            };
            let Ok(drawn) = renderer.measure_text_width(label, &font) else {
                panic!("{label} is measured");
            };
            if has_korean || label.is_ascii() {
                assert!(drawn > 0. && drawn < gap, "{label}: {drawn} in {gap}");
            }
            seen += 1;
        }
        assert_eq!(seen, labels.len());
    }

    // In the dark theme the boxes were darker than what they lie on, and hard
    // to tell from it.
    #[gpui_kit::test]
    fn a_box_has_the_colors_of_a_workflows_card(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            tern_ui::theme::install(cx);
            let boxes = |cx: &_| {
                let Palette {
                    fill,
                    border,
                    group,
                    ..
                } = palette(cx);
                [fill, border, group]
            };
            // The theme's `popover`, its `border` on that, and `muted` on the
            // page (`tern-scheduled-view`'s `workflows::flow`).
            Theme::change(ThemeMode::Light, None, cx);
            assert_eq!(boxes(cx), ["#ffffff", "#e4e4e7", "#fafafa"]);
            Theme::change(ThemeMode::Dark, None, cx);
            assert_eq!(boxes(cx), ["#111111", "#242424", "#080808"]);
            // A theme of the user's, whose cards let through what is under
            // them, here the code block's surface.
            let theme = Theme::global_mut(cx);
            theme.input = theme.input.opacity(0.);
            theme.popover = theme.foreground.opacity(0.4);
            theme.border = theme.background.opacity(0.5);
            theme.muted = theme.foreground.opacity(0.6);
            assert_eq!(boxes(cx), ["#626262", "#313131", "#939393"]);
        });
    }

    #[test]
    fn a_fence_with_no_closing_line_is_still_streaming_in() {
        let code = "graph TD\n  A --> B";
        assert!(!is_closed("```mermaid\ngraph TD\n  A --> B", code));
        assert!(!is_closed("```mermaid\ngraph TD\n  A --> B\n``", code));
        assert!(is_closed("```mermaid\ngraph TD\n  A --> B\n```", code));
    }

    #[test]
    fn a_settled_fence_follows_the_setting_until_the_user_switches_it() {
        assert_eq!(shown(None, true, true, false), (View::Diagram, true));
        assert_eq!(shown(None, false, true, false), (View::Code, true));
        assert_eq!(
            shown(Some(View::Code), true, true, false),
            (View::Code, true)
        );
        assert_eq!(
            shown(Some(View::Diagram), false, true, false),
            (View::Diagram, true)
        );
    }

    #[test]
    fn a_fence_still_streaming_in_shows_its_code_with_no_switch() {
        assert_eq!(shown(None, true, false, false), (View::Code, false));
        assert_eq!(
            shown(Some(View::Diagram), false, false, false),
            (View::Code, false)
        );
    }

    #[test]
    fn a_fence_find_marks_shows_its_code_so_the_match_shows() {
        assert_eq!(shown(None, true, true, true), (View::Code, false));
        assert_eq!(
            shown(Some(View::Diagram), true, true, true),
            (View::Code, false)
        );
    }

    #[test]
    fn switching_goes_to_the_other_view() {
        assert_eq!(View::Diagram.other(), View::Code);
        assert_eq!(View::Code.other(), View::Diagram);
    }
}
