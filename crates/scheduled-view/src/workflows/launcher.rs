//! The dialog that asks for a second opinion: the question, the project it is
//! about and the models that answer and compare, over the steps the server
//! would run with them.
//!
//! - The steps are the server's own plan (`workflows.plan`), asked for again
//!   whenever the project or a model changes. Only what they were planned with
//!   starts.
//! - What the user has not picked follows the project: its model answers first
//!   and compares.
//! - The dialog stays open until the server answered the start, and then the
//!   run opens.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::{ProjectId, WorkflowRunId};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowPlan, WorkflowPlanInput, WorkflowPlanStep, WorkflowStartInput, WorkflowStartResult,
    WorkflowStepKind,
};
use tern_providers_interface::ModelChoice;
use tern_scheduled::workflows::launch::{self, SECOND_OPINION, Setup, Starts};
use tern_scheduled::workflows::layout::stages;
use tern_scheduled::workflows::{Failure, names};
use tern_ui::look::{self, Lucide, SkeletonShape::*};
use tern_ui::surfaces;

use crate::host::{self, TaskProject};
use crate::pickers;
use text::t;

#[cfg(test)]
mod tests;
mod text;

/// What the launcher asks of the active server, through the app. The projects
/// and the models come from [`crate::host`].
pub trait Host {
    /// Whether the server has the workflow.
    fn offers_second_opinion(&self, cx: &App) -> bool;
    /// The project the user came from, if one was open.
    fn current_project(&self, cx: &App) -> Option<ProjectId>;
    /// The plan of a run started with `input`.
    fn plan(&self, input: WorkflowPlanInput, cx: &mut App) -> Task<Result<WorkflowPlan, Failure>>;
    /// Starts a run. The launcher waits for the answer also once it is closed.
    fn start(
        &self,
        input: WorkflowStartInput,
        cx: &mut App,
    ) -> Task<Result<WorkflowStartResult, Failure>>;
    /// Shows the run that was started.
    fn open_run(&self, run: WorkflowRunId, window: &mut Window, cx: &mut App);
}

/// The least width of a step.
const STEP_WIDTH: f32 = 180.;

/// Opens the launcher as a centered dialog, on its question.
pub fn open(app: Rc<dyn Host>, window: &mut Window, cx: &mut App) {
    let launcher = cx.new(|cx| Launcher::new(app, window, cx));
    show(launcher, window, cx);
}

fn show(launcher: Entity<Launcher>, window: &mut Window, cx: &mut App) {
    let focus = Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            let question = launcher.read(cx).question.focus_handle(cx);
            question.focus(window, cx);
        }
        launcher.update(cx, Launcher::follow);
        let text = t(cx);
        let state = launcher.read(cx);
        let start = launcher.clone();
        let confirm = Button::new("start-workflow")
            .debug_selector(|| "launcher-start".into())
            .primary()
            .label(text.start)
            .loading(state.starting)
            .disabled(state.starting || !state.is_ready())
            .on_click(move |_, window, cx| {
                start.update(cx, |launcher, cx| launcher.start(window, cx))
            });
        let footer = surfaces::form_footer(state.problem(cx), text.cancel, confirm, cx);
        let title = names::workflow(SECOND_OPINION, tern_ui::text::locale(cx));
        surfaces::dialog(dialog, title, launcher.clone(), cx).footer(footer)
    });
}

/// A part of the run that a model does.
#[derive(Debug, Clone, Copy)]
enum Part {
    First,
    Second,
    Comparison,
}

impl Part {
    const ALL: [Self; 3] = [Self::First, Self::Second, Self::Comparison];

    /// The step it is in the plan.
    fn step(self) -> &'static str {
        match self {
            Self::First => "first-answer",
            Self::Second => "second-answer",
            Self::Comparison => "compare",
        }
    }

    fn of(step: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|part| part.step() == step)
    }
}

/// What the active server offers and what of it is chosen, by the user or for
/// them.
#[derive(Default)]
struct Form {
    connected: bool,
    offered: bool,
    projects: Vec<TaskProject>,
    models: Vec<ModelChoice>,
    project: Option<ProjectId>,
    /// The model of each [`Part`].
    chosen: [Option<ModelSelection>; 3],
}

impl Form {
    fn setup(&self) -> Option<Setup> {
        let [first, second, comparison] = self.chosen.clone();
        let setup = Setup {
            project: self.project.clone()?,
            first: first?,
            second: second?,
            comparison: comparison?,
        };
        self.offered.then_some(setup)
    }
}

