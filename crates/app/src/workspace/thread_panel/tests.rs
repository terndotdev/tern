//! The conversation under and beside the pinned card, the message rail in the
//! pane, what the panel has the server stream, and when its popover closes.

use std::time::Duration;

use gpui_kit::base::TextSelection;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Bounds, Context, Entity, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, Window, point, px, size,
};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, RecordedLive};
use tern_connections::servers::ServerKey;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_scheduled::testing::step_threads;
use tern_thread_panel::sections::Section;
use tern_ui::scroller::ScrollerState;

use crate::prefs;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, SERVER, answer, open_window, receive_workflows};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

/// `count` answers of thirty paragraphs, each long enough to wrap.
fn answers(count: usize) -> Vec<String> {
    let paragraph = "A paragraph that wraps in a narrow column. ".repeat(6) + "\n\n";
    vec![paragraph.repeat(30); count]
}

/// A window on a thread that scrolls, and its list.
fn open_thread(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    Entity<ScrollerState>,
    &mut VisualTestContext,
) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1300.), px(900.)));
    let scroller = workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId("a".into())), cx);
        answer(this, "a", &answers(5), cx);
        this.stage.conversations.main.read(cx).scroller(cx).clone()
    });
    for _ in 0..3 {
        draw(cx);
    }
    (workspace, scroller, cx)
}

fn pin(workspace: &Entity<Workspace>, pinned: bool, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        this.set_thread_panel_open(true, cx);
        this.set_thread_panel_pinned(pinned, cx);
        assert_eq!(this.thread_panel_pinned_here(cx), pinned);
    });
    for _ in 0..3 {
        draw(cx);
    }
}

/// Where the scrollbar, the pane and the composer are.
fn places(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> [Bounds<Pixels>; 3] {
    let strip = cx.debug_bounds("scrollbar-strip").unwrap();
    let (pane, composer) = workspace.read_with(cx, |this, cx| {
        let composer = this
            .composer(crate::state::Pane::Main, cx)
            .read(cx)
            .bounds();
        (this.stage.conversations.area.get(), composer.get())
    });
    [strip, pane, composer]
}

fn wheel(at: Point<Pixels>, distance: f32, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(distance))),
        ..Default::default()
    });
    draw(cx);
}

fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut VisualTestContext) {
    let none = Modifiers::default();
    cx.simulate_mouse_move(from, None, none);
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    draw(cx);
}

