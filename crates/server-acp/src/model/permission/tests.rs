use serde_json::json;

use super::*;
use crate::model::session_update::{AcpParsedSessionEvent, parse_session_update_event};
use crate::model::tool_call::merge_tool_call_state;
use crate::policy::acp_changed_paths_of_tool_call;

fn request(tool_call: Value) -> Value {
    json!({
        "sessionId": "session-1",
        "options": [{ "optionId": "allow-once", "name": "Allow once", "kind": "allow_once" }],
        "toolCall": tool_call,
    })
}

fn tracked_execute() -> AcpToolCallState {
    let mut data = Map::new();
    data.insert("toolCallId".to_owned(), json!("tool-1"));
    data.insert("title".to_owned(), json!("git status"));
    data.insert("rawInput".to_owned(), json!({ "command": "git status" }));
    AcpToolCallState {
        tool_call_id: "tool-1".to_owned(),
        kind: Some("execute".to_owned()),
        data,
        ..AcpToolCallState::default()
    }
}

/// The request as upstream serializes it.
fn request_json(parsed: &AcpPermissionRequest) -> String {
    let mut out = json!({ "kind": parsed.kind });
    if let Some(detail) = &parsed.detail {
        out["detail"] = json!(detail);
    }
    if let Some(tool_call) = &parsed.tool_call {
        out["toolCall"] = tool_call.to_json();
    }
    out.to_string()
}

#[test]
fn parses_loose_permission_requests() {
    let parsed = parse_permission_request(&request(json!({
        "toolCallId": "tool-1",
        "title": "`cat package.json`",
        "kind": "execute",
        "status": "pending",
        "content": [{ "type": "content", "content": { "type": "text", "text": "Not in allowlist" } }],
    })));
    assert_eq!(
        request_json(&parsed),
        r#"{"kind":"execute","detail":"cat package.json","toolCall":{"toolCallId":"tool-1","kind":"execute","title":"Ran command","status":"pending","command":"cat package.json","detail":"cat package.json","data":{"toolCallId":"tool-1","kind":"execute","title":"`cat package.json`","command":"cat package.json","content":[{"type":"content","content":{"type":"text","text":"Not in allowlist"}}]}}}"#
    );
    let blank = parse_permission_request(
        &json!({ "sessionId": "s", "options": [], "toolCall": { "toolCallId": " " } }),
    );
    assert_eq!(
        request_json(&blank),
        r#"{"kind":"unknown","detail":"Session s"}"#
    );
}

#[test]
fn keeps_the_edges_of_the_command_or_title_a_request_asks_about() {
    let detail = |tool_call: Value| {
        let mut tool_call = tool_call;
        tool_call["toolCallId"] = json!("tool-1");
        parse_permission_request(&request(tool_call)).detail
    };
    for end in ["\r", "\r\n", "\n\r", "\u{200D}", " "] {
        let expected = Some(format!("git status{end}"));
        assert_eq!(
            detail(
                json!({ "kind": "execute", "rawInput": { "command": format!("git status{end}") } })
            ),
            expected
        );
        assert_eq!(
            detail(
                json!({ "kind": "execute", "rawInput": { "command": ["git", format!("status{end}")] } })
            ),
            expected
        );
        assert_eq!(
            detail(
                json!({ "kind": "execute", "rawInput": { "executable": "git", "args": format!("status{end}") } })
            ),
            expected
        );
        assert_eq!(
            detail(json!({ "kind": "execute", "title": format!("Run `git status{end}`") })),
            expected
        );
        // A title shown as it was sent keeps its edges too.
        assert_eq!(
            detail(json!({ "kind": "other", "title": format!("Open example.test{end}") })),
            Some(format!("Open example.test{end}"))
        );
    }
    // The tool call itself keeps its trimmed command, and a blank command is still no command.
    let parsed = parse_permission_request(&request(
        json!({ "toolCallId": "tool-1", "kind": "execute", "rawInput": { "command": "\rgit status\r" } }),
    ));
    assert_eq!(parsed.detail.as_deref(), Some("\rgit status\r"));
    assert_eq!(
        parsed.tool_call.and_then(|call| call.command).as_deref(),
        Some("git status")
    );
    assert_eq!(
        detail(json!({ "kind": "execute", "rawInput": { "command": " \r\n" } })).as_deref(),
        Some("Ran command")
    );
}

