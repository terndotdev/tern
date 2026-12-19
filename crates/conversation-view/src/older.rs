//! What shows over the top of the conversation while older rows are on
//! their way, or why they did not come with a way to ask again. Older rows
//! otherwise come without being asked for, as the list nears its top or
//! falls short.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::look::{self, Lucide, Spinner};

use crate::text::t;

/// The view that asks the server for older rows.
pub trait Host: Sized + 'static {
    /// Asks for the page of rows before the oldest shown.
    fn load_older(&mut self, cx: &mut Context<Self>);
}

/// The status of older rows: `loading` while a page is on its way, or
/// `error`, why the last did not come. Nothing shows otherwise.
pub fn status<V: Host>(
    loading: bool,
    error: Option<&str>,
    view: &WeakEntity<V>,
    cx: &App,
) -> Option<AnyElement> {
    let t = t(cx);
    let content = if loading {
        h_flex()
            .gap_2()
            .child(Spinner::new())
            .child(t.loading_earlier)
            .into_any_element()
    } else {
        let error = error?;
        h_flex()
            .gap_2()
            .child(
                div()
                    .text_color(cx.theme().danger)
                    .child((t.earlier_failed)(error)),
            )
            .child(load_earlier_button(t.earlier_retry, view))
            .into_any_element()
    };
    Some(
        h_flex()
            .absolute()
            .top_2()
            .left_0()
            .right_0()
            .justify_center()
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(content),
            )
            .into_any_element(),
    )
}

/// The retry after a page failed, drawn as the conversation's other
/// retries are, with an edge and an icon, so it reads apart from the
/// reason beside it.
fn load_earlier_button<V: Host>(label: &'static str, view: &WeakEntity<V>) -> AnyElement {
    let view = view.clone();
    look::row_button("load-earlier", Lucide::RotateCcw, label)
        .on_click(move |_, _, cx| {
            // The view outlives its rows, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| view.load_older(cx));
        })
        .into_any_element()
}
