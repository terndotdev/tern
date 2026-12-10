//! The offscreen GTK widget and its GPUI surface, with lifetime and frame
//! updates tied to the browser tab.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gpui_kit::*;
use gtk::prelude::*;
use tern_preview::host::Frame;
use tern_preview::session::Session;
use tokio::sync::mpsc::{Receiver, Sender};

use super::input;

const MAX_SIZE: i32 = 4096;

pub(super) struct Surface {
    pub view: webkit2gtk::WebView,
    window: gtk::OffscreenWindow,
    damage: Sender<()>,
    size: Cell<(i32, i32)>,
    shown: Cell<bool>,
    window_visible: Cell<bool>,
    focused: Cell<bool>,
    pub pressed_button: Cell<Option<MouseButton>>,
}

impl Surface {
    pub fn new(view: webkit2gtk::WebView, damage: Sender<()>) -> Self {
        let window = gtk::OffscreenWindow::new();
        window.add(&view);
        view.show();
        let redraw = damage.clone();
        window.connect_damage_event(move |_, _| {
            let _ = redraw.try_send(());
            false
        });
        Self {
            view,
            window,
            damage,
            size: Cell::default(),
            shown: Cell::new(false),
            window_visible: Cell::new(false),
            focused: Cell::new(false),
            pressed_button: Cell::default(),
        }
    }

    pub fn resize(&self, frame: Frame) {
        let dimension = |value: f32| (value.ceil() as i32).clamp(1, MAX_SIZE);
        let size = (dimension(frame.width), dimension(frame.height));
        if self.size.replace(size) != size {
            self.view.set_size_request(size.0, size.1);
            self.window.resize(size.0, size.1);
        }
    }

    pub fn show(&self, shown: bool) {
        self.shown.set(shown);
        self.sync_window();
    }

    fn sync_window(&self) {
        if self.shown.get() && self.window_visible.get() {
            if !self.window.is_visible() {
                self.window.show();
                self.view.queue_draw();
            }
        } else if self.window.is_visible() {
            self.focus(false);
            self.window.hide();
            let _ = self.damage.try_send(());
        }
    }

    pub fn visible(&self) -> bool {
        self.shown.get() && self.window_visible.get()
    }

    pub fn focus(&self, focus: bool) {
        let focus = focus && self.visible();
        if self.focused.replace(focus) == focus {
            return;
        }
        if focus {
            self.view.grab_focus();
        } else {
            self.pressed_button.set(None);
        }
        input::focus(&self.view, focus);
    }

    fn image(&self) -> Option<Arc<RenderImage>> {
        if !self.visible() {
            return None;
        }
        let pixbuf = self.window.pixbuf()?;
        let bytes = pixbuf.read_pixel_bytes();
        let (width, height) = (pixbuf.width() as u32, pixbuf.height() as u32);
        let row = (width * pixbuf.n_channels() as u32) as usize;
        let stride = pixbuf.rowstride() as usize;
        let mut bgra = Vec::with_capacity((width * height * 4) as usize);
        for scanline in bytes.as_ref().chunks(stride).take(height as usize) {
            for pixel in scanline
                .get(..row)?
                .chunks_exact(pixbuf.n_channels() as usize)
            {
                bgra.extend([
                    pixel[2],
                    pixel[1],
                    pixel[0],
                    pixel.get(3).copied().unwrap_or(255),
                ]);
            }
        }
        let image = image::RgbaImage::from_raw(width, height, bgra)?;
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        use webkit2gtk::WebViewExt as _;
        self.view.stop_loading();
        // SAFETY: the tab owns this offscreen widget tree. Listeners only
        // hold a Weak<Surface>, and no widget is used after destruction.
        unsafe { self.window.destroy() };
    }
}

pub(crate) struct Page {
    surface: Weak<Surface>,
    image: Rc<RefCell<Option<Arc<RenderImage>>>>,
    invalidated: Option<Receiver<()>>,
}

impl Page {
    pub(super) fn new(surface: Weak<Surface>, invalidated: Receiver<()>) -> Self {
        Self {
            surface,
            image: Rc::default(),
            invalidated: Some(invalidated),
        }
    }

    pub(crate) fn attach<T: 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> (Task<()>, [Subscription; 2]) {
        let mut invalidated = self.invalidated.take().expect("one surface per tab");
        let surface = self.surface.clone();
        let image = self.image.clone();
        let damage = cx.spawn_in(window, async move |this, cx| {
            while invalidated.recv().await.is_some() {
                let result = this.update_in(cx, |_, window, cx| {
                    let next = surface.upgrade().and_then(|surface| surface.image());
                    if let Some(old) = image.replace(next) {
                        let _ = window.drop_image(old);
                    }
                    cx.notify();
                });
                if result.is_err() {
                    break;
                }
            }
        });
        let surface = self.surface.clone();
        let visibility = window.observe_window_visibility(move |visibility, _, _| {
            if let Some(surface) = surface.upgrade() {
                surface.window_visible.set(visibility.is_visible());
                surface.sync_window();
            }
        });
        if let Some(surface) = self.surface.upgrade() {
            surface.window_visible.set(window.is_visible());
        }
        let image = self.image.clone();
        let release = cx.on_release(move |_, cx| {
            if let Some(old) = image.take() {
                cx.drop_image(old, None);
            }
        });
        (damage, [visibility, release])
    }

    #[cfg(test)]
    pub(crate) fn test_image(&self) -> Option<Arc<RenderImage>> {
        self.image.borrow().clone()
    }

    pub(crate) fn element(&self, session: Rc<RefCell<Session>>, focus: FocusHandle) -> AnyElement {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let place = bounds.clone();
        let image = self.image.clone();
        let page = canvas(
            move |rect, window, _| {
                place.set(rect);
                let clip = rect.intersect(&window.content_mask().bounds);
                session.borrow_mut().set_frame(Some(Frame {
                    x: f32::from(rect.origin.x),
                    y: f32::from(rect.origin.y),
                    width: f32::from(rect.size.width),
                    height: f32::from(rect.size.height),
                }));
                clip
            },
            move |rect, clip, window, _| {
                if let Some(image) = image.borrow().clone() {
                    let _ = window.paint_image(clip, rect, Corners::default(), image, 0, false);
                }
            },
        )
        .size_full();
        input::element(self.surface.clone(), focus, bounds)
            .child(page)
            .into_any_element()
    }
}