#[test]
fn the_pinned_card_leaves_the_scrollbar_at_the_panes_edge() {
    run("the_scrollbar_at_the_edge_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn the_scrollbar_at_the_edge_in_scratch(cx: &mut TestAppContext) {
    let (workspace, scroller, cx) = open_thread(cx);
    let row_width = |cx: &mut VisualTestContext| scroller.read_with(cx, |s, _| s.row_width());
    let top = |cx: &mut VisualTestContext| {
        let top = scroller.read_with(cx, |state, _| state.logical_scroll_top());
        (top.item_ix, top.offset_in_item)
    };
    let [strip, pane, composer] = places(&workspace, cx);
    assert_eq!(strip.right(), pane.right());
    assert_eq!(row_width(cx), pane.size.width - px(48.));

    pin(&workspace, true, cx);
    let [beside_card, _, narrower] = places(&workspace, cx);
    assert_eq!(beside_card, strip);
    // The rows and the composer keep clear of the card and share a column.
    assert_eq!(row_width(cx), pane.size.width - px(312. + 48.));
    assert_eq!(narrower.center().x, composer.center().x - px(156.));

    // The card takes the pointer, on its header and at its right end, which
    // the track goes on under.
    let before = top(cx);
    let header = pane.top_right() + point(px(-200.), px(30.));
    let end = point(strip.left() + px(2.), header.y);
    for at in [header, end] {
        wheel(at, 200., cx);
        drag(at, at + point(px(-40.), px(20.)), cx);
        assert_eq!(top(cx), before, "at {at:?}");
        assert_eq!(cx.update(TextSelection::selected_text), "");
    }
    // The text beside it is selected as ever.
    let text = pane.origin + point(px(200.), px(200.));
    drag(text, text + point(px(200.), px(0.)), cx);
    assert_ne!(cx.update(TextSelection::selected_text), "");
    // The gap scrolls the conversation, by the wheel and by the thumb, which
    // is at the bottom of the track.
    wheel(point(strip.right() - px(6.), header.y), 200., cx);
    assert_ne!(top(cx), before);
    scroller.update(cx, |state, cx| state.scroll_to_end(cx));
    draw(cx);
    let thumb = strip.bottom_right() - point(px(6.), px(20.));
    drag(thumb, thumb - point(px(0.), px(300.)), cx);
    assert!(top(cx).0 < before.0);

    pin(&workspace, false, cx);
    assert_eq!(places(&workspace, cx), [strip, pane, composer]);
    assert_eq!(row_width(cx), pane.size.width - px(48.));
}

#[test]
fn pinning_the_card_keeps_the_readers_place() {
    run("the_readers_place_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn the_readers_place_in_scratch(cx: &mut TestAppContext) {
    let (workspace, scroller, cx) = open_thread(cx);
    // How far into its row the reader is, and which row.
    let place = |cx: &mut VisualTestContext| {
        scroller.read_with(cx, |state, _| {
            let top = state.logical_scroll_top();
            let height = state.item_bounds(top.item_ix).unwrap().size.height;
            (top.item_ix, top.offset_in_item / height)
        })
    };
    // More of the thread comes in the frame that draws the card or takes it.
    let grow = |count, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| answer(this, "a", &answers(count), cx));
    };
    // At the end, the newest row stays in view.
    for (pinned, count) in [(true, 6), (false, 7)] {
        grow(count, cx);
        pin(&workspace, pinned, cx);
        scroller.read_with(cx, |state, _| {
            assert!(state.is_following_tail());
            assert_eq!(state.item_count(), count);
            let last = state.item_bounds(count - 1).unwrap();
            assert_eq!(last.bottom(), state.viewport().bottom());
        });
    }
    // In the middle of a long answer, the same part of it does.
    scroller.update(cx, |state, cx| {
        state.scroll_to_item(2, cx);
        state.scroll_by(px(700.), cx);
    });
    draw(cx);
    let before = place(cx);
    for (pinned, count) in [(true, 8), (false, 9)] {
        grow(count, cx);
        pin(&workspace, pinned, cx);
        let (row, part) = place(cx);
        assert_eq!(row, before.0);
        assert!((part - before.1).abs() < 0.01, "{part} from {}", before.1);
        assert!(!scroller.read_with(cx, |state, _| state.is_following_tail()));
    }
}

/// Opens the thread `id` with `count` questions.
fn ask(workspace: &Entity<Workspace>, id: &str, count: usize, cx: &mut VisualTestContext) {
    let items: Vec<_> = (0..count)
        .map(|position| {
            let question = format!("{id}-question-{position}");
            json!({
                "position": position, "visibility": "local",
                "sourceThreadId": id, "sourceItemId": question,
                "item": {
                    "id": question, "threadId": id, "ordinal": position,
                    "status": "completed", "type": "user_message",
                    "messageId": question, "inputIntent": "turn_start",
                    "text": "A question"
                }
            })
        })
        .collect();
    let snapshot = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": id },
            "runs": [], "messages": [], "attempts": [],
            "runtimeRequests": [], "turnItems": [], "visibleTurnItems": items
        }
    }))
    .unwrap();
    workspace.update(cx, |this, cx| {
        this.select(Some(ThreadId(id.into())), cx);
        let thread = Event::Thread(ThreadId(id.into()), snapshot);
        this.receive(&ServerKey(SERVER.into()), thread, cx);
    });
    for _ in 0..3 {
        draw(cx);
    }
}

