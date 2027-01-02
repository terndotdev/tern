use std::ops::Range;
use std::sync::{Arc, Mutex};

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::{
    App, AppContext as _, Bounds, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, VisualTestContext, Window, div,
    point, px, size,
};
use serde_json::{Value, json};
use tern_conversation::timeline::Need;
use tern_core::Unique;
use tern_protocol::ids::{MessageId, ThreadId};
use tern_protocol::thread::{ProjectedTurnItem, ThreadHistoryPage};
use tern_ui::Sends;
use tern_ui::scroller::{Scroller, ScrollerState};

use super::rail::{GRACE, REST};
use super::{Ask, Conversation, Fetch, Look, Setup};
use crate::find::Find;
use crate::testing;

mod gestures;
mod pointing;

/// Rows at most this wide.
const LOOK: Look = Look {
    width: Some(px(600.)),
    ..testing::LOOK
};

/// A view that draws just the rail of a conversation, and keeps what that asked
/// of the server.
struct View {
    conversation: Entity<Conversation>,
    asked: Arc<Mutex<Vec<String>>>,
    /// How tall each row is, to draw the list of them under the rail.
    rows: Option<Pixels>,
    /// The rows clicked.
    clicked: Vec<usize>,
}

impl View {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let setup = Setup {
            scroller: cx.new(|cx| ScrollerState::new(0, cx)),
            look: LOOK,
            muted_notices: Default::default(),
            uses: Arc::new(testing::uses()),
            images: Sends::unheard(),
            home: cx.focus_handle(),
            on_read: Box::new(|_, _| {}),
        };
        let conversation = cx.new(|cx| Conversation::new(setup, window, cx));
        cx.observe(&conversation, |_, _, cx| cx.notify()).detach();
        let asked = Arc::<Mutex<Vec<String>>>::default();
        let hears = asked.clone();
        let asks = Sends::heard_by(move |ask, _| {
            hears.lock().unwrap().extend(match ask {
                Ask::Fetch(Fetch::Older(_, cursor)) => Some(cursor),
                Ask::Fetch(Fetch::Item(_, item)) => Some(format!("Fetch {}", item.0)),
                _ => None,
            });
        });
        conversation.update(cx, |conversation, cx| {
            conversation.ask_by(asks);
            conversation.go(Some(ThreadId("thread".into())), cx);
        });
        Self {
            conversation,
            asked,
            rows: None,
            clicked: Vec::new(),
        }
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let conversation = self.conversation.read(cx);
        let (scroller, gutter) = (conversation.scroller.clone(), conversation.gutter());
        let list = self.rows.map(|height| {
            Scroller::new("rows", scroller, move |index, _, _| {
                let view = view.clone();
                div()
                    .id(index)
                    .w_full()
                    .h(height)
                    .on_click(move |_, _, cx| view.update(cx, |v, _| v.clicked.push(index)))
            })
            .gutter(gutter)
            .size_full()
        });
        let rail = self.conversation.update(cx, |_, cx| {
            Conversation::message_rail(px(0.), cx).into_any_element()
        });
        div().size_full().relative().children(list).child(rail)
    }
}

/// Changes the conversation of `view`.
fn change<R>(
    view: &Entity<View>,
    cx: &mut VisualTestContext,
    change: impl FnOnce(&mut Conversation, &mut Context<Conversation>) -> R,
) -> R {
    let conversation = view.read_with(cx, |view, _| view.conversation.clone());
    conversation.update(cx, change)
}

/// Reads the conversation of `view`.
fn read<R>(
    view: &Entity<View>,
    cx: &mut VisualTestContext,
    read: impl FnOnce(&Conversation, &App) -> R,
) -> R {
    view.read_with(cx, |view, cx| read(view.conversation.read(cx), cx))
}

/// The item `id` at `position`, of the finished turn `run-1`.
fn item(position: usize, id: &str, content: Value) -> Value {
    let mut item = json!({
        "id": id, "threadId": "thread", "runId": "run-1", "ordinal": position,
        "status": "completed", "updatedAt": format!("2026-12-01T09:00:{position:02}Z"),
    });
    for (key, value) in content.as_object().unwrap() {
        item[key] = value.clone();
    }
    json!({
        "position": position, "visibility": "local",
        "sourceThreadId": "thread", "sourceItemId": id, "item": item,
    })
}

fn asked(position: usize, id: &str, text: &str) -> Value {
    let content = json!({
        "type": "user_message", "messageId": id, "inputIntent": "turn_start", "text": text,
    });
    item(position, id, content)
}

fn answered(position: usize, id: &str, text: &str) -> Value {
    let content = json!({ "type": "assistant_message", "messageId": id, "text": text });
    item(position, id, content)
}

/// A view of the thread that holds `items`, with older rows before `cursor`.
fn view<'a>(
    items: Vec<Value>,
    cursor: Option<&str>,
    cx: &'a mut TestAppContext,
) -> (Entity<View>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(View::new);
    receive(&view, items, cursor, cx);
    (view, cx)
}

/// Has the server send the whole thread, which holds `items`.
fn receive(
    view: &Entity<View>,
    items: Vec<Value>,
    cursor: Option<&str>,
    cx: &mut VisualTestContext,
) {
    receive_with(view, items, None, cursor, cx);
}

