use std::cell::RefCell;
use std::rc::Rc;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::{Entity, Subscription, TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};
use tern_protocol::ids::ThreadId;
use tern_protocol::thread::{ProjectedTurnItem, ThreadHistoryPage, ThreadStreamItem};

use super::super::{ThreadView, ThreadViewEvent};

/// Prompts named `{name}-{n}` for `n` in `range`, each `lines` lines long.
fn prompts(name: &str, range: std::ops::Range<usize>, lines: usize) -> Vec<Value> {
    range
        .map(|position| {
            let id = format!("{name}-{position}");
            json!({
                "position": position,
                "visibility": "local",
                "sourceThreadId": "thread",
                "sourceItemId": id,
                "item": {
                    "id": id, "threadId": "thread", "ordinal": position,
                    "status": "completed", "type": "user_message",
                    "messageId": id, "inputIntent": "turn_start",
                    "text": format!("{name} {position}\n{}", "A line of the prompt.\n".repeat(lines))
                }
            })
        })
        .collect()
}

fn page(rows: Vec<Value>, next: Option<&str>) -> ThreadHistoryPage {
    ThreadHistoryPage {
        items: rows
            .into_iter()
            .map(|row| serde_json::from_value::<ProjectedTurnItem>(row).unwrap())
            .collect(),
        next_cursor: next.map(str::to_owned),
        has_more_history: next.is_some(),
    }
}

/// The thread view, 600 high, showing a snapshot of `rows` with older rows
/// before `cursor`, and the cursors it asks for older pages with.
fn thread<'a>(
    cx: &'a mut TestAppContext,
    rows: Vec<Value>,
    cursor: Option<&str>,
) -> (
    Entity<ThreadView>,
    Rc<RefCell<Vec<String>>>,
    Subscription,
    &'a mut VisualTestContext,
) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(ThreadView::new);
    cx.simulate_resize(size(px(720.), px(600.)));
    let asked = Rc::new(RefCell::new(Vec::new()));
    let subscription = cx.update({
        let asked = asked.clone();
        |_, cx| {
            cx.subscribe(&view, move |_, event: &ThreadViewEvent, _| {
                if let ThreadViewEvent::LoadOlder(_, cursor) = event {
                    asked.borrow_mut().push(cursor.clone());
                }
            })
        }
    });
    let snapshot: ThreadStreamItem = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" },
            "runs": [], "messages": [], "visibleTurnItems": rows,
            "attempts": [], "runtimeRequests": [], "turnItems": []
        },
        "historyCursor": cursor, "hasMoreHistory": cursor.is_some()
    }))
    .unwrap();
    view.update(cx, |view, cx| {
        let thread = ThreadId("thread".into());
        view.open(Some(thread.clone()), cx);
        view.apply(&thread, snapshot, cx);
    });
    cx.run_until_parked();
    (view, asked, subscription, cx)
}

fn answer(
    view: &Entity<ThreadView>,
    cursor: &str,
    result: Result<ThreadHistoryPage, String>,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| {
        view.older_page(&ThreadId("thread".into()), cursor, result, cx)
    });
    cx.run_until_parked();
}

