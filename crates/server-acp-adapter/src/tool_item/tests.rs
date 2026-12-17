use serde_json::{Map, Value, json};
use tern_server_acp_core::model::acp_tool_call_snippet_edit;
use tern_server_acp_core::model::{AcpToolCallState, AcpToolCallStatus};

use super::output::tool_output_text;
use super::*;

fn tool_call(kind: Option<&str>, title: Option<&str>, data: Value) -> AcpToolCallState {
    AcpToolCallState {
        tool_call_id: "call-1".to_owned(),
        kind: kind.map(str::to_owned),
        title: title.map(str::to_owned),
        status: Some(AcpToolCallStatus::Completed),
        data: data.as_object().cloned().expect("data is an object"),
        ..AcpToolCallState::default()
    }
}

fn base() -> Map<String, Value> {
    json!({ "id": "item-1", "status": "completed", "title": "base title" })
        .as_object()
        .cloned()
        .expect("an object")
}

fn item(tool_call: &AcpToolCallState, status: ProjectedToolStatus) -> Value {
    Value::Object(standard_tool_item(
        base(),
        tool_call,
        status,
        tool_call.title.as_deref(),
    ))
}

#[test]
fn an_execute_call_is_a_command_with_its_output_and_exit_code() {
    let mut call = tool_call(
        Some("execute"),
        Some("Run tests"),
        json!({ "rawOutput": { "stdout": "ok\n", "exit_code": 0 } }),
    );
    call.command = Some("cargo test".to_owned());
    let completed = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(completed["type"], "command_execution");
    assert_eq!(completed["input"], "cargo test");
    assert_eq!(completed["output"], "ok\n");
    assert_eq!(completed["exitCode"], 0);
    assert_eq!(completed["id"], "item-1");

    // A running or interrupted command does not keep a mid-stream exit code.
    for status in [
        ProjectedToolStatus::Running,
        ProjectedToolStatus::Interrupted,
    ] {
        let projected = item(&call, status);
        assert_eq!(projected["type"], "command_execution");
        assert!(projected.get("exitCode").is_none(), "{status:?}");
    }
}

#[test]
fn a_read_call_is_a_read_tool_with_its_path() {
    let call = tool_call(
        Some("read"),
        Some("Read"),
        json!({
            "rawInput": { "limit": 10 },
            "locations": [{ "path": " /repo/shot.png " }],
            "rawOutput": "bytes",
        }),
    );
    let read = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(read["type"], "dynamic_tool");
    assert_eq!(read["toolName"], "Read");
    assert_eq!(read["title"], "Read /repo/shot.png");
    assert_eq!(read["viewedImagePath"], "/repo/shot.png");
    assert_eq!(
        read["input"],
        json!({ "limit": 10, "path": "/repo/shot.png" })
    );
    assert_eq!(read["output"], "bytes");

    // A path the input already names keeps the input as it came.
    let call = tool_call(
        Some("read"),
        None,
        json!({ "rawInput": { "file_path": "a.rs" } }),
    );
    let read = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(read["input"], json!({ "file_path": "a.rs" }));
    assert!(read.get("viewedImagePath").is_none());
    assert!(read.get("output").is_none());
}

#[test]
fn an_edit_with_recorded_text_is_a_file_change_with_its_patch() {
    let call = tool_call(
        Some("edit"),
        Some("Edit a.ts"),
        json!({
            "content": [{ "type": "diff", "path": "/repo/a.ts", "oldText": "a\nb\n", "newText": "a\nB\n" }],
        }),
    );
    let change = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(change["type"], "file_change");
    assert_eq!(change["fileName"], "Edit a.ts");
    assert_eq!(
        change["diffStr"],
        "--- /repo/a.ts\n+++ /repo/a.ts\n@@ -1,2 +1,2 @@\n a\n-b\n+B\n"
    );

    // A snippet with no known line keeps its recorded text instead of a patch.
    let call = tool_call(
        Some("edit"),
        None,
        json!({
            "locations": [{ "path": "/repo/a.ts" }],
            "content": [{
                "type": "diff", "path": "/repo/a.ts", "oldText": "x = 1", "newText": "x = 2",
                "patch": { "format": "snippet", "text": "@@ snippet" },
            }],
        }),
    );
    let change = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(change["fileName"], "/repo/a.ts");
    assert_eq!(change["oldStr"], "x = 1");
    assert_eq!(change["newStr"], "x = 2");
    assert!(change.get("diffStr").is_none());
}

