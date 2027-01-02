//! What the controls of the main composer show, and which of its pickers is open.

use tern_protocol::ids::ThreadId;
use tern_providers::controls::{Controls, Refresh};

use super::super::super::{Picker, TabChange};
use super::beside::{listing, select, side_chat, subagent};
use super::*;

/// A window on a server with the thread `a`, whose provider is in `status`.
fn window(status: &str) -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, rows("idle"));
    window.config(
        server,
        json!({ "providers": [{
        "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
        "status": status, "showInteractionModeToggle": true,
        "models": [{ "slug": "fake-model", "name": "Fake" }],
    }] }),
    );
    (window, server)
}

impl Window {
    fn controls(&self) -> Controls {
        let [main, _] = self.state.shown().controls;
        let shown = main.unwrap();
        assert_eq!(shown.place, self.state.place());
        shown.controls
    }
}

#[test]
fn the_controls_show_what_is_on_screen_runs_on() {
    let (mut window, server) = window("ready");
    assert!(
        window.state.shown().controls[0].is_none(),
        "nothing is on screen"
    );
    for (goes, in_mode) in [
        (Input::Select(Some(ThreadId("a".into()))), "full-access"),
        (new_thread("project"), "full-access"),
    ] {
        window.take(goes);
        let Controls {
            model,
            plans,
            notice,
        } = window.controls();
        assert_eq!(model.selection.unwrap().0["model"], "fake-model");
        assert_eq!(model.runtime.unwrap().current, in_mode);
        assert_eq!((plans, notice), (Some(false), None));
    }

    // One that the lists leave out may still be on its way, so nothing is picked.
    window.take(Input::SelectUnlisted {
        thread: ThreadId("child".into()),
        title: "Child".into(),
        parent: None,
    });
    let model = window.controls().model;
    assert_eq!((model.selection, model.runtime), (None, None));
    assert_eq!(model.models.len(), 1);
    // The models go with the server's config.
    window.config(server, json!({ "providers": [] }));
    assert!(window.controls().model.models.is_empty());
}

#[test]
fn a_provider_that_cannot_run_is_said_above_the_composer_with_how_its_check_goes() {
    let (mut window, _) = window("error");
    window.take(new_thread("project"));
    let refresh = |window: &Window| window.controls().notice.map(|(_, refresh)| refresh);
    assert_eq!(refresh(&window), Some(Refresh::Ready));
    window.take(Input::CheckProviders(None));
    assert_eq!(refresh(&window), Some(Refresh::Checking));
    window.take(Input::ProvidersChecked(Ok(())));
    assert_eq!(refresh(&window), Some(Refresh::Ready));
}

#[test]
fn each_menu_offers_what_its_provider_has_in_the_folder_of_its_conversation() {
    let (mut window, server) = window("ready");
    // Each provider has a command everywhere, and another one in the folder `/here`.
    let config = |everywhere: &str| {
        let provider = |id: &str, everywhere: &str| {
            json!({
                "instanceId": id, "driver": "codex", "enabled": true, "installed": true,
                "status": "ready", "models": [], "slashCommands": [{ "name": everywhere }],
                "workspaceSnapshots": [{
                    "cwd": "/here", "slashCommands": [{ "name": "here" }], "skills": [],
                }],
            })
        };
        json!({ "providers": [provider("codex", everywhere), provider("other", "theirs")] })
    };
    // The names of the commands in the main composer and in the one beside it.
    let offers = |window: &Window| {
        window.state.shown().commands.map(|of| {
            let commands = window.state.catalog(&of?)?.commands;
            let names = commands.iter().map(|command| command.name.clone());
            Some(names.collect::<Vec<_>>().join(", "))
        })
    };
    let both = |main: &str, beside: &str| [main, beside].map(|name| Some(name.to_owned()));
    let mut threads = listing(&[("a", "/here"), ("b", "/there"), ("child", "/there")]);
    threads["snapshot"]["threads"][2]["modelSelection"]["instanceId"] = json!("other");
    window.shell(server, threads);
    window.config(server, config("first"));
    assert_eq!(offers(&window), [None, None], "nothing is on screen");

    window.take(select("a"));
    assert_eq!(offers(&window), both("here", "here"));
    window.take(select("b"));
    assert_eq!(offers(&window), both("first", "first"));
    // Another config is a reason to read them again, and nothing else of the server is.
    let before = window.state.shown().commands;
    window.take(Input::CheckProviders(None));
    assert_eq!(before, window.state.shown().commands);
    window.config(server, config("second"));
    assert_ne!(before, window.state.shown().commands);
    assert_eq!(offers(&window), both("second", "second"));

    // Beside it a subagent has the commands of its own provider, and a side chat those of
    // the thread's, each as in the folder that it works in.
    window.tab(TabChange::Open(subagent("child")));
    assert_eq!(offers(&window), both("second", "theirs"));
    window.take(side_chat("b", "a"));
    assert_eq!(offers(&window), both("second", "here"));
    window.take(select("a"));
    window.tab(TabChange::Open(subagent("b")));
    assert_eq!(offers(&window), both("here", "second"));
    window.config(server, json!({ "providers": [] }));
    assert_eq!(offers(&window), [None, None]);
}

#[test]
fn a_picker_is_open_until_it_says_that_it_closed() {
    let mut window = Window::new();
    window.take(Input::PickerOpened(Picker::Mode));
    assert_eq!(window.state.open_picker(), Some(Picker::Mode));
    // One can open before the other says that it closed for it.
    window.take(Input::PickerOpened(Picker::Model));
    window.take(Input::PickerClosed(Picker::Mode));
    assert_eq!(window.state.open_picker(), Some(Picker::Model));
    window.take(Input::PickerClosed(Picker::Model));
    assert_eq!(window.state.open_picker(), None);
}