/// Has the server send the whole thread, with `questions`, the list of its
/// questions, unless it is an older one.
fn receive_with(
    view: &Entity<View>,
    items: Vec<Value>,
    questions: Option<Vec<Value>>,
    cursor: Option<&str>,
    cx: &mut VisualTestContext,
) {
    let snapshot = json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" },
            "runs": [], "messages": [], "visibleTurnItems": items,
            "attempts": [], "runtimeRequests": [], "turnItems": [],
        },
        "historyCursor": cursor, "hasMoreHistory": cursor.is_some(),
        "questions": questions,
    });
    let snapshot = serde_json::from_value(snapshot).unwrap();
    change(view, cx, |conversation, cx| {
        conversation.apply(snapshot, cx);
    });
}

fn open_find(view: &Entity<View>, query: &str, message: Option<&str>, cx: &mut VisualTestContext) {
    let message = message.map(|message| MessageId(message.into()));
    let conversation = view.read_with(cx, |view, _| view.conversation.clone());
    cx.update(|window, cx| {
        conversation.update(cx, |conversation, cx| {
            conversation.open_find_at(query.into(), message, window, cx)
        })
    });
    cx.run_until_parked();
}

fn older(
    view: &Entity<View>,
    cursor: &str,
    page: Result<(Vec<Value>, Option<&str>), &str>,
    cx: &mut VisualTestContext,
) {
    let page = page
        .map(|(items, next)| ThreadHistoryPage {
            items: items
                .into_iter()
                .map(|item| serde_json::from_value::<ProjectedTurnItem>(item).unwrap())
                .collect(),
            next_cursor: next.map(str::to_owned),
            has_more_history: next.is_some(),
        })
        .map_err(str::to_owned);
    change(view, cx, |conversation, cx| {
        conversation.older_page(cursor, page, cx);
    });
    cx.run_until_parked();
}

/// The row of the match selected.
fn selected(view: &Entity<View>, cx: &mut VisualTestContext) -> Option<String> {
    read(view, cx, |conversation, _| {
        let find = conversation.find.as_ref()?;
        Find::hit_row(find).map(|(row, _)| row.to_string())
    })
}

fn asked_for(view: &Entity<View>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| view.asked.lock().unwrap().clone())
}

#[gpui_kit::test]
fn find_opened_at_a_message_waits_for_the_page_that_holds_it(cx: &mut TestAppContext) {
    let newest = vec![answered(9, "new", "The totals are done.")];
    let (view, cx) = view(newest, Some("c1"), cx);
    open_find(&view, "totals", Some("old"), cx);
    assert_eq!(asked_for(&view, cx), ["c1"]);
    // A page without the message is not the one it was opened at.
    older(
        &view,
        "c1",
        Ok((vec![asked(5, "mid", "Which totals?")], Some("c2"))),
        cx,
    );
    assert_eq!(asked_for(&view, cx), ["c1", "c2"]);
    let waits = |conversation: &Conversation, _: &App| {
        conversation.find.as_ref().unwrap().start().is_some()
    };
    assert!(read(&view, cx, waits));

    older(
        &view,
        "c2",
        Ok((vec![asked(0, "old", "Sum the totals")], None)),
        cx,
    );
    assert_eq!(selected(&view, cx).as_deref(), Some("old"));
    assert!(!read(&view, cx, waits));
}

#[gpui_kit::test]
fn find_goes_on_from_the_rows_it_has_once_a_page_fails(cx: &mut TestAppContext) {
    let newest = vec![answered(9, "new", "The totals are done.")];
    let (view, cx) = view(newest, Some("c1"), cx);
    open_find(&view, "totals", Some("old"), cx);
    older(&view, "c1", Err("offline"), cx);
    // It does not ask again by itself, and stops waiting for the message.
    assert_eq!(asked_for(&view, cx), ["c1"]);
    assert_eq!(selected(&view, cx).as_deref(), Some("new"));
}

#[gpui_kit::test]
fn what_hides_the_selected_match_opens(cx: &mut TestAppContext) {
    let items = vec![
        asked(0, "u1", "Clamp it"),
        answered(1, "note", "The helper is in math.ts."),
        answered(2, "a1", "Done."),
    ];
    let (view, cx) = view(items, None, cx);
    let rows = |cx: &mut VisualTestContext| {
        read(&view, cx, |conversation, _| {
            let rows = conversation.rows().iter();
            rows.map(|row| row.id().to_string()).collect::<Vec<_>>()
        })
    };
    // The finished turn folds the note.
    assert_eq!(rows(cx), ["u1", "turn-run-1", "a1"]);
    open_find(&view, "helper", None, cx);
    assert_eq!(rows(cx), ["u1", "turn-run-1", "note", "a1"]);
    assert_eq!(selected(&view, cx).as_deref(), Some("note"));

    // A folded or long message of the user's opens in full.
    open_find(&view, "clamp", None, cx);
    read(&view, cx, |conversation, _| {
        let expanded = &conversation.reading.expanded;
        assert!(expanded.contains("u1") && expanded.contains("full-u1"));
        assert!(!expanded.contains("note"));
    });
}

