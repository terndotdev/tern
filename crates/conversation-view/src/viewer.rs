//! The image viewer over the window, ported from upstream's
//! `ExpandedImageDialog.tsx` and `ZoomableImage.tsx`
//! (`upstream/apps/web/src/components/chat`): the image as large as fits on
//! the shared dialog backdrop, its name and place among its images under
//! it, arrows on either side and a close button in the corner.
//!
//! A click zooms in and out, a scroll or a pinch zooms at the pointer, and a
//! drag pans. Upstream's scroll pans and zooms only with Control. Left and
//! Right step through the images, Escape closes it, and so does a click on the
//! empty area around the image, but not a drag that ends there. `docs/ui.md`
//! presents it as a dialog: it covers the window and dims what is behind it.

use std::collections::HashMap;

use gpui_kit::component::TITLE_BAR_HEIGHT;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::image_viewer::{
    self as logic, Arrow, EmptyPress, Extent, Gallery, ZoomView,
};
use tern_conversation::mermaid::Palette;

use crate::text::t;
use tern_core::label_text::composed;
use tern_ui::look::{self, Lucide, Spinner, VIEWER_BUTTON, viewer_button};

use crate::images::{
    self, FrameBounds, ImageHost, Items, Loaded, Picture, SentImages, Source, ViewerItem,
};
use crate::mermaid;

#[cfg(test)]
mod tests;

/// The key context the viewer's keys are bound in.
pub const CONTEXT: &str = "ImageViewer";

/// Paints over the conversation and its panels, under dialogs (10 and up)
/// and the menus opened over it.
pub const PRIORITY: usize = 8;

/// The space around the viewer's box: upstream's `pt-6`, `pb-6` and `px-4`.
const EDGE: f32 = 24.;
const SIDE: f32 = 16.;

actions!(
    image_viewer,
    [
        CloseImageViewer,
        ViewerLeft,
        ViewerRight,
        ViewerUp,
        ViewerDown,
        ToggleZoom,
        ZoomIn,
        ZoomOut,
        ResetZoom,
    ]
);

/// Binds the viewer's keys, upstream's: arrows pan a zoomed image or step
/// through the images, Enter and Space zoom in and out, `+`, `-` and `0`
/// zoom, and Escape closes. They are the viewer's own, as a text field's
/// are, so the keyboard settings leave them.
pub fn init(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", CloseImageViewer, context),
        KeyBinding::new("left", ViewerLeft, context),
        KeyBinding::new("right", ViewerRight, context),
        KeyBinding::new("up", ViewerUp, context),
        KeyBinding::new("down", ViewerDown, context),
        KeyBinding::new("enter", ToggleZoom, context),
        KeyBinding::new("space", ToggleZoom, context),
        KeyBinding::new("=", ZoomIn, context),
        KeyBinding::new("shift-=", ZoomIn, context),
        KeyBinding::new("+", ZoomIn, context),
        KeyBinding::new("-", ZoomOut, context),
        KeyBinding::new("0", ResetZoom, context),
    ]);
}

/// Asks the conversation to put the viewer away.
pub struct Close;

/// An image being read for the viewer.
enum Load {
    Reading(#[allow(dead_code)] Task<()>),
    Ready(Loaded),
    Failed,
}

/// A press on the image that may become a drag.
#[derive(Clone, Copy)]
struct Drag {
    start: Point<Pixels>,
    scroll: (f32, f32),
    moved: bool,
}

pub struct ImageViewer<V: 'static> {
    items: Items,
    gallery: Gallery,
    loads: HashMap<usize, Load>,
    /// The colors a diagram on screen is drawn in, the theme's.
    colors: Option<Palette>,
    /// A diagram as it was in the colors of the theme before, by its index,
    /// which shows until it is drawn in the new ones.
    outdated: Option<(usize, Loaded)>,
    /// How the image on screen is zoomed, for the index it belongs to.
    view: Option<(usize, ZoomView)>,
    press: EmptyPress,
    drag: Option<Drag>,
    frame: FrameBounds,
    sent: SentImages,
    /// The view it opens over, which opens an image's menu.
    host: WeakEntity<V>,
    focus: FocusHandle,
}

