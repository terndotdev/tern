//! How a page shows a flow that is too large for its room: how far the user
//! zoomed, which part of the flow is in the frame, and what the pointer, the
//! wheel and the zoom's buttons do about either.
//!
//! Nothing around the frame scrolls, so a wheel that has the flow at its end
//! ends there. The pages hold this beside what they show, and draw again after
//! each change.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::{ScrollableElement as _, ScrollableMask, ScrollbarAxis};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_scheduled::workflows::layout;
use tern_scheduled::workflows::viewport::{Extent, Map, Viewport, Zoom};
use tern_ui::look::{self, Lucide};

use super::super::stops::Stops;
use super::super::text::t;

/// What takes a press beside the steps of a flow.
pub(in super::super) type PressBeside = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// How far a press moves before it moves the flow instead of picking a step.
const DRAG_SLOP: f32 = 4.;

/// How high the strip with the zoom's buttons is, with its border.
pub(super) const CONTROLS: f32 = 37.;

/// What a page's flow is moved and zoomed to.
pub(in super::super) struct FlowView {
    page: EntityId,
    zoom: Cell<Zoom>,
    pub(super) scroll: ScrollHandle,
    drag: Cell<Option<Drag>>,
    /// Whether the pointer was pressed on the map and is still down.
    on_map: Cell<bool>,
    /// How the flow was last drawn.
    drawn: Cell<Option<Viewport>>,
    /// The step that had the focus then, and the one that was picked.
    focused: Cell<Option<usize>>,
    picked: Cell<Option<usize>>,
    /// Whether the page turned to a flow that was not drawn yet.
    opens: Cell<bool>,
}

/// A press on the flow that may become a drag.
#[derive(Clone, Copy)]
struct Drag {
    pressed: Point<Pixels>,
    /// What was in the frame then.
    from: layout::Point,
    moved: bool,
}

impl FlowView {
    /// For the flows of `page`.
    pub(in super::super) fn new(page: EntityId) -> Rc<Self> {
        Rc::new(Self {
            page,
            zoom: Cell::default(),
            scroll: ScrollHandle::new(),
            drag: Cell::default(),
            on_map: Cell::default(),
            drawn: Cell::default(),
            focused: Cell::default(),
            picked: Cell::default(),
            opens: Cell::new(true),
        })
    }

    /// Shows the next flow from its start and as large as one opens, in place
    /// of the one before.
    pub(in super::super) fn turn(&self) {
        self.zoom.take();
        self.drag.take();
        self.on_map.take();
        self.drawn.take();
        self.focused.take();
        self.picked.take();
        self.scroll.set_offset(Point::default());
        self.open();
    }

    /// Has the flow open at a step again.
    pub(in super::super) fn open(&self) {
        self.opens.set(true);
    }

    /// Has the step that is picked come into view, where less may show from now
    /// on.
    pub(in super::super) fn show_picked(&self) {
        self.picked.take();
    }

    /// Whether the flow that is drawn opens now, which it does once.
    pub(super) fn opens(&self) -> bool {
        self.opens.take()
    }

    pub(super) fn zoom(&self) -> Zoom {
        self.zoom.get()
    }

    /// Takes in how the flow is drawn from now on.
    pub(super) fn draw(&self, viewport: Viewport) {
        self.drawn.set(Some(viewport));
    }

    /// The step that the keyboard came to since the last frame, where `focused`
    /// has the focus now. One that was pressed is where the user sees it.
    pub(super) fn came_to(&self, focused: Option<usize>, window: &Window) -> Option<usize> {
        let before = self.focused.replace(focused);
        focused.filter(|_| before != focused && window.last_input_was_keyboard())
    }

    /// The step that was picked since the last frame, where `picked` is now.
    pub(super) fn picks(&self, picked: Option<usize>) -> Option<usize> {
        let before = self.picked.replace(picked);
        picked.filter(|_| before != picked)
    }

    /// Moves the `step` at `corner` into the frame, with as much as `around` of
    /// what is beside it, all in pixels of the flow at its full size.
    pub(super) fn reveal(&self, corner: layout::Point, step: Extent, around: f32) {
        if let Some(viewport) = self.drawn.get() {
            self.move_to(viewport.reveal(self.at(), corner, step, around));
        }
    }

