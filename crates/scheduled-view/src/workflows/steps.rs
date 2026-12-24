//! What the page says of a run's steps besides where each sits in the flow.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{self, Elapsed};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{WorkflowDecision, WorkflowPlan, WorkflowRun, WorkflowStepKind};
use tern_providers_interface::ModelChoice;
use tern_scheduled::workflows::steps::{self, Produced, Step, StepAgent, StepState, Workers};
use tern_ui::look::{self, Lucide};

use super::run::{fact, facts, known};
use super::said::Said;
use super::text::t;
use super::{WorkflowsPage, agents, marks, names};
use crate::pickers;

/// How far what stands under a step's name starts in: its icon and the gap
/// after it.
pub(super) const INDENT: f32 = 22.;

/// What the steps of a run are drawn from besides themselves.
pub(super) struct Shown<'a> {
    pub(super) run: &'a WorkflowRun,
    pub(super) plan: Option<&'a WorkflowPlan>,
    pub(super) picked: Option<&'a str>,
    /// Whether the run may have gone on since the server sent it.
    pub(super) stale: bool,
    pub(super) now: Timestamp,
    /// The models the server can run now.
    pub(super) models: Vec<ModelChoice>,
}

impl Shown<'_> {
    /// What `step` is called.
    pub(super) fn name(&self, step: &Step, cx: &App) -> String {
        names(&self.run.workflow, cx).step(step.name).into_owned()
    }

    /// How long `step` took, or has taken so far. `None` for one under way
    /// that may have ended since.
    pub(super) fn elapsed(&self, step: &Step) -> Option<Elapsed> {
        if self.stale && step.is_under_way() {
            return None;
        }
        let (since, until) = step.span(self.run, self.now)?;
        Some(Elapsed::between(since, until))
    }

    /// How many agents `step` stands for while the list that they work through
    /// is not there yet.
    pub(super) fn stands_for(&self, step: &Step, cx: &App) -> Option<String> {
        match step.workers(self.plan?)? {
            (Workers::UpTo(most), _) => Some((t(cx).up_to)(most)),
            (Workers::InAll(_), _) => None,
        }
    }

    /// The provider and model `step` runs on, once that is decided.
    pub(super) fn model(&self, step: &Step) -> Option<String> {
        self.model_name(step.planned?.model_selection.as_ref()?)
    }

    /// Whether `step` takes another agent, on a server that can change it.
    pub(super) fn agent(&self, step: &Step) -> Option<StepAgent> {
        step.agent(self.run)
    }

    /// The provider and model of `selection`. A model that is not among those
    /// the server can run now goes by its id alone.
    pub(super) fn model_name(&self, selection: &ModelSelection) -> Option<String> {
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

    /// What its card says of `step`, each part of it for itself.
    pub(super) fn said_of(&self, step: &Step, cx: &App) -> Vec<String> {
        let text = t(cx);
        let attempts = step.taken.map_or(0, |taken| taken.attempts);
        [
            Some(self.name(step, cx)),
            Some((text.step_state)(step.state).to_owned()),
            Some((text.step_kind)(step.kind).to_owned()),
            self.stands_for(step, cx),
            self.model(step),
            // Without a connection the user cannot change it now.
            self.agent(step)
                .filter(|agent| *agent != StepAgent::Open || !self.stale)
                .map(|agent| (agents::text::t(cx).takes)(agent).to_owned()),
            self.elapsed(step).map(text.elapsed),
            (attempts > 1).then(|| (text.attempt)(attempts)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

impl WorkflowsPage {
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
            .aria_label(shown.said_of(step, cx).join(". "))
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
    pub(super) fn render_picked(
        &self,
        step: &Step,
        shown: &Shown,
        cx: &Context<Self>,
    ) -> AnyElement {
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
                            .child(shown.name(step, cx)),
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
                    .child(
                        self.render_facts(step, shown, cx)
                            .children(self.render_result(step, shown, cx)),
                    ),
            )
            .into_any_element()
    }

    /// Has [`Self::result`] be what the picked step came to in words.
    pub(super) fn follow_result(&mut self, cx: &mut Context<Self>) {
        let app = self.app.clone();
        let picked = app.workflows(cx).and_then(|workflows| {
            let open = workflows.open_run()?;
            let detail = open.detail()?;
            let mut steps = steps::steps(detail).into_iter();
            let step = steps.find(|step| Some(step.name) == open.step())?;
            let Produced::Words(words) = step.result()? else {
                return None;
            };
            let words = names(&detail.run.workflow, cx).text(words).into_owned();
            Some(((open.id().clone(), step.name.to_owned()), words))
        });
        let before = self.result.take();
        let Some((step, words)) = picked else {
            return;
        };
        let before = before.filter(|(of, _)| *of == step).map(|(_, said)| said);
        let said = match before {
            Some(said) if said.source() == words => said,
            before => Said::new(words, before.as_ref(), cx),
        };
        self.result = Some((step, said));
    }

    /// What `step` came to, as one more of its facts.
    fn render_result(&self, step: &Step, shown: &Shown, cx: &Context<Self>) -> Option<Div> {
        // The thread holds the whole of an agent's reply.
        let lines = match step.kind {
            WorkflowStepKind::Agent => 6,
            _ => 20,
        };
        let result = match step.result()? {
            Produced::Words(_) => {
                let (_, said) = self.result.as_ref()?;
                let fold = said.fold("workflow-result-fold", &shown.name(step, cx), cx);
                let fold = fold.map(|fold| {
                    fold.debug_selector(|| "workflow-result-fold".into())
                        .on_click(cx.listener(|page, _, _, cx| {
                            if let Some((_, said)) = &mut page.result {
                                said.toggle();
                            }
                            cx.notify();
                        }))
                });
                v_flex()
                    .gap_1()
                    .child(said.text(lines))
                    .children(fold.map(|fold| h_flex().child(fold)))
            }
            Produced::Data(data) => div().line_clamp(lines).text_ellipsis().child(data),
        };
        Some(fact(t(cx).result, result, cx))
    }

    fn render_facts(&self, step: &Step, shown: &Shown, cx: &Context<Self>) -> Div {
        let text = t(cx);
        let taken = step.taken;
        let when = |at: &str| timestamps::day_aware_now(at, tern_ui::text::locale(cx));
        let decision = |decision: &WorkflowDecision| {
            let line = text.decision_line(decision, names(&shown.run.workflow, cx));
            match &decision.reason {
                Some(reason) => format!("{line}\n{reason}"),
                None => line,
            }
        };
        let kind = facts(
            [(text.kind, Some((text.step_kind)(step.kind).to_owned()))],
            cx,
        );
        let workers = shown.plan.and_then(|plan| step.workers(plan));
        let rest = [
            (
                text.workers,
                workers.map(|(workers, at_once)| (text.workers_line)(workers, at_once)),
            ),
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
        ];
        kind.children(self.render_agent(step, shown, cx))
            .children(known(rest, cx))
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
