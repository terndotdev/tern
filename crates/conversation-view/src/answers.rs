//! The Markdown of the agent's answers and plans, as the conversation shows
//! it, how an answer fades in as it streams, an answer's row with what shows
//! under it, and the card a plan shows in. The thread view keeps each row's
//! parsed text and the thread's folder, runs a code block's command, starts
//! a fork and opens a link; it gives them through [`Host`].

use gpui_kit::base;
use gpui_kit::component::bubble::{Bubble, BubbleVariant};
use gpui_kit::component::message::{Message, MessageContent, MessageFooter};
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::{RunId, ThreadId};
use tern_ui::Sends;
use tern_ui::code_block::{self, Extras};
use tern_ui::look::{self, Lucide};

use crate::find_marks::RowMarks;
use crate::images::{self, ImageHost};
use crate::text::t;
use crate::{Uses, mermaid, message_actions, message_menu};

#[cfg(test)]
mod tests;

/// The view the answers show in: it keeps each row's parsed text and the
/// thread's folder, runs a code block's shell command, starts a fork and
/// opens a link. An answer's images open in its viewer, as [`ImageHost`]
/// says.
pub trait Host: ImageHost {
    /// The thread's folder, which a code block's command runs in and the
    /// relative paths of an answer's images are under.
    fn folder(&self) -> Option<SharedString>;

    /// The parsed text of the row `id` names, kept while the thread is open.
    fn kept_text(&self, id: &SharedString) -> Option<Entity<TextViewState>>;

    /// Runs `command` in a terminal of the thread.
    fn run_in_terminal(&mut self, command: String, cx: &mut Context<Self>);

    /// Starts a new thread from the answer that closes `run` in `thread`.
    fn fork(&mut self, thread: ThreadId, run: RunId, cx: &mut Context<Self>);
}

/// Markdown as the conversation shows it, as upstream's `.chat-markdown`
/// (`index.css`): selectable, code blocks drawn by [`code_block`] and
/// Mermaid fences by [`mermaid::render_in_chat`], paragraphs of images alone
/// drawn by [`images::render_media`] and the other images by
/// [`images::InlineMedia`], in the style
/// [`chat_style`](tern_ui::markdown_style::chat_style) gives
/// it. An image written on a line of its own, or after the text of its
/// paragraph, starts a line at the left edge. The body text is `foreground`.
pub fn markdown<V: Host>(
    id: SharedString,
    text: SharedString,
    foreground: Hsla,
    diagrams: mermaid::ChatDiagrams,
    view: &WeakEntity<V>,
    marks: Option<&RowMarks>,
    cx: &App,
) -> base::text::TextView {
    let thread_view = view.upgrade();
    let folder = thread_view.as_ref().and_then(|view| view.read(cx).folder());
    let kept = thread_view
        .as_ref()
        .and_then(|view| view.read(cx).kept_text(&id));
    // A shell command runs in a terminal of the thread, as upstream's run
    // button: once the message has stopped streaming, and only when the
    // thread has a folder to run it in.
    let run: Option<code_block::RunCommand> =
        (!diagrams.streaming && folder.is_some()).then(|| {
            let view = view.clone();
            std::sync::Arc::new(move |command: String, _: &mut Window, cx: &mut App| {
                // The view outlives its list, so the update only fails while it closes.
                let _ = view.update(cx, |view, cx| view.run_in_terminal(command, cx));
            }) as code_block::RunCommand
        });
    let asks = thread_view.as_ref().map(|view| view.read(cx).images());
    let asks = asks.map_or_else(Sends::unheard, |images| images.asks.clone());
    let media = images::MediaContext {
        message: id.clone(),
        text: text.clone(),
        folder,
        asks: asks.clone(),
    };
    let style = tern_ui::markdown_style::chat_style(foreground, cx);
    let message = id.clone();
    let code_find = marks.and_then(|marks| marks.code.clone());
    let diagram_message = id.clone();
    let diagram_find = code_find.clone();
    // A row with matches in its text is drawn from the state find marks,
    // any other from its parsed text, kept while the thread is open.
    match (marks.and_then(|marks| marks.text.as_ref()), kept) {
        (Some(state), _) => base::text::TextView::new(state),
        (None, Some(state)) => base::text::TextView::new(&state),
        (None, None) => base::text::TextView::markdown(id, text),
    }
    .selectable(true)
    .style(style)
    // List markers in the text's own color, as the browser draws them.
    .list_style(StyleRefinement::default().text_color(foreground))
    // A Mermaid fence is a diagram, with a button to its code; the other
    // fences are code.
    .markdown_block_parser(mermaid::parse)
    .markdown_block_parser(code_block::parse)
    .markdown_block_renderer(mermaid::NAME, move |node, window, cx| {
        mermaid::render_in_chat(
            &diagram_message,
            node,
            diagrams,
            diagram_find.as_ref(),
            &asks,
            window,
            cx,
        )
    })
    .markdown_block_renderer(code_block::NAME, move |node, window, cx| {
        let start = code_block::start(node);
        let extras = Extras {
            run: run.clone(),
            drawn: code_find.as_ref().and_then(|find| find.drawn(start)),
            ..Extras::default()
        };
        code_block::render(&message, node, extras, window, cx)
    })
    // A `data:` URL is all the text view draws itself. It names no file.
    .image_source(|uri| images::markdown_image(uri, None, false))
    // An image keeps the line it is written on, as upstream's `breakLines`
    // does. Every state a row is drawn from takes this as it is drawn, so
    // the row does not move when find marks it.
    .markdown_image_lines(true)
    .plugin(images::InlineMedia::new(media.clone()))
    .markdown_block_parser(images::parse_media)
    .markdown_block_renderer(images::MEDIA, move |node, window, cx| {
        images::render_media(&media, node, window, cx)
    })
}

