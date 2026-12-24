//! tern's own MCP tools as agents name them, ported from the non-UI part of
//! `packages/shared/src/t3McpToolPresentation.ts`: which names are tern tools, the tool a
//! provider-prefixed name resolves to, and each tool's labels and summary action. The logos,
//! icons and translated copy stay with the UI.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use tern_server_wire::own_tools::{SERVER, current_tool_name};
use tern_server_wire::schema::js_trim;

/// `TernMcpToolDefinition`, without its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TernMcpToolDefinition {
    /// The tool's own name, as `TERN_MCP_TOOLS` keys it.
    pub name: &'static str,
    pub display_name: &'static str,
    /// The action, running, completed and detail labels.
    pub labels: [&'static str; 4],
    /// `TernMcpToolSummaryAction`.
    pub summary_action: &'static str,
}

const fn tool(
    name: &'static str,
    display_name: &'static str,
    labels: [&'static str; 4],
    summary_action: &'static str,
) -> TernMcpToolDefinition {
    TernMcpToolDefinition {
        name,
        display_name,
        labels,
        summary_action,
    }
}

/// `TERN_MCP_TOOLS`: each tool's name, display name, labels (action, running, completed, detail)
/// and summary action, in source order.
#[rustfmt::skip]
const TERN_MCP_TOOLS: &[TernMcpToolDefinition] = &[
    tool("link_pull_request", "Link a pull request", ["Link", "Linking", "Linked", "a pull request"], "link-pr"),
    tool("link_pull_requests", "Link pull requests", ["Link", "Linking", "Linked", "pull requests"], "link-pr"),
    tool("unlink_pull_request", "Unlink a pull request", ["Unlink", "Unlinking", "Unlinked", "a pull request"], "unlink-pr"),
    tool("unlink_pull_requests", "Unlink pull requests by state", ["Unlink", "Unlinking", "Unlinked", "pull requests by state"], "unlink-pr"),
    tool("list_thread_pull_requests", "Check linked pull requests", ["Check", "Checking", "Checked", "linked pull requests"], "list-prs"),
    tool("watch_pull_request", "Watch a pull request", ["Watch", "Watching", "Watching", "a pull request"], "watch-pr"),
    tool("unwatch_pull_request", "Stop watching a pull request", ["Stop watching", "Unwatching", "Stopped watching", "a pull request"], "unwatch-pr"),
    tool("write_pull_request_guides", "Write review guides", ["Write", "Writing", "Started writing", "review guides"], "write-pr-guides"),
    tool("read_pull_request_guide", "Read a review guide", ["Read", "Reading", "Read", "a review guide"], "read-pr-guide"),
    tool("list_issues", "List issues", ["List", "Listing", "Listed", "issues"], "list-issues"),
    tool("read_issue", "Read an issue", ["Read", "Reading", "Read", "an issue"], "read-issue"),
    tool("create_issue", "File an issue", ["File", "Filing", "Filed", "an issue"], "create-issue"),
    tool("comment_on_issue", "Comment on an issue", ["Comment on", "Commenting on", "Commented on", "an issue"], "comment-issue"),
    tool("set_issue_state", "Change an issue's state", ["Change", "Changing", "Changed", "an issue's state"], "set-issue-state"),
    tool("link_issue", "Link an issue", ["Link", "Linking", "Linked", "an issue"], "link-issue"),
    tool("unlink_issue", "Unlink an issue", ["Unlink", "Unlinking", "Unlinked", "an issue"], "unlink-issue"),
    tool("list_thread_issues", "Check linked issues", ["Check", "Checking", "Checked", "linked issues"], "list-thread-issues"),
    tool("pull_request_read", "Read a pull request", ["Read", "Reading", "Read", "a pull request"], "read-pr"),
    tool("pull_request_list", "List pull requests", ["List", "Listing", "Listed", "pull requests"], "list-repo-prs"),
    tool("pull_request_create", "Open a pull request", ["Open", "Opening", "Opened", "a pull request"], "create-pr"),
    tool("pull_request_update", "Update a pull request", ["Update", "Updating", "Updated", "a pull request"], "update-pr"),
    tool("pull_request_respond", "Respond on a pull request", ["Respond", "Responding", "Responded", "on a pull request"], "respond-pr"),
    tool("pull_request_review", "Review a pull request", ["Review", "Reviewing", "Reviewed", "a pull request"], "review-pr"),
    tool("ci_logs", "Read CI logs", ["Read", "Reading", "Read", "CI logs"], "ci-logs"),
    tool("ci_rerun", "Re-run CI", ["Re-run", "Re-running", "Re-ran", "CI"], "ci-rerun"),
    tool("pull_request_merge", "Merge a pull request", ["Merge", "Merging", "Merged", "a pull request"], "merge-pr"),
    tool("orchestrator_capabilities", "Get orchestration capabilities", ["Get", "Getting", "Got", "orchestration capabilities"], "capabilities"),
    tool("delegate_task", "Delegate a child task", ["Delegate", "Delegating", "Delegated", "a child task"], "delegate"),
    tool("task_status", "Get delegated task status", ["Get", "Getting", "Got", "delegated task status"], "task-status"),
    tool("task_cancel", "Cancel a delegated task", ["Cancel", "Canceling", "Requested cancellation of", "a delegated task"], "task-cancel"),
    tool("schedule_task", "Schedule a task", ["Schedule", "Scheduling", "Scheduled", "a task"], "schedule-create"),
    tool("list_scheduled_tasks", "List scheduled tasks", ["List", "Listing", "Listed", "scheduled tasks"], "schedule-list"),
    tool("update_scheduled_task", "Update a scheduled task", ["Update", "Updating", "Updated", "a scheduled task"], "schedule-update"),
    tool("delete_scheduled_task", "Delete a scheduled task", ["Delete", "Deleting", "Requested deletion of", "a scheduled task"], "schedule-delete"),
    tool("request_secret", "Ask for a secret", ["Ask for", "Asking for", "Asked for", "a secret"], "secret-request"),
    tool("create_threads", "Create tern threads", ["Create", "Creating", "Created", "tern threads"], "thread-create"),
    tool("tern_thread_start", "Start a tern thread", ["Start", "Starting", "Started", "a tern thread"], "thread-create"),
    tool("tern_thread_list", "List tern threads", ["List", "Listing", "Listed", "tern threads"], "thread-list"),
    tool("tern_thread_read", "Read a tern thread", ["Read", "Reading", "Read", "a tern thread"], "thread-read"),
    tool("tern_thread_send", "Send to a tern thread", ["Send", "Sending", "Sent", "to a tern thread"], "thread-send"),
    tool("tern_thread_wait", "Wait for a tern thread", ["Wait", "Waiting", "Waited", "for a tern thread"], "thread-wait"),
    tool("tern_workflow_stop", "Stop a workflow", ["Stop", "Stopping", "Requested a stop for", "a workflow"], "workflow-stop"),
    tool("tern_background_wait", "Update background waits", ["Update", "Updating", "Updated", "background waits"], "background-wait"),
    tool("tern_thread_interrupt", "Interrupt a tern thread", ["Interrupt", "Interrupting", "Requested an interrupt of", "a tern thread"], "thread-interrupt"),
    tool("tern_worktree_handoff", "Hand off thread to a git worktree", ["Hand off", "Handing off", "Handed off", "thread to a git worktree"], "worktree-handoff"),
    tool("tern_worktree_status", "Get thread worktree status", ["Get", "Getting", "Got", "thread worktree status"], "worktree-status"),
    tool("preview_status", "Get preview browser status", ["Get", "Getting", "Got", "preview browser status"], "browser"),
    tool("preview_open", "Open a page in the preview browser", ["Open", "Opening", "Opened", "a page in the preview browser"], "browser"),
    tool("preview_navigate", "Navigate the preview browser", ["Navigate", "Navigating", "Navigated", "the preview browser"], "browser"),
    tool("preview_dialog", "Respond to a preview browser dialog", ["Respond", "Responding", "Responded", "to a preview browser dialog"], "browser"),
    tool("preview_snapshot", "Snapshot the preview page", ["Take a snapshot of", "Taking a snapshot of", "Took a snapshot of", "the preview page"], "browser"),
    tool("preview_act", "Use the preview browser", ["Use", "Using", "Used", "the preview browser"], "browser"),
    tool("preview_click", "Click in the preview browser", ["Click", "Clicking", "Clicked", "in the preview browser"], "browser"),
    tool("preview_press", "Press a key in the preview browser", ["Press", "Pressing", "Pressed", "a key in the preview browser"], "browser"),
    tool("preview_type", "Type in the preview browser", ["Type", "Typing", "Typed", "in the preview browser"], "browser"),
    tool("preview_hover", "Hover in the preview browser", ["Hover", "Hovering", "Hovered", "in the preview browser"], "browser"),
    tool("preview_select", "Choose an option in the preview browser", ["Choose", "Choosing", "Chose", "an option in the preview browser"], "browser"),
    tool("preview_drag", "Drag in the preview browser", ["Drag", "Dragging", "Dragged", "in the preview browser"], "browser"),
    tool("preview_upload", "Upload files to the preview browser", ["Upload", "Uploading", "Uploaded", "files to the preview browser"], "browser"),
    tool("preview_scroll", "Scroll the preview browser", ["Scroll", "Scrolling", "Scrolled", "the preview browser"], "browser"),
    tool("preview_resize", "Resize the preview browser", ["Resize", "Resizing", "Resized", "the preview browser"], "browser"),
    tool("preview_evaluate", "Evaluate script in the preview browser", ["Evaluate", "Evaluating", "Evaluated", "script in the preview browser"], "browser"),
    tool("preview_wait_for", "Wait for the preview page", ["Wait", "Waiting", "Waited", "for the preview page"], "browser"),
    tool("preview_set_appearance", "Set preview browser appearance", ["Set", "Setting", "Set", "preview browser appearance"], "browser"),
    tool("preview_recording_start", "Start recording the preview browser", ["Start", "Starting", "Started", "recording the preview browser"], "browser"),
    tool("preview_recording_stop", "Stop recording the preview browser", ["Stop", "Stopping", "Stopped", "recording the preview browser"], "browser"),
    tool("device_list", "List simulators and emulators", ["List", "Listing", "Listed", "simulators and emulators"], "device"),
    tool("device_open", "Open a device in the Device panel", ["Open", "Opening", "Opened", "a device in the Device panel"], "device"),
    tool("device_screenshot", "Take a screenshot of the device", ["Take a screenshot of", "Taking a screenshot of", "Took a screenshot of", "the device"], "device"),
    tool("device_close", "Close a device", ["Close", "Closing", "Closed", "a device"], "device"),
    tool("run_scheduled_task_now", "Run a scheduled task", ["Run", "Running", "Requested a run of", "a scheduled task"], "schedule-run"),
    tool("tern_queue", "Manage queued messages", ["Manage", "Managing", "Managed", "queued messages"], "queue-edit"),
    tool("tern_pending_request", "Handle pending questions", ["Handle", "Handling", "Handled", "pending questions"], "question-respond"),
    tool("tern_workflow", "Use workflow runs", ["Use", "Using", "Used", "workflow runs"], "thread-send"),
    tool("tern_submit_output", "Submit the result", ["Submit", "Submitting", "Submitted", "the result"], "thread-send"),
    tool("tern_queue_list", "List queued messages", ["List", "Listing", "Listed", "queued messages"], "queue-list"),
    tool("tern_queue_read", "Read a queued message", ["Read", "Reading", "Read", "a queued message"], "queue-read"),
    tool("tern_queue_edit", "Edit a queued message", ["Edit", "Editing", "Edited", "a queued message"], "queue-edit"),
    tool("tern_queue_cancel", "Cancel a queued run", ["Cancel", "Canceling", "Requested cancellation of", "a queued run"], "queue-cancel"),
    tool("tern_queue_reorder", "Reorder a queued run", ["Reorder", "Reordering", "Reordered", "a queued run"], "queue-reorder"),
    tool("tern_queue_promote_to_steer", "Steer with a queued message", ["Steer with", "Steering with", "Requested steering with", "a queued message"], "queue-steer"),
    tool("tern_pending_request_list", "List pending questions", ["List", "Listing", "Listed", "pending questions"], "question-list"),
    tool("tern_pending_request_read", "Read pending questions", ["Read", "Reading", "Read", "pending questions"], "question-read"),
    tool("tern_pending_request_respond", "Answer pending questions", ["Answer", "Answering", "Answered", "pending questions"], "question-respond"),
    tool("tern_thread_configuration", "Read thread configuration", ["Read", "Reading", "Read", "thread configuration"], "thread-configuration"),
    tool("tern_thread_configure", "Use thread model settings", ["Use", "Using", "Used", "thread model settings"], "thread-configure"),
    tool("tern_thread_transfer", "Use thread transfers", ["Use", "Using", "Used", "thread transfers"], "thread-fork"),
    tool("tern_thread_fork", "Fork this thread", ["Fork", "Forking", "Requested a fork of", "this thread"], "thread-fork"),
    tool("tern_thread_merge_back", "Merge thread context", ["Merge", "Merging", "Requested a merge of", "thread context"], "thread-merge"),
    tool("tern_thread_search", "Search thread content", ["Search", "Searching", "Searched", "thread content"], "thread-search"),
    tool("tern_thread_transfers", "Read thread transfers", ["Read", "Reading", "Read", "thread transfers"], "thread-transfers"),
    tool("tern_thread_organize", "Organize a thread", ["Organize", "Organizing", "Organized", "a thread"], "thread-organize"),
    tool("tern_thread_update", "Update tern thread metadata", ["Update", "Updating", "Updated", "tern thread metadata"], "thread-update"),
    tool("tern_worktree_list", "List workspace branches", ["List", "Listing", "Listed", "workspace branches"], "worktree-list"),
    tool("tern_preview_list", "List preview tabs", ["List", "Listing", "Listed", "preview tabs"], "browser"),
    tool("tern_preview_close", "Close a preview tab", ["Close", "Closing", "Closed", "a preview tab"], "browser"),
    tool("tern_panel_open", "Open a panel tab", ["Open", "Opening", "Opened", "a panel tab"], "browser"),
    tool("list_workflows", "List workflows", ["List", "Listing", "Listed", "workflows"], "workflow-list"),
    tool("workflow_guide", "Read how to write a workflow", ["Read", "Reading", "Read", "how to write a workflow"], "workflow-read"),
    tool("read_workflow_definition", "Read a workflow definition", ["Read", "Reading", "Read", "a workflow definition"], "workflow-read"),
    tool("save_workflow_draft", "Save a workflow draft", ["Save", "Saving", "Saved", "a workflow draft"], "workflow-draft"),
    tool("start_workflow", "Start a workflow run", ["Start", "Starting", "Started", "a workflow run"], "workflow-start"),
    tool("list_workflow_runs", "List workflow runs", ["List", "Listing", "Listed", "workflow runs"], "workflow-list"),
    tool("read_workflow_run", "Read a workflow run", ["Read", "Reading", "Read", "a workflow run"], "workflow-read"),
    tool("control_workflow_run", "Change a workflow run", ["Change", "Changing", "Changed", "a workflow run"], "workflow-control"),
    tool("tern_environment_read", "Read environment preferences", ["Read", "Reading", "Read", "environment preferences"], "environment-read"),
    tool("tern_environment_links", "List linked environments", ["List", "Listing", "Listed", "linked environments"], "environment-links"),
    tool("tern_environment_link", "Ask to link an environment", ["Ask to link", "Asking to link", "Asked to link", "an environment"], "environment-link"),
    tool("tern_environment_unlink", "Forget a linked environment", ["Forget", "Forgetting", "Forgot", "a linked environment"], "environment-unlink"),
    tool("tern_environment_preferences_update", "Update environment preferences", ["Update", "Updating", "Updated", "environment preferences"], "environment-update"),
    tool("tern_theme_read", "Read themes", ["Read", "Reading", "Read", "themes"], "theme-read"),
    tool("tern_theme_set", "Set the theme", ["Set", "Setting", "Set", "the theme"], "theme-set"),
    tool("tern_thread_launch", "Launch a project thread", ["Launch", "Launching", "Launched", "a project thread"], "thread-create"),
    tool("tern_project_list", "List projects", ["List", "Listing", "Listed", "projects"], "project-list"),
    tool("tern_project_read", "Read a project", ["Read", "Reading", "Read", "a project"], "project-read"),
    tool("tern_project_create", "Register a project", ["Register", "Registering", "Registered", "a project"], "project-create"),
    tool("tern_project_update", "Update a project", ["Update", "Updating", "Updated", "a project"], "project-update"),
    tool("tern_project_delete", "Delete a project", ["Delete", "Deleting", "Deleted", "a project"], "project-delete"),
    tool("tern_project_clone", "Clone a repository", ["Clone", "Cloning", "Cloned", "a repository"], "project-clone"),
    tool("tern_attachment_prepare_upload", "Prepare an attachment upload", ["Prepare", "Preparing", "Prepared", "an attachment upload"], "attachment-prepare"),
    tool("tern_attachment_discard", "Discard a pending attachment", ["Discard", "Discarding", "Discarded", "a pending attachment"], "attachment-discard"),
    tool("tern_thread_send_attachments", "Send attachments", ["Send", "Sending", "Sent", "attachments"], "attachment-send"),
    tool("html_preview", "Preview an HTML page", ["Preview", "Previewing", "Previewed", "an HTML page"], "html-preview"),
    tool("html_render", "Render an HTML page", ["Render", "Rendering", "Rendered", "an HTML page"], "html-render"),
    tool("send_to_user", "Send a message", ["Send", "Sending", "Sent", "a message"], "send-to-user"),
];

/// `TERN_MCP_TOOL_NAMES`: the tern tool names, in source order.
pub const TERN_MCP_TOOL_NAMES: &[&str] = &[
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

/// The MCP server names tern's tools are or were registered under, as agents write them. Codex
/// registers `tern-direct` for the tools kept out of Code Mode.
const TERN_MCP_SERVER_ALIASES: [&str; 8] = [
    "tern",
    "tern-direct",
    "tern_direct",
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
];

static TOOLS_BY_NAME: LazyLock<HashMap<&'static str, &'static TernMcpToolDefinition>> =
    LazyLock::new(|| {
        TERN_MCP_TOOLS
            .iter()
            .map(|tool| (tool.name, tool))
            .collect()
    });

/// One of tern's tools by its own name, today's or the one it had before.
fn definition(name: &str) -> Option<&'static TernMcpToolDefinition> {
    TOOLS_BY_NAME.get(&*current_tool_name(name)).copied()
}

/// `TERN_MCP_TOOL_NAMES.has(name)`: whether `name` is exactly one of tern's tools' own names.
pub fn is_tern_mcp_tool(name: &str) -> bool {
    definition(name).is_some()
}

/// Today's name of one of tern's tools.
pub fn own_tool_name(name: &str) -> Option<&'static str> {
    definition(name).map(|tool| tool.name)
}