#[test]
fn fills_an_id_only_request_from_its_tracked_tool_call() {
    let tracked = tracked_execute();
    let explicit = with_tracked_permission_tool_call(
        &request(json!({ "toolCallId": "tool-1", "kind": "read" })),
        Some(&tracked),
    );
    let parsed = parse_permission_request(&explicit);
    assert_eq!(parsed.kind, "read");
    assert_eq!(parsed.detail.as_deref(), Some("git status"));

    let cleared = with_tracked_permission_tool_call(
        &request(json!({ "toolCallId": "tool-1", "kind": null, "title": null, "rawInput": null })),
        Some(&tracked),
    );
    assert_eq!(parse_permission_request(&cleared).kind, "unknown");

    let filled = with_tracked_permission_tool_call(
        &json!({ "sessionId": "s", "options": [], "toolCall": { "toolCallId": "tool-1", "locations": null }, "_meta": { "a": 1 } }),
        Some(&tracked),
    );
    assert_eq!(
        filled.to_string(),
        r#"{"sessionId":"s","options":[],"toolCall":{"toolCallId":"tool-1","locations":null,"title":"git status","kind":"execute","rawInput":{"command":"git status"}},"_meta":{"a":1}}"#
    );
}

fn tracked_tool_call(updates: &[Value]) -> Option<AcpToolCallState> {
    let mut tracked: Option<AcpToolCallState> = None;
    for (index, update) in updates.iter().enumerate() {
        let mut full = if index == 0 {
            json!({ "sessionUpdate": "tool_call", "toolCallId": "tool-1", "title": "Edit", "kind": "edit" })
        } else {
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": "tool-1" })
        };
        full.as_object_mut()
            .unwrap()
            .extend(update.as_object().unwrap().clone());
        let parsed =
            parse_session_update_event(&json!({ "sessionId": "session-1", "update": full }));
        for event in parsed.events {
            if let AcpParsedSessionEvent::ToolCallUpdated { tool_call, .. } = event {
                tracked = Some(merge_tool_call_state(tracked.as_ref(), &tool_call));
            }
        }
    }
    tracked
}

fn id_only() -> Value {
    request(json!({ "toolCallId": "tool-1" }))
}

fn changed_paths_with(tracked: Option<&AcpToolCallState>, request: &Value) -> AcpChangedPaths {
    acp_changed_paths_of_tool_call(&with_tracked_changed_paths(request, tracked)["toolCall"])
}

fn paths(paths: &[&str]) -> AcpChangedPaths {
    AcpChangedPaths::Paths(paths.iter().map(|path| (*path).to_owned()).collect())
}

#[test]
fn gives_an_id_only_request_every_path_its_tool_call_named() {
    let tracked = tracked_tool_call(&[json!({
        "locations": [{ "path": "/work/a.ts", "line": 3 }],
        "content": [{ "type": "diff", "path": "/elsewhere/b.ts", "newText": "b" }],
        "rawInput": { "file_path": "/elsewhere/c.ts" },
    })]);
    assert_eq!(
        changed_paths_with(tracked.as_ref(), &id_only()),
        paths(&["/work/a.ts", "/elsewhere/b.ts", "/elsewhere/c.ts"])
    );
    let own = request(json!({ "toolCallId": "tool-1", "locations": [{ "path": "/work/d.ts" }] }));
    assert_eq!(
        changed_paths_with(tracked.as_ref(), &own),
        paths(&[
            "/work/d.ts",
            "/work/a.ts",
            "/elsewhere/b.ts",
            "/elsewhere/c.ts"
        ])
    );
    assert_eq!(with_tracked_changed_paths(&id_only(), None), id_only());
    let pathless = tracked_tool_call(&[json!({})]);
    assert_eq!(
        with_tracked_changed_paths(&id_only(), pathless.as_ref()),
        id_only()
    );
}