impl<V: ImageHost> EventEmitter<Close> for ImageViewer<V> {}

impl<V: ImageHost> ImageViewer<V> {
    pub fn new(
        items: Items,
        index: usize,
        sent: SentImages,
        host: WeakEntity<V>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The images it read go with it, however it goes: closed, or another
        // opened in its place.
        cx.on_release(|this, cx| {
            for index in this.loads.keys().copied().collect::<Vec<_>>() {
                this.let_go(index, cx);
            }
            this.let_go_of_outdated(cx);
        })
        .detach();
        Self {
            gallery: Gallery::new(items.len(), index),
            items,
            loads: HashMap::new(),
            colors: None,
            outdated: None,
            view: None,
            press: EmptyPress::default(),
            drag: None,
            frame: FrameBounds::default(),
            sent,
            host,
            focus: cx.focus_handle(),
        }
    }

    /// Where the viewer's keys go.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// The sent images it steps through, by attachment id.
    pub fn sent_ids(&self) -> impl Iterator<Item = &SharedString> {
        self.items.iter().filter_map(|item| match &item.source {
            Source::Sent(id) => Some(id),
            _ => None,
        })
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(Close);
    }

    /// Starts reading the image at `index`, unless it is read or being read.
    fn ensure_loaded(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.loads.contains_key(&index) {
            return;
        }
        let Some(item) = self.items.get(index) else {
            return;
        };
        // A sent image still being fetched is asked for again next frame.
        let Some(task) = images::load(item, &self.sent, cx) else {
            return;
        };
        let reading = cx.spawn(async move |this, cx| {
            let loaded = task.await;
            let _ = this.update(cx, |this, cx| {
                let load = match loaded {
                    Some(loaded) => {
                        this.let_go_of_outdated(cx);
                        Load::Ready(loaded)
                    }
                    None => Load::Failed,
                };
                this.loads.insert(index, load);
                cx.notify();
            });
        });
        self.loads.insert(index, Load::Reading(reading));
    }

    /// Has the diagram at `index` drawn again once the theme's colors are
    /// others than it was drawn in.
    fn follow_theme(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.items.get(index).is_some_and(ViewerItem::is_diagram) {
            return;
        }
        let colors = mermaid::palette(cx);
        if self.colors.as_ref() == Some(&colors) {
            return;
        }
        self.colors = Some(colors);
        if let Some(Load::Ready(loaded)) = self.loads.remove(&index) {
            self.let_go_of_outdated(cx);
            self.outdated = Some((index, loaded));
        }
    }

    fn let_go_of_outdated(&mut self, cx: &mut App) {
        if let Some((_, loaded)) = self.outdated.take() {
            images::release(loaded, cx);
        }
    }

    /// Lets go of the image at `index`, read or still being read.
    fn let_go(&mut self, index: usize, cx: &mut App) {
        if let Some(Load::Ready(loaded)) = self.loads.remove(&index) {
            images::release(loaded, cx);
        }
    }

    /// Lets go of the images it stepped away from, each of which takes as
    /// much memory as it has pixels.
    fn let_go_of_others(&mut self, index: usize, cx: &mut App) {
        let others: Vec<_> = (self.loads.iter())
            .filter(|(at, load)| **at != index && !matches!(load, Load::Failed))
            .map(|(at, _)| *at)
            .collect();
        for index in others {
            self.let_go(index, cx);
        }
        if self.outdated.as_ref().is_some_and(|(at, _)| *at != index) {
            self.let_go_of_outdated(cx);
        }
    }

    /// What to draw the image at `index` from: all of it once it is read,
    /// and what the conversation draws it from until then, so that it shows
    /// as soon as it is opened. A file deleted since shows as that too, as it
    /// still does in the conversation.
    fn picture(&self, index: usize, cx: &App) -> Option<Picture> {
        match self.loads.get(&index)? {
            Load::Ready(loaded) => Some(loaded.picture()),
            Load::Reading(_) | Load::Failed => {
                let outdated = || {
                    let (at, loaded) = self.outdated.as_ref()?;
                    (*at == index).then(|| loaded.picture())
                };
                images::stand_in(self.items.get(index)?, &self.sent, cx).or_else(outdated)
            }
        }
    }

