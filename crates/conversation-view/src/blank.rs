//! What shows where the conversation does not: the line of a new thread, of
//! one with no messages and of one that did not load, and under the
//! conversation, why its thread's stream ended.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use tern_ui::look::{self, Lucide};

use crate::rows::in_lane;
use crate::text::t;

/// Why there is no conversation to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blank<'a> {
    /// The first message starts a thread in this project.
    NewThread(&'a str),
    /// The first message starts a thread without a project.
    NewThreadWithoutProject,
    /// The first message starts a subagent of the thread with this title.
    NewSubagent(&'a str),
    /// The thread's snapshot is on its way, which lasts a moment, so nothing
    /// says so.
    Loading,
    NotLoaded,
    NoMessages,
}

/// What shows in the conversation's place, with `action` under it, such as
/// another way to start.
pub fn blank(blank: Blank<'_>, action: Option<AnyElement>, cx: &App) -> AnyElement {
    let t = t(cx);
    let mut hint = None;
    let (icon, text) = match blank {
        Blank::NewThread(project) => (
            Lucide::MessagesSquare,
            SharedString::from((t.start_thread_in)(project)),
        ),
        Blank::NewThreadWithoutProject => {
            hint = Some(t.no_project_folder.into());
            (
                Lucide::MessageSquareDashed,
                t.start_thread_without_project.into(),
            )
        }
        Blank::NewSubagent(parent) => {
            (Lucide::MessagesSquare, (t.start_subagent_of)(parent).into())
        }
        Blank::Loading => return div().into_any_element(),
        Blank::NotLoaded => (Lucide::CircleAlert, t.thread_not_loaded.into()),
        Blank::NoMessages => (Lucide::MessagesSquare, t.no_messages_yet.into()),
    };
    look::empty_state(icon, text, hint, cx)
        .children(action)
        .into_any_element()
}

/// Under the conversation, in a lane `width` wide: why its thread's stream
/// ended.
pub fn closed_line(reason: SharedString, width: Option<Pixels>, cx: &App) -> Div {
    in_lane(
        div()
            .flex_none()
            .px_4()
            .py_2()
            .text_xs()
            .text_color(cx.theme().danger)
            .child(reason),
        width,
    )
}
