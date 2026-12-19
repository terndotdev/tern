//! What a message of the conversation shows under it while the pointer is
//! on it, the user's and the agent's alike: the row its actions and time sit
//! in, the button that copies it and its time.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::copy_feedback::CopyButton;

use crate::text::t;

/// The hover group of a message, whose actions show while it is pointed at.
pub const MESSAGE_GROUP: &str = "message";

/// The button that copies the message `id` names, its `text`, once it has
/// stopped streaming and says something.
pub fn copy_button(
    id: &SharedString,
    text: &SharedString,
    streaming: bool,
    cx: &App,
) -> Option<CopyButton> {
    (!streaming && !text.is_empty()).then(|| {
        CopyButton::new(
            SharedString::from(format!("copy-{id}")),
            t(cx).copy_tooltip,
            text.clone(),
        )
    })
}

/// The row a message's actions and time sit in. They show while the pointer
/// is on the message, as upstream's do. They keep their room, so the row's
/// height does not change. With an id, the row repaints itself when the
/// pointer comes or goes, without waiting for anything else to repaint it.
pub fn actions(id: &SharedString) -> Stateful<Div> {
    h_flex()
        .id(SharedString::from(format!("actions-{id}")))
        .invisible()
        .group_hover(MESSAGE_GROUP, |style| style.visible())
}

/// When a message last changed, beside its actions.
pub fn time(time: Option<SharedString>, cx: &App) -> Option<Div> {
    let theme = cx.theme();
    time.map(|time| div().px_1().text_color(theme.muted_foreground).child(time))
}
