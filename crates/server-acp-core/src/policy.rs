//! What the client lets an ACP agent do on its own, ported from upstream's
//! `packages/provider-acp/src/server/clientPolicy.ts`: which files a tool call changes, whether a
//! permission request is allowed, asked or denied under the thread's runtime policy, and the
//! execute grants an approval leaves behind.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::model::js::js_trim;

mod paths;

use paths::{
    acp_canonical_path_for_containment, acp_path_is_within_root, resolve_acp_permission_path,
};
use tern_server_paths::{is_absolute, is_on_unknown_share, is_separator};

/// The thread's runtime policy as ACP permission checks read it (`AcpRuntimePolicy`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AcpRuntimePolicy {
    /// The runtime mode's wire string, such as `approval-required` or `full-access`.
    pub runtime_mode: String,
    /// The thread's working folder, if it has one.
    pub cwd: Option<String>,
    /// The approval policy as sent; `None` when upstream's is `undefined`.
    pub approval_policy: Option<Value>,
    /// The sandbox policy as sent; `None` when upstream's is `undefined`.
    pub sandbox_policy: Option<Value>,
    /// The thread's other folders.
    pub workspace: Option<AcpWorkspace>,
}

/// The folders of a multi-folder thread beside its working folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AcpWorkspace {
    /// Folders the agent may write in, as written.
    pub extra_roots: Vec<String>,
}

/// What the client does with a request (`AcpPermissionDisposition`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpPermissionDisposition {
    /// Approve it without asking.
    Allow,
    /// Ask the user.
    Ask,
    /// Refuse it without asking.
    Deny,
}

impl AcpPermissionDisposition {
    /// The wire string upstream uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }
}

/// Every path a file change touches, each exactly as the agent sent it, or unknown when any part
/// of the change could not be read (`AcpChangedPaths`). An unknown change is never approved by a
/// folder check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcpChangedPaths {
    /// The paths, in the order they were first named, each once.
    Paths(Vec<String>),
    /// Some part of the change named no checkable path (upstream's `"unknown"`).
    Unknown,
}

impl AcpChangedPaths {
    /// Whether it is unknown or names at least one path, so a tool call keeps it.
    pub fn is_worth_keeping(&self) -> bool {
        match self {
            Self::Unknown => true,
            Self::Paths(paths) => !paths.is_empty(),
        }
    }

    /// As upstream serializes it: an array of paths or `"unknown"`.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Unknown => Value::String("unknown".to_owned()),
            Self::Paths(paths) => Value::Array(paths.iter().cloned().map(Value::String).collect()),
        }
    }
}

/// The value as a record (`unknownRecord`): an object, not an array or null.
pub fn unknown_record(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

/// A change that names more paths than this is treated as unknown rather than resolved one by one.
const MAX_ACP_CHANGED_PATHS: usize = 256;

/// The keys of a tool call's raw input that name a file it changes.
pub const ACP_RAW_INPUT_PATH_KEYS: [&str; 3] = ["path", "filePath", "file_path"];

#[expect(
    clippy::expect_used,
    reason = "the fixed short regex uses supported syntax"
)]
static URL_SCHEME_OR_DRIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").expect("valid regex"));

/// The path as given when policy can resolve it the way the agent will. Blank strings,
/// non-strings and NUL bytes name no file. A relative path that starts with `~`, has a URL scheme
/// or drive prefix, or uses backslashes on a POSIX host may mean another file to the agent than it
/// does when joined to the working directory.
fn acp_checkable_path(value: Option<&Value>) -> Option<&str> {
    let value = value?.as_str()?;
    if js_trim(value).is_empty() || value.contains('\0') {
        return None;
    }
    if is_absolute(value) {
        return Some(value);
    }
    if value.starts_with('~') || URL_SCHEME_OR_DRIVE.is_match(value) {
        return None;
    }
    if !is_separator('\\') && value.contains('\\') {
        return None;
    }
    Some(value)
}

