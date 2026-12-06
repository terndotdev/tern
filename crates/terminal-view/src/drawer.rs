//! The terminal drawer's height and the top edge dragged to change it, as
//! upstream's thread terminal drawer and Orca's terminal pane resize.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// What a drag on the drawer's top edge carries.
pub struct TerminalResize;

/// The drawer's height until the user drags it.
const DEFAULT_HEIGHT: f32 = 300.;
const MIN_HEIGHT: f32 = 120.;
/// The least room the conversation keeps above the drawer.
const MIN_CONVERSATION: f32 = 200.;

/// The drawer's height, kept while tern runs.
pub struct DrawerHeight {
    height: f32,
    dragged: Option<f32>,
    /// Where the drawer's bottom edge was last drawn, which a drag on its
    /// top edge measures from.
    bottom: Rc<Cell<Pixels>>,
}

impl Default for DrawerHeight {
    fn default() -> Self {
        Self {
            height: DEFAULT_HEIGHT,
            dragged: None,
            bottom: Default::default(),
        }
    }
}

impl DrawerHeight {
    /// The height to draw the drawer at, following a drag while there is one.
    pub fn height(&self) -> f32 {
        self.dragged.unwrap_or(self.height)
    }

    pub fn is_dragging(&self) -> bool {
        self.dragged.is_some()
    }

    /// Follows a drag of the top edge to `y`.
    pub fn drag_to(&mut self, y: Pixels, window: &Window) {
        let bottom = self.bottom.get();
        let max = (f32::from(window.bounds().size.height) - MIN_CONVERSATION).max(MIN_HEIGHT);
        let height = f32::from(bottom - y);
        self.dragged = Some(height.clamp(MIN_HEIGHT, max));
    }

    /// Ends a drag where the mouse is, keeping the height it reached.
    pub fn end_drag(&mut self, window: &Window) {
        self.drag_to(window.mouse_position().y, window);
        if let Some(height) = self.dragged.take() {
            self.height = height;
        }
    }

    /// Goes back to the height the drawer starts at.
    pub fn reset(&mut self) {
        self.height = DEFAULT_HEIGHT;
        self.dragged = None;
    }

    /// Notes where the drawer's bottom edge is drawn, filling the drawer.
    pub fn track_bottom(&self) -> impl IntoElement {
        let bottom = self.bottom.clone();
        canvas(move |area, _, _| bottom.set(area.bottom()), |_, _, _, _| {})
            .absolute()
            .size_full()
    }
}

/// The drawer's top edge: a thin line that shows while it is hovered or
/// dragged.
pub fn resize_edge(dragging: bool, cx: &App) -> Stateful<Div> {
    let id = "terminal-edge";
    let line = cx.theme().primary.opacity(0.6);
    div()
        .id(id)
        .group(id)
        .absolute()
        .left_0()
        .top(px(-3.))
        .h(px(6.))
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .cursor_row_resize()
        // Keep presses on the 3px overlap from reaching an editor, input, or
        // selectable text behind the edge. GPUI runs `on_drag`/`on_click`'s
        // pending-press listener before this bubble listener on the same
        // element, so drag-to-resize and double-click-to-reset still fire.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .h(px(2.))
                .w_full()
                .when(dragging, |this| this.bg(line))
                .group_hover(id, |this| this.bg(line)),
        )
}
