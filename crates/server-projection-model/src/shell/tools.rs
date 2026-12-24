//! `resolveT3McpToolId` (`packages/shared/src/t3McpToolPresentation.ts`): which tern tool a
//! dynamic tool call's name means, as `deriveBlockedOnThreadWait` reads it. The patterns are
//! upstream's, with JavaScript's `.` and `\s` written out.

use std::sync::LazyLock;

use regex::Regex;

use tern_server_wire::own_tools::current_tool_name;
use tern_server_wire::schema::js_trim;

/// The keys of `TERN_MCP_TOOLS`.
const TERN_MCP_TOOLS: &[&str] = &[
    "link_pull_request",
    "link_pull_requests",
    "unlink_pull_request",
    "unlink_pull_requests",
    "list_thread_pull_requests",
    "watch_pull_request",
    "unwatch_pull_request",
    "write_pull_request_guides",
    "read_pull_request_guide",
    "list_issues",
    "read_issue",
    "create_issue",
    "comment_on_issue",
    "set_issue_state",
    "link_issue",
    "unlink_issue",
    "list_thread_issues",
    "pull_request_read",
    "pull_request_list",
    "pull_request_create",
    "pull_request_update",
    "pull_request_respond",
    "pull_request_review",
    "ci_logs",
    "ci_rerun",
    "pull_request_merge",
    "orchestrator_capabilities",
    "delegate_task",
    "task_status",
    "task_cancel",
    "schedule_task",
    "list_scheduled_tasks",
    "update_scheduled_task",
    "delete_scheduled_task",
    "request_secret",
    "create_threads",
    "tern_thread_start",
    "tern_thread_list",
    "tern_thread_read",
    "tern_thread_send",
    "tern_thread_wait",
    "tern_workflow_stop",
    "tern_background_wait",
    "tern_thread_interrupt",
    "tern_worktree_handoff",
    "tern_worktree_status",
    "preview_status",
    "preview_open",
    "preview_navigate",
    "preview_dialog",
    "preview_snapshot",
    "preview_act",
    "preview_click",
    "preview_press",
    "preview_type",
    "preview_hover",
    "preview_select",
    "preview_drag",
    "preview_upload",
    "preview_scroll",
    "preview_resize",
    "preview_evaluate",
    "preview_wait_for",
    "preview_set_appearance",
    "preview_recording_start",
    "preview_recording_stop",
    "device_list",
    "device_open",
    "device_screenshot",
    "device_close",
    "run_scheduled_task_now",
    "tern_queue",
    "tern_pending_request",
    "tern_workflow",
    "tern_submit_output",
    "tern_queue_list",
    "tern_queue_read",
    "tern_queue_edit",
    "tern_queue_cancel",
    "tern_queue_reorder",
    "tern_queue_promote_to_steer",
    "tern_pending_request_list",
    "tern_pending_request_read",
    "tern_pending_request_respond",
    "tern_thread_configuration",
    "tern_thread_configure",
    "tern_thread_transfer",
    "tern_thread_fork",
    "tern_thread_merge_back",
    "tern_thread_search",
    "tern_thread_transfers",
    "tern_thread_organize",
    "tern_thread_update",
    "tern_worktree_list",
    "tern_preview_list",
    "tern_preview_close",
    "tern_panel_open",
    "list_workflows",
    "workflow_guide",
    "read_workflow_definition",
    "save_workflow_draft",
    "start_workflow",
    "list_workflow_runs",
    "read_workflow_run",
    "control_workflow_run",
    "tern_environment_read",
    "tern_environment_links",
    "tern_environment_link",
    "tern_environment_unlink",
    "tern_environment_preferences_update",
    "tern_theme_read",
    "tern_theme_set",
    "tern_thread_launch",
    "tern_project_list",
    "tern_project_read",
    "tern_project_create",
    "tern_project_update",
    "tern_project_delete",
    "tern_project_clone",
    "tern_attachment_prepare_upload",
    "tern_attachment_discard",
    "tern_thread_send_attachments",
    "html_preview",
    "html_render",
    "send_to_user",
];

/// `TERN_MCP_SERVER_ALIASES`.
const SERVER_ALIASES: &[&str] = &[
    "tern",
    "tern-direct",
    "tern_direct",
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
];

/// JavaScript's `.`: anything but a line terminator.
const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";
/// JavaScript's `\s`.
const SPACE: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

