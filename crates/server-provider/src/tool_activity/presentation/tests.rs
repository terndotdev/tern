//! How tool calls read, against upstream's `toolActivity.test.ts` cases.

use super::*;
use serde_json::json;

fn classify(request_kind: Option<&str>, title: Option<&str>, data: Value) -> ToolActivityAction {
    classify_tool_activity(ClassifyToolActivityInput {
        item_type: None,
        request_kind,
        title,
        data: data.as_object(),
    })
}

fn present(
    item_type: Option<&str>,
    title: Option<&str>,
    detail: Option<&str>,
    data: Value,
) -> ToolActivityPresentation {
    derive_tool_activity_presentation(ToolActivityPresentationInput {
        item_type,
        title,
        detail,
        data: Some(&data),
        fallback_summary: None,
    })
}

#[test]
fn classifies_from_kind_and_tool_name_without_sniffing_titles() {
    assert_eq!(
        classify(None, None, json!({ "kind": "read" })),
        ToolActivityAction::Read
    );
    assert_eq!(
        classify(None, None, json!({ "toolName": "Grep" })),
        ToolActivityAction::Search
    );
    assert_eq!(
        classify(None, None, json!({ "toolName": "Read" })),
        ToolActivityAction::Read
    );
    for tool_name in ["github.read_file", "mongodb.find", "mcp__github__read_file"] {
        assert_eq!(
            classify(None, None, json!({ "toolName": tool_name })),
            ToolActivityAction::Other,
        );
    }
    assert_eq!(
        classify(None, Some("Find"), json!({})),
        ToolActivityAction::Other
    );
}

#[test]
fn classifies_claude_search_tools_ahead_of_their_broad_file_read_request_kind() {
    for tool_name in ["Glob", "Grep", "LS"] {
        assert_eq!(
            classify(Some("file-read"), None, json!({ "toolName": tool_name })),
            ToolActivityAction::Search,
        );
    }
    assert_eq!(
        classify(Some("file-read"), None, json!({ "toolName": "Read" })),
        ToolActivityAction::Read,
    );
}

#[test]
fn presents_commands_with_their_command_and_output_without_the_exit_code() {
    let ran = present(
        None,
        Some("Run `ls -la`"),
        None,
        json!({ "kind": "execute" }),
    );
    assert_eq!(ran.summary, "Ran command");
    assert_eq!(ran.detail.as_deref(), Some("ls -la"));
    let ran = present(
        None,
        None,
        None,
        json!({ "kind": "execute", "rawInput": { "executable": "git", "args": ["status", " "] } }),
    );
    assert_eq!(ran.detail.as_deref(), Some("git status"));
    assert_eq!(
        strip_trailing_exit_code(Some("done\n<EXITED with exit code 1>\u{FEFF}")).as_deref(),
        Some("done"),
    );
    assert_eq!(
        strip_trailing_exit_code(Some("<exited with exit code 0>")),
        None
    );
}

#[test]
fn presents_reads_changes_and_searches() {
    let read = present(
        None,
        None,
        None,
        json!({ "kind": "read", "locations": [{ "path": " src/a.ts " }] }),
    );
    assert_eq!(read.summary, "Read src/a.ts");
    let changed = present(
        Some("file_change"),
        None,
        None,
        json!({ "item": { "changes": [{ "path": "b.rs" }] } }),
    );
    assert_eq!(changed.detail.as_deref(), Some("b.rs"));
    let searched = present(
        None,
        None,
        None,
        json!({ "kind": "search", "rawInput": { "pattern": "foo", "path": "src/lib/./" } }),
    );
    assert_eq!(searched.summary, "Searched foo in lib");
    let searched = present(
        None,
        None,
        None,
        json!({ "toolName": "Glob", "rawInput": {}, "input": { "glob": "*.rs" } }),
    );
    assert_eq!(searched.summary, "Searched files *.rs");
    assert_eq!(format_read_tool_label(" ", 2), "Read file +2 more");
}

#[test]
fn shows_a_detail_only_when_it_says_more_than_the_title() {
    let same = present(
        None,
        Some("Fetch page"),
        Some("fetch   PAGE completed"),
        json!({}),
    );
    assert_eq!(
        same,
        ToolActivityPresentation {
            summary: "Fetch page".to_owned(),
            detail: None
        }
    );
    let more = present(None, None, Some("Fetched 3 pages"), json!(null));
    assert_eq!(more.summary, "Tool");
    assert_eq!(more.detail.as_deref(), Some("Fetched 3 pages"));
}

#[test]
fn collects_at_most_eight_distinct_paths() {
    let entries: Vec<Value> = (0..10)
        .map(|i| json!({ "path": format!("f{i}") }))
        .collect();
    let paths = collect_tool_file_paths(Some(&json!({ "path": "f0", "changes": entries })));
    assert_eq!(paths, (0..8).map(|i| format!("f{i}")).collect::<Vec<_>>());
}
