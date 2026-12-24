//! The open run: where it stands, what it asks, its steps and what happened in
//! it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{self, Elapsed};
use tern_protocol::workflow::{WorkflowRunDetail, WorkflowRunStatus};
use tern_scheduled::workflows::Listed;
use tern_scheduled::workflows::state::{OpenRun, Standing, Workflows};
use tern_scheduled::workflows::steps::{self, Step};
use tern_ui::look::{self, SkeletonShape::*};
use tern_ui::room::in_room_settled;

use super::list::try_again;
use super::question::{cancel_button, pause_button};
use super::rows::{Move, Place};
use super::steps::Shown;
use super::text::t;
use super::{WorkflowsPage, activity, marks, names};
use crate::host;

/// The widest the run's lines go. A flow can be wider.
pub(super) const WIDTH: f32 = 720.;

/// Around the run's parts from side to side, and from top to bottom, in rems.
pub(super) const VIEW_PADDING: [f32; 2] = [3., 2.5];

/// The narrowest the run's title goes with a button beside it.
const TITLE_WIDTH: f32 = 140.;

/// How far from the edge of the run the page scrolls what has focus.
const REVEAL_MARGIN: Pixels = px(16.);

/// How far an arrow key scrolls the run.
const KEY_SCROLL: Pixels = px(48.);

/// `child` as wide as the run's lines go.
fn column(child: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .max_w(px(WIDTH))
        .mx_auto()
        .child(child)
        .into_any_element()
}