fn pattern(source: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "Only the five literals below with fixed DOT and SPACE substitutions are compiled"
    )]
    Regex::new(&source.replace("DOT", DOT).replace("SPACE", SPACE)).expect("a valid pattern")
}

static COMPLETED: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)SPACE+(?:complete|completed)SPACE*\z"));
static MCP: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\Amcp__(?<server>DOT+?)__(?<tool>DOT+)\z"));
static NAMESPACE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\A(?<server>t3[-_]code[-_]direct|t3-code|t3_code|t3code|tern[-_]direct|tern)(?:[.:/]|SPACE*·SPACE*)(?<tool>DOT+)\z",
    )
});
static PREFIXED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)\A(?:mcp[-_]{1,2})?(?:t3[-_ ]?code|tern)(?:__|[-_.:/ ])(?<tool>DOT+)\z")
});
static OPENCODE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\At3-code-"));

fn known(name: &str) -> Option<&'static str> {
    let name = current_tool_name(name);
    TERN_MCP_TOOLS.iter().copied().find(|tool| *tool == name)
}

/// `normalizeT3McpToolLabel`.
fn label(value: &str) -> String {
    js_trim(&COMPLETED.replace(value, "")).to_owned()
}

/// `parseT3McpToolName`.
fn parse(value: &str) -> Option<String> {
    let label = label(value);
    if let Some(found) = MCP.captures(&label) {
        let server = found["server"].to_lowercase();
        return SERVER_ALIASES
            .contains(&server.as_str())
            .then(|| found["tool"].to_owned());
    }
    if let Some(found) = NAMESPACE.captures(&label) {
        return Some(found["tool"].to_owned());
    }
    // First, since `tern_thread_read` also reads as the tool `thread_read` of the server `tern`.
    if let Some(tool) = known(&label) {
        return Some(tool.to_owned());
    }
    let candidate = PREFIXED.captures(&label).map_or(label.as_str(), |found| {
        found.name("tool").map_or("", |tool| tool.as_str())
    });
    if let Some(tool) = known(candidate) {
        return Some(tool.to_owned());
    }
    // OpenCode 2 thread prefixes can contain underscores; the longest known suffix wins.
    if !OPENCODE.is_match(&label) {
        return None;
    }
    let label = label.replace("_t3_", "_tern_");
    TERN_MCP_TOOLS
        .iter()
        .filter(|tool| label.ends_with(&format!("_{tool}")))
        .fold(None::<&str>, |longest, tool| match longest {
            Some(longest) if tool.len() <= longest.len() => Some(longest),
            _ => Some(tool),
        })
        .map(str::to_owned)
}

/// `resolveT3McpToolId`: the tern tool `tool_name` names, if any.
pub fn tern_tool_id(tool_name: &str) -> Option<&'static str> {
    parse(tool_name).as_deref().and_then(known)
}

#[cfg(test)]
mod tests {
    use super::tern_tool_id;

    #[test]
    fn names_resolve_as_upstream_resolves_them() {
        for (name, id) in [
            ("mcp__t3-code__tern_thread_wait", Some("tern_thread_wait")),
            ("MCP__T3Code__delegate_task", Some("delegate_task")),
            ("mcp__other__tern_thread_wait", None),
            ("t3-code-direct.tern_thread_wait", Some("tern_thread_wait")),
            ("t3code · delegate_task completed", Some("delegate_task")),
            ("mcp_t3_code_tern_thread_wait", Some("tern_thread_wait")),
            (
                "t3-code-thread_1_tern_thread_wait",
                Some("tern_thread_wait"),
            ),
            ("t3_thread_wait", Some("tern_thread_wait")),
            ("mcp__t3-code__t3_thread_wait", Some("tern_thread_wait")),
            ("t3-code-thread_1_t3_thread_wait", Some("tern_thread_wait")),
            ("tern_thread_wait", Some("tern_thread_wait")),
            ("mcp__tern__tern_thread_wait", Some("tern_thread_wait")),
            ("tern-direct.tern_thread_wait", Some("tern_thread_wait")),
            ("mcp_tern_tern_thread_wait", Some("tern_thread_wait")),
            ("tern · delegate_task", Some("delegate_task")),
            ("Bash", None),
            ("t3code.unknown_tool", None),
        ] {
            assert_eq!(tern_tool_id(name), id, "{name}");
        }
    }
}
