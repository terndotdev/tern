//! `packages/shared/src/toolOutput.test.ts`.

use serde_json::{Value, json};

use super::*;

fn compact(value: Value) -> Option<Value> {
    compact_dynamic_tool_output(Some(&value))
}

#[test]
fn extracts_ids_through_the_mcp_result_envelopes_used_by_tern_summaries() {
    let metadata = json!({ "threadId": "thread-1", "messageId": "message-1" });
    let body = json!({
        "threadId": "thread-1",
        "messageId": "message-1",
        "response": "Private response body",
    });
    let text = body.to_string();
    for value in [
        body.clone(),
        json!({ "structuredContent": body, "content": "Ignored alternative body" }),
        json!([{ "type": "text", "text": text }]),
        json!({ "content": [{ "text": { "text": text } }], "isError": false }),
        Value::String(text.clone()),
    ] {
        assert_eq!(compact(value), Some(metadata.clone()));
    }
}

#[test]
fn keeps_a_send_to_user_message_up_to_its_limit_even_in_3_byte_characters() {
    let longest = "\u{754C}".repeat(SEND_TO_USER_MAX_LENGTH);
    for sent_message in ["Draft:\n\n> Hi Sam,", longest.as_str()] {
        let text = json!({ "sentMessage": sent_message, "message": "Shown to the user." });
        assert_eq!(
            compact(json!([{ "type": "text", "text": text.to_string() }])),
            Some(json!({ "sentMessage": sent_message })),
        );
    }
    assert_eq!(
        compact(json!({ "sentMessage": format!("{longest}\u{754C}") })),
        None
    );
    let output = Value::String(
        json!({ "sentMessage": "Draft", "message": "Shown to the user." }).to_string(),
    );
    assert_eq!(
        sent_message_from_tool_item(Some("execute"), Some(&output)).as_deref(),
        Some("Draft")
    );
    assert_eq!(
        compact_tern_mcp_tool_output(Some("t3-code.send_to_user"), Some(&output)),
        Some(json!({ "sentMessage": "Draft" })),
    );
    assert_eq!(
        compact_tern_mcp_tool_output(
            Some("t3-code.preview_recording_stop"),
            Some(
                &json!({ "structuredContent": { "id": "thread-rec-1", "path": "/tmp/rec.webm" } })
            ),
        ),
        Some(json!({ "id": "thread-rec-1" })),
    );
    assert_eq!(
        compact_tern_mcp_tool_output(
            Some("t3-code.preview_recording_stop"),
            Some(&json!({ "isError": true, "id": "ignored" })),
        ),
        Some(json!({ "isError": true })),
    );
    assert_eq!(
        compact_tern_mcp_tool_output(Some("other.send_to_user"), Some(&output)),
        None
    );
}

#[test]
fn keeps_nested_thread_identity_and_scalar_task_ids_without_result_bodies() {
    let output = json!({
        "thread": { "threadId": "thread-1", "messages": ["Private message"] },
        "taskId": "task-1",
        "scheduledTaskId": "scheduled-1",
        "status": "failed",
        "summary": "A child failed; the tool itself succeeded.",
        "unlinked": [{ "repository": "acme/app", "state": "merged", "numbers": [1] }],
        "unlinkedCount": 1,
        "linkedCount": 2,
    });
    let compacted = compact(output).unwrap();
    assert_eq!(
        compacted,
        json!({
            "thread": { "threadId": "thread-1" },
            "taskId": "task-1",
            "scheduledTaskId": "scheduled-1",
            "linkedCount": 2,
            "unlinkedCount": 1,
        })
    );
    // Upstream's key order: ids, counts, then the nested thread.
    assert_eq!(
        compacted.to_string(),
        r#"{"taskId":"task-1","scheduledTaskId":"scheduled-1","linkedCount":2,"unlinkedCount":1,"thread":{"threadId":"thread-1"}}"#
    );
}

