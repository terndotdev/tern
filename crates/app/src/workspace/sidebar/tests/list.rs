//! What the sidebar draws again as something that its list goes by changes, and where the
//! list is scrolled to then.

use std::time::Duration;

use gpui_kit::{Entity, Pixels, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext};
use gpui_kit::{point, px, size};
use jiff::Timestamp;
use serde_json::{Value, json};
use tern_backend::{Backend, ConnectionStatus, Event};
use tern_connections::servers::ServerKey;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation, ThreadShell};
use tern_sidebar::Shelf;
use tern_sidebar::row_layout::{Item, Line};
use tern_sidebar::settings::{Grouping, ThreadSort};
use tern_sidebar_view::prefs::update_sidebar;

use super::{draw, open_window, thread};
use crate::prefs;
use crate::state::SidebarChange;
use crate::workspace::test_support::{self, SERVER};
use crate::workspace::{Context, Workspace};

const AWAY: &str = "wss://away.invalid";
const THREADS: [&str; 8] = ["a", "b", "c", "done", "later", "pin", "work", "z"];

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn here() -> ServerKey {
    ServerKey(SERVER.into())
}

/// Where the card of `thread` is, while it is drawn.
fn card(thread: &str, cx: &mut VisualTestContext) -> Option<(Pixels, Pixels)> {
    let name: &'static str = format!("sidebar-thread-{thread}").leak();
    let bounds = cx.debug_bounds(name)?;
    Some((bounds.top(), bounds.size.height))
}

/// The cards that are drawn, from the top down.
fn cards(cx: &mut VisualTestContext) -> Vec<&'static str> {
    draw(cx);
    let drawn = THREADS.map(|thread| (card(thread, cx), thread));
    let mut drawn: Vec<_> = drawn
        .into_iter()
        .filter_map(|(at, thread)| Some((at?.0, thread)))
        .collect();
    drawn.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    drawn.into_iter().map(|(_, thread)| thread).collect()
}

/// What the server on screen sends of a thread that is there or comes.
fn row(sequence: u64, thread: ThreadShell) -> Event {
    Event::Shell(ShellStreamItem::ThreadUpdated {
        sequence,
        location: ThreadLocation::Active,
        thread: Box::new(thread),
    })
}

fn with(id: &str, change: impl FnOnce(&mut ThreadShell)) -> ThreadShell {
    let mut thread = thread(id);
    change(&mut thread);
    thread
}

fn project(sequence: u64, folder: &str, repository: Value) -> Event {
    let project = json!({
        "id": "project", "title": "Project", "workspaceRoot": folder,
        "repositoryIdentity": repository,
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
    });
    Event::Shell(ShellStreamItem::ProjectUpdated {
        sequence,
        project: Box::new(serde_json::from_value(project).unwrap()),
    })
}

/// Does `act` in one update of the window, and gives the cards that are drawn then.
fn after(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    act: impl FnOnce(&mut Workspace, &mut Context<Workspace>),
) -> Vec<&'static str> {
    workspace.update(cx, act);
    cards(cx)
}

