//! What the page says of a run's steps, whether they show as a flow or as a
//! list, and that list: a row for each step, in the order of the plan, for a
//! page too narrow for the flow.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{self, Elapsed};
use tern_protocol::workflow::{WorkflowDecision, WorkflowRun, WorkflowStepKind};
use tern_providers_interface::ModelChoice;
use tern_scheduled::workflows::steps::{Step, StepState};
use tern_ui::look::{self, Lucide};

use super::run::facts;
use super::text::t;
use super::{WorkflowsPage, marks};
use crate::pickers;

/// How far what stands under a step's name starts in: its icon and the gap
/// after it.
pub(super) const INDENT: f32 = 22.;

/// What the steps of a run are drawn from besides themselves.
pub(super) struct Shown<'a> {
    pub(super) run: &'a WorkflowRun,
    pub(super) picked: Option<&'a str>,
    /// Whether the run may have gone on since the server sent it.
    pub(super) stale: bool,
    pub(super) now: Timestamp,
    /// The models the server can run now.
    pub(super) models: Vec<ModelChoice>,
}

impl Shown<'_> {
    /// How long `step` took, or has taken so far. `None` for one under way
    /// that may have ended since.
    pub(super) fn elapsed(&self, step: &Step) -> Option<Elapsed> {
        if self.stale && step.is_under_way() {
            return None;
        }
        let (since, until) = step.span(self.run, self.now)?;
        Some(Elapsed::between(since, until))
    }

    /// The provider and model `step` runs on, once that is decided. A model
    /// that is not among those the server can run now goes by its id alone.
    pub(super) fn model(&self, step: &Step) -> Option<String> {
        let selection = step.planned?.model_selection.as_ref()?;
        let name = pickers::model_name(&self.models, selection);
        let choice = self.models.iter().find(|choice| choice.is(selection));
        let provider = choice.map(|choice| choice.provider.as_str());
        match provider {
            // "Claude Opus 5.5" names Claude already.
            Some(provider) if !name.starts_with(provider) => Some(format!("{provider} {name}")),
            _ => Some(name).filter(|name| !name.is_empty()),
        }
    }

    /// Why `step` failed, or what is off about it. One that ended with the run
    /// has no reason of its own.
    fn why<'s>(&self, step: &Step<'s>) -> Option<&'s str> {
        step.taken
            .and_then(|taken| taken.detail.as_deref())
            .filter(|_| step.state != StepState::Ended)
    }

    /// What a screen reader says of `step`.
    pub(super) fn label(&self, step: &Step, cx: &App) -> String {
        let text = t(cx);
        let attempts = step.taken.map_or(0, |taken| taken.attempts);
        [
            Some(step.name.to_owned()),
            Some((text.step_state)(step.state).to_owned()),
            Some((text.step_kind)(step.kind).to_owned()),
            self.model(step),
            self.elapsed(step).map(text.elapsed),
            (attempts > 1).then(|| (text.attempt)(attempts)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(". ")
    }
}

impl WorkflowsPage {
    /// The steps as a list, drawn after `before` parts of the run.
    pub(super) fn render_rows(
        &mut self,
        steps: &[Step],
        shown: &Shown,
        before: usize,
        window: &Window,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let names = steps.iter().map(|step| step.name.to_owned()).collect();
        let picked = shown.picked.map(str::to_owned);
        let focuses = self
            .steps
            .draw(names, Some(before), picked.as_ref(), window, cx);
        steps
            .iter()
            .zip(focuses)
            .map(|(step, focus)| self.render_row_of(step, shown, focus, cx))
            .collect()
    }

    /// A step: how far it is, and the thread it works in. The picked one says
    /// more.
    fn render_row_of(
        &self,
        step: &Step,
        shown: &Shown,
        focus: FocusHandle,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let picked = shown.picked == Some(step.name);
        let row = v_flex().w_full().px(px(7.)).py(px(5.)).gap_1();
        let ring = theme.ring;
        let row = look::picked(self.step(row, step, shown, focus, cx), picked, cx)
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
                    .child(render_state(step, cx))
                    // Kept free without a thread, so the words line up.
                    .child(
                        div()
                            .flex_none()
                            .size_6()
                            .children(self.thread_button(step, cx)),
                    ),
            );
        match picked {
            true => row.child(
                v_flex()
                    .pl(px(INDENT))
                    .pb_1()
                    .gap_2()
                    .children(render_why(step, shown, cx))
                    .child(render_facts(step, shown, cx)),
            ),
            false => row.children(
                render_why(step, shown, cx).map(|why| div().pl(px(INDENT)).pb_1().child(why)),
            ),
        }
        .into_any_element()
    }

    /// `element` as a step the user can pick and move to.
    pub(super) fn step(
        &self,
        element: Div,
        step: &Step,
        shown: &Shown,
        focus: FocusHandle,
        cx: &App,
    ) -> Stateful<Div> {
        let picked = shown.picked == Some(step.name);
        let app = self.app.clone();
        // Picked again, it is let go of.
        let pick = (!picked).then(|| step.name.to_owned());
        element
            .id(SharedString::from(format!("workflow-step-{}", step.name)))
            .debug_selector(|| format!("workflow-step-{}", step.name))
            .track_focus(&focus)
            .role(Role::ListItem)
            .aria_label(shown.label(step, cx))
            .aria_selected(picked)
            .cursor_pointer()
            .on_click(move |_, _, cx| app.pick_step(pick.clone(), cx))
    }

    /// Opens the thread `step` works in, if it has one.
    pub(super) fn thread_button(&self, step: &Step, cx: &App) -> Option<Button> {
        let thread = step.taken?.thread.clone()?;
        let app = self.app.clone();
        Some(
            look::icon_button(
                SharedString::from(format!("workflow-step-thread-{}", step.name)),
                Lucide::MessageCircle,
                t(cx).open_thread,
            )
            .debug_selector(|| format!("workflow-step-thread-{}", step.name))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                app.open_thread(thread.clone(), window, cx)
            }),
        )
    }

    /// What there is to say of the step picked in the flow, whose own card has
    /// no room for it.
    pub(super) fn render_picked(&self, step: &Step, shown: &Shown, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let thread = step.taken.and_then(|taken| taken.thread.clone());
        v_flex()
            .debug_selector(|| "workflow-picked-step".into())
            .w_full()
            .px_3()
            .py(px(10.))
            .gap_2()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .child(
                        h_flex()
                            .flex_none()
                            .h_6()
                            .child(marks::step_icon(step.state, cx)),
                    )
                    // In as many lines as it takes: its card may have cut it.
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py_0p5()
                            .text_sm()
                            .line_height(rems(1.25))
                            .font_medium()
                            .child(step.name.to_owned()),
                    )
                    .child(h_flex().flex_none().h_6().child(render_state(step, cx)))
                    .children(thread.map(|thread| {
                        let app = self.app.clone();
                        Button::new("workflow-picked-thread")
                            .outline()
                            .small()
                            .icon(Lucide::MessageCircle)
                            .label(t(cx).open_thread)
                            .on_click(move |_, window, cx| {
                                app.open_thread(thread.clone(), window, cx)
                            })
                    })),
            )
            .child(
                v_flex()
                    .pl(px(INDENT))
                    .gap_2()
                    .children(render_why(step, shown, cx))
                    .child(render_facts(step, shown, cx)),
            )
            .into_any_element()
    }
}

