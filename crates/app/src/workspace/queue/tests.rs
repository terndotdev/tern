//! What the window draws as inputs and events come in, and how the state and the
//! code that has not moved to it share one event.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::WindowExt as _;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_core::command::Refused;
use tern_devices::server::DeviceEvent;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{SettledOverride, ShellStreamItem, ShellThreadStatus, ThreadLocation};
use tern_protocol::thread::ThreadStreamItem;
use tern_sidebar::awaited::Origin;

use crate::state::{Counts, Input};
use crate::workspace::Workspace;
use crate::workspace::events::Incoming;
use crate::workspace::test_support::{
    self, SERVER, follow_channel, open_window, receive_workflows, thread,
};

const SECOND: Duration = Duration::from_secs(1);
/// The seconds after which a window has looked for the sign-ins of the agents
/// for the first time, which draws it.
const FIRST_LOOKS: u32 = 3;

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// Counts how often `entity` is to be drawn again.
fn draws<T: 'static>(entity: &Entity<T>, cx: &mut VisualTestContext) -> Rc<Cell<u32>> {
    let draws = Rc::new(Cell::new(0));
    let count = draws.clone();
    cx.update(|_, cx| {
        cx.observe(entity, move |_, _| count.set(count.get() + 1))
            .detach();
    });
    cx.run_until_parked();
    draws.set(0);
    draws
}

/// Goes on by `seconds`, one at a time.
fn pass(seconds: u32, cx: &mut VisualTestContext) {
    for _ in 0..seconds {
        cx.executor().advance_clock(SECOND);
        cx.run_until_parked();
    }
}

/// The event with the thread `name` as `status` has it, as the shell's change
/// with `sequence`.
fn at(name: &str, status: ShellThreadStatus, sequence: u64) -> Event {
    let mut thread = thread(name);
    thread.status = status;
    updated(thread, sequence)
}

fn updated(thread: tern_protocol::shell::ThreadShell, sequence: u64) -> Event {
    Event::Shell(ShellStreamItem::ThreadUpdated {
        sequence,
        location: ThreadLocation::Active,
        thread: Box::new(thread),
    })
}

fn receive(workspace: &Entity<Workspace>, event: Event, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(SERVER.into()), event, cx)
    });
    cx.run_until_parked();
}

#[test]
fn the_window_draws_each_second_while_a_thread_works_and_else_each_half_minute() {
    run("clock_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn clock_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            receive_workflows(this, &ServerKey(SERVER.into()), cx);
            this.toggle_workflows(window, cx);
        });
    });
    let page = workspace.read_with(cx, |this, _| this.stage.pages.workflows().unwrap().clone());
    pass(FIRST_LOOKS, cx);
    let (window, page) = (draws(&workspace, cx), draws(&page, cx));
    pass(29 - FIRST_LOOKS, cx);
    assert_eq!((window.get(), page.get()), (0, 0));
    pass(1, cx);
    assert_eq!((window.take(), page.take()), (1, 1));

    receive(&workspace, at("b", ShellThreadStatus::Running, 1), cx);
    window.set(0);
    page.set(0);
    pass(3, cx);
    // The page's times are ago, so it has no use for the seconds.
    assert_eq!((window.get(), page.get()), (3, 0));
    receive(&workspace, at("b", ShellThreadStatus::Idle, 2), cx);
    window.set(0);
    pass(26, cx);
    assert_eq!((window.get(), page.get()), (0, 0));
    pass(1, cx);
    assert_eq!((window.get(), page.get()), (1, 1));
}

