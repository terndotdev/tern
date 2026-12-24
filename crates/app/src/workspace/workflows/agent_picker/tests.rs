use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{WorkflowStep, WorkflowStepStatus};
use tern_providers::models::OptionValue;
use tern_providers_view::model_picker::ModelPickerHost as _;
use tern_scheduled::testing::{change_workflow_run, workflow_run_detail};
use tern_scheduled::workflows::Failure;
use tern_scheduled::workflows::state::agents::{AgentEditing, Missed};
use tern_scheduled_view::workflows::Host as _;
use tern_sidebar_view::footer::Shown;

use super::StepAgentHost;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window, receive_workflows};
use crate::workspace::workflows::WorkspaceHost;

const RUN: &str = "run-11";

/// A window on a run whose step `fix-2` is picked and has not started, of a
/// server with two models.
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
            this.open_workflow_run(WorkflowRunId(RUN.into()), window, cx);
            let run = workflow_run_detail(&WorkflowRunId(RUN.into()), Timestamp::now());
            let run = WorkflowEvent::Run(Box::new(run.unwrap()));
            this.receive(&key, Event::Workflows(run), cx);
            let workflows = &mut this.servers.active_mut().unwrap().workflows;
            workflows.pick_step(Some("fix-2".into()));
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
    workspace.read_with(cx, |this, cx| this.step_agent_picker.read(cx).is_open())
}

#[test]
fn the_picker_gives_the_picked_step_an_agent() {
    test_support::run_in_scratch(concat!(module_path!(), "::picked_in_scratch"));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn picked_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let (page, picker) = (
        WorkspaceHost(workspace.downgrade()),
        StepAgentHost(workspace.downgrade()),
    );
    let state = cx.update(|_, cx| picker.state(cx));
    // The step holds to its run's access mode, so no option goes around it.
    for choice in &state.models {
        let options = choice.options.iter().map(|option| option.id.as_str());
        assert_eq!(options.collect::<Vec<_>>(), ["effort"]);
    }

    cx.update(|window, cx| page.open_agent_picker(true, window, cx));
    draw(cx);
    assert!(is_open(&workspace, cx));
    // The keys that go to a thread pick a model while it is open.
    cx.simulate_keystrokes(if cfg!(target_os = "linux") {
        "ctrl-2"
    } else {
        "cmd-2"
    });
    draw(cx);
    cx.update(|_, cx| picker.set_option("effort", OptionValue::Choice("low".into()), cx));
    let picked = cx.update(|_, cx| picker.state(cx)).selection.unwrap();
    assert_eq!(
        picked.0,
        json!({
            "instanceId": "codex", "model": "gpt-5-mini",
            "options": [{"id": "effort", "value": "low"}],
        })
    );
    workspace.read_with(cx, |this, _| assert_eq!(this.shown(), Shown::Workflows));

    cx.update(|window, cx| {
        page.open_agent_picker(false, window, cx);
        page.change_agents(cx);
        // Nothing else is picked while it is on its way.
        assert!(picker.state(cx).models.is_empty());
    });
    cx.run_until_parked();
    workspace.read_with(cx, |this, _| {
        let workflows = &this.servers.active().unwrap().workflows;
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
    let page = WorkspaceHost(workspace.downgrade());
    cx.update(|window, cx| page.open_agent_picker(true, window, cx));
    draw(cx);
    assert!(is_open(&workspace, cx));
    workspace.update(cx, |this, cx| {
        let workflows = &mut this.servers.active_mut().unwrap().workflows;
        change_workflow_run(workflows, |detail| {
            let last = detail.steps.last().unwrap().clone();
            detail.steps.push(WorkflowStep {
                name: "fix-2".into(),
                status: WorkflowStepStatus::Running,
                ..last
            });
        });
        let open = workflows.open_run().unwrap();
        assert_eq!(open.missed(), Some(Missed::Started));
        this.draw_workflows(cx);
    });
    draw(cx);
    assert!(!is_open(&workspace, cx));

    // Leaving the page with it open leaves it closed for the next step.
    cx.update(|window, cx| {
        page.pick_step(Some("fix-3".into()), cx);
        page.open_agent_picker(true, window, cx);
        workspace.update(cx, |this, cx| {
            this.close_workflows(window, cx);
            this.open_workflow_run(WorkflowRunId(RUN.into()), window, cx);
        });
        page.edit_agent(AgentEditing::Start, cx);
    });
    draw(cx);
    assert!(!is_open(&workspace, cx));
}
