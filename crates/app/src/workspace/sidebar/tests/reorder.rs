//! A card that is dragged to another place in its group.

use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use tern_backend::Event;
use tern_connections::servers::ServerKey;
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::{
    ProjectShell, SettledOverride, ShellStreamItem, ThreadLocation, ThreadShell,
};

use super::{draw, open_window, thread};
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER};

const THREADS: [&str; 3] = ["a", "b", "c"];

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The cards, from the top down.
fn cards(cx: &mut VisualTestContext) -> Vec<&'static str> {
    draw(cx);
    let drawn = ["sidebar-thread-a", "sidebar-thread-b", "sidebar-thread-c"];
    let drawn = drawn.iter().zip(THREADS);
    let mut drawn: Vec<_> = drawn
        .filter_map(|(card, thread)| Some((cx.debug_bounds(card)?.top(), thread)))
        .collect();
    drawn.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    drawn.into_iter().map(|(_, thread)| thread).collect()
}

/// Drags the card of `thread` over the upper half of the card of `beside`, or the lower.
fn drag(thread: &str, beside: &str, after: bool, cx: &mut VisualTestContext) {
    let bounds = |thread: &str, cx: &mut VisualTestContext| {
        let card: &'static str = format!("sidebar-thread-{thread}").leak();
        cx.debug_bounds(card).expect("the thread is listed")
    };
    let from = bounds(thread, cx).center();
    let over = bounds(beside, cx);
    let half = over.size.height / 4.;
    let over = point(from.x, over.center().y + if after { half } else { -half });
    let none = Modifiers::default();
    cx.simulate_mouse_move(from, None, none);
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    for at in [point(from.x, from.y + px(6.)), over] {
        cx.simulate_mouse_move(at, MouseButton::Left, none);
        draw(cx);
    }
}

/// Drops what is dragged onto the card of `beside`, where the pointer is.
fn drop_on(beside: &str, after: bool, cx: &mut VisualTestContext) {
    let card: &'static str = format!("sidebar-thread-{beside}").leak();
    let over = cx.debug_bounds(card).expect("the thread is listed");
    let half = over.size.height / 4.;
    let at = point(
        over.center().x,
        over.center().y + if after { half } else { -half },
    );
    cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::default());
    draw(cx);
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
}

fn receive(
    workspace: &Entity<Workspace>,
    sequence: u64,
    row: ThreadShell,
    cx: &mut VisualTestContext,
) {
    workspace.update(cx, |this, cx| {
        let item = ShellStreamItem::ThreadUpdated {
            sequence,
            location: ThreadLocation::Active,
            thread: Box::new(row),
        };
        this.receive(&ServerKey(SERVER.into()), Event::Shell(item), cx);
    });
    draw(cx);
}

#[test]
fn a_card_goes_before_or_after_the_one_it_is_dropped_on() {
    run("dropped_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dropped_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.threads = THREADS.map(thread).into(), cx);
    });
    receive(&workspace, 1, thread("a"), cx);
    assert_eq!(cards(cx), ["a", "b", "c"]);
    for (dragged, beside, after, expected) in [
        ("c", "a", false, ["c", "a", "b"]),
        ("c", "b", true, ["a", "b", "c"]),
        ("a", "b", true, ["b", "a", "c"]),
        ("c", "a", false, ["b", "c", "a"]),
    ] {
        drag(dragged, beside, after, cx);
        drop_on(beside, after, cx);
        assert_eq!(cards(cx), expected, "{dragged} beside {beside}");
    }
}

#[test]
fn a_card_that_left_its_group_as_it_was_dragged_changes_nothing() {
    run("left_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn left_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(
            |shell| {
                shell.threads = THREADS.map(thread).into();
                let other = ProjectShell {
                    id: ProjectId("other".into()),
                    workspace_root: "/other".into(),
                    ..shell.projects[0].clone()
                };
                shell.projects.push(other);
            },
            cx,
        );
    });
    receive(&workspace, 1, thread("a"), cx);
    let order = cards(cx);
    let settled = ThreadShell {
        settled_override: Some(SettledOverride::Settled),
        ..thread("c")
    };
    let moved = ThreadShell {
        project_id: ProjectId("other".into()),
        ..thread("c")
    };
    for (sequence, gone) in [(2, settled), (4, moved)] {
        drag("c", "a", false, cx);
        receive(&workspace, sequence, gone, cx);
        drop_on("a", false, cx);
        // It is back where it was.
        receive(&workspace, sequence + 1, thread("c"), cx);
        assert_eq!(cards(cx), order);
    }
}
