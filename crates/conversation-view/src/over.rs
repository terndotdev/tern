//! What a conversation has open over the whole window: the image viewer, and the menu of an
//! image or of a message. It is drawn where the conversation is, and not under what covers that.

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::*;
use tern_conversation::image_viewer::{self as logic, ImageFacts};

use crate::images::{ImageAsk, Images, Items, image_menu};
use crate::viewer::{self, Close, ImageViewer};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub struct Over {
    viewer: Option<Viewer>,
    menu: Option<Menu>,
}

struct Viewer {
    view: Entity<ImageViewer>,
    /// Where the keys go back to as it closes.
    before: FocusHandle,
    _closes: Subscription,
}

struct Menu {
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
    _closes: Subscription,
}

/// What an image goes by in the conversation that it shows in.
pub struct Within {
    pub images: Images,
    /// The folder of its thread, for a path from there.
    pub folder: Option<SharedString>,
    /// What the keys go to as the viewer closes, where nothing had them before.
    pub home: FocusHandle,
}

impl Over {
    /// Does what the user asked of an image.
    pub fn take(
        &mut self,
        ask: ImageAsk,
        within: Within,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ask {
            ImageAsk::View { items, index } => self.view(items, index, within, window, cx),
            ImageAsk::Menu {
                items,
                index,
                in_viewer,
                position,
            } => {
                let Some(item) = items.get(index) else {
                    return;
                };
                let Within { images, folder, .. } = within;
                let groups = logic::menu_items(ImageFacts {
                    in_viewer,
                    location: item.location.as_ref(),
                    folder: folder.as_deref(),
                    file_here: item.local_file().is_some(),
                });
                let menu = PopupMenu::build(window, cx, |menu, _, cx| {
                    image_menu(menu, &groups, &items, index, folder, &images, cx)
                });
                self.open_menu(menu, position, window, cx);
            }
        }
    }

    /// Opens the viewer at `index` of `items`, in place of one that was open.
    fn view(
        &mut self,
        items: Items,
        index: usize,
        within: Within,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let Within { images, home, .. } = within;
        let before = window.focused(cx).unwrap_or(home);
        let view = cx.new(|cx| ImageViewer::new(items, index, images, cx));
        view.read(cx).focus_handle().focus(window, cx);
        let closes = cx.subscribe_in(&view, window, |this, _, _: &Close, window, cx| {
            if let Some(viewer) = this.viewer.take() {
                viewer.before.focus(window, cx);
            }
            cx.notify();
        });
        self.viewer = Some(Viewer {
            view,
            before,
            _closes: closes,
        });
        cx.notify();
    }

    /// Shows `menu` at `position`, in place of one that was open.
    pub fn open_menu(
        &mut self,
        menu: Entity<PopupMenu>,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        menu.focus_handle(cx).focus(window, cx);
        let closes = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.menu = None;
            // The keys go back to the viewer, if the menu was over it.
            if let Some(viewer) = &this.viewer {
                viewer.view.read(cx).focus_handle().focus(window, cx);
            }
            cx.notify();
        });
        self.menu = Some(Menu {
            view: menu,
            position,
            _closes: closes,
        });
        cx.notify();
    }
}

impl Render for Over {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let viewer = self.viewer.as_ref().map(|viewer| viewer.view.clone());
        let menu = self.menu.as_ref().map(|menu| {
            anchored()
                .position(menu.position)
                .snap_to_window_with_margin(px(8.))
                .child(menu.view.clone())
        });
        // It takes no room among what it is drawn with.
        div()
            .absolute()
            .children(viewer.map(|viewer| deferred(viewer).with_priority(viewer::PRIORITY)))
            // Over the viewer too, whose image it may be about.
            .children(menu.map(|menu| deferred(menu).with_priority(viewer::PRIORITY + 1)))
    }
}
