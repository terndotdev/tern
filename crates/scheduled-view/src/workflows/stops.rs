//! What Tab comes to in the open run beside its steps: the buttons and the
//! fields. The page scrolls to the one that focus came to.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::*;
use tern_ui::redraw;

/// The buttons and fields of the last frame, by their ids.
pub(super) struct Stops {
    page: EntityId,
    held: RefCell<HashMap<SharedString, Stop>>,
}

struct Stop {
    focus: FocusHandle,
    /// Where it was last drawn. Empty before that.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Whether the frame that is being drawn has it.
    drawn: bool,
}

impl Stops {
    /// The stops of `page`, which draws again once a new one has its place.
    pub(super) fn new(page: EntityId) -> Rc<Self> {
        Rc::new(Self {
            page,
            held: RefCell::default(),
        })
    }

    /// Lets go of what the last frame no longer had.
    pub(super) fn start_frame(&self) {
        let mut held = self.held.borrow_mut();
        held.retain(|_, stop| std::mem::take(&mut stop.drawn));
    }

    /// `button`, which has the `id`.
    pub(super) fn button(&self, id: impl Into<SharedString>, button: Button, cx: &App) -> Div {
        let id = id.into();
        let held = self.held.borrow().get(&id).map(|stop| stop.focus.clone());
        let focus = held.unwrap_or_else(|| cx.focus_handle());
        let button = button.track_focus(&focus);
        self.stop(id, focus, button)
    }

    /// `field`, which keeps its own `focus`.
    pub(super) fn field(
        &self,
        id: impl Into<SharedString>,
        focus: FocusHandle,
        field: impl IntoElement,
    ) -> Div {
        self.stop(id.into(), focus, field)
    }

    fn stop(&self, id: SharedString, focus: FocusHandle, child: impl IntoElement) -> Div {
        let mut held = self.held.borrow_mut();
        let stop = held.entry(id.clone()).or_insert_with(|| Stop {
            focus: focus.clone(),
            bounds: Rc::default(),
            drawn: true,
        });
        stop.focus = focus;
        stop.drawn = true;
        let (bounds, page) = (stop.bounds.clone(), self.page);
        // Not `redraw::measure`, which would draw each step of a scroll twice.
        let place = canvas(
            move |area, _, cx| {
                if bounds.replace(area).is_empty() {
                    redraw::after_frame(page, cx);
                }
            },
            |_, _, _, _| {},
        );
        div()
            .relative()
            .debug_selector(|| id.to_string())
            .child(child)
            .child(place.absolute().top_0().left_0().size_full())
    }

    /// The one that has focus, and where the last frame drew it.
    pub(super) fn focused(&self, window: &Window) -> Option<(FocusHandle, Bounds<Pixels>)> {
        let held = self.held.borrow();
        let stop = held.values().find(|stop| stop.focus.is_focused(window))?;
        Some((stop.focus.clone(), stop.bounds.get()))
    }
}
