//! What the conversations ask of the window, and what each has open over it: the image viewer,
//! and the menu of an image or of a message. That is drawn where the conversation is.

use super::*;
use crate::thread_view::PaneAsk;

impl Workspace {
    /// Does what the conversation in `pane` asks.
    pub(super) fn take_ask(
        &mut self,
        (pane, ask): (Pane, PaneAsk),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let over = self.stage.modals.over(pane).clone();
        match ask {
            PaneAsk::Image(ask) => {
                let within = self.stage.conversations.of(pane).read(cx).within(cx);
                over.update(cx, |over, cx| over.take(ask, within, window, cx));
            }
            PaneAsk::Menu(menu, position) => {
                over.update(cx, |over, cx| over.open_menu(menu, position, window, cx));
            }
            PaneAsk::LoadAttachment(id) => {
                if let Some(backend) = self.backend() {
                    backend.load_attachment(id);
                }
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