#[test]
fn the_seconds_go_on_while_inputs_come_in_between() {
    run("between_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn between_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    receive(&workspace, at("b", ShellThreadStatus::Running, 1), cx);
    pass(FIRST_LOOKS, cx);
    let window = draws(&workspace, cx);
    // An input each 400 ms, and never as a second ends.
    for _ in 0..6 {
        cx.executor().advance_clock(SECOND * 2 / 5);
        cx.run_until_parked();
        workspace.update(cx, |this, cx| this.take(Input::Notice(None), cx));
        cx.run_until_parked();
    }
    assert_eq!(window.get(), 6 + 2);
}

#[test]
fn nothing_is_drawn_again_while_the_same_things_count_the_seconds() {
    run("same_counts_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn same_counts_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (sequence, status) in [ShellThreadStatus::Idle, ShellThreadStatus::Running]
        .into_iter()
        .enumerate()
    {
        receive(&workspace, at("b", status, sequence as u64 + 1), cx);
        let window = draws(&workspace, cx);
        workspace.update(cx, |this, cx| this.show(cx));
        cx.run_until_parked();
        assert_eq!(window.get(), 0, "{status:?}");
        workspace.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        assert_eq!(window.get(), 1, "{status:?}");
    }
}

// Nobody tells the state of these: it hears of them as the update ends.
#[test]
fn the_state_hears_of_each_thing_that_counts_the_seconds() {
    run("counts_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn counts_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let server = follow_channel(&workspace, cx);
    let counts = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        workspace.read_with(cx, |this, _| this.state.counts())
    };
    let nothing = Counts {
        limits: false,
        agents: false,
    };
    let send = |event| {
        let sent = server.send(Incoming::Backend(Box::new(event)));
        assert!(sent.is_ok(), "the window follows the server");
    };
    workspace.update(cx, |this, cx| this.select(Some(id("a")), cx));
    if !workspace.read_with(cx, |this, _| this.thread_panel_shows()) {
        workspace.update(cx, |this, cx| this.toggle_thread_panel(cx));
    }
    assert_eq!(counts(cx), nothing);

    // A conversation's event draws the conversation alone.
    let snapshot = |status: &str| {
        let snapshot = json!({
            "kind": "snapshot", "snapshotSequence": 0,
            "projection": {
                "thread": { "id": "a" },
                "runs": [], "messages": [], "attempts": [],
                "runtimeRequests": [], "turnItems": [], "visibleTurnItems": [],
                "subagents": [{
                    "id": "agent", "threadId": "a", "childThreadId": "child",
                    "runId": "run", "origin": "provider_native", "driver": "codex",
                    "title": "An agent", "status": status,
                    "startedAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z",
                }],
            },
        });
        let item: ThreadStreamItem = serde_json::from_value(snapshot).unwrap();
        Event::Thread(id("a"), item)
    };
    send(snapshot("running"));
    let agents = Counts {
        agents: true,
        ..nothing
    };
    assert_eq!(counts(cx), agents);
    send(snapshot("completed"));
    assert_eq!(counts(cx), nothing);

    let config = |checked: Timestamp| {
        let config = json!({ "providers": [{
            "instanceId": "codex", "displayName": "Codex", "driver": "codex",
            "enabled": true, "installed": true, "status": "ready", "models": [],
            "usageLimits": { "checkedAt": checked.to_string(), "windows": [] },
        }] });
        Event::Config(serde_json::from_value(config).unwrap())
    };
    send(config(Timestamp::now()));
    let limits = Counts {
        limits: true,
        ..nothing
    };
    assert_eq!(counts(cx), limits);
    // Nothing shows them with the panel closed.
    workspace.update(cx, |this, cx| this.toggle_thread_panel(cx));
    assert_eq!(counts(cx), nothing);
    workspace.update(cx, |this, cx| this.toggle_thread_panel(cx));
    assert_eq!(counts(cx), limits);
    send(config(Timestamp::now() - 2 * SECOND * 60));
    assert_eq!(counts(cx), nothing);
}

#[test]
fn the_thread_panel_follows_how_full_the_context_is() {
    run("context_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn context_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let server = follow_channel(&workspace, cx);
    // All of it comes in one update.
    let send_all = |events: Vec<Event>, cx: &mut VisualTestContext| {
        for event in events {
            let sent = server.send(Incoming::Backend(Box::new(event)));
            assert!(sent.is_ok(), "the window follows the server");
        }
        cx.run_until_parked();
    };
    let send = |items: Vec<serde_json::Value>, cx: &mut VisualTestContext| {
        let items = items.into_iter();
        let items = items.map(|item| Event::Thread(id("a"), serde_json::from_value(item).unwrap()));
        send_all(items.collect(), cx);
    };
    // How much of it the thread panel says is used.
    let used = |cx: &VisualTestContext| {
        workspace.read_with(cx, |this, _| Some(this.state.context_usage()?.used))
    };
    let snapshot = json!({
        "kind": "snapshot", "snapshotSequence": 0, "historyCursor": "older",
        "hasMoreHistory": true,
        "projection": {
            "thread": { "id": "a" }, "runs": [], "messages": [], "attempts": [],
            "runtimeRequests": [], "turnItems": [], "visibleTurnItems": [],
        },
    });
    let report = |sequence: u64, used: u64| {
        json!({ "kind": "event", "sequence": sequence, "event": {
            "threadId": "a", "type": "provider-turn.updated", "payload": {
                "id": "turn", "ordinal": 1, "status": "running", "tokenUsage": {
                    "usedTokens": used, "maxTokens": 1000,
                    "updatedAt": "2026-12-01T12:00:00Z",
                },
            },
        }})
    };
    workspace.update(cx, |this, cx| {
        this.select(Some(id("a")), cx);
        if !this.thread_panel_shows() {
            this.toggle_thread_panel(cx);
        }
    });
    send(vec![snapshot.clone()], cx);
    assert_eq!(used(cx), None);

    let window = draws(&workspace, cx);
    send(vec![report(1, 100), report(2, 200)], cx);
    assert_eq!(used(cx), Some(200));
    assert!(window.take() > 0);
    // The same again is nothing new.
    send(vec![report(3, 200)], cx);
    assert_eq!((used(cx), window.take()), (Some(200), 0));
    // Something else in the batch can have the rows read before that ends.
    let fetched = json!({
        "id": "fetched", "threadId": "a", "runId": null, "nodeId": null, "ordinal": 1,
        "status": "completed", "type": "compaction", "completedAt": "2026-12-01T12:00:00Z",
    });
    let fetched = Event::TurnItem(id("a"), serde_json::from_value(fetched).unwrap());
    let report_of = |item| Event::Thread(id("a"), serde_json::from_value(item).unwrap());
    send_all(vec![report_of(report(4, 250)), fetched], cx);
    assert_eq!(used(cx), Some(250));
    assert!(window.take() > 0);

    // Nothing says it while the panel is closed, and it is right once that opens.
    workspace.update(cx, |this, cx| this.toggle_thread_panel(cx));
    cx.run_until_parked();
    window.set(0);
    send(vec![report(5, 300)], cx);
    assert_eq!(window.take(), 0);
    workspace.update(cx, |this, cx| this.toggle_thread_panel(cx));
    assert_eq!(used(cx), Some(300));

    // An older page can have the compaction that the thread goes on from.
    cx.run_until_parked();
    window.set(0);
    let page = json!({
        "hasMoreHistory": false, "nextCursor": null,
        "items": [{
            "position": 0, "visibility": "local", "sourceThreadId": "a", "sourceItemId": "compacted",
            "item": {
                "id": "compacted", "threadId": "a", "runId": null, "nodeId": null, "ordinal": 1,
                "status": "completed", "type": "compaction", "afterTokenCount": 40,
                "completedAt": "2026-12-01T13:00:00Z",
            },
        }],
    });
    let page = Event::OlderPage {
        thread: id("a"),
        cursor: "older".into(),
        result: Ok(serde_json::from_value(page).unwrap()),
    };
    workspace.update(cx, |this, cx| {
        let main = this.stage.conversations.main.clone();
        main.update(cx, |view, cx| {
            use tern_conversation_view::older::Host as _;
            view.load_older(cx);
        });
    });
    send_all(vec![page], cx);
    assert_eq!(used(cx), Some(40));
    assert!(window.take() > 0);

    // Another connection sends the thread anew, and another thread has its own.
    workspace.update(cx, |this, cx| {
        let down = tern_backend::ConnectionStatus::Connecting;
        this.receive(&ServerKey(SERVER.into()), Event::Status(down), cx);
    });
    assert_eq!(used(cx), None);
    send(vec![snapshot, report(1, 500)], cx);
    assert_eq!(used(cx), Some(500));
    workspace.update(cx, |this, cx| this.select(Some(id("b")), cx));
    assert_eq!(used(cx), None);
}

/// `CommandFailed` is an event the state takes a part of, the wait for the answer
/// and what comes of it, and the window the rest, which is to say why.
#[test]
fn the_state_takes_its_part_of_an_event_and_the_window_what_is_left() {
    run("both_parts_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn both_parts_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let server = follow_channel(&workspace, cx);
    let (backend, mut sent) = Backend::record_dispatches();
    workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        this.select(Some(id("a")), cx);
        let origin = Origin::Sidebar;
        let thread = id("b");
        this.take(Input::RegenerateTitle { thread, origin }, cx);
        let threads = vec![id("a")];
        this.take(Input::Settle { threads, origin }, cx);
    });
    let mut sent = sent();
    sent.retain(|command| !matches!(command, Command::ThreadVisit { .. }));
    let [title, settle] = sent.try_into().expect("two commands go");
    let waits = |this: &Workspace, command: &Command| {
        let origin = this.state.awaited().origin_of(command.id());
        origin.is_some()
    };
    workspace.read_with(cx, |this, _| {
        assert!(waits(this, &title) && waits(this, &settle));
        assert!(this.state.asks_title(&id("b")));
    });
    let mut settled = thread("a");
    settled.settled_override = Some(SettledOverride::Settled);
    // One batch, as a server that is fast sends them.
    for event in [
        Event::CommandFailed(Refused::of(&title), "no".into()),
        updated(settled, 1),
        Event::CommandTaken(settle.id().clone(), 1),
    ] {
        assert!(server.send(Incoming::Backend(Box::new(event))).is_ok());
    }
    cx.run_until_parked();
    workspace.read_with(cx, |this, _| {
        assert!(!waits(this, &title) && !waits(this, &settle));
        assert!(!this.state.asks_title(&id("b")));
        // What is left of the refusal is the window's.
        assert_eq!(this.state.failure().unwrap().reason, "no");
        // What the settle's answer leads to is the state's.
        assert_eq!(this.state.selected(), Some(&id("b")));
    });
}

// The window is under update as an event comes in, and by its handle it would
// not have heard of this.
#[test]
fn what_an_event_says_over_the_window_shows() {
    run("said_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn said_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let server = follow_channel(&workspace, cx);
    let failed = DeviceEvent::PasteFailed("phone".into());
    assert!(server.send(Incoming::Device(failed)).is_ok());
    cx.run_until_parked();
    assert_eq!(cx.update(|window, cx| window.notifications(cx).len()), 1);
}