#[test]
fn keeps_explicit_envelope_failure_while_dropping_error_text_and_arbitrary_output() {
    for failure in [
        json!({ "isError": true }),
        json!({ "is_error": true }),
        json!({ "_tag": "OrchestratorMcpFailure" }),
        json!({ "error": { "message": "Private error" } }),
    ] {
        let mut value = failure.as_object().unwrap().clone();
        value.insert(
            "structuredContent".to_owned(),
            json!({ "threadId": "thread-1", "error": "Private details" }),
        );
        assert_eq!(
            compact(Value::Object(value)),
            Some(json!({ "isError": true, "threadId": "thread-1" })),
        );
    }
    assert_eq!(compact(json!("Private plain text")), None);
    assert_eq!(
        compact(json!({ "result": { "body": "Private result" } })),
        None
    );
}

#[test]
fn uses_the_first_result_data_but_combines_explicit_failure_flags_across_content_blocks() {
    let compacted = compact(json!([
        { "text": json!({ "threadId": "first" }).to_string() },
        { "text": json!({ "threadId": "second", "isError": true, "error": "Private error" }).to_string() },
    ]))
    .unwrap();
    assert_eq!(
        compacted.to_string(),
        r#"{"isError":true,"threadId":"first"}"#
    );
    assert_eq!(
        compact(json!([
            { "text": "{}" },
            { "text": json!({ "threadId": "second" }).to_string() },
        ])),
        None
    );
}

#[test]
fn keeps_complete_thread_creation_batches_and_rollback_markers_without_row_bodies() {
    assert_eq!(
        compact(json!({
            "threads": [
                { "threadId": "created", "status": "running", "messages": ["Private message"] },
                { "threadId": "reverted", "status": "rolled_back", "error": "Private error" },
                { "status": "rolled_back" },
            ],
        })),
        Some(json!({
            "threads": [
                { "threadId": "created" },
                { "threadId": "reverted", "status": "rolled_back" },
                { "status": "rolled_back" },
            ],
        })),
    );
    assert_eq!(
        compact(json!({ "threadId": "reverted", "status": "rolled_back" })),
        Some(json!({ "threadId": "reverted", "status": "rolled_back" })),
    );
    assert_eq!(
        compact(json!({ "threads": [] })),
        Some(json!({ "threads": [] }))
    );
}

#[test]
fn omits_incomplete_or_oversized_creation_evidence_instead_of_returning_a_partial_count() {
    let long_ids: Vec<Value> = (0..100)
        .map(|index| json!({ "threadId": format!("{index:x<256}") }))
        .collect();
    for threads in [
        json!([{ "threadId": "known" }, { "title": "No confirmed ID" }]),
        Value::Array(
            (0..101)
                .map(|index| json!({ "threadId": format!("thread-{index}") }))
                .collect(),
        ),
        Value::Array(long_ids),
        json!([{ "threadId": "x".repeat(257) }]),
    ] {
        assert_eq!(
            compact(json!({
                "threadId": "must-not-be-counted-as-one",
                "status": "rolled_back",
                "taskId": "task-1",
                "threads": threads,
            })),
            Some(json!({ "taskId": "task-1" })),
        );
    }
    let normal_batch = json!({
        "threads": (0..100)
            .map(|index| json!({ "threadId": format!("00000000-0000-4000-8000-{index:012}") }))
            .collect::<Vec<_>>(),
    });
    let compacted = compact(normal_batch.clone());
    assert_eq!(compacted, Some(normal_batch));
    assert!(compacted.unwrap().to_string().len() <= 8_192);
}

#[test]
fn bounds_parsing_and_envelope_scanning_while_preserving_an_outer_failure_marker() {
    let oversized = json!({ "threadId": "hidden", "body": "\u{1F604}".repeat(5_000) }).to_string();
    for content in [
        Value::String("x".repeat(1_000_000)),
        Value::String(oversized),
        Value::Array(
            (0..33)
                .map(|_| json!({ "text": json!({ "threadId": "hidden" }).to_string() }))
                .collect(),
        ),
        json!({ "content": { "content": { "content": { "content": { "threadId": "too-deep" } } } } }),
    ] {
        assert_eq!(
            compact(json!({ "isError": true, "content": content })),
            Some(json!({ "isError": true })),
        );
    }
    assert_eq!(
        compact(json!({ "threadId": "known", "body": "x".repeat(1_000_000) })),
        Some(json!({ "threadId": "known" })),
    );
}

