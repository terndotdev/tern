//! The client policy against upstream's `clientPolicy.test.ts` cases.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use super::*;

use AcpPermissionDisposition::{Allow, Ask, Deny};

/// A folder removed when dropped, for the tests with links.
struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "{prefix}{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }

    fn join(&self, path: &str) -> String {
        self.0.join(path).to_string_lossy().into_owned()
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn symlink(target: &str, link: &str) {
    tern_server_paths::testing::link(target.as_ref(), link.as_ref()).expect("symlink");
}

fn process_path(path: &str) -> String {
    tern_server_paths::resolve_here(&[path])
}

fn join(root: &str, path: &str) -> String {
    Path::new(root).join(path).to_string_lossy().into_owned()
}

fn request(kind: &str, locations: Option<Value>) -> Value {
    let mut tool_call = json!({ "kind": kind });
    if let Some(locations) = locations {
        tool_call["locations"] = locations;
    }
    tool_call["toolCallId"] = json!("permission-tool-call");
    json!({ "options": [], "sessionId": "permission-session", "toolCall": tool_call })
}

fn at(paths: &[&str]) -> Option<Value> {
    Some(Value::Array(
        paths.iter().map(|path| json!({ "path": path })).collect(),
    ))
}

fn policy(runtime_mode: &str, cwd: &str) -> AcpRuntimePolicy {
    AcpRuntimePolicy {
        runtime_mode: runtime_mode.to_owned(),
        cwd: Some(cwd.to_owned()),
        ..AcpRuntimePolicy::default()
    }
}

fn workspace_write(cwd: &str, writable_roots: &[&str]) -> AcpRuntimePolicy {
    AcpRuntimePolicy {
        approval_policy: Some(json!("never")),
        sandbox_policy: Some(
            json!({ "type": "workspaceWrite", "writableRoots": writable_roots, "networkAccess": false }),
        ),
        ..policy("full-access", cwd)
    }
}

#[test]
fn allows_mutations_only_inside_cwd_or_a_writable_root() {
    let cwd = process_path("acp-permission-workspace");
    let root = process_path("acp-additional-writable-root");
    let write = workspace_write(&cwd, &[&root]);
    let disposition = |policy: &AcpRuntimePolicy, kind: &str, paths: &[&str]| {
        acp_permission_disposition(policy, &request(kind, at(paths)))
    };
    assert_eq!(disposition(&write, "edit", &["src/index.ts"]), Allow);
    assert_eq!(
        disposition(&write, "delete", &[&join(&root, "generated.ts")]),
        Allow
    );
    assert_eq!(
        disposition(
            &write,
            "move",
            &[&join(&cwd, "from.ts"), &join(&root, "to.ts")]
        ),
        Allow
    );
    // A multi-folder thread's other folders are writable roots too.
    let tracked = AcpRuntimePolicy {
        sandbox_policy: Some(json!({ "type": "workspaceWrite", "networkAccess": false })),
        workspace: Some(AcpWorkspace {
            extra_roots: vec![root.clone()],
        }),
        ..write.clone()
    };
    assert_eq!(
        disposition(&tracked, "edit", &[&join(&root, "generated.ts")]),
        Allow
    );
    assert_eq!(
        disposition(
            &tracked,
            "edit",
            &[&process_path("untracked-folder/file.ts")]
        ),
        Deny
    );

    let outside = process_path("outside-acp-permission-workspace/file.ts");
    assert_eq!(
        acp_permission_disposition(&write, &request("edit", None)),
        Deny
    );
    assert_eq!(disposition(&write, "delete", &["../escape.ts"]), Deny);
    assert_eq!(
        disposition(&write, "move", &[&join(&cwd, "inside.ts"), &outside]),
        Deny
    );
    assert_eq!(
        acp_permission_disposition(&write, &request("read", None)),
        Allow
    );
    assert_eq!(
        acp_permission_disposition(&write, &request("execute", None)),
        Deny
    );
}

#[test]
fn auto_accept_edits_approves_changes_inside_the_threads_folders_and_asks_for_the_rest() {
    let cwd = process_path("acp-permission-workspace");
    let root = process_path("acp-additional-writable-root");
    let outside = process_path("outside-acp-permission-workspace/file.ts");
    let auto = policy("auto-accept-edits", &cwd);
    let disposition = |policy: &AcpRuntimePolicy, kind: &str, locations: Option<Value>| {
        acp_permission_disposition(policy, &request(kind, locations))
    };
    for kind in ["edit", "delete", "move"] {
        assert_eq!(disposition(&auto, kind, at(&["src/a.ts"])), Allow);
        assert_eq!(disposition(&auto, kind, at(&[&outside])), Ask);
        assert_eq!(
            disposition(&auto, kind, at(&[&join(&cwd, "inside.ts"), &outside])),
            Ask
        );
        assert_eq!(disposition(&auto, kind, at(&["../up.ts"])), Ask);
        // Without a location there is no folder to check, so the user decides.
        assert_eq!(disposition(&auto, kind, None), Ask);
    }
    let multi = AcpRuntimePolicy {
        workspace: Some(AcpWorkspace {
            extra_roots: vec![root.clone()],
        }),
        ..auto.clone()
    };
    assert_eq!(
        disposition(&multi, "edit", at(&[&join(&root, "generated.ts")])),
        Allow
    );
    for kind in ["execute", "fetch", "other"] {
        assert_eq!(disposition(&auto, kind, None), Ask);
    }
    assert_eq!(disposition(&auto, "read", None), Allow);
    let on_request = AcpRuntimePolicy {
        approval_policy: Some(json!("on-request")),
        ..auto.clone()
    };
    assert_eq!(disposition(&on_request, "edit", at(&["src/a.ts"])), Ask);
    // Full access and Auto are not narrowed.
    for mode in ["full-access", "auto"] {
        assert_eq!(
            disposition(&policy(mode, &cwd), "edit", at(&[&outside])),
            Allow
        );
    }
}

#[test]
fn asks_about_a_path_that_may_mean_another_file_to_the_agent() {
    let cwd = process_path("acp-permission-workspace");
    let auto = policy("auto-accept-edits", &cwd);
    let edit = |path: Value| {
        acp_permission_disposition(&auto, &request("edit", Some(json!([{ "path": path }]))))
    };
    assert_eq!(edit(json!("src/a.ts")), Allow);
    assert_eq!(edit(json!("./src/../src/a.ts")), Allow);
    // A backslash is part of a name on macOS and Linux, and a separator on Windows.
    let backslashes = if cfg!(windows) { Allow } else { Ask };
    assert_eq!(edit(json!("src\\..\\a.ts")), backslashes);
    for path in [
        json!(""),
        json!(" "),
        json!("\n"),
        json!(7),
        Value::Null,
        json!(["src/a.ts"]),
        json!("~"),
        json!("~/notes.txt"),
        json!("~other/notes.txt"),
        json!(format!("file://{cwd}/src/a.ts")),
        json!("file:src/a.ts"),
        json!("vscode-remote://host/src/a.ts"),
        json!("src/a.ts\0"),
        json!(format!("{cwd}/src/a.ts\0.png")),
        json!("src/../../up.ts"),
        json!(format!("{cwd}/../up.ts")),
        json!("C:\\work\\a.ts"),
        json!("C:a.ts"),
        json!("\\\\host\\share\\a.ts"),
        json!("src\\..\\..\\a.ts"),
    ] {
        assert_eq!(edit(path.clone()), Ask, "{path}");
    }
    let missing = acp_permission_disposition(&auto, &request("edit", Some(json!([{}]))));
    assert_eq!(missing, Ask);
}

#[test]
fn reads_diffs_and_raw_input_as_well_as_locations() {
    let cwd = process_path("acp-permission-workspace");
    let outside = process_path("outside-acp-permission-workspace/file.ts");
    let auto = policy("auto-accept-edits", &cwd);
    let edit = |fields: Value| {
        let mut tool_call = json!({ "kind": "edit", "toolCallId": "permission-tool-call" });
        tool_call
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        acp_permission_disposition(
            &auto,
            &json!({ "options": [], "sessionId": "s", "toolCall": tool_call }),
        )
    };
    let inside = json!([{ "path": "src/a.ts" }]);
    assert_eq!(
        edit(json!({ "locations": inside, "rawInput": { "path": "src/a.ts" } })),
        Allow
    );
    assert_eq!(
        edit(json!({ "content": [{ "type": "diff", "path": "src/a.ts", "newText": "" }] })),
        Allow
    );
    assert_eq!(
        edit(json!({ "rawInput": { "file_path": "src/a.ts", "command": "write" } })),
        Allow
    );
    for fields in [
        json!({ "locations": inside, "content": [{ "type": "diff", "path": outside, "newText": "" }] }),
        json!({ "locations": inside, "rawInput": { "path": outside } }),
        // The same key under another spelling still counts.
        json!({ "locations": inside, "rawInput": { "path": "src/a.ts", "filePath": outside } }),
        json!({ "locations": inside, "rawInput": { "path": "src/a.ts", "file_path": outside } }),
        json!({ "locations": inside, "rawInput": { "path": 7 } }),
        json!({ "locations": inside, "rawInput": { "path": " " } }),
        json!({ "locations": inside, "content": [{ "type": "diff", "newText": "" }] }),
        json!({ "locations": inside, "content": [{ "type": "diff", "changes": {} }] }),
        json!({ "locations": inside, "content": [{ "type": "_tern_unknown", "originalType": "_patch", "raw": {} }] }),
        json!({ "locations": inside, "content": "diff" }),
        json!({ "locations": { "path": "src/a.ts" } }),
        // A diff that carries a path beside its changes changes both.
        json!({ "content": [{ "type": "diff", "path": outside, "changes": [{ "operation": "modify", "path": "src/a.ts" }] }] }),
        json!({ "content": [{ "type": "diff", "changes": [{ "operation": "_swap", "path": "src/a.ts" }] }] }),
        json!({ "content": [{ "type": "diff", "changes": [{ "operation": "move", "oldPath": outside, "path": "src/a.ts" }] }] }),
        json!({ "content": [{ "type": "diff", "changes": [{ "operation": "move", "path": "src/a.ts" }] }] }),
        // No path at all.
        json!({}),
        json!({ "locations": [] }),
        json!({ "rawInput": "src/a.ts" }),
    ] {
        assert_eq!(edit(fields.clone()), Ask, "{fields}");
    }
}

#[test]
fn does_not_approve_a_change_that_names_very_many_paths() {
    let auto = policy(
        "auto-accept-edits",
        &process_path("acp-permission-workspace"),
    );
    let edit = |locations: Vec<Value>| {
        acp_permission_disposition(&auto, &request("edit", Some(Value::Array(locations))))
    };
    let numbered = |count: usize| {
        (0..count)
            .map(|index| json!({ "path": format!("src/{index}.ts") }))
            .collect()
    };
    assert_eq!(edit(numbered(256)), Allow);
    assert_eq!(edit(numbered(257)), Ask);
    // The same path named again is one path.
    assert_eq!(edit(vec![json!({ "path": "src/a.ts" }); 1_000]), Allow);
}

#[test]
fn allows_reads_under_on_request_approval() {
    let cwd = process_path("acp-permission-workspace");
    let root = process_path("acp-additional-writable-root");
    let write = workspace_write(&cwd, &[&root]);
    for policy in [
        AcpRuntimePolicy {
            approval_policy: Some(json!("on-request")),
            ..write.clone()
        },
        AcpRuntimePolicy {
            approval_policy: Some(json!("on-request")),
            sandbox_policy: Some(json!({ "type": "readOnly" })),
            ..write.clone()
        },
        policy("approval-required", &cwd),
    ] {
        for kind in ["read", "search", "think"] {
            assert_eq!(
                acp_permission_disposition(&policy, &request(kind, None)),
                Allow
            );
        }
        for kind in ["edit", "delete", "move", "execute", "fetch", "other"] {
            assert_eq!(
                acp_permission_disposition(&policy, &request(kind, None)),
                Ask
            );
        }
    }
}

#[test]
fn follows_links_before_checking_containment() {
    let workspace = TempDir::new("tern-acp-permission-workspace-");
    let outside = TempDir::new("tern-acp-permission-outside-");
    std::fs::write(outside.join("existing.ts"), "outside").unwrap();
    symlink(&outside.path(), &workspace.join("linked-directory"));
    std::fs::create_dir(workspace.join("src")).unwrap();
    symlink(&workspace.join("src"), &workspace.join("linked-src"));
    let write = workspace_write(&workspace.path(), &[]);
    let edit = |policy: &AcpRuntimePolicy, path: &str| {
        acp_permission_disposition(policy, &request("edit", at(&[path])))
    };
    assert_eq!(edit(&write, "linked-directory/existing.ts"), Deny);
    // A missing leaf below an escaping directory link must not be approved.
    assert_eq!(edit(&write, "linked-directory/new-file.ts"), Deny);
    // A link that stays inside is no escape.
    assert_eq!(edit(&write, "linked-src/new-file.ts"), Allow);
    // Physical link traversal must be resolved before parent segments. Windows
    // folds `..` before it reads a link, so there this is a file of the
    // workspace.
    let climbed = if cfg!(windows) { Allow } else { Deny };
    assert_eq!(edit(&write, "linked-directory/../escaped-file.ts"), climbed);
    let auto = policy("auto-accept-edits", &workspace.path());
    assert_eq!(edit(&auto, "src/new-file.ts"), Allow);
    assert_eq!(edit(&auto, "linked-directory/new-file.ts"), Ask);
    assert_eq!(edit(&auto, &outside.join("new-file.ts")), Ask);
}

#[test]
fn follows_a_link_to_a_file_before_checking_containment() {
    let workspace = TempDir::new("tern-acp-permission-workspace-");
    let outside = TempDir::new("tern-acp-permission-outside-");
    for folder in [&workspace, &outside] {
        std::fs::write(folder.join("existing.ts"), "").unwrap();
    }
    symlink(&outside.join("existing.ts"), &workspace.join("out.ts"));
    symlink(&workspace.join("existing.ts"), &workspace.join("in.ts"));
    let write = workspace_write(&workspace.path(), &[]);
    let edit = |path: &str| acp_permission_disposition(&write, &request("edit", at(&[path])));
    assert_eq!(edit("out.ts"), Deny);
    assert_eq!(edit("in.ts"), Allow);
}

// Not on Windows: `asks_about_a_name_windows_reads_differently` covers it.
#[cfg(unix)]
#[test]
fn checks_a_path_exactly_as_the_agent_sent_it() {
    let workspace = TempDir::new("tern-acp-permission-workspace-");
    let outside = TempDir::new("tern-acp-permission-outside-");
    // Two different files: `target` stays in the folder, `target ` leads out of it.
    std::fs::write(workspace.join("target"), "").unwrap();
    symlink(&outside.join("file"), &workspace.join("target "));
    symlink(&outside.path(), &workspace.join(" linked"));
    std::fs::create_dir(workspace.join("linked")).unwrap();
    let auto = policy("auto-accept-edits", &workspace.path());
    let write = workspace_write(&workspace.path(), &[]);
    for (policy, refused) in [(&auto, Ask), (&write, Deny)] {
        let edit = |path: &str| acp_permission_disposition(policy, &request("edit", at(&[path])));
        assert_eq!(edit(&workspace.join("target")), Allow);
        assert_eq!(edit("target"), Allow);
        assert_eq!(edit("linked/new.ts"), Allow);
        assert_eq!(edit(&workspace.join("target ")), refused);
        assert_eq!(edit("target "), refused);
        assert_eq!(edit(" linked/new.ts"), refused);
    }
}

#[test]
fn allows_existing_and_new_files_beneath_canonical_roots() {
    let workspace = TempDir::new("tern-acp-permission-workspace-");
    let link_parent = TempDir::new("tern-acp-permission-link-parent-");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(workspace.join("src/existing.ts"), "existing").unwrap();
    let link = link_parent.join("workspace-link");
    symlink(&workspace.path(), &link);
    let write = workspace_write(&link, &[]);
    let edit = |path: &str| acp_permission_disposition(&write, &request("edit", at(&[path])));
    assert_eq!(edit("src/existing.ts"), Allow);
    // Missing descendants of a real in-root ancestor remain writable.
    assert_eq!(edit("src/generated/new-file.ts"), Allow);
}

#[test]
fn names_every_path_of_locations_diffs_and_raw_input_once_as_sent() {
    let changed = acp_changed_paths_of_tool_call(&json!({
        "locations": [{ "path": "/work/a.ts", "line": 3 }, { "path": " /work/a.ts" }],
        "content": [
            { "type": "content", "content": { "type": "text", "text": "/elsewhere/ignored.ts" } },
            { "type": "terminal", "terminalId": "terminal-1" },
            { "type": "diff", "path": "/work/b.ts ", "newText": "b" },
            {
                "type": "diff",
                "changes": [
                    { "operation": "add", "path": "/work/c.ts" },
                    { "operation": "delete", "path": "/work/d.ts" },
                    { "operation": "modify", "path": "/work/a.ts" },
                    { "operation": "move", "oldPath": "/work/e.ts", "path": "/work/f.ts" },
                    // A copy only reads its source.
                    { "operation": "copy", "oldPath": "/elsewhere/g.ts", "path": "/work/g.ts" },
                ],
            },
        ],
        "rawInput": { "path": "/work/a.ts", "filePath": "/work/h.ts", "file_path": null, "other": 7 },
    }));
    let expected = [
        "/work/a.ts",
        " /work/a.ts",
        "/work/b.ts ",
        "/work/c.ts",
        "/work/d.ts",
        "/work/e.ts",
        "/work/f.ts",
        "/work/g.ts",
        "/work/h.ts",
    ];
    assert_eq!(
        changed,
        AcpChangedPaths::Paths(expected.map(str::to_owned).to_vec())
    );
    let none = AcpChangedPaths::Paths(Vec::new());
    assert_eq!(acp_changed_paths_of_tool_call(&json!({})), none);
    assert_eq!(
        acp_changed_paths_of_tool_call(
            &json!({ "locations": null, "content": null, "rawInput": null })
        ),
        none
    );
}

#[test]
fn merges_two_readings_and_unknown_stays_unknown() {
    let paths = |paths: &[&str]| {
        AcpChangedPaths::Paths(paths.iter().map(|path| (*path).to_owned()).collect())
    };
    let unknown = AcpChangedPaths::Unknown;
    assert_eq!(
        merge_acp_changed_paths(Some(&paths(&["/a", "/b"])), Some(&paths(&["/b", "/c"]))),
        paths(&["/a", "/b", "/c"])
    );
    assert_eq!(
        merge_acp_changed_paths(None, Some(&paths(&["/a"]))),
        paths(&["/a"])
    );
    assert_eq!(
        merge_acp_changed_paths(Some(&paths(&["/a"])), None),
        paths(&["/a"])
    );
    assert_eq!(merge_acp_changed_paths(None, None), paths(&[]));
    assert_eq!(
        merge_acp_changed_paths(Some(&unknown), Some(&paths(&["/a"]))),
        unknown
    );
    assert_eq!(
        merge_acp_changed_paths(Some(&paths(&["/a"])), Some(&unknown)),
        unknown
    );
    assert_eq!(merge_acp_changed_paths(Some(&unknown), None), unknown);
}

#[test]
fn applies_policy_only_to_tagged_mcp_approval_elicitations() {
    let cwd = process_path(".");
    let full = policy("full-access", &cwd);
    let approval = policy("approval-required", &cwd);
    let tagged = json!({
        "sessionId": "session-1",
        "message": "Approve this request?",
        "mode": "form",
        "requestedSchema": { "type": "object", "properties": {} },
        "_meta": { "codex_approval_kind": "mcp_tool_call" },
    });
    let disposition = acp_mcp_tool_approval_elicitation_disposition;
    assert_eq!(disposition(&full, &tagged, None), Some(Allow));
    assert_eq!(disposition(&approval, &tagged, None), Some(Ask));
    let on_request = AcpRuntimePolicy {
        approval_policy: Some(json!("on-request")),
        ..full.clone()
    };
    assert_eq!(disposition(&on_request, &tagged, None), Some(Ask));
    let sandboxed = AcpRuntimePolicy {
        approval_policy: Some(json!("never")),
        sandbox_policy: Some(
            json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": false }),
        ),
        ..policy("auto-accept-edits", &cwd)
    };
    assert_eq!(disposition(&sandboxed, &tagged, None), Some(Allow));
    let mut untagged = tagged.clone();
    untagged.as_object_mut().unwrap().remove("_meta");
    assert_eq!(
        disposition(&full, &untagged, Some("mcp_tool_call_approval_exec-123")),
        Some(Allow)
    );
    let mut ordinary = tagged.clone();
    ordinary["_meta"] = json!({ "codex_approval_kind": "ordinary_form" });
    assert_eq!(disposition(&full, &ordinary, None), None);
    let url = json!({
        "sessionId": "session-1", "message": "Authenticate", "mode": "url", "elicitationId": "elicitation-1",
        "url": "https://example.com/login", "_meta": { "codex_approval_kind": "mcp_tool_call" },
    });
    assert_eq!(disposition(&full, &url, None), None);
}

#[test]
fn decides_client_terminals() {
    let cwd = process_path("acp-client-policy-workspace");
    assert_eq!(
        acp_client_execute_disposition(&policy("approval-required", &cwd)),
        Ask
    );
    assert_eq!(
        acp_client_execute_disposition(&policy("auto-accept-edits", &cwd)),
        Ask
    );
    assert_eq!(acp_client_execute_disposition(&policy("auto", &cwd)), Allow);
    assert_eq!(
        acp_client_execute_disposition(&policy("full-access", &cwd)),
        Allow
    );
    for sandbox in [
        json!({ "type": "readOnly" }),
        json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": false }),
    ] {
        let sandboxed = AcpRuntimePolicy {
            approval_policy: Some(json!("never")),
            sandbox_policy: Some(sandbox),
            ..policy("full-access", &cwd)
        };
        assert_eq!(acp_client_execute_disposition(&sandboxed), Deny);
    }
}

#[test]
fn grants_terminals_only_from_execute_approvals() {
    let approval = |tool_kind, scope, turn_key| AcpApprovalGrantInput {
        tool_kind,
        scope,
        turn_key,
    };
    let mut grants = AcpClientPolicyGrants::new();
    for kind in ["read", "edit", "switch_mode", "other", "unknown", "browse"] {
        grants.record_approval(approval(kind, AcpApprovalScope::Session, "turn-1"));
    }
    assert!(!grants.allows_execute(Some("turn-1")));
    grants.record_approval(approval("execute", AcpApprovalScope::Turn, "turn-1"));
    assert!(grants.allows_execute(Some("turn-1")));
    assert!(!grants.allows_execute(Some("turn-2")));
    assert!(!grants.allows_execute(None));

    // Accept-for-session grants hold across turns.
    let mut session = AcpClientPolicyGrants::new();
    session.record_approval(approval("execute", AcpApprovalScope::Session, "turn-1"));
    assert!(session.allows_execute(Some("turn-9")));
    assert!(session.allows_execute(None));

    // A later turn's grant replaces an earlier one.
    let mut turns = AcpClientPolicyGrants::new();
    turns.record_approval(approval("execute", AcpApprovalScope::Turn, "turn-1"));
    turns.record_approval(approval("execute", AcpApprovalScope::Turn, "turn-2"));
    assert!(!turns.allows_execute(Some("turn-1")));
    assert!(turns.allows_execute(Some("turn-2")));
}

#[test]
fn a_folder_holds_itself_and_what_is_below_it() {
    let within =
        |path: &str, root: &str| acp_path_is_within_root(&process_path(path), &process_path(root));
    assert!(within("/a", "/a"));
    assert!(within("/a/b", "/a"));
    assert!(within("/a/..b", "/a"));
    assert!(!within("/ab", "/a"));
    assert!(within("/x", "/"));
}

/// Windows drops a dot or a space that ends a name and reads some names as devices, and a path
/// without a drive is on the one the agent works on.
// Not on macOS, Linux: `checks_a_path_exactly_as_the_agent_sent_it` covers it.
#[cfg(windows)]
#[test]
fn asks_about_a_name_windows_reads_differently() {
    let auto = policy(
        "auto-accept-edits",
        &process_path("acp-permission-workspace"),
    );
    let edit = |path: &str| acp_permission_disposition(&auto, &request("edit", at(&[path])));
    for path in ["src/a.ts.", "src/a.ts ", "src /a.ts", "nul", "src/com1.ts"] {
        assert_eq!(edit(path), Ask, "{path}");
    }
    let inside = process_path("acp-permission-workspace/a.ts");
    assert_eq!(edit(&inside), Allow);
    assert_eq!(edit(&inside.replace('\\', "/")), Allow);
    assert_eq!(edit(&inside[2..]), Allow);
    assert_eq!(edit(r"\a.ts"), Ask);
}