    /// The zoom of `picture`, the image on screen, fitted to `room`, starting
    /// at the fit for an image just shown. A file that changed since the
    /// conversation read it may have another size, and starts anew.
    fn view_for(&mut self, picture: &Picture, room: Extent) -> ZoomView {
        let index = self.gallery.index();
        let view = match self.view {
            Some((shown, mut view)) if shown == index && view.natural() == picture.natural => {
                view.set_room(room);
                view
            }
            _ => ZoomView::new(picture.natural, room, picture.vector),
        };
        self.view = Some((index, view));
        view
    }

    /// The image's zoom, if it shows.
    fn current_view(&mut self) -> Option<&mut ZoomView> {
        let index = self.gallery.index();
        match &mut self.view {
            Some((shown, view)) if *shown == index => Some(view),
            _ => None,
        }
    }

    /// `position`, in the window, from the frame's top left.
    fn in_frame(&self, position: Point<Pixels>) -> (f32, f32) {
        let origin = self.frame.get().origin;
        (
            f32::from(position.x - origin.x),
            f32::from(position.y - origin.y),
        )
    }

    fn arrow(&mut self, arrow: Arrow, cx: &mut Context<Self>) {
        let index = self.gallery.index();
        let view = match &mut self.view {
            Some((shown, view)) if *shown == index => Some(view),
            _ => None,
        };
        if logic::arrow(&mut self.gallery, view, arrow) {
            cx.notify();
        }
    }

