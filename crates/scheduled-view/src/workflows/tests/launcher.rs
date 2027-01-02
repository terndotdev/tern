//! The dialog that starts a workflow, from the library that opens it.

use gpui_kit::Global;
use gpui_kit::component::WindowExt as _;
use tern_protocol::workflow::{WorkflowErrorReason, WorkflowRequestError, WorkflowStartInput};
use tern_providers_interface::ModelChoice;

use super::*;
use crate::content::Content as Tasks;
use crate::host::{OfServer, ServerId, TaskChoices, TaskProject};

/// What the fake server has for a run.
struct Offered(TaskChoices);

impl Global for Offered {}

pub(super) fn project(id: &str) -> TaskProject {
    TaskProject {
        id: ProjectId(id.into()),
        title: id.into(),
        root: format!("/tmp/{id}"),
    }
}

pub(super) fn choices() -> TaskChoices {
    let mut models = testing::models();
    // The one the definition names.
    models[1].slug = "gpt-5.4".into();
    TaskChoices {
        connected: true,
        projects: vec![project("app"), project("docs")],
        models,
        ..TaskChoices::default()
    }
}

/// Has the server offer `choices` to the dialogs.
pub(super) fn offer(choices: TaskChoices, cx: &mut App) {
    cx.set_global(Offered(choices));
    show_offered(cx);
}

/// What the dialogs read of the server on screen, once they have a way to it.
struct TasksShown(Entity<Tasks>);

impl Global for TasksShown {}

pub(super) fn tasks(cx: &mut App) -> Entity<Tasks> {
    if let Some(TasksShown(tasks)) = cx.try_global() {
        return tasks.clone();
    }
    let tasks = cx.new(|_| Tasks::new(|choice, _, _| choice.selection()));
    cx.set_global(TasksShown(tasks.clone()));
    show_offered(cx);
    tasks
}

/// Gives the dialogs what the server that is on screen by now offers.
pub(super) fn show_offered(cx: &mut App) {
    let Some(TasksShown(tasks)) = cx.try_global() else {
        return;
    };
    let offered = cx.try_global::<Offered>();
    let mut choices = offered.map_or_else(TaskChoices::default, |offered| offered.0.clone());
    let model = testing::models()[0].selection();
    let projects = choices.projects.iter();
    choices.defaults = projects
        .map(|project| (project.id.clone(), model.clone()))
        .collect();
    let on_screen = cx.try_global::<OnScreen>();
    let server = OfServer {
        id: on_screen.map(|on_screen| ServerId {
            address: on_screen.0.into(),
            environment: None,
        }),
        choices,
        ..OfServer::default()
    };
    tasks
        .clone()
        .update(cx, |tasks, cx| tasks.show_server(Some(server), cx));
}

impl<'a> Shown<'a> {
    /// The dialog that starts `entry`, open over the library.
    fn starting(entry: &'static str, choices: TaskChoices, cx: &'a mut TestAppContext) -> Self {
        cx.update(|cx| offer(choices, cx));
        let mut shown = Self::library(1100., cx);
        shown.click(entry);
        shown.click("workflow-start");
        shown
    }

    /// Has the server on screen offer `choices`.
    pub(super) fn offers(&mut self, choices: TaskChoices) {
        self.cx.update(|window, cx| {
            offer(choices, cx);
            window.refresh();
        });
        self.draw();
    }

