//! The menu of a message, which `tern_conversation_view::message_menu` builds and the
//! window opens over the conversation. A command step's menu is
//! drawn with its step, in `tern_conversation_view::steps`, and the
//! composer's with its text, in `tern_composer_view::field`.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use gpui_kit::component::menu::PopupMenu;
use tern_conversation::file_links::LinkItem;
use tern_conversation_view::message_menu::{self, MessageTarget};

use super::*;

/// What a message's menu asks of the thread view.
impl message_menu::Host for ThreadView {
    fn open_message_menu(
        &mut self,
        target: MessageTarget,
        link: Option<SharedString>,
        selected: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            message_menu::menu(menu, &target, link.as_ref(), &selected, &view, cx)
        });
        self.asks.send(PaneAsk::Menu(menu, position), cx);
    }

    fn link_items(href: &str, cx: &App) -> Vec<LinkItem> {
        crate::workspace::link_menu(href, cx)
    }

    fn act_on_link(href: &str, item: LinkItem, window: &mut Window, cx: &mut App) {
        crate::workspace::act_on_link(href, item, window, cx)
    }
}