#[gpui_kit::test]
fn the_titles_of_other_threads_are_asked_for_as_the_rows_or_the_threads_named_change(
    cx: &mut TestAppContext,
) {
    let wrote = |position: usize, agent: &str| {
        let mut wrote = asked(position, &format!("from-{agent}"), "Done");
        wrote["item"]["createdBy"] = "agent".into();
        wrote["item"]["senderThreadId"] = agent.into();
        wrote
    };
    let (view, cx) = view(vec![wrote(0, "one")], None, cx);
    let named = |rows, cx: &mut VisualTestContext| {
        read(&view, cx, |this, _| {
            let named = this.named_threads(rows);
            named.map(|thread| thread.0.clone()).collect::<Vec<_>>()
        })
    };
    let titled = |titles: &[&str], rows, cx: &mut VisualTestContext| {
        let titles = titles.iter().map(|title| Some((*title).to_owned()));
        change(&view, cx, |this, cx| {
            this.titles_are(titles.collect(), rows, cx)
        });
    };
    let (rows, later) = (Unique::fresh(), Unique::fresh());
    assert_eq!(named(rows, cx), ["one"]);
    titled(&["First"], rows, cx);
    assert!(named(rows, cx).is_empty());
    assert_eq!(named(later, cx), ["one"]);

    // Another that is named has its title looked up though the rows are the same.
    receive(&view, vec![wrote(0, "one"), wrote(1, "two")], None, cx);
    assert_eq!(named(rows, cx), ["one", "two"]);
    titled(&["First", "Second"], rows, cx);
    receive(&view, vec![wrote(1, "two")], None, cx);
    assert!(named(rows, cx).is_empty());
    assert_eq!(named(later, cx), ["two"]);
}

#[gpui_kit::test]
fn a_step_is_fetched_the_first_time_it_opens(cx: &mut TestAppContext) {
    let content = json!({ "type": "command_execution", "input": "cargo test", "exitCode": 0 });
    let (view, cx) = view(vec![item(0, "c1", content)], None, cx);
    for _ in 0..3 {
        change(&view, cx, |conversation, cx| {
            conversation.toggle_step("c1".into(), Need::Fetch, 0, cx)
        });
        cx.run_until_parked();
    }
    assert_eq!(asked_for(&view, cx), ["Fetch c1"]);
    assert!(read(&view, cx, |this, _| this
        .reading
        .expanded
        .contains("c1")));
}

#[gpui_kit::test]
fn the_question_previewed_before_history_lands_is_the_one_clicked(cx: &mut TestAppContext) {
    let (view, cx) = view(
        vec![
            asked(6, "q6", "Six"),
            asked(7, "q7", "Seven"),
            asked(8, "q8", "Eight"),
        ],
        Some("page"),
        cx,
    );
    cx.simulate_resize(size(px(800.), px(400.)));
    change(&view, cx, Conversation::load_older);
    cx.run_until_parked();
    let middle = point(px(76.), px(200.));
    rest_on(middle, cx);
    assert!(cx.debug_bounds("preview-q7").is_some());
    older(
        &view,
        "page",
        Ok((vec![asked(0, "q0", "Zero"), asked(1, "q1", "One")], None)),
        cx,
    );
    assert!(cx.debug_bounds("preview-q7").is_some());
    cx.simulate_click(middle, Default::default());
    cx.run_until_parked();
    read(&view, cx, |c, cx| {
        let top = c.scroller.read(cx).logical_scroll_top().item_ix;
        assert_eq!(top, 3);
        assert_eq!(c.rows[top].id().as_ref(), "q7");
    });
}

#[gpui_kit::test]
fn a_pointer_that_only_passes_over_the_marks_brings_up_no_card(cx: &mut TestAppContext) {
    let (view, cx) = rail_and_rows(12, cx);
    let to = |position, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(position, None, Default::default());
        cx.executor().advance_clock(REST / 3);
        cx.run_until_parked();
    };
    let marks = marks(cx);
    let (mark, other) = (marks[5].center(), marks[7].center());
    let text = point(px(200.), mark.y);
    // From the sidebar to the conversation, and a click where the card would be.
    for _ in 0..2 {
        to(mark, cx);
        to(point(mark.x + px(8.), mark.y), cx);
        to(text, cx);
        cx.executor().advance_clock(REST);
        cx.run_until_parked();
        assert!(cx.debug_bounds("preview-q5").is_none());
    }
    cx.simulate_click(text, Default::default());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.clicked.len()), 1);

    // The time counts from the first mark, and then each one shows at once.
    for (position, shows) in [(mark, false), (other, false), (mark, true)] {
        to(position, cx);
        assert_eq!(cx.debug_bounds("preview-q5").is_some(), shows);
    }
    cx.simulate_mouse_move(other, None, Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("preview-q7").is_some());
    // Onto the card and off it, it starts over.
    to(point(px(200.), other.y), cx);
    assert!(cx.debug_bounds("preview-q7").is_some());
    to(point(px(600.), other.y), cx);
    cx.executor().advance_clock(GRACE);
    cx.run_until_parked();
    to(other, cx);
    assert!(cx.debug_bounds("preview-q7").is_none());
    // A click needs no card, and a notch brings it up at once.
    cx.simulate_click(other, Default::default());
    cx.run_until_parked();
    assert_eq!(reading(&view, cx), ("q7".into(), px(0.)));
    cx.simulate_event(ScrollEvent {
        position: other,
        delta: ScrollDelta::Lines(point(0., 3.)),
        ..Default::default()
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("preview-q6").is_some());
}

#[gpui_kit::test]
fn both_arrow_buttons_take_clicks_across_the_resting_mark_axis(cx: &mut TestAppContext) {
    let items = (0..5)
        .map(|i| asked(i, &format!("q{i}"), "Question"))
        .collect();
    let (view, cx) = view(items, None, cx);
    cx.simulate_resize(size(px(800.), px(400.)));
    cx.run_until_parked();
    let click = |x, y, expected, cx: &mut VisualTestContext| {
        let position = point(px(x), px(y));
        cx.simulate_mouse_move(position, None, Default::default());
        cx.run_until_parked();
        cx.simulate_click(position, Default::default());
        cx.run_until_parked();
        let top = view.read_with(cx, |v, cx| {
            v.conversation
                .read(cx)
                .scroller
                .read(cx)
                .logical_scroll_top()
                .item_ix
        });
        assert_eq!(top, expected, "click at ({x}, {y})");
    };
    // The strip starts at 62px. The mark is centered at 68px and the
    // 20px buttons extend from 58px to 78px, including the hover target.
    click(68., 200., 2, cx);
    for (y, target) in [(166., 1), (230., 2)] {
        click(59., y, target, cx);
        click(79., y, target, cx);
        click(57., y, target, cx);
    }
}