/// JavaScript's `\s`.
const SPACE: &str =
    r"[\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
/// JavaScript's `.`, which stops at every line terminator.
const ANY: &str = r"[^\n\r\x{2028}\x{2029}]";

fn regex(pattern: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "the fixed tool-name expressions substitute complete whitespace and line-terminator classes at standalone placeholders"
    )]
    let compiled =
        Regex::new(&pattern.replace("{s}", SPACE).replace("{any}", ANY)).expect("a valid pattern");
    compiled
}

static COMPLETION_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i){s}+(?:complete|completed){s}*$"));
static MCP_NAME: LazyLock<Regex> =
    LazyLock::new(|| regex(r"(?i)^mcp__(?P<server>{any}+?)__(?P<tool>{any}+)$"));
// The separator may be a middle dot (U+00B7) between spaces, as some agents title calls.
static NAMESPACED_NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"(?i)^(?P<server>t3[-_]code[-_]direct|t3-code|t3_code|t3code|tern[-_]direct|tern)(?:[.:/]|{s}*\x{B7}{s}*)(?P<tool>{any}+)$",
    )
});
static PREFIXED_NAME: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"(?i)^(?:mcp[-_]{1,2})?(?:t3[-_ ]?code|tern)(?:__|[-_.:/ ])(?P<tool>{any}+)$")
});
static THREAD_SERVER_PREFIX: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^t3-code-"));

