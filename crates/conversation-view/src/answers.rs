//! The Markdown of the agent's answers and plans, as the conversation shows
//! it, how an answer fades in as it streams, an answer's row with what shows
//! under it, and the card a plan shows in. What a code block's
//! Run and a fork do goes by [`RowAsk`].

use gpui_kit::base;
use gpui_kit::component::bubble::{Bubble, BubbleVariant};
use gpui_kit::component::message::{Message, MessageContent, MessageFooter};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::{RunId, ThreadId};
use tern_ui::code_block::{self, Extras};
use tern_ui::look::{self, Lucide};

use crate::conversation::Ask;
use crate::find_marks::RowMarks;
use crate::images;
use crate::rows::{RowAsk, RowContext};
use crate::text::t;
use crate::{mermaid, message_actions, message_menu};

#[cfg(test)]
mod tests;

/// Markdown as the conversation shows it, as upstream's `.chat-markdown`
/// (`index.css`): selectable, code blocks drawn by [`code_block`] and
/// Mermaid fences by [`mermaid::render_in_chat`], paragraphs of images alone
/// drawn by [`images::render_media`] and the other images by
/// [`images::InlineMedia`], in the style
/// [`chat_style`](tern_ui::markdown_style::chat_style) gives
/// it. An image written on a line of its own, or after the text of its
/// paragraph, starts a line at the left edge. The body text is `foreground`.
pub fn markdown(
    id: SharedString,
    text: SharedString,
    foreground: Hsla,
    streaming: bool,
    context: &RowContext,
    marks: Option<&RowMarks>,
    cx: &App,
) -> base::text::TextView {
    let (folder, asks) = (context.folder.clone(), context.images.asks.clone());
    let kept = context.texts.borrow();
    let kept = kept.get(&id).map(|(_, state)| state);
    // A shell command runs in a terminal of the thread, as upstream's run
    // button: once the message has stopped streaming, and only when the
    // thread has a folder to run it in.
    let run: Option<code_block::RunCommand> = (!streaming && folder.is_some()).then(|| {
        let rows = context.asks.clone();
        std::sync::Arc::new(move |command: String, _: &mut Window, cx: &mut App| {
            rows.send(RowAsk::Window(Ask::RunInTerminal(command)), cx);
        }) as code_block::RunCommand
    });
    let diagrams = mermaid::ChatDiagrams {
        by_default: context.diagrams,
        streaming,
    };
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
        (None, Some(state)) => base::text::TextView::new(state),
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
}

/// An answer's row: its Markdown, and under it, for the answer that closes
/// its response, copy, fork and the time while the pointer is on it, and
/// the status of an answer that did not complete.
pub fn answer(
    answer: Answer<'_>,
    context: &RowContext,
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
    } = answer;
    let uses = context.uses.clone();
    let message = Message::new().id(id.clone());
    let theme = cx.theme();
    let copy = message_actions::copy_button(id, text, streaming, cx);
    let actions = message_actions::actions(id);
    let time = message_actions::time(time.clone(), cx);
    let fork = fork.clone().map(|(thread, run)| {
        let asks = context.asks.clone();
        look::icon_button(
            SharedString::from(format!("fork-{id}")),
            Lucide::GitFork,
            t(cx).fork_tooltip,
        )
        .on_click(move |_, _, cx| {
            let fork = Ask::Fork(thread.clone(), run.clone());
            asks.send(RowAsk::Window(fork), cx);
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
                        streaming,
                        context,
                        marks,
                        cx,
                    )
                    .on_link_click(move |href, event, window, cx| {
                        message_menu::follow_link(&uses, href, event, window, cx)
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
pub fn plan(
    id: &SharedString,
    text: &SharedString,
    context: &RowContext,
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
            false,
            context,
            marks,
            cx,
        ))
        .into_any_element()
}