    /// The place that is at the frame's top left.
    pub(super) fn at(&self) -> layout::Point {
        let offset = self.scroll.offset();
        layout::Point {
            x: -f32::from(offset.x),
            y: -f32::from(offset.y),
        }
    }

    fn move_to(&self, at: layout::Point) {
        self.scroll.set_offset(point(px(-at.x), px(-at.y)));
    }

    /// Zooms to `zoom`, and keeps what is at `fixed` in the window where it is,
    /// or what is in the middle of the frame.
    fn zoom_to(&self, zoom: Zoom, fixed: Option<Point<Pixels>>, cx: &mut App) {
        let Some(before) = self.drawn.get() else {
            return;
        };
        let now = before.zoomed(zoom);
        let origin = self.scroll.bounds().origin;
        let fixed = match fixed {
            Some(fixed) => layout::Point {
                x: f32::from(fixed.x - origin.x),
                y: f32::from(fixed.y - origin.y),
            },
            None => now.middle(),
        };
        self.move_to(now.keep(&before, before.within(self.at()), fixed));
        self.zoom.set(zoom);
        // The next event can come before the next frame.
        self.drawn.set(Some(now));
        cx.notify(self.page);
    }

    /// Zooms by the pointer at `fixed`, to `times` the size. Whether the flow
    /// takes that at all.
    fn zoom_by(&self, times: f32, fixed: Point<Pixels>, cx: &mut App) -> bool {
        let Some(viewport) = self.drawn.get().filter(Viewport::zooms) else {
            return false;
        };
        self.zoom_to(viewport.times(times), Some(fixed), cx);
        true
    }

    pub(super) fn hold_map(&self, held: bool) {
        self.on_map.set(held);
    }

    pub(super) fn holds_map(&self) -> bool {
        self.on_map.get()
    }

    /// Moves what is at `on` on the `map` to the middle of the frame.
    pub(super) fn center(&self, map: &Map, on: layout::Point, cx: &mut App) {
        if let Some(viewport) = self.drawn.get() {
            self.move_to(map.center(&viewport, on));
            cx.notify(self.page);
        }
    }

    fn press(&self, at: Point<Pixels>, cx: &mut App) {
        self.drag.set(Some(Drag {
            pressed: at,
            from: self.at(),
            moved: false,
        }));
        // The next frame follows it.
        cx.notify(self.page);
    }