/// `parseT3McpToolName`: the tool a label names. ACP tool prefixes vary, so it matches loosely,
/// but an unqualified name must be a known tool.
fn parse_tern_mcp_tool_name(value: &str) -> Option<String> {
    let label = COMPLETION_SUFFIX.replace(value, "");
    let label = js_trim(&label);
    if let Some(captures) = MCP_NAME.captures(label) {
        let server = captures["server"].to_lowercase();
        return TERN_MCP_SERVER_ALIASES
            .contains(&server.as_str())
            .then(|| captures["tool"].to_owned());
    }
    if let Some(captures) = NAMESPACED_NAME.captures(label) {
        return Some(captures["tool"].to_owned());
    }
    // First, since `tern_thread_read` also reads as the tool `thread_read` of the server `tern`.
    if is_tern_mcp_tool(label) {
        return Some(label.to_owned());
    }
    let candidate = PREFIXED_NAME.captures(label).map_or(label, |captures| {
        captures.name("tool").map_or(label, |tool| tool.as_str())
    });
    if is_tern_mcp_tool(candidate) {
        return Some(candidate.to_owned());
    }
    // OpenCode 2's per-thread server names can hold underscores; take the longest known suffix.
    if !THREAD_SERVER_PREFIX.is_match(label) {
        return None;
    }
    // Only former names are read here: no agent names servers so since tern's took its name.
    let label = label.replace("_t3_", "_tern_");
    let mut longest: Option<&str> = None;
    for tool in TERN_MCP_TOOL_NAMES {
        let suffixed = label.len() > tool.len()
            && label.ends_with(tool)
            && label.as_bytes()[label.len() - tool.len() - 1] == b'_';
        if suffixed && tool.len() > longest.map_or(0, str::len) {
            longest = Some(tool);
        }
    }
    longest.map(str::to_owned)
}