#[test]
fn reads_the_session_and_tool_call_of_a_dropped_notification() {
    let dropped = |update: Value, session_id: Value| {
        unread_tool_call_update(
            "session/update",
            &json!({ "sessionId": session_id, "update": update }),
        )
    };
    let read = |session: Option<&str>, tool: Option<&str>| {
        Some(UnreadToolCallUpdate {
            session_id: session.map(str::to_owned),
            tool_call_id: tool.map(str::to_owned),
        })
    };
    for kind in ["tool_call", "tool_call_update", "tool_call_content_chunk"] {
        assert_eq!(
            dropped(
                json!({ "sessionUpdate": kind, "toolCallId": "tool-1", "locations": [{ "path": 7 }] }),
                json!("session-1")
            ),
            read(Some("session-1"), Some("tool-1"))
        );
    }
    // An id or session that is not a nonempty string is not read.
    assert_eq!(
        dropped(
            json!({ "sessionUpdate": "tool_call_update", "toolCallId": 7 }),
            json!("session-1")
        ),
        read(Some("session-1"), None)
    );
    assert_eq!(
        dropped(
            json!({ "sessionUpdate": "tool_call", "toolCallId": "" }),
            json!(7)
        ),
        read(None, None)
    );
    // A kind that cannot be read may have been a tool call.
    assert_eq!(
        dropped(json!({ "toolCallId": "tool-1" }), json!("session-1")),
        read(Some("session-1"), Some("tool-1"))
    );
    assert_eq!(
        dropped(json!("not an update"), json!("session-1")),
        read(Some("session-1"), None)
    );
    assert_eq!(
        unread_tool_call_update("session/update", &Value::Null),
        read(None, None)
    );
    // Other kinds and other methods are not tool-call notifications.
    assert_eq!(
        dropped(
            json!({ "sessionUpdate": "usage_update", "toolCallId": "tool-1" }),
            json!("session-1")
        ),
        None
    );
    assert_eq!(
        dropped(
            json!({ "sessionUpdate": "a_later_kind" }),
            json!("session-1")
        ),
        None
    );
    assert_eq!(
        unread_tool_call_update(
            "elicitation/complete",
            &json!({ "sessionId": "session-1", "update": { "sessionUpdate": "tool_call", "toolCallId": "tool-1" } })
        ),
        None
    );
}

fn unread(session: Option<&str>, tool: Option<&str>) -> UnreadToolCallUpdate {
    UnreadToolCallUpdate {
        session_id: session.map(str::to_owned),
        tool_call_id: tool.map(str::to_owned),
    }
}

#[test]
fn records_the_tool_calls_a_dropped_notification_may_have_described() {
    let mut calls = AcpUnreadToolCalls::new();
    calls.add(&unread(Some("session-1"), Some("tool-1")), ["tool-9"]);
    assert!(calls.has("session-1", "tool-1"));
    assert!(!calls.has("session-1", "tool-9"));
    // Tool ids are only unique within a session.
    assert!(!calls.has("session-2", "tool-1"));
    // Without a tool call id, every tool call tracked for the session is recorded.
    calls.add(&unread(Some("session-1"), None), ["tool-2", "tool-3"]);
    assert!(calls.has("session-1", "tool-2"));
    assert!(calls.has("session-1", "tool-3"));
    assert!(!calls.has("session-1", "tool-4"));
    // Without a session, the tool call is recorded for every session.
    calls.add(&unread(None, Some("tool-5")), []);
    assert!(calls.has("session-1", "tool-5"));
    assert!(calls.has("session-2", "tool-5"));
}

#[test]
fn counts_every_tool_call_as_unread_once_too_many_are_recorded() {
    let mut calls = AcpUnreadToolCalls::new();
    for index in 0..MAX_UNREAD_TOOL_CALLS {
        calls.add(
            &unread(Some("session-1"), Some(&format!("tool-{index}"))),
            [],
        );
    }
    calls.add(&unread(Some("session-1"), Some("tool-0")), []);
    assert!(!calls.has("session-1", "never-named"));
    calls.add(&unread(Some("session-1"), Some("one-more")), []);
    assert!(calls.has("session-1", "one-more"));
    assert!(calls.has("session-2", "never-named"));
}

#[test]
fn makes_the_paths_of_a_tool_call_with_a_dropped_notification_unknown() {
    let tracked = tracked_tool_call(&[json!({ "locations": [{ "path": "/work/a.ts" }] })]);
    assert_eq!(
        changed_paths_with(tracked.as_ref(), &id_only()),
        paths(&["/work/a.ts"])
    );
    let unknown = with_unknown_changed_paths(tracked.as_ref(), "tool-1");
    assert_eq!(
        changed_paths_with(Some(&unknown), &id_only()),
        AcpChangedPaths::Unknown
    );
    // A tool call none of whose notifications was read is unknown too.
    let unread = with_unknown_changed_paths(None, "tool-1");
    assert_eq!(
        changed_paths_with(Some(&unread), &id_only()),
        AcpChangedPaths::Unknown
    );
    let own = request(json!({ "toolCallId": "tool-1", "locations": [{ "path": "/work/d.ts" }] }));
    assert_eq!(
        changed_paths_with(Some(&unread), &own),
        AcpChangedPaths::Unknown
    );
}

#[test]
fn keeps_tracked_paths_as_sent_while_the_card_shows_them_trimmed() {
    let tracked = tracked_tool_call(&[json!({ "locations": [{ "path": "/work/target " }] })]);
    assert_eq!(
        tracked.as_ref().unwrap().data["locations"],
        json!([{ "path": "/work/target" }])
    );
    assert_eq!(
        changed_paths_with(tracked.as_ref(), &id_only()),
        paths(&["/work/target "])
    );
}

