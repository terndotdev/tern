//! The GTK widget snapshot and its GPUI surface, with lifetime and frame
//! updates tied to the browser tab.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::*;
use gtk::graphene::Rect;
use gtk::prelude::*;
use tern_preview::host::{Detail, Frame, HostEvents, PICTURE, Still};
use tern_preview::opening::Presses;
use tern_preview::wheel::SharedWheel;
use tern_protocol::preview_automation::Screenshot;
use tokio::sync::mpsc::{Receiver, Sender};

use super::Shows;
use super::display::{Command, Display};
use super::input;
use super::menu::Menu;
use super::options::Options;
use super::zoom::Zoom;

/// The longest side a page is drawn at.
pub(crate) const MAX_SIZE: i32 = 4096;

enum Capture {
    Live,
    Still,
}

impl Capture {
    /// The area to render, in device pixels.
    fn viewport(self, drawn: &Rect, width: f32, height: f32) -> Option<Rect> {
        // After a resize WebKit can report the new page height while GTK
        // still has the previous frame. Rendering it into a larger texture
        // pads it with transparent pixels. A live view gets the next frame,
        // but a still would keep that blank end until the reader hovered.
        if matches!(self, Self::Still) && !drawn.contains_rect(&Rect::new(0., 0., width, height)) {
            return None;
        }
        // Only the texture needs whole pixels. At a fractional scale the
        // drawing can end partway through the last one.
        Some(Rect::new(0., 0., width.ceil(), height.ceil()))
    }
}

pub(super) struct Surface {
    pub view: webkit6::WebView,
    window: gtk::Window,
    paintable: gtk::WidgetPaintable,
    pub(super) menu: Menu,
    pub(super) clipboard: Option<gtk::gdk::Clipboard>,
    pub(super) zoom: Option<Zoom>,
    pub options: Rc<Options>,
    pub display: Display,
    damage: Sender<()>,
    size: Cell<(i32, i32)>,
    scale: Cell<f32>,
    shown: Cell<bool>,
    window_visible: Cell<bool>,
    focused: Cell<bool>,
    pub pressed_button: Cell<Option<MouseButton>>,
    /// Hears of every button and key.
    pub presses: Rc<Presses>,
    /// Where the wheel goes, when the page shares it, and what hears of the
    /// wheel the page leaves.
    pub wheel: RefCell<Option<(SharedWheel, HostEvents)>>,
}

impl Surface {
    pub fn new(
        view: webkit6::WebView,
        display: Display,
        damage: Sender<()>,
        shows: Shows,
        presses: Rc<Presses>,
    ) -> Self {
        let overlay = gtk::Overlay::builder().child(&view).build();
        let options = Options::new(&overlay, &view);
        let window = gtk::Window::builder()
            .display(&display.gtk)
            .decorated(false)
            .child(&overlay)
            .build();
        let paintable = gtk::WidgetPaintable::new(Some(&overlay));
        let redraw = damage.clone();
        paintable.connect_invalidate_contents(move |_| {
            let _ = redraw.try_send(());
        });
        let redraw = damage.clone();
        paintable.connect_invalidate_size(move |_| {
            let _ = redraw.try_send(());
        });
        Self {
            view,
            window,
            paintable,
            menu: Menu::default(),
            clipboard: matches!(shows, Shows::Tab(_))
                .then(super::clipboard::for_tab)
                .flatten(),
            zoom: matches!(shows, Shows::Tab(_)).then(Zoom::default),
            options,
            display,
            damage,
            size: Cell::default(),
            scale: Cell::new(1.),
            shown: Cell::default(),
            window_visible: Cell::default(),
            focused: Cell::default(),
            pressed_button: Cell::default(),
            presses,
            wheel: RefCell::default(),
        }
    }

    pub fn resize(&self, frame: Frame) {
        let dimension = |value: f32| (value.ceil() as i32).clamp(1, MAX_SIZE);
        let size = (dimension(frame.width), dimension(frame.height));
        if self.size.replace(size) != size {
            self.window.set_default_size(size.0, size.1);
            self.display.send(Command::Resize(size.0, size.1));
            // An unmapped window gets no GTK layout pass. Size the WebView
            // directly without presenting the window or taking focus.
            if !self.view.is_mapped() {
                self.view.allocate(size.0, size.1, -1, None);
            }
        }
    }

