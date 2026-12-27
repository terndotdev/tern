use std::ops::Range;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::{
    App, Bounds, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Point, Rems, Render, ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, rems, size,
};
use serde_json::{Value, json};
use tern_l10n::Locale;
use tern_protocol::ids::{MessageId, ScheduledTaskId, ThreadId, TurnItemId};
use tern_protocol::thread::{ProjectedTurnItem, ThreadHistoryPage};
use tern_ui::scroller::Scroller;

use super::{Conversation, Given, Host, finding, older_page, toggle_step};
use crate::find::Find;
use crate::images::{ImageHost, Items, SentImages};
use crate::rows::GUTTER;
use crate::steps::Need;
use crate::{chip_text, user_messages};

/// A view that holds a conversation, draws just its rail, and keeps what it
/// asked of the server.
struct View {
    conversation: Conversation,
    images: SentImages,
    asked: Vec<String>,
    /// The widest a row grows.
    width: Option<Pixels>,
    /// How tall each row is, to draw the list of them under the rail.
    rows: Option<Pixels>,
    /// The rows clicked.
    clicked: Vec<usize>,
    /// Whether it is a pane beside the main conversation.
    side: bool,
}

impl Host for View {
    fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    fn conversation_mut(&mut self) -> &mut Conversation {
        &mut self.conversation
    }

    fn working(&self) -> bool {
        false
    }

    fn gutter(&self) -> Rems {
        if self.side { rems(0.75) } else { GUTTER }
    }

    fn set_rows(&mut self, cx: &mut Context<Self>) {
        let given = Given {
            sent: Vec::new(),
            working: false,
            queue: false,
            rewinds: false,
            changes: |_| Default::default(),
        };
        self.conversation.read::<Self>(given, cx);
        finding::refresh(self, cx);
    }

    fn fetch_older(&mut self, cursor: String, _: &mut Context<Self>) {
        self.asked.push(cursor);
    }

    fn fetch_step(&mut self, item: TurnItemId, need: Need, _: &mut Context<Self>) {
        self.asked.push(format!("{need:?} {}", item.0));
    }

    fn close_find(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.conversation.drop_find();
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity();
        let list = self.rows.map(|height| {
            let scroller = self.conversation.scroller.clone();
            Scroller::new("rows", scroller, move |index, _, _| {
                let view = view.clone();
                div()
                    .id(index)
                    .w_full()
                    .h(height)
                    .on_click(move |_, _, cx| view.update(cx, |v, _| v.clicked.push(index)))
            })
            .gutter(self.gutter())
            .size_full()
        });
        div()
            .size_full()
            .relative()
            .children(list)
            .child(super::rail::overlay(self.width, cx))
    }
}

// The rows are read and not drawn, so nothing asks for the rest.
impl ImageHost for View {
    fn open_viewer(&mut self, _: Items, _: usize, _: &mut Window, _: &mut Context<Self>) {}

    fn open_image_menu(
        &mut self,
        _: Items,
        _: usize,
        _: bool,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn sent_images(&self) -> &SentImages {
        &self.images
    }
}

impl user_messages::Host for View {
    fn toggle(&mut self, _: SharedString, _: usize, _: &mut Context<Self>) {}

    fn pause_following_tail(&self, _: &App) {}

    fn remeasure_row(&mut self, _: usize, _: &mut Context<Self>) {}

    fn ask_rewind(&mut self, _: u64, _: SharedString, _: &mut Window, _: &mut Context<Self>) {}

    fn text_size(_: &App) -> f32 {
        16.
    }

    fn thread_title(_: &ThreadId, _: &App) -> Option<String> {
        None
    }

    fn open_thread(_: ThreadId, _: &mut Window, _: &mut App) {}

    fn task_title(_: &ScheduledTaskId, _: &App) -> Option<String> {
        None
    }

    fn open_scheduled_tasks(_: &mut Window, _: &mut App) {}

    fn schedule_labels(_: &App) -> user_messages::ScheduleLabels {
        user_messages::ScheduleLabels {
            message: "",
            open_task: "",
        }
    }