    fn zoom(&mut self, change: impl FnOnce(&mut ZoomView) -> bool, cx: &mut Context<Self>) {
        if self.current_view().is_some_and(change) {
            cx.notify();
        }
    }

    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.gallery.step(forward);
        cx.notify();
    }

    fn open_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let (items, index) = (self.items.clone(), self.gallery.index());
        let _ = self.host.update(cx, |view, cx| {
            view.open_image_menu(items, index, true, position, window, cx)
        });
    }

    /// Ends a press on the image: a drag pans, and a press that did not
    /// move zooms in or out at the pointer.
    fn release(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if !drag.moved {
            let at = self.in_frame(position);
            self.zoom(|view| view.toggle(Some(at)), cx);
        }
        cx.notify();
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_mut() else {
            return;
        };
        let (dx, dy) = (
            f32::from(position.x - drag.start.x),
            f32::from(position.y - drag.start.y),
        );
        if !drag.moved && dx.hypot(dy) <= logic::DRAG_SLOP {
            return;
        }
        drag.moved = true;
        let scroll = (drag.scroll.0 - dx, drag.scroll.1 - dy);
        if let Some(view) = self.current_view() {
            view.pan_to(scroll);
            cx.notify();
        }
    }

    /// Zooms at the pointer as the wheel or two fingers scroll, wherever over
    /// the viewer they do: beside the image, at the edge nearest to it.
    fn scroll(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(window.line_height());
        let delta = (f32::from(delta.x), f32::from(delta.y));
        let frame = self.frame.get();
        let at = event.position.max(&frame.origin).min(&frame.bottom_right());
        let at = self.in_frame(at);
        let Some(view) = self.current_view() else {
            return;
        };
        if !view.scroll_zoom(delta, Some(at)) {
            return;
        }
        // A drag goes on from where the zoom left the image, and is no click
        // that would zoom back once it is let go.
        let scroll = view.scroll();
        if let Some(drag) = &mut self.drag {
            *drag = Drag {
                start: event.position,
                scroll,
                moved: true,
            };
        }
        cx.notify();
    }

    /// The image in its frame, or what shows while it is read or when it
    /// could not be.
    fn render_image(&mut self, room: Extent, cx: &mut Context<Self>) -> AnyElement {
        let index = self.gallery.index();
        let theme = cx.theme();
        let (border, background, radius) = (theme.border, theme.background, theme.radius);
        let failed = matches!(self.loads.get(&index), Some(Load::Failed));
        let item = &self.items[index];
        let unavailable = item.unavailable(cx);
        // Behind a diagram is what is behind it where it was opened, for the
        // one that stands in for it, which has no background of its own.
        let background = if item.is_diagram() {
            look::code_surface(cx)
        } else {
            background
        };
        match self.picture(index, cx) {
            Some(picture) => {
                let view = self.view_for(&picture, room);
                let (frame, content, scroll) = (view.frame(), view.content(), view.scroll());
                let bounds = self.frame.clone();
                let dragging = self.drag.is_some_and(|drag| drag.moved);
                let picture = img(picture.source)
                    .absolute()
                    .object_fit(ObjectFit::Contain)
                    .map(|this| {
                        if view.zoomed() {
                            this.left(px(-scroll.0))
                                .top(px(-scroll.1))
                                .w(px(content.width))
                                .h(px(content.height))
                        } else {
                            // Fitted, the image fills the frame inside its
                            // border and rounds with it. At the frame's own
                            // size it would run past the border, where the
                            // frame clips it square, not round.
                            this.size_full().rounded((radius - px(1.)).max(px(0.)))
                        }
                    });
                div()
                    .id("image-viewer-frame")
                    .debug_selector(|| "image-viewer-frame".into())
                    .relative()
                    .flex_none()
                    .w(px(frame.width))
                    .h(px(frame.height))
                    .overflow_hidden()
                    .rounded(radius)
                    .bg(background)
                    .border_1()
                    .border_color(border.opacity(0.7))
                    .shadow_2xl()
                    // GPUI has no zoom-in cursor; the hand says a click acts.
                    .cursor(if !view.zoomed() {
                        CursorStyle::PointingHand
                    } else if dragging {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .child(picture)
                    .child(
                        canvas(move |frame, _, _| bounds.set(frame), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            // A double click is two clicks; the second
                            // does not zoom back.
                            if event.click_count > 1 {
                                return;
                            }
                            let scroll = this.current_view().map_or((0., 0.), |view| view.scroll());
                            this.drag = Some(Drag {
                                start: event.position,
                                scroll,
                                moved: false,
                            });
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_menu(event.position, window, cx);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseUpEvent, _, cx| {
                            cx.stop_propagation();
                            this.release(event.position, cx);
                        }),
                    )
                    .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| {
                        cx.stop_propagation();
                        let at = this.in_frame(event.position);
                        this.zoom(|view| view.pinch(event.delta, Some(at)), cx);
                    }))
                    .into_any_element()
            }
            None if failed => div()
                .id("image-viewer-failed")
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .h(px(192.))
                .w(px(room.width.min(512.)))
                .p_6()
                .rounded(radius)
                .border_1()
                .border_color(border.opacity(0.7))
                .bg(theme.popover)
                .shadow_2xl()
                .text_sm()
                .text_center()
                .text_color(theme.popover_foreground)
                .child(unavailable)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_menu(event.position, window, cx);
                    }),
                )
                .into_any_element(),
            None => div()
                .flex()
                .size(px(VIEWER_BUTTON))
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(theme.popover)
                .child(Spinner::new().color(theme.popover_foreground))
                .into_any_element(),
        }
    }

    /// The image's name and its place among the images, under it.
    fn render_caption(&self, room: Extent, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let item = &self.items[self.gallery.index()];
        let text = format!(
            "{}{}",
            composed(&item.name),
            self.gallery.counter().unwrap_or_default()
        );
        div()
            .id("image-viewer-caption")
            .mt_2()
            .max_w(px(room.width))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_xs()
            .text_color(theme.popover_foreground)
            .truncate()
            .child(text)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }
}