#[gpui_kit::test]
fn the_wheel_moves_the_preview_and_body_together_across_groups(cx: &mut TestAppContext) {
    // The 80px viewport has room for only four marks.
    let items = (0..20)
        .map(|i| asked(i, &format!("q{i}"), "Question"))
        .collect();
    let (view, cx) = view(items, None, cx);
    cx.simulate_resize(size(px(800.), px(80.)));
    cx.run_until_parked();
    // Read question 10 while previewing the first group.
    change(&view, cx, |conversation, cx| {
        conversation
            .scroller
            .update(cx, |s, cx| s.scroll_to_item(10, cx));
        cx.notify();
    });
    cx.run_until_parked();
    let position = point(px(76.), px(29.));
    rest_on(position, cx);
    assert!(cx.debug_bounds("preview-q0").is_some());
    let top = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| {
            v.conversation
                .read(cx)
                .scroller
                .read(cx)
                .logical_scroll_top()
                .item_ix
        })
    };
    for (delta, expected, preview) in [
        (ScrollDelta::Lines(point(0., -3.)), 11, "preview-q11"),
        (ScrollDelta::Lines(point(0., -0.5)), 11, "preview-q11"),
        (ScrollDelta::Lines(point(0., -0.5)), 12, "preview-q12"),
        (ScrollDelta::Lines(point(0., 3.)), 11, "preview-q11"),
        (ScrollDelta::Lines(point(0., 0.5)), 11, "preview-q11"),
        (ScrollDelta::Lines(point(0., 0.5)), 10, "preview-q10"),
        (ScrollDelta::Lines(point(0., 3.)), 9, "preview-q9"),
    ] {
        cx.simulate_event(ScrollEvent {
            position,
            delta,
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds(preview).is_some());
        assert_eq!(top(cx), expected);
    }
    cx.simulate_click(position, Default::default());
    cx.run_until_parked();
    assert_eq!(top(cx), 9);
}

#[gpui_kit::test]
fn the_wheel_follows_the_answer_and_clicks_but_not_the_pointer(cx: &mut TestAppContext) {
    let items = (0..10)
        .flat_map(|i| {
            [
                asked(2 * i, &format!("q{i}"), "Question"),
                answered(2 * i + 1, &format!("a{i}"), "Answer"),
            ]
        })
        .collect();
    let (view, cx) = view(items, None, cx);
    cx.simulate_resize(size(px(800.), px(400.)));
    let read_answer = |i, cx: &mut VisualTestContext| {
        change(&view, cx, |c, cx| {
            let row = c
                .rows
                .iter()
                .position(|r| r.id().as_ref() == format!("a{i}"))
                .unwrap();
            c.scroller.update(cx, |s, cx| s.scroll_to_item(row, cx));
            cx.notify();
        });
        cx.run_until_parked();
    };
    let wheel = |position, y, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(position, None, Default::default());
        cx.run_until_parked();
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., y)),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    let first = point(px(76.), px(164.));
    let last = point(px(76.), px(236.));
    read_answer(7, cx);
    wheel(first, 3., cx);
    assert!(cx.debug_bounds("preview-q6").is_some());
    wheel(last, -3., cx);
    assert!(cx.debug_bounds("preview-q7").is_some());
    read_answer(2, cx);
    wheel(last, -3., cx);
    assert!(cx.debug_bounds("preview-q3").is_some());
    cx.simulate_mouse_move(first, None, Default::default());
    cx.run_until_parked();
    cx.simulate_click(first, Default::default());
    cx.run_until_parked();
    wheel(last, -3., cx);
    assert!(cx.debug_bounds("preview-q1").is_some());
}

#[gpui_kit::test]
fn the_rail_requests_one_page_and_keeps_its_place_until_the_next_step(cx: &mut TestAppContext) {
    let (view, cx) = view(
        vec![asked(2, "q2", "Two"), asked(3, "q3", "Three")],
        Some("page"),
        cx,
    );
    cx.simulate_resize(size(px(800.), px(400.)));
    cx.run_until_parked();
    let position = point(px(76.), px(204.));
    cx.simulate_mouse_move(position, None, Default::default());
    cx.run_until_parked();
    let up = |cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    for _ in 0..3 {
        up(cx);
    }
    assert!(cx.debug_bounds("preview-q2").is_some());
    assert_eq!(asked_for(&view, cx), ["page"]);
    older(
        &view,
        "page",
        Ok((
            vec![asked(0, "q0", "Zero"), asked(1, "q1", "One")],
            Some("more"),
        )),
        cx,
    );
    assert!(cx.debug_bounds("preview-q2").is_some());
    up(cx);
    assert!(cx.debug_bounds("preview-q1").is_some());
    up(cx);
    assert!(cx.debug_bounds("preview-q0").is_some());
    assert_eq!(asked_for(&view, cx), ["page", "more"]);
    // A response after changing threads must not move the new thread.
    change(&view, cx, |conversation, _| conversation.forget());
    older(&view, "more", Ok((vec![asked(0, "old", "Old")], None)), cx);
    assert!(cx.debug_bounds("preview-q0").is_none());
    assert!(cx.debug_bounds("preview-old").is_none());
}

