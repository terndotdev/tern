//! Which server what a menu and its dialogs ask for goes to.

use tern_protocol::command::Command;
use tern_sidebar::menus::ThreadAction;
use tern_sidebar_view::menus::Ask;

use super::*;

const AWAY: &str = "wss://away.invalid";

fn here() -> ServerKey {
    ServerKey(SERVER.into())
}

fn away() -> ServerKey {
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

fn titles(sent: &mut Sent) -> Vec<String> {
    let commands = sent().into_iter().filter_map(|command| match command {
        Command::ThreadRename { title, .. } => Some(title),
        _ => None,
    });
    commands.collect()
}

#[test]
fn a_title_goes_to_the_server_on_screen() {
    run("servers::renamed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn renamed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, [mut to_here, mut to_away], cx) = open_both(cx);
    act(&workspace, ThreadAction::Rename, cx);
    workspace.update(cx, |this, cx| this.switch_to(&away(), cx));
    draw(cx);
    cx.simulate_input("Another");
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(titles(&mut to_here), [""; 0]);
    assert_eq!(titles(&mut to_away), ["Another"]);
}
