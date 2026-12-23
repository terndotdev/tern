//! The launcher under the pointer and the keyboard, on a fake server.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Empty, Entity, Global, Modifiers, Task, TestAppContext,
    VisualTestContext, Window, px, size,
};
use tern_protocol::ids::{ProjectId, WorkflowRunId};
use tern_protocol::workflow::{
    WorkflowErrorReason, WorkflowPlan, WorkflowPlanInput, WorkflowRequestError, WorkflowStartInput,
    WorkflowStartResult,
};
use tern_providers_interface::ModelChoice;
use tern_scheduled::testing::second_opinion_plan;
use tern_scheduled::workflows::Failure;
use tern_scheduled::workflows::launch::QuestionError;

use super::text::EN;
use super::{Host, Launcher, show};
use crate::host::{self, TaskChoices, TaskProject};

/// How long the fake server takes to answer.
const ANSWERS_IN: Duration = Duration::from_millis(50);

/// What the fake server offers.
struct Offered(TaskChoices);

impl Global for Offered {}

/// The app's side of the launcher.
#[derive(Default)]
struct Fake {
    /// Why the next plan, or the next start, fails.
    plan_fails: RefCell<Option<Failure>>,
    start_fails: RefCell<Option<Failure>>,
    planned: RefCell<Vec<WorkflowPlanInput>>,
    started: RefCell<Vec<WorkflowStartInput>>,
    opened: RefCell<Vec<WorkflowRunId>>,
}

/// `result` once the fake server took its time.
fn late<T: 'static>(result: Result<T, Failure>, cx: &mut App) -> Task<Result<T, Failure>> {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(ANSWERS_IN).await;
        result
    })
}

impl Host for Fake {
    fn offers_second_opinion(&self, _: &App) -> bool {
        true
    }

    fn current_project(&self, _: &App) -> Option<ProjectId> {
        Some(ProjectId("docs".into()))
    }

    fn plan(&self, input: WorkflowPlanInput, cx: &mut App) -> Task<Result<WorkflowPlan, Failure>> {
        let plan = second_opinion_plan(&input);
        self.planned.borrow_mut().push(input);
        late(self.plan_fails.take().map_or(Ok(plan), Err), cx)
    }

    fn start(
        &self,
        input: WorkflowStartInput,
        cx: &mut App,
    ) -> Task<Result<WorkflowStartResult, Failure>> {
        self.started.borrow_mut().push(input);
        let started = WorkflowStartResult {
            run_id: WorkflowRunId("run-1".into()),
            started: true,
        };
        late(self.start_fails.take().map_or(Ok(started), Err), cx)
    }

    fn open_run(&self, run: WorkflowRunId, _: &mut Window, _: &mut App) {
        self.opened.borrow_mut().push(run);
    }
}

fn model(driver: &str, slug: &str) -> ModelChoice {
    ModelChoice {
        instance_id: driver.into(),
        provider: driver.into(),
        driver: Some(driver.into()),
        slug: slug.into(),
        name: slug.into(),
        short_name: slug.into(),
        is_legacy: false,
        runtime_modes: None,
        plan_mode: true,
        options: Vec::new(),
    }
}

fn choices() -> TaskChoices {
    let project = |id: &str| TaskProject {
        id: ProjectId(id.into()),
        title: id.into(),
        root: format!("/tmp/{id}"),
    };
    TaskChoices {
        connected: true,
        projects: vec![project("app"), project("docs")],
        models: vec![
            model("codex", "gpt-5"),
            model("codex", "gpt-5-mini"),
            model("claudeAgent", "opus"),
        ],
    }
}