/// A view of `count` questions, with the list of them under the rail, each
/// row 900px tall.
fn rail_and_rows(count: usize, cx: &mut TestAppContext) -> (Entity<View>, &mut VisualTestContext) {
    let items = (0..count)
        .map(|i| asked(i + 10, &format!("q{i}"), "Question"))
        .collect();
    let (view, cx) = view(items, Some("page"), cx);
    view.update(cx, |view, cx| {
        view.rows = Some(px(900.));
        cx.notify();
    });
    cx.simulate_resize(size(px(800.), px(400.)));
    cx.run_until_parked();
    (view, cx)
}

/// Question `n` and its answer, in a run of its own.
fn turn(n: usize) -> [Value; 2] {
    let mut rows = [
        asked(2 * n, &format!("q{n}"), &format!("Question {n}")),
        answered(2 * n + 1, &format!("a{n}"), &format!("Answer {n}")),
    ];
    for row in &mut rows {
        row["item"]["runId"] = json!(format!("run-{n}"));
    }
    rows
}

fn turns(range: Range<usize>) -> Vec<Value> {
    range.flat_map(turn).collect()
}

/// Question `n` as the server lists it.
fn listed(n: usize) -> Value {
    json!({
        "sourceThreadId": "thread", "sourceItemId": format!("q{n}"),
        "runId": format!("run-{n}"), "messageId": format!("q{n}"),
        "text": format!("Question {n}"), "answer": format!("Answer {n}"),
    })
}

/// A view of a thread of `count` questions, with those from `first` on
/// loaded, each row 150px tall, with the list of them under the rail.
fn whole_rail(
    count: usize,
    first: usize,
    cx: &mut TestAppContext,
) -> (Entity<View>, &mut VisualTestContext) {
    let (view, cx) = view(Vec::new(), None, cx);
    let list = Some((0..count).map(listed).collect());
    receive_with(&view, turns(first..count), list, Some("c1"), cx);
    view.update(cx, |view, cx| {
        view.rows = Some(px(150.));
        cx.notify();
    });
    cx.simulate_resize(size(px(800.), px(400.)));
    cx.run_until_parked();
    (view, cx)
}

/// The row the reader is at and its place on screen.
fn reading(view: &Entity<View>, cx: &mut VisualTestContext) -> (String, Pixels) {
    view.read_with(cx, |v, cx| {
        let c = v.conversation.read(cx);
        let state = c.scroller.read(cx);
        let row = state.reading_row();
        let place = row.and_then(|row| state.item_bounds(row));
        let id = row.and_then(|row| c.rows.get(row));
        (
            id.map_or("nothing".into(), |row| row.id().to_string()),
            place.map_or(px(0.), |bounds| bounds.top()),
        )
    })
}

/// Points at the marks until the card shows.
fn rest_on(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(position, None, Default::default());
    cx.executor().advance_clock(REST);
    cx.run_until_parked();
}

fn click_mark(mark: usize, cx: &mut VisualTestContext) {
    let position = marks(cx)[mark].center();
    cx.simulate_mouse_move(position, None, Default::default());
    cx.run_until_parked();
    cx.simulate_click(position, Default::default());
    cx.run_until_parked();
}

/// The marks as painted, from the top.
fn marks(cx: &mut VisualTestContext) -> Vec<Bounds<Pixels>> {
    cx.run_until_parked();
    cx.update(|window, _| {
        let scale = window.scale_factor();
        let quads = window.painted_quads().into_iter();
        let mut marks: Vec<_> = quads
            .map(|quad| quad.bounds.map(|side| px(side.as_f32() / scale)))
            .filter(|quad| quad.size.height == px(2.))
            .collect();
        // A quad with round corners is painted in parts.
        marks.dedup();
        marks
    })
}

#[gpui_kit::test]
fn the_marks_stay_around_the_middle_as_others_join_them(cx: &mut TestAppContext) {
    let ask = |ids: Range<usize>| -> Vec<Value> {
        ids.map(|i| asked(i, &format!("q{i}"), "Question"))
            .collect()
    };
    let (view, cx) = view(ask(20..32), Some("page"), cx);
    cx.simulate_resize(size(px(800.), px(400.)));
    let place = |cx: &mut VisualTestContext| {
        let marks = marks(cx);
        let (first, last) = (marks[0].center().y, marks[marks.len() - 1].center().y);
        (marks.len(), (first + last) / 2.)
    };
    assert_eq!(place(cx), (12, px(200.)));
    // Older history joins above them, and a new question below.
    change(&view, cx, Conversation::load_older);
    older(&view, "page", Ok((ask(12..20), Some("more"))), cx);
    assert_eq!(place(cx), (20, px(200.)));
    receive(&view, ask(12..33), Some("more"), cx);
    assert_eq!(place(cx), (21, px(200.)));
}

