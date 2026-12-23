//! The open run: where it stands, what it asks and its steps.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::timestamps;
use tern_protocol::workflow::{
    WorkflowDecision, WorkflowQuestion, WorkflowRunDetail, WorkflowRunStatus,
};
use tern_scheduled::workflows::Listed;
use tern_scheduled::workflows::state::{OpenRun, Standing, Workflows};
use tern_scheduled::workflows::steps::{Step, StepState, steps};
use tern_ui::look::{self, Lucide, SkeletonShape::*};

use super::list::try_again;
use super::text::t;
use super::{WorkflowsPage, marks};

/// The widest the run's lines go.
const WIDTH: f32 = 720.;

impl WorkflowsPage {
    /// `open`, with the way back to the list when it takes the list's place.
    pub(super) fn render_run(
        &mut self,
        workflows: &Workflows,
        open: &OpenRun,
        back: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut blocks: Vec<AnyElement> = Vec::new();
        if let Some(listed) = workflows.listed(open.id()) {
            blocks.push(render_heading(&listed, cx));
            blocks.extend(render_notes(&listed, cx));
            blocks.extend(render_questions(&listed.questions, cx));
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
            blocks.push(failure.into_any_element());
        }
        match open.detail() {
            Some(detail) => {
                let steps = self.render_steps(detail, open.step(), blocks.len() + 1, window, cx);
                blocks.extend(steps);
            }
            None if open.failure().is_none() && *workflows.standing() != Standing::Disconnected => {
                blocks.push(skeleton(t(cx).loading_run, cx).into_any_element());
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
                // Each part is a child of its own, so a step can be scrolled to.
                div()
                    .id("workflow-run")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.steps.scroll)
                    .px_6()
                    .pt_4()
                    .pb_6()
                    .children(
                        blocks
                            .into_iter()
                            .map(|block| div().w_full().max_w(px(WIDTH)).mx_auto().child(block)),
                    ),
            )
            .into_any_element()
    }

    /// The heading of the steps, then a row for each, drawn after `before`
    /// parts of the run. The heading is one of those.
    fn render_steps(
        &mut self,
        detail: &WorkflowRunDetail,
        picked: Option<&str>,
        before: usize,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let steps = steps(detail);
        let names = steps.iter().map(|step| step.name.to_owned()).collect();
        let picked = picked.map(str::to_owned);
        let focuses = self.steps.draw(names, before, picked.as_ref(), window, cx);
        let text = t(cx);
        let theme = cx.theme();
        let heading = section(text.steps, cx).children(detail.plan.is_none().then(|| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text.no_plan)
        }));
        std::iter::once(heading.pb_1().into_any_element())
            .chain(steps.iter().zip(focuses).map(|(step, focus)| {
                let picked = picked.as_deref() == Some(step.name);
                self.render_step(step, picked, focus, cx)
            }))
            .collect()
    }

    /// A step: how far it is, and the thread it works in. The picked one says
    /// more.
    fn render_step(
        &self,
        step: &Step,
        picked: bool,
        focus: FocusHandle,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let theme = cx.theme();
        let word = (text.step_state)(step.state);
        // Why the step failed, or what is off about it. One that ended with
        // the run has none of its own.
        let detail = step
            .taken
            .and_then(|taken| taken.detail.as_deref())
            .filter(|_| step.state != StepState::Ended);
        let thread = step.taken.and_then(|taken| taken.thread.clone());
        let row = v_flex()
            .id(SharedString::from(format!("workflow-step-{}", step.name)))
            .debug_selector(|| format!("workflow-step-{}", step.name))
            .track_focus(&focus)
            .role(Role::ListItem)
            .aria_label(format!("{}. {word}", step.name))
            .aria_selected(picked)
            .w_full()
            .px(px(7.))
            .py(px(5.))
            .gap_1()
            .cursor_pointer();
        let ring = theme.ring;
        let app = self.app.clone();
        let pick = (!picked).then(|| step.name.to_owned());
        look::picked(row, picked, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(
                h_flex()
                    .min_h(px(24.))
                    .gap_2()
                    .child(marks::step_icon(step.state, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(step.name.to_owned()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(marks::step_color(step.state, cx))
                            .child(word),
                    )
                    // Kept free without a thread, so the words line up.
                    .child(div().flex_none().size_6().children(thread.map(|thread| {
                        let app = self.app.clone();
                        look::icon_button(
                            SharedString::from(format!("workflow-step-thread-{}", step.name)),
                            Lucide::MessageCircle,
                            text.open_thread,
                        )
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            app.open_thread(thread.clone(), window, cx)
                        })
                    }))),
            )
            .children(detail.map(|detail| {
                div()
                    .pl(px(22.))
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail.to_owned())
            }))
            .when(picked, |row| {
                row.child(render_step_facts(step, cx).pl(px(22.)).pb_1())
            })
            .on_click(move |_, _, cx| app.pick_step(pick.clone(), cx))
            .into_any_element()
    }

    /// The step that was picked before the server sent the run, once it did.
    pub(super) fn take_revealed(&mut self, workflows: &Workflows) -> Option<String> {
        let open = workflows
            .open_run()
            .filter(|open| open.detail().is_some())?;
        std::mem::take(&mut self.reveal)
            .then(|| open.step().map(str::to_owned))
            .flatten()
    }

    /// Scrolls to `step`, and focuses it unless the user went elsewhere in
    /// the meantime.
    pub(super) fn reveal(&mut self, step: &str, window: &mut Window, cx: &mut Context<Self>) {
        let step = step.to_owned();
        if self.focus.contains_focused(window, cx) {
            self.steps.focus(&step, window, cx);
        } else {
            self.steps.scroll_to(&step);
        }
        cx.notify();
    }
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

fn render_step_facts(step: &Step, cx: &App) -> Div {
    let text = t(cx);
    let taken = step.taken;
    let when = |at: &str| timestamps::day_aware_now(at, tern_ui::text::locale(cx));
    let decision = |decision: &WorkflowDecision| {
        let line = text.decision_line(decision);
        match &decision.reason {
            Some(reason) => format!("{line}\n{reason}"),
            None => line,
        }
    };
    facts(
        [
            (text.kind, Some((text.step_kind)(step.kind).to_owned())),
            (
                text.started,
                taken.and_then(|taken| when(&taken.started_at)),
            ),
            (
                text.ended,
                taken.and_then(|taken| when(taken.ended_at.as_deref()?)),
            ),
            (
                text.attempts,
                taken
                    .filter(|taken| taken.attempts > 1)
                    .map(|taken| taken.attempts.to_string()),
            ),
            (
                text.ahead,
                taken
                    .and_then(|taken| taken.ahead)
                    .filter(|ahead| *ahead > 0)
                    .map(|ahead| ahead.to_string()),
            ),
            (
                text.decision,
                taken
                    .and_then(|taken| taken.decision.as_ref())
                    .map(decision),
            ),
        ],
        cx,
    )
}

/// What is known, each under its name.
fn facts<const N: usize>(facts: [(&'static str, Option<String>); N], cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    let facts = facts.into_iter();
    v_flex()
        .w_full()
        .gap_1()
        .text_xs()
        .children(facts.filter_map(|(name, value)| {
            let value = value?;
            Some(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(div().flex_none().w(px(96.)).text_color(muted).child(name))
                    .child(div().flex_1().min_w_0().child(value)),
            )
        }))
}

fn section(title: &'static str, cx: &App) -> Div {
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
