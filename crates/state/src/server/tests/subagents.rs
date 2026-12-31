//! Subagents that the user starts: what the next one of a thread starts on, and what
//! becomes of its tab.

use tern_composer::command::Setting;
use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_protocol::command::{Command, started_subagent_message, started_subagent_thread};
use tern_protocol::ids::{CommandId, ThreadId};

use super::super::super::{CannotSend, Pane, SubagentChange, TabChange, Target, ToSend};
use super::beside::{id, listing, select, subagent, window};
use super::*;

fn set_mode(parent: &str, mode: &str) -> Input {
    Input::Subagents(SubagentChange::Set {
        parent: id(parent),
        setting: Setting::InteractionMode(mode.into()),
    })
}

const OPEN: Input = Input::Subagents(SubagentChange::OpenNew);

impl Window {
    /// The mode that the next subagent of `parent` starts in.
    fn mode(&self, parent: &str) -> String {
        let target = Target::NewSubagent(id(parent));
        let (_, _, interaction) = self.state.settings_for(&target).unwrap();
        interaction
    }

    fn tabs_of(&self, thread: &str) -> Vec<PanelTab> {
        let panel = self.state.panel_of(&Owner::Thread(id(thread)));
        panel.map_or_else(Vec::new, |panel| panel.tabs().tabs().to_vec())
    }

    /// Starts one from the tab of `a`, and gives the command that does.
    fn starts_subagent(&mut self) -> CommandId {
        let out = self.sends(Pane::Beside, "Check the tests");
        let [
            Request::Send {
                send: ToSend::Message { command, .. },
                ..
            },
        ] = &out.requests[..]
        else {
            panic!("it goes to the server");
        };
        command.id().clone()
    }

    /// Has the server list the subagent that `command` started.
    fn list_started(&mut self, server: ServerId, command: &CommandId) -> ThreadId {
        let child = started_subagent_thread(command);
        let threads = [("a", "/a"), ("b", "/b"), (child.as_str(), "/a")];
        self.shell(server, listing(&threads));
        child
    }
}

#[test]
fn what_a_new_subagent_starts_on_is_its_threads_until_the_tab_closes() {
    let (mut window, _) = window();
    window.take(OPEN);
    window.take(set_mode("a", "plan"));
    assert_eq!(
        (window.mode("a"), window.mode("b")),
        ("plan".into(), "default".into())
    );
    // Going to the tab there is changes nothing.
    window.take(OPEN);
    assert_eq!(window.mode("a"), "plan");
    // It outlasts the thread on screen, the server and that this is removed.
    window.follow(AWAY, "away");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    window.take(Input::ServerDropped(key(HOME)));
    let home = window.follow(HOME, "again");
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(HOME)));
    window.shell(home, listing(&[("a", "/a")]));
    assert_eq!(window.mode("a"), "plan");
    // The tab went with the server, so another starts from the defaults.
    window.take(select("a"));
    window.take(OPEN);
    assert_eq!(window.mode("a"), "default");
    window.take(set_mode("a", "plan"));
    window.tab(TabChange::Close(PanelTab::NewSubagent));
    assert_eq!(window.mode("a"), "default");
}

#[test]
fn a_subagent_starts_on_what_was_picked_or_says_why_it_cannot() {
    let (mut window, home) = window();
    window.take(OPEN);
    window.take(set_mode("a", "plan"));
    let out = window.sends(Pane::Beside, "Check the tests");
    let [
        Request::Send {
            server,
            send: ToSend::Message { command, .. },
        },
    ] = &out.requests[..]
    else {
        panic!("it goes to the server");
    };
    assert_eq!(*server, home);
    assert!(matches!(&**command, Command::SubagentStart {
        parent_thread_id, interaction_mode, text, ..
    } if *parent_thread_id == id("a") && interaction_mode == "plan" && text == "Check the tests"));

    window.take(Input::Subagents(SubagentChange::Set {
        parent: id("a"),
        setting: Setting::RuntimeMode("approval-required".into()),
    }));
    let start = |window: &Window| {
        let start = window
            .state
            .subagent_start(&id("a"), command.id().clone(), "More");
        start.map(|_| ())
    };
    assert_eq!(start(&window), Err(CannotSend::ModeNotAllowed));
    window.shell(home, listing(&[("b", "/b")]));
    assert_eq!(start(&window), Err(CannotSend::NoModel));
    window.take(Input::ServerDropped(key(HOME)));
    assert_eq!(start(&window), Err(CannotSend::NotConnected));
}

#[test]
fn the_tab_of_a_new_subagent_becomes_its_own_once_it_is_listed() {
    // On screen, and while another thread is.
    for goes in [None, Some("b")] {
        let (mut window, home) = window();
        window.take(OPEN);
        let one = window.starts_subagent();
        if let Some(thread) = goes {
            window.take(select(thread));
        }
        let child = window.list_started(home, &one);
        assert_eq!(window.tabs_of("a"), [subagent(child.as_str())]);
        assert_eq!(window.tabs_of("b"), []);
    }
}

#[test]
fn a_subagent_that_was_refused_takes_no_tab() {
    let (mut window, home) = window();
    window.take(OPEN);
    let one = window.starts_subagent();
    window.take(Input::MessageRefused(started_subagent_message(&one)));
    window.list_started(home, &one);
    assert_eq!(window.tabs_of("a"), [PanelTab::NewSubagent]);
}

#[test]
fn a_subagent_takes_the_tab_it_was_started_from_and_no_other() {
    let close = |window: &mut Window| {
        window.tab(TabChange::Close(PanelTab::NewSubagent));
    };
    let leave = |window: &mut Window| {
        window.take(Input::ServerLeft);
        window.take(Input::ServerShown(key(HOME)));
        window.take(select("a"));
    };
    for goes in [close, leave] {
        let (mut window, home) = window();
        window.take(OPEN);
        let one = window.starts_subagent();
        goes(&mut window);
        // The next one is on its way to start in another mode.
        window.take(OPEN);
        window.take(set_mode("a", "plan"));
        window.list_started(home, &one);
        assert_eq!(window.tabs_of("a"), [PanelTab::NewSubagent]);
        assert_eq!(window.mode("a"), "plan");

        let two = window.starts_subagent();
        let child = window.list_started(home, &two);
        assert_eq!(window.tabs_of("a"), [subagent(child.as_str())]);
        assert_eq!(window.mode("a"), "default");
    }
}