impl WorkflowsPage {
    /// The open run, with the way back to the list when it takes the list's
    /// place.
    pub(super) fn render_run(&self, back: bool, cx: &Context<Self>) -> AnyElement {
        let border = cx.theme().border;
        let run = cx.processor(Self::render_open);
        let page = cx.entity();
        let run = in_room_settled(run, move |cx| page.read(cx).is_settled(cx));
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(back.then(|| {
                let (app, focus) = (self.app.clone(), self.focus.clone());
                h_flex()
                    .flex_none()
                    .h(px(40.))
                    .px_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Button::new("workflow-run-back")
                            .ghost()
                            .small()
                            .icon(IconName::ArrowLeft)
                            .label(t(cx).back)
                            .on_click(move |_, window, cx| {
                                focus.focus(window, cx);
                                app.open_run(None, cx);
                            }),
                    )
            }))
            .child(div().flex_1().min_h_0().w_full().child(run))
            .into_any_element()
    }

    /// What there is of the open run, in the `room` it has.
    fn render_open(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.view = room;
        self.follow_result(cx);
        // Each part is a child of the scrolled element, so the flow can be
        // scrolled to.
        let mut parts: Vec<AnyElement> = Vec::new();
        let app = self.app.clone();
        let mut picked = None;
        if let Some(workflows) = app.workflows(cx)
            && let Some(open) = workflows.open_run()
        {
            self.render_parts(workflows, open, &mut parts, window, cx);
            picked = open.detail().map(|_| open.step().map(str::to_owned));
        }
        // It may have been picked before the server sent the run.
        if self.reveal
            && let Some(picked) = picked
        {
            if let Some(step) = &picked {
                self.steps.scroll_to(step);
            }
            // The keys go there once it is drawn. Until then, all that is made
            // of this frame scrolls there.
            cx.defer_in(window, move |page, window, cx| {
                page.end_reveal(picked, window, cx)
            });
        }
        div()
            .id("workflow-run")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.steps.scroll)
            // As `VIEW_PADDING` says.
            .px_6()
            .pt_4()
            .pb_6()
            .children(parts)
    }

    /// Whether all that can be cut was last drawn with a button for the rest.
    fn is_settled(&self, cx: &App) -> bool {
        let mut result = self.result.iter();
        result.all(|(_, said)| said.is_settled(cx)) && self.decisions.read(cx).is_settled(cx)
    }

    /// Adds the `parts` of `open`: where it stands, what it asks, its steps and
    /// what happened in it.
    fn render_parts(
        &mut self,
        workflows: &Workflows,
        open: &OpenRun,
        parts: &mut Vec<AnyElement>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        if let Some(listed) = workflows.listed(open.id()) {
            let pause = pause_button(self.app.clone(), cx);
            let pause = pause.map(|pause| self.stops.button("workflow-pause", pause, cx));
            let cancel = cancel_button(self.app.clone(), cx);
            let cancel = cancel.map(|cancel| self.stops.button("workflow-cancel", cancel, cx));
            let buttons = pause.into_iter().chain(cancel).collect();
            parts.push(column(render_heading(&listed, buttons, cx)));
            parts.extend(render_notes(&listed, cx).into_iter().map(column));
            parts.push(column(self.decisions.clone()));
        }
        if let Some(failure) = open.failure() {
            let (text, theme) = (t(cx), cx.theme());
            let id = open.id().clone();
            let again = try_again(
                "workflow-run-retry",
                &self.app,
                move |app, cx| app.open_run(Some(id.clone()), cx),
                cx,
            );
            let failure = note(theme.danger, (text.run_unread)(&text.failure(failure)))
                .debug_selector(|| "workflow-run-failure".into())
                .child(again);
            parts.push(column(failure));
        }
        match open.detail() {
            Some(detail) => {
                self.render_steps(detail, open, parts, window, cx);
                parts.push(column(activity::render(detail, cx)));
            }
            None if open.failure().is_none() && *workflows.standing() != Standing::Disconnected => {
                parts.push(column(skeleton(t(cx).loading_run, cx)));
            }
            None => {}
        }
    }

    /// Adds the steps to the `parts` of the run: their heading, then their flow
    /// and what there is to say of the picked one.
    fn render_steps(
        &mut self,
        detail: &WorkflowRunDetail,
        open: &OpenRun,
        parts: &mut Vec<AnyElement>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let steps = steps::steps(detail);
        let shown = Shown {
            run: &detail.run,
            plan: detail.plan.as_ref(),
            picked: open.step(),
            stale: open.is_stale(),
            now: Timestamp::now(),
            models: host::task_choices(cx).models,
        };
        let text = t(cx);
        let heading = section(text.steps, cx).children(detail.plan.is_none().then(|| {
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(text.no_plan)
        }));
        parts.push(column(heading.pb(px(6.))));
        if steps.is_empty() {
            // None of another run's are left for the keys to go to.
            self.steps
                .draw(Vec::new(), Place::After(parts.len()), None, window, cx);
            return;
        }
        parts.push(self.render_flow(detail, &shown, parts.len(), window, cx));
        let picked = steps.iter().find(|step| Some(step.name) == shown.picked);
        let reveals = std::mem::take(&mut self.reveal_picked);
        if let Some(step) = picked {
            if reveals {
                self.steps.scroll.scroll_to_item(parts.len());
            }
            let picked = self.render_picked(step, &shown, cx);
            parts.push(column(div().pt_3().child(picked)));
        }
    }

    /// Draws the page again as soon as a step of `open` that is under way reads
    /// as taking longer.
    pub(super) fn keep_time(&mut self, open: Option<&OpenRun>, cx: &Context<Self>) {
        let now = Timestamp::now();
        let detail = open
            .filter(|open| !open.is_stale())
            .and_then(OpenRun::detail);
        let next = detail.and_then(|detail| {
            let steps = steps::steps(detail).into_iter();
            steps
                .filter(Step::is_under_way)
                .filter_map(|step| step.span(&detail.run, now))
                .map(|(since, _)| Elapsed::until_next(since, now))
                .min()
        });
        self.clock = next.map(|wait| {
            cx.spawn(async move |page, cx| {
                cx.background_executor().timer(wait).await;
                // The page may be gone by then.
                let _ = page.update(cx, |_, cx| cx.notify());
            })
        });
    }

    /// Starts `open` at its top when it is another run than the one before.
    pub(super) fn turn_to(&mut self, open: Option<&OpenRun>) {
        let id = open.map(OpenRun::id);
        if self.shown.as_ref() != id {
            self.shown = id.cloned();
            self.steps.scroll.set_offset(Point::default());
        }
    }

    /// Scrolls the open run to the button or the field that focus came to.
    pub(super) fn follow_focus(&mut self, window: &Window, cx: &App) {
        let Some((focus, at)) = self.stops.focused(window, cx) else {
            self.followed = None;
            return;
        };
        // A new one has its place once it was drawn.
        if at.is_empty() || self.followed.as_ref() == Some(&focus) {
            return;
        }
        self.followed = Some(focus);
        let view = self.view;
        let above = view.top() + REVEAL_MARGIN - at.top();
        let below = at.bottom() + REVEAL_MARGIN - view.bottom();
        let scroll = &self.steps.scroll;
        let offset = scroll.offset();
        if above > px(0.) {
            scroll.set_offset(point(offset.x, (offset.y + above).min(px(0.))));
        } else if below > px(0.) {
            scroll.set_offset(point(offset.x, offset.y - below));
        }
    }

    /// Scrolls the open run by a key.
    pub(super) fn scroll_run(&mut self, to: Move) {
        let scroll = &self.steps.scroll;
        let (offset, last) = (scroll.offset(), -scroll.max_offset().y);
        let y = match to {
            Move::Up => offset.y + KEY_SCROLL,
            Move::Down => offset.y - KEY_SCROLL,
            Move::First => px(0.),
            Move::Last => last,
        };
        scroll.set_offset(point(offset.x, y.max(last).min(px(0.))));
    }

    /// Focuses the step that the page scrolled to, unless the user went
    /// elsewhere in the meantime.
    fn end_reveal(&mut self, step: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.reveal)
            && let Some(step) = step
            && self.focus.contains_focused(window, cx)
        {
            self.steps.focus(&step, window, cx);
            cx.notify();
        }
    }
}