    fn drag_to(&self, event: &MouseMoveEvent, cx: &mut App) {
        let Some((mut drag, viewport)) = self.drag.get().zip(self.drawn.get()) else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            // It was let go of where the window does not hear of it.
            return self.let_go(cx);
        }
        let x = f32::from(event.position.x - drag.pressed.x);
        let y = f32::from(event.position.y - drag.pressed.y);
        if !drag.moved && x.hypot(y) <= DRAG_SLOP {
            return;
        }
        drag.moved = true;
        self.drag.set(Some(drag));
        self.move_to(viewport.within(layout::Point {
            x: drag.from.x - x,
            y: drag.from.y - y,
        }));
        cx.notify(self.page);
    }

    fn let_go(&self, cx: &mut App) {
        if self.drag.take().is_some() {
            cx.notify(self.page);
        }
    }

    /// The `flow`, as large as all that can be moved into its frame, in the
    /// frame of `viewport`, with the `map` over it. A press on none of its
    /// steps is for `press_beside`.
    pub(super) fn frame(
        self: &Rc<Self>,
        viewport: &Viewport,
        flow: impl IntoElement,
        map: Option<AnyElement>,
        press_beside: PressBeside,
    ) -> Stateful<Div> {
        let frame = viewport.frame();
        let flow = div()
            .id("workflow-flow-steps")
            .debug_selector(|| "workflow-flow-steps".into())
            .w(px(frame.width))
            .h(px(frame.height))
            // What moves it is over it.
            .overflow_hidden()
            .track_scroll(&self.scroll)
            .child(flow);
        let framed = div().id("workflow-flow-frame").relative();
        let framed = framed.on_click(move |event, window, cx| {
            let dragged = matches!(event, ClickEvent::Mouse(press)
                if (press.up.position - press.down.position).magnitude() > DRAG_SLOP.into());
            if !dragged {
                press_beside(event, window, cx);
            }
        });
        if !viewport.zooms() {
            return framed.child(flow);
        }
        let (pinched, pressed) = (self.clone(), self.clone());
        let moved = self.drag.get().is_some_and(|drag| drag.moved);
        let framed = framed
            .on_pinch(move |event, _, cx| {
                if pinched.zoom_by(1. + event.delta, event.position, cx) {
                    cx.stop_propagation();
                }
            })
            // Before what scrolls, which takes the wheel as well.
            .child(self.clone().zoom_by_wheel())
            .child(flow);
        if !viewport.moves() {
            return framed;
        }
        framed
            .cursor(CursorStyle::OpenHand)
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                pressed.press(event.position, cx)
            })
            // Each takes the wheel its way, also over a card.
            .child(ScrollableMask::new(Axis::Vertical, &self.scroll))
            .child(ScrollableMask::new(Axis::Horizontal, &self.scroll))
            .scrollbar(&self.scroll, ScrollbarAxis::Both)
            .children(map)
            // The step under the pointer is not picked once it is let go of.
            .children(moved.then(|| div().absolute().inset_0().occlude()))
            .children(self.drag.get().map(|_| self.clone().follow_drag(moved)))
    }

    /// Has a wheel turned with Control zoom, as it does in the image viewer.
    fn zoom_by_wheel(self: Rc<Self>) -> impl IntoElement {
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if !phase.capture()
                        || !event.modifiers.control
                        || !hitbox.should_handle_scroll(window)
                    {
                        return;
                    }
                    let up = event.delta.pixel_delta(window.line_height()).y;
                    if self.zoom_by((f32::from(up) * 0.01).exp(), event.position, cx) {
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// Follows the pointer wherever it goes until the button comes up.
    fn follow_drag(self: Rc<Self>, moved: bool) -> impl IntoElement {
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                if moved {
                    window.set_window_cursor_style(CursorStyle::ClosedHand);
                }
                let view = self.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.bubble() {
                        view.drag_to(event, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.bubble() && event.button == MouseButton::Left {
                        self.let_go(cx);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// The buttons that zoom, under the frame of a flow that takes them. They
    /// are of the `stops` that nothing scrolls to.
    pub(super) fn controls(
        self: &Rc<Self>,
        viewport: &Viewport,
        stops: &Stops,
        cx: &App,
    ) -> Option<Div> {
        if !viewport.zooms() {
            return None;
        }
        let text = t(cx);
        let button = |id: &'static str, button: Button, zoom: Option<Zoom>| {
            let view = self.clone();
            let button = button.disabled(zoom.is_none()).on_click(move |_, _, cx| {
                if let Some(zoom) = zoom {
                    view.zoom_to(zoom, None, cx);
                }
            });
            stops.button(id, button, cx)
        };
        let icon = |id: &'static str, icon: Lucide, label: &'static str| {
            look::icon_button(id, icon, label).accessibility_label(label)
        };
        let percent = format!("{:.0}%", viewport.scale() * 100.);
        let reset = Button::new("workflow-zoom-reset")
            .ghost()
            .small()
            // The buttons beside it stay under the pointer.
            .min_w(rems(3.5))
            .accessibility_label(format!("{percent}. {}", text.zoom_reset))
            .label(percent)
            .tooltip(text.zoom_reset);
        let whole = viewport.zoomed(Zoom::Whole);
        let whole = (whole.scale() != viewport.scale()).then_some(Zoom::Whole);
        Some(
            h_flex()
                .flex_none()
                .h(px(CONTROLS))
                .px_1p5()
                .gap_1()
                .justify_end()
                .border_t_1()
                .border_color(cx.theme().border)
                .child(button(
                    "workflow-zoom-whole",
                    icon("workflow-zoom-whole", Lucide::Maximize, text.zoom_whole),
                    whole,
                ))
                .child(button(
                    "workflow-zoom-out",
                    icon("workflow-zoom-out", Lucide::Minus, text.zoom_out),
                    viewport.smaller(),
                ))
                .child(button("workflow-zoom-reset", reset, Some(Zoom::At(1.))))
                .child(button(
                    "workflow-zoom-in",
                    icon("workflow-zoom-in", Lucide::Plus, text.zoom_in),
                    viewport.larger(),
                )),
        )
    }
}
