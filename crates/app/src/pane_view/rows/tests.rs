use std::sync::{Arc, Mutex};
use std::time::Duration;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, Pixels, PlatformInput, ScrollDelta, ScrollEvent,
    TestAppContext, VisualTestContext, point, px, size,
};
use serde_json::{Value, json};
use tern_conversation::outbox::{Intent, Sent};
use tern_protocol::ids::{MessageId, ThreadId, TurnItemId};
use tern_protocol::thread::{ProjectedTurnItem, ThreadHistoryPage, ThreadStreamItem};
use tern_providers_view::content::Content;
use tern_ui::Sends;

use super::super::testing::{no_links, no_tasks, show_sent};
use super::super::{PaneAsk, PaneView, conversation};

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

/// The cursors of the older pages that the view asked for.
type Asked = Arc<Mutex<Vec<String>>>;

/// A pane, 600 high, showing a snapshot of `rows` with older rows
/// before `cursor`, and the cursors it asks for older pages with.
fn thread<'a>(
    cx: &'a mut TestAppContext,
    rows: Vec<Value>,
    cursor: Option<&str>,
) -> (Entity<PaneView>, Asked, &'a mut VisualTestContext) {
    listed_thread(cx, rows, None, cursor)
}

/// [`thread`], with `questions`, the list of the whole thread's, unless the
/// server is an older one.
fn listed_thread<'a>(
    cx: &'a mut TestAppContext,
    rows: Vec<Value>,
    questions: Option<Vec<Value>>,
    cursor: Option<&str>,
) -> (Entity<PaneView>, Asked, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let asked = Asked::default();
    let hears = asked.clone();
    let asks = Sends::heard_by(move |ask, _| {
        use conversation::{Ask, Fetch};
        if let PaneAsk::Conversation(_, Ask::Fetch(Fetch::Older(_, cursor))) = ask {
            hears.lock().unwrap().push(cursor);
        }
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let providers = cx.new(|_| Content::default());
        PaneView::new(asks, &providers, &no_tasks(cx), no_links(), window, cx)
    });
    cx.simulate_resize(size(px(720.), px(600.)));
    let snapshot: ThreadStreamItem = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" },
            "runs": [], "messages": [], "visibleTurnItems": rows,
            "attempts": [], "runtimeRequests": [], "turnItems": []
        },
        "historyCursor": cursor, "hasMoreHistory": cursor.is_some(),
        "questions": questions
    }))
    .unwrap();
    view.update(cx, |view, cx| {
        let thread = ThreadId("thread".into());
        view.go(Some(thread.clone()), cx);
        let _ = view.apply(&thread, snapshot, cx);
    });
    cx.run_until_parked();
    (view, asked, cx)
}

fn answer(
    view: &Entity<PaneView>,
    cursor: &str,
    result: Result<ThreadHistoryPage, String>,
    cx: &mut VisualTestContext,
) {
    // No window hears of it here.
    let _ = view.update(cx, |view, cx| {
        view.older_page(&ThreadId("thread".into()), cursor, result, cx)
    });
    cx.run_until_parked();
}

fn shows_status(view: &Entity<PaneView>, cx: &mut VisualTestContext) -> bool {
    let conversation = view.read_with(cx, |view, _| view.conversation().clone());
    conversation.update(cx, |conversation, cx| {
        conversation.older_status(cx).is_some()
    })
}

#[gpui_kit::test]
fn a_short_newest_page_fills_with_earlier_pages_one_at_a_time(cx: &mut TestAppContext) {
    let (view, asked, cx) = thread(cx, prompts("newest", 0..1, 0), Some("c1"));
    // The one row leaves room, so the page before it is asked for at once.
    assert_eq!(*asked.lock().unwrap(), ["c1"]);
    // A row more still leaves room, and the next page follows it.
    answer(
        &view,
        "c1",
        Ok(page(prompts("older", 0..1, 0), Some("c2"))),
        cx,
    );
    assert_eq!(*asked.lock().unwrap(), ["c1", "c2"]);
    // Rows taller than the view fill it, and nothing more is asked for.
    answer(
        &view,
        "c2",
        Ok(page(prompts("oldest", 0..4, 12), Some("c3"))),
        cx,
    );
    assert_eq!(*asked.lock().unwrap(), ["c1", "c2"]);

    let scroller = view.read_with(cx, |view, cx| view.scroller(cx).clone());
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
    let (view, asked, cx) = thread(cx, prompts("newest", 0..1, 0), None);
    assert!(asked.lock().unwrap().is_empty());
    assert!(!shows_status(&view, cx));
}