#[test]
fn the_list_follows_all_it_goes_by() {
    run("followed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn followed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1000.), px(1400.)));
    assert_eq!(cards(cx), ["a", "b"]);
    let receive = |event| {
        move |this: &mut Workspace, cx: &mut Context<Workspace>| {
            this.receive(&here(), event, cx);
        }
    };
    let sidebar = |change| {
        move |this: &mut Workspace, cx: &mut Context<Workspace>| {
            this.change_sidebar(change, cx);
        }
    };

    // The rows.
    let newer = |thread: &mut ThreadShell| {
        thread.latest_user_authored_message_at = Some("2026-12-02T12:00:00Z".into());
    };
    let working = |thread: &mut ThreadShell| {
        thread.status = tern_protocol::shell::ShellThreadStatus::Running;
    };
    let pinned = |thread: &mut ThreadShell| {
        thread.pinned_at = Some("2026-12-01T12:00:00Z".into());
    };
    let settled = |thread: &mut ThreadShell| {
        thread.settled_override = Some(tern_protocol::shell::SettledOverride::Settled);
    };
    let snoozed = |thread: &mut ThreadShell| {
        thread.snoozed_until = Some("9999-12-31T23:59:59.999Z".into());
    };
    let rows = ["work", "pin", "c", "a", "b"];
    for (sequence, thread, expected) in [
        (1, with("c", |_| {}), &["a", "b", "c"][..]),
        (2, with("c", newer), &["c", "a", "b"]),
        (3, with("work", working), &["work", "c", "a", "b"]),
        (4, with("pin", pinned), &rows),
        (5, with("done", settled), &rows),
        (6, with("later", snoozed), &rows),
    ] {
        let shown = after(&workspace, cx, receive(row(sequence, thread)));
        assert_eq!(shown, expected, "{sequence}");
    }
    // One that came late changes nothing.
    let late = row(2, with("a", newer));
    assert_eq!(after(&workspace, cx, receive(late)), rows);

    // The shelves, a search and a folded group.
    let all = ["work", "pin", "c", "a", "b", "later", "done"];
    let opened = after(
        &workspace,
        cx,
        sidebar(SidebarChange::ToggleShelf(Shelf::Snoozed)),
    );
    assert_eq!(opened, all[..6]);
    let opened = after(
        &workspace,
        cx,
        sidebar(SidebarChange::ToggleShelf(Shelf::Settled)),
    );
    assert_eq!(opened, all);
    let fold = |_: &mut Workspace, cx: &mut Context<Workspace>| {
        prefs::toggle_group("folder:/project", cx);
    };
    assert_eq!(
        after(&workspace, cx, fold),
        ["work", "pin", "later", "done"]
    );
    assert_eq!(after(&workspace, cx, fold), all);

    // The settings of the list.
    let sort = |_: &mut Workspace, cx: &mut Context<Workspace>| {
        update_sidebar(cx, |sidebar| sidebar.thread_sort = ThreadSort::CreatedAt);
    };
    let by_age = ["work", "pin", "a", "b", "c", "later", "done"];
    assert_eq!(after(&workspace, cx, sort), by_age);
    let shelf = |_: &mut Workspace, cx: &mut Context<Workspace>| {
        update_sidebar(cx, |sidebar| sidebar.working_shelf = false);
    };
    let no_shelf = ["pin", "a", "b", "c", "work", "later", "done"];
    assert_eq!(after(&workspace, cx, shelf), no_shelf);
    let own = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        let listing = this.state.sidebar_listing(Timestamp::now());
        let id = |id: &str| tern_protocol::ids::ThreadId(id.into());
        update_sidebar(cx, |sidebar| {
            let (c, a) = (id("c"), id("a"));
            assert!(sidebar.move_thread(SERVER, &listing, "folder:/project", &c, &a, false));
        });
    };
    let by_hand = ["pin", "c", "a", "b", "work", "later", "done"];
    assert_eq!(after(&workspace, cx, own), by_hand);

    // The project's repository has its group go by another key, which has no such order.
    let moved = project(7, "/project", json!({ "canonicalKey": "github.com/o/r" }));
    assert_eq!(after(&workspace, cx, receive(moved)), no_shelf);
    let apart = |_: &mut Workspace, cx: &mut Context<Workspace>| {
        update_sidebar(cx, |sidebar| sidebar.grouping = Grouping::Separate);
    };
    assert_eq!(after(&workspace, cx, apart), by_hand);
}

