use gpui_kit::component;
use gpui_kit::{Entity, TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};
use tern_protocol::ids::ThreadId;

use super::super::ThreadView;

/// The thread view, showing `items` of the types and payloads given.
fn thread<'a>(
    items: &[Value],
    cx: &'a mut TestAppContext,
) -> (Entity<ThreadView>, &'a mut VisualTestContext) {
    cx.update(component::init);
    let (view, cx) = cx.add_window_view(ThreadView::alone);
    cx.simulate_resize(size(px(720.), px(2000.)));
    let rows: Vec<Value> = (items.iter().enumerate())
        .map(|(at, item)| {
            let id = format!("item-{at}");
            let mut item = item.clone();
            item["id"] = json!(id);
            item["threadId"] = json!("thread");
            item["ordinal"] = json!(at);
            item["status"] = json!("completed");
            json!({
                "position": at, "visibility": "local",
                "sourceThreadId": "thread", "sourceItemId": id, "item": item
            })
        })
        .collect();
    let snapshot = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" }, "runs": [], "messages": [], "attempts": [],
            "runtimeRequests": [], "turnItems": [], "visibleTurnItems": rows
        }
    }))
    .unwrap();
    view.update(cx, |view, cx| {
        let thread = ThreadId("thread".into());
        view.go(Some(thread.clone()), cx);
        view.apply(&thread, snapshot, cx);
    });
    (view, cx)
}

fn answer(text: &str) -> Value {
    json!({ "type": "assistant_message", "messageId": "m", "text": text })
}

#[gpui_kit::test]
fn a_long_answer_is_missing_until_it_is_parsed(cx: &mut TestAppContext) {
    let long = format!("{}\n\nIts last words.", "A line of it. ".repeat(400));
    let (view, cx) = thread(&[answer("Short."), answer(&long)], cx);
    // Its row is there with the frame, and its text comes from beside the window.
    let look = |view: &ThreadView, cx: &gpui_kit::App| (view.missing(cx), view.fills_view(cx));
    assert_eq!(view.read_with(cx, look), (1, false));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, look), (0, true));
    let shown = view.update_in(cx, |view, window, cx| view.shown(window, cx));
    let rows = shown["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["items"], json!([shown["items"][1]["id"]]));
    let end = shown["items"][1]["end"].as_str().unwrap();
    assert!(end.ends_with("Its last words."), "{end}");
    assert_eq!(
        rows[1]["top"],
        json!(rows[0]["top"].as_f64().unwrap() + rows[0]["height"].as_f64().unwrap())
    );
}

#[gpui_kit::test]
fn an_open_step_is_missing_until_its_output_came(cx: &mut TestAppContext) {
    let step = json!({ "type": "command_execution", "input": "ls", "outputOmitted": true });
    let (view, cx) = thread(&[step.clone(), step.clone()], cx);
    cx.run_until_parked();
    let items = |view: &Entity<ThreadView>, cx: &mut VisualTestContext| {
        let shown = view.update_in(cx, |view, window, cx| view.shown(window, cx));
        shown["items"].clone()
    };
    // Two steps under one line, which shows all it holds while they are folded.
    let folded = json!([{ "id": "item-0", "end": null }, { "id": "item-1", "end": null }]);
    assert_eq!(items(&view, cx), folded);
    assert!(view.read_with(cx, |view, cx| view.is_whole(cx)));
    view.update(cx, |view, cx| view.unfold(cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, cx| view.missing(cx)), 1);
    for id in ["item-0", "item-1"] {
        let item = json!({
            "id": id, "threadId": "thread", "ordinal": 0, "status": "completed",
            "type": "command_execution", "input": "ls", "output": format!("\u{1b}[31mred\u{1b}[0m\nlast of {id}\n")
        });
        let item = serde_json::from_value(item).unwrap();
        view.update(cx, |view, cx| {
            view.fetched(&ThreadId("thread".into()), item, cx)
        });
    }
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, cx| view.is_whole(cx)));
    assert_eq!(items(&view, cx)[1]["end"], json!("red\nlast of item-1"));
}

#[gpui_kit::test]
fn a_page_is_missing_until_it_is_pictured(cx: &mut TestAppContext) {
    let page = json!({
        "type": "dynamic_tool", "toolName": "mcp__tern__html_render",
        "output": { "htmlRender": { "attachmentId": "a-html", "title": "Screens", "height": 300 } }
    });
    let (view, cx) = thread(&[answer("Here:"), page], cx);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, cx| view.missing(cx)), 1);
    let shown = view.update_in(cx, |view, window, cx| view.shown(window, cx));
    assert_eq!(shown["rows"][0]["page"], Value::Null);
    assert_eq!(
        shown["rows"][1]["page"],
        json!({ "lacks": "it is still loading" })
    );
    assert_eq!(shown["rows"][1]["whole"], json!(false));
}