#[test]
fn the_message_rail_stays_in_the_middle_of_the_pane() {
    run("the_middle_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn the_middle_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let resize = |width: f32, height: f32, cx: &mut VisualTestContext| {
        cx.simulate_resize(size(px(width), px(height)));
        for _ in 0..3 {
            draw(cx);
        }
    };
    // The top bar and the composer are of the pane too, which goes from the
    // window's top to its bottom.
    let assert_middle = |height: f32, cx: &mut VisualTestContext| {
        let marks = cx.debug_bounds("rail-marks").unwrap();
        assert_eq!(marks.center().y, px(height / 2.));
        let [_, pane, composer] = places(&workspace, cx);
        // With room for the buttons, the marks end below the top bar and
        // before the window's bottom, and before the text and the composer.
        assert!(marks.top() - px(24.) >= pane.top());
        assert!(marks.bottom() + px(24.) <= px(height));
        assert!(marks.left() > pane.left() && marks.right() <= composer.left());
        marks.size.height
    };
    resize(1300., 900., cx);
    for (count, long) in [(10, 80.), (30, 240.), (80, 640.), (200, 664.)] {
        ask(&workspace, "a", count, cx);
        assert_eq!(assert_middle(900., cx), px(long));
    }
    ask(&workspace, "a", 80, cx);

    // The composer grows with what is typed.
    let composer = places(&workspace, cx)[2];
    cx.update(|window, cx| {
        let view = workspace.read(cx).stage.conversations.main.clone();
        view.update(cx, |view, cx| view.focus_composer(window, cx));
    });
    for _ in 0..6 {
        cx.simulate_keystrokes("a shift-enter");
    }
    draw(cx);
    let grown = places(&workspace, cx)[2];
    assert!(grown.size.height > composer.size.height + px(60.));
    assert_eq!(assert_middle(900., cx), px(640.));

    pin(&workspace, true, cx);
    assert_middle(900., cx);
    // A narrow and low window has the marks in the room beside the text.
    for (width, height) in [(700., 900.), (700., 420.)] {
        resize(width, height, cx);
        assert_middle(height, cx);
    }

    // The bar over a workflow step's thread counts for the pane as well.
    resize(1300., 900., cx);
    workspace.update(cx, |this, cx| {
        let steps = step_threads(Timestamp::now());
        this.change_shell(|shell| shell.threads.extend(steps), cx);
        receive_workflows(this, &ServerKey(SERVER.into()), cx);
    });
    ask(&workspace, "run-2-first-answer", 30, cx);
    assert!(cx.debug_bounds("step-bar").is_some());
    assert_middle(900., cx);
}

/// Has the server at [`SERVER`] go through a connection, as far as what it streams on it:
/// that can be asked for once its config came.
fn connect(workspace: &Entity<Workspace>, live: &mut RecordedLive, cx: &mut VisualTestContext) {
    let server = ServerKey(SERVER.into());
    let config = serde_json::from_value(json!({ "providers": [] })).unwrap();
    live.disconnect();
    workspace.update(cx, |this, cx| {
        for status in [
            ConnectionStatus::Disconnected("gone".into()),
            ConnectionStatus::Connecting,
            ConnectionStatus::Connected,
        ] {
            this.receive(&server, Event::Status(status), cx);
        }
    });
    draw(cx);
    assert_eq!(live.asked(), 0, "there is nothing to ask it on yet");
    live.connect();
    workspace.update(cx, |this, cx| {
        this.receive(&server, Event::Config(config), cx)
    });
    draw(cx);
}

