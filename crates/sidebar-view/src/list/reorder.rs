//! A project row is both the drag source and two drop targets. Each half
//! paints its own insertion line, so the cue and the drop use the same
//! hit test even when rows have different heights or the list scrolls.

use super::*;

struct Dragged<S> {
    server: S,
    group: String,
    id: ThreadId,
}

struct Preview {
    title: SharedString,
    offset: Point<Pixels>,
    _escape: Subscription,
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .left(self.offset.x + px(12.))
            .top(self.offset.y + px(12.))
            .max_w(px(220.))
            .px_2()
            .py_1()
            .rounded(px(look::RADIUS_MD))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_md()
            .text_sm()
            .text_color(cx.theme().popover_foreground)
            .truncate()
            .child(self.title.clone())
    }
}

/// `card`, which the user can drag to another place in `group`. That asks to have a thread
/// put there.
pub(super) fn draggable<S: Clone + PartialEq + 'static>(
    card: Stateful<Div>,
    server: &S,
    group: &str,
    thread: &ThreadId,
    title: SharedString,
    asks: &Sends<Ask<S>>,
) -> Stateful<Div> {
    let source = Dragged {
        server: server.clone(),
        group: group.to_owned(),
        id: thread.clone(),
    };
    let targets = [false, true].map(|after| {
        let (server, group, id) = (server.clone(), group.to_owned(), thread.clone());
        div()
            .absolute()
            // Include the card's 1px selection border. Otherwise a drop
            // exactly between two cards would miss both targets.
            .left(px(-1.))
            .right(px(-1.))
            .map(|half| {
                if after {
                    half.top(relative(0.5)).bottom(px(-1.))
                } else {
                    half.top(px(-1.)).bottom(relative(0.5))
                }
            })
            .can_drop(move |value, _, _| {
                value.downcast_ref::<Dragged<S>>().is_some_and(|drag| {
                    drag.server == server && drag.group == group && drag.id != id
                })
            })
            .drag_over::<Dragged<S>>(move |style, _, _, cx| {
                let style = style.border_color(cx.theme().primary);
                if after {
                    style.border_b_2()
                } else {
                    style.border_t_2()
                }
            })
            .on_drop({
                let (beside, asks) = (thread.clone(), asks.clone());
                move |drag: &Dragged<S>, _, cx| {
                    let ask = Ask::Reorder {
                        server: drag.server.clone(),
                        group: drag.group.clone(),
                        thread: drag.id.clone(),
                        beside: beside.clone(),
                        after,
                    };
                    asks.send(ask, cx);
                }
            })
    });
    card.relative()
        // The selection ring would paint over half of the insertion line.
        .drag_over::<Dragged<S>>(|style, _, _, _| style.border_color(transparent_black()))
        .on_drag(source, move |_, offset, window, cx| {
            let source_window = window.window_handle();
            let escape = cx.intercept_keystrokes(move |event, window, cx| {
                if window.window_handle() == source_window
                    && event.keystroke.key == "escape"
                    && cx.stop_active_drag(window)
                {
                    cx.stop_propagation();
                }
            });
            cx.new(|_| Preview {
                title: title.clone(),
                offset,
                _escape: escape,
            })
        })
        .children(targets)
}