    pub(super) fn is_open(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    /// Lets the server answer the form.
    pub(super) fn wait(&mut self) {
        self.cx.executor().advance_clock(ANSWERS_IN);
        self.draw();
    }

    fn started(&mut self) -> Vec<WorkflowStartInput> {
        self.fake.read_with(self.cx, |fake, _| {
            let sent = fake.carried_out.iter();
            let starts = sent.map(|command| match command {
                Command::Start(start) => start.clone(),
                other => panic!("{other:?}"),
            });
            starts.collect()
        })
    }
}

const RELEASE: &str = "workflow-entry-custom/release-notes";

#[gpui_kit::test]
fn a_definition_starts_as_it_shows_and_its_run_opens(cx: &mut TestAppContext) {
    let mut shown = Shown::starting(RELEASE, choices(), cx);
    // The keys are in the first field, which is still to be filled in.
    shown.click("launcher-send");
    assert_eq!(shown.started(), []);
    shown.write("Fix the cache");
    shown.click("launcher-send");
    // It is not sent twice.
    shown.click("launcher-send");
    let started = shown.started();
    let [start] = &started[..] else {
        panic!("{started:?}")
    };
    assert_eq!(
        (&*start.workflow, start.version),
        ("custom/release-notes", 3)
    );
    assert_eq!(start.input["project"], "app");
    assert_eq!(start.input["brief"], "Fix the cache");
    let agents = ["fixer", "reviewer"].map(|role| start.input[role]["model"].clone());
    assert_eq!(agents, ["gpt-5.4", "gpt-5"]);
    shown.wait();
    assert!(!shown.is_open());
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
    assert!(!shown.shows("workflow-library") && shown.shows("workflow-run-run-1"));
}

#[gpui_kit::test]
fn a_workflow_started_from_a_project_starts_in_it(cx: &mut TestAppContext) {
    let mut choices = choices();
    // Another one is the first there is to choose.
    choices.projects.push(project(testing::PROJECT));
    cx.update(|cx| offer(choices, cx));
    let workflows = testing::workflow_library(Timestamp::now());
    let mut shown = Shown::new(1100., Some(workflows), cx);
    for (button, starts_in) in [
        ("workflow-launch", "app"),
        ("workflow-launch-project-1", testing::PROJECT),
    ] {
        // The button of a project is there under the pointer.
        let heading = shown.cx.debug_bounds(PROJECT).unwrap().center();
        shown
            .cx
            .simulate_mouse_move(heading, None, Modifiers::default());
        shown.draw();
        shown.click(button);
        shown.pick("Release notes");
        shown.write("Fix the cache");
        shown.click("launcher-send");
        let start = shown.started().pop().unwrap();
        assert_eq!(start.input["project"], starts_in);
        shown.wait();
    }
}

#[gpui_kit::test]
fn a_start_that_failed_stays_to_be_sent_again(cx: &mut TestAppContext) {
    let mut shown = Shown::starting(RELEASE, choices(), cx);
    shown.write("Fix the cache");
    for fails in [
        Failure::Unanswered,
        Failure::Refused(WorkflowRequestError {
            reason: WorkflowErrorReason::NotFound,
            message: "This server has no project app.".into(),
            decision: None,
        }),
    ] {
        shown
            .fake
            .update(shown.cx, |fake, _| fake.fails = Some(fails));
        shown.click("launcher-send");
        shown.wait();
        assert!(shown.is_open());
    }
    shown.click("launcher-send");
    shown.wait();
    assert!(!shown.is_open());
    let started = shown.started();
    assert_eq!(started.len(), 3);
    let key = &started[0].idempotency_key;
    assert!(started.iter().all(|start| start.idempotency_key == *key));
}

#[gpui_kit::test]
fn nothing_starts_without_an_agent_or_a_connection(cx: &mut TestAppContext) {
    let none = TaskChoices {
        models: Vec::<ModelChoice>::new(),
        ..choices()
    };
    let mut shown = Shown::starting(RELEASE, none, cx);
    shown.write("Fix the cache");
    shown.click("launcher-send");
    assert_eq!(shown.started(), []);
    shown.offers(choices());
    shown.change(|workflows| workflows.status(&ConnectionStatus::Disconnected("Gone.".into())));
    shown.click("launcher-send");
    assert_eq!(shown.started(), []);
    // What was written is still there once the server is.
    shown.change(|workflows| *workflows = testing::workflow_library(Timestamp::now()));
    shown.click("launcher-send");
    assert_eq!(shown.started()[0].input["brief"], "Fix the cache");
}

#[gpui_kit::test]
fn a_start_waits_for_the_server_it_was_opened_on(cx: &mut TestAppContext) {
    let mut shown = Shown::starting(RELEASE, choices(), cx);
    shown.write("Fix the cache");
    shown.switch_server();
    // That one has other projects and no agent.
    shown.offers(TaskChoices {
        connected: true,
        projects: vec![project("elsewhere")],
        ..TaskChoices::default()
    });
    shown.click("launcher-send");
    assert_eq!(shown.started(), []);
    assert!(shown.is_open());
    // The form still offers what its own server has.
    shown.click("launcher-project");
    assert_eq!(menus::items(shown.cx), ["app", "docs"]);
    shown.press("escape");

    shown.switch_server();
    shown.offers(choices());
    shown.click("launcher-send");
    shown.wait();
    assert!(!shown.is_open());
    let started = shown.started();
    let [start] = &started[..] else {
        panic!("{started:?}")
    };
    assert_eq!(start.input["project"], "app");
    assert_eq!(start.input["brief"], "Fix the cache");
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
}

#[gpui_kit::test]
fn a_run_that_started_does_not_open_on_the_next_server(cx: &mut TestAppContext) {
    let mut shown = Shown::starting(RELEASE, choices(), cx);
    shown.write("Fix the cache");
    shown.click("launcher-send");
    shown.switch_server();
    shown.wait();
    assert_eq!(shown.started().len(), 1);
    assert!(!shown.is_open());
    assert_eq!(shown.open_run(), None);
}

#[gpui_kit::test]
fn what_a_workflow_takes_is_asked_of_its_own_server_again(cx: &mut TestAppContext) {
    cx.update(|cx| offer(choices(), cx));
    let mut shown = Shown::library(1100., cx);
    shown.click(RELEASE);
    shown
        .fake
        .update(shown.cx, |fake, _| fake.fails = Some(Failure::Unanswered));
    shown.click("workflow-start");
    assert!(shown.shows("launcher-unready"));
    shown.switch_server();
    shown.click("launcher-again");
    assert!(shown.shows("launcher-unready"));
    shown.switch_server();
    shown.click("launcher-again");
    assert!(!shown.shows("launcher-unready") && shown.shows("launcher-project"));
}

#[gpui_kit::test]
fn only_what_was_approved_has_a_way_to_start(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click("workflow-entry-custom/fix-and-review");
    assert!(shown.shows("workflow-approve") && !shown.shows("workflow-start"));
    shown.click("workflow-entry-custom/nightly-check");
    assert!(shown.shows("workflow-approve") && shown.shows("workflow-start"));
    shown.click("workflow-entry-compare-implementations");
    assert!(shown.shows("workflow-start"));
    // Turned off, the server would start nothing.
    shown.fake.update(shown.cx, |fake, cx| {
        fake.on = false;
        cx.notify();
    });
    shown.draw();
    shown.click("workflow-start");
    assert!(!shown.is_open());
    shown.click("workflows-setting");
    assert_eq!(shown.asked().last().map(String::as_str), Some("setting"));
}