#[test]
fn structured_changes_make_a_file_change_whatever_the_kind() {
    let call = tool_call(
        Some("other"),
        None,
        json!({
            "content": [{
                "type": "diff",
                "changes": [
                    { "operation": " rename ", "path": "/repo/b.ts", "oldPath": "/repo/a.ts", "fileType": " " },
                    { "operation": "", "path": "/repo/skipped.ts" },
                ],
                "patch": { "format": "git_patch", "text": "@@ -1 +1 @@\n-a\n+b\n" },
            }],
        }),
    );
    let change = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(change["type"], "file_change");
    assert_eq!(change["fileName"], "/repo/b.ts");
    assert_eq!(
        change["changes"],
        json!([{ "operation": "rename", "path": "/repo/b.ts", "oldPath": "/repo/a.ts" }])
    );
    // With two changes listed, the bare hunk gets no Git header.
    assert_eq!(change["diffStr"], "@@ -1 +1 @@\n-a\n+b\n");
}

#[test]
fn a_search_call_is_a_file_search_with_grep_results() {
    let call = tool_call(
        Some("search"),
        Some("grep"),
        json!({
            "rawInput": { "pattern": "TODO", "path": "/repo" },
            "rawOutput": "src/a.rs:3:// TODO one\nsrc/b.rs:7:// TODO two",
        }),
    );
    let search = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(search["type"], "file_search");
    assert_eq!(search["title"], "Searched TODO in repo");
    assert_eq!(search["pattern"], "TODO");
    assert_eq!(search["results"][0]["fileName"], "src/a.rs");
    assert_eq!(search["results"][0]["line"], 3);
    assert_eq!(search["results"][1]["fileName"], "src/b.rs");

    // A query with no output has no file to list.
    let call = tool_call(
        Some("search"),
        None,
        json!({ "rawInput": { "query": "needle" } }),
    );
    let search = item(&call, ProjectedToolStatus::Running);
    assert_eq!(search["pattern"], "needle");
    assert!(search.get("results").is_none());
}

#[test]
fn a_web_search_call_is_a_web_search_with_its_query_and_cited_urls() {
    let call = tool_call(
        Some("search"),
        Some("Running search_web"),
        json!({
            "title": "Running search_web",
            "rawInput": { "query": " rust regex " },
            "rawOutput": "See https://docs.rs/regex. And (https://example.com/a_(b)).",
        }),
    );
    let search = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(search["type"], "web_search");
    assert_eq!(search["title"], "Web search: rust regex");
    assert_eq!(search["patterns"], json!(["rust regex"]));
    assert_eq!(
        search["results"],
        json!([{ "url": "https://docs.rs/regex" }, { "url": "https://example.com/a_(b)" }])
    );

    // A search action's sources win over URLs in the text.
    let call = tool_call(
        Some("search"),
        Some("Search:"),
        json!({
            "rawOutput": {
                "action": { "type": "search", "sources": [{ "url": "https://a.dev" }, { "url": "https://a.dev" }] },
                "input": "{\"query\":\"x\",\"limit\":5}",
                "text": "https://ignored.dev",
            },
        }),
    );
    let search = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(search["title"], "Search: x");
    assert_eq!(search["results"], json!([{ "url": "https://a.dev" }]));
}

#[test]
fn a_fetch_call_is_a_web_search_of_its_url() {
    let call = tool_call(
        Some("fetch"),
        Some("Fetch"),
        json!({
            "rawInput": { "url": "https://example.com" },
            "content": [{ "type": "content", "content": { "type": "text", "text": "Example Domain" } }],
        }),
    );
    let fetch = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(fetch["type"], "web_search");
    assert_eq!(fetch["patterns"], json!(["https://example.com"]));
    assert_eq!(
        fetch["results"],
        json!([{ "url": "https://example.com", "snippet": "Example Domain" }])
    );
}

#[test]
fn an_unknown_call_is_a_dynamic_tool_unless_it_reports_a_command() {
    let call = tool_call(
        Some("other"),
        Some("Lookup"),
        json!({ "rawInput": null, "rawOutput": { "answer": 42 } }),
    );
    let tool = item(&call, ProjectedToolStatus::Completed);
    assert_eq!(tool["type"], "dynamic_tool");
    assert_eq!(tool["toolName"], "Lookup");
    assert_eq!(tool["input"], json!({}));
    assert_eq!(tool["output"], json!({ "answer": 42 }));

    let call = tool_call(
        None,
        None,
        json!({ "rawInput": { "variant": " Monitor ", "command": " tail -f log " } }),
    );
    let monitor = item(&call, ProjectedToolStatus::Running);
    assert_eq!(monitor["type"], "command_execution");
    assert_eq!(monitor["input"], "tail -f log");
    assert_eq!(monitor["monitor"], true);

    let call = tool_call(
        None,
        None,
        json!({ "rawOutput": { "type": "Bash", "command": "ls", "stdout": "a", "exitCode": 2 } }),
    );
    let bash = item(&call, ProjectedToolStatus::Failed);
    assert_eq!(bash["type"], "command_execution");
    assert_eq!(bash["input"], "ls");
    assert_eq!(bash["exitCode"], 2);
    assert!(bash.get("monitor").is_none());
}

