//! A child window sits above everything the window paints. Give input to
//! the window at once, but only put the child away after its picture has
//! been drawn underneath it. Closing the overlay drops the pending capture.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    AppContext as _, Bounds, Context, Focusable as _, HitboxId, Pixels, RenderImage, Task, Window,
};
use tokio::sync::oneshot;

use super::PreviewPanel;

/// Layout visits the page, the dialog and then the deferred popup.
/// Only the last prepaint's hitbox belongs to the rendered frame.
#[derive(Default)]
pub(super) struct Clipping {
    pub(super) page: Cell<Bounds<Pixels>>,
    pub(super) probe: Cell<Option<HitboxId>>,
}

#[derive(Default)]
pub(super) struct Overlay {
    pub(super) clipping: Option<Rc<Clipping>>,
    taking: Option<Task<()>>,
    pub(super) image: Option<Arc<RenderImage>>,
}

impl PreviewPanel {
    /// A menu and a script dialog can be open together. Only the last one
    /// to close gives the native child back its input.
    pub(super) fn sync_overlay(&mut self, cx: &mut Context<Self>) {
        let mut session = self.session.borrow_mut();
        let dialog = session.dialog_over_child();
        if dialog && !self.idle.selected {
            // A pending prompt goes with its tab. Keep its picture for
            // when the user comes back, but never leave the child on top.
            session.set_shown(false);
            self.restore_child = false;
            return;
        }
        let covered = self.idle.selected && (!self.shown || dialog);
        if !covered {
            let closed = self.overlay.take().is_some();
            if closed {
                session.cover(None);
            }
            session.set_shown(self.shown);
            self.restore_child = self.shown && (closed || self.restore_child);
            return;
        }
        // WebView2 can defer CapturePreview until a script dialog is
        // answered. Clip the child around the card and any menu above it.
        if dialog && self.overlay.as_ref().is_none_or(|o| o.image.is_none()) {
            self.restore_child = false;
            self.overlay = Some(Overlay {
                clipping: Some(Rc::default()),
                ..Overlay::default()
            });
            session.set_shown(true);
            return;
        }
        // An agent can answer the dialog while the menu is still open.
        // Switch from clipping to the usual menu picture in that case.
        if self.overlay.as_ref().is_some_and(|o| o.clipping.is_none()) {
            return;
        }
        self.restore_child = false;
        let mut overlay = Overlay::default();
        if session.page_shows() {
            let (answer, picture) = oneshot::channel();
            session.cover(Some(answer));
            overlay.taking = Some(cx.spawn(async move |this, cx| {
                let timer = cx.background_executor().timer(Duration::from_secs(1));
                let image = tokio::select! {
                    bytes = picture => match bytes {
                        Ok(Ok(bytes)) => cx.background_spawn(async move { decode(&bytes) }).await,
                        _ => None,
                    },
                    () = timer => None,
                };
                let _ = this.update(cx, |this, cx| {
                    if let Some(overlay) = &mut this.overlay {
                        // If capture failed the overlay must still be usable.
                        if image.is_none() {
                            this.session.borrow_mut().hide_for_overlay();
                        }
                        overlay.image = image;
                        cx.notify();
                    }
                });
            }));
        } else {
            // Do not show a view that is starting up through an open menu.
            session.hide_for_overlay();
        }
        self.overlay = Some(overlay);
    }

    pub(super) fn restore_child_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.restore_child) {
            // Move focus off the prompt before its input leaves the tree.
            // Otherwise GPUI can move it to the workspace in the meantime.
            if self.dialog_input.focus_handle(cx).is_focused(window) {
                window.focus(&self.focus, cx);
            }
            // A popover can return GPUI focus only after this frame. Do
            // not take it from the address bar, another tab or another app.
            cx.on_next_frame(window, |this, window, cx| {
                if this.shown
                    && this.overlay.is_none()
                    && window.is_window_active()
                    && this.session.borrow().page_shows()
                    && this.focus.is_focused(window)
                {
                    this.focus_page(window, cx);
                }
            });
        }
    }
}

/// GPUI's image atlas takes BGRA, at the device resolution WebView2 gave us.
fn decode(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut pixels = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}