    pub(super) fn redraw(&self) {
        let _ = self.damage.try_send(());
    }

    pub(super) fn set_viewport_scale(&self, scale: f64) {
        use webkit6::prelude::WebViewExt as _;
        let scale = self.zoom.as_ref().map_or(scale, |zoom| zoom.fit(scale));
        self.view.set_zoom_level(scale);
    }

    fn set_scale(&self, scale: f32) {
        if self.scale.replace(scale) != scale {
            let _ = self.damage.try_send(());
        }
    }

    pub fn set_dark(&self, dark: bool) {
        set_dark(&gtk::Settings::for_display(&self.display.gtk), dark);
        // WebKit observes the app's default GTK settings for page media
        // queries. The private display settings above style the tab widgets.
        if let Some(settings) = gtk::Settings::default() {
            set_dark(&settings, dark);
        }
    }

    pub fn show(self: &Rc<Self>, shown: bool) {
        self.shown.set(shown);
        self.sync_window();
    }

    fn sync_window(self: &Rc<Self>) {
        if self.visible() {
            if !self.window.is_visible() {
                self.window.present();
                let _ = self.damage.try_send(());
            }
        } else if self.window.is_visible() {
            self.menu.close();
            if let Some(zoom) = &self.zoom {
                zoom.pinch(TouchPhase::Ended, 0.);
            }
            self.focus(false);
            self.window.set_visible(false);
            let _ = self.damage.try_send(());
        }
    }

    pub fn visible(&self) -> bool {
        self.shown.get() && self.window_visible.get()
    }

    pub fn focus(self: &Rc<Self>, focus: bool) {
        let focus = focus && self.visible();
        if self.clipboard.is_some() {
            super::clipboard::focus(self, focus);
        }
        if self.focused.replace(focus) == focus {
            return;
        }
        if focus {
            self.view.grab_focus();
        } else {
            self.pressed_button.set(None);
            self.options.close();
        }
        self.display.send(Command::Focus(focus));
    }

    pub fn focused(&self) -> bool {
        self.focused.get()
    }

    fn image(&self) -> Option<Arc<RenderImage>> {
        let (bgra, width, height, _) = self.pixels(Capture::Live)?;
        let image = image::RgbaImage::from_raw(width, height, bgra)?;
        Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
    }

    /// The pixels of `part` of the page, in points from its top left, as many
    /// as the page is drawn with.
    pub fn still(&self, part: Frame) -> Option<Still> {
        // WidgetPaintable can stretch its previous image to the requested
        // size. In that case even the render node would have the new bounds.
        let image = (
            self.paintable.intrinsic_width(),
            self.paintable.intrinsic_height(),
        );
        if image != self.size.get() || image != (self.view.width(), self.view.height()) {
            return None;
        }
        let (bgra, width, height, scale) = self.pixels(Capture::Still)?;
        let side = |value: f32, most: u32| ((value * scale).round().max(0.) as u32).min(most);
        let (left, top) = (side(part.x, width), side(part.y, height));
        let right = side(part.x + part.width, width);
        let bottom = side(part.y + part.height, height);
        if right <= left || bottom <= top {
            return None;
        }
        let row = width as usize * 4;
        let mut pixels = Vec::with_capacity((right - left) as usize * (bottom - top) as usize * 4);
        for scanline in bgra
            .chunks(row)
            .skip(top as usize)
            .take((bottom - top) as usize)
        {
            pixels.extend_from_slice(scanline.get(left as usize * 4..right as usize * 4)?);
        }
        // What is past the page as drawn is cut off, and the still says so.
        let point = |pixels: u32| pixels as f32 / scale;
        Some(Still {
            width: right - left,
            height: bottom - top,
            pixels,
            part: Frame {
                x: point(left),
                y: point(top),
                width: point(right - left),
                height: point(bottom - top),
            },
        })
    }