#[test]
fn what_a_thread_uses_is_streamed_while_the_panel_shows_it() {
    run("resources_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn resources_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (backend, mut live) = Backend::record_live();
    let select = |this: &mut Workspace, thread: &str, cx: &mut Context<_>| {
        this.select(Some(ThreadId(thread.into())), cx);
    };
    let shows = |on: bool, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            prefs::update_thread_sections(cx, |sections| {
                sections.set_visible(Section::Resources, on)
            });
        });
        draw(cx);
    };
    shows(true, cx);
    workspace.update(cx, |this, cx| {
        this.answer_by(backend);
        select(this, "a", cx);
    });
    connect(&workspace, &mut live, cx);
    // How short the computer runs is asked for whatever shows.
    assert_eq!(live.asked(), 1);
    workspace.update(cx, |this, cx| this.set_thread_panel_open(true, cx));
    draw(cx);
    assert_eq!(live.asked(), 1);

    // One that is only passed through is not asked for, and one that the window comes back
    // to within an update goes on.
    workspace.update(cx, |this, cx| {
        select(this, "b", cx);
        select(this, "a", cx);
    });
    draw(cx);
    assert_eq!(live.asked(), 0);
    workspace.update(cx, |this, cx| {
        this.select(None, cx);
        select(this, "b", cx);
    });
    draw(cx);
    assert_eq!(live.asked(), 1);

    // It ends with what shows it, and starts again with that.
    let project = ProjectId("project".into());
    workspace.update(cx, |this, cx| this.new_thread(project, cx));
    draw(cx);
    assert_eq!(live.asked(), 0);
    workspace.update(cx, |this, cx| select(this, "b", cx));
    draw(cx);
    assert_eq!(live.asked(), 1);
    for (hides, shows_again) in [
        (
            (|this, window, cx| this.open_settings(window, cx)) as Act,
            (|this, window, cx| this.close_settings(window, cx)) as Act,
        ),
        (
            |this, _, cx| this.set_thread_panel_open(false, cx),
            |this, _, cx| this.set_thread_panel_open(true, cx),
        ),
    ] {
        for (act, expected) in [(hides, 0), (shows_again, 1)] {
            cx.update(|window, cx| workspace.update(cx, |this, cx| act(this, window, cx)));
            draw(cx);
            assert_eq!(live.asked(), expected);
        }
    }
    shows(false, cx);
    assert_eq!(live.asked(), 0);
    shows(true, cx);
    assert_eq!(live.asked(), 1);

    // Another connection knows of neither.
    connect(&workspace, &mut live, cx);
    assert_eq!(live.asked(), 2);
}

type Act = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

#[test]
fn the_popover_closes_a_moment_after_the_pointer_left_it() {
    run("popover_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn popover_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _, cx) = open_thread(cx);
    cx.update(|window, _| window.activate_window());
    let open =
        |cx: &VisualTestContext| workspace.read_with(cx, |this, _| this.thread_panel_shows());
    let to = |at: Point<Pixels>, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
    };
    let wait = |millis: u64, cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(millis));
        draw(cx);
    };
    let away = point(px(400.), px(600.));
    workspace.update(cx, |this, cx| this.toggle_thread_panel(cx));
    draw(cx);
    let pin = cx.update(|window, _| window.find("thread-panel-pin").bounds());
    let inside = pin.center();

    to(inside, cx);
    to(away, cx);
    wait(60, cx);
    to(inside, cx);
    wait(500, cx);
    assert!(open(cx), "the pointer came back in time");
    to(away, cx);
    wait(60, cx);
    assert!(open(cx));
    wait(60, cx);
    assert!(!open(cx));

    // It does so too once the user works in another window.
    workspace.update(cx, |this, cx| this.toggle_thread_panel(cx));
    draw(cx);
    cx.deactivate_window();
    wait(60, cx);
    assert!(open(cx));
    wait(60, cx);
    assert!(!open(cx));
    cx.update(|window, _| window.activate_window());
    draw(cx);

    // One that was opened again meanwhile has all of its time, and a pinned one stays.
    for pinned in [false, true] {
        workspace.update(cx, |this, cx| this.set_thread_panel_open(true, cx));
        draw(cx);
        to(inside, cx);
        to(away, cx);
        wait(60, cx);
        workspace.update(cx, |this, cx| {
            if pinned {
                this.set_thread_panel_pinned(true, cx);
            } else {
                this.toggle_thread_panel(cx);
                this.toggle_thread_panel(cx);
            }
        });
        draw(cx);
        wait(60, cx);
        assert!(open(cx), "pinned: {pinned}");
    }
}
