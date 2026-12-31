//! The edge dragged to resize what it borders, which the sidebar, the tool
//! panel, the terminal drawer and the Files tab's tree share, and the end of
//! a drag on it or on the floating player.
//!
//! What such a drag changes follows the pointer all over the window, so it has
//! to end wherever the pointer is let go. GPUI's `on_drop` does not tell of
//! every release: it is for a place to drop things on, and hears nothing of a
//! release outside the window or over a card that keeps the pointer from what
//! is behind it. Start the drag with [`DragUntilRelease`] and end it with
//! [`on_release`] instead.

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
        .debug_selector(|| id.into())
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

/// A drag that ends wherever the pointer is let go.
pub trait DragUntilRelease: StatefulInteractiveElement {
    /// Has a drag on this element carry `drag`, with nothing shown under the
    /// pointer. [`on_release`] hears of its end.
    fn drag_until_release<T: Clone + 'static>(self, drag: T) -> Self
    where
        Self: Sized,
    {
        self.on_drag(drag, |drag, _, _, cx| {
            let carried = cx.new(|_| Carried(drag.clone()));
            let weak: &AnyWeakEntity = &carried.downgrade();
            cx.set_global(LastDrag(weak.clone()));
            carried
        })
    }
}

impl<E: StatefulInteractiveElement> DragUntilRelease for E {}

/// Hears the pointer let go of a drag that carries a `T`, wherever it is by
/// then, outside the window too, and calls `listener` with what the drag
/// carried. It has no size, and works from anywhere in a view that shows for
/// as long as the drag goes on. Add it before the other children, so that none
/// of them can stop the release first.
///
/// A drag that ended in another way, such as by `App::stop_active_drag`, is
/// not told of.
pub fn on_release<T: Clone + 'static>(
    listener: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, (), window, _| {
            window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                // Before anything under the pointer takes the release. GPUI
                // ends the drag itself once everything has heard of it.
                if phase == DispatchPhase::Capture
                    && let Some(carried) = LastDrag::carried::<T>(cx)
                {
                    let drag = carried.read(cx).0.clone();
                    listener(&drag, window, cx);
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// What a drag carries, held by the view that GPUI draws under the pointer:
/// nothing to see, and gone as soon as the drag is.
struct Carried<T>(T);

impl<T: 'static> Render for Carried<T> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The [`Carried`] of the last drag that began, since GPUI tells what a drag
/// carries only to the elements the pointer is on. Held weakly, so a drag that
/// was canceled leaves nothing to take for the next one, of any kind.
struct LastDrag(AnyWeakEntity);

impl Global for LastDrag {}

impl LastDrag {
    /// What the drag going on carries, if it is a `T`.
    fn carried<T: 'static>(cx: &App) -> Option<Entity<Carried<T>>> {
        if !cx.has_active_drag() {
            return None;
        }
        let LastDrag(last) = cx.try_global()?;
        last.upgrade()?.downcast().ok()
    }
}

/// What shows under the pointer while something is dragged that moves with
/// it: nothing.
pub struct NoDragImage;

impl Render for NoDragImage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}
