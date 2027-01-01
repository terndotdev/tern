//! What a thread or a new one runs on, and what the user picks of that.

use tern_composer::command::{Setting, Settings};
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ModelSelection;
use tern_providers::model_options::RememberedOptions;

use super::super::super::Ask;
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn model(slug: &str) -> ModelSelection {
    ModelSelection(json!({ "instanceId": "codex", "model": slug }))
}

fn mode(mode: &str) -> Setting {
    Setting::RuntimeMode(mode.into())
}

/// A window on a server with the thread `a`.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.shell(server, rows("idle"));
    window.config(server, config());
    (window, server)
}

impl Window {
    /// Picks `setting` for the new thread on screen, and gives what goes to the server
    /// for it.
    fn start_on(&mut self, setting: Setting) -> Vec<Command> {
        self.commands(Input::At(self.state.place(), Ask::StartOn(setting)))
    }

    /// Picks `setting` for `thread`.
    fn set(&mut self, thread: &str, setting: Setting) -> Vec<Command> {
        let thread = id(thread);
        self.commands(Input::Set { thread, setting })
    }

    fn commands(&mut self, input: Input) -> Vec<Command> {
        let requests = self.take(input).requests.into_iter();
        let commands = requests.filter_map(|request| match request {
            Request::Dispatch { command, .. } => Some(*command),
            Request::MakeNoProject { .. }
            | Request::ChangeProject { .. }
            | Request::CheckProvider { .. }
            | Request::CheckProviders { .. }
            | Request::FollowSetup { .. }
            | Request::FollowConversation { .. }
            | Request::FollowBeside { .. }
            | Request::Limits { .. }
            | Request::Accounts(_)
            | Request::ClaudeSetup { .. }
            | Request::Watch { .. }
            | Request::CloseTerminal { .. }
            | Request::SearchMessages { .. }
            | Request::LoadAttachment { .. }
            | Request::Git { .. }
            | Request::Stash(_)
            | Request::WriteFile(_)
            | Request::Answer { .. }
            | Request::Send { .. }
            | Request::TellBrowsers { .. }
            | Request::CloseDevice { .. }
            | Request::ReadFile { .. }
            | Request::SearchFiles { .. }
            | Request::StopSearch { .. }
            | Request::ReadArchive { .. }
            | Request::Workflows { .. } => None,
        });
        commands.collect()
    }

    /// What the new thread on screen starts on.
    fn starts_on(&self) -> Settings {
        let project = self.state.draft().unwrap();
        let chosen = self.state.chosen().unwrap();
        self.state.settings_of_new(project, chosen).unwrap()
    }
}

#[test]
fn what_is_picked_for_a_new_thread_goes_as_another_place_shows() {
    let (mut window, _) = window();
    let picks = || {
        [
            Setting::Model(model("other")),
            mode("auto-accept-edits"),
            Setting::InteractionMode("plan".into()),
        ]
    };
    for goes in [new_thread("project"), Input::Select(Some(id("a")))] {
        window.take(new_thread("project"));
        let inherited = window.starts_on();
        for setting in picks() {
            window.take(Input::Failed("before".into()));
            assert!(window.start_on(setting).is_empty(), "it is not started yet");
            assert_eq!(window.state.failure(), None);
        }
        let (on, runtime, interaction) = window.starts_on();
        assert_eq!(on, model("other"));
        assert_eq!((&*runtime, &*interaction), ("auto-accept-edits", "plan"));

        // Such as the new thread without a project that takes the place of this one.
        let project = ProjectId("project".into());
        window.take(Input::Draft {
            project,
            carries: true,
        });
        assert_eq!(window.starts_on().0, model("other"));

        let place = window.state.place();
        window.take(goes);
        if window.state.draft().is_none() {
            assert_eq!(window.state.chosen(), None);
            window.take(new_thread("project"));
        }
        assert_eq!(window.starts_on(), inherited);
        // A click on what was drawn before does nothing.
        window.take(Input::At(place, Ask::StartOn(mode("auto-accept-edits"))));
        assert_eq!(window.starts_on(), inherited);
    }
}

#[test]
fn a_thread_goes_on_with_what_is_picked_once_the_server_says_so() {
    let (mut window, _) = window();
    let before = window.state.settings_of(&id("a")).unwrap();
    // Wherever the window is, as the pick says which thread it is for.
    for goes in [Input::Select(Some(id("a"))), Input::Select(None)] {
        window.take(goes);
        window.take(Input::Failed("before".into()));
        let sent = window.set("a", mode("approval-required"));
        let [
            Command::ThreadRuntimeModeSet {
                thread_id,
                runtime_mode,
                ..
            },
        ] = &sent[..]
        else {
            panic!("{sent:?}");
        };
        assert_eq!(
            (thread_id, &**runtime_mode),
            (&id("a"), "approval-required")
        );
        assert_eq!(window.state.failure(), None);
        assert_eq!(window.state.settings_of(&id("a")), Some(before.clone()));
    }
    assert!(window.set("a", mode(&before.1)).is_empty(), "it has that");
    assert!(window.set("gone", mode("approval-required")).is_empty());
}

// The menu of a new thread can still be open as its first message has the thread open, and
// what is picked there then may let an agent do more than the user meant for that thread.
#[test]
fn what_is_picked_for_a_new_thread_never_goes_to_a_thread() {
    let (mut window, _) = window();
    for goes in [Input::Select(Some(id("a"))), Input::Select(None)] {
        window.take(goes);
        for setting in [mode("approval-required"), Setting::Model(model("other"))] {
            window.take(Input::Failed("before".into()));
            assert!(window.start_on(setting).is_empty());
            assert!(window.state.failure().is_some(), "nothing was picked");
        }
    }
}

#[test]
fn a_new_thread_has_the_options_that_were_chosen_last_for_its_model() {
    let (mut window, server) = window();
    let mut offers = config();
    offers["providers"][0]["models"] = json!([{
        "slug": "fake-model", "name": "Fake", "capabilities": { "optionDescriptors": [{
            "id": "effort", "label": "Effort", "type": "select",
            "options": [{ "id": "low", "label": "Low" }, { "id": "high", "label": "High" }],
        }] },
    }]);
    window.config(server, offers);
    window.take(new_thread("project"));
    assert_eq!(window.starts_on().0, model("fake-model"));
    for effort in ["low", "high"] {
        let mut chosen = model("fake-model");
        chosen.0["options"] = json!([{ "id": "effort", "value": effort }]);
        let mut options = RememberedOptions::default();
        options.remember(&chosen);
        window.take(Input::ModelOptions(options));
        assert_eq!(window.starts_on().0, chosen);
    }
}
