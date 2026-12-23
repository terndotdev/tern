//! The sidebar's right edge, dragged to resize it. How wide it may be is
//! `tern_sidebar::width`; the workspace follows the drag and keeps the width.

use gpui_kit::*;
use tern_ui::resize::{NoDragImage, column_edge};

/// Dragged to resize the sidebar.
#[derive(Clone)]
pub struct SidebarResize;

/// The right edge of a sidebar `width` wide, drawn after the pane beside it
/// so presses on its overlap stop here before reaching what lies on either
/// side. A double-click on it does `reset`.
pub fn edge<H: 'static>(
    width: f32,
    dragging: bool,
    reset: fn(&mut H, &mut Context<H>),
    cx: &mut Context<H>,
) -> Stateful<Div> {
    column_edge("sidebar-edge", dragging, cx)
        .left(px(width - 3.))
        .on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| NoDragImage))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            if event.click_count() == 2 {
                reset(this, cx);
            }
        }))
}