#[test]
fn the_list_follows_each_server_and_how_tall_its_cards_are() {
    run("servers_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn servers_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1000.), px(1400.)));
    let away = || ServerKey(AWAY.into());
    cards(cx);
    let top = card("a", cx).unwrap().0;
    let shown = after(&workspace, cx, |this, cx| {
        let mut shell = this.shell().clone();
        shell.threads = vec![thread("z")];
        let (backend, _) = Backend::record_requests();
        this.add_server(&away(), backend, shell, cx);
        this.receive(&away(), Event::Status(ConnectionStatus::Connected), cx);
    });
    assert_eq!(shown, ["a", "b", "z"]);
    // Each has its name over its threads, and one that is down says so below it.
    let named = card("a", cx).unwrap().0;
    assert!(named > top);
    let below = card("z", cx).unwrap().0;
    after(&workspace, cx, |this, cx| {
        let down = ConnectionStatus::Disconnected("gone".into());
        this.receive(&away(), Event::Status(down), cx);
    });
    let note = card("z", cx).unwrap().0 - below;
    assert!(note > px(0.));
    after(&workspace, cx, |this, cx| {
        this.receive(&away(), Event::Status(ConnectionStatus::Connected), cx);
    });
    assert_eq!(card("z", cx).unwrap().0, below);

    // A branch takes a line of its own, in this layout.
    after(&workspace, cx, |_, cx| {
        update_sidebar(cx, |sidebar| {
            sidebar
                .row_layout
                .move_item(Item::Environment, Line::Hidden);
            sidebar.row_layout.move_item(Item::Branch, Line::Bottom);
        });
    });
    let plain = card("z", cx).unwrap().1;
    after(&workspace, cx, |this, cx| {
        let branch = with("z", |thread| thread.branch = Some("topic".into()));
        this.receive(&away(), row(1, branch), cx);
    });
    assert!(card("z", cx).unwrap().1 > plain);

    let gone = after(&workspace, cx, |this, cx| this.drop_server(&away(), cx));
    assert_eq!(gone, ["a", "b"]);
    assert_eq!(card("a", cx).unwrap().0, top);
}

#[test]
fn rows_that_come_above_leave_what_is_read_in_place_and_the_top_at_the_top() {
    run("scrolled_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn scrolled_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1000.), px(500.)));
    after(&workspace, cx, |this, cx| {
        let many = (0..30).map(|nth| thread(&format!("m{nth:02}"))).collect();
        this.change_shell(|shell| shell.threads = many, cx);
        this.receive(&here(), row(0, thread("m00")), cx);
    });
    let top = card("m00", cx).unwrap().0;
    let newest = |id: &str, hour: u8| {
        with(id, |thread| {
            thread.latest_user_authored_message_at = Some(format!("2026-12-02T{hour:02}:00:00Z"));
        })
    };
    after(&workspace, cx, |this, cx| {
        this.receive(&here(), row(1, newest("a", 1)), cx);
    });
    assert_eq!(card("a", cx).unwrap().0, top);

    let scroll = |by: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(300.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(by))),
            ..Default::default()
        });
        draw(cx);
    };
    // A little down, still within the first row, is no longer the top.
    scroll(-10., cx);
    assert_eq!(card("a", cx).unwrap().0, top - px(10.));
    after(&workspace, cx, |this, cx| {
        let pinned = with("pin", |thread| {
            thread.pinned_at = Some("2026-12-02T00:00:00Z".into());
        });
        this.receive(&here(), row(2, pinned), cx);
    });
    assert_eq!(card("a", cx).unwrap().0, top - px(10.));

    scroll(-390., cx);
    let read = (0..30).map(|nth| format!("m{nth:02}"));
    let read = read.filter_map(|id| Some((card(&id, cx)?.0, id)));
    let (at, read) = read.into_iter().find(|(at, _)| *at > px(200.)).unwrap();
    after(&workspace, cx, |this, cx| {
        this.receive(&here(), row(3, newest("b", 2)), cx);
    });
    assert_eq!(card(&read, cx).unwrap().0, at);
}

#[test]
fn only_the_cards_in_sight_are_drawn_however_many_there_are() {
    run("many_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn many_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1000.), px(500.)));
    let scroll = |by: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollEvent {
            position: point(px(100.), px(300.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(by))),
            ..Default::default()
        });
    };
    let drawn = [60, 1000].map(|count| {
        let ids = || (0..count).map(|nth| format!("m{nth:04}"));
        let drawn = |cx: &mut VisualTestContext| {
            draw(cx);
            let cards = ids().filter(|id| card(id, cx).is_some());
            cards.collect::<Vec<_>>()
        };
        workspace.update(cx, |this, cx| {
            let many = ids().map(|id| thread(&id)).collect();
            this.change_shell(|shell| shell.threads = many, cx);
            this.receive(&here(), row(0, thread("m0000")), cx);
        });
        let top = drawn(cx);
        scroll(-1500., cx);
        let below = drawn(cx);
        assert!(!below.contains(&top[0]));
        scroll(1500., cx);
        [top.len(), below.len()]
    });
    let [[top, below], with_more] = drawn;
    assert_eq!([top, below], with_more);
    // As many as the window is high, with 200 pixels above and below.
    assert!(
        (1..=25).contains(&top) && (1..=25).contains(&below),
        "{drawn:?}"
    );
}

#[test]
fn a_snooze_that_is_over_ends_in_the_list_with_the_next_news() {
    run("woken_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn woken_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let second = |now: Timestamp| now.as_second().rem_euclid(60);
    // The list looks at it as the minute passes too, which is not to happen in here.
    while second(Timestamp::now()) > 45 {
        std::thread::sleep(Duration::from_millis(100));
    }
    let until = Timestamp::now() + Duration::from_secs(2);
    let snoozed = with("a", |thread| thread.snoozed_until = Some(until.to_string()));
    let shown = after(&workspace, cx, |this, cx| {
        this.receive(&here(), row(1, snoozed), cx);
    });
    assert_eq!(shown, ["b"]);
    while Timestamp::now() <= until {
        std::thread::sleep(Duration::from_millis(10));
    }
    // Drawing alone does not look at it.
    assert_eq!(after(&workspace, cx, |_, cx| cx.notify()), ["b"]);
    let shown = after(&workspace, cx, |this, cx| {
        this.receive(&here(), row(0, thread("b")), cx);
    });
    assert_eq!(shown, ["a", "b"]);
}
