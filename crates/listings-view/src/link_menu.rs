//! The menu of a right-clicked link on the pages: opening it in tern, when
//! tern can show it, or in the browser. The app keeps it over its window and
//! opens the link, through [`Host`].

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;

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

/// What keeps the menu and opens its link.
pub trait Host: Sized + 'static {
    fn link_menu(&mut self) -> &mut Option<LinkMenu>;
    fn open_link_in(
        &mut self,
        href: &str,
        place: OpenIn,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

/// Shows the menu of the link to `href` at `position`. `in_tern` is whether
/// tern can show what it leads to.
pub fn show<H: Host>(
    host: &mut H,
    href: String,
    in_tern: bool,
    position: Point<Pixels>,
    window: &mut Window,
    cx: &mut Context<H>,
) {
    let view = cx.weak_entity();
    let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
        let t = t(cx);
        let item = |label: &'static str, place: OpenIn| {
            let (view, href) = (view.clone(), href.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                // The host outlives its menus.
                let _ = view.update(cx, |host, cx| host.open_link_in(&href, place, window, cx));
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
    let dismissed = cx.subscribe(&menu, |host, _, _: &DismissEvent, cx| {
        *host.link_menu() = None;
        cx.notify();
    });
    *host.link_menu() = Some(LinkMenu {
        menu,
        position,
        _dismissed: dismissed,
    });
    cx.notify();
}

impl LinkMenu {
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