#[gpui_kit::test]
fn the_rows_and_the_composer_keep_the_same_room_at_their_sides(cx: &mut TestAppContext) {
    let (view, _, cx) = thread(cx, prompts("newest", 0..5, 0), None);
    for (side_pane, room) in [(false, 24.), (true, 12.)] {
        view.update(cx, |view, cx| {
            view.conversation.update(cx, |conversation, cx| {
                conversation.set_side(side_pane);
                cx.notify();
            });
        });
        // Until the column is as wide as it grows, and at each side of it.
        for (width, room) in [(500., room), (720., room), (784., 24.), (1000., 132.)] {
            cx.simulate_resize(size(px(width), px(600.)));
            cx.run_until_parked();
            let (composer, rows) = view.read_with(cx, |view, cx| {
                let rows = view.scroller(cx).read(cx).row_width();
                (view.composer.read(cx).bounds().get(), rows.min(px(736.)))
            });
            assert_eq!(composer.left(), px(room), "{width} wide");
            assert_eq!(composer.right(), px(width - room));
            assert_eq!(composer.size.width, rows);
        }
    }
}

#[gpui_kit::test]
fn a_trackpad_over_the_rail_asks_for_earlier_pages_near_the_top(cx: &mut TestAppContext) {
    let (view, asked, cx) = thread(cx, prompts("newest", 0..20, 8), Some("c1"));
    assert!(asked.lock().unwrap().is_empty());
    // On the last mark, in the margin a pane this narrow leaves.
    let scroller = view.read_with(cx, |view, cx| view.scroller(cx).clone());
    let marks = cx.debug_bounds("rail-marks").unwrap();
    let position = point(px(12.), marks.bottom() - px(4.));
    cx.simulate_mouse_move(position, None, Default::default());
    // The card shows once the pointer has been there for a moment.
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert!(cx.debug_bounds("preview-newest-19").is_some());
    let top = |cx: &mut VisualTestContext| {
        scroller.read_with(cx, |state, _| state.logical_scroll_top().item_ix)
    };
    let up = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(Duration::from_millis(50));
        cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), px(100.))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    up(cx);
    assert!(top(cx) > 10 && asked.lock().unwrap().is_empty());
    for _ in 0..60 {
        up(cx);
    }
    assert_eq!(top(cx), 0);
    assert_eq!(*asked.lock().unwrap(), ["c1"]);
    // The events that went on meanwhile ask for no page after it.
    let older = page(prompts("older", 0..20, 8), Some("c2"));
    answer(&view, "c1", Ok(older), cx);
    assert_eq!(*asked.lock().unwrap(), ["c1"]);
}

