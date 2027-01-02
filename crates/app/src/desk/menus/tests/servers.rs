//! Which server what a menu and its dialogs ask for goes to.

use gpui_kit::component::WindowExt as _;
use gpui_kit::{KeyUpEvent, Keystroke};
use tern_backend::Event;
use tern_core::command::{Attempt, Refused};
use tern_protocol::command::Command;
use tern_protocol::ids::ProjectId;
use tern_sidebar::menus::{Change, ProjectAction, ThreadAction};
use tern_sidebar_view::menus::Ask;

use super::*;
use crate::state::{Pane, TalkFailure};

const AWAY: &str = "wss://away.invalid";

pub(super) fn here() -> ServerKey {
    ServerKey(SERVER.into())
}

pub(super) fn away() -> ServerKey {
    ServerKey(AWAY.into())
}

/// What a server was sent since the last time.
type Sent = Box<dyn FnMut() -> Vec<Command>>;

/// A window on a server with another beside it, which lists the same, and what goes to each.
fn open_both(cx: &mut TestAppContext) -> (Entity<Workspace>, [Sent; 2], &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    let (first, to_here) = Backend::record_dispatches();
    let (second, to_away) = Backend::record_dispatches();
    workspace.update(cx, |this, cx| {
        this.answer_by(first);
        let shell = this.shell().clone();
        this.add_server(&away(), second, shell, cx);
    });
    (workspace, [Box::new(to_here), Box::new(to_away)], cx)
}

/// Asks for `action` in the menu of the thread `a` of the first server.
fn act(workspace: &Entity<Workspace>, action: ThreadAction, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let ask = Ask::Thread {
                server: here(),
                thread: ThreadId("a".into()),
                title: "a".into(),
                action,
            };
            this.answer_menu(ask, window, cx);
        });
    });
    draw(cx);
}

/// What the server of a menu was asked for, in short.
fn said(sent: &mut Sent) -> Vec<&'static str> {
    let commands = sent().into_iter().filter_map(|command| {
        Some(match command {
            Command::ThreadRename { title, .. } => {
                assert_eq!(title, "Another");
                "rename"
            }
            Command::ThreadPin { .. } => "pin",
            Command::ThreadPinReorder { .. } => "reorder",
            Command::ThreadSettle { .. } => "settle",
            Command::ThreadSnooze { .. } => "snooze",
            Command::ThreadArchive { .. } => "archive",
            Command::ThreadVisit { .. } => "visit",
            Command::ThreadRegenerateTitle { .. } => "title",
            Command::ThreadDelete { .. } => "delete",
            // What the window asks for by itself as it goes from one to the other.
            _ => return None,
        })
    });
    commands.collect()
}

/// What the sidebar's footer says failed.
pub(super) fn failure(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |this, _| Some(this.state.failure()?.reason.clone()))
}

pub(super) fn gone() -> String {
    tern_connections_view::text::text(Locale::English)
        .server_gone
        .into()
}

/// Every action that a server is sent for, and what it is sent.
fn actions() -> Vec<(ThreadAction, &'static str)> {
    vec![
        (ThreadAction::Change(Change::Pin), "pin"),
        (ThreadAction::MoveDown, "reorder"),
        (ThreadAction::Settle, "settle"),
        (
            ThreadAction::Change(Change::Snooze("2099-01-01T00:00:00Z".into())),
            "snooze",
        ),
        (ThreadAction::Change(Change::MarkRead), "visit"),
        (ThreadAction::RegenerateTitle, "title"),
        (ThreadAction::Change(Change::Archive), "archive"),
    ]
}

/// Goes on with the dialog that is open, as the user says yes.
fn confirm(typed: &str, cx: &mut VisualTestContext) {
    let asks = |cx: &mut VisualTestContext| cx.update(|window, cx| window.has_active_dialog(cx));
    assert!(asks(cx), "a dialog is open");
    cx.simulate_input(typed);
    // The key that opened it was let go.
    let keystroke = Keystroke::parse("enter").unwrap();
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert!(!asks(cx), "it closed");
}

#[test]
fn what_a_menu_asks_for_goes_to_the_server_it_was_opened_for() {
    run("servers::menus_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn menus_in_scratch(cx: &mut TestAppContext) {
    let (workspace, [mut to_here, mut to_away], cx) = open_both(cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(
            |shell| {
                for (nth, thread) in shell.threads.iter_mut().enumerate() {
                    thread.pinned_at = Some("2026-12-01T00:00:00.000Z".into());
                    thread.pin_order_key = Some(["b", "c"][nth % 2].into());
                }
            },
            cx,
        );
        this.switch_to(&away(), cx);
    });
    draw(cx);
    said(&mut to_away);
    for (action, sends) in actions() {
        act(&workspace, action, cx);
        assert_eq!(said(&mut to_here), [sends]);
        assert_eq!(said(&mut to_away), [""; 0], "{sends}");
    }
    let other = workspace.read_with(cx, |this, _| this.servers().active_key().cloned());
    assert_eq!(other, Some(away()), "the window stays where it is");
    act(&workspace, ThreadAction::ToggleMute, cx);
    cx.update(|_, cx| {
        assert!(mutes::is_muted(&format!("{SERVER}#a"), cx));
        assert!(!mutes::is_muted(&format!("{AWAY}#a"), cx));
    });
    assert_eq!(failure(&workspace, cx), None);

    // What is refused is said with the server's name.
    workspace.update(cx, |this, cx| {
        let refused = Refused {
            attempt: Attempt::Action,
            thread: Some(ThreadId("a".into())),
            fork: None,
            command: None,
        };
        let refused = Event::CommandFailed(refused, "no".into());
        this.receive(&here(), refused, cx);
        let failure = this.state.failure().unwrap();
        assert_eq!(failure.server, this.state.server_name(&here()));
    });
}