fn render_heading(listed: &Listed, buttons: Vec<Div>, cx: &App) -> AnyElement {
    let text = t(cx);
    let run = listed.run;
    let names = names(&run.workflow, cx);
    let state = listed.state();
    let when = |at: &str| timestamps::day_aware_now(at, tern_ui::text::locale(cx));
    let subject = run.subject.as_ref().map(|subject| subject.title.clone());
    let current = run.current_steps.iter().map(String::as_str);
    let current = (!run.current_steps.is_empty()).then(|| names.steps(current));
    v_flex()
        .gap_3()
        .pb_4()
        .child(
            v_flex()
                .gap_1()
                .child(
                    // The buttons go below the title without room for both.
                    h_flex()
                        .flex_wrap()
                        .items_start()
                        .gap_x_3()
                        .gap_y_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(TITLE_WIDTH))
                                .text_lg()
                                .font_semibold()
                                .debug_selector(|| "workflow-run-title".into())
                                .child(names.title(run).to_owned()),
                        )
                        .children(
                            (!buttons.is_empty())
                                .then(|| h_flex().flex_none().gap_2().children(buttons)),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_sm()
                        .child(marks::run_icon(state, cx))
                        .child(
                            div()
                                .text_color(marks::run_color(state, cx))
                                .child((text.state)(state)),
                        ),
                ),
        )
        .child(facts(
            [
                (text.workflow, Some(names.workflow().to_owned())),
                (text.subject, subject.filter(|title| !title.is_empty())),
                (text.current_step, current),
                (text.started, when(&run.started_at)),
                match &run.ended_at {
                    Some(ended) => (text.ended, when(ended)),
                    None => (text.updated, when(&run.updated_at)),
                },
            ],
            cx,
        ))
        .into_any_element()
}

/// How the run ended, or why it cannot go on. Why it is paused stands with the
/// button that has it go on.
fn render_notes(listed: &Listed, cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    let run = listed.run;
    if run.status == WorkflowRunStatus::Paused {
        return Vec::new();
    }
    let detail = run.detail.as_deref().map(|detail| {
        let detail = names(&run.workflow, cx).detail(detail);
        note(theme.muted_foreground, detail.into_owned())
    });
    let retired = run
        .retired
        .then(|| note(theme.warning, t(cx).retired.to_owned()));
    detail
        .into_iter()
        .chain(retired)
        .map(|note| div().pb_3().child(note).into_any_element())
        .collect()
}

/// What is known, each under its name.
pub(super) fn facts<const N: usize>(facts: [(&'static str, Option<String>); N], cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .text_xs()
        .children(known(facts, cx))
}

/// More of [`facts`], as far as they are known.
pub(super) fn known<const N: usize>(
    facts: [(&'static str, Option<String>); N],
    cx: &App,
) -> impl Iterator<Item = Div> {
    let facts = facts.into_iter();
    facts.filter_map(|(name, value)| Some(fact(name, div().child(value?), cx)))
}

/// One more of [`facts`].
pub(super) fn fact(name: &'static str, value: Div, cx: &App) -> Div {
    fact_under(div().child(name), value, cx)
}

/// One more of [`facts`] whose value starts with a small button, which the name
/// is on one line with.
pub(super) fn fact_with_control(name: &'static str, value: Div, cx: &App) -> Div {
    // The button's height and its border's.
    fact_under(h_flex().h(px(26.)).child(name), value, cx)
}

fn fact_under(name: Div, value: Div, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .items_start()
        .gap_3()
        .child(name.flex_none().w(px(96.)).text_color(muted))
        .child(value.flex_1().min_w_0())
}

pub(super) fn section(title: &'static str, cx: &App) -> Div {
    v_flex().w_full().gap_1().child(
        div()
            .text_xs()
            .font_medium()
            .text_color(cx.theme().muted_foreground)
            .child(title),
    )
}

/// A line about the run in a box of `color`.
fn note(color: Hsla, line: String) -> Div {
    v_flex()
        .w_full()
        .items_start()
        .px_3()
        .py_2()
        .gap_2()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(color.opacity(0.3))
        .bg(color.opacity(0.08))
        .text_xs()
        .child(line)
}

fn skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("workflow-run-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .gap_3()
        .child(look::skeleton(Line, cx).w_16().h_2())
        .children([0.36, 0.44, 0.3].map(|width| {
            h_flex()
                .h_6()
                .gap_2()
                .child(look::skeleton(Pill, cx).size_3p5().flex_none())
                .child(look::skeleton(Line, cx).w(relative(width)).h_3())
        }))
}