/// Both sets together; unknown stays unknown (`mergeAcpChangedPaths`).
pub fn merge_acp_changed_paths(
    left: Option<&AcpChangedPaths>,
    right: Option<&AcpChangedPaths>,
) -> AcpChangedPaths {
    let left = match left {
        Some(AcpChangedPaths::Unknown) => return AcpChangedPaths::Unknown,
        Some(AcpChangedPaths::Paths(paths)) => Some(paths),
        None => None,
    };
    let right = match right {
        Some(AcpChangedPaths::Unknown) => return AcpChangedPaths::Unknown,
        Some(AcpChangedPaths::Paths(paths)) => Some(paths),
        None => None,
    };
    let Some(left) = left.filter(|left| !left.is_empty()) else {
        return AcpChangedPaths::Paths(right.cloned().unwrap_or_default());
    };
    let Some(right) = right.filter(|right| !right.is_empty()) else {
        return AcpChangedPaths::Paths(left.clone());
    };
    let mut seen = HashSet::new();
    let merged: Vec<String> = left
        .iter()
        .chain(right)
        .filter(|path| seen.insert(path.as_str()))
        .cloned()
        .collect();
    if merged.len() > MAX_ACP_CHANGED_PATHS {
        AcpChangedPaths::Unknown
    } else {
        AcpChangedPaths::Paths(merged)
    }
}

/// The one reading of which files a tool call changes (`acpChangedPathsOfToolCall`), for a
/// permission request and for every notification of the call it names: its locations, its diffs
/// and the path keys of its raw input. A part without a checkable path, or of a kind this client
/// does not know, makes it all unknown. `tool_call` is the ACP tool call object as sent.
pub fn acp_changed_paths_of_tool_call(tool_call: &Value) -> AcpChangedPaths {
    acp_changed_paths_of_parts(
        tool_call.get("locations"),
        tool_call.get("content"),
        tool_call.get("rawInput"),
    )
}

/// [`acp_changed_paths_of_tool_call`] of a tool call's `locations`, `content` and `rawInput`,
/// each `None` when absent.
pub fn acp_changed_paths_of_parts(
    locations: Option<&Value>,
    content: Option<&Value>,
    raw_input: Option<&Value>,
) -> AcpChangedPaths {
    let mut reading = PathReading::default();
    match locations {
        Some(Value::Array(locations)) => {
            for location in locations {
                reading.require(
                    unknown_record(Some(location)).and_then(|location| location.get("path")),
                );
            }
        }
        None | Some(Value::Null) => {}
        Some(_) => reading.complete = false,
    }
    match content {
        Some(Value::Array(content)) => {
            for value in content {
                let entry = unknown_record(Some(value));
                let entry_type = entry
                    .and_then(|entry| entry.get("type"))
                    .and_then(Value::as_str);
                if matches!(entry_type, Some("content" | "terminal")) {
                    continue;
                }
                let (Some(entry), Some("diff")) = (entry, entry_type) else {
                    reading.complete = false;
                    continue;
                };
                let changes = match entry.get("changes") {
                    None | Some(Value::Null) => {
                        reading.require(entry.get("path"));
                        continue;
                    }
                    Some(Value::Array(changes)) => changes,
                    Some(_) => {
                        reading.complete = false;
                        continue;
                    }
                };
                if !matches!(entry.get("path"), None | Some(Value::Null)) {
                    reading.require(entry.get("path"));
                }
                for value in changes {
                    let change = unknown_record(Some(value));
                    let field = |key: &str| change.and_then(|change| change.get(key));
                    match field("operation").and_then(Value::as_str) {
                        Some("move") => {
                            reading.require(field("oldPath"));
                            reading.require(field("path"));
                        }
                        // A copy only reads its source.
                        Some("add" | "delete" | "modify" | "copy") => {
                            reading.require(field("path"))
                        }
                        // An operation this client does not know may write where its fields do not
                        // show.
                        _ => reading.complete = false,
                    }
                }
            }
        }
        None | Some(Value::Null) => {}
        Some(_) => reading.complete = false,
    }
    if let Some(input) = unknown_record(raw_input) {
        for key in ACP_RAW_INPUT_PATH_KEYS {
            let value = input.get(key);
            if !matches!(value, None | Some(Value::Null)) {
                reading.require(value);
            }
        }
    }
    if reading.complete && reading.paths.len() <= MAX_ACP_CHANGED_PATHS {
        AcpChangedPaths::Paths(reading.paths)
    } else {
        AcpChangedPaths::Unknown
    }
}

/// The paths read so far, each once, and whether every part named one.
struct PathReading {
    paths: Vec<String>,
    seen: HashSet<String>,
    complete: bool,
}

impl Default for PathReading {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            seen: HashSet::new(),
            complete: true,
        }
    }
}

impl PathReading {
    fn require(&mut self, value: Option<&Value>) {
        match acp_checkable_path(value) {
            None => self.complete = false,
            Some(path) => {
                if self.seen.insert(path.to_owned()) {
                    self.paths.push(path.to_owned());
                }
            }
        }
    }
}