/// The plan of a setup.
struct Preview {
    setup: Setup,
    /// Until this one comes, the plan of the setup before.
    plan: Option<WorkflowPlan>,
    state: Planning,
    /// Dropped with a setup that changed, so a late answer is not taken for
    /// the next one's.
    _asking: Task<()>,
}

#[derive(PartialEq)]
enum Planning {
    Asking,
    Done,
    Failed(Failure),
}

struct Launcher {
    app: Rc<dyn Host>,
    question: Entity<TextareaState>,
    /// The project the user picked.
    project: Option<ProjectId>,
    /// The model the user picked for each [`Part`].
    picked: [Option<ModelSelection>; 3],
    form: Form,
    preview: Option<Preview>,
    starts: Starts,
    starting: bool,
    error: Option<SharedString>,
    _typing: Subscription,
}

impl Launcher {
    fn new(app: Rc<dyn Host>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx).question_placeholder;
        let question = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 8)
                .placeholder(placeholder)
        });
        let typing = cx.subscribe(&question, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.error = None;
                cx.notify();
            }
        });
        Self {
            app,
            question,
            project: None,
            picked: [None, None, None],
            form: Form::default(),
            preview: None,
            starts: Starts::default(),
            starting: false,
            error: None,
            _typing: typing,
        }
    }

    /// Takes in what the server offers now, and asks for the plan again when
    /// it is not the one of what is chosen.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let form = self.read(cx);
        let reconnected = form.connected && !self.form.connected;
        self.form = form;
        let Some(setup) = self.form.setup() else {
            self.preview = None;
            return;
        };
        let current = self.preview.as_ref().is_some_and(|preview| {
            let failed = matches!(preview.state, Planning::Failed(_));
            preview.setup == setup && !(failed && reconnected)
        });
        if !current {
            self.plan(setup, cx);
        }
    }

    fn read(&self, cx: &App) -> Form {
        let choices = host::task_choices(cx);
        let models = launch::answering(choices.models);
        let listed = |id: &ProjectId| choices.projects.iter().any(|project| project.id == *id);
        let project = self
            .project
            .clone()
            .filter(listed)
            .or_else(|| self.app.current_project(cx).filter(listed))
            .or_else(|| choices.projects.first().map(|project| project.id.clone()));
        let own = project
            .as_ref()
            .and_then(|project| host::default_task_model(project, cx))
            .filter(|own| models.iter().any(|model| model.is(own)));
        let selected = |model: &ModelChoice| host::task_model(model, None, cx);

        let [first, second, comparison] = self.picked.clone();
        let first = first
            .or_else(|| own.clone())
            .or_else(|| models.first().map(selected));
        let second = second.or_else(|| {
            let first = first.as_ref()?;
            launch::second_model(&models, first).map(selected)
        });
        let comparison = comparison.or(own).or_else(|| first.clone());
        Form {
            connected: choices.connected,
            offered: self.app.offers_second_opinion(cx),
            projects: choices.projects,
            models,
            project,
            chosen: [first, second, comparison],
        }
    }

    fn plan(&mut self, setup: Setup, cx: &mut Context<Self>) {
        let answer = self.app.plan(setup.plan(), cx);
        let asking = cx.spawn(async move |this, cx| {
            let answer = answer.await;
            // Closed, the launcher has nothing to show it in.
            let _ = this.update(cx, |this, cx| {
                let Some(preview) = &mut this.preview else {
                    return;
                };
                preview.state = match answer {
                    Ok(plan) => {
                        preview.plan = Some(plan);
                        Planning::Done
                    }
                    Err(failure) => Planning::Failed(failure),
                };
                cx.notify();
            });
        });
        self.preview = Some(Preview {
            setup,
            plan: self.preview.take().and_then(|preview| preview.plan),
            state: Planning::Asking,
            _asking: asking,
        });
    }

    /// Whether the steps on screen are those a start would run.
    fn is_ready(&self) -> bool {
        self.form.connected
            && self
                .preview
                .as_ref()
                .is_some_and(|preview| preview.state == Planning::Done)
    }

    /// Why it cannot start, or did not. What keeps the steps from showing
    /// stands in their place.
    fn problem(&self, cx: &App) -> Option<SharedString> {
        let planned = self.preview.as_ref();
        let lost = !self.form.connected
            && planned.is_some_and(|preview| !matches!(preview.state, Planning::Failed(_)));
        self.error
            .clone()
            .or_else(|| lost.then(|| t(cx).offline.into()))
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.follow(cx);
        let Some(preview) = self.preview.as_ref().filter(|_| self.is_ready()) else {
            cx.notify();
            return;
        };
        if self.starting {
            return;
        }
        let question = self.question.read(cx).value();
        let input = match self.starts.next(&preview.setup, &question) {
            Ok(input) => input,
            Err(error) => {
                self.error = Some(t(cx).question_error(error).into());
                self.question.focus_handle(cx).focus(window, cx);
                cx.notify();
                return;
            }
        };
        let answer = self.app.start(input, cx);
        self.starting = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            // Closed, the launcher leaves the run to the list.
            let _ = this.update_in(cx, |this, window, cx| {
                this.starting = false;
                match answer {
                    Ok(started) => {
                        window.close_dialog(cx);
                        this.app.open_run(started.run_id, window, cx);
                    }
                    Err(failure) => this.error = Some(t(cx).start_failure(&failure).into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick(&mut self, part: Part, model: &ModelChoice, cx: &mut Context<Self>) {
        let current = self.form.chosen[part as usize].clone();
        self.picked[part as usize] = Some(host::task_model(model, current.as_ref(), cx));
        self.error = None;
        cx.notify();
    }

    fn render_project(&self, cx: &mut Context<Self>) -> AnyElement {
        let launcher = cx.weak_entity();
        pickers::project(
            "launcher-project",
            &self.form.projects,
            self.form.project.as_ref(),
            t(cx).choose_project,
            move |project, cx| {
                // The dialog outlives its menus.
                let _ = launcher.update(cx, |launcher, cx| {
                    launcher.project = Some(project);
                    launcher.error = None;
                    cx.notify();
                });
            },
        )
    }

    fn render_model(&self, part: Part, cx: &mut Context<Self>) -> AnyElement {
        let launcher = cx.weak_entity();
        pickers::model(
            part.step(),
            &self.form.models,
            self.form.chosen[part as usize].as_ref(),
            t(cx).choose_model,
            move |model, cx| {
                let _ = launcher.update(cx, |launcher, cx| launcher.pick(part, model, cx));
            },
        )
    }

    /// The steps the run would take, with the models that take them, or why
    /// there are none to show.
    fn render_steps(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let (muted, danger) = (cx.theme().muted_foreground, cx.theme().danger);
        let card = v_flex()
            .p_3()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(cx.theme().border)
            .bg(look::code_surface(cx));
        let plan = self.preview.as_ref().and_then(|preview| {
            let current = preview.state == Planning::Done;
            Some((preview.plan.as_ref()?, current))
        });
        let calls = plan.map(|(plan, _)| (text.agent_calls)(launch::agent_calls(plan)));
        let failure = self
            .preview
            .as_ref()
            .and_then(|preview| match &preview.state {
                Planning::Failed(failure) => Some(text.plan_failure(failure)),
                _ => None,
            });
        let card = match plan {
            Some((plan, current)) => {
                let rows = stages(plan).into_iter().map(|stage| {
                    let alone = stage.len() == 1;
                    let steps = stage
                        .into_iter()
                        .map(|step| self.render_step(step, alone, cx));
                    let steps: Vec<AnyElement> = steps.collect();
                    // Too narrow for both, they stand one over the other.
                    h_flex()
                        .flex_wrap()
                        .items_stretch()
                        .gap_2()
                        .children(steps)
                        .into_any_element()
                });
                let rows = rows.collect();
                card.when(!current, |card| card.opacity(0.6))
                    .children(joined(rows, cx))
            }
            None if self.preview.is_none() => {
                let why = match &self.form {
                    form if !form.connected => text.offline,
                    form if !form.offered => text.not_offered,
                    form if form.projects.is_empty() => text.no_projects,
                    _ => text.no_models,
                };
                card.child(
                    div()
                        .debug_selector(|| "launcher-no-plan".into())
                        .text_xs()
                        .text_color(muted)
                        .child(why),
                )
            }
            // Without a plan to show them in, the models can still be changed.
            None if failure.is_some() => card.gap_1p5().children(Part::ALL.map(|part| {
                let name = names::step(SECOND_OPINION, part.step(), tern_ui::text::locale(cx));
                h_flex()
                    .justify_between()
                    .gap_3()
                    .text_xs()
                    .child(div().flex_none().child(name))
                    .child(v_flex().min_w_0().child(self.render_model(part, cx)))
            })),
            None => card.children(joined(planning(cx), cx)),
        };
        let failure = failure.map(|failure| {
            h_flex()
                .debug_selector(|| "launcher-plan-failed".into())
                .gap_3()
                .text_xs()
                .child(div().flex_1().min_w_0().text_color(danger).child(failure))
                .when(self.form.connected, |line| {
                    let again = Button::new("launcher-plan-again")
                        .debug_selector(|| "launcher-plan-again".into())
                        .outline()
                        .xsmall()
                        .label(text.try_again)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(setup) = this.form.setup() {
                                this.plan(setup, cx);
                                cx.notify();
                            }
                        }));
                    line.child(again)
                })
        });
        let heading = h_flex()
            .justify_between()
            .text_xs()
            .child(div().font_medium().child(text.steps))
            .children(calls.map(|calls| {
                div()
                    .debug_selector(|| "launcher-calls".into())
                    .text_color(muted)
                    .child(calls)
            }));
        let note = div().text_xs().text_color(muted).child(text.read_only);
        v_flex()
            .gap_1p5()
            .child(heading)
            .child(
                card.id("launcher-steps")
                    .role(Role::List)
                    .aria_label(text.steps),
            )
            .children(failure)
            .child(note)
            .into_any_element()
    }

    /// A step: what it is and who does it, all in one row when it stands
    /// `alone`.
    fn render_step(
        &self,
        step: &WorkflowPlanStep,
        alone: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let name = names::step(SECOND_OPINION, &step.name, tern_ui::text::locale(cx)).to_owned();
        let models = &self.form.models;
        let quiet = |words: String| div().truncate().text_color(muted).child(words);
        let (icon, by, model) = match step.kind {
            WorkflowStepKind::Agent => {
                let part = Part::of(&step.name);
                let model = match part {
                    Some(part) => self.form.chosen[part as usize].as_ref(),
                    None => step.model_selection.as_ref(),
                };
                let choice = model.and_then(|model| models.iter().find(|choice| choice.is(model)));
                let provider = choice.map(|choice| choice.provider.clone());
                let model = match part {
                    Some(part) => Some(self.render_model(part, cx)),
                    None => model.map(|model| {
                        let name = pickers::model_name(models, model);
                        quiet(name).into_any_element()
                    }),
                };
                (Lucide::Bot, provider, model)
            }
            WorkflowStepKind::Ask => (
                Lucide::MessageCircleQuestionMark,
                Some(t(cx).you_choose.to_owned()),
                None,
            ),
            _ => (Lucide::CircleDashed, None, None),
        };
        let selector = format!("launcher-step-{}", step.name);
        let heading = h_flex()
            .flex_1()
            .min_w_0()
            .gap_1p5()
            .child(Icon::new(icon).size_3p5().flex_none().text_color(muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_medium()
                    .child(name.clone()),
            )
            .children(by.map(|by| quiet(by).flex_none().max_w(rems(8.))));
        step_box(cx)
            .when(alone, |step| step.flex_row().items_center().gap_2())
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(Role::ListItem)
            .aria_label(name)
            .child(heading)
            // A long name of a model is cut short rather than leave the box.
            .children(model.map(|model| v_flex().min_w_0().child(model)))
            .into_any_element()
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let section = |label: &'static str, control: AnyElement| {
            v_flex()
                .gap_1p5()
                .child(div().text_xs().font_medium().child(label))
                .child(control)
                .into_any_element()
        };
        let project = self.render_project(cx);
        let steps = self.render_steps(cx);
        let about = div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text.about)
            .into_any_element();
        let question = Textarea::new(&self.question)
            .aria_label(text.question)
            .into_any_element();
        let fields = [
            about,
            section(text.question, question),
            section(text.project, project),
            steps,
        ];
        surfaces::form_body("launcher", fields, window)
    }
}