/// The launcher open in a window, before the server answered anything.
struct Shown<'a> {
    fake: Rc<Fake>,
    launcher: Entity<Launcher>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Shown<'a> {
    fn new(choices: TaskChoices, cx: &'a mut TestAppContext) -> Self {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            cx.set_global(Offered(choices));
            cx.set_global(host::Host {
                backend: |_| None,
                task_choices: |cx| cx.global::<Offered>().0.clone(),
                default_task_model: |project, _| {
                    (project.as_str() == "docs").then(|| model("codex", "gpt-5-mini").selection())
                },
                task_model: |choice, _, _| choice.selection(),
                latest_run_thread: |_, _| None,
                open_thread: |_, _, _| {},
                default_base: |_| (None, true),
            });
        });
        let fake = Rc::new(Fake::default());
        let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
        cx.simulate_resize(size(px(900.), px(900.)));
        let app = fake.clone();
        let launcher = cx.update(|window, cx| {
            let launcher = cx.new(|cx| Launcher::new(app, window, cx));
            show(launcher.clone(), window, cx);
            launcher
        });
        let mut shown = Self { fake, launcher, cx };
        shown.draw();
        shown
    }

    fn draw(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    /// Lets the server answer what it was asked.
    fn answer(&mut self) {
        self.cx.executor().advance_clock(ANSWERS_IN);
        self.draw();
    }

    fn offer(&mut self, change: impl FnOnce(&mut TaskChoices)) {
        self.cx.update(|window, cx| {
            change(&mut cx.global_mut::<Offered>().0);
            window.refresh();
        });
        self.draw();
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector);
        let center = bounds.unwrap_or_else(|| panic!("no {selector}")).center();
        self.cx.simulate_click(center, Modifiers::default());
        self.draw();
    }

    fn press(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            self.draw();
        }
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn is_open(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// What the footer says is wrong.
    fn problem(&mut self) -> Option<String> {
        let launcher = self.launcher.clone();
        launcher.read_with(self.cx, |launcher, cx| {
            launcher.problem(cx).map(|problem| problem.to_string())
        })
    }

    /// The models of the plan the server was asked for last.
    fn models(&self) -> [String; 3] {
        let planned = self.fake.planned.borrow();
        let input = &planned.last().unwrap().input;
        ["firstModel", "secondModel", "comparisonModel"]
            .map(|name| input[name]["model"].as_str().unwrap().to_owned())
    }

    fn started(&self) -> Vec<WorkflowStartInput> {
        self.fake.started.borrow().clone()
    }
}

#[gpui_kit::test]
fn the_steps_show_before_anything_is_typed_and_start_only_with_a_question(cx: &mut TestAppContext) {
    let mut shown = Shown::new(choices(), cx);
    // The project the user came from, with its model, and another provider's.
    assert_eq!(shown.models(), ["gpt-5-mini", "opus", "gpt-5-mini"]);
    let planned = shown.fake.planned.borrow()[0].input["project"].clone();
    assert_eq!(planned, "docs");
    assert!(!shown.shows("launcher-step-compare"));
    shown.answer();
    for step in [
        "launcher-step-first-answer",
        "launcher-step-second-answer",
        "launcher-step-compare",
        "launcher-step-decide",
        "launcher-calls",
    ] {
        assert!(shown.shows(step), "{step}");
    }

    shown.click("launcher-start");
    let empty = EN.question_error(QuestionError::Empty);
    assert_eq!(shown.problem().as_deref(), Some(empty));
    assert!(shown.started().is_empty());
    // The question has the focus, also after the click that sent it back.
    shown.cx.simulate_input("Cache it?");
    shown.draw();
    assert_eq!(shown.problem(), None);

    shown.click("launcher-start");
    assert_eq!(shown.started()[0].input["question"], "Cache it?");
    shown.click("launcher-start");
    assert_eq!(shown.started().len(), 1, "one is on its way");
    assert!(shown.is_open());
    shown.answer();
    assert!(!shown.is_open());
    assert_eq!(*shown.fake.opened.borrow(), [WorkflowRunId("run-1".into())]);
    assert_eq!(shown.fake.planned.borrow().len(), 1, "nothing changed it");
}

#[gpui_kit::test]
fn a_model_the_user_picked_stays_and_the_others_follow_the_project(cx: &mut TestAppContext) {
    let mut shown = Shown::new(choices(), cx);
    shown.answer();
    // Down goes past the provider's name, to its first model.
    shown.click("second-answer");
    shown.press("down enter");
    assert_eq!(shown.models(), ["gpt-5-mini", "gpt-5", "gpt-5-mini"]);
    // To `app`, which has no model of its own.
    shown.click("launcher-project");
    shown.press("down enter");
    assert_eq!(shown.models(), ["gpt-5", "gpt-5", "gpt-5"]);
    let planned = shown.fake.planned.borrow().last().unwrap().clone();
    assert_eq!(planned.input["project"], "app");
}

