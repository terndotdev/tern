//! A thread's title can be asked for again once the last request ended,
//! however it did. What the actions on the thread on screen do is in
//! `leaving`, and what their notice says in `undo`. What becomes of what the user
//! typed is in `typing`.

use gpui_kit::{Context, TestAppContext};
use jiff::Timestamp;
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_core::command::{Refused, rename_thread};
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, ThreadId};
use tern_protocol::shell::{ShellStreamItem, ThreadLocation, ThreadShell, TitleRegeneration};
use tern_sidebar::awaited::Origin;

use crate::state::{Ask, Input, Pane, TalkFailure};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window};

mod leaving;
mod moving;
mod typing;
mod undo;

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn receive(this: &mut Workspace, event: Event, cx: &mut Context<Workspace>) {
    this.receive(&ServerKey(SERVER.into()), event, cx);
}

/// Has the server send the thread `a` as `change` leaves it, as the shell's
/// change with `sequence`.
fn update(
    this: &mut Workspace,
    sequence: u64,
    change: impl FnOnce(&mut ThreadShell),
    cx: &mut Context<Workspace>,
) {
    let mut thread = test_support::thread("a");
    change(&mut thread);
    let item = ShellStreamItem::ThreadUpdated {
        sequence,
        location: ThreadLocation::Active,
        thread: Box::new(thread),
    };
    receive(this, Event::Shell(item), cx);
}

fn names(request: &CommandId) -> Option<TitleRegeneration> {
    Some(TitleRegeneration {
        request_id: request.clone(),
    })
}

/// Whether the menu of the thread `a` offers a new title.
fn offers(this: &Workspace) -> bool {
    let server = this.servers().active_key().unwrap();
    let a = ThreadId("a".into());
    let menu = this.state.thread_menu(server, &a, Timestamp::now());
    !menu.unwrap().regenerating
}

/// Whether the window says anything, in the footer or as a notice.
fn says(this: &Workspace) -> bool {
    this.state.failure().is_some() || this.state.notice().is_some()
}

/// Asks for a new title for the thread `a`, and gives the command that went.
fn ask(
    this: &mut Workspace,
    sent: &mut impl FnMut() -> Vec<Command>,
    cx: &mut Context<Workspace>,
) -> (CommandId, Command) {
    assert!(offers(this));
    let click = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        let (thread, origin) = (ThreadId("a".into()), Origin::Sidebar);
        this.take(Input::RegenerateTitle { thread, origin }, cx);
    };
    click(this, cx);
    assert!(!offers(this));
    // A second click does not ask twice.
    click(this, cx);
    let [command] = sent().try_into().expect("one request goes");
    let Command::ThreadRegenerateTitle { command_id, .. } = &command else {
        panic!("expected a title request, got {command:?}");
    };
    (command_id.clone(), command)
}

#[test]
fn a_refused_title_request_can_be_made_again() {
    run("refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut sent) = Backend::record_dispatches();
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            let (request, command) = ask(this, &mut sent, cx);

            let rename = rename_thread(ThreadId("a".into()), "a", "Mine").unwrap();
            let refused = Refused::of(&rename);
            receive(this, Event::CommandFailed(refused, "no".into()), cx);
            assert!(!offers(this), "another command was refused");
            this.forget_failure(cx);

            let refused = Refused::of(&command);
            receive(this, Event::CommandFailed(refused, "no".into()), cx);
            assert!(this.state.failure().is_some());
            assert!(offers(this));

            // The server took it all the same, and its answer was lost with
            // the connection.
            update(this, 1, |row| row.title_regeneration = names(&request), cx);
            assert!(!offers(this));
            update(this, 2, |row| row.title = "New".into(), cx);
            ask(this, &mut sent, cx);
        });
    });
}

#[test]
fn a_rename_that_replaces_a_title_request_ends_it_without_a_word() {
    run("renamed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn renamed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut sent) = Backend::record_dispatches();
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);

            let (request, _) = ask(this, &mut sent, cx);
            receive(this, Event::CommandTaken(request.clone(), 2), cx);
            update(this, 1, |row| row.title = "Before".into(), cx);
            assert!(!offers(this), "the row is from before the request");
            update(this, 2, |row| row.title_regeneration = names(&request), cx);
            assert!(!offers(this));
            update(this, 3, |row| row.title = "Mine".into(), cx);
            assert!(!says(this));

            // The rename's row comes before the answer, and none that names
            // the request, as when the server sends only the latest row.
            let (request, _) = ask(this, &mut sent, cx);
            update(this, 5, |row| row.title = "Mine again".into(), cx);
            assert!(!offers(this), "the server has not answered yet");
            receive(this, Event::CommandTaken(request, 4), cx);
            assert!(offers(this));
            assert!(!says(this));
        });
    });
}