/// `stages` from top to bottom with an arrow from each to the next.
fn joined(stages: Vec<AnyElement>, cx: &App) -> Vec<AnyElement> {
    let arrow = || {
        h_flex()
            .h_5()
            .justify_center()
            .child(
                Icon::new(IconName::ArrowDown)
                    .size_3()
                    .text_color(cx.theme().muted_foreground),
            )
            .into_any_element()
    };
    let mut joined = Vec::new();
    for stage in stages {
        if !joined.is_empty() {
            joined.push(arrow());
        }
        joined.push(stage);
    }
    joined
}

fn step_box(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .min_w(px(STEP_WIDTH))
        .gap_1p5()
        .px_2p5()
        .py_2()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_xs()
}

/// In place of the steps until the first plan comes, as large as they are.
fn planning(cx: &App) -> Vec<AnyElement> {
    let line = |width: f32| look::skeleton(Line, cx).w(relative(width));
    let side_by_side = || step_box(cx).child(line(0.5).h_5()).child(line(1.).h_6());
    let alone = |line: Div| h_flex().child(step_box(cx).child(line));
    [
        h_flex()
            .flex_wrap()
            .gap_2()
            .child(side_by_side())
            .child(side_by_side()),
        alone(line(0.3).h_6()),
        alone(line(0.2).h_5()),
    ]
    .map(IntoElement::into_any_element)
    .into()
}
