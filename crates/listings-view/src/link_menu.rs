//! The menu of a right-clicked link on the pages: opening it in tern, when
//! tern can show it, or in the browser. The app keeps it over its window and
//! opens the link, as it asks by [`Asks`].

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use tern_ui::Sends;

use crate::text::t;

/// Where a link's menu opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenIn {
    Tern,
    Browser,
}

/// A link's menu, while it shows.
pub struct LinkMenu {
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    _dismissed: Subscription,
}

/// To open the link to `href` there.
pub struct OpenLink {
    pub href: String,
    pub place: OpenIn,
}

/// The menu closed.
pub struct Closed;

/// What the menu asks of the app.
pub struct Asks {
    open: Sends<OpenLink>,
    closed: Sends<Closed>,
}

impl Asks {
    pub fn new(open: Sends<OpenLink>, closed: Sends<Closed>) -> Self {
        Self { open, closed }
    }
}

impl LinkMenu {
    /// The menu of the link to `href` at `position`, which has the keys from now on.
    /// `in_tern` is whether tern can show what it leads to.
    pub fn new(
        href: String,
        in_tern: bool,
        position: Point<Pixels>,
        asks: Asks,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let Asks { open, closed } = asks;
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            let t = t(cx);
            let item = |label: &'static str, place: OpenIn| {
                let (open, href) = (open.clone(), href.clone());
                PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    let href = href.clone();
                    open.send(OpenLink { href, place }, cx);
                })
            };
            let menu = if in_tern {
                menu.item(item(t.link_open_in_tern, OpenIn::Tern))
            } else {
                menu
            };
            menu.item(item(t.link_open_in_browser, OpenIn::Browser))
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, move |_, _: &DismissEvent, cx| {
            closed.send(Closed, cx);
        });
        Self {
            menu,
            position,
            _dismissed: dismissed,
        }
    }

    /// The menu over everything else, inside the window.
    pub fn render(&self) -> impl IntoElement + use<> {
        deferred(
            anchored()
                .position(self.position)
                .snap_to_window_with_margin(px(8.))
                .child(self.menu.clone()),
        )
    }
}
