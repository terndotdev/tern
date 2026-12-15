use serde_json::{Value, json};

use super::*;
use crate::model::emission::{
    AcpToolCallEmitDecisionInput, decide_tool_call_update_emission,
    tool_call_visible_output_changed,
};
use crate::model::js::utf16_len;
use crate::model::tool_call::merge_tool_call_state;

/// The events as upstream serializes them.
fn events_json(parsed: &ParsedSessionUpdate) -> String {
    let events: Vec<Value> = parsed.events.iter().map(event_json).collect();
    json!({ "events": events }).to_string()
}

fn event_json(event: &AcpParsedSessionEvent) -> Value {
    match event {
        AcpParsedSessionEvent::ToolCallUpdated {
            tool_call,
            raw_payload,
        } => {
            json!({ "_tag": "ToolCallUpdated", "toolCall": tool_call.to_json(), "rawPayload": raw_payload })
        }
        AcpParsedSessionEvent::UsageUpdated { usage, raw_payload } => {
            json!({ "_tag": "UsageUpdated", "usage": usage, "rawPayload": raw_payload })
        }
        AcpParsedSessionEvent::SessionInfoUpdated {
            metadata,
            raw_payload,
        } => {
            json!({ "_tag": "SessionInfoUpdated", "metadata": metadata, "rawPayload": raw_payload })
        }
        AcpParsedSessionEvent::NoticeReceived {
            severity,
            title,
            description,
            raw_payload,
        } => {
            let mut out = json!({ "_tag": "NoticeReceived", "severity": severity, "title": title });
            if let Some(description) = description {
                out["description"] = json!(description);
            }
            out["rawPayload"] = raw_payload.clone();
            out
        }
        other => panic!("not rendered: {other:?}"),
    }
}

fn parse(update: Value) -> ParsedSessionUpdate {
    parse_session_update_event(&json!({ "sessionId": "session-1", "update": update }))
}

fn tool_call(update: Value) -> AcpToolCallState {
    match parse(update).events.into_iter().next() {
        Some(AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. }) => tool_call,
        other => panic!("expected a tool call update, got {other:?}"),
    }
}

fn raw_payload(parsed: &ParsedSessionUpdate) -> &Value {
    match &parsed.events[0] {
        AcpParsedSessionEvent::ToolCallUpdated { raw_payload, .. } => raw_payload,
        other => panic!("expected a tool call update, got {other:?}"),
    }
}

fn emits(previous: &AcpToolCallState, next: &AcpToolCallState) -> bool {
    decide_tool_call_update_emission(AcpToolCallEmitDecisionInput {
        previous: Some(previous),
        next,
        last_emitted_detail_length: Some(0),
        skipped_since_emit: 0,
    })
    .emit
}

