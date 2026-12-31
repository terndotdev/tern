//! Which server a change goes to, and what comes of it.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, RecordedCall};
use tern_connections::servers::ServerKey;
use tern_core::{RpcError, Shell};
use tern_protocol::server::{SettingsPatch, UPDATE_SETTINGS};
use tern_scheduled::workflows::Failure;

use super::ask;
use crate::workspace::test_support::{self, SERVER, fake_server, open_window};
use crate::workspace::{Links, ServerSettingsShown};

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
        cx.set_global(Links(workspace.downgrade()));
        workspace.update(cx, |this, cx| {
            let server = fake_server(backend, Shell::default(), cx);
            this.servers.insert(key.clone(), server);
            this.servers.activate(&key);
        });
    });
    let mut change = |answer: Option<fn(RecordedCall)>, cx: &mut VisualTestContext| {
        let patch = SettingsPatch {
            workflow_agent_limit: Some(5),
            ..SettingsPatch::default()
        };
        let task = cx.update(|_, cx| ask(Some(&key), patch, cx));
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
            let shown = &cx.try_global::<ServerSettingsShown>()?.0;
            shown.as_ref()?.workflow_agent_limit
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
        this.servers.activate(&ServerKey(SERVER.into()));
        cx.set_global(ServerSettingsShown(None));
    });
    assert_eq!(change(Some(made), cx), Ok(()));
    assert_eq!(shown(cx), None);

    let closed = Event::Status(ConnectionStatus::Disconnected(String::new()));
    workspace.update(cx, |this, cx| this.receive(&key, closed, cx));
    assert_eq!(change(None, cx), Err(Failure::Offline));
}