#[test]
fn keeps_pull_request_summary_outcomes_without_private_details() {
    assert_eq!(
        compact(json!({
            "number": 42,
            "url": "https://github.com/acme/app/pull/42",
            "created": false,
            "state": "merged",
        })),
        Some(json!({ "created": false, "state": "merged" })),
    );
    assert_eq!(
        compact(json!({
            "guides": [
                { "number": 1, "outcome": "started", "detail": null },
                { "number": 2, "outcome": "failed", "detail": "Private error" },
            ],
            "checks": [{ "name": "external", "rerun": false, "detail": "Private refusal" }],
        })),
        Some(json!({
            "guides": [{ "outcome": "started" }, { "outcome": "failed" }],
            "checks": [{ "rerun": false }],
        })),
    );
    assert_eq!(
        compact(json!({
            "state": "draft",
            "guides": [{ "outcome": "started" }, { "outcome": "unknown" }],
            "checks": [{ "rerun": true }, { "name": "missing-rerun" }],
        })),
        None
    );
}

#[test]
fn reads_the_rendered_page_and_app_only_from_the_tools_that_made_them() {
    let render = json!({
        "htmlRender": { "attachmentId": "page-1", "title": "  Chart  ", "height": 79.5, "heights": [[640, 900.4], [320, 3000]] },
    });
    let expected = json!({
        "attachmentId": "page-1",
        "title": "Chart",
        "height": 80,
        "heights": [[320, 2000], [640, 900]],
    });
    assert_eq!(
        html_render_from_tool_item(Some("t3-code.html_render"), Some(&render)),
        Some(expected.clone())
    );
    assert_eq!(
        html_render_from_tool_item(Some("execute"), Some(&render)),
        Some(expected)
    );
    assert_eq!(
        html_render_from_tool_item(Some("other.html_render"), Some(&render)),
        None
    );
    let app = json!({
        "ternMcpApp": { "attachmentId": "app-1", "server": "claude.ai Weather", "tool": "show map", "resourceUri": "ui://map" },
    });
    assert_eq!(
        mcp_app_from_tool_item(Some("mcp__claude_ai_Weather__show_map"), Some(&app))
            .map(|app| app["attachmentId"].clone()),
        Some(json!("app-1")),
    );
    assert!(mcp_app_from_tool_item(Some("claude.ai Weather.show map"), Some(&app)).is_some());
    assert_eq!(
        mcp_app_from_tool_item(Some("mcp__other__show_map"), Some(&app)),
        None
    );
}

#[test]
fn preserves_the_command_failure_phrases_across_shells_without_copying_the_output() {
    for text in [
        "FILE NOT FOUND",
        "No files found",
        "ENOENT",
        "No such file or directory",
        "CommandNotFoundException",
        "command not found",
        "Cannot find path 'a' because it does not exist",
        "The term 'example' is not recognized",
        "is not recognized as the name of a cmdlet",
        "A parameter cannot be found that matches parameter name",
        "<exited with exit code 2>",
        "Exited with exit code 1",
        "exit code: 127",
        "clean exit first, then ExIt CoDe: 3",
    ] {
        assert!(tool_output_indicates_failure(text), "{text}");
    }
}

#[test]
fn does_not_mark_successful_exit_codes_or_incomplete_failure_phrases() {
    for text in [
        "Done",
        "exit code: 0",
        "Exited with exit code 0",
        "cannot find path",
        "is not recognized",
        "exit",
        "not found",
        "the path cannot be found",
    ] {
        assert!(!tool_output_indicates_failure(text), "{text}");
    }
    assert!(command_indicates_failure(Some(1.0), None, Some("Done")));
    assert!(!command_indicates_failure(
        Some(0.0),
        Some(true),
        Some("ENOENT")
    ));
    assert!(command_indicates_failure(None, None, Some("ENOENT")));
}

fn mcp_image() -> Value {
    json!({ "type": "image", "data": "AAAA", "mimeType": "image/png" })
}