fn acp_policy_requires_approval(policy: &AcpRuntimePolicy) -> bool {
    match &policy.approval_policy {
        None => policy.runtime_mode == "approval-required",
        Some(policy) => policy.as_str() != Some("never"),
    }
}

fn is_acp_read_kind(kind: &str) -> bool {
    matches!(kind, "read" | "search" | "think")
}

fn is_acp_mutation_kind(kind: &str) -> bool {
    matches!(kind, "edit" | "delete" | "move")
}

/// The sandbox policy's `type`: `None` when there is no record or no `type` (upstream's
/// `undefined`), and `Some(None)` when `type` is not a string.
fn sandbox_type(policy: &AcpRuntimePolicy) -> Option<Option<&str>> {
    unknown_record(policy.sandbox_policy.as_ref())
        .and_then(|sandbox| sandbox.get("type"))
        .map(Value::as_str)
}

/// Reads never ask; an absent sandbox implies read-only in approval-required mode.
fn acp_read_disposition(policy: &AcpRuntimePolicy) -> AcpPermissionDisposition {
    match sandbox_type(policy) {
        None
        | Some(Some("readOnly" | "workspaceWrite" | "dangerFullAccess" | "externalSandbox")) => {
            AcpPermissionDisposition::Allow
        }
        _ => AcpPermissionDisposition::Deny,
    }
}