#[test]
fn projects_tool_call_updates_as_upstream_serializes_them() {
    let created = parse(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "tool-1",
        "title": "Terminal",
        "kind": "execute",
        "status": "pending",
        "rawInput": { "executable": "bun", "args": ["run", "typecheck"] },
        "content": [{ "type": "content", "content": { "type": "text", "text": "Running checks" } }],
    }));
    assert_eq!(
        events_json(&created),
        r#"{"events":[{"_tag":"ToolCallUpdated","toolCall":{"toolCallId":"tool-1","kind":"execute","title":"Ran command","status":"pending","command":"bun run typecheck","detail":"bun run typecheck","data":{"toolCallId":"tool-1","kind":"execute","title":"Terminal","command":"bun run typecheck","rawInput":{"executable":"bun","args":["run","typecheck"]},"content":[{"type":"content","content":{"type":"text","text":"Running checks"}}]}},"rawPayload":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call","toolCallId":"tool-1","title":"Terminal","kind":"execute","status":"pending","rawInput":{"executable":"bun","args":["run","typecheck"]},"content":[{"type":"content","content":{"type":"text","text":"Running checks"}}]}}}]}"#
    );
    let updated = tool_call(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "tool-1",
        "status": "completed",
        "rawOutput": { "exitCode": 0 },
    }));
    let AcpParsedSessionEvent::ToolCallUpdated {
        tool_call: first, ..
    } = &created.events[0]
    else {
        unreachable!();
    };
    let merged = merge_tool_call_state(Some(first), &updated);
    assert_eq!(merged.status, Some(AcpToolCallStatus::Completed));
    assert_eq!(merged.title.as_deref(), Some("Ran command"));
    assert_eq!(merged.detail.as_deref(), Some("bun run typecheck"));
    assert_eq!(merged.command.as_deref(), Some("bun run typecheck"));

    let edit = parse(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "e-1",
        "title": "Edit src/a.ts",
        "kind": "edit",
        "status": "in_progress",
        "rawInput": { "file_path": "/w/src/a.ts", "old_string": "x", "new_string": "y" },
        "content": [
            { "type": "diff", "path": "/w/src/a.ts", "oldText": "x", "newText": "y" },
            { "type": "terminal", "terminalId": "t1" },
            { "type": "_tern_unknown", "originalType": " chart ", "raw": { "a": 1 } },
        ],
        "rawOutput": { "stdout": "ok", "exitCode": 0 },
    }));
    assert_eq!(
        events_json(&edit),
        r#"{"events":[{"_tag":"ToolCallUpdated","toolCall":{"toolCallId":"e-1","kind":"edit","title":"Changed files","status":"inProgress","detail":"/w/src/a.ts","data":{"toolCallId":"e-1","kind":"edit","title":"Edit src/a.ts","rawInput":{"file_path":"/w/src/a.ts","old_string":"x","new_string":"y"},"rawOutput":{"stdout":"ok","exitCode":0},"content":[{"type":"diff","path":"/w/src/a.ts","oldText":"x","newText":"y"},{"type":"terminal","terminalId":"t1"},{"type":"_tern_unknown","originalType":"chart","raw":null}],"locations":[{"path":"/w/src/a.ts"}]},"changedPaths":"unknown"},"rawPayload":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call","toolCallId":"e-1","title":"Edit src/a.ts","kind":"edit","status":"in_progress","rawInput":{"file_path":"/w/src/a.ts","old_string":"x","new_string":"y"},"content":[{"type":"diff","path":"/w/src/a.ts","oldText":"x","newText":"y"},{"type":"terminal","terminalId":"t1"},{"type":"_tern_unknown","originalType":"chart","raw":null}],"rawOutput":{"stdout":"ok","exitCode":0}}}}]}"#
    );

    let generic = parse(
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "g-1", "status": "in_progress" }),
    );
    assert_eq!(
        events_json(&generic),
        r#"{"events":[{"_tag":"ToolCallUpdated","toolCall":{"toolCallId":"g-1","status":"inProgress","data":{"toolCallId":"g-1"}},"rawPayload":{"sessionId":"session-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"g-1","status":"in_progress"}}}]}"#
    );
}

#[test]
fn ends_a_tool_call_reported_as_cancelled() {
    let call = |kind: &str, status: &str| {
        tool_call(json!({
            "sessionUpdate": kind, "toolCallId": "tool-1", "title": "Run `sleep 60`", "kind": "execute", "status": status,
        }))
    };
    let running = call("tool_call", "in_progress");
    let cancelled = merge_tool_call_state(Some(&running), &call("tool_call_update", "cancelled"));
    assert_eq!(cancelled.status, Some(AcpToolCallStatus::Failed));
    assert!(emits(&running, &cancelled));
}

#[test]
fn clears_prior_locations_when_an_update_replaces_them() {
    let call = |locations: Option<Value>| {
        let mut update = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "read-1" });
        if let Some(locations) = locations {
            update["locations"] = locations;
        }
        tool_call(update)
    };
    let created = call(Some(json!([{ "path": "README" }])));
    assert_eq!(
        merge_tool_call_state(Some(&created), &call(None)).data["locations"],
        json!([{ "path": "README" }])
    );
    let cleared = merge_tool_call_state(Some(&created), &call(Some(json!([]))));
    assert_eq!(cleared.data["locations"], json!([]));
    assert_eq!(
        merge_tool_call_state(Some(&created), &call(Some(Value::Null))).data["locations"],
        json!([])
    );
    assert!(emits(&created, &cleared));
    assert!(tool_call_visible_output_changed(&created, &cleared));
    let relocated = merge_tool_call_state(
        Some(&cleared),
        &call(Some(json!([{ "path": "/workspace/src/app.ts" }]))),
    );
    assert!(emits(&cleared, &relocated));
    assert!(tool_call_visible_output_changed(&cleared, &relocated));
    let repeated = merge_tool_call_state(
        Some(&relocated),
        &call(Some(json!([{ "path": "/workspace/src/app.ts" }]))),
    );
    assert!(!emits(&relocated, &repeated));
    assert!(!tool_call_visible_output_changed(&relocated, &repeated));
}