#[gpui_kit::test]
fn a_narrow_pane_and_full_width_keep_the_rail_beside_the_text(cx: &mut TestAppContext) {
    let (view, cx) = rail_and_rows(12, cx);
    let away = point(px(300.), px(10.));
    for (window, width) in [(500., Some(px(600.))), (800., None)] {
        view.update(cx, |view, _| view.clicked.clear());
        change(&view, cx, |conversation, cx| {
            conversation.set_look(Look { width, ..LOOK }, cx);
            // The marks may still be growing from the turn before.
            conversation.rail.dismiss();
            cx.notify();
        });
        cx.simulate_resize(size(px(window), px(400.)));
        cx.simulate_mouse_move(away, None, Default::default());
        let resting = marks(cx);
        assert_eq!(resting.len(), 12);
        // Halfway to the text, which starts at 24px.
        for mark in &resting {
            assert_eq!((mark.left(), mark.right()), (px(8.), px(16.)));
        }
        // The text takes the pointer beside the marks, and beside the buttons
        // that show over and under them.
        let (top, bottom) = (resting[0].top(), resting[11].bottom());
        for y in [top - px(15.), top, bottom, bottom + px(15.)] {
            let text = point(px(24.5), y);
            cx.simulate_mouse_move(text, None, Default::default());
            cx.simulate_click(text, Default::default());
            assert_eq!(marks(cx), resting);
        }
        assert_eq!(view.read_with(cx, |v, _| v.clicked.len()), 4);

        let mark = resting[5].center();
        rest_on(mark, cx);
        assert!(cx.debug_bounds("preview-q5").is_some());
    }
    // A pane beside the conversation has the rail only beside a wide margin.
    for (window, count) in [(500., 0), (690., 0), (696., 12)] {
        change(&view, cx, |conversation, cx| {
            conversation.set_look(LOOK, cx);
            conversation.set_side(true);
            cx.notify();
        });
        cx.simulate_resize(size(px(window), px(400.)));
        assert_eq!(marks(cx).len(), count);
    }
}

/// Which marks are lit, by their color, from the first to the last.
fn lit(cx: &mut VisualTestContext) -> (usize, usize) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        let foreground = gpui_kit::component::ActiveTheme::theme(cx).foreground;
        let mut quads: Vec<_> = window
            .painted_quads()
            .into_iter()
            .filter(|quad| quad.bounds.size.height.as_f32() == 2. * window.scale_factor())
            .map(|quad| (quad.bounds.origin.y, quad.background))
            .collect();
        quads.dedup();
        let is_lit = |quad: &(_, _)| quad.1 == foreground.into();
        let first = quads.iter().position(is_lit).unwrap();
        (first, quads.iter().rposition(is_lit).unwrap())
    })
}

#[gpui_kit::test]
fn every_question_has_its_mark_from_the_start_and_a_page_moves_none(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(30, 22, cx);
    let at_first = marks(cx);
    assert_eq!(at_first.len(), 30);
    assert_eq!(lit(cx), (28, 29));
    // The reader goes to the first row loaded and the pages before it land.
    let scroller = read(&view, cx, |this, _| this.scroller.clone());
    scroller.update(cx, |state, cx| state.scroll_to_item(0, cx));
    view.update(cx, |_, cx| cx.notify());
    let place = lit(cx);
    assert_eq!(place, (22, 23));
    for (cursor, page, next) in [("c1", turns(9..22), Some("c2")), ("c2", turns(0..9), None)] {
        change(&view, cx, Conversation::load_older);
        older(&view, cursor, Ok((page, next)), cx);
        assert_eq!(marks(cx), at_first);
        assert_eq!(lit(cx), place);
    }
    assert_eq!(reading(&view, cx).0, "q22");
}

#[gpui_kit::test]
fn work_whose_question_is_not_loaded_lights_the_mark_of_that_question(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(12, 8, cx);
    // The page starts amid the turn of question 7.
    let mut rows = turns(7..12);
    rows.remove(0);
    let list = Some((0..12).map(listed).collect());
    receive_with(&view, rows, list, Some("c1"), cx);
    let scroller = read(&view, cx, |this, _| this.scroller.clone());
    scroller.update(cx, |state, cx| state.scroll_to_item(0, cx));
    view.update(cx, |_, cx| cx.notify());
    assert_eq!(lit(cx), (7, 8));
}