fn image(mime_type: &str, data: &str) -> ToolOutputImage {
    ToolOutputImage {
        mime_type: mime_type.to_owned(),
        data: Some(data.to_owned()),
    }
}

#[test]
fn finds_images_in_each_place_providers_store_them_in_order() {
    let claude_image = json!({
        "type": "image",
        "source": { "type": "base64", "media_type": "image/JPEG", "data": "BBBB" },
    });
    let text = json!({ "type": "text", "text": "{}" });
    assert_eq!(
        tool_output_images(&json!({ "content": [text, claude_image, mcp_image()] })),
        vec![image("image/jpeg", "BBBB"), image("image/png", "AAAA")],
    );
    assert_eq!(
        tool_output_images(&json!([mcp_image()])),
        vec![image("image/png", "AAAA")]
    );
    assert_eq!(
        tool_output_images(&mcp_image()),
        vec![image("image/png", "AAAA")]
    );
    let structured_content =
        json!({ "screenshot": { "mimeType": "image/png", "width": 728, "height": 354 } });
    let content = json!([text, mcp_image()]);
    let output = mcp_tool_result_output(Some(&content), Some(&structured_content)).unwrap();
    assert_eq!(
        tool_output_images(&output),
        vec![image("image/png", "AAAA")]
    );
    assert_eq!(
        output,
        json!({ "content": content, "structuredContent": structured_content })
    );
    assert_eq!(
        mcp_tool_result_output(Some(&json!([text])), Some(&structured_content)),
        Some(structured_content.clone()),
    );
    assert_eq!(
        mcp_tool_result_output(Some(&content), None),
        Some(content.clone())
    );
    assert_eq!(
        mcp_tool_result_output(Some(&json!([text])), Some(&json!({}))),
        Some(json!([text])),
    );
    assert_eq!(
        mcp_tool_result_output(Some(&json!([text])), Some(&json!([]))),
        Some(json!([text])),
    );
}

#[test]
fn skips_types_the_server_must_not_serve_inline() {
    assert_eq!(
        tool_output_images(&json!([
            { "type": "image", "data": "AAAA", "mimeType": "image/svg+xml" },
            { "type": "image", "data": "AAAA", "mimeType": "text/html" },
            { "type": "image", "source": { "type": "url", "url": "https://example.com/a.png" } },
        ])),
        vec![],
    );
}

#[test]
fn stops_after_the_first_few_images() {
    let blocks = Value::Array(vec![mcp_image(); 10_000]);
    assert_eq!(tool_output_images(&blocks).len(), MAX_TOOL_OUTPUT_IMAGES);
    assert_eq!(
        tool_output_image_blocks(&blocks).len(),
        MAX_TOOL_OUTPUT_IMAGES
    );
}

#[test]
fn omits_image_data_and_keeps_everything_else() {
    let value = json!({
        "isError": false,
        "content": [{ "type": "text", "text": "hi" }, mcp_image()],
        "structuredContent": null,
    });
    assert_eq!(
        omit_tool_output_image_data(&value).to_string(),
        r#"{"isError":false,"content":[{"type":"text","text":"hi"},{"type":"image","mimeType":"image/png"}],"structuredContent":null}"#
    );
    assert_eq!(
        omit_tool_output_image_data(&mcp_image()),
        json!({ "type": "image", "mimeType": "image/png" })
    );
}

#[test]
fn malformed_content_keeps_the_existing_output_precedence() {
    let malformed = json!({ "content": { "type": "image", "mimeType": "image/png" } });
    let structured = json!({ "answer": "ready" });
    assert!(tool_output_images(&malformed).is_empty());
    assert_eq!(omit_tool_output_image_data(&malformed), malformed);
    assert_eq!(
        mcp_tool_result_output(Some(&malformed), Some(&structured)),
        Some(structured.clone())
    );
    assert_eq!(
        mcp_tool_result_output(None, Some(&structured)),
        Some(structured)
    );
    assert_eq!(
        mcp_tool_result_output(Some(&malformed), Some(&Value::Null)),
        Some(malformed)
    );
}
