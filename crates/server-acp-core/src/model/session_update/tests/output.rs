//! How a tool call's output is bounded and coalesced as updates stream in.

use super::*;

#[test]
fn bounds_an_oversized_cumulative_content_buffer_to_a_tail() {
    let huge: String = (0..2_000)
        .map(|i| format!("line {i}: {}", "x".repeat(50)))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(huge.len() > 60_000);
    let parsed = parse(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "kind": "other", "status": "in_progress",
        "content": [{ "type": "content", "content": { "type": "text", "text": huge } }],
    }));
    let AcpParsedSessionEvent::ToolCallUpdated {
        tool_call,
        raw_payload,
    } = &parsed.events[0]
    else {
        panic!("expected a tool call");
    };
    let detail = tool_call.detail.as_deref().expect("detail");
    assert_eq!(utf16_len(detail), 8_028);
    assert!(detail.starts_with("[Earlier output truncated]"));
    assert!(detail.ends_with(&huge[huge.len() - 100..]));
    let text = raw_payload["update"]["content"][0]["content"]["text"]
        .as_str()
        .unwrap();
    assert!(text.len() < 8_100);
}

#[test]
fn keeps_non_text_entries_in_order_when_bounding_text() {
    let tail = "y".repeat(25_000);
    let state = tool_call(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "kind": "edit", "status": "in_progress",
        "content": [
            { "type": "content", "content": { "type": "text", "text": "x".repeat(25_000) } },
            { "type": "diff", "path": "/repo/file.ts", "oldText": "before", "newText": "after" },
            { "type": "content", "content": { "type": "text", "text": tail } },
            { "type": "diff", "path": "/repo/other.ts", "oldText": "old", "newText": "new" },
            { "type": "content", "content": { "type": "text", "text": "   " } },
        ],
    }));
    let content = state.data["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    assert_eq!(
        content[0],
        json!({ "type": "diff", "path": "/repo/file.ts", "oldText": "before", "newText": "after" })
    );
    let text = content[1]["content"]["text"].as_str().unwrap();
    assert!(text.len() < 8_100);
    assert!(text.starts_with("[Earlier output truncated]\n\n"));
    assert!(text.ends_with(&tail[tail.len() - 100..]));
    assert_eq!(
        content[2],
        json!({ "type": "diff", "path": "/repo/other.ts", "oldText": "old", "newText": "new" })
    );
}

#[test]
fn bounds_whitespace_padded_text_even_when_the_trimmed_text_fits() {
    let padded = format!("{}ok{}", " ".repeat(40_000), " ".repeat(40_000));
    let parsed = parse(json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "kind": "other", "status": "in_progress",
        "content": [{ "type": "content", "content": { "type": "text", "text": padded } }],
    }));
    let AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } = &parsed.events[0] else {
        panic!("expected a tool call");
    };
    assert_eq!(tool_call.detail.as_deref(), Some("ok"));
    assert_eq!(tool_call.data["content"][0]["content"]["text"], "ok");
    assert_eq!(
        raw_payload(&parsed)["update"]["content"][0]["content"]["text"],
        "ok"
    );
}

#[test]
fn coalesces_rapid_cumulative_updates_of_a_redrawing_progress_bar() {
    let mut previous: Option<AcpToolCallState> = None;
    let mut last_emitted_detail_length: Option<usize> = None;
    let mut skipped_since_emit = 0;
    let mut emitted = 0;
    let mut largest_event = 0;
    let mut final_detail = None;
    let mut buffer = String::new();
    for i in 0..1_000 {
        buffer.push_str(&format!("frame {i}: {}\n", "#".repeat(50)));
        let parsed = parse(json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "kind": "other",
            "status": if i == 999 { "completed" } else { "in_progress" },
            "content": [{ "type": "content", "content": { "type": "text", "text": buffer } }],
        }));
        let AcpParsedSessionEvent::ToolCallUpdated {
            tool_call,
            raw_payload,
        } = &parsed.events[0]
        else {
            continue;
        };
        let merged = merge_tool_call_state(previous.as_ref(), tool_call);
        let decision = decide_tool_call_update_emission(AcpToolCallEmitDecisionInput {
            previous: previous.as_ref(),
            next: &merged,
            last_emitted_detail_length,
            skipped_since_emit,
        });
        skipped_since_emit = decision.skipped_since_emit;
        if decision.emit {
            emitted += 1;
            let bytes = json!({ "toolCall": merged.to_json(), "rawPayload": raw_payload })
                .to_string()
                .len();
            largest_event = largest_event.max(bytes);
            last_emitted_detail_length = merged.detail.as_deref().map(utf16_len);
            final_detail = merged.detail.clone();
        }
        previous = Some(merged);
    }
    assert_eq!(emitted, 114);
    assert!(largest_event < 25_000);
    assert!(
        final_detail
            .unwrap()
            .ends_with(&format!("frame 999: {}", "#".repeat(50)))
    );
}

#[test]
fn keeps_encoded_image_payloads_out_of_tool_calls() {
    let payload = "sensitive-base64-payload";
    let state = tool_call(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "tool-with-image",
        "title": "Generated image",
        "content": [{ "type": "content", "content": { "type": "image", "data": payload, "mimeType": "image/png", "uri": format!("data:image/png;base64,{payload}") } }],
    }));
    assert!(!state.to_json().to_string().contains(payload));
    assert_eq!(
        state.data["content"],
        json!([{ "type": "content", "content": { "type": "text", "text": "[ACP image (image/png)]" } }])
    );
}

#[test]
fn collects_embedded_terminal_ids_before_the_text_rewrite() {
    let ids = embedded_terminal_ids_from_session_update(&json!({
        "sessionId": "session-1",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_1",
            "status": "in_progress",
            "content": [
                { "type": "terminal", "terminalId": "t3-term-9" },
                { "type": "content", "content": { "type": "text", "text": "noise" } },
            ],
        },
    }));
    assert_eq!(
        ids,
        Some(EmbeddedTerminalIds {
            tool_call_id: "call_1".to_owned(),
            terminal_ids: vec!["t3-term-9".to_owned()]
        })
    );
    let none = embedded_terminal_ids_from_session_update(&json!({
        "sessionId": "session-1",
        "update": { "sessionUpdate": "tool_call", "toolCallId": "call_2", "title": "Tool", "status": "pending" },
    }));
    assert_eq!(none, None);
}