#[gpui_kit::test]
fn a_scroll_brings_a_page_at_a_time_until_enough_is_above(cx: &mut TestAppContext) {
    let (view, asked, cx) = thread(cx, prompts("newest", 0..20, 8), Some("c1"));
    let scroller = view.read_with(cx, |view, cx| view.scroller(cx).clone());
    let up = |distance: f32, cx: &mut VisualTestContext| {
        cx.simulate_event(ScrollEvent {
            position: point(px(400.), px(300.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(distance))),
            ..Default::default()
        });
        cx.run_until_parked();
    };
    let jump = |row: usize, cx: &mut VisualTestContext| {
        scroller.update(cx, |state, cx| state.scroll_to_item(row, cx));
        cx.run_until_parked();
    };
    // The row at the top of the view, counted from the newest, and its place.
    let reading = |cx: &mut VisualTestContext| {
        scroller.read_with(cx, |state, _| {
            let row = state.logical_scroll_top().item_ix;
            let bounds = state.item_bounds(row).unwrap();
            (state.item_count() - row, bounds.top())
        })
    };

    // A flick that goes on while the page is on its way.
    while asked.lock().unwrap().is_empty() {
        up(100., cx);
    }
    for _ in 0..5 {
        up(100., cx);
    }
    let place = reading(cx);
    let tall = page(prompts("tall", 0..20, 8), Some("c2"));
    answer(&view, "c1", Ok(tall), cx);
    assert_eq!(*asked.lock().unwrap(), ["c1"]);
    assert_eq!(reading(cx), place);

    // A jump near the top asks for nothing, and the least scroll there does.
    jump(2, cx);
    assert_eq!(asked.lock().unwrap().len(), 1);
    up(1., cx);
    assert_eq!(*asked.lock().unwrap(), ["c1", "c2"]);
    // Pages of one low row follow each other with no more scrolling, until
    // the reader is two screens from the top.
    let place = reading(cx);
    let mut landed = 1;
    while asked.lock().unwrap().len() > landed {
        landed += 1;
        let (cursor, next) = (format!("c{landed}"), format!("c{}", landed + 1));
        let low = page(prompts(&cursor, 0..1, 0), Some(&next));
        answer(&view, &cursor, Ok(low), cx);
        assert!(asked.lock().unwrap().len() <= landed + 1);
        assert_eq!(reading(cx), place);
    }
    assert!((4..20).contains(&landed), "{landed} pages");

    // A reader who left the top meanwhile needs no page after the one asked.
    jump(2, cx);
    up(1., cx);
    assert_eq!(asked.lock().unwrap().len(), landed + 1);
    scroller.update(cx, |state, cx| state.scroll_to_end(cx));
    let low = page(prompts("last", 0..1, 0), Some("next"));
    answer(&view, &format!("c{}", landed + 1), Ok(low), cx);
    assert_eq!(asked.lock().unwrap().len(), landed + 1);
}

/// Questions and answers of many heights, with tables, code and lists.
fn turns(range: std::ops::Range<usize>) -> Vec<Value> {
    range
        .flat_map(|n| {
            let mut text = "A paragraph that wraps in the column. ".repeat(2 + n % 3 * 4);
            if n.is_multiple_of(2) {
                text += "\n\n| Plant | Sow |\n|---|---|\n| Lettuce | March |\n| Basil | April |";
            }
            if n % 3 == 1 {
                text += "\n\n```python\ndef water(days):\n    return days > 3\n```";
            }
            text += "\n\n";
            text += &"- An item of a list\n".repeat(1 + n % 5);
            // One long enough to be parsed beside the window.
            if n % 9 == 4 {
                text = [text.as_str(); 12].join("\n");
            }
            let row = |position: usize, id: String, mut item: Value| {
                item["id"] = json!(id);
                item["messageId"] = json!(id);
                item["threadId"] = json!("thread");
                item["ordinal"] = json!(position);
                item["status"] = json!("completed");
                json!({
                    "position": position, "visibility": "local",
                    "sourceThreadId": "thread", "sourceItemId": id, "item": item
                })
            };
            [
                row(
                    n * 2,
                    format!("question-{n}"),
                    json!({
                        "type": "user_message", "inputIntent": "turn_start",
                        "text": format!("Question {n}")
                    }),
                ),
                row(
                    n * 2 + 1,
                    format!("answer-{n}"),
                    json!({ "type": "assistant_message", "text": text }),
                ),
            ]
        })
        .collect()
}

/// Questions 1 to 80 of [`turns`] as the server lists them.
fn listed_questions() -> Vec<Value> {
    let listed = |n| {
        let id = format!("question-{n}");
        json!({ "sourceThreadId": "thread", "sourceItemId": id, "text": id })
    };
    (1..81).map(listed).collect()
}

/// The row at the top of the view, or `row` once it is lower, and its place.
fn place(
    view: &Entity<PaneView>,
    row: Option<&str>,
    cx: &mut VisualTestContext,
) -> (String, Pixels) {
    view.read_with(cx, |view, cx| {
        let (rows, state) = (
            view.conversation.read(cx).rows(),
            view.scroller(cx).read(cx),
        );
        let top = state.logical_scroll_top().item_ix;
        let index = row.map_or(top, |id| {
            rows.iter().position(|row| row.id().as_ref() == id).unwrap()
        });
        let top = state.item_bounds(index).map(|bounds| bounds.top());
        let id = rows[index].id().to_string();
        let top = top.unwrap_or_else(|| panic!("{id} went above the view"));
        (id, top)
    })
}