#[gpui_kit::test]
fn a_card_says_the_same_before_and_after_its_question_loads(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(6, 6, cx);
    let long = "A long question. ".repeat(40);
    let automation = "[Triggered by schedule task: Daily]\n\nCheck the **build**";
    let scheduled = "scheduled-task-message:task:1:scheduled";
    let link = "See [notes](tern-context://v1/file/f1) first";
    let file = |id: &str, kind: &str, name: &str| json!({ "id": id, "type": kind, "name": name });
    let files = json!([
        file("1", "image", "a.png"),
        file("2", "file", "b.txt"),
        file("3", "file", "c.txt")
    ]);
    let images = json!([file("1", "image", "a.png"), file("2", "image", "b.png")]);
    let asks = [
        (long.as_str(), "q0", json!([]), long.trim_end()),
        (automation, scheduled, json!([]), "Check the **build**"),
        (link, "q2", json!([]), "See notes first"),
        (" ", "q3", files, "Attached b.txt, c.txt"),
        ("", "q4", images, "a.png"),
    ];
    // The server cuts them inside the bold text and the address.
    let claim = "A bold claim. ".repeat(20);
    let address = "a/".repeat(100);
    let answers = [
        (
            "**Look** at [notes](tern-context://v1/file/f1)".to_owned(),
            "Look at notes",
        ),
        (format!("**{claim}** It ends."), claim.trim_end()),
        (
            format!("[The docs](https://example.com/{address}) say so."),
            "The docs",
        ),
        ("## Plan\n\n- **One**\n- `two`".to_owned(), "Plan One two"),
        ("Run `cargo test`.".to_owned(), "Run cargo test."),
    ];
    let mut list = Vec::new();
    let mut rows = Vec::new();
    for (n, (text, message, attachments, _)) in asks.iter().enumerate() {
        let answer = &answers[n].0;
        let mut question = listed(n);
        question["text"] = json!(text);
        question["messageId"] = json!(message);
        question["attachments"] = attachments.clone();
        question["answer"] = json!(answer.chars().take(200).collect::<String>());
        list.push(question);
        let mut turn = turn(n);
        turn[0]["item"]["text"] = json!(text);
        turn[0]["item"]["messageId"] = json!(message);
        turn[0]["item"]["attachments"] = attachments.clone();
        turn[1]["item"]["text"] = json!(answer);
        if answer.starts_with("## Plan") {
            turn[1]["item"]["type"] = json!("proposed_plan");
            turn[1]["item"]["markdown"] = json!(answer);
        }
        rows.extend(turn);
    }
    // The server had no room for the text of the last.
    list.push(json!({ "sourceThreadId": "thread", "sourceItemId": "q5" }));
    rows.extend(turn(5));
    let cards = |cx: &mut VisualTestContext| {
        read(&view, cx, |this, _| {
            (0..6)
                .map(|n| super::rail::texts(this, n))
                .collect::<Vec<_>>()
        })
    };
    receive_with(&view, turns(6..8), Some(list), Some("c1"), cx);
    let before = cards(cx);
    let start = |text: &str| text.chars().take(160).collect::<String>();
    for (n, (question, answer)) in before[..5].iter().enumerate() {
        assert_eq!(question.as_ref(), start(asks[n].3));
        assert_eq!(answer.as_deref(), Some(&*start(answers[n].1)));
    }
    assert_eq!(before[5], ("Earlier question 6".into(), None));

    change(&view, cx, Conversation::load_older);
    older(&view, "c1", Ok((rows, None)), cx);
    let after = cards(cx);
    assert_eq!(after[..5], before[..5]);
    assert_eq!(after[5].0.as_ref(), "Question 5");
}

#[gpui_kit::test]
fn a_card_shows_a_plan_only_where_the_agent_wrote_nothing(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(4, 4, cx);
    let turns: Vec<Vec<Value>> = [
        &["Plan"][..],
        &["Plan", "Answer"],
        &["Answer", "Plan"],
        &["Plan", "Plan again"],
    ]
    .iter()
    .enumerate()
    .map(|(n, said)| {
        let mut rows = vec![turn(n)[0].clone()];
        for (at, text) in said.iter().enumerate() {
            let mut row = answered(10 * n + at, &format!("{text}-{n}"), text);
            row["item"]["runId"] = json!(format!("run-{n}"));
            if text.starts_with("Plan") {
                row["item"]["type"] = json!("proposed_plan");
                row["item"]["markdown"] = json!(text);
            }
            rows.push(row);
        }
        rows
    })
    .collect();
    let expected = ["Plan", "Answer", "Answer", "Plan again"];
    let list: Vec<Value> = expected
        .iter()
        .enumerate()
        .map(|(n, answer)| {
            let mut question = listed(n);
            question["answer"] = json!(answer);
            question
        })
        .collect();
    let answers = |cx: &mut VisualTestContext| {
        read(&view, cx, |this, _| {
            [0, 1, 2, 3].map(|n| super::rail::texts(this, n).1.unwrap())
        })
    };
    // Of the third turn only the plan is loaded, not the answer before it.
    let mut newest = turns[2][2..].to_vec();
    newest.extend(turns[3].clone());
    receive_with(&view, newest, Some(list), Some("c1"), cx);
    assert_eq!(answers(cx), expected);

    let older_rows = turns[..2]
        .concat()
        .into_iter()
        .chain(turns[2][..2].to_vec());
    change(&view, cx, Conversation::load_older);
    older(&view, "c1", Ok((older_rows.collect(), None)), cx);
    // The turns are finished, so each folds its plan away.
    assert_eq!(answers(cx), expected);
    for n in 0..4 {
        change(&view, cx, |conversation, cx| {
            conversation.toggle_turn(&format!("run-{n}"), cx)
        });
    }
    assert_eq!(answers(cx), expected);
}