/// True when the change names at least one path and every path is inside `cwd`, a sandbox
/// writable root or one of the thread's other folders.
fn acp_mutation_stays_in_workspace(
    policy: &AcpRuntimePolicy,
    sandbox_policy: Option<&Map<String, Value>>,
    changed_paths: &AcpChangedPaths,
) -> bool {
    let AcpChangedPaths::Paths(changed_paths) = changed_paths else {
        return false;
    };
    if changed_paths.is_empty() {
        return false;
    }
    let cwd = match policy.cwd.as_deref() {
        Some(cwd) if !js_trim(cwd).is_empty() => {
            let process_cwd = std::env::current_dir()
                .map(|dir| dir.to_string_lossy().into_owned())
                .unwrap_or_default();
            resolve_acp_permission_path(cwd, Some(&process_cwd))
        }
        _ => None,
    };
    let mut written_roots: Vec<String> = Vec::from_iter(cwd.clone());
    let sandbox_roots = sandbox_policy
        .and_then(|sandbox| sandbox.get("writableRoots"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let extra_roots = policy
        .workspace
        .iter()
        .flat_map(|workspace| workspace.extra_roots.iter().map(String::as_str));
    written_roots.extend(
        sandbox_roots
            .chain(extra_roots)
            .filter_map(|root| resolve_acp_permission_path(root, cwd.as_deref())),
    );
    let roots: Vec<String> = written_roots
        .iter()
        .filter_map(|root| acp_canonical_path_for_containment(root))
        .collect();
    if roots.is_empty() {
        return false;
    }
    changed_paths.iter().all(|changed_path| {
        resolve_acp_permission_path(changed_path, cwd.as_deref())
            .filter(|resolved| !is_on_unknown_share(resolved, &written_roots))
            .and_then(|resolved| acp_canonical_path_for_containment(&resolved))
            .is_some_and(|canonical| {
                roots
                    .iter()
                    .any(|root| acp_path_is_within_root(&canonical, root))
            })
    })
}

fn acp_operation_disposition(
    policy: &AcpRuntimePolicy,
    kind: Option<&str>,
    changed_paths: &AcpChangedPaths,
) -> AcpPermissionDisposition {
    let kind = kind.unwrap_or("other");
    if is_acp_read_kind(kind) {
        return acp_read_disposition(policy);
    }
    if acp_policy_requires_approval(policy) {
        return AcpPermissionDisposition::Ask;
    }
    let sandbox = unknown_record(policy.sandbox_policy.as_ref());
    match sandbox_type(policy) {
        Some(Some("readOnly")) => AcpPermissionDisposition::Deny,
        Some(Some("workspaceWrite")) => {
            if is_acp_mutation_kind(kind)
                && acp_mutation_stays_in_workspace(policy, sandbox, changed_paths)
            {
                AcpPermissionDisposition::Allow
            } else {
                AcpPermissionDisposition::Deny
            }
        }
        Some(Some("dangerFullAccess" | "externalSandbox")) => AcpPermissionDisposition::Allow,
        None => {
            if policy.runtime_mode == "approval-required" {
                return AcpPermissionDisposition::Deny;
            }
            if policy.runtime_mode == "auto-accept-edits" && policy.approval_policy.is_none() {
                // Auto-accept covers file changes in the thread's own folders; the user decides the
                // rest.
                return if is_acp_mutation_kind(kind)
                    && acp_mutation_stays_in_workspace(policy, None, changed_paths)
                {
                    AcpPermissionDisposition::Allow
                } else {
                    AcpPermissionDisposition::Ask
                };
            }
            AcpPermissionDisposition::Allow
        }
        _ => AcpPermissionDisposition::Deny,
    }
}

/// What to do with an ACP `session/request_permission` request (`acpPermissionDisposition`).
/// `request` is the request's params as sent.
pub fn acp_permission_disposition(
    policy: &AcpRuntimePolicy,
    request: &Value,
) -> AcpPermissionDisposition {
    let tool_call = request.get("toolCall").unwrap_or(&Value::Null);
    acp_operation_disposition(
        policy,
        tool_call.get("kind").and_then(Value::as_str),
        &acp_changed_paths_of_tool_call(tool_call),
    )
}

/// Whether an MCP tool approval elicitation is answered by policy
/// (`acpMcpToolApprovalElicitationDisposition`): `None` unless the request is a form tagged as an
/// MCP tool approval, by `_meta.codex_approval_kind` or a native request id. tern's authenticated MCP
/// endpoint enforces scope, so only explicit approval mode needs a user prompt.
pub fn acp_mcp_tool_approval_elicitation_disposition(
    policy: &AcpRuntimePolicy,
    request: &Value,
    native_request_id: Option<&str>,
) -> Option<AcpPermissionDisposition> {
    let tagged = unknown_record(request.get("_meta"))
        .and_then(|meta| meta.get("codex_approval_kind"))
        .and_then(Value::as_str)
        == Some("mcp_tool_call");
    let tagged_by_id =
        native_request_id.is_some_and(|id| id.starts_with("mcp_tool_call_approval_"));
    if request.get("mode").and_then(Value::as_str) != Some("form") || (!tagged && !tagged_by_id) {
        return None;
    }
    Some(if acp_policy_requires_approval(policy) {
        AcpPermissionDisposition::Ask
    } else {
        AcpPermissionDisposition::Allow
    })
}

/// Whether the agent may run a client terminal (`acpClientExecuteDisposition`).
pub fn acp_client_execute_disposition(policy: &AcpRuntimePolicy) -> AcpPermissionDisposition {
    acp_operation_disposition(policy, Some("execute"), &AcpChangedPaths::Paths(Vec::new()))
}

/// How long an approval holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpApprovalScope {
    /// For the rest of the session.
    Session,
    /// For the turn it was given in.
    Turn,
}

/// An approval the user gave (`AcpApprovalGrantInput`).
#[derive(Clone, Copy, Debug)]
pub struct AcpApprovalGrantInput<'a> {
    /// The approved request's ACP tool kind, after id-only requests take their tracked call's kind.
    pub tool_kind: &'a str,
    /// How long it holds.
    pub scope: AcpApprovalScope,
    /// The turn it was given in.
    pub turn_key: &'a str,
}

/// The execute grants of one session (`makeAcpClientPolicyGrants`). ACP cannot link commands to
/// terminals, so an approved execute request grants execution for the turn or, accepted for the
/// session, for the session.
#[derive(Clone, Debug, Default)]
pub struct AcpClientPolicyGrants {
    session_execute: bool,
    turn_execute: Option<String>,
}

impl AcpClientPolicyGrants {
    /// No grants.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records an approval. Other kinds also show as command cards, but approving them must not
    /// open terminals.
    pub fn record_approval(&mut self, input: AcpApprovalGrantInput<'_>) {
        if input.tool_kind != "execute" {
            return;
        }
        match input.scope {
            AcpApprovalScope::Session => self.session_execute = true,
            AcpApprovalScope::Turn => self.turn_execute = Some(input.turn_key.to_owned()),
        }
    }

    /// Whether a terminal may run in the turn.
    pub fn allows_execute(&self, turn_key: Option<&str>) -> bool {
        self.session_execute
            || turn_key.is_some_and(|turn_key| self.turn_execute.as_deref() == Some(turn_key))
    }
}

#[cfg(test)]
mod tests;