fn shows_status(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> bool {
    view.update(cx, |view, cx| view.render_older_status(cx).is_some())
}

#[gpui_kit::test]
fn a_short_newest_page_fills_with_earlier_pages_one_at_a_time(cx: &mut TestAppContext) {
    let (view, asked, _subscription, cx) = thread(cx, prompts("newest", 0..1, 0), Some("c1"));
    // The one row leaves room, so the page before it is asked for at once.
    assert_eq!(*asked.borrow(), ["c1"]);
    // A row more still leaves room, and the next page follows it.
    answer(
        &view,
        "c1",
        Ok(page(prompts("older", 0..1, 0), Some("c2"))),
        cx,
    );
    assert_eq!(*asked.borrow(), ["c1", "c2"]);
    // Rows taller than the view fill it, and nothing more is asked for.
    answer(
        &view,
        "c2",
        Ok(page(prompts("oldest", 0..4, 12), Some("c3"))),
        cx,
    );
    assert_eq!(*asked.borrow(), ["c1", "c2"]);

    let scroller = view.read_with(cx, |view, _| view.scroller.clone());
    scroller.read_with(cx, |state, _| {
        assert!(!state.falls_short());
        // The view stayed at the newest message.
        assert!(state.is_following_tail());
        let newest = state.item_bounds(state.item_count() - 1).unwrap();
        assert_eq!(newest.bottom(), state.viewport().bottom());
    });
    // Older rows are left for a scroll to the top, with no button over the rows.
    assert!(!shows_status(&view, cx));
}

#[gpui_kit::test]
fn a_thread_on_one_page_asks_for_nothing(cx: &mut TestAppContext) {
    let (view, asked, _subscription, cx) = thread(cx, prompts("newest", 0..1, 0), None);
    assert!(asked.borrow().is_empty());
    assert!(!shows_status(&view, cx));
}

#[gpui_kit::test]
fn a_page_that_failed_waits_for_the_retry(cx: &mut TestAppContext) {
    let (view, asked, _subscription, cx) = thread(cx, prompts("newest", 0..1, 0), Some("c1"));
    assert_eq!(*asked.borrow(), ["c1"]);
    answer(&view, "c1", Err("offline".into()), cx);
    assert!(shows_status(&view, cx));
    // The rows still fall short, and a new layout does not ask again.
    let scroller = view.read_with(cx, |view, _| view.scroller.clone());
    scroller.update(cx, |state, cx| state.remeasure(cx));
    cx.run_until_parked();
    assert!(scroller.read_with(cx, |state, _| state.falls_short()));
    assert_eq!(*asked.borrow(), ["c1"]);
    // The button asks once more.
    view.update(cx, |view, cx| view.load_older(cx));
    cx.run_until_parked();
    assert_eq!(*asked.borrow(), ["c1", "c1"]);
}

/// A row of the conversation at `position`, of the run `run-1`.
fn item(position: usize, id: &str, content: Value) -> Value {
    let mut item = json!({
        "id": id, "threadId": "thread", "runId": "run-1", "ordinal": position,
        "status": "completed",
        "updatedAt": format!("2026-12-01T09:00:{position:02}Z"),
    });
    for (key, value) in content.as_object().unwrap() {
        item[key] = value.clone();
    }
    json!({
        "position": position,
        "visibility": "local",
        "sourceThreadId": "thread",
        "sourceItemId": id,
        "item": item,
    })
}

fn command(position: usize, id: &str) -> Value {
    item(
        position,
        id,
        json!({ "type": "command_execution", "input": "cargo test", "exitCode": 0 }),
    )
}

/// The rows as they show: messages by id, folds and groups by whether they
/// are open.
fn shown(view: &Entity<ThreadView>, cx: &mut VisualTestContext) -> Vec<String> {
    use super::super::{GroupShape, Row};
    view.read_with(cx, |view, _| {
        view.rows
            .iter()
            .map(|row| match row {
                Row::Message { id, .. } => id.to_string(),
                Row::Turn { open, .. } => format!("turn open={open}"),
                Row::Work(group) => match group.shape {
                    GroupShape::Single => format!("step {}", group.id),
                    _ => format!("group {} open={}", group.id, group.open),
                },
                row => format!("{row:?}"),
            })
            .collect()
    })
}

#[gpui_kit::test]
fn what_shows_does_not_fold_away_when_older_rows_land(cx: &mut TestAppContext) {
    // The newest page begins partway through a finished turn, after its
    // prompt and its first step.
    let newest = vec![
        command(2, "c2"),
        item(
            3,
            "a1",
            json!({ "type": "assistant_message", "messageId": "a1", "text": "Done." }),
        ),
    ];
    let (view, asked, _subscription, cx) = thread(cx, newest, Some("c1"));
    assert_eq!(shown(&view, cx), ["step c2", "a1"]);
    assert_eq!(*asked.borrow(), ["c1"]);

    // The page before it brings the prompt, which folds the turn, and the
    // step before, which joins the one shown under one line. Both stay open.
    let older = vec![
        item(
            0,
            "u1",
            json!({
                "type": "user_message", "messageId": "u1",
                "inputIntent": "turn_start", "text": "Run the tests",
            }),
        ),
        command(1, "c1"),
    ];
    answer(&view, "c1", Ok(page(older, None)), cx);
    assert_eq!(
        shown(&view, cx),
        ["u1", "turn open=true", "group c1 open=true", "a1"]
    );
}