#[gpui_kit::test]
fn a_click_loads_the_pages_up_to_its_question_and_then_goes_there(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(30, 25, cx);
    let place = reading(&view, cx);
    click_mark(12, cx);
    assert_eq!(asked_for(&view, cx), ["c1"]);
    older(&view, "c1", Ok((turns(15..25), Some("c2"))), cx);
    // The reader stays until the question is there.
    assert_eq!(reading(&view, cx), place);
    assert_eq!(asked_for(&view, cx), ["c1", "c2"]);
    older(&view, "c2", Ok((turns(5..15), Some("c3"))), cx);
    assert_eq!(reading(&view, cx), ("q12".into(), px(0.)));
    assert_eq!(asked_for(&view, cx), ["c1", "c2"]);

    // The previous arrow and the wheel go past the loaded ones as well.
    click_mark(5, cx);
    assert_eq!(reading(&view, cx).0, "q5");
    let above = marks(cx)[0].top() - px(12.);
    let arrow = point(marks(cx)[0].center().x, above);
    cx.simulate_mouse_move(arrow, None, Default::default());
    cx.run_until_parked();
    cx.simulate_click(arrow, Default::default());
    cx.run_until_parked();
    assert_eq!(asked_for(&view, cx), ["c1", "c2", "c3"]);
    let mark = marks(cx)[5].center();
    cx.simulate_mouse_move(mark, None, Default::default());
    cx.run_until_parked();
    for preview in ["preview-q3", "preview-q2"] {
        cx.simulate_event(ScrollEvent {
            position: mark,
            delta: ScrollDelta::Lines(point(0., 3.)),
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds(preview).is_some());
    }
    assert_eq!(reading(&view, cx).0, "q5");
    older(&view, "c3", Ok((turns(0..5), None)), cx);
    assert_eq!(reading(&view, cx).0, "q2");
}

#[gpui_kit::test]
fn a_scroll_another_mark_a_message_sent_or_another_thread_stops_the_way_to_a_question(
    cx: &mut TestAppContext,
) {
    type Stop = fn(&mut Conversation, &mut Context<Conversation>);
    let stops: [(&str, Stop, &str); 4] = [
        (
            "a scroll",
            |conversation, cx| {
                let scroller = &conversation.scroller;
                scroller.update(cx, |state, cx| state.scroll_by(px(-300.), cx));
            },
            "a27",
        ),
        (
            "a loaded question",
            |conversation, cx| conversation.jump_to(&"q26".into(), cx),
            "q26",
        ),
        (
            "a message",
            |conversation, cx| conversation.stay_here(cx),
            "a29",
        ),
        (
            "another thread",
            |conversation, cx| conversation.reset(cx),
            "nothing",
        ),
    ];
    let (view, cx) = whole_rail(30, 25, cx);
    for (name, stop, place) in stops {
        let list = Some((0..30).map(listed).collect());
        receive_with(&view, turns(25..30), list, Some("c1"), cx);
        view.update(cx, |view, _| view.asked.lock().unwrap().clear());
        change(&view, cx, |conversation, cx| {
            conversation
                .scroller
                .update(cx, |state, cx| state.scroll_to_end(cx));
        });
        click_mark(2, cx);
        change(&view, cx, |conversation, cx| {
            stop(conversation, cx);
            cx.notify();
        });
        cx.run_until_parked();
        older(&view, "c1", Ok((turns(15..25), Some("c2"))), cx);
        assert_eq!(asked_for(&view, cx), ["c1"], "{name}");
        assert_eq!(reading(&view, cx).0, place, "{name}");
    }
}

#[gpui_kit::test]
fn a_page_that_fails_on_the_way_shows_why_at_the_first_message(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(30, 25, cx);
    click_mark(2, cx);
    older(&view, "c1", Err("offline"), cx);
    assert_eq!(reading(&view, cx), ("q25".into(), px(0.)));
    assert!(read(&view, cx, |this, _| this
        .reading
        .thread
        .older_error()
        .is_some()));
    // The retry brings its page and goes no further.
    change(&view, cx, Conversation::load_older);
    older(&view, "c1", Ok((turns(15..25), Some("c2"))), cx);
    assert_eq!(asked_for(&view, cx), ["c1", "c1"]);
    assert_eq!(reading(&view, cx).0, "q25");
}

#[gpui_kit::test]
fn a_click_on_the_scrollbar_goes_to_that_part_of_the_whole_thread(cx: &mut TestAppContext) {
    for fails in [false, true] {
        let (view, cx) = whole_rail(30, 25, cx);
        let place = reading(&view, cx);
        // The 48px thumb's middle goes there, 56 of the 352px it has to go.
        let up = point(px(795.), px(80.));
        cx.simulate_mouse_move(up, None, Default::default());
        cx.run_until_parked();
        cx.simulate_click(up, Default::default());
        cx.run_until_parked();
        // As the app does whenever the list says it moved.
        change(&view, cx, Conversation::load_older_near_top);
        assert_eq!(asked_for(&view, cx), ["c1"]);
        assert_eq!(reading(&view, cx), place);
        if fails {
            older(&view, "c1", Err("offline"), cx);
            assert_eq!(asked_for(&view, cx), ["c1"]);
            assert_eq!(reading(&view, cx), ("q25".into(), px(0.)));
            continue;
        }
        older(&view, "c1", Ok((turns(15..25), Some("c2"))), cx);
        assert_eq!(asked_for(&view, cx), ["c1", "c2"]);
        assert_eq!(reading(&view, cx), place);
        older(&view, "c2", Ok((turns(3..15), Some("c3"))), cx);
        assert_eq!(asked_for(&view, cx), ["c1", "c2"]);
        let there = reading(&view, cx).0;
        assert!(["q4", "a4", "q5"].contains(&there.as_str()), "{there}");
    }
}

#[gpui_kit::test]
fn a_rewind_of_questions_not_loaded_takes_their_marks(cx: &mut TestAppContext) {
    let (view, cx) = whole_rail(12, 8, cx);
    click_mark(6, cx);
    for n in [6, 7] {
        let run = json!({
            "id": format!("run-{n}"), "ordinal": n, "userMessageId": format!("q{n}"),
            "status": "rolled_back",
        });
        let event = json!({
            "kind": "event", "sequence": n,
            "event": { "type": "run.updated", "threadId": "thread", "payload": run },
        });
        change(&view, cx, |conversation, cx| {
            let event = serde_json::from_value(event).unwrap();
            assert!(conversation.reading.thread.apply(event));
            conversation.set_rows(cx);
        });
    }
    assert_eq!(marks(cx).len(), 10);
    // The one the reader was on the way to is among them.
    older(&view, "c1", Ok((turns(3..6), Some("c2"))), cx);
    assert_eq!(asked_for(&view, cx), ["c1"]);
    assert_eq!(marks(cx).len(), 10);
}
