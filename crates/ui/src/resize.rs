//! The edge dragged to resize what it borders, which the sidebar, the tool
//! panel, the terminal drawer and the Files tab's tree share.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

#[cfg(test)]
mod tests;

/// The edge between two columns, dragged sideways: a few pixels wide,
/// showing the resize cursor, with a thin line while the pointer is on it or
/// it is dragged. The caller puts it over the border it moves.
pub fn column_edge(id: &'static str, dragging: bool, cx: &App) -> Stateful<Div> {
    edge(id, dragging, Axis::Horizontal, cx)
}

/// The edge along the top of a row, dragged up and down, drawn as
/// [`column_edge`] is.
pub fn row_edge(id: &'static str, dragging: bool, cx: &App) -> Stateful<Div> {
    edge(id, dragging, Axis::Vertical, cx)
}

/// An edge dragged along `axis`.
fn edge(id: &'static str, dragging: bool, axis: Axis, cx: &App) -> Stateful<Div> {
    let side = axis == Axis::Horizontal;
    let line = cx.theme().primary.opacity(0.6);
    div()
        .id(id)
        .group(id)
        .absolute()
        .flex()
        .justify_center()
        .map(|this| {
            if side {
                this.top_0().w(px(6.)).h_full().cursor_col_resize()
            } else {
                this.left_0()
                    .top(px(-3.))
                    .h(px(6.))
                    .w_full()
                    .flex_col()
                    .cursor_row_resize()
            }
        })
        // Keep presses on the overlap from reaching selectable text behind
        // the edge. The drag and double-click listeners still get the press.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .child(
            div()
                .map(|this| {
                    if side {
                        this.w(px(2.)).h_full()
                    } else {
                        this.h(px(2.)).w_full()
                    }
                })
                .when(dragging, |this| this.bg(line))
                .group_hover(id, |this| this.bg(line)),
        )
}

/// What shows under the pointer while something is dragged that moves with
/// it: nothing.
pub struct NoDragImage;

impl Render for NoDragImage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