/// The marks of the rail as painted, from the top: where each is, and whether
/// it is lit.
fn marks(cx: &mut VisualTestContext) -> Vec<(Bounds<Pixels>, bool)> {
    cx.update(|window, cx| {
        let scale = window.scale_factor();
        let foreground = cx.theme().foreground;
        let quads = window.painted_quads().into_iter();
        let mut marks: Vec<_> = quads
            .map(|quad| {
                let bounds = quad.bounds.map(|side| px(side.as_f32() / scale));
                (bounds, quad.background == foreground.into())
            })
            .filter(|(bounds, _)| bounds.size == size(px(8.), px(2.)))
            .collect();
        // A quad with round corners is painted in parts.
        marks.dedup();
        marks
    })
}

// Eighty questions from the newest to the first, in a flick and with a wheel.
// The frame that reached a long answer once went a few pixels less (#1736).
// Events that come once a page landed and before the list is laid out with it
// are where the reader once jumped several questions. The rail stays as it was
// when the thread opened, and its lit marks only go up.
#[gpui_kit::test]
fn no_frame_moves_the_reader_further_than_the_scroll(cx: &mut TestAppContext) {
    let trackpad = ScrollDelta::Pixels(point(px(0.), px(90.)));
    let wheel = ScrollDelta::Lines(point(0., 4.5));
    let position = point(px(400.), px(300.));
    // The answers that are parsed beside the window are done after each frame,
    // or only some frames later.
    for (name, delta, parsed_every) in [
        ("a trackpad", trackpad, 1),
        ("a wheel", wheel, 1),
        ("a slow computer", trackpad, 4),
    ] {
        let (view, asked, cx) =
            listed_thread(cx, turns(71..81), Some(listed_questions()), Some("c1"));
        let rail = |cx: &mut VisualTestContext| {
            let marks = marks(cx);
            let lit = marks.iter().position(|(_, lit)| *lit).unwrap();
            let last = marks.iter().rposition(|(_, lit)| *lit).unwrap();
            let bounds: Vec<_> = marks.into_iter().map(|(bounds, _)| bounds).collect();
            (bounds, lit, last)
        };
        let (at_first, mut lit, mut last_lit) = rail(cx);
        cx.simulate_mouse_move(position, None, Default::default());
        let event = PlatformInput::Scroll(ScrollEvent {
            position,
            delta,
            ..Default::default()
        });
        let (mut first, mut landed) = (71, 0);
        for frame in 1.. {
            let (row, before) = place(&view, None, cx);
            // A page lands a few frames after it is asked for, and up to four
            // events wait for it.
            let lands = asked.lock().unwrap().len() > landed && frame % 3 == 0;
            let events = if lands { landed + 1 } else { 1 + frame % 2 };
            cx.update(|window, cx| {
                if lands {
                    landed += 1;
                    let older = first - 20.min(first - 1)..first;
                    first = older.start;
                    let next = (first > 1).then(|| format!("c{}", landed + 1));
                    let page = page(turns(older), next.as_deref());
                    view.update(cx, |view, cx| {
                        let thread = ThreadId("thread".into());
                        let _ = view.older_page(&thread, &format!("c{landed}"), Ok(page), cx);
                    });
                }
                for _ in 0..events {
                    window.dispatch_event(event.clone(), cx);
                }
            });
            if frame % parsed_every == 0 {
                cx.run_until_parked();
            }
            let (_, after) = place(&view, Some(&row), cx);
            let moved = after - before - px(90.) * events as f32;
            let (bounds, first_lit, last) = rail(cx);
            assert_eq!(bounds, at_first, "{name}, frame {frame}");
            assert!(
                first_lit <= lit && last <= last_lit,
                "{name}, frame {frame}"
            );
            (lit, last_lit) = (first_lit, last);
            let top = view.read_with(cx, |view, cx| {
                view.scroller(cx).read(cx).logical_scroll_top()
            });
            let at_top = top.item_ix == 0 && top.offset_in_item == px(0.);
            assert!(
                moved.abs() < px(1.) || at_top && moved < px(0.),
                "{name} moved {row} {moved:?} too far in frame {frame}"
            );
            if at_top {
                break;
            }
        }
        assert_eq!((first, landed), (1, 4), "{name}");
        assert_eq!(lit, 0, "{name}");
    }
}