    fn show_mentions(text: &str) -> (String, Vec<Range<usize>>) {
        (text.to_owned(), Vec::new())
    }
}

impl chip_text::Host for View {
    fn open_attachment(&mut self, _: String, _: String, _: &mut Context<Self>) {}

    fn open_link(_: &str, _: bool, _: &mut Window, _: &mut App) {}

    fn size_label(bytes: u64, _: Locale) -> String {
        bytes.to_string()
    }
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
    let (view, cx) = cx.add_window_view(|_, cx| View {
        conversation: Conversation::new(Locale::English, Default::default(), cx),
        images: Default::default(),
        asked: Vec::new(),
        width: Some(px(600.)),
        rows: None,
        clicked: Vec::new(),
        side: false,
    });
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
    let snapshot = json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" },
            "runs": [], "messages": [], "visibleTurnItems": items,
            "attempts": [], "runtimeRequests": [], "turnItems": [],
        },
        "historyCursor": cursor, "hasMoreHistory": cursor.is_some(),
    });
    view.update(cx, |view, cx| {
        let snapshot = serde_json::from_value(snapshot).unwrap();
        view.conversation.thread.apply(snapshot);
        view.set_rows(cx);
        cx.notify();
    });
}

fn open_find(view: &Entity<View>, query: &str, message: Option<&str>, cx: &mut VisualTestContext) {
    let message = message.map(|message| MessageId(message.into()));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            finding::open_at(view, query.into(), message, window, cx)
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
    view.update(cx, |view, cx| older_page(view, cursor, page, cx));
    cx.run_until_parked();
}

/// The row of the match selected.
fn selected(view: &Entity<View>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| {
        let find = view.conversation.find.as_ref()?;
        Find::hit_row(find).map(|(row, _)| row.to_string())
    })
}