#[test]
fn remembers_that_a_tracked_tool_calls_paths_were_incomplete() {
    let inside = json!([{ "path": "/work/a.ts" }]);
    let with_inside = |extra: Value| {
        let mut locations = inside.as_array().unwrap().clone();
        locations.push(extra);
        json!({ "locations": locations })
    };
    for update in [
        with_inside(json!({ "path": " " })),
        with_inside(json!({ "path": "" })),
        with_inside(json!({ "path": 7 })),
        with_inside(json!({})),
        json!({ "locations": inside, "rawInput": { "path": 7 } }),
        json!({ "locations": inside, "content": [{ "type": "diff", "changes": [{ "operation": "_swap" }] }] }),
        json!({ "locations": inside, "content": [{ "type": "_tern_unknown", "originalType": "_patch", "raw": {} }] }),
    ] {
        let tracked = tracked_tool_call(std::slice::from_ref(&update));
        // The card still lists the paths it can show.
        assert_eq!(
            tracked.as_ref().unwrap().data["locations"],
            inside,
            "{update}"
        );
        assert_eq!(
            changed_paths_with(tracked.as_ref(), &id_only()),
            AcpChangedPaths::Unknown
        );
        // A request that names complete paths itself does not make the call's own set complete.
        let own = request(json!({ "toolCallId": "tool-1", "locations": inside }));
        assert_eq!(
            changed_paths_with(tracked.as_ref(), &own),
            AcpChangedPaths::Unknown
        );
        // Nor does a later update that names only readable paths.
        let later = tracked_tool_call(&[update.clone(), json!({ "locations": inside })]);
        assert_eq!(
            changed_paths_with(later.as_ref(), &id_only()),
            AcpChangedPaths::Unknown
        );
    }
}

#[test]
fn keeps_earlier_paths_when_a_later_update_replaces_or_clears_them() {
    let replaced = tracked_tool_call(&[
        json!({ "locations": [{ "path": "/elsewhere/a.ts" }] }),
        json!({ "locations": [{ "path": "/work/a.ts" }] }),
    ]);
    assert_eq!(
        replaced.as_ref().unwrap().data["locations"],
        json!([{ "path": "/work/a.ts" }])
    );
    assert_eq!(
        changed_paths_with(replaced.as_ref(), &id_only()),
        paths(&["/elsewhere/a.ts", "/work/a.ts"])
    );
    let cleared = tracked_tool_call(&[
        json!({ "locations": [{ "path": "/elsewhere/a.ts" }], "rawInput": { "path": "/elsewhere/b.ts" } }),
        json!({ "locations": null, "rawInput": null, "content": null }),
        json!({ "status": "in_progress" }),
    ]);
    assert_eq!(cleared.as_ref().unwrap().data["locations"], json!([]));
    assert_eq!(
        changed_paths_with(cleared.as_ref(), &id_only()),
        paths(&["/elsewhere/a.ts", "/elsewhere/b.ts"])
    );
    let added = tracked_tool_call(&[
        json!({ "locations": [{ "path": "/work/a.ts" }] }),
        json!({ "content": [{ "type": "diff", "path": "/elsewhere/b.ts", "newText": "b" }] }),
    ]);
    assert_eq!(
        changed_paths_with(added.as_ref(), &id_only()),
        paths(&["/work/a.ts", "/elsewhere/b.ts"])
    );
}

#[test]
fn treats_a_tool_call_that_names_very_many_paths_as_unknown() {
    let locations = |count: usize, prefix: &str| {
        let locations: Vec<Value> = (0..count)
            .map(|index| json!({ "path": format!("/work/{prefix}-{index}.ts") }))
            .collect();
        json!({ "locations": locations })
    };
    let AcpChangedPaths::Paths(all) = changed_paths_with(
        tracked_tool_call(&[locations(256, "a")]).as_ref(),
        &id_only(),
    ) else {
        panic!("expected paths");
    };
    assert_eq!(all.len(), 256);
    assert_eq!(
        changed_paths_with(
            tracked_tool_call(&[locations(257, "a")]).as_ref(),
            &id_only()
        ),
        AcpChangedPaths::Unknown
    );
    assert_eq!(
        changed_paths_with(
            tracked_tool_call(&[locations(200, "a"), locations(200, "b")]).as_ref(),
            &id_only()
        ),
        AcpChangedPaths::Unknown
    );
}
