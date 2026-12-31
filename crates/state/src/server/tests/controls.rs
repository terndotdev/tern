//! What the controls of the main composer show, and which of its pickers is open.

use tern_protocol::ids::ThreadId;
use tern_providers::controls::{Controls, Refresh};

use super::super::super::Picker;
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
        let (place, controls) = self.state.shown().controls.unwrap();
        assert_eq!(place, self.state.place());
        controls
    }
}

#[test]
fn the_controls_show_what_is_on_screen_runs_on() {
    let (mut window, server) = window("ready");
    assert!(
        window.state.shown().controls.is_none(),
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
