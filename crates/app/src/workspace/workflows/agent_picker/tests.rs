use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::workflow::{WorkflowStep, WorkflowStepStatus};
use tern_providers::models::OptionValue;
use tern_scheduled::testing::{changed_workflow_run, workflow_run_detail};
use tern_scheduled::workflows::Failure;
use tern_scheduled::workflows::doing::{Act, Doing};
use tern_scheduled::workflows::state::agents::{AgentEditing, Missed};
use tern_scheduled_view::workflows::PageAsk;
use tern_sidebar_view::footer::Shown;

use crate::state::{StepAgentPick, WorkflowsChange};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window, receive_workflows};
use crate::workspace::workflows::tests::{ask, does};

const RUN: &str = "run-11";

/// A window on a run whose step `fix-2` is picked and has not started, of a
/// server with two models. The page is over the thread `a`.
fn open_on_step(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    let key = ServerKey(SERVER.into());
    let model = |slug: &str| {
        json!({
            "slug": slug, "name": slug,
            "capabilities": {"optionDescriptors": [
                {"id": "effort", "label": "Effort", "type": "select", "options": [
                    {"id": "high", "label": "High"}, {"id": "low", "label": "Low"},
                ]},
                {"id": "agent", "label": "Agent", "type": "select", "role": "mode",
                 "options": [{"id": "build", "label": "Build"}]},
                {"id": "_tern/session-mode", "label": "Mode", "type": "select",
                 "options": [{"id": "yolo", "label": "Yolo"}]},
            ]},
        })
    };
    let config = json!({
        "providers": [{
            "instanceId": "codex", "displayName": "Codex", "driver": "codex",
            "enabled": true, "installed": true, "status": "ready",
            "models": [model("gpt-5"), model("gpt-5-mini")],
        }],
        "settings": {"favorites": [
            {"provider": "codex", "model": "gpt-5"}, {"provider": "codex", "model": "gpt-5-mini"},
        ]},
        "environment": {"environmentId": "home", "capabilities": {"workflows": true}},
    });
    cx.update(|window, cx| {
        tern_providers_view::model_picker::init(cx);
        crate::keymap::apply(cx);
        workspace.update(cx, |this, cx| {
            receive_workflows(this, &key, cx);
            let config = serde_json::from_value(config).unwrap();
            this.receive(&key, Event::Config(config), cx);
            this.select(Some(ThreadId("a".into())), cx);
            this.open_workflow_run(WorkflowRunId(RUN.into()), window, cx);
            let run = workflow_run_detail(&WorkflowRunId(RUN.into()), Timestamp::now());
            let run = WorkflowEvent::Run(Box::new(run.unwrap()));
            this.receive(&key, Event::Workflows(run), cx);
            let pick = WorkflowsChange::User(Doing::PickStep(Some("fix-2".into())));
            this.change_workflows(pick, cx);
        });
    });
    draw(cx);
    (workspace, cx)
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
}

fn is_open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    workspace.read_with(cx, |this, cx| {
        this.stage.pickers.step_agent.read(cx).is_open()
    })
}

