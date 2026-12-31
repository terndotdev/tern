//! The thread view's images: it opens the viewer and an image's menu over
//! itself, as `tern_conversation_view::images` asks of the view its images
//! show in.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use gpui_kit::component::menu::PopupMenu;
use tern_conversation::image_viewer::{self as logic, ImageFacts};
use tern_conversation_view::images::{
    ImageHost, Items, SentImage, SentImages, ViewerItem, image_menu, server_file_key,
};

use super::*;

#[cfg(test)]
mod tests;

impl ImageHost for ThreadView {
    fn open_viewer(
        &mut self,
        items: Items,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        let restore = window.focused(cx);
        let sent = self.sent_images.clone();
        let thread_view = cx.weak_entity();
        let viewer = cx.new(|cx| viewer::ImageViewer::new(items, index, sent, thread_view, cx));
        viewer.read(cx).focus_handle().focus(window, cx);
        let closed = cx.subscribe_in(
            &viewer,
            window,
            move |this, _, _: &viewer::Close, window, cx| {
                this.close_viewer(window, cx);
            },
        );
        self.viewer = Some((viewer, closed, restore));
        cx.notify();
    }

    fn open_image_menu(
        &mut self,
        items: Items,
        index: usize,
        in_viewer: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = items.get(index).cloned() else {
            return;
        };
        let file_here = item.local_file().is_some();
        let folder = self.conversation.folder().cloned();
        let groups = logic::menu_items(ImageFacts {
            in_viewer,
            location: item.location.as_ref(),
            folder: folder.as_deref(),
            file_here,
        });
        let view = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            image_menu(menu, &groups, &items, index, folder.clone(), &view, cx)
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe_in(&menu, window, |this, _, _: &DismissEvent, window, cx| {
            this.menu = None;
            // Keys go back to the viewer, if the menu was over it.
            if let Some((viewer, _, _)) = &this.viewer {
                viewer.read(cx).focus_handle().focus(window, cx);
            }
            cx.notify();
        });
        self.menu = Some((menu, position, dismissed));
        cx.notify();
    }

    fn sent_images(&self) -> &SentImages {
        &self.sent_images
    }
}

impl ThreadView {
    /// Opens the viewer at the image at `path` that only the server has,
    /// loading until its bytes come ([`Self::server_image_bytes`]).
    pub fn open_server_image(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Read again each time, as the file may have changed.
        self.sent_images
            .borrow_mut()
            .insert(server_file_key(path), SentImage::Loading);
        let items: Items = Rc::from([ViewerItem::server_file(path)]);
        self.open_viewer(items, 0, window, cx);
    }

    /// Takes the bytes of the image at `path` that only the server has, or
    /// why they did not load.
    pub fn server_image_bytes(
        &mut self,
        path: &str,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) {
        self.attachment_bytes(server_file_key(path).to_string(), result, cx);
    }

    /// The image viewer, if it is open. Where the conversation does not show,
    /// as under a maximized panel that opened it, the workspace draws it.
    pub(crate) fn render_viewer(&self) -> Option<impl IntoElement + use<>> {
        let (viewer, _, _) = self.viewer.as_ref()?;
        Some(deferred(viewer.clone()).with_priority(viewer::PRIORITY))
    }

    /// Puts the viewer away, and the focus back where it was.
    pub(super) fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, _, restore)) = self.viewer.take() {
            match restore {
                Some(focus) => focus.focus(window, cx),
                None => self.focus_composer(window, cx),
            }
        }
        cx.notify();
    }
}