#[test]
fn statuses_project_as_upstream_shows_them() {
    assert_eq!(tool_status(None), ProjectedToolStatus::Running);
    assert_eq!(
        tool_status(Some(AcpToolCallStatus::RequiresAction)),
        ProjectedToolStatus::Waiting
    );
    assert_eq!(node_status(ProjectedToolStatus::Pending), "running");
    assert_eq!(node_status(ProjectedToolStatus::Interrupted), "interrupted");
    assert!(is_completed_status(ProjectedToolStatus::Interrupted));
    assert!(!is_completed_status(ProjectedToolStatus::Waiting));
}

#[test]
fn output_text_reads_strings_bytes_and_records() {
    assert_eq!(text_from_unknown(&json!([104, 105])).as_deref(), Some("hi"));
    assert_eq!(
        text_from_unknown(&json!({ "stdout": "", "Result": { "output": "done" } })).as_deref(),
        Some("done")
    );
    assert_eq!(
        text_from_unknown(&json!(["a", 1, "", "b"])).as_deref(),
        Some("a\nb")
    );
    assert_eq!(non_empty_text(Some(&json!("  ")), "fallback"), "fallback");

    let call = tool_call(None, None, json!({ "rawOutput": { "text": "one" } }));
    let call = append_tool_output_text(call, " two");
    assert_eq!(
        call.data["rawOutput"],
        json!({ "type": "Text", "text": "one two" })
    );
    assert_eq!(tool_output_text(&call), "one two");

    let content = json!([{ "type": "content", "content": { "type": "text", "text": "a" } }]);
    assert_eq!(
        append_tool_content_text(Some(&content), "b"),
        json!([{ "type": "content", "content": { "type": "text", "text": "ab" } }])
    );
}

#[test]
fn mcp_call_output_keeps_the_error_with_the_result() {
    let output = json!({ "result": { "content": [{ "type": "text", "text": "x" }] }, "error": { "message": "boom" } });
    assert_eq!(
        acp_mcp_tool_call_output(&output),
        json!({ "error": "boom", "result": [{ "type": "text", "text": "x" }] })
    );
    let output = json!({ "result": { "structuredContent": { "n": 1 } } });
    assert_eq!(acp_mcp_tool_call_output(&output), json!({ "n": 1 }));
    let plain = json!({ "stdout": "x" });
    assert_eq!(acp_mcp_tool_call_output(&plain), plain);
}

#[test]
fn stop_reasons_that_end_a_turn_unfinished_have_a_message() {
    assert!(acp_unfinished_stop_message(Some("refusal")).is_some());
    assert!(acp_unfinished_stop_message(Some("max_tokens")).is_some());
    assert!(acp_unfinished_stop_message(Some("end_turn")).is_none());
    assert!(acp_unfinished_stop_message(None).is_none());
}

// Ported from upstream's `adapter.test.ts`.
#[test]
fn detects_text_ending_inside_an_unclosed_inline_code_span_or_code_fence() {
    for text in [
        "Permissions (config `umask 027` app `0750` & keyring `0",
        "Use ``git status`` and ``npm test",
        "Look at `foo.",
        "Here is the script:\n```bash\necho 'done.'\n",
        "~~~\nls\n",
    ] {
        assert!(acp_unnamed_text_ends_inside_code(text), "{text}");
    }
    for text in [
        "Let me check `config.json`.",
        "Use \\`escaped\\` ticks.",
        "Here is the script:\n```bash\necho ok\n```\n",
        "I'll search **/*.ts for usages.",
        "Checking",
        "",
    ] {
        assert!(!acp_unnamed_text_ends_inside_code(text), "{text}");
    }
}

