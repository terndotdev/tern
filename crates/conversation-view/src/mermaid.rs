//! A Mermaid diagram in Markdown, drawn where its code fence is, as GitHub
//! shows one: the picture on the code block's surface, in the theme's
//! colors. A diagram that cannot be drawn shows as its code block, under a
//! line that says why ([`tern_conversation::mermaid`]).

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, markdown_ast};
use gpui_kit::component::v_flex;
use gpui_kit::*;
use tern_conversation::mermaid::{self, Failure, Palette};
use tern_ui::look;

use crate::file_panel::{Drawn, draw};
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
}

/// Takes a Mermaid fence out of the Markdown, for [`render`] to draw. Other
/// nodes are left to the next parser.
pub fn parse(node: &markdown_ast::Node, parse: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
    let source = mermaid::source(node)?;
    let code = crate::code_block::parse(node, parse)?;
    let markdown = parse.node_source(node).unwrap_or_default().to_owned();
    Some(
        MarkdownNode::new(
            NAME,
            Diagram {
                source: source.to_owned().into(),
                code,
            },
        )
        // A selection copies the diagram as its code.
        .text(source.to_owned())
        .markdown(markdown),
    )
}

/// The diagram `node` of the Markdown `document`.
pub fn render(
    document: &SharedString,
    node: &MarkdownNode,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(diagram) = node.data::<Diagram>() else {
        return div().into_any_element();
    };
    let start = node.source_range().map_or(0, |range| range.start);
    let request = Request::new(&diagram.source, palette(cx));
    match window.use_asset::<MermaidDiagram>(&request, cx) {
        Some(Ok(drawn)) => drawn_view(drawn, cx),
        Some(Err(failure)) => {
            let strings = t(cx);
            let theme = cx.theme();
            let why = match &failure {
                Failure::TooLarge => strings.diagram_too_large,
                Failure::Invalid(_) | Failure::Crashed => strings.diagram_broken,
            };
            let detail = match failure {
                Failure::Invalid(detail) => Some(detail),
                Failure::TooLarge | Failure::Crashed => None,
            };
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(why),
                )
                .children(detail.map(|detail| {
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .child(detail)
                }))
                .child(crate::code_block::render_at(
                    document,
                    &diagram.code,
                    start,
                    None,
                    None,
                    window,
                    cx,
                ))
                .into_any_element()
        }
        None => surface(cx)
            .id(SharedString::from(format!("{document}-diagram-{start}")))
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

/// The diagram centered on its surface at its own size, shrunk to fit the
/// column and never grown.
fn drawn_view(drawn: Drawn, cx: &App) -> AnyElement {
    let (width, _) = drawn.natural;
    surface(cx)
        .flex()
        .justify_center()
        .child(
            img(ImageSource::Render(drawn.image))
                .w(px(width))
                .max_w_full()
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

/// The theme's colors, as a diagram is drawn in them: on the code block's
/// surface, its shapes in the panel's own background.
fn palette(cx: &App) -> Palette {
    let theme = cx.theme();
    let surface = look::code_surface(cx);
    // Colors with some transparency are laid over the surface, as they show.
    let css = |color: Hsla| {
        let Rgba { r, g, b, .. } = Rgba::from(surface.blend(color));
        let channel = |value: f32| (value.clamp(0., 1.) * 255.).round() as u8;
        format!("#{:02x}{:02x}{:02x}", channel(r), channel(g), channel(b))
    };
    Palette {
        dark: theme.is_dark(),
        text: css(theme.foreground),
        line: css(theme.muted_foreground),
        background: css(surface),
        fill: css(theme.background),
        border: css(theme.border),
        group: css(theme.muted),
    }
}

/// A diagram to draw, known by a hash of its source and colors so GPUI keeps
/// one drawing of each.
#[derive(Clone)]
struct Request {
    id: u64,
    source: SharedString,
    palette: Arc<Palette>,
}

impl Request {
    fn new(source: &SharedString, palette: Palette) -> Self {
        let mut hasher = DefaultHasher::new();
        source.hash(&mut hasher);
        palette.hash(&mut hasher);
        Self {
            id: hasher.finish(),
            source: source.clone(),
            palette: Arc::new(palette),
        }
    }
}

impl Hash for Request {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

/// Lays out and draws a diagram off the UI thread, so a large one never
/// holds up the window.
struct MermaidDiagram;

impl Asset for MermaidDiagram {
    type Source = Request;
    type Output = Result<Drawn, Failure>;

    fn load(
        request: Request,
        cx: &mut App,
    ) -> impl Future<Output = Result<Drawn, Failure>> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let svg = mermaid::render(&request.source, &request.palette)?;
            draw(&renderer, svg.as_bytes()).ok_or(Failure::Crashed)
        }
    }
}