/// `resolveT3McpToolId`: the tern tool a provider's tool name resolves to.
pub fn resolve_tern_mcp_tool_id(tool_name: Option<&str>) -> Option<&'static str> {
    definition(&parse_tern_mcp_tool_name(tool_name?)?).map(|tool| tool.name)
}

/// `ACTION_TOOLS`: an action tool presents each call as the single-purpose tool its action
/// replaced.
fn action_tool(name: &str, action: &str) -> Option<String> {
    match name {
        "preview_act" => Some(format!("preview_{action}")),
        "tern_queue" => Some(format!("tern_queue_{action}")),
        "tern_pending_request" => Some(format!("tern_pending_request_{action}")),
        "tern_thread_transfer" => match action {
            "fork" => Some("tern_thread_fork".to_owned()),
            "merge_back" => Some("tern_thread_merge_back".to_owned()),
            "status" => Some("tern_thread_transfers".to_owned()),
            _ => None,
        },
        _ => None,
    }
}

/// `resolveT3McpToolDefinition`: a call's tool. Pass the call's input so an action tool resolves
/// to the labels and summary of its action.
pub fn resolve_tern_mcp_tool_definition(
    tool_name: Option<&str>,
    input: Option<&Value>,
) -> Option<&'static TernMcpToolDefinition> {
    let tool = definition(&parse_tern_mcp_tool_name(tool_name?)?)?;
    let action = input
        .and_then(|input| input.get("action"))
        .and_then(Value::as_str);
    Some(
        action
            .and_then(|action| action_tool(tool.name, action))
            .and_then(|name| definition(&name))
            .unwrap_or(tool),
    )
}

