//! What the wire keeps of a tool's output: only the fields it names, an error anywhere in the
//! envelope marking it failed, a thread list whole or not at all, and an HTML render's size
//! clamped; and which file an agent tool's item rendered.

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::tool_output::{
    MAX_ID_LENGTH, MAX_THREADS, compact_dynamic_tool_output, rendered_attachment_id,
};

/// The fields `compactDynamicToolOutput` keeps.
const KEPT: &[&str] = &[
    "isError",
    "threadId",
    "messageId",
    "taskId",
    "scheduledTaskId",
    "status",
    "linkedCount",
    "unlinkedCount",
    "created",
    "state",
    "guides",
    "checks",
    "sentMessage",
    "htmlRender",
    "ternMcpApp",
    "thread",
    "threads",
];

fn id(draw: &mut Draw) -> Value {
    match draw.below(6) {
        0 => json!(""),
        1 => json!("  "),
        2 => json!("x".repeat(MAX_ID_LENGTH + 1)),
        3 => json!(7),
        _ => json!(format!("id-{}", draw.below(100))),
    }
}

/// A tool's result data with the fields the compact output reads, and some it drops.
fn data(draw: &mut Draw) -> Map<String, Value> {
    let mut data = Map::new();
    for key in [
        "threadId",
        "messageId",
        "taskId",
        "scheduledTaskId",
        "secret",
        "stdout",
    ] {
        if draw.below(2) == 0 {
            let value = id(draw);
            data.insert(key.to_owned(), value);
        }
    }
    if draw.below(3) == 0 {
        let status = *draw.pick(&["rolled_back", "done"]);
        data.insert("status".into(), status.into());
    }
    if draw.below(3) == 0 {
        let state = *draw.pick(&["open", "merged", "draft"]);
        data.insert("state".into(), state.into());
    }
    if draw.below(3) == 0 {
        let count = draw.pick(&[json!(3), json!(1.5), json!("2")]).clone();
        data.insert("linkedCount".into(), count);
    }
    data
}

/// The data as a tool returns it: plain, as JSON text, or inside an MCP result's content.
fn envelope(draw: &mut Draw, data: Value, error: bool) -> Value {
    let text = data.to_string();
    let mut result = match draw.below(3) {
        0 if !error => return data,
        0 | 1 => json!({ "content": [{ "type": "text", "text": text }] }),
        _ => json!({ "structuredContent": data }),
    };
    if error {
        let key = *draw.pick(&["isError", "is_error"]);
        result[key] = json!(true);
    }
    match draw.below(2) {
        0 => result,
        _ => Value::String(result.to_string()),
    }
}

#[test]
fn invariant_a_tools_output_keeps_only_the_fields_the_wire_names() {
    let mut draw = Draw::new(0x5EED_3311);
    for _ in 0..CASES {
        let data = data(&mut draw);
        let error = draw.below(3) == 0;
        let output = envelope(&mut draw, Value::Object(data.clone()), error);
        let compact = compact_dynamic_tool_output(Some(&output));
        let compact = compact.as_ref().and_then(Value::as_object);
        assert_eq!(
            compact.and_then(|compact| compact.get("isError")),
            error.then_some(&Value::Bool(true)),
            "{output}"
        );
        let Some(compact) = compact else {
            continue;
        };
        assert!(!compact.is_empty());
        for (key, value) in compact {
            assert!(KEPT.contains(&key.as_str()), "{key} in {output}");
            if matches!(
                key.as_str(),
                "threadId" | "messageId" | "taskId" | "scheduledTaskId"
            ) {
                assert_eq!(Some(value), data.get(key), "{output}");
                let id = value.as_str().unwrap_or_default();
                assert!(!id.trim().is_empty() && id.len() <= MAX_ID_LENGTH);
            }
        }
        match compact.get("status") {
            Some(status) => assert_eq!(status, "rolled_back"),
            None => assert_ne!(data.get("status"), Some(&json!("rolled_back"))),
        }
        if let Some(count) = compact.get("linkedCount") {
            assert_eq!(count, &json!(3));
        }
        if let Some(state) = compact.get("state") {
            assert_ne!(state, "draft");
        }
    }
}

