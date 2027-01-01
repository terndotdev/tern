//! The lines a turn opens with, as the conversation shows them: the muted
//! line a finished turn's work folds under, which opens or closes it, and
//! the line the turn under way starts with, counting how long it has run.
//! The thread view keeps which turns are open and whether the run is being
//! stopped; it hears a click through [`Host`].

use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation::facts::Silence;
use tern_conversation::work_log;
use tern_ui::look::Lucide;
use tern_ui::text;

use crate::text::t;

/// The view the turn lines show in: it opens and closes a finished turn and
/// knows whether the run under way is being stopped or its agent is silent.
pub trait Host: Sized + 'static {
    /// Opens or closes the finished turn `key` names.
    fn toggle_turn(&mut self, key: SharedString, cx: &mut Context<Self>);

    /// Whether the run under way is being stopped.
    fn stopping(&self) -> bool;

    /// The agent of the run under way, while it does not answer.
    fn silence(&self) -> Option<&Silence>;
}

/// A finished turn's line, `label` and a chevron that says whether it is
/// `open`. Clicking it opens or closes the turn `key` names.
pub fn turn_line<V: Host>(
    key: &SharedString,
    label: &SharedString,
    open: bool,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let (view, key) = (view.clone(), key.clone());
    let theme = cx.theme();
    // Upstream's turn fold: the time in muted text, a chevron, and a
    // line under it that closes off the turn's header.
    div()
        .pt_1()
        .pb_2()
        .border_b_1()
        .border_color(theme.border.opacity(0.6))
        .child(
            h_flex()
                .id(SharedString::from(format!("turn-{key}")))
                .h_6()
                .gap_1()
                .px_1()
                .rounded_md()
                .text_sm()
                .line_height(relative(1.625))
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(|style| style.text_color(theme.foreground))
                .child(label.clone())
                .child(
                    Icon::new(if open {
                        Lucide::ChevronDown
                    } else {
                        Lucide::ChevronRight
                    })
                    .size_3p5(),
                )
                .on_click(move |_, _, cx| {
                    let key = key.clone();
                    // The view outlives its list, so the update only fails while it closes.
                    let _ = view.update(cx, |view, cx| view.toggle_turn(key, cx));
                }),
        )
        .into_any_element()
}

/// The line the turn under way starts with: how long it has worked since
/// `since`, or that it is working, or that it is being stopped, or for how
/// long its agent has not answered.
pub fn working_line<V: Host>(
    since: Option<&SharedString>,
    view: &WeakEntity<V>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let view = view.upgrade();
    let view = view.as_ref().map(|view| view.read(cx));
    let stopping = view.is_some_and(|view| view.stopping());
    let silence = view.and_then(|view| view.silence());
    let t = t(cx);
    let (now, locale) = (jiff::Timestamp::now(), text::locale(cx));
    let line = h_flex()
        .h_6()
        .px_1()
        .text_sm()
        .text_color(theme.muted_foreground);
    let line = match (silence, since) {
        _ if stopping => line.child(t.stopping),
        (Some(silence), _) => {
            let duration = work_log::silent_for(&silence.since, now, locale);
            let [before, after] = (t.no_response)(&duration);
            // A long name gives way, so how long it has been still shows.
            line.child(div().flex_none().child(before))
                .child(div().min_w_0().truncate().child(silence.agent.clone()))
                .child(div().flex_none().child(after))
        }
        (None, Some(since)) => {
            line.child((t.working_for)(&work_log::working_for(since, now, locale)))
        }
        (None, None) => line.child(t.working),
    };
    div()
        .pt_1()
        .pb_2()
        .border_b_1()
        .border_color(theme.border.opacity(0.6))
        .child(line)
        .into_any_element()
}
