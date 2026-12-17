//! "Antigravity tool results".

use serde_json::{Value, json};
use tern_server_acp_core::model::{acp_tool_call_diff_patch, merge_tool_call_state};
use tern_server_acp_core::policy::{AcpChangedPaths, acp_changed_paths_of_tool_call};
use tern_server_provider::tool_output::{MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH, tool_output_images};

use super::{
    assert_matches, command_completed, command_started, parse_tool_update, state, with, with_update,
};
use crate::antigravity::{
    antigravity_tool_outlives_prompt, normalize_antigravity_session_update,
    normalize_antigravity_tool_call, normalize_antigravity_tool_call_with,
    sanitize_antigravity_tool_payload,
};

#[test]
fn normalizes_the_captured_command_and_completed_output_for_the_existing_clients() {
    let (initial, _) = parse_tool_update(command_started());
    let (completed, _) = parse_tool_update(command_completed());
    let tool_call =
        normalize_antigravity_tool_call(merge_tool_call_state(Some(&initial), &completed));
    assert_matches(
        &tool_call.to_json(),
        &json!({
            "kind": "execute",
            "status": "completed",
            "command": "cat probe.txt",
            "detail": "cat probe.txt",
            "data": {
                "command": "cat probe.txt",
                "cwd": "/workspace",
                "item": {
                    "command": "cat probe.txt",
                    "cwd": "/workspace",
                    "aggregatedOutput": "after\n",
                    "exitCode": 0,
                },
            },
        }),
    );
    assert!(
        tool_call.data["rawOutput"]
            .get("formatted_output")
            .is_none()
    );
}

