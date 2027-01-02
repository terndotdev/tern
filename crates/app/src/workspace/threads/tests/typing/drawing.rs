//! When the conversation is drawn again: for each thing of the window that it shows, and not
//! for what moves beside it.

use std::time::Duration;

use tern_protocol::scheduled_task::ScheduledTaskList;
use tern_protocol::server::ProviderStatus;
use tern_protocol::terminal::AttachEvent;
use tern_providers::claude_accounts::{Accounts, Identity};
use tern_shortcuts_view::keybindings::Overrides;
use tern_terminal::server::TerminalEvent;

use super::*;
use crate::state::AccountChange;
use crate::workspace::accounts;
use crate::workspace::events::Incoming;
use crate::workspace::test_support::draws;
use crate::{keymap, prefs};

/// Something the conversation shows that does not come with its thread's items.
type Change = (&'static str, fn(&mut Scene<'_>));

const CHANGES: [Change; 9] = [
    ("the model", |desk| {
        desk.changes_thread("a", |row| {
            row.model_selection.0["model"] = "other-model".into();
        });
    }),
    ("the permission mode", |desk| {
        desk.changes_thread("a", |row| row.runtime_mode = "approval-required".into());
    }),
    ("why the provider cannot run", |desk| {
        desk.update(|this, cx| {
            let mut providers = this.providers().to_vec();
            providers[0].status = ProviderStatus::Error;
            receive(this, Event::Providers(providers), cx);
        });
    }),
    ("the accounts to switch to", |desk| {
        let identity = Identity {
            id: "one".into(),
            email: None,
            organization: None,
        };
        let mut kept = Accounts::default();
        kept.add_in_folder(&identity, "account-one");
        let loaded = AccountChange::Loaded(kept);
        desk.update(|this, cx| this.take(accounts::input(loaded), cx));
    }),
    ("the title of a thread", |desk| {
        desk.changes_thread("b", |row| row.title = "Renamed".into());
    }),
    ("the title of a scheduled task", |desk| {
        let tasks = ScheduledTaskList {
            tasks: Vec::new(),
            time_zone: None,
        };
        desk.update(|this, cx| receive(this, Event::ScheduledTasks(tasks), cx));
    }),
    ("the keys of a command", |desk| {
        let keys = json!({ "composer.sendAlternate": "alt-enter" });
        let keys = Overrides::read(Some(&keys), keymap::commands());
        assert!(!keys.is_empty());
        desk.cx.update(|_, cx| keymap::set(keys, cx));
        desk.cx.run_until_parked();
    }),
    ("the text size", |desk| {
        let size = prefs::TextSize::new(18).unwrap();
        desk.cx.update(|_, cx| prefs::set_text_size(size, cx));
        desk.cx.run_until_parked();
    }),
    ("whether diagrams are drawn", |desk| {
        desk.cx.update(|_, cx| {
            let drawn = prefs::get(cx).chat_diagrams;
            prefs::set_chat_diagrams(!drawn, cx);
        });
        desk.cx.run_until_parked();
    }),
];

impl Scene<'_> {
    /// Has the server send the thread `name` as `change` leaves it.
    fn changes_thread(&mut self, name: &str, change: impl FnOnce(&mut ThreadShell)) {
        self.update(|this, cx| {
            this.change_shell(
                |shell| {
                    let mut rows = shell.threads.iter_mut();
                    change(rows.find(|row| row.id == id(name)).unwrap());
                },
                cx,
            );
        });
    }

    /// Has the first terminal of `a` say so.
    fn prints(&mut self, event: AttachEvent) {
        let event = TerminalEvent::Attach {
            thread: id("a"),
            terminal: "term-1".into(),
            event,
            read: None,
        };
        self.update(|this, cx| {
            let from = this.id_of(&server(SERVER));
            this.take_in(from, Incoming::Terminal(event), cx);
            this.show(cx);
        });
        self.draw();
    }
}

#[test]
fn the_conversation_is_drawn_again_for_each_thing_that_it_shows() {
    run("drawing::shown_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn shown_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    // The agent of `b` wrote to this one.
    let mut told = snapshot("a", &Told::default());
    told["projection"]["visibleTurnItems"] = json!([{
        "position": 0, "visibility": "local", "sourceThreadId": "a", "sourceItemId": "sent",
        "item": {
            "id": "sent", "threadId": "a", "ordinal": 0, "status": "completed",
            "type": "user_message", "messageId": "sent", "inputIntent": "turn_start",
            "text": "Done", "createdBy": "agent", "senderThreadId": "b",
        },
    }]);
    let main = desk.main();
    let drawn = draws(&main, desk.cx);
    desk.changes_thread("b", |row| row.title = "Before".into());
    assert_eq!(drawn.get(), 0, "a thread that it does not name yet");
    desk.hears("a", [told]);
    for (name, change) in CHANGES {
        drawn.set(0);
        change(&mut desk);
        assert!(drawn.get() > 0, "{name}");
    }
}

#[test]
fn the_conversation_is_drawn_again_each_second_that_its_run_goes_on() {
    run("drawing::seconds_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn seconds_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.hears("a", [snapshot("a", &queue(&[]))]);
    let main = desk.main();
    let drawn = draws(&main, desk.cx);
    for second in 1..=3 {
        desk.cx.executor().advance_clock(Duration::from_secs(1));
        desk.cx.run_until_parked();
        assert!(drawn.take() > 0, "after {second} seconds");
    }
}

#[test]
fn the_conversation_rests_while_a_device_or_a_terminal_is_drawn() {
    run("drawing::beside_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn beside_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    let open = [("a", "phone")];
    test_support::tell_devices(&desk.workspace, test_support::devices(&open, &[]), desk.cx);
    desk.draw();
    let workspace = desk.workspace.clone();
    let panels = workspace.read_with(desk.cx, |this, _| {
        let shown = this.stage.devices.shown.iter();
        shown.map(|shown| shown.panel.clone()).collect::<Vec<_>>()
    });
    assert_eq!(panels.len(), 1);
    let main = desk.main();
    let drawn = draws(&main, desk.cx);
    panels[0].update(desk.cx, |_, cx| cx.notify());
    desk.draw();
    assert_eq!(drawn.get(), 0, "a frame of a device");

    desk.cx.update(|window, cx| {
        workspace.update(cx, |this, cx| this.toggle_terminal(window, cx));
    });
    desk.draw();
    let snapshot = tern_terminal::testing::snapshot(id("a"), "term-1");
    desk.prints(AttachEvent::Snapshot { snapshot });
    drawn.set(0);
    let data = "a line\r\n".into();
    desk.prints(AttachEvent::Output { data });
    assert_eq!(drawn.get(), 0, "the output of a terminal");
}
