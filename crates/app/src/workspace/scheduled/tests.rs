use gpui_kit::{TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_protocol::shell::ModelSelection;
use tern_providers::model_options::RememberedOptions;

use crate::state::Input;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window, receive_workflows};

const OTHER: &str = "wss://other.invalid";

#[test]
fn a_dialogs_server_is_active_again_once_it_is_paired_anew() {
    test_support::run_in_scratch(&format!("{}::paired_anew_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn paired_anew_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (home, other) = (ServerKey(SERVER.into()), ServerKey(OTHER.into()));
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            // It says which server it is.
            receive_workflows(this, &home, cx);
            let (backend, _) = Backend::record_requests();
            this.add_server(&other, backend, Shell::default(), cx);
        });
    });
    let tasks = workspace.read_with(cx, |this, _| this.stage.pages.tasks.clone());
    let asked = tasks.read_with(cx, |tasks, _| tasks.server().cloned());
    let is_active = |cx: &mut VisualTestContext| {
        tasks.read_with(cx, |tasks, _| tasks.is_on_screen(asked.as_ref()))
    };
    assert!(asked.is_some() && is_active(cx));

    let lost = Event::Status(ConnectionStatus::Disconnected("The network went.".into()));
    workspace.update(cx, |this, cx| this.receive(&home, lost, cx));
    assert!(is_active(cx));

    // The next server takes over once this one rejects its session.
    let rejected = Event::Status(ConnectionStatus::Unauthorized);
    workspace.update(cx, |this, cx| this.receive(&home, rejected, cx));
    assert!(!is_active(cx));

    workspace.update(cx, |this, cx| {
        let (backend, _) = Backend::record_requests();
        this.add_server(&home, backend, Shell::default(), cx);
        this.switch_to(&home, cx);
    });
    assert!(is_active(cx));
}

/// What a task can be made of is given to the forms once something that it goes by is another.
/// So what they have is compared with what it is after each of these.
#[test]
fn the_forms_have_what_a_task_can_be_made_of_by_now() {
    test_support::run_in_scratch(&format!("{}::choices_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn choices_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let home = ServerKey(SERVER.into());
    let tasks = workspace.read_with(cx, |this, _| this.stage.pages.tasks.clone());
    let model = |effort: &str| {
        let options = json!([{ "id": "effort", "value": effort }]);
        ModelSelection(json!({ "instanceId": "codex", "model": "fake", "options": options }))
    };
    let config = json!({ "providers": [{
        "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
        "status": "ready", "models": [{
            "slug": "fake", "name": "Fake",
            "capabilities": { "optionDescriptors": [{
                "id": "effort", "label": "Effort", "type": "select",
                "options": [{ "id": "low", "label": "Low" }, { "id": "high", "label": "High" }],
            }] },
        }],
    }] });
    type Change<'a> = Box<dyn FnOnce(&mut Workspace, &mut gpui_kit::Context<Workspace>) + 'a>;
    let changes: [(&str, Change); 5] = [
        (
            "the models",
            Box::new(|this, cx| {
                let config = Event::Config(serde_json::from_value(config).unwrap());
                this.receive(&home, config, cx);
            }),
        ),
        (
            "the model of the project",
            Box::new(|this, cx| {
                let low = model("low");
                let change = |shell: &mut Shell| {
                    shell.projects[0].default_model_selection = Some(low);
                };
                this.change_shell(change, cx);
            }),
        ),
        (
            "the options of a model",
            Box::new(|this, cx| {
                let mut options = RememberedOptions::default();
                options.remember(&model("high"));
                this.take(Input::ModelOptions(options), cx);
            }),
        ),
        (
            "the title of the project",
            Box::new(|this, cx| {
                this.change_shell(|shell| shell.projects[0].title = "Renamed".into(), cx);
            }),
        ),
        (
            "the connection",
            Box::new(|this, cx| {
                let lost = ConnectionStatus::Disconnected("The network went.".into());
                this.receive(&home, Event::Status(lost), cx);
            }),
        ),
    ];
    let mut before = tasks.read_with(cx, |tasks, _| tasks.choices().clone());
    for (changed, change) in changes {
        workspace.update(cx, change);
        let given = tasks.read_with(cx, |tasks, _| tasks.choices().clone());
        assert_ne!(given, before, "{changed}");
        let now = workspace.read_with(cx, |this, _| this.task_choices());
        assert_eq!(given, now, "{changed}");
        before = given;
    }
}
