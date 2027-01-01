//! What the conversations have open over the window: the image viewer, and the menu of an
//! image or of a message. Each has its own, which is drawn where the conversation is.

use super::*;
use crate::thread_view::Opens;

impl Workspace {
    /// Opens over the window what the conversation in `pane` asks for.
    pub(super) fn open_over(
        &mut self,
        (pane, opens): (Pane, Opens),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let over = self.stage.modals.over(pane).clone();
        match opens {
            Opens::Image(ask) => {
                let within = self.stage.conversations.of(pane).read(cx).within(cx);
                over.update(cx, |over, cx| over.take(ask, within, window, cx));
            }
            Opens::Menu(menu, position) => {
                over.update(cx, |over, cx| over.open_menu(menu, position, window, cx));
            }
        }
    }

    /// The conversation in the panel, with what it has open over the window.
    pub(super) fn render_beside(&self) -> AnyElement {
        div()
            .size_full()
            .min_h_0()
            .child(self.stage.conversations.beside.clone())
            .child(self.stage.modals.over(Pane::Beside).clone())
            .into_any_element()
    }
}
