//! The open run: where it stands, what it asks, its steps and what happened in
//! it.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{self, Elapsed};
use tern_protocol::workflow::{WorkflowQuestion, WorkflowRunDetail, WorkflowRunStatus};
use tern_scheduled::workflows::Listed;
use tern_scheduled::workflows::state::{OpenRun, Standing, Workflows};
use tern_scheduled::workflows::steps::{self, Step};
use tern_ui::look::{self, SkeletonShape::*};

use super::list::try_again;
use super::steps::Shown;
use super::text::t;
use super::{WorkflowsPage, activity, flow, marks};
use crate::host;

/// The widest the run's lines go. A flow can be wider.
pub(super) const WIDTH: f32 = 720.;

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
    /// `open` in `width`, with the way back to the list when it takes the
    /// list's place.
    pub(super) fn render_run(
        &mut self,
        workflows: &Workflows,
        open: &OpenRun,
        back: bool,
        width: Pixels,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        // Each part is a child of the scrolled element, so a step can be
        // scrolled to.
        let mut parts: Vec<AnyElement> = Vec::new();
        if let Some(listed) = workflows.listed(open.id()) {
            parts.push(column(render_heading(&listed, cx)));
            parts.extend(render_notes(&listed, cx).into_iter().map(column));
            parts.extend(render_questions(&listed.questions, cx).map(column));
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
                self.render_steps(detail, open, width, &mut parts, window, cx);
                parts.push(column(activity::render(detail, cx)));
            }
            None if open.failure().is_none() && *workflows.standing() != Standing::Disconnected => {
                parts.push(column(skeleton(t(cx).loading_run, cx)));
            }
            None => {}
        }
        let border = cx.theme().border;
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
            .child(
                div()
                    .id("workflow-run")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.steps.scroll)
                    .px_6()
                    .pt_4()
                    .pb_6()
                    .children(parts),
            )
            .into_any_element()
    }

    /// Adds the steps to the `parts` of the run: their heading, then their flow
    /// and what there is to say of the picked one, or a list of them where
    /// `width` has no room for the flow.
    fn render_steps(
        &mut self,
        detail: &WorkflowRunDetail,
        open: &OpenRun,
        width: Pixels,
        parts: &mut Vec<AnyElement>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let steps = steps::steps(detail);
        let shown = Shown {
            run: &detail.run,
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
        self.flow.hide();
        // The page has no width yet when it is first drawn.
        let wide = width == px(0.) || flow::fits(width);
        if !wide || steps.is_empty() {
            let rows = self.render_rows(&steps, &shown, parts.len(), window, cx);
            parts.extend(rows.into_iter().map(column));
            return;
        }
        parts.push(self.render_flow(detail, &shown, parts.len(), window, cx));
        let picked = steps.iter().find(|step| Some(step.name) == shown.picked);
        parts.extend(picked.map(|step| {
            let picked = self.render_picked(step, &shown, cx);
            column(div().pt_3().child(picked))
        }));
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
            self.opened = true;
            self.flow.hide();
            self.steps.scroll.set_offset(Point::default());
            self.flow.scroll.set_offset(Point::default());
        }
    }

    /// The step to scroll to, once the server sent the run and the page has a
    /// width: the one that was picked before that, or the one the run is at when
    /// it was just opened.
    pub(super) fn take_target(&mut self, open: Option<&OpenRun>) -> Option<Target> {
        let open = open.filter(|_| self.bounds.get().size.width > px(0.))?;
        let detail = open.detail()?;
        let (arrived, opened) = (
            std::mem::take(&mut self.reveal),
            std::mem::take(&mut self.opened),
        );
        match open.step().filter(|_| arrived) {
            Some(step) => Some(Target::Picked(step.to_owned())),
            None if arrived || opened => {
                let steps = steps::steps(detail);
                steps::current(&steps).map(|step| Target::Current(step.name.to_owned()))
            }
            None => None,
        }
    }

    /// Scrolls to `target`. The one that was picked gets the focus too, unless
    /// the user went elsewhere in the meantime.
    pub(super) fn reveal(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Target::Picked(step) => {
                if self.focus.contains_focused(window, cx) {
                    self.steps.focus(&step, window, cx);
                }
                self.scroll_to_step(&step);
            }
            // Its run was opened at the top, and stays there.
            Target::Current(step) => self.flow.show(&step),
        }
        cx.notify();
    }

    /// Scrolls to the step named `step`, in the flow or in the list.
    pub(super) fn scroll_to_step(&self, step: &String) {
        if self.flow.shows() {
            self.flow.show_in(&self.steps.scroll, step);
        } else {
            self.steps.scroll_to(step);
        }
    }
}

/// A step to scroll to, by name.
pub(super) enum Target {
    /// The one that the run was opened at.
    Picked(String),
    /// The one that the run is at.
    Current(String),
}

fn render_heading(listed: &Listed, cx: &App) -> AnyElement {
    let text = t(cx);
    let run = listed.run;
    let state = listed.state();
    let when = |at: &str| timestamps::day_aware_now(at, tern_ui::text::locale(cx));
    let subject = run.subject.as_ref().map(|subject| subject.title.clone());
    let current = (!run.current_steps.is_empty()).then(|| run.current_steps.join(", "));
    v_flex()
        .gap_3()
        .pb_4()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_lg()
                        .font_semibold()
                        .debug_selector(|| "workflow-run-title".into())
                        .child(run.title.clone()),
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
                (text.workflow, Some(run.workflow.clone())),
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

/// Why the run is paused or how it ended, and what comes next.
fn render_notes(listed: &Listed, cx: &App) -> Vec<AnyElement> {
    let text = t(cx);
    let theme = cx.theme();
    let run = listed.run;
    let paused = run.status == WorkflowRunStatus::Paused;
    let detail = run.detail.as_ref().map(|detail| {
        let color = match paused {
            true => theme.warning,
            false => theme.muted_foreground,
        };
        let resumes = run
            .resumes_at
            .as_deref()
            .filter(|_| paused)
            .and_then(|at| at.parse().ok())
            .map(|at| timestamps::ahead_now(at, tern_ui::text::locale(cx)));
        note(color, detail.clone()).children(resumes.map(|when| (text.resumes)(&when)))
    });
    let retired = run
        .retired
        .then(|| note(theme.warning, text.retired.to_owned()));
    detail
        .into_iter()
        .chain(retired)
        .map(|note| div().pb_3().child(note).into_any_element())
        .collect()
}

fn render_questions(questions: &[&WorkflowQuestion], cx: &App) -> Option<AnyElement> {
    if questions.is_empty() {
        return None;
    }
    let theme = cx.theme();
    Some(
        section(t(cx).questions, cx)
            .gap_2()
            .pb_4()
            .children(questions.iter().map(|question| {
                v_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_1()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.warning.opacity(0.3))
                    .bg(theme.warning.opacity(0.08))
                    .child(div().text_sm().font_medium().child(question.title.clone()))
                    .children(question.text.as_ref().map(|text| {
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(text.clone())
                    }))
            }))
            .into_any_element(),
    )
}

/// What is known, each under its name.
pub(super) fn facts<const N: usize>(facts: [(&'static str, Option<String>); N], cx: &App) -> Div {
    v_flex().w_full().gap_1().text_xs().children(
        facts
            .into_iter()
            .filter_map(|(name, value)| Some(fact(name, div().child(value?), cx))),
    )
}

/// One more of [`facts`].
pub(super) fn fact(name: &'static str, value: Div, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .items_start()
        .gap_3()
        .child(div().flex_none().w(px(96.)).text_color(muted).child(name))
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