#[test]
fn clears_explicitly_nulled_fields_and_replaces_raw_input() {
    let created = tool_call(json!({
        "sessionUpdate": "tool_call",
        "toolCallId": "call-1",
        "name": "old-name",
        "title": "Old title",
        "kind": "read",
        "status": "in_progress",
        "content": [{ "type": "content", "content": { "type": "text", "text": "old output" } }],
        "rawInput": { "path": "old.txt", "obsolete": true },
        "_meta": { "old": true },
        "locations": [{ "path": " /a/b.ts ", "line": 3 }],
    }));
    assert_eq!(
        created.to_json().to_string(),
        r#"{"toolCallId":"call-1","kind":"read","title":"Read /a/b.ts","status":"inProgress","data":{"toolCallId":"call-1","name":"old-name","kind":"read","title":"Old title","rawInput":{"path":"old.txt","obsolete":true},"meta":{"old":true},"content":[{"type":"content","content":{"type":"text","text":"old output"}}],"locations":[{"path":"/a/b.ts","line":3},{"path":"old.txt"}]},"changedPaths":[" /a/b.ts ","old.txt"]}"#
    );
    let replaced = tool_call(
        json!({ "sessionUpdate": "tool_call_update", "toolCallId": "call-1", "rawInput": { "path": "new.txt" } }),
    );
    assert_eq!(
        merge_tool_call_state(Some(&created), &replaced).data["rawInput"],
        json!({ "path": "new.txt" })
    );
    let nulled = tool_call(json!({
        "sessionUpdate": "tool_call_update",
        "toolCallId": "call-1",
        "name": null, "title": null, "kind": null, "status": null, "content": null, "rawInput": null, "_meta": null,
    }));
    assert_eq!(
        nulled.to_json().to_string(),
        r#"{"toolCallId":"call-1","data":{"toolCallId":"call-1","name":null,"title":null,"kind":null,"status":null,"content":null,"rawInput":null,"meta":null}}"#
    );
    let cleared = merge_tool_call_state(Some(&created), &nulled);
    assert_eq!(
        cleared.to_json().to_string(),
        r#"{"toolCallId":"call-1","data":{"toolCallId":"call-1","locations":[{"path":"/a/b.ts","line":3},{"path":"old.txt"}]},"changedPaths":[" /a/b.ts ","old.txt"]}"#
    );
}

#[test]
fn projects_plans() {
    let legacy =
        |entries: Value| parse(json!({ "sessionUpdate": "plan", "entries": entries })).events;
    let plan_of = |events: &[AcpParsedSessionEvent]| match &events[0] {
        AcpParsedSessionEvent::PlanUpdated { payload, .. } => payload.clone(),
        other => panic!("expected a plan, got {other:?}"),
    };
    let steps = plan_of(&legacy(json!([
        { "content": " Inspect state ", "priority": "high", "status": "completed" },
        { "content": "", "priority": "medium", "status": "in_progress" },
    ])));
    assert_eq!(
        steps,
        AcpPlanUpdate::Items {
            native_plan_id: "legacy".to_owned(),
            explanation: None,
            plan: vec![
                AcpPlanStep {
                    step: "Inspect state".to_owned(),
                    status: AcpPlanStepStatus::Completed
                },
                AcpPlanStep {
                    step: "Step 2".to_owned(),
                    status: AcpPlanStepStatus::InProgress
                },
            ],
        }
    );
    // An empty plan clears the previous entries.
    assert_eq!(
        plan_of(&legacy(json!([]))),
        AcpPlanUpdate::Items {
            native_plan_id: "legacy".to_owned(),
            explanation: None,
            plan: vec![]
        }
    );
    let update = |plan: Value| {
        plan_of(&parse(json!({ "sessionUpdate": "plan_update", "plan": plan })).events)
    };
    assert_eq!(
        update(json!({ "type": "items", "planId": "plan-1", "entries": [
            { "content": " Inspect schema ", "priority": "high", "status": "completed" },
            7,
            { "content": "Ship integration", "priority": "high" },
        ] })),
        AcpPlanUpdate::Items {
            native_plan_id: "plan-1".to_owned(),
            explanation: None,
            plan: vec![
                AcpPlanStep {
                    step: "Inspect schema".to_owned(),
                    status: AcpPlanStepStatus::Completed
                },
                AcpPlanStep {
                    step: "Ship integration".to_owned(),
                    status: AcpPlanStepStatus::Pending
                },
            ],
        }
    );
    assert_eq!(
        update(json!({ "type": "markdown", "planId": "plan-markdown", "content": "# Ship it" })),
        AcpPlanUpdate::Markdown {
            native_plan_id: "plan-markdown".to_owned(),
            markdown: "# Ship it".to_owned()
        }
    );
    assert_eq!(
        update(
            json!({ "type": "file", "planId": "plan-file", "uri": "file:///workspace/PLAN.md" })
        ),
        AcpPlanUpdate::File {
            native_plan_id: "plan-file".to_owned(),
            uri: "file:///workspace/PLAN.md".to_owned()
        }
    );
    assert_eq!(
        update(json!({ "type": "diagram", "planId": "plan-future", "nodes": [] })),
        AcpPlanUpdate::Unknown {
            native_plan_id: "plan-future".to_owned(),
            content_type: "diagram".to_owned()
        }
    );
    assert!(parse(json!({ "sessionUpdate": "plan_update", "plan": { "type": "items", "planId": " ", "entries": [] } })).events.is_empty());
    assert_eq!(
        plan_of(&parse(json!({ "sessionUpdate": "plan_removed", "planId": "plan-1" })).events),
        AcpPlanUpdate::Removed {
            native_plan_id: "plan-1".to_owned()
        }
    );
}

