//! What the menus of the sidebar's rows list, in their order.

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    ElementId, Entity, Modifiers, MouseButton, Pixels, Point, SharedString, TestAppContext,
    VisualTestContext, point, px,
};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::Backend;
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_l10n::Locale;
use tern_notifications_view::mutes;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ProjectShell, SettledOverride, ThreadShell};
use tern_sidebar::Shelf;
use tern_sidebar_view::text::text;

use crate::state::{Click, SidebarChange};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, open_window, thread};

/// A server on this computer, whose folders open here.
const HERE: &str = "ws://127.0.0.1:3773";

/// What every thread's menu ends with.
const LAST: [&str; 6] = ["-", "Rename", "Regenerate Title", "Archive", "-", "Delete…"];

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The entries of the menu that opened last, each at its place in that: what is on with
/// `*` and what is off with `!`. The lines between its groups have no name.
fn entries(cx: &mut VisualTestContext) -> Vec<Option<String>> {
    let depth = |path: &[ElementId]| {
        let menu = ElementId::from("popup-menu");
        path.iter().filter(|part| **part == menu).count()
    };
    let found = cx.update(|window, _| {
        let found = (0..40usize).map(|at| {
            let items = window.find_all(at).into_iter();
            let items = items.filter(|item| depth(item.path()) > 0 && item.label().is_some());
            items.max_by_key(|item| depth(item.path()))
        });
        found.collect::<Vec<_>>()
    });
    let deepest = found.iter().flatten().map(|item| depth(item.path())).max();
    let entries = found.into_iter().map(|item| {
        let item = item.filter(|item| Some(depth(item.path())) == deepest)?;
        let mark = match (item.checked(), item.disabled()) {
            (Some(true), _) => "*",
            (_, Some(true)) => "!",
            _ => "",
        };
        Some(format!("{mark}{}", item.label()?))
    });
    let mut entries: Vec<_> = entries.collect();
    let last = entries.iter().rposition(Option::is_some);
    entries.truncate(last.expect("a menu is open") + 1);
    entries
}

/// The same with a line between two groups as `-`.
fn listed(cx: &mut VisualTestContext) -> Vec<String> {
    let entries = entries(cx).into_iter();
    entries
        .map(|entry| entry.unwrap_or_else(|| "-".into()))
        .collect()
}

/// Opens the menu of the row at `at` by a right click and gives what it lists.
fn open_at(at: Point<Pixels>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    draw(cx);
    listed(cx)
}

/// Opens the menu of `thread`.
fn open(thread: &str, cx: &mut VisualTestContext) -> Vec<String> {
    draw(cx);
    let row: &'static str = format!("sidebar-thread-{thread}").leak();
    let row = cx.debug_bounds(row).expect("the thread is listed");
    open_at(row.center(), cx)
}

/// Opens the menu of the project at `folder` of the server at `origin`.
fn open_project(origin: &str, folder: &str, cx: &mut VisualTestContext) -> Vec<String> {
    draw(cx);
    let button = ElementId::from(SharedString::from(format!(
        "new-thread-{origin}-folder:{folder}"
    )));
    let button = cx.update(|window, _| window.find(button).bounds());
    open_at(point(px(60.), button.center().y), cx)
}

/// Opens the menu under `entry` of the one that is open, gives what it lists and closes both.
fn open_under(entry: &str, cx: &mut VisualTestContext) -> Vec<String> {
    let mut at = entries(cx).into_iter();
    let at = at.position(|listed| listed.as_deref() == Some(entry));
    let at = at.unwrap_or_else(|| panic!("{entry} is listed"));
    cx.update(|window, cx| window.within("popup-menu").hover(at, cx));
    draw(cx);
    let listed = listed(cx);
    close(cx);
    listed
}

fn close(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.simulate_keystrokes("escape");
        draw(cx);
    }
}

/// Lists `threads`, with the folded shelves open.
fn show(workspace: &Entity<Workspace>, threads: Vec<ThreadShell>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.threads = threads, cx);
        for shelf in [Shelf::Snoozed, Shelf::Settled] {
            this.change_sidebar(SidebarChange::ToggleShelf(shelf), cx);
        }
        this.sidebar_epoch += 1;
        cx.notify();
    });
}

fn project(id: &str, folder: &str) -> ProjectShell {
    serde_json::from_value(json!({
        "id": id, "title": id, "workspaceRoot": folder,
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
    }))
    .unwrap()
}

/// A thread snoozed for good after an answer that was not read.
fn snoozed(id: &str) -> ThreadShell {
    ThreadShell {
        snoozed_until: Some("9999-12-31T23:59:59.000Z".into()),
        snoozed_at: Some("2026-12-01T00:00:00.000Z".into()),
        latest_run_completed_at: Some("2026-12-01T00:00:00.000Z".into()),
        last_visited_at: Some(Some("2026-11-01T00:00:00.000Z".into())),
        ..thread(id)
    }
}