#[test]
fn keeps_the_captured_edit_location_through_approval_and_completion() {
    let path = "/workspace/app.ts";
    let replace = json!({
        "TargetContent": "const target = 10;",
        "ReplacementContent": "const target = 100;",
        "TargetFile": path,
    });
    let frame = |raw_input: Value, line: Option<u32>| {
        let location = match line {
            Some(line) => json!({ "path": path, "line": line }),
            None => json!({ "path": path }),
        };
        json!({
            "sessionId": "session-1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "edit-1",
                "title": "Run edit_file?",
                "kind": "edit",
                "status": "pending",
                "content": [{
                    "type": "diff",
                    "path": path,
                    "oldText": "const target = 10;",
                    "newText": "const target = 100;",
                }],
                "locations": [location],
                "rawInput": raw_input,
            },
        })
    };
    let (running, _) = parse_tool_update(json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "edit-1",
            "kind": "edit",
            "status": "in_progress",
            "title": "Running edit_file",
            "locations": [{ "path": path }],
            "rawInput": { "file_path": path },
        },
    }));
    let (completed, _) = parse_tool_update(json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "edit-1",
            "status": "completed",
            "rawOutput": "Tool execution",
        },
    }));
    let pre_edit = (0..12)
        .map(|i| {
            if i == 9 {
                "const target = 10;".to_owned()
            } else {
                format!("line {}", i + 1)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let post_edit = pre_edit.replace("const target = 10;", "const target = 100;");
    let expected = format!(
        "--- {path}\n+++ {path}\n@@ -10,1 +10,1 @@\n-const target = 10;\n+const target = 100;\n"
    );
    for pending in [
        frame(
            with(&replace, json!({ "StartLine": 5, "EndLine": 12 })),
            Some(5),
        ),
        frame(replace.clone(), None),
    ] {
        let (pending, _) = parse_tool_update(pending);
        let mut tool_call =
            normalize_antigravity_tool_call_with(pending, &|_| Some(pre_edit.clone()));
        for next in [&running, &completed] {
            tool_call = normalize_antigravity_tool_call_with(
                merge_tool_call_state(Some(&tool_call), next),
                &|_| Some(post_edit.clone()),
            );
        }
        assert_eq!(
            tool_call.status.map(|status| status.as_str()),
            Some("completed")
        );
        assert_eq!(
            acp_tool_call_diff_patch(tool_call.data.get("content")).as_deref(),
            Some(expected.as_str())
        );
    }
    // Full-access edits arrive path-only; no hunk is offered instead of the tool's status text.
    let (path_only, _) = parse_tool_update(json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call",
            "toolCallId": "edit-2",
            "kind": "edit",
            "status": "in_progress",
            "title": "Running edit_file",
            "locations": [{ "path": path }],
            "rawInput": { "file_path": path },
        },
    }));
    let path_only = normalize_antigravity_tool_call(path_only);
    let path_only =
        normalize_antigravity_tool_call(merge_tool_call_state(Some(&path_only), &completed));
    assert_eq!(
        path_only.data["content"],
        json!([{ "type": "diff", "patch": { "format": "omitted" } }])
    );
    assert_eq!(
        acp_tool_call_diff_patch(path_only.data.get("content")),
        None
    );
    // A captured patch that a later update's shared text budget cut or dropped is omitted.
    for patch in [
        json!({ "text": "[Earlier output truncated]\n\n@@ -80,1 +80,1 @@" }),
        json!({}),
    ] {
        let kept = normalize_antigravity_tool_call(state(json!({
            "toolCallId": "edit-cut",
            "kind": "edit",
            "status": "completed",
            "data": { "content": [{ "type": "diff", "path": path, "patch": patch }] },
        })));
        assert_eq!(
            kept.data["content"],
            json!([{ "type": "diff", "path": path, "patch": { "format": "omitted" } }])
        );
    }
    // A whole-file write whose old text was cut to its tail must not show the cut as deletions.
    let overwrite = normalize_antigravity_tool_call(state(json!({
        "toolCallId": "edit-overwrite",
        "kind": "edit",
        "status": "completed",
        "data": {
            "rawInput": { "TargetFile": path, "CodeContent": "one line\n" },
            "content": [{
                "type": "diff",
                "path": path,
                "oldText": "[Earlier output truncated]\n\nrow 999\n",
                "newText": "one line\n",
            }],
        },
    })));
    assert_eq!(
        acp_tool_call_diff_patch(overwrite.data.get("content")),
        None
    );
    // A patch too long to keep, or input cut to its tail, must not fall back to line-1 snippets.
    for width in [60, 120] {
        let block = |value: &str| {
            (0..120)
                .map(|i| format!("{:x<width$}", format!("{value} {i} ")))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let long = json!({
            "TargetContent": block("old"),
            "ReplacementContent": block("new"),
            "TargetFile": path,
            "StartLine": 80,
            "EndLine": 199,
        });
        let (pending, _) = parse_tool_update(frame(long, Some(80)));
        let tool_call = normalize_antigravity_tool_call(pending);
        assert_matches(
            &tool_call.data["content"],
            &json!([{ "patch": { "format": "omitted" } }]),
        );
        assert_eq!(
            acp_tool_call_diff_patch(tool_call.data.get("content")),
            None
        );
    }
}

#[test]
fn handles_native_command_input_aliases() {
    for raw_input in [
        json!({ "CommandLine": "pwd", "Cwd": "/one" }),
        json!({ "CommandLine": "pwd", "WorkingDirectory": "/one" }),
        json!({ "command_line": "pwd", "working_dir": "/one" }),
        json!({ "commandLine": "pwd", "workingDir": "/one" }),
        json!({ "command": "pwd", "cwd": "/one" }),
    ] {
        let (tool_call, _) = parse_tool_update(with_update(
            &command_started(),
            json!({ "rawInput": raw_input }),
        ));
        assert_matches(
            &normalize_antigravity_tool_call(tool_call).to_json(),
            &json!({
                "command": "pwd",
                "detail": "pwd",
                "data": { "item": { "command": "pwd", "cwd": "/one" } },
            }),
        );
    }
}

