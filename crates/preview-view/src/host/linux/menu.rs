//! WebKit's native popover would be on the private GTK display. Wait for
//! WebKit to offer a nonempty menu after the page handles contextmenu,
//! then show the actions the tab can perform in the GPUI window.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use gtk::gio::prelude::ActionExt as _;
use webkit6::{ContextMenuAction as Action, prelude::WebViewExt as _};

use super::clipboard;
use super::page::Surface;
use super::signals::State;
use crate::text::t;

#[derive(Default)]
pub(super) struct Menu {
    click: RefCell<Option<(Point<Pixels>, FocusHandle)>>,
    pending: RefCell<Option<Request>>,
    shown: RefCell<Option<Shown>>,
}

struct Request {
    position: Point<Pixels>,
    focus: FocusHandle,
    link: Option<(String, String)>,
    actions: Vec<Action>,
}

struct Shown {
    #[cfg(test)]
    has_copy: bool,
    menu: Entity<PopupMenu>,
    position: Point<Pixels>,
    _dismissed: Subscription,
}

impl Menu {
    pub(super) fn connect(surface: &Rc<Surface>, state: Rc<State>) {
        let weak = Rc::downgrade(surface);
        surface.view.connect_context_menu(move |_, menu, hit| {
            if let Some(surface) = weak.upgrade()
                && let Some((position, focus)) = surface.menu.click.take()
            {
                // WebKitGTK 2.54 can still send the previous hit test after
                // preventDefault(). The empty proposal belongs to this click.
                if menu.n_items() == 0 {
                    return true;
                }
                let link = hit.link_uri().and_then(|uri| state.menu_link(&uri));
                let actions = menu
                    .items()
                    .iter()
                    .filter(|item| item.gaction().is_some_and(|action| action.is_enabled()))
                    .map(|item| item.stock_action())
                    .filter(|action| *action != Action::Cut || surface.clipboard.is_none())
                    .collect();
                surface.menu.pending.replace(Some(Request {
                    position,
                    focus,
                    link,
                    actions,
                }));
                surface.redraw();
            }
            true
        });
        let weak = Rc::downgrade(surface);
        surface.view.connect_load_changed(move |_, event| {
            if event == webkit6::LoadEvent::Started
                && let Some(surface) = weak.upgrade()
            {
                clipboard::blur(&surface);
                surface.menu.close();
                surface.redraw();
            }
        });
    }

    pub(super) fn press(&self, event: &MouseDownEvent, focus: &FocusHandle) {
        self.close();
        if event.button == MouseButton::Right {
            self.click.replace(Some((event.position, focus.clone())));
        }
    }

    pub(super) fn close(&self) {
        self.click.take();
        self.pending.take();
        self.shown.take();
    }

    pub(super) fn show<T: 'static>(
        surface: &Rc<Surface>,
        window: &mut Window,
        cx: &mut Context<T>,
    ) {
        let Some(request) = surface.menu.pending.take() else {
            return;
        };
        if !surface.visible() || !request.focus.is_focused(window) {
            return;
        }
        #[cfg(test)]
        let has_copy = request.actions.contains(&Action::Copy);
        let menu = PopupMenu::build(window, cx, |menu, _, cx| {
            let t = t(cx);
            let mut menu = menu.action_context(request.focus);
            let mut has_content_action = false;
            if let Some((uri, address)) = request.link {
                has_content_action = true;
                let view = surface.view.clone();
                menu = menu
                    .item(PopupMenuItem::new(t.open_link).on_click(move |_, _, _| {
                        view.load_uri(&uri);
                    }))
                    .item(PopupMenuItem::new(t.copy_link).on_click(move |_, _, cx| {
                        clipboard::cancel();
                        cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                    }));
            }
            for (action, label, command) in [
                (Action::Cut, t.cut, "Cut"),
                (Action::Copy, t.copy, "Copy"),
                (Action::Paste, t.paste, "Paste"),
                (Action::SelectAll, t.select_all, "SelectAll"),
            ] {
                if request.actions.contains(&action) {
                    has_content_action = true;
                    let tab = Rc::downgrade(surface);
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        if let Some(tab) = tab.upgrade() {
                            clipboard::edit(&tab, command, cx);
                        }
                    }));
                }
            }
            if has_content_action {
                menu = menu.separator();
            }
            if surface.zoom.as_ref().is_some_and(|zoom| zoom.changed()) {
                let weak = Rc::downgrade(surface);
                menu = menu.item(PopupMenuItem::new(t.zoom_reset).on_click(move |_, _, _| {
                    if let Some(surface) = weak.upgrade()
                        && let Some(zoom) = &surface.zoom
                    {
                        surface.view.set_zoom_level(zoom.reset());
                    }
                }));
            }
            if surface.view.can_go_back() {
                let view = surface.view.clone();
                menu =
                    menu.item(PopupMenuItem::new(t.back).on_click(move |_, _, _| view.go_back()));
            }
            if surface.view.can_go_forward() {
                let view = surface.view.clone();
                menu = menu
                    .item(PopupMenuItem::new(t.forward).on_click(move |_, _, _| view.go_forward()));
            }
            let view = surface.view.clone();
            menu.item(PopupMenuItem::new(t.refresh).on_click(move |_, _, _| view.reload()))
        });
        menu.focus_handle(cx).focus(window, cx);
        let weak = Rc::downgrade(surface);
        let dismissed = cx.subscribe(&menu, move |_, _, _: &DismissEvent, cx| {
            if let Some(surface) = weak.upgrade() {
                surface.menu.close();
                cx.notify();
            }
        });
        surface.menu.shown.replace(Some(Shown {
            #[cfg(test)]
            has_copy,
            menu,
            position: request.position,
            _dismissed: dismissed,
        }));
    }

    #[cfg(test)]
    pub(super) fn is_shown(&self) -> bool {
        self.shown.borrow().is_some()
    }

    #[cfg(test)]
    pub(super) fn offers_copy(&self) -> bool {
        self.shown
            .borrow()
            .as_ref()
            .is_some_and(|menu| menu.has_copy)
    }

    pub(super) fn render(&self) -> Option<AnyElement> {
        let shown = self.shown.borrow();
        let shown = shown.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(shown.position)
                    .snap_to_window_with_margin(px(8.))
                    .child(shown.menu.clone()),
            )
            .into_any_element(),
        )
    }
}