#[test]
fn invariant_a_thread_list_is_kept_whole_or_not_at_all() {
    let mut draw = Draw::new(0x5EED_3312);
    for _ in 0..CASES {
        let count = if draw.below(8) == 0 {
            MAX_THREADS + 1
        } else {
            draw.below(6)
        };
        let mut whole = count <= MAX_THREADS;
        let mut expected = Vec::new();
        let mut threads = Vec::new();
        for index in 0..count {
            let entry = match draw.below(12) {
                0 => json!("not an entry"),
                1 => json!({ "status": "rolled_back" }),
                2 => json!({ "threadId": "" }),
                _ => json!({ "threadId": format!("t{index}") }),
            };
            let sent = match &entry {
                Value::Object(object) if object.contains_key("status") => {
                    Some(json!({ "status": "rolled_back" }))
                }
                Value::Object(object) if object["threadId"] != json!("") => {
                    Some(json!({ "threadId": object["threadId"] }))
                }
                _ => None,
            };
            match sent {
                Some(sent) => expected.push(sent),
                None => whole = false,
            }
            threads.push(entry);
        }
        let data = json!({ "threadId": "parent", "status": "rolled_back", "threads": threads });
        let compact = compact_dynamic_tool_output(Some(&data)).unwrap_or(Value::Null);
        if whole {
            assert_eq!(compact["threads"], Value::Array(expected), "{data}");
            assert_eq!(compact["threadId"], json!("parent"));
        } else {
            assert_eq!(compact, Value::Null, "{data}");
        }
    }
}

#[test]
fn invariant_an_html_render_is_clamped_and_its_heights_sorted() {
    let mut draw = Draw::new(0x5EED_3313);
    for _ in 0..CASES {
        let height = *draw.pick(&[-5.0, 0.0, 79.4, 80.5, 640.0, 1999.5, 2000.0, 1e9]);
        let title = *draw.pick(&["", "  ", " Chart ", "표"]);
        let long = "가".repeat(150 + draw.below(100));
        let title = if draw.below(4) == 0 {
            long.as_str()
        } else {
            title
        };
        let heights: Vec<Value> = (0..draw.below(5))
            .map(|_| json!([1 + draw.below(1_000), -50.0 + draw.below(4_000) as f64]))
            .collect();
        let data = json!({
            "htmlRender": {
                "attachmentId": "a",
                "title": title,
                "height": height,
                "heights": heights,
            }
        });
        let compact = compact_dynamic_tool_output(Some(&data)).unwrap_or(Value::Null);
        let render = &compact["htmlRender"];
        let sent = render["height"].as_f64().unwrap_or(f64::NAN);
        assert!((80.0..=2000.0).contains(&sent), "{data}");
        let title = render["title"].as_str().unwrap_or_default();
        assert!(
            !title.is_empty() && title.encode_utf16().count() <= 200,
            "{data}"
        );
        assert_eq!(title, title.trim());
        if let Some(sent) = render["heights"].as_array() {
            let widths: Vec<i64> = sent
                .iter()
                .map(|pair| pair[0].as_i64().unwrap_or(0))
                .collect();
            assert!(widths.windows(2).all(|pair| pair[0] <= pair[1]), "{data}");
            assert!(sent.iter().all(|pair| {
                pair[1]
                    .as_f64()
                    .is_some_and(|height| (80.0..=2000.0).contains(&height))
            }));
        } else {
            assert!(heights.is_empty(), "{data}");
        }
    }
}

#[test]
fn invariant_only_a_tool_that_renders_names_its_rendered_file() {
    let mut draw = Draw::new(0x5EED_3314);
    let render = json!({ "htmlRender": { "attachmentId": "html", "title": "t", "height": 100 } });
    let app = json!({
        "ternMcpApp": {
            "attachmentId": "app",
            "server": "docs",
            "tool": "show",
            "resourceUri": "ui://docs/show",
        }
    });
    let recording = json!({ "id": "rec" });
    for _ in 0..CASES {
        let name = *draw.pick(&[
            "mcp__tern__html_render",
            "execute",
            "docs.show",
            "mcp__docs__show",
            "mcp__tern__preview_recording_stop",
            "Bash",
        ]);
        let (output, expected) = match draw.below(4) {
            0 => (
                render.clone(),
                matches!(name, "mcp__tern__html_render" | "execute").then_some("html"),
            ),
            1 => (
                app.clone(),
                matches!(name, "docs.show" | "mcp__docs__show").then_some("app"),
            ),
            2 => (
                recording.clone(),
                (name == "mcp__tern__preview_recording_stop").then_some("rec"),
            ),
            _ => {
                let mut failed = render.clone();
                failed["isError"] = json!(true);
                (failed, None)
            }
        };
        assert_eq!(
            rendered_attachment_id(Some(name), Some(&output)).as_deref(),
            expected,
            "{name} {output}"
        );
    }
}
