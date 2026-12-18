//! A Mermaid diagram in Markdown, drawn where its code fence is, as GitHub
//! shows one: the picture on the code block's surface, in the theme's
//! colors. A diagram that cannot be drawn shows as its code block, as any
//! other fence does ([`tern_conversation::mermaid`]).
//!
//! The file panel's preview draws each diagram as it is ([`render`]). The
//! conversation draws one under a code block's header, whose button
//! switches it to its code and back ([`render_in_chat`]).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, markdown_ast};
use gpui_kit::component::{ActiveTheme as _, Selectable as _};
use gpui_kit::*;
use tern_conversation::mermaid::{self, Palette};
use tern_ui::look::{self, Lucide};

use crate::code_block::{self, CodeFind, Extras};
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
    /// Whether a fence closes it. One still streaming in has none yet.
    closed: bool,
}

/// Takes a Mermaid fence out of the Markdown, for [`render`] to draw. Other
/// nodes are left to the next parser.
pub fn parse(node: &markdown_ast::Node, parse: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
    let source = mermaid::source(node)?;
    let code = crate::code_block::parse(node, parse)?;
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
        Some(Some(drawn)) => drawn_view(drawn, cx),
        Some(None) => code_block::render_at(
            document,
            &diagram.code,
            start,
            None,
            None,
            Extras::default(),
            window,
            cx,
        ),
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
/// code, with a note saying so. `find` marks the matches of find in it.
pub fn render_in_chat(
    message: &SharedString,
    node: &MarkdownNode,
    diagrams: ChatDiagrams,
    find: Option<&CodeFind>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(diagram) = node.data::<Diagram>() else {
        return div().into_any_element();
    };
    let start = node.source_range().map_or(0, |range| range.start);
    let key = (message.clone(), start);
    let chosen = cx
        .try_global::<Chosen>()
        .and_then(|chosen| chosen.0.get(&key).copied());
    let complete = diagram.closed || !diagrams.streaming;
    let found = find.is_some_and(|find| find.blocks.contains(&start));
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
        code_block::render_at(
            message,
            &diagram.code,
            start,
            None,
            find,
            Extras { action, note },
            window,
            cx,
        )
    };
    if view == View::Code {
        return code(None, window, cx);
    }
    let request = Request::new(&diagram.source, palette(cx));
    let body = match window.use_asset::<MermaidDiagram>(&request, cx) {
        Some(Some(drawn)) => diagram_body(drawn),
        // It cannot be drawn: its code shows, and the button still goes back
        // to the code the user chose to see.
        Some(None) => return code(Some(t(cx).diagram_not_drawn.into()), window, cx),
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
        diagram.source.clone(),
        cx,
    );
    code_block::frame(cx)
        .child(header)
        .child(body)
        .into_any_element()
}

/// A diagram under a code block's header: centered at its own size, shrunk
/// to fit the column and never grown.
fn diagram_body(drawn: Drawn) -> AnyElement {
    let (width, _) = drawn.natural;
    div()
        .w_full()
        .flex()
        .justify_center()
        .p(px(PADDING))
        .child(
            img(ImageSource::Render(drawn.image))
                .w(px(width))
                .max_w_full()
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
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
/// holds up the window. `None` when it cannot be drawn.
struct MermaidDiagram;

impl Asset for MermaidDiagram {
    type Source = Request;
    type Output = Option<Drawn>;

    fn load(
        request: Request,
        cx: &mut App,
    ) -> impl Future<Output = Option<Drawn>> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move {
            let svg = mermaid::render(&request.source, &request.palette)?;
            draw(&renderer, svg.as_bytes())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{View, shown};
    use crate::code_block::is_closed;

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
