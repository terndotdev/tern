//! What takes the focus in the open run, or in the open workflow of the
//! library, beside its steps: the buttons, the choices, the fields and the
//! cards around them. What scrolls goes to the one that focus came to
//! ([`Stops::follow_focus`]), so what stays in view has stops of its own.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::*;
use tern_ui::redraw;

/// How far from the edge of its view what has focus is scrolled.
const REVEAL_MARGIN: Pixels = px(16.);

/// The buttons and fields of the last frame, by their ids.
pub(super) struct Stops {
    page: EntityId,
    held: RefCell<HashMap<SharedString, Stop>>,
    /// The one that was scrolled to.
    followed: RefCell<Option<FocusHandle>>,
}

struct Stop {
    focus: FocusHandle,
    /// Whether what is in it has its focus, as a control of another crate.
    group: bool,
    /// Where it was last drawn. Empty before that, and always for a card.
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
            followed: RefCell::default(),
        })
    }

    /// Lets go of what the last frame no longer had.
    pub(super) fn start_frame(&self) {
        let mut held = self.held.borrow_mut();
        held.retain(|_, stop| std::mem::take(&mut stop.drawn));
    }

    /// The focus of the one with this `id`, the same from frame to frame.
    pub(super) fn focus(&self, id: &SharedString, cx: &App) -> FocusHandle {
        let held = self.held.borrow().get(id).map(|stop| stop.focus.clone());
        held.unwrap_or_else(|| cx.focus_handle())
    }

    /// `button`, which has the `id`.
    pub(super) fn button(&self, id: impl Into<SharedString>, button: Button, cx: &App) -> Div {
        let id = id.into();
        let focus = self.focus(&id, cx);
        let button = button.track_focus(&focus);
        self.stop(id, focus, button)
    }

    /// The focus of a card that takes keys. The page does not scroll to it, so
    /// it is given no place.
    pub(super) fn card(&self, id: impl Into<SharedString>, cx: &App) -> FocusHandle {
        let id = id.into();
        let focus = self.focus(&id, cx);
        self.hold(id, focus.clone(), false);
        focus
    }

    /// `child`, which has the focus itself or in one of its parts.
    pub(super) fn group(
        &self,
        id: impl Into<SharedString>,
        child: impl IntoElement,
        cx: &App,
    ) -> Div {
        let id = id.into();
        let focus = self.focus(&id, cx);
        let bounds = self.hold(id.clone(), focus.clone(), true);
        self.placed(id, bounds, child).track_focus(&focus)
    }

    /// `child`, which tracks the `focus` and has the `id`.
    pub(super) fn stop(
        &self,
        id: impl Into<SharedString>,
        focus: FocusHandle,
        child: impl IntoElement,
    ) -> Div {
        let id = id.into();
        let bounds = self.hold(id.clone(), focus, false);
        self.placed(id, bounds, child)
    }

    /// `child`, whose place goes to `bounds` as it is drawn.
    fn placed(
        &self,
        id: SharedString,
        bounds: Rc<Cell<Bounds<Pixels>>>,
        child: impl IntoElement,
    ) -> Div {
        let page = self.page;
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

    fn hold(&self, id: SharedString, focus: FocusHandle, group: bool) -> Rc<Cell<Bounds<Pixels>>> {
        let mut held = self.held.borrow_mut();
        let bounds = held.remove(&id).map(|stop| stop.bounds).unwrap_or_default();
        let stop = Stop {
            focus,
            group,
            bounds: bounds.clone(),
            drawn: true,
        };
        held.insert(id, stop);
        bounds
    }

    /// Scrolls what is in `view` by `scroll` to the button or the field that
    /// focus came to.
    pub(super) fn follow_focus(
        &self,
        scroll: &ScrollHandle,
        view: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) {
        let mut followed = self.followed.borrow_mut();
        let Some((focus, at)) = self.focused(window, cx) else {
            *followed = None;
            return;
        };
        // A new one has its place once it was drawn, and so does the view.
        if at.is_empty() || view.is_empty() || followed.as_ref() == Some(&focus) {
            return;
        }
        *followed = Some(focus);
        let above = view.top() + REVEAL_MARGIN - at.top();
        let below = at.bottom() + REVEAL_MARGIN - view.bottom();
        let offset = scroll.offset();
        if above > px(0.) {
            scroll.set_offset(point(offset.x, (offset.y + above).min(px(0.))));
        } else if below > px(0.) {
            // Of one that is taller than the page, the top shows.
            scroll.set_offset(point(offset.x, offset.y - below.min(-above)));
        }
    }

    /// The one that has focus, and where the last frame drew it.
    pub(super) fn focused(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(FocusHandle, Bounds<Pixels>)> {
        let held = self.held.borrow();
        let stop = held.values().find(|stop| match stop.group {
            true => stop.focus.contains_focused(window, cx),
            false => stop.focus.is_focused(window),
        })?;
        Some((stop.focus.clone(), stop.bounds.get()))
    }
}