#[test]
fn what_a_dialog_asks_for_goes_to_the_server_it_was_opened_for() {
    run("servers::dialogs_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dialogs_in_scratch(cx: &mut TestAppContext) {
    let (workspace, [mut to_here, mut to_away], cx) = open_both(cx);
    for (action, typed, sends) in [
        (ThreadAction::Rename, "Another", "rename"),
        (ThreadAction::Delete, "", "delete"),
    ] {
        workspace.update(cx, |this, cx| this.switch_to(&here(), cx));
        act(&workspace, action, cx);
        workspace.update(cx, |this, cx| this.switch_to(&away(), cx));
        draw(cx);
        confirm(typed, cx);
        assert_eq!(said(&mut to_here), [sends]);
        assert_eq!(said(&mut to_away), [""; 0]);
    }
}

#[test]
fn a_moved_thread_goes_on_where_its_menu_was_opened() {
    run("servers::moved_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn moved_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open_both(cx);
    let to = |id: &str| ThreadAction::MoveToProject(ProjectId(id.into()));
    let active = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.servers().active_key().cloned())
    };
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.projects.push(project("other", "/other")), cx);
        this.switch_to(&away(), cx);
    });
    // The project went while the menu was open, or the thread did.
    act(&workspace, to("gone"), cx);
    assert_eq!(active(cx), Some(here()));
    let says = tern_listings_view::text::text(Locale::English).project_gone;
    assert_eq!(failure(&workspace, cx).as_deref(), Some(says));
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.threads.retain(|row| row.id.0 != "a"), cx);
        this.switch_to(&away(), cx);
    });
    act(&workspace, to("other"), cx);
    assert_eq!(active(cx), Some(here()));
    let says = tern_conversation_view::text::text(Locale::English).thread_link_not_found;
    assert_eq!(failure(&workspace, cx).as_deref(), Some(says));
}

#[test]
fn what_a_server_that_was_removed_cannot_do_is_said() {
    run("servers::gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn gone_in_scratch(cx: &mut TestAppContext) {
    let (workspace, [_, mut to_away], cx) = open_both(cx);
    let of_project = |action: ProjectAction, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                let ask = Ask::Project {
                    server: here(),
                    project: ProjectId("project".into()),
                    title: "Project".into(),
                    action,
                };
                this.answer_menu(ask, window, cx);
            });
        });
        draw(cx);
    };
    let says = |what: &str, cx: &mut VisualTestContext| {
        assert_eq!(failure(&workspace, cx), Some(gone()), "{what}");
        workspace.update(cx, |this, cx| this.dismiss_error(cx));
    };
    let shell = workspace.read_with(cx, |this, _| this.shell().clone());
    let goes = |cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            this.drop_server(&here(), cx);
            assert_eq!(this.servers().active_key(), Some(&away()));
        });
        draw(cx);
    };
    let back = |cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            let (backend, _) = Backend::record_dispatches();
            this.add_server(&here(), backend, shell.clone(), cx);
            this.switch_to(&here(), cx);
        });
        draw(cx);
    };
    // The dialogs were open as it went.
    for action in [ThreadAction::Rename, ThreadAction::Delete] {
        act(&workspace, action.clone(), cx);
        goes(cx);
        confirm("Another", cx);
        says(&format!("the dialog of a thread, {action:?}"), cx);
        back(cx);
    }
    for action in [ProjectAction::Rename, ProjectAction::Remove] {
        of_project(action, cx);
        goes(cx);
        confirm("Another", cx);
        says(&format!("the dialog of a project, {action:?}"), cx);
        back(cx);
    }
    // The folder that the user picks for a new project can come later too.
    goes(cx);
    workspace.update(cx, |this, cx| {
        this.add_project_in(here(), std::path::Path::new("/work/tern"), cx)
    });
    says("a folder", cx);

    for (action, sends) in actions() {
        act(&workspace, action, cx);
        says(sends, cx);
    }
    act(
        &workspace,
        ThreadAction::MoveToProject(ProjectId("other".into())),
        cx,
    );
    says("a move", cx);
    for action in [
        ProjectAction::NewThread,
        ProjectAction::NewThreadDefaults,
        ProjectAction::ChangeFolder,
    ] {
        of_project(action, cx);
        says(&format!("{action:?}"), cx);
    }
    assert_eq!(said(&mut to_away), [""; 0]);

    // With the sidebar put away, the conversation says it.
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("a".into())), cx);
        this.hide_sidebar(true, cx);
    });
    act(&workspace, ThreadAction::Settle, cx);
    assert_eq!(failure(&workspace, cx), None);
    let shown = workspace.read_with(cx, |this, _| this.talk_shown(Pane::Main).failure);
    assert_eq!(shown, Some(TalkFailure::Of(Attempt::Action, gone())));
}
