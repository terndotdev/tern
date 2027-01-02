//! Which server a change goes to, and what comes of it.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, RecordedCall};
use tern_connections::servers::ServerKey;
use tern_core::{RpcError, Shell};
use tern_protocol::ids::ProjectId;
use tern_protocol::server::{ServerConfig, SettingsPatch, UPDATE_SETTINGS};
use tern_scheduled::workflows::Failure;

use crate::settings_page::given;
use crate::workspace::test_support::{self, SERVER, open_window};

const ASKED: &str = "wss://asked.invalid";

#[test]
fn a_change_is_answered_once_its_server_made_it_or_with_why_not() {
    test_support::run_in_scratch(&format!("{}::answered_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "run by its parent in a private home"]
fn answered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut calls) = Backend::record_calls();
    let key = ServerKey(ASKED.into());
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.add_server(&key, backend, Shell::default(), cx);
            this.activate(&key, cx);
        });
    });
    let of_settings = workspace.read_with(cx, |this, _| this.stage.pages.given.clone());
    let mut change = |answer: Option<fn(RecordedCall)>, cx: &mut VisualTestContext| {
        let patch = SettingsPatch {
            workflow_agent_limit: Some(5),
            ..SettingsPatch::default()
        };
        let task = cx.update(|_, cx| {
            let change = of_settings.read(cx).asks().change.clone();
            given::change(&change, Some(&key), patch, cx)
        });
        // The window asks this server for other things too.
        let mut asked = calls().into_iter();
        let call = asked.find(|call| call.method == UPDATE_SETTINGS);
        assert_eq!(call.is_some(), answer.is_some());
        if let Some((call, answer)) = call.zip(answer) {
            assert_eq!(call.input, json!({ "patch": { "workflowAgentLimit": 5 } }));
            answer(call);
        }
        let came = Rc::new(RefCell::new(None));
        let answered = came.clone();
        cx.spawn(async move |_| *answered.borrow_mut() = Some(task.await))
            .detach();
        cx.run_until_parked();
        came.take().expect("the change is answered")
    };
    let shown = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let settings = of_settings.read(cx).settings()?;
            settings.workflow_agent_limit
        })
    };

    let refused = change(
        Some(|call| {
            let error = json!({
                "_tag": "ServerSettingsError",
                "settingsPath": "/home/settings.json",
                "operation": "write-file",
                "cause": "The disk is full.",
            });
            call.answer(Err(RpcError::Failed(error)))
        }),
        cx,
    );
    assert_eq!(refused, Err(Failure::Failed("The disk is full.".into())));
    let lost = change(Some(|call| call.answer(Err(RpcError::Interrupted))), cx);
    assert_eq!(lost, Err(Failure::Unanswered));
    assert_eq!(shown(cx), None);

    let made: fn(RecordedCall) = |call| call.answer(Ok(json!({ "workflowAgentLimit": 5 })));
    assert_eq!(change(Some(made), cx), Ok(()));
    // The settings are there by the time it answers.
    assert_eq!(shown(cx), Some(5));

    // It goes to its own server also when another one shows, whose settings stay.
    workspace.update(cx, |this, cx| {
        this.activate(&ServerKey(SERVER.into()), cx);
        this.show_settings(None, cx);
    });
    assert_eq!(change(Some(made), cx), Ok(()));
    assert_eq!(shown(cx), None);

    let closed = Event::Status(ConnectionStatus::Disconnected(String::new()));
    workspace.update(cx, |this, cx| this.receive(&key, closed, cx));
    assert_eq!(change(None, cx), Err(Failure::Offline));
}