    /// The page as drawn now: its blue, green, red and alpha bytes, its width
    /// and height in pixels, and how many pixels it has to a point.
    fn pixels(&self, capture: Capture) -> Option<(Vec<u8>, u32, u32, f32)> {
        if !self.visible() || !self.view.is_mapped() {
            return None;
        }
        let width = self.view.width() as f32;
        let height = self.view.height() as f32;
        if width < 1. || height < 1. {
            return None;
        }
        let scale = self.scale.get().min(MAX_SIZE as f32 / width.max(height));
        let snapshot = gtk::Snapshot::new();
        snapshot.scale(scale, scale);
        self.paintable
            .snapshot(&snapshot, f64::from(width), f64::from(height));
        let node = snapshot.to_node()?;
        let pixels = capture.viewport(&node.bounds(), width * scale, height * scale)?;
        let texture = self.window.renderer()?.render_texture(&node, Some(&pixels));
        let mut downloader = gtk::gdk::TextureDownloader::new(&texture);
        downloader.set_format(gtk::gdk::MemoryFormat::B8g8r8a8);
        let (bytes, stride) = downloader.download_bytes();
        let (width, height) = (texture.width() as u32, texture.height() as u32);
        let row = width as usize * 4;
        let bgra = if stride == row {
            bytes.as_ref().to_vec()
        } else {
            let mut bgra = Vec::with_capacity(row * height as usize);
            for scanline in bytes.as_ref().chunks(stride).take(height as usize) {
                bgra.extend_from_slice(scanline.get(..row)?);
            }
            bgra
        };
        Some((bgra, width, height, scale))
    }
}

/// `texture` as a PNG in base64, no larger than [`PICTURE`] unless `full`.
pub(super) fn png(texture: &gtk::gdk::Texture, detail: Detail) -> Option<Screenshot> {
    let mut png = texture.save_to_png_bytes().to_vec();
    let (mut width, mut height) = (
        u32::try_from(texture.width()).ok()?,
        u32::try_from(texture.height()).ok()?,
    );
    if detail == Detail::Capped && width.max(height) > PICTURE {
        let small = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
            .ok()?
            .thumbnail(PICTURE, PICTURE);
        (width, height) = (small.width(), small.height());
        let mut out = std::io::Cursor::new(Vec::new());
        small.write_to(&mut out, image::ImageFormat::Png).ok()?;
        png = out.into_inner();
    }
    Some(Screenshot {
        data: STANDARD.encode(png),
        width,
        height,
    })
}

fn set_dark(settings: &gtk::Settings, dark: bool) {
    const COLOR_SCHEME: &str = "gtk-interface-color-scheme";
    let scheme = if dark { "dark" } else { "light" };
    if let Some(value) = settings
        .find_property(COLOR_SCHEME)
        .and_then(|property| gtk::glib::EnumClass::with_type(property.value_type()))
        .and_then(|values| values.to_value_by_nick(scheme))
    {
        settings.set_property_from_value(COLOR_SCHEME, &value);
        // Older WebKitGTK 2.54 releases read the new property but still
        // listen for changes on the theme name.
        settings.notify("gtk-theme-name");
    } else {
        settings.set_gtk_application_prefer_dark_theme(dark);
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        use webkit6::prelude::WebViewExt as _;
        self.options.close();
        self.view.stop_loading();
        self.window.destroy();
    }
}

pub(crate) struct Page {
    surface: Weak<Surface>,
    image: Rc<RefCell<Option<Arc<RenderImage>>>>,
}

/// Consumed when the panel starts listening for damage.
pub(crate) struct PendingPage {
    surface: Weak<Surface>,
    invalidated: Receiver<()>,
}

impl PendingPage {
    pub(super) fn new(surface: Weak<Surface>, invalidated: Receiver<()>) -> Self {
        Self {
            surface,
            invalidated,
        }
    }