#[gpui_kit::test]
fn a_start_that_failed_stays_to_be_sent_again(cx: &mut TestAppContext) {
    let mut shown = Shown::new(choices(), cx);
    shown.answer();
    shown.cx.simulate_input("Cache it?");
    for failure in [
        Failure::Unanswered,
        Failure::Refused(WorkflowRequestError {
            message: "Workflows are off.".into(),
            reason: WorkflowErrorReason::Off,
            decision: None,
        }),
    ] {
        *shown.fake.start_fails.borrow_mut() = Some(failure.clone());
        shown.click("launcher-start");
        shown.answer();
        assert!(shown.is_open());
        assert_eq!(shown.problem(), Some(EN.start_failure(&failure)));
    }
    shown.click("launcher-start");
    shown.answer();
    assert!(!shown.is_open());
    let keys: Vec<String> = shown
        .started()
        .into_iter()
        .map(|start| start.idempotency_key)
        .collect();
    assert_eq!(keys.len(), 3);
    assert!(keys.iter().all(|key| *key == keys[0]), "{keys:?}");
}

#[gpui_kit::test]
fn a_plan_that_failed_can_be_asked_for_again_and_is_after_a_reconnect(cx: &mut TestAppContext) {
    let mut shown = Shown::new(choices(), cx);
    *shown.fake.plan_fails.borrow_mut() = Some(Failure::Offline);
    shown.offer(|choices| {
        choices
            .projects
            .retain(|project| project.id.as_str() == "app")
    });
    shown.answer();
    assert!(shown.shows("launcher-plan-failed"));
    shown.click("launcher-start");
    assert!(shown.started().is_empty());
    assert_eq!(shown.problem(), None, "the steps say it already");

    *shown.fake.plan_fails.borrow_mut() = Some(Failure::Failed("a defect".into()));
    shown.click("launcher-plan-again");
    shown.answer();
    assert!(shown.shows("launcher-plan-failed"));

    let asked = shown.fake.planned.borrow().len();
    shown.offer(|choices| choices.connected = false);
    assert_eq!(shown.fake.planned.borrow().len(), asked);
    shown.offer(|choices| choices.connected = true);
    shown.answer();
    assert_eq!(shown.fake.planned.borrow().len(), asked + 1);
    assert!(shown.shows("launcher-step-compare"));

    // Steps that are there stay, and wait for the connection to start.
    shown.cx.simulate_input("Cache it?");
    shown.offer(|choices| choices.connected = false);
    assert!(shown.shows("launcher-step-compare"));
    assert_eq!(shown.problem().as_deref(), Some(EN.offline));
    shown.click("launcher-start");
    assert!(shown.started().is_empty());
}

#[gpui_kit::test]
fn an_answer_for_what_was_chosen_before_is_not_taken(cx: &mut TestAppContext) {
    let mut shown = Shown::new(choices(), cx);
    *shown.fake.plan_fails.borrow_mut() = Some(Failure::Failed("too late".into()));
    // The first plan is on its way when its project goes, and the second is
    // when its model does.
    shown.offer(|choices| {
        choices
            .projects
            .retain(|project| project.id.as_str() == "app")
    });
    shown.cx.executor().advance_clock(ANSWERS_IN / 2);
    shown.offer(|choices| choices.models.retain(|model| model.slug != "gpt-5"));
    shown.cx.executor().advance_clock(ANSWERS_IN / 2);
    shown.draw();
    assert!(!shown.shows("launcher-plan-failed"), "it was dropped");
    shown.answer();
    assert!(shown.shows("launcher-step-compare"));
    assert_eq!(shown.models(), ["gpt-5-mini", "opus", "gpt-5-mini"]);
}

#[gpui_kit::test]
fn a_server_without_models_or_projects_says_what_is_missing(cx: &mut TestAppContext) {
    let mut shown = Shown::new(
        TaskChoices {
            projects: Vec::new(),
            ..choices()
        },
        cx,
    );
    assert!(shown.shows("launcher-no-plan"));
    shown.offer(|offered| {
        *offered = TaskChoices {
            models: Vec::new(),
            ..choices()
        }
    });
    assert!(shown.shows("launcher-no-plan"));
    assert!(shown.fake.planned.borrow().is_empty());
    // What came in the meantime is taken in.
    shown.offer(|offered| *offered = choices());
    shown.answer();
    assert!(shown.shows("launcher-step-compare"));
}