#[gpui_kit::test]
fn a_message_sent_or_another_thread_stops_the_way_to_a_question(cx: &mut TestAppContext) {
    type Stop = fn(&mut PaneView, &mut Context<PaneView>);
    let stops: [(&str, Stop, usize); 3] = [
        ("nothing", |_, _| {}, 2),
        (
            "a message",
            |view, cx| {
                let sent = Sent::new(
                    ThreadId("thread".into()),
                    MessageId("sent".into()),
                    "Next".into(),
                    Vec::new(),
                    Intent::Turn,
                    "2026-12-24T00:00:00Z".into(),
                );
                show_sent(view, vec![sent], cx);
            },
            1,
        ),
        (
            "another thread",
            |view, cx| {
                view.go(Some(ThreadId("another".into())), cx);
                view.go(Some(ThreadId("thread".into())), cx);
            },
            1,
        ),
    ];
    for (name, stop, pages) in stops {
        let (view, asked, cx) =
            listed_thread(cx, turns(71..81), Some(listed_questions()), Some("c1"));
        let mark = marks(cx)[2].0.center();
        cx.simulate_mouse_move(mark, None, Default::default());
        cx.run_until_parked();
        cx.simulate_click(mark, Default::default());
        cx.run_until_parked();
        assert_eq!(*asked.lock().unwrap(), ["c1"]);
        view.update(cx, stop);
        answer(&view, "c1", Ok(page(turns(51..71), Some("c2"))), cx);
        assert_eq!(asked.lock().unwrap().len(), pages, "{name}");
    }
}