    pub(crate) fn attach<T: 'static>(
        self,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> (Page, Task<()>, [Subscription; 3]) {
        let mut invalidated = self.invalidated;
        let page = Page {
            surface: self.surface,
            image: Rc::default(),
        };
        let surface = page.surface.clone();
        let image = page.image.clone();
        let damage = cx.spawn_in(window, async move |this, cx| {
            while invalidated.recv().await.is_some() {
                let result = this.update_in(cx, |_, window, cx| {
                    let next = surface.upgrade().and_then(|surface| {
                        Menu::show(&surface, window, cx);
                        surface.image()
                    });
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
        let surface = page.surface.clone();
        let visibility = window.observe_window_visibility(move |visibility, _, _| {
            if let Some(surface) = surface.upgrade() {
                surface.window_visible.set(visibility.is_visible());
                surface.sync_window();
            }
        });
        if let Some(surface) = page.surface.upgrade() {
            surface.window_visible.set(window.is_visible());
        }
        let surface = page.surface.clone();
        let activation = cx.observe_window_activation(window, move |_, window, _| {
            if !window.is_window_active()
                && let Some(surface) = surface.upgrade()
            {
                surface.menu.close();
                surface.focus(false);
                surface.redraw();
            }
        });
        let image = page.image.clone();
        let release = cx.on_release(move |_, cx| {
            if let Some(old) = image.take() {
                tern_ui::textures::drop_image(old, cx);
            }
        });
        (page, damage, [visibility, activation, release])
    }
}

impl Page {
    /// A discarded tab outlives its raster and the release subscription.
    pub(crate) fn release(&self, cx: &mut App) {
        if let Some(old) = self.image.take() {
            tern_ui::textures::drop_image(old, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn test_image(&self) -> Option<Arc<RenderImage>> {
        self.image.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn test_zoom(&self) -> Option<f64> {
        use webkit6::prelude::WebViewExt as _;
        Some(self.surface.upgrade()?.view.zoom_level())
    }

    #[cfg(test)]
    pub(crate) fn test_menu_shown(&self) -> bool {
        self.surface
            .upgrade()
            .is_some_and(|surface| surface.menu.is_shown())
    }

    #[cfg(test)]
    pub(crate) fn test_copy_shown(&self) -> bool {
        self.surface
            .upgrade()
            .is_some_and(|surface| surface.menu.offers_copy())
    }

    #[cfg(test)]
    pub(crate) fn test_options_shown(&self) -> bool {
        self.surface
            .upgrade()
            .is_some_and(|surface| surface.options.is_shown())
    }

    /// The page, which tells `place` where it is each time it is laid out.
    pub(crate) fn element(
        &self,
        place: impl Fn(Frame) + 'static,
        focus: FocusHandle,
    ) -> AnyElement {
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let placed = bounds.clone();
        let image = self.image.clone();
        let surface = self.surface.clone();
        let dragged = surface.clone();
        let page = canvas(
            move |rect, window, _| {
                placed.set(rect);
                if let Some(surface) = surface.upgrade() {
                    surface.set_scale(window.scale_factor());
                }
                let clip = rect.intersect(&window.content_mask().bounds);
                place(Frame {
                    x: f32::from(rect.origin.x),
                    y: f32::from(rect.origin.y),
                    width: f32::from(rect.size.width),
                    height: f32::from(rect.size.height),
                });
                let pinch = surface
                    .upgrade()
                    .filter(|surface| surface.zoom.is_some())
                    .map(|_| window.insert_hitbox(clip, HitboxBehavior::Normal));
                (clip, pinch)
            },
            move |rect, (clip, pinch), window, _| {
                if let Some(hitbox) = pinch {
                    input::pinch(dragged.clone(), hitbox, window);
                }
                if let Some(image) = image.borrow().clone() {
                    let _ = window.paint_image(clip, rect, Corners::default(), image, 0, false);
                }
                input::follow_drag(dragged.clone(), rect, window);
            },
        )
        .size_full();
        input::element(self.surface.clone(), focus, bounds)
            .child(page)
            .children(
                self.surface
                    .upgrade()
                    .and_then(|surface| surface.menu.render()),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Capture, MAX_SIZE, Rect};

    #[test]
    fn a_still_waits_for_gtk_to_draw_the_new_height() {
        // #1958: the page and widget were 2,504 pixels tall, but the
        // conversation kept a picture blank below the initial 2,000.
        for (before, after) in [(2_000., 2_504.), (300., 890.)] {
            for scale in [1_f32, 2_f32] {
                let scale = scale.min(MAX_SIZE as f32 / after);
                let (width, height) = (601. * scale, after * scale);
                let old = Rect::new(0., 0., width, before * scale);
                assert!(Capture::Still.viewport(&old, width, height).is_none());
                assert!(Capture::Live.viewport(&old, width, height).is_some());

                let new = Rect::new(0., 0., width, height);
                let area = Capture::Still.viewport(&new, width, height).unwrap();
                assert_eq!((area.width(), area.height()), (width.ceil(), height.ceil()));
            }
        }
    }
}