/// The tool of tern's own server an approval is for, as the approval's item names it:
/// `tern.<tool>`, with the tool an action or the `tool_call` proxy picks. `None` for another
/// server's tool, one tern does not know, or a name without its server, which any server's tool
/// may have.
pub fn own_approval_tool(server: &str, tool: &str, input: Option<&Value>) -> Option<String> {
    // Only today's names: a server a session has now under a former one is someone else's.
    if !["tern", "tern-direct", "tern_direct"].contains(&server.to_lowercase().as_str()) {
        return None;
    }
    let field = |key: &str| input.and_then(|input| input.get(key));
    let (tool, input) = if tool == "tool_call" {
        (field("name")?.as_str().map(js_trim)?, field("arguments"))
    } else {
        (tool, input)
    };
    let known = is_tern_mcp_tool(tool)
        .then(|| resolve_tern_mcp_tool_definition(Some(tool), input))
        .flatten()?;
    Some(format!("{SERVER}.{}", known.name))
}

/// The same for a name Claude gives a tool, `mcp__<server>__<tool>`.
pub fn own_approval_tool_named(name: &str, input: Option<&Value>) -> Option<String> {
    let captures = MCP_NAME.captures(name)?;
    own_approval_tool(&captures["server"], &captures["tool"], input)
}