#[gpui_kit::test]
fn a_page_that_failed_waits_for_the_retry(cx: &mut TestAppContext) {
    let (view, asked, cx) = thread(cx, prompts("newest", 0..1, 0), Some("c1"));
    assert_eq!(*asked.lock().unwrap(), ["c1"]);
    answer(&view, "c1", Err("offline".into()), cx);
    assert!(shows_status(&view, cx));
    // The rows still fall short, and a new layout does not ask again.
    let scroller = view.read_with(cx, |view, cx| view.scroller(cx).clone());
    scroller.update(cx, |state, cx| state.remeasure(cx));
    cx.run_until_parked();
    assert!(scroller.read_with(cx, |state, _| state.falls_short()));
    assert_eq!(*asked.lock().unwrap(), ["c1"]);
    // The button asks once more.
    view.update(cx, |view, cx| {
        view.conversation
            .update(cx, conversation::Conversation::load_older);
    });
    cx.run_until_parked();
    assert_eq!(*asked.lock().unwrap(), ["c1", "c1"]);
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
fn shown(view: &Entity<PaneView>, cx: &mut VisualTestContext) -> Vec<String> {
    use tern_conversation_view::rows::Row;
    use tern_conversation_view::steps::GroupShape;
    view.read_with(cx, |view, cx| {
        view.conversation
            .read(cx)
            .rows()
            .iter()
            .map(|row| match row {
                Row::Message { id, .. } => id.to_string(),
                Row::Changes(changes) => format!("{} files", changes.files),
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

// Reading either for its links once ended tern as the thread opened.
#[gpui_kit::test]
fn a_thread_opens_with_texts_the_markdown_parser_panics_on(cx: &mut TestAppContext) {
    let notes = "[docs]: https://x.dev\n===\nNotes\n---";
    // 한글, decomposed.
    let name = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.pdf";
    let rows = vec![
        item(
            0,
            "u1",
            json!({
                "type": "user_message", "messageId": "u1", "inputIntent": "turn_start",
                "text": format!("Go on with [the notes](tern-thread://v1/notes).\n\n{notes}")
            }),
        ),
        item(
            1,
            "a1",
            json!({
                "type": "assistant_message", "messageId": "a1",
                "text": format!("See [{name}](/w/{name}).\n\n{notes}")
            }),
        ),
    ];
    let (view, _asked, cx) = thread(cx, rows, None);
    assert_eq!(shown(&view, cx), ["u1", "a1"]);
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
    let (view, asked, cx) = thread(cx, newest, Some("c1"));
    assert_eq!(shown(&view, cx), ["step c2", "a1"]);
    assert_eq!(*asked.lock().unwrap(), ["c1"]);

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

/// Puts a snapshot of `rows` on screen, with what `projection` adds to it.
fn show(view: &Entity<PaneView>, rows: Vec<Value>, projection: Value, cx: &mut VisualTestContext) {
    let mut snapshot = json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" },
            "runs": [], "messages": [], "visibleTurnItems": rows,
            "attempts": [], "runtimeRequests": [], "turnItems": []
        }
    });
    for (key, value) in projection.as_object().unwrap() {
        snapshot["projection"][key] = value.clone();
    }
    view.update(cx, |view, cx| {
        let snapshot = serde_json::from_value(snapshot).unwrap();
        let _ = view.apply(&ThreadId("thread".into()), snapshot, cx);
    });
    cx.run_until_parked();
}

#[gpui_kit::test]
fn what_a_turn_changed_shows_after_its_last_row_folded_or_open(cx: &mut TestAppContext) {
    let (view, _asked, cx) = thread(cx, Vec::new(), None);
    let prompt = |position: usize, id: &str| {
        item(
            position,
            id,
            json!({
                "type": "user_message", "messageId": id,
                "inputIntent": "turn_start", "text": "Run the tests",
            }),
        )
    };
    let mut next = prompt(4, "u2");
    next["item"]["runId"] = json!("run-2");
    let rows = vec![
        prompt(0, "u1"),
        command(1, "c1"),
        item(
            2,
            "a1",
            json!({ "type": "assistant_message", "messageId": "a1", "text": "Done." }),
        ),
        // The turn's last item is one the fold hides.
        command(3, "c2"),
        next,
    ];
    let changed = json!({ "checkpoints": [{
        "id": "after-run-1", "scopeId": "scope", "runId": "run-1",
        "ordinalWithinScope": 1, "appRunOrdinal": 1, "status": "ready",
        "files": [{ "path": "src/math.ts", "additions": 3, "deletions": 1 }]
    }] });
    show(&view, rows, changed, cx);
    assert_eq!(
        shown(&view, cx),
        ["u1", "turn open=false", "a1", "1 files", "u2"]
    );
    view.update(cx, |view, cx| {
        view.conversation
            .update(cx, |this, cx| this.toggle_turn("run-1", cx));
    });
    assert_eq!(
        shown(&view, cx),
        [
            "u1",
            "turn open=true",
            "step c1",
            "a1",
            "step c2",
            "1 files",
            "u2"
        ]
    );
}

#[gpui_kit::test]
fn a_running_command_shows_its_output_as_it_streams(cx: &mut TestAppContext) {
    use tern_conversation_view::rows::Row;
    use tern_conversation_view::steps::StepDetail;

    let mut running = command(0, "c1");
    running["item"]["status"] = json!("running");
    running["item"]["exitCode"] = json!(null);
    let (view, _asked, cx) = thread(cx, vec![running], None);
    let output = |cx: &mut VisualTestContext| {
        view.read_with(
            cx,
            |view, cx| match &view.conversation.read(cx).rows()[..] {
                [Row::Work(group)] => match &group.steps[0].detail {
                    Some(StepDetail::Command { output, .. }) => output
                        .as_ref()
                        .map(|output| output.text.as_str().to_owned()),
                    detail => panic!("not a command: {detail:?}"),
                },
                rows => panic!("not one step: {rows:?}"),
            },
        )
    };
    assert_eq!(output(cx), None);
    for text in ["Compiling\n", "Running"] {
        let frame = json!({ "kind": "append", "text": text, "truncated": false, "running": true });
        view.update(cx, |view, cx| {
            let frame = serde_json::from_value(frame).unwrap();
            view.command_output(
                &ThreadId("thread".into()),
                TurnItemId("c1".into()),
                &frame,
                cx,
            );
        });
    }
    assert_eq!(output(cx).as_deref(), Some("Compiling\nRunning"));
}
