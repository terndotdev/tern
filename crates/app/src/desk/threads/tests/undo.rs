//! The undo notice names what was done, and not what the server refused
//! (#1782).

use std::time::Duration;

use gpui_kit::{Entity, VisualTestContext};
use tern_sidebar::command::{archive_thread, settle_thread};
use tern_sidebar::undo::{Action, NOTICE_FOR};

use super::*;

/// Sends `command` as a menu's item does.
fn act(workspace: &Entity<Workspace>, command: &Command, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.dispatch(command.clone(), cx));
}

fn refuse(workspace: &Entity<Workspace>, command: &Command, cx: &mut VisualTestContext) {
    let refused = Event::CommandFailed(Refused::of(command), "no".into());
    workspace.update(cx, |this, cx| receive(this, refused, cx));
}

fn notice(workspace: &Entity<Workspace>, cx: &VisualTestContext) -> Option<(Action, usize)> {
    workspace.read_with(cx, |this, _| this.state.undo_notice())
}

#[test]
fn a_refused_action_leaves_the_notice_as_it_was_before() {
    run("undo::refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let second = Duration::from_secs(1);
    let settles = ["a", "b"].map(|thread| settle_thread(ThreadId(thread.into())));
    for settle in &settles {
        act(&workspace, settle, cx);
    }
    assert_eq!(notice(&workspace, cx), Some((Action::Settled, 2)));
    refuse(&workspace, &settles[0], cx);
    assert_eq!(notice(&workspace, cx), Some((Action::Settled, 1)));
    assert!(workspace.read_with(cx, |this, _| this.state.failure().is_some()));

    // What a refused action had ended is back for the rest of its own time.
    cx.executor().advance_clock(second);
    let archive = archive_thread(ThreadId("b".into()));
    act(&workspace, &archive, cx);
    assert_eq!(notice(&workspace, cx), Some((Action::Archived, 1)));
    refuse(&workspace, &archive, cx);
    assert_eq!(notice(&workspace, cx), Some((Action::Settled, 1)));
    cx.executor().advance_clock(NOTICE_FOR - second * 2);
    assert_eq!(notice(&workspace, cx), Some((Action::Settled, 1)));
    cx.executor().advance_clock(second);
    assert_eq!(notice(&workspace, cx), None);
}