#[test]
fn projects_messages_usage_metadata_notices_and_unknown_updates() {
    let content = parse(
        json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hello from acp" } }),
    );
    assert_eq!(
        content.events,
        [AcpParsedSessionEvent::ContentDelta {
            item_id: None,
            message_id: None,
            text: "hello from acp".to_owned(),
            raw_payload: json!({ "sessionId": "session-1", "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hello from acp" } } }),
        }]
    );
    let link = parse(json!({
        "sessionUpdate": "agent_message_chunk",
        "messageId": "message-1",
        "content": { "type": "resource_link", "name": "report.txt", "title": "Report", "description": "Generated artifact", "uri": "file:///workspace/report.txt" },
    }));
    let AcpParsedSessionEvent::ContentDelta {
        message_id, text, ..
    } = &link.events[0]
    else {
        panic!("expected content");
    };
    assert_eq!(message_id.as_deref(), Some("message-1"));
    assert_eq!(
        text,
        "Report: Generated artifact\nfile:///workspace/report.txt"
    );
    assert!(parse(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "" } })).events.is_empty());
    let thought = parse(
        json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "hmm" } }),
    );
    assert!(
        matches!(&thought.events[0], AcpParsedSessionEvent::ThoughtDelta { text, .. } if text == "hmm")
    );

    let usage = parse(
        json!({ "sessionUpdate": "usage_update", "used": 2500, "size": 10000, "cost": { "amount": 0.42, "currency": " USD " } }),
    );
    assert_eq!(
        events_json(&usage),
        r#"{"events":[{"_tag":"UsageUpdated","usage":{"usedTokens":2500,"maxTokens":10000,"cost":{"amount":0.42,"currency":"USD"}},"rawPayload":{"sessionId":"session-1","update":{"sessionUpdate":"usage_update","used":2500,"size":10000,"cost":{"amount":0.42,"currency":" USD "}}}}]}"#
    );
    let info = parse(
        json!({ "sessionUpdate": "session_info_update", "title": null, "updatedAt": " 2026-08-23T00:00:00Z " }),
    );
    assert_eq!(
        events_json(&info),
        r#"{"events":[{"_tag":"SessionInfoUpdated","metadata":{"title":null,"updatedAt":"2026-08-23T00:00:00Z"},"rawPayload":{"sessionId":"session-1","update":{"sessionUpdate":"session_info_update","title":null,"updatedAt":" 2026-08-23T00:00:00Z "}}}]}"#
    );
    let notice = parse(
        json!({ "sessionUpdate": "notice", "severity": " ", "title": " Heads up ", "description": " " }),
    );
    assert_eq!(
        events_json(&notice),
        r#"{"events":[{"_tag":"NoticeReceived","severity":"info","title":"Heads up","rawPayload":{"sessionId":"session-1","update":{"sessionUpdate":"notice","severity":" ","title":" Heads up ","description":" "}}}]}"#
    );
    let unknown = parse(json!({
        "sessionUpdate": "_tern_unknown",
        "originalSessionUpdate": "timeline_update",
        "raw": { "sessionUpdate": "timeline_update", "entries": [] },
    }));
    assert!(
        matches!(&unknown.events[0], AcpParsedSessionEvent::UnknownUpdate { update_type, .. } if update_type == "timeline_update")
    );
    let idle = parse(
        json!({ "sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn" }),
    );
    assert!(idle.events.is_empty());
}