/// `resolveT3McpSummaryAction`: the summary a call reads as. Some tools' summaries depend on which
/// fields a call sets (`ACTION_SUMMARIES`).
pub fn resolve_tern_mcp_summary_action(
    tool_name: Option<&str>,
    input: Option<&Value>,
) -> Option<&'static str> {
    let definition = resolve_tern_mcp_tool_definition(tool_name, input)?;
    let name = tool_name.and_then(|name| resolve_tern_mcp_tool_id(Some(name)));
    // `typeof input === "object"`: an array has none of the fields.
    let has = |key: &str| match input {
        Some(Value::Object(fields)) => Some(fields.contains_key(key)),
        Some(Value::Array(_)) => Some(false),
        _ => None,
    };
    let summarized = match name {
        Some("tern_thread_configure") => has("modelSelection").map(|set| {
            if set {
                "thread-configure"
            } else {
                "thread-configuration"
            }
        }),
        Some("schedule_task") => has("scheduledTaskId").map(|set| {
            if set {
                "schedule-update"
            } else {
                "schedule-create"
            }
        }),
        _ => None,
    };
    Some(summarized.unwrap_or(definition.summary_action))
}

/// `resolveT3McpToolPresentation`'s display name.
pub fn resolve_tern_mcp_tool_display_name(
    tool_name: Option<&str>,
    input: Option<&Value>,
) -> Option<&'static str> {
    resolve_tern_mcp_tool_definition(tool_name, input).map(|tool| tool.display_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_names_are_the_table_in_order() {
        let names: Vec<&str> = TERN_MCP_TOOLS.iter().map(|tool| tool.name).collect();
        assert_eq!(names, TERN_MCP_TOOL_NAMES);
        assert_eq!(TOOLS_BY_NAME.len(), TERN_MCP_TOOL_NAMES.len());
    }

    #[test]
    fn recognizes_every_tern_tool_across_provider_prefixes_and_completion_suffixes() {
        for tool in TERN_MCP_TOOL_NAMES {
            let presentation = resolve_tern_mcp_tool_display_name(Some(tool), None);
            assert!(presentation.is_some(), "{tool}");
            for prefix in [
                "mcp__t3-code__",
                "mcp__t3_code__",
                "mcp__t3code__",
                "T3-code.",
                "t3code.",
                "t3-code-direct.",
                "mcp__t3_code_direct__",
                "t3_code/",
                "t3code:",
                "mcp_t3-code_",
                "T3 Code ",
                "t3-code \u{B7} ",
                "mcp__tern__",
                "mcp__tern_direct__",
                "tern.",
                "tern-direct.",
                "tern/",
                "mcp_tern_",
                "tern \u{B7} ",
            ] {
                let name = format!("{prefix}{tool} completed");
                assert_eq!(
                    resolve_tern_mcp_tool_display_name(Some(&name), None),
                    presentation,
                    "{name}"
                );
            }
            let other = format!("mcp__another-server__{tool}");
            assert_eq!(
                resolve_tern_mcp_tool_display_name(Some(&other), None),
                None,
                "{tool}"
            );
        }
    }

    #[test]
    fn reads_the_names_stored_threads_have_as_todays() {
        for name in [
            "t3_thread_wait",
            "mcp__t3-code__t3_thread_wait",
            "t3-code-direct.t3_thread_wait",
            "t3-code-thread_1_t3_thread_wait",
        ] {
            assert_eq!(
                resolve_tern_mcp_tool_id(Some(name)),
                Some("tern_thread_wait"),
                "{name}"
            );
        }
        assert_eq!(
            resolve_tern_mcp_tool_id(Some("tern_thread_wait")),
            Some("tern_thread_wait")
        );
        assert_eq!(
            resolve_tern_mcp_tool_id(Some("mcp__other__t3_thread_wait")),
            None
        );
        assert_eq!(
            resolve_tern_mcp_summary_action(Some("t3_thread_configure"), Some(&json!({}))),
            Some("thread-configuration")
        );
        // A call is asked about in tern's words only when tern's own server asks.
        assert_eq!(own_approval_tool("t3-code", "delegate_task", None), None);
        assert_eq!(
            own_approval_tool("tern-direct", "delegate_task", None).as_deref(),
            Some("tern.delegate_task")
        );
    }

    #[test]
    fn matches_opencode_2_per_thread_server_names_whose_thread_ids_hold_underscores() {
        assert_eq!(
            resolve_tern_mcp_tool_display_name(
                Some("t3-code-thread_opencode2-adapter_delegate_task"),
                None
            ),
            Some("Delegate a child task"),
        );
        assert_eq!(
            resolve_tern_mcp_tool_display_name(
                Some("t3-code-thread_opencode2-adapter_not_a_tool"),
                None
            ),
            None,
        );
    }

    #[test]
    fn labels_an_action_tool_call_as_the_action_it_ran() {
        let labels = |name: &str, input: Value| {
            resolve_tern_mcp_tool_definition(Some(name), Some(&input)).map(|tool| tool.labels)
        };
        assert_eq!(
            labels("mcp__t3-code__preview_act", json!({ "action": "type" })),
            labels("preview_type", json!(null)),
        );
        assert_eq!(
            labels("tern_thread_transfer", json!({ "action": "fork" })),
            labels("tern_thread_fork", json!(null)),
        );
        assert_eq!(
            labels("preview_act", json!({ "action": "unknown" })).unwrap()[2],
            "Used"
        );
    }

    #[test]
    fn summarizes_an_action_tool_by_the_action_each_call_ran() {
        let summary =
            |name: &str, input: Value| resolve_tern_mcp_summary_action(Some(name), Some(&input));
        assert_eq!(
            summary("mcp__t3-code__tern_queue", json!({ "action": "list" })),
            Some("queue-list")
        );
        assert_eq!(
            summary("tern_queue", json!({ "action": "edit" })),
            Some("queue-edit")
        );
        assert_eq!(
            summary("tern_thread_transfer", json!({ "action": "status" })),
            Some("thread-transfers")
        );
        assert_eq!(
            summary("tern_thread_configure", json!({})),
            Some("thread-configuration")
        );
        assert_eq!(
            summary("tern_thread_configure", json!(null)),
            Some("thread-configure")
        );
        assert_eq!(
            summary("schedule_task", json!({ "scheduledTaskId": "task-1" })),
            Some("schedule-update")
        );
        assert_eq!(
            summary("delegate_task", json!({ "task": "x" })),
            Some("delegate")
        );
    }

    #[test]
    fn resolves_ids_only_for_known_tools() {
        assert_eq!(
            resolve_tern_mcp_tool_id(Some("t3-code.html_render")),
            Some("html_render")
        );
        assert_eq!(resolve_tern_mcp_tool_id(Some("t3-code.unknown")), None);
        assert_eq!(resolve_tern_mcp_tool_id(Some("Bash")), None);
        assert_eq!(resolve_tern_mcp_tool_id(None), None);
        assert!(is_tern_mcp_tool("device_open"));
        assert!(!is_tern_mcp_tool("mcp__t3-code__device_open"));
    }
}