fn asked_for(view: &Entity<View>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| view.asked.clone())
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
    let waits = |view: &View| view.conversation.find.as_ref().unwrap().start().is_some();
    assert!(view.read_with(cx, |view, _| waits(view)));

    older(
        &view,
        "c2",
        Ok((vec![asked(0, "old", "Sum the totals")], None)),
        cx,
    );
    assert_eq!(selected(&view, cx).as_deref(), Some("old"));
    assert!(!view.read_with(cx, |view, _| waits(view)));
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
        view.read_with(cx, |view, _| {
            let rows = view.conversation.rows().iter();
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
    view.read_with(cx, |view, _| {
        let expanded = &view.conversation.expanded;
        assert!(expanded.contains("u1") && expanded.contains("full-u1"));
        assert!(!expanded.contains("note"));
    });
}

#[gpui_kit::test]
fn a_step_is_fetched_the_first_time_it_opens(cx: &mut TestAppContext) {
    let content = json!({ "type": "command_execution", "input": "cargo test", "exitCode": 0 });
    let (view, cx) = view(vec![item(0, "c1", content)], None, cx);
    for _ in 0..3 {
        view.update(cx, |view, cx| {
            toggle_step(view, "c1".into(), Need::Fetch, 0, cx)
        });
    }
    assert_eq!(asked_for(&view, cx), ["Fetch c1"]);
    assert!(view.read_with(cx, |view, _| view.conversation.expanded.contains("c1")));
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
    view.update(cx, super::load_older);
    cx.run_until_parked();
    let middle = point(px(76.), px(200.));
    cx.simulate_mouse_move(middle, None, Default::default());
    cx.run_until_parked();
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
    view.read_with(cx, |view, cx| {
        let c = &view.conversation;
        let top = c.scroller.read(cx).logical_scroll_top().item_ix;
        assert_eq!(top, 3);
        assert_eq!(c.rows[top].id().as_ref(), "q7");
    });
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
    view.update(cx, |v, cx| {
        v.conversation
            .scroller
            .update(cx, |s, cx| s.scroll_to_item(10, cx));
        cx.notify();
    });
    cx.run_until_parked();
    let position = point(px(76.), px(29.));
    cx.simulate_mouse_move(position, None, Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("preview-q0").is_some());
    let top = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| {
            v.conversation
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
        view.update(cx, |v, cx| {
            let c = &v.conversation;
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
    view.update(cx, |v, _| v.conversation.reset());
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
fn a_trackpad_over_the_rail_and_its_card_moves_the_body_by_the_gesture(cx: &mut TestAppContext) {
    let (view, cx) = rail_and_rows(40, cx);
    let reading = |cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| {
            let top = v.conversation.scroller.read(cx).logical_scroll_top();
            px(900.) * top.item_ix as f32 + top.offset_in_item
        })
    };
    let (rail, card) = (point(px(76.), px(300.)), point(px(200.), px(300.)));
    for position in [rail, card] {
        view.update(cx, |v, cx| {
            let scroller = &v.conversation.scroller;
            scroller.update(cx, |s, cx| s.scroll_to_item(20, cx));
            cx.notify();
        });
        for position in [rail, position] {
            cx.simulate_mouse_move(position, None, Default::default());
            cx.run_until_parked();
        }
        let before = reading(cx);
        // A flick up with its momentum, and part of the way back down.
        for delta in [2., 24., 180., 420., 310., 90., 11.5, -700., -37.5] {
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                ..Default::default()
            });
            cx.run_until_parked();
        }
        assert_eq!(before - reading(cx), px(300.), "from {position:?}");
    }
}

#[gpui_kit::test]
fn the_marks_start_around_the_middle_and_stay_as_others_join_them(cx: &mut TestAppContext) {
    let ask = |ids: Range<usize>| -> Vec<Value> {
        ids.map(|i| asked(i, &format!("q{i}"), "Question"))
            .collect()
    };
    let (view, cx) = view(ask(20..32), Some("page"), cx);
    cx.simulate_resize(size(px(800.), px(400.)));
    let middle =
        |marks: &[Bounds<Pixels>]| (marks[0].center().y + marks.last().unwrap().center().y) / 2.;
    let opened = marks(cx);
    assert_eq!((opened.len(), middle(&opened)), (12, px(200.)));

    // Older history joins above them, and a new question below.
    view.update(cx, super::load_older);
    older(&view, "page", Ok((ask(12..20), Some("more"))), cx);
    let older_too = marks(cx);
    assert_eq!(older_too.len(), 20);
    assert_eq!(older_too[8..], opened);
    receive(&view, ask(12..33), Some("more"), cx);
    let asked_too = marks(cx);
    assert_eq!(asked_too.len(), 21);
    assert_eq!(asked_too[..20], older_too);

    // They move once the ones above need more room than there is, which ends
    // where the button over them starts.
    view.update(cx, super::load_older);
    older(&view, "more", Ok((ask(0..12), None)), cx);
    let full = marks(cx);
    assert_eq!((full.len(), full[0].top()), (33, px(31.)));
    receive(&view, ask(0..34), None, cx);
    assert_eq!(marks(cx)[..33], full);

    // Neither a short pane nor another thread leaves them off the middle.
    cx.simulate_resize(size(px(800.), px(200.)));
    assert!(marks(cx).len() < 34);
    cx.simulate_resize(size(px(800.), px(400.)));
    assert_eq!(middle(&marks(cx)), px(200.));
    receive(&view, ask(0..20), None, cx);
    assert_ne!(middle(&marks(cx)), px(200.));
    view.update(cx, |view, _| view.conversation.reset());
    receive(&view, ask(0..12), None, cx);
    assert_eq!(middle(&marks(cx)), px(200.));
}

#[gpui_kit::test]
fn a_narrow_pane_and_full_width_keep_the_rail_beside_the_text(cx: &mut TestAppContext) {
    let (view, cx) = rail_and_rows(12, cx);
    let away = point(px(300.), px(10.));
    for (window, width) in [(500., Some(px(600.))), (800., None)] {
        view.update(cx, |view, cx| {
            view.width = width;
            view.clicked.clear();
            // The marks may still be growing from the turn before.
            view.conversation.rail.reset();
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
        cx.simulate_mouse_move(mark, None, Default::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("preview-q5").is_some());
    }
    // A pane beside the conversation has the rail only beside a wide margin.
    for (window, count) in [(500., 0), (690., 0), (696., 12)] {
        view.update(cx, |view, cx| {
            (view.width, view.side) = (Some(px(600.)), true);
            cx.notify();
        });
        cx.simulate_resize(size(px(window), px(400.)));
        assert_eq!(marks(cx).len(), count);
    }
}