impl<V: ImageHost> Render for ImageViewer<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let index = self.gallery.index();
        self.follow_theme(index, cx);
        self.ensure_loaded(index, cx);
        self.let_go_of_others(index, cx);
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let title = f32::from(TITLE_BAR_HEIGHT);
        let room = logic::media_room(Extent::new(width, height - title));
        // Upstream's box: 92% of the window wide, as tall as fits between
        // the title bar and the bottom margin, at most 92% of the window.
        let box_width = width * 0.92;
        let box_top = title + EDGE;
        let box_height = (height - box_top - EDGE).min(height * 0.92).max(0.);
        let box_left = (width - box_width) / 2.;

        let image = self.render_image(room, cx);
        let caption = self.render_caption(room, cx);
        let t = t(cx);
        let steps = self.gallery.steps();
        let weak = cx.weak_entity();
        let (on_close, on_previous, on_next) = (weak.clone(), weak.clone(), weak.clone());

        let content = v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(image)
            .child(caption);
        let viewer_box = div()
            .absolute()
            .left(px(box_left))
            .top(px(box_top))
            .w(px(box_width))
            .h(px(box_height))
            .px(px(SIDE))
            .child(content)
            .child(div().absolute().top_0().right_0().child(viewer_button(
                "image-viewer-close",
                Lucide::X,
                t.image_close,
                move |_, _, cx| {
                    let _ = on_close.update(cx, |this, cx| this.close(cx));
                },
                cx,
            )))
            .when(steps, |this| {
                this.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px((box_height - VIEWER_BUTTON) / 2.))
                        .child(viewer_button(
                            "image-viewer-previous",
                            Lucide::ChevronLeft,
                            t.image_previous,
                            move |_, _, cx| {
                                let _ = on_previous.update(cx, |this, cx| this.step(false, cx));
                            },
                            cx,
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .right_0()
                        .top(px((box_height - VIEWER_BUTTON) / 2.))
                        .child(viewer_button(
                            "image-viewer-next",
                            Lucide::ChevronRight,
                            t.image_next,
                            move |_, _, cx| {
                                let _ = on_next.update(cx, |this, cx| this.step(true, cx));
                            },
                            cx,
                        )),
                )
            });

        // A drag that leaves the frame keeps panning until the button comes
        // up, wherever it is.
        let drag_listener = self.drag.is_some().then(|| {
            let (moves, ups) = (weak.clone(), weak.clone());
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let moves = moves.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = moves.update(cx, |this, cx| this.drag_to(event.position, cx));
                        }
                    });
                    let ups = ups.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            let _ = ups.update(cx, |this, cx| this.release(event.position, cx));
                        }
                    });
                },
            )
            .absolute()
            .size_full()
        });

        anchored().position(point(px(0.), px(0.))).child(
            div()
                .id("image-viewer")
                .debug_selector(|| "image-viewer".into())
                .key_context(CONTEXT)
                .track_focus(&self.focus)
                .occlude()
                .w(viewport.width)
                .h(viewport.height)
                .bg(cx.theme().overlay)
                .on_action(cx.listener(|this, _: &CloseImageViewer, _, cx| this.close(cx)))
                .on_action(cx.listener(|this, _: &ViewerLeft, _, cx| this.arrow(Arrow::Left, cx)))
                .on_action(cx.listener(|this, _: &ViewerRight, _, cx| this.arrow(Arrow::Right, cx)))
                .on_action(cx.listener(|this, _: &ViewerUp, _, cx| this.arrow(Arrow::Up, cx)))
                .on_action(cx.listener(|this, _: &ViewerDown, _, cx| this.arrow(Arrow::Down, cx)))
                .on_action(cx.listener(|this, _: &ToggleZoom, _, cx| {
                    this.zoom(|view| view.toggle(None), cx)
                }))
                .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(ZoomView::zoom_in, cx)))
                .on_action(
                    cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(ZoomView::zoom_out, cx)),
                )
                .on_action(cx.listener(|this, _: &ResetZoom, _, cx| this.zoom(ZoomView::reset, cx)))
                // Every press starts off the empty area's; the empty area
                // takes it back below, unless the image or a control did.
                .capture_any_mouse_down(
                    cx.listener(|this, _: &MouseDownEvent, _, _| this.press.press(false)),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, _| this.press.press(true)),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        if this.press.release(true) {
                            this.close(cx);
                        }
                    }),
                )
                // A right click on the empty area opens nothing behind it.
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                // Nothing behind it scrolls, also once it cannot zoom further.
                .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                    cx.stop_propagation();
                    this.scroll(event, window, cx);
                }))
                // The title bar's strip still moves the window.
                .child(
                    div()
                        .id("image-viewer-title-bar")
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(TITLE_BAR_HEIGHT)
                        .window_control_area(WindowControlArea::Drag)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
                .child(viewer_box)
                .children(drag_listener),
        )
    }
}