/// How the answer's text fades in as it streams, as Component's
/// `stream_fade`.
pub fn stream_fade(streaming: bool) -> base::text::TextViewMotion {
    let motion = base::text::TextViewMotion::default();
    if !streaming {
        return motion;
    }
    motion
        .with_stream_fade(std::time::Duration::from_millis(280))
        .with_stream_fade_stagger(std::time::Duration::from_millis(10))
        .with_stream_fade_easing(base::Easing::EaseOut)
}

/// An answer of the agent's, as its row shows it.
pub struct Answer<'a> {
    pub id: &'a SharedString,
    pub text: &'a SharedString,
    pub streaming: bool,
    /// Where a fork from it starts, for a finished answer.
    pub fork: &'a Option<(ThreadId, RunId)>,
    /// For an answer that did not complete, its status.
    pub unfinished: Option<&'static str>,
    /// When it last changed, once it stopped streaming.
    pub time: &'a Option<SharedString>,
    /// Whether it closes its response, the only answer that shows its
    /// actions and time.
    pub closing: bool,
    /// Whether a Mermaid fence shows as its diagram before its code.
    pub diagrams: bool,
    pub uses: &'static Uses,
}

/// An answer's row: its Markdown, and under it, for the answer that closes
/// its response, copy, fork and the time while the pointer is on it, and
/// the status of an answer that did not complete.
pub fn answer<V: Host>(
    answer: Answer<'_>,
    view: &WeakEntity<V>,
    marks: Option<&RowMarks>,
    cx: &App,
) -> AnyElement {
    let Answer {
        id,
        text,
        streaming,
        fork,
        unfinished,
        time,
        closing,
        diagrams,
        uses,
    } = answer;
    let diagrams = mermaid::ChatDiagrams {
        by_default: diagrams,
        streaming,
    };
    let message = Message::new().id(id.clone());
    let theme = cx.theme();
    let copy = message_actions::copy_button(id, text, streaming, cx);
    let actions = message_actions::actions(id);
    let time = message_actions::time(time.clone(), cx);
    let fork = fork.clone().map(|(thread, run)| {
        let view = view.clone();
        look::icon_button(
            SharedString::from(format!("fork-{id}")),
            Lucide::GitFork,
            t(cx).fork_tooltip,
        )
        .on_click(move |_, _, cx| {
            let (thread, run) = (thread.clone(), run.clone());
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| view.fork(thread, run, cx));
        })
    });
    message
        .content(
            MessageContent::new().bubble(
                Bubble::new().with_variant(BubbleVariant::Ghost).child(
                    // The answer's text sits a step under the
                    // foreground, as upstream's.
                    markdown(
                        id.clone(),
                        text.clone(),
                        cx.theme().foreground.opacity(0.9),
                        diagrams,
                        view,
                        marks,
                        cx,
                    )
                    .on_link_click(move |href, event, window, cx| {
                        message_menu::follow_link(uses, href, event, window, cx)
                    })
                    .motion(stream_fade(streaming)),
                ),
            ),
        )
        // Only the answer that closes its response shows its
        // actions, as upstream's `showAssistantMeta`, and an
        // answer with nothing under it has no footer to keep
        // room for.
        .when(closing || unfinished.is_some(), |this| {
            this.footer(
                MessageFooter::new()
                    .font_normal()
                    .children(unfinished.map(|status| {
                        h_flex()
                            .gap_1()
                            .px_1p5()
                            .h_5()
                            .rounded_full()
                            .bg(theme.warning.opacity(0.1))
                            .text_color(theme.warning)
                            .child(Icon::new(Lucide::CircleAlert).size_3())
                            .child(status)
                    }))
                    .when(closing, |this| {
                        this.child(actions.gap_2().children(copy).children(fork).children(time))
                    }),
            )
        })
        .into_any_element()
}

/// A plan the agent proposed, its Markdown `text` on a card under its
/// heading.
pub fn plan<V: Host>(
    id: &SharedString,
    text: &SharedString,
    diagrams: bool,
    view: &WeakEntity<V>,
    marks: Option<&RowMarks>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .px_3p5()
        .py_3()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            h_flex()
                .gap_1p5()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::ListTodo).size_3p5())
                .child(t(cx).plan),
        )
        .child(markdown(
            id.clone(),
            text.clone(),
            theme.foreground,
            mermaid::ChatDiagrams {
                by_default: diagrams,
                streaming: false,
            },
            view,
            marks,
            cx,
        ))
        .into_any_element()
}