#[test]
fn recovers_command_fields_from_history_and_keeps_nonzero_exits_separate_from_tool_failure() {
    let (tool_call, _) = parse_tool_update(with_update(
        &command_completed(),
        json!({ "rawOutput": {
            "command_line": "test -f missing.txt",
            "working_dir": "/workspace",
            "combined_output": "",
            "exit_code": 1,
        } }),
    ));
    assert_matches(
        &normalize_antigravity_tool_call(tool_call).to_json(),
        &json!({
            "kind": "execute",
            "status": "completed",
            "command": "test -f missing.txt",
            "data": { "item": { "cwd": "/workspace", "aggregatedOutput": "", "exitCode": 1 } },
        }),
    );
}

#[test]
fn bounds_both_canonical_and_retained_raw_output() {
    for (boundary, kept, field) in [
        ("x", "x", "combinedOutput"),
        // A split emoji.
        ("🚀", "", "combinedOutput"),
        ("🚀", "", "combined_output"),
    ] {
        let tail = format!("{}last line\n", "x".repeat(7_989));
        let output = format!("{}{boundary}{tail}", "output line\n".repeat(20_000));
        let expected = format!("[Earlier output truncated]\n\n{kept}{tail}");
        let mut raw_output = command_completed()["update"]["rawOutput"].clone();
        let raw = raw_output.as_object_mut().unwrap();
        raw.shift_remove("combinedOutput");
        raw.insert(field.to_owned(), json!(output));
        raw.insert("formatted_output".to_owned(), json!(output));
        let (tool_call, raw_payload) = parse_tool_update(with_update(
            &command_completed(),
            json!({ "rawOutput": raw_output }),
        ));
        let normalized = normalize_antigravity_tool_call(tool_call.clone());
        assert_matches(
            &Value::Object(normalized.data.clone()),
            &json!({
                "item": { "aggregatedOutput": expected },
                "rawOutput": { field: expected },
            }),
        );
        assert_matches(&tool_call.data["rawOutput"], &json!({ field: expected }));
        assert!(normalized.to_json().to_string().len() < 20_000);
        assert!(raw_payload.to_string().len() < 10_000);
        assert!(!raw_payload.to_string().contains("formatted_output"));
    }
}

#[test]
fn knows_whether_a_tool_outlives_the_prompt() {
    let started = command_started()["update"].clone();
    for (name, update, outlives) in [
        ("a command", started.clone(), true),
        (
            "a daemon",
            with(
                &started,
                json!({ "rawInput": { "CommandLine": "serve", "IsDaemon": true } }),
            ),
            false,
        ),
        // agy 1.5.13 keeps this call in progress until the wake fires.
        (
            "a scheduled wake",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_4902666363527503248",
                "status": "in_progress",
                "kind": "other",
                "title": "Run schedule",
                "rawInput": { "DurationSeconds": 30, "Prompt": "Reply only with the word DONE." },
            }),
            true,
        ),
        (
            "another native tool",
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_other",
                "status": "in_progress",
                "kind": "other",
                "title": "Run list_dir",
                "rawInput": { "DirectoryPath": "/workspace" },
            }),
            false,
        ),
    ] {
        let (tool_call, _) =
            parse_tool_update(json!({ "sessionId": "session-1", "update": update }));
        assert_eq!(
            antigravity_tool_outlives_prompt(&normalize_antigravity_tool_call(tool_call)),
            outlives,
            "{name}"
        );
    }
}

#[test]
fn keeps_the_start_of_a_long_command_line_where_the_program_and_target_are() {
    let head = "cat > notes.md <<'EOF'";
    let command_line = format!("{head}\n{}EOF", "note line\n".repeat(1_000));
    let (tool_call, _) = parse_tool_update(with_update(
        &command_started(),
        json!({ "rawInput": { "CommandLine": command_line } }),
    ));
    let tool_call = normalize_antigravity_tool_call(tool_call);
    let command = tool_call.command.unwrap();
    assert!(command.starts_with(head));
    assert!(!command.contains("[Earlier output truncated]"));
    assert!(
        tool_call.data["rawInput"]["CommandLine"]
            .as_str()
            .unwrap()
            .starts_with(head)
    );
}