/// Has the window work on a server on this computer alone, with what the other has.
fn go_here(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        let shell: Shell = this.shell().clone();
        let here = ServerKey(HERE.into());
        let (backend, _) = Backend::record_requests();
        this.add_server(&here, backend, shell, cx);
        this.switch_to(&here, cx);
        this.drop_server(&ServerKey(SERVER.into()), cx);
    });
}

/// The entries of a thread's menu, which begins with `first`.
fn with_last(first: &[&'static str], folder: &[&'static str]) -> Vec<&'static str> {
    let middle = ["Mute Notifications", "-", "Copy"];
    [first, &middle, folder, &LAST].concat()
}

#[test]
fn a_threads_menu_lists_what_can_be_done_with_it_now() {
    run("thread_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn thread_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let active = ["Settle", "Snooze", "Mark as unread"];
    let plain = with_last(&[&["Pin"][..], &active].concat(), &[]);
    assert_eq!(open("a", cx), plain);
    let copied = ["Title", "Thread Link", "Thread ID", "Folder Path"];
    assert_eq!(open_under("Copy", cx), copied);
    open("a", cx);
    // Which times there are goes by the time of day.
    let times = open_under("Snooze", cx);
    assert!(times.len() > 1, "{times:?}");
    assert_eq!(times.last().unwrap(), "Indefinitely");

    let pinned = |id: &str| ThreadShell {
        pinned_at: Some("2026-12-01T00:00:00.000Z".into()),
        pin_order_key: Some(id.into()),
        ..thread(id)
    };
    let settled = ThreadShell {
        settled_override: Some(SettledOverride::Settled),
        ..thread("done")
    };
    let threads = vec![
        pinned("a"),
        pinned("b"),
        pinned("c"),
        snoozed("later"),
        settled,
    ];
    show(&workspace, threads, cx);
    let pinned = |moves: &[&'static str]| with_last(&[moves, &active].concat(), &[]);
    for (id, menu) in [
        ("a", pinned(&["Unpin", "Move Down"])),
        ("b", pinned(&["Unpin", "Move Up", "Move Down"])),
        ("c", pinned(&["Unpin", "Move Up"])),
        (
            "later",
            with_last(&["Pin", "Settle", "Wake", "Mark as read"], &[]),
        ),
        (
            "done",
            with_last(&["Unsettle", "Snooze", "Mark as unread"], &[]),
        ),
    ] {
        assert_eq!(open(id, cx), menu, "{id}");
        close(cx);
    }
}

#[test]
fn on_this_computer_a_menu_shows_the_folder_and_the_projects_to_move_to() {
    run("here_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn here_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    go_here(&workspace, cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.projects.push(project("other", "/other")), cx);
        this.sidebar_epoch += 1;
        mutes::toggle(format!("{HERE}#a"), cx);
    });
    let reveal = text(Locale::English).reveal_in_finder;
    let moves = [
        "Pin",
        "Settle",
        "Snooze",
        "Move to Project",
        "Mark as unread",
    ];
    let mut menu = with_last(&moves, &[reveal]);
    menu[moves.len()] = "*Mute Notifications";
    assert_eq!(open("a", cx), menu);
    assert_eq!(open_under("Move to Project", cx), ["other"]);

    let menu = [
        "New thread",
        "New Thread Defaults…",
        "Rename",
        "Change Folder",
        "Grouping",
        "-",
        "Copy Path",
        reveal,
        "-",
        "Remove…",
    ];
    assert_eq!(open_project(HERE, "/project", cx), menu);
    let groupings = [
        "*Default (By repository)",
        "-",
        "By repository",
        "By repository path",
        "Keep separate",
    ];
    assert_eq!(open_under("Grouping", cx), groupings);
}

#[test]
fn a_picked_threads_menu_is_about_all_picked() {
    run("picked_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn picked_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    show(&workspace, vec![thread("a"), snoozed("later")], cx);
    workspace.update(cx, |this, cx| {
        for id in ["a", "later"] {
            let pick = SidebarChange::Clicked {
                thread: ThreadId(id.into()),
                click: Click::Pick,
                time: Timestamp::now(),
            };
            this.change_sidebar(pick, cx);
        }
        cx.notify();
    });
    let menu = [
        "2 threads selected",
        "Mark 1 as Read",
        "Settle 2",
        "Archive 2",
        "-",
        "Clear Selection",
    ];
    assert_eq!(open("a", cx), menu);
}