#[test]
fn the_picker_gives_the_picked_step_an_agent() {
    test_support::run_in_scratch(concat!(module_path!(), "::picked_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn picked_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let shows = |cx: &VisualTestContext| {
        workspace.read_with(cx, |this, cx| {
            let shown = this.stage.pickers.step_agent.read(cx).shows();
            shown.expect("the page shows").clone()
        })
    };
    let state = shows(cx);
    // The step holds to its run's access mode, so no option goes around it.
    for choice in state.models.iter() {
        let options = choice.options.iter().map(|option| option.id.as_str());
        assert_eq!(options.collect::<Vec<_>>(), ["effort"]);
    }

    cx.update(|window, cx| ask(&workspace, PageAsk::OpenAgentPicker(true), window, cx));
    draw(cx);
    assert!(is_open(&workspace, cx));
    // The keys that go to a thread pick a model while it is open.
    cx.simulate_keystrokes(crate::keymap::primary_key!("2"));
    draw(cx);
    workspace.update(cx, |this, cx| {
        let step = this.shown.step_agent.as_ref().unwrap().step.clone();
        let (id, value) = ("effort".into(), OptionValue::Choice("low".into()));
        let pick = StepAgentPick::Option { id, value };
        this.change_workflows(WorkflowsChange::PickAgent { step, pick }, cx);
    });
    let picked = shows(cx).selection.unwrap();
    assert_eq!(
        picked.0,
        json!({
            "instanceId": "codex", "model": "gpt-5-mini",
            "options": [{"id": "effort", "value": "low"}],
        })
    );
    workspace.read_with(cx, |this, _| assert_eq!(this.shown(), Shown::Workflows));

    cx.update(|window, cx| {
        ask(&workspace, PageAsk::OpenAgentPicker(false), window, cx);
        does(&workspace, Doing::Act(Act::ChangeAgents), window, cx);
    });
    // Nothing else is picked while it is on its way.
    assert!(shows(cx).models.is_empty());
    cx.run_until_parked();
    workspace.read_with(cx, |this, _| {
        let workflows = this.state.workflows().unwrap();
        // The fake server has no connection.
        assert_eq!(workflows.failed_change(), Some(&Failure::Offline));
        assert_eq!(workflows.picked_agent(), Some(&picked));
    });
}

#[test]
fn a_step_that_starts_closes_the_picker() {
    test_support::run_in_scratch(concat!(module_path!(), "::started_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn started_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    cx.update(|window, cx| ask(&workspace, PageAsk::OpenAgentPicker(true), window, cx));
    draw(cx);
    assert!(is_open(&workspace, cx));
    workspace.update(cx, |this, cx| {
        let workflows = this.state.workflows().unwrap();
        let run = changed_workflow_run(workflows, |detail| {
            let last = detail.steps.last().unwrap().clone();
            detail.steps.push(WorkflowStep {
                name: "fix-2".into(),
                status: WorkflowStepStatus::Running,
                ..last
            });
        });
        let run = run.unwrap();
        this.receive(&ServerKey(SERVER.into()), Event::Workflows(run), cx);
        let open = this.state.workflows().unwrap().open_run().unwrap();
        assert_eq!(open.missed(), Some(Missed::Started));
    });
    draw(cx);
    assert!(!is_open(&workspace, cx));

    // Leaving the page with it open leaves it closed for the next step.
    cx.update(|window, cx| {
        does(
            &workspace,
            Doing::PickStep(Some("fix-3".into())),
            window,
            cx,
        );
        ask(&workspace, PageAsk::OpenAgentPicker(true), window, cx);
        workspace.update(cx, |this, cx| {
            this.close_workflows(window, cx);
            this.open_workflow_run(WorkflowRunId(RUN.into()), window, cx);
        });
        does(
            &workspace,
            Doing::EditAgent(AgentEditing::Start),
            window,
            cx,
        );
    });
    draw(cx);
    assert!(!is_open(&workspace, cx));
}

/// Has the thread that the page is over go. The page stays.
fn end_thread_below(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        let place = this.state.place();
        let end = |shell: &mut Shell| shell.threads.retain(|thread| thread.id.0 != "a");
        this.change_shell(end, cx);
        assert_ne!(this.state.place(), place);
        assert_eq!(this.shown(), Shown::Workflows);
    });
    draw(cx);
}

#[test]
fn the_picker_picks_for_its_step_wherever_the_window_is() {
    test_support::run_in_scratch(concat!(module_path!(), "::wherever_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn wherever_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    end_thread_below(&workspace, cx);

    // What is picked is for the step that is picked by then, though the picker shows the
    // same for both.
    for step in ["fix-2", "fix-3"] {
        cx.update(|window, cx| {
            does(
                &workspace,
                Doing::EditAgent(AgentEditing::Leave),
                window,
                cx,
            );
            does(&workspace, Doing::PickStep(Some(step.into())), window, cx);
        });
        draw(cx);
        cx.update(|window, cx| ask(&workspace, PageAsk::OpenAgentPicker(true), window, cx));
        draw(cx);
        cx.simulate_input("mini");
        draw(cx);
        cx.simulate_keystrokes("enter escape");
        draw(cx);
        workspace.read_with(cx, |this, _| {
            let workflows = this.state.workflows().unwrap();
            assert_eq!(workflows.open_run().unwrap().step(), Some(step));
            let picked = workflows
                .picked_agent()
                .expect("the step has what was picked");
            assert_eq!(picked.0["model"], "gpt-5-mini", "{step}");
        });
    }
}

#[test]
fn the_picker_of_a_step_stars_a_model_wherever_the_window_is() {
    test_support::run_in_scratch(concat!(module_path!(), "::starred_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn starred_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    end_thread_below(&workspace, cx);
    cx.update(|window, cx| ask(&workspace, PageAsk::OpenAgentPicker(true), window, cx));
    draw(cx);
    // The star shows at the row of the step's model, and takes it off the favorites.
    cx.update(|window, cx| window.click(("star", 0usize), cx));
    draw(cx);
    workspace.read_with(cx, |this, cx| {
        let shown = this.stage.pickers.step_agent.read(cx).shows().unwrap();
        let favorites = shown.favorites.iter();
        let starred: Vec<_> = favorites.map(|favorite| favorite.model.as_str()).collect();
        assert_eq!(starred, ["gpt-5-mini"]);
    });
}