#[test]
fn keeps_command_input_and_output_valid_unicode_when_cut() {
    let tail = format!("{}build completed\r\n", "x".repeat(7_982));
    let output = format!("Command output:\nprefix\r\n🚀{tail}");
    let expected = format!("[Earlier output truncated]\n\n{tail}");
    let head = "x".repeat(7_999);
    let expected_command = format!("{head}\n\n[Command truncated]");
    let (tool_call, _) = parse_tool_update(with_update(
        &command_completed(),
        json!({
            "rawInput": { "CommandLine": format!("{head}🚀 --flag") },
            "rawOutput": { "output": output, "exit_code": 0 },
            "content": [{ "type": "content", "content": { "type": "text", "text": output } }],
        }),
    ));
    let tool_call = normalize_antigravity_tool_call(tool_call);
    assert_eq!(
        tool_call.command.as_deref(),
        Some(expected_command.as_str())
    );
    assert_matches(
        &Value::Object(tool_call.data),
        &json!({
            "rawInput": { "CommandLine": expected_command },
            "rawOutput": { "output": expected },
            "content": [{ "content": { "text": expected.trim_end() } }],
        }),
    );
}

#[test]
fn removes_inline_images_while_preserving_valid_tool_content_and_the_local_image_path() {
    let inline_image = "inline-image-bytes".repeat(50_000);
    let notification = json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "image-1",
            "status": "completed",
            "rawOutput": {
                "imageName": "result",
                "imagePath": "file:///workspace/brain/result%20image.png",
            },
            "content": [
                { "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": inline_image } },
                { "type": "content", "content": { "type": "text", "text": "Saved the image." } },
                { "type": "diff", "path": "/workspace/note.txt", "oldText": "old", "newText": "new" },
            ],
        },
    });
    let normalized = normalize_antigravity_session_update(notification);
    assert!(!normalized.to_string().contains("inline-image-bytes"));
    assert_matches(
        &normalized["update"],
        &json!({ "content": [
            { "type": "content", "content": { "type": "text", "text": "Saved the image." } },
            { "type": "diff", "path": "/workspace/note.txt", "oldText": "old", "newText": "new" },
        ] }),
    );
    let (tool_call, _) = parse_tool_update(normalized);
    assert_eq!(
        normalize_antigravity_tool_call(tool_call).data["imagePath"],
        json!("/workspace/brain/result image.png")
    );
}

#[test]
fn keeps_bounded_screenshot_bytes_from_tern_mcp_tool_results() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    let too_large = "A".repeat(MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH + 4);
    let notification = json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "shot-1",
            "status": "completed",
            "rawOutput": { "content": [
                { "type": "image", "mimeType": "image/png", "data": png },
                { "type": "image", "mimeType": "image/png", "data": too_large },
                { "type": "text", "text": json!({ "url": "https://example.test/" }).to_string() },
            ] },
            "content": [
                { "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": png } },
            ],
        },
    });
    let normalized = normalize_antigravity_session_update(notification);
    let (tool_call, _) = parse_tool_update(normalized.clone());
    assert_eq!(
        json!(tool_output_images(&tool_call.data["rawOutput"])),
        json!([{ "mimeType": "image/png", "data": png }, { "mimeType": "image/png" }])
    );
    assert_matches(
        &normalized["update"],
        &json!({ "content": [
            { "type": "content", "content": { "type": "image", "mimeType": "image/png", "data": png } },
        ] }),
    );
}