/// The word for how far `step` is, in its color.
pub(super) fn render_state(step: &Step, cx: &App) -> Div {
    div()
        .flex_none()
        .text_xs()
        .text_color(marks::step_color(step.state, cx))
        .child((t(cx).step_state)(step.state))
}

fn render_why(step: &Step, shown: &Shown, cx: &App) -> Option<Div> {
    let why = shown.why(step)?;
    Some(
        div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(why.to_owned()),
    )
}

fn render_facts(step: &Step, shown: &Shown, cx: &App) -> Div {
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
    let facts = facts(
        [
            (text.kind, Some((text.step_kind)(step.kind).to_owned())),
            (text.model, shown.model(step)),
            (
                text.started,
                taken.and_then(|taken| when(&taken.started_at)),
            ),
            (
                text.ended,
                taken.and_then(|taken| when(taken.ended_at.as_deref()?)),
            ),
            (text.took, shown.elapsed(step).map(text.elapsed)),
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
    );
    // The thread holds the whole of an agent's reply.
    let lines = match step.kind {
        WorkflowStepKind::Agent => 6,
        _ => 20,
    };
    facts.when_some(step.result(), |facts, result| {
        let result = div().line_clamp(lines).text_ellipsis().child(result);
        facts.child(super::run::fact(text.result, result, cx))
    })
}
