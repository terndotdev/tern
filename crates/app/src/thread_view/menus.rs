//! The message menu open over the conversation, which
//! `tern_conversation_view::message_menu` builds. A command step's menu is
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
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, position, dismissed));
        cx.notify();
    }

    fn link_items(href: &str, cx: &App) -> Vec<LinkItem> {
        crate::workspace::link_menu(href, cx)
    }

    fn act_on_link(href: &str, item: LinkItem, window: &mut Window, cx: &mut App) {
        crate::workspace::act_on_link(href, item, window, cx)
    }
}

impl ThreadView {
    /// The menu open over the conversation, if any.
    pub(super) fn render_menu(&self) -> Option<impl IntoElement + use<>> {
        let (menu, position, _) = self.menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(*position)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu.clone()),
            )
            // Over the image viewer too, whose image it may be about.
            .with_priority(super::viewer::PRIORITY + 1),
        )
    }
}