#[test]
fn keeps_every_path_a_file_change_names_or_none() {
    let diffs = (0..5)
        .map(|index| {
            json!({ "type": "diff", "path": format!("/workspace/a{index}.ts"), "newText": "a".repeat(9_000) })
        })
        .chain([json!({ "type": "diff", "path": "/elsewhere/b.ts", "newText": "b" })])
        .collect::<Vec<_>>();
    for (part, update) in [
        (
            "a diff after others whose text uses up the size limit",
            json!({ "content": diffs }),
        ),
        (
            "a diff whose path is longer than the size limit",
            json!({ "content": [{
                "type": "diff",
                "path": format!("/elsewhere/{}/b.ts", "d".repeat(9_000)),
                "newText": "b",
            }] }),
        ),
        (
            "a raw input path after text that uses up the size limit",
            json!({ "rawInput": {
                "first": "a".repeat(8_000),
                "parts": vec!["a".repeat(8_000); 8],
                "file_path": "/elsewhere/b.ts",
            } }),
        ),
        (
            "a raw input path longer than the size limit",
            json!({ "rawInput": { "path": format!("/elsewhere/{}/b.ts", "d".repeat(9_000)) } }),
        ),
    ] {
        let notification = json!({
            "sessionId": "session-1",
            "update": with(
                &json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "edit-1",
                    "title": "Edit files",
                    "kind": "edit",
                    "status": "pending",
                }),
                update.clone(),
            ),
        });
        let sent = acp_changed_paths_of_tool_call(&update);
        let normalized = normalize_antigravity_session_update(notification);
        let kept = acp_changed_paths_of_tool_call(&normalized["update"]);
        assert_ne!(sent, AcpChangedPaths::Unknown, "{part}");
        if kept != AcpChangedPaths::Unknown {
            assert_eq!(kept, sent, "{part}");
        }
    }
}

#[test]
fn only_promotes_local_image_references() {
    for (image_path, expected) in [
        ("/workspace/result.png", Some("/workspace/result.png")),
        ("C:\\work\\result.png", Some("C:\\work\\result.png")),
        ("file:///C:/work/result.png", Some("C:/work/result.png")),
        ("https://example.com/result.png", None),
        ("file://another-host/result.png", None),
        ("data:image/png;base64,AAAA", None),
    ] {
        let tool_call = normalize_antigravity_tool_call(state(json!({
            "toolCallId": "image-1",
            "data": { "rawOutput": { "imagePath": image_path } },
        })));
        assert_eq!(
            tool_call.data.get("imagePath").and_then(Value::as_str),
            expected,
            "{image_path}"
        );
    }
}

#[test]
fn bounds_nested_tool_data_and_drops_image_blobs_and_data_urls() {
    let payload = sanitize_antigravity_tool_payload(&json!({ "rawOutput": {
        "text": "a".repeat(100_000),
        "result": { "mimeType": "image/png", "blob": "image-blob".repeat(100_000) },
        "image": { "type": "image", "data": "inline-image".repeat(100_000) },
        "uri": "data:image/png;base64,inline-data-url",
    } }));
    let serialized = json!(payload).to_string();
    assert!(serialized.len() < 9_000);
    assert!(!serialized.contains("image-blob"));
    assert!(!serialized.contains("inline-image"));
    assert!(!serialized.contains("inline-data-url"));

    // Leave three UTF-16 units for the retained output.
    let mut raw_output = serde_json::Map::new();
    for index in 0..7 {
        raw_output.insert(index.to_string(), json!("x".repeat(8_000)));
    }
    raw_output.insert("tail".to_owned(), json!("x".repeat(7_997)));
    let payload = sanitize_antigravity_tool_payload(&json!({
        "rawOutput": raw_output,
        "item": { "aggregatedOutput": "🚀ok" },
    }));
    assert_matches(
        &payload.unwrap(),
        &json!({ "item": { "aggregatedOutput": "[Earlier output truncated]\n\nok" } }),
    );
}