#[test]
fn projects_modes_and_config_options() {
    let mode = parse(json!({ "sessionUpdate": "current_mode_update", "currentModeId": " code " }));
    assert_eq!(mode.mode_id.as_deref(), Some("code"));
    assert_eq!(
        mode.events,
        [AcpParsedSessionEvent::ModeChanged {
            mode_id: "code".to_owned()
        }]
    );
    // A blank mode still reports the mode it set, as upstream does, without an event.
    let blank = parse(json!({ "sessionUpdate": "current_mode_update", "currentModeId": " " }));
    assert_eq!(blank.mode_id.as_deref(), Some(""));
    assert!(blank.events.is_empty());
    let options = json!([{
        "id": "mode", "name": "Mode", "type": "select", "category": "mode", "currentValue": "plan",
        "options": [{ "value": "plan", "name": "Plan" }],
    }]);
    let config =
        parse(json!({ "sessionUpdate": "config_option_update", "configOptions": options }));
    assert_eq!(config.mode_id.as_deref(), Some("plan"));
    assert_eq!(
        config.events[0],
        AcpParsedSessionEvent::ModeChanged {
            mode_id: "plan".to_owned()
        }
    );
    assert!(
        matches!(&config.events[1], AcpParsedSessionEvent::ConfigOptionsUpdated { config_options, .. } if config_options[..] == options.as_array().unwrap()[..])
    );
}

#[test]
fn projects_the_compaction_lifecycle() {
    let compacting = tool_call(
        json!({ "sessionUpdate": "compaction_update", "compactionId": "compact-1", "status": "in_progress" }),
    );
    assert_eq!(compacting.tool_call_id, "acp-compaction:compact-1");
    assert_eq!(compacting.kind.as_deref(), Some("think"));
    assert_eq!(compacting.title.as_deref(), Some("Compact context"));
    assert_eq!(compacting.status, Some(AcpToolCallStatus::InProgress));
    let compacted = tool_call(json!({
        "sessionUpdate": "compaction_update", "compactionId": "compact-1", "status": "completed",
        "summary": [{ "type": "text", "text": "Retained the implementation decisions." }],
    }));
    assert_eq!(compacted.status, Some(AcpToolCallStatus::Completed));
    assert_eq!(
        compacted.data["rawOutput"],
        "Retained the implementation decisions."
    );

    let draft = tool_call(json!({
        "sessionUpdate": "compaction_summary_chunk", "compactionId": "compact-1",
        "content": { "type": "text", "text": "Draft summary" },
    }));
    let finish = |summary: Option<Value>| {
        let mut update = json!({ "sessionUpdate": "compaction_update", "compactionId": "compact-1", "status": "completed" });
        if let Some(summary) = summary {
            update["summary"] = summary;
        }
        merge_tool_call_state(Some(&draft), &tool_call(update))
            .data
            .get("rawOutput")
            .cloned()
    };
    assert_eq!(finish(None), Some(json!("Draft summary")));
    assert_eq!(finish(Some(Value::Null)), None);
    assert_eq!(finish(Some(json!([]))), None);
    assert_eq!(finish(Some(json!([{ "type": "text", "text": "" }]))), None);

    let fail = |previous: &AcpToolCallState, patch: Value| {
        let mut update = json!({ "sessionUpdate": "compaction_update", "compactionId": "compact-1", "status": "failed" });
        update
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        merge_tool_call_state(Some(previous), &tool_call(update))
    };
    let fields = |state: &AcpToolCallState| {
        (
            state.data.get("rawOutput").cloned(),
            state.data.get("compactionError").cloned(),
        )
    };
    let failed = fail(
        &draft,
        json!({ "error": "Budget exhausted", "_meta": { "x": 1 } }),
    );
    assert_eq!(
        failed.to_json().to_string(),
        r#"{"toolCallId":"acp-compaction:compact-1","kind":"think","title":"Compact context","status":"failed","data":{"toolCallId":"acp-compaction:compact-1","kind":"think","title":"Compact context","rawOutput":"Draft summary","meta":{"x":1},"compactionError":"Budget exhausted"}}"#
    );
    let summary_cleared = fail(&failed, json!({ "summary": null }));
    let error_cleared = fail(&summary_cleared, json!({ "error": null }));
    assert_eq!(
        fields(&summary_cleared),
        (None, Some(json!("Budget exhausted")))
    );
    assert_eq!(fields(&error_cleared), (None, None));
    assert_eq!(
        fields(&fail(
            &draft,
            json!({ "summary": null, "error": "Budget exhausted" })
        )),
        (None, Some(json!("Budget exhausted")))
    );
}

mod output;