/// What the page goes by is copied as something of it is another, so what it has is compared
/// with what there is after each of these.
#[test]
fn the_settings_go_by_the_server_on_screen_as_it_is_by_now() {
    test_support::run_in_scratch(&format!("{}::by_now_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "run by its parent in a private home"]
fn by_now_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (home, other) = (ServerKey(SERVER.into()), ServerKey(ASKED.into()));
    let of_settings = workspace.read_with(cx, |this, _| this.stage.pages.given.clone());
    let config = |model: &str| -> ServerConfig {
        let config = json!({ "providers": [{
            "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
            "status": "ready", "models": [{ "slug": model, "name": model }],
        }] });
        serde_json::from_value(config).unwrap()
    };
    // The models, and whether the project and its title are known.
    let has = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|_, cx| {
            let given = of_settings.read(cx);
            let (server, offers) = given.offers()?;
            let models = offers.models.iter().map(|model| model.slug.clone());
            let project = given.project(server.origin(), &ProjectId("project".into()));
            Some((
                server.origin().to_owned(),
                models.collect::<Vec<_>>(),
                project.map(|project| project.title.clone()),
            ))
        })
    };
    let of = |server: &str, model: &str, project: Option<&str>| {
        let project = project.map(str::to_owned);
        Some((server.to_owned(), vec![model.to_owned()], project))
    };

    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let (backend, _) = Backend::record_requests();
            this.add_server(&other, backend, Shell::default(), cx);
            this.receive(&home, Event::Config(config("one")), cx);
            this.open_settings(window, cx);
        });
        // The page is made with it.
        assert!(of_settings.read(cx).offers().is_some());
    });
    assert_eq!(has(cx), of(SERVER, "one", Some("Project")));

    workspace.update(cx, |this, cx| {
        this.receive(&home, Event::Config(config("two")), cx)
    });
    assert_eq!(has(cx), of(SERVER, "two", Some("Project")));
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.projects[0].title = "Renamed".into(), cx);
    });
    assert_eq!(has(cx), of(SERVER, "two", Some("Renamed")));

    let status = |status, cx: &mut VisualTestContext| {
        let status = Event::Status(status);
        workspace.update(cx, |this, cx| this.receive(&home, status, cx));
    };
    status(ConnectionStatus::Disconnected(String::new()), cx);
    assert_eq!(has(cx), None);
    status(ConnectionStatus::Connected, cx);
    assert_eq!(has(cx), of(SERVER, "two", Some("Renamed")));

    // The other one said nothing yet.
    workspace.update(cx, |this, cx| this.switch_to(&other, cx));
    assert_eq!(has(cx), None);
    workspace.update(cx, |this, cx| {
        this.receive(&other, Event::Config(config("three")), cx)
    });
    assert_eq!(has(cx), of(ASKED, "three", None));

    // What changed while the settings were closed is there as they open.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.close_settings(window, cx);
            this.receive(&other, Event::Config(config("four")), cx);
            this.open_settings(window, cx);
        });
    });
    assert_eq!(has(cx), of(ASKED, "four", None));
}

/// The menus and the settings have them from the same place.
#[test]
fn the_settings_are_of_the_server_that_the_window_comes_to() {
    test_support::run_in_scratch(&format!("{}::comes_to_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "run by its parent in a private home"]
fn comes_to_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (home, other) = (ServerKey(SERVER.into()), ServerKey(ASKED.into()));
    let of_settings = workspace.read_with(cx, |this, _| this.stage.pages.given.clone());
    let config = |limit: u32| -> ServerConfig {
        let settings = json!({ "workflowAgentLimit": limit });
        serde_json::from_value(json!({ "providers": [], "settings": settings })).unwrap()
    };
    let limit = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| of_settings.read(cx).settings()?.workflow_agent_limit)
    };
    workspace.update(cx, |this, cx| {
        let (backend, _) = Backend::record_requests();
        this.add_server(&other, backend, Shell::default(), cx);
        this.receive(&home, Event::Config(config(1)), cx);
        this.receive(&other, Event::Config(config(2)), cx);
    });
    assert_eq!(limit(cx), Some(1));
    workspace.update(cx, |this, cx| this.switch_to(&other, cx));
    assert_eq!(limit(cx), Some(2));

    // Paired again, it has those of before until it sends its own.
    let pair_again = |cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            let (backend, _) = Backend::record_requests();
            let started = Ok((backend, tokio::sync::mpsc::unbounded_channel()));
            this.finish_start(other.clone(), "again".into(), started, cx);
        });
    };
    pair_again(cx);
    assert_eq!(limit(cx), Some(2));

    // Another one comes as the one on screen goes, and none as the last goes.
    workspace.update(cx, |this, cx| this.drop_server(&other, cx));
    assert_eq!(limit(cx), Some(1));
    workspace.update(cx, |this, cx| this.drop_server(&home, cx));
    assert_eq!(limit(cx), None);
}