// Ported from upstream's `AcpAdapterV2.test.ts` ("acpToolCallDiffPatch").
#[test]
fn keeps_an_unplaced_snippet_as_recorded_text() {
    let snippet = json!({
        "type": "diff", "path": "/repo/a.ts",
        "oldText": "const target = 10;", "newText": "const target = 100;",
        "patch": { "format": "snippet", "text": "@@ -1,1 +1,1 @@ snippet, line unknown\n" },
    });
    let mut omitted = snippet.clone();
    omitted["patch"] = json!({ "format": "omitted" });
    assert!(acp_tool_call_diff_patch(Some(&json!([omitted]))).is_none());
    let status = json!({ "type": "content", "content": { "type": "text", "text": "Edited." } });
    for blocks in [json!([snippet.clone()]), json!([status, snippet.clone()])] {
        assert!(acp_tool_call_diff_patch(Some(&blocks)).is_none());
        assert_eq!(
            acp_tool_call_snippet_edit(Some(&blocks)),
            Some((
                "const target = 10;".to_owned(),
                "const target = 100;".to_owned()
            ))
        );
    }
    let two_diffs = json!([snippet, {
        "type": "diff", "path": "/repo/b.ts", "oldText": "b\n", "newText": "B\n",
        "patch": { "text": "@@ -1 +1 @@\n-b\n+B\n" },
    }]);
    assert!(acp_tool_call_diff_patch(Some(&two_diffs)).is_none());
    assert!(acp_tool_call_snippet_edit(Some(&two_diffs)).is_none());
}

// Ported from upstream's `AcpAdapterV2.test.ts` ("acpToolCallDiffPatch").
#[test]
fn builds_per_file_patches_from_acp_hunks_and_recorded_text() {
    for operation in ["add", "delete"] {
        let text = if operation == "add" {
            "@@ -0,0 +1 @@\n+content\n"
        } else {
            "@@ -1 +0,0 @@\n-content\n"
        };
        let content = json!([{
            "type": "diff",
            "changes": [{ "operation": operation, "path": "/repo/a.ts" }],
            "patch": { "format": "git_patch", "text": text },
        }]);
        let before = if operation == "add" {
            "--- /dev/null"
        } else {
            "--- \"a//repo/a.ts\""
        };
        let after = if operation == "delete" {
            "+++ /dev/null"
        } else {
            "+++ \"b//repo/a.ts\""
        };
        assert_eq!(
            acp_tool_call_diff_patch(Some(&content)).as_deref(),
            Some(
                [
                    "diff --git \"a//repo/a.ts\" \"b//repo/a.ts\"",
                    before,
                    after,
                    text
                ]
                .join("\n")
                .as_str()
            )
        );
    }
    let content = json!([
        { "type": "diff", "path": "/repo/new.txt", "oldText": null, "newText": "hello\n" },
        { "type": "diff", "path": "/repo/a.ts", "oldText": "a\nb\nc\n", "newText": "a\nB\nc\n" },
        { "type": "diff", "path": "/repo/same.ts", "oldText": "x\n", "newText": "x\n" },
    ]);
    assert_eq!(
        acp_tool_call_diff_patch(Some(&content)).as_deref(),
        Some(
            "--- /dev/null\n+++ /repo/new.txt\n@@ -0,0 +1,1 @@\n+hello\n\n--- /repo/a.ts\n+++ /repo/a.ts\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"
        )
    );
    let git_patch = |path: &str, text: &str| {
        json!({
            "type": "diff",
            "changes": [{ "operation": "modify", "path": path }],
            "patch": { "format": "git_patch", "text": text },
        })
    };
    let content = json!([
        git_patch("/repo/a.ts", "diff --git a/repo/a.ts b/repo/a.ts\n@@ -1 +1 @@\n-a\n+A\n"),
        git_patch("/repo/b.ts", "diff --git a/repo/b.ts b/repo/b.ts\n@@ -1 +1 @@\n-b\n+B\n"),
        { "type": "diff", "path": "/repo/c.ts", "oldText": "c\n", "newText": "C\n" },
    ]);
    assert_eq!(
        acp_tool_call_diff_patch(Some(&content)).as_deref(),
        Some(
            "diff --git a/repo/a.ts b/repo/a.ts\n@@ -1 +1 @@\n-a\n+A\n\ndiff --git a/repo/b.ts b/repo/b.ts\n@@ -1 +1 @@\n-b\n+B\n\ndiff --git \"a//repo/c.ts\" \"b//repo/c.ts\"\n--- /repo/c.ts\n+++ /repo/c.ts\n@@ -1,1 +1,1 @@\n-c\n+C\n"
        )
    );
    let content = json!([
        { "type": "diff", "path": "/repo/new.txt", "oldText": null, "newText": "hello\n" },
        git_patch("/repo/a.ts", "@@ -1 +1 @@\n-a\n+A\n"),
    ]);
    assert_eq!(
        acp_tool_call_diff_patch(Some(&content)).as_deref(),
        Some(
            "diff --git \"a//repo/new.txt\" \"b//repo/new.txt\"\n--- /dev/null\n+++ /repo/new.txt\n@@ -0,0 +1,1 @@\n+hello\n\ndiff --git \"a//repo/a.ts\" \"b//repo/a.ts\"\n--- \"a//repo/a.ts\"\n+++ \"b//repo/a.ts\"\n@@ -1 +1 @@\n-a\n+A\n"
        )
    );
}
