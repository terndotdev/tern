//! Own mode's project writes.
//!
//! `own_mode_matches_the_recorded_upstream` runs the command script recorded in
//! `fixtures/own-projects.json` against own mode and compares every table, row by row with ids
//! and times left out, and every answer with what upstream wrote and answered when it was
//! recorded.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use crate::common::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-projects.json"
);
/// The tables project commands write.
const TABLES: &[&str] = &[
    "orchestration_events",
    "orchestration_command_receipts",
    "projection_projects",
];
// ---- The workspace and the scripts ----

/// The folders the scripts make projects of. `alpha` holds repositories a
/// project finds and ones it must not; `container` only holds a bare
/// repository and its worktree, which upstream refuses as a project.
fn build_workspace(root: &Path) -> std::io::Result<()> {
    let alpha = root.join("alpha");
    repository(&alpha.join("a-repo"))?;
    repository(&alpha.join("pkg/nested"))?;
    repository(&alpha.join("skip"))?;
    repository(&alpha.join("sub"))?;
    repository(&alpha.join("node_modules/dep"))?;
    repository(&alpha.join(".hidden"))?;
    std::fs::write(
        alpha.join("tern.json"),
        r#"{ "ignoreRepositories": ["skip"] }"#,
    )?;
    std::fs::write(
        alpha.join(".gitmodules"),
        "[submodule \"sub\"]\n\tpath = sub\n",
    )?;
    std::fs::write(
        alpha.join("alpha.code-workspace"),
        "{ // folders\n  \"folders\": [\n    { \"path\": \"a-repo\", \"name\": \"Listed A\" },\n    { \"path\": \"../outside\" },\n  ],\n}\n",
    )?;
    repository(&root.join("outside-repo"))?;
    std::os::unix::fs::symlink(root.join("outside-repo"), alpha.join("linked"))?;
    std::fs::create_dir_all(root.join("outside"))?;
    for plain in ["beta", "gamma", "delta"] {
        std::fs::create_dir_all(root.join(plain))?;
    }
    std::fs::write(root.join("file.txt"), "not a folder\n")?;

    let origin = root.join("origin");
    repository(&origin)?;
    std::fs::write(origin.join("README"), "origin\n")?;
    git(&origin, &["add", "README"])?;
    git(&origin, &["commit", "-q", "-m", "first"])?;
    let container = root.join("container");
    std::fs::create_dir_all(&container)?;
    git(
        root,
        &["clone", "-q", "--bare", "origin", "container/.bare"],
    )?;
    std::fs::write(container.join(".git"), "gitdir: ./.bare\n")?;
    git(
        &container,
        &["--git-dir=.bare", "worktree", "add", "-q", "main"],
    )?;
    Ok(())
}

fn step(command: &str, mutation: Value) -> (String, Value) {
    (command.to_owned(), mutation)
}

fn create(command: &str, project: &str, title: &str, root: &str) -> (String, Value) {
    step(
        command,
        json!({
            "type": "project.create",
            "commandId": command,
            "projectId": project,
            "title": title,
            "workspaceRoot": root,
        }),
    )
}

fn rename(command: &str, project: &str, title: &str) -> (String, Value) {
    step(
        command,
        json!({ "type": "project.update", "commandId": command, "projectId": project, "title": title }),
    )
}

fn delete(command: &str, project: &str) -> (String, Value) {
    step(
        command,
        json!({ "type": "project.delete", "commandId": command, "projectId": project, "force": true }),
    )
}

/// The first round: every outcome of the commands tern sends.
fn script(root: &Path) -> Vec<(String, Value)> {
    let at = |name: &str| root.join(name).to_string_lossy().into_owned();
    vec![
        create("c-alpha", "p-alpha", "Alpha", &at("alpha")),
        create("c-beta", "p-beta", "Beta", &at("beta")),
        // A retry answers with the first outcome and writes nothing.
        create("c-beta", "p-beta", "Beta", &at("beta")),
        // Another project on the same folder.
        create("c-beta-2", "p-beta-2", "Beta again", &at("beta")),
        // The same project twice.
        create("c-alpha-2", "p-alpha", "Alpha", &at("gamma")),
        // Folders that are missing or not folders.
        create("c-missing", "p-missing", "Missing", &at("missing")),
        create("c-file", "p-file", "File", &at("file.txt")),
        create("c-container", "p-container", "Container", &at("container")),
        // Inputs are trimmed and paths resolved.
        create(
            "c-gamma",
            "p-gamma",
            "  Gamma  ",
            &format!("  {}/../gamma/  ", at("gamma")),
        ),
        rename("c-rename", "p-alpha", "Alpha renamed"),
        rename("c-rename", "p-alpha", "Alpha renamed"),
        rename("c-rename-missing", "p-nowhere", "Nowhere"),
        // A command id a create used, sent with a rename.
        rename("c-gamma", "p-gamma", "Reused id"),
        delete("c-delete-beta", "p-beta"),
        delete("c-delete-beta-2", "p-beta"),
        rename("c-rename-deleted", "p-beta", "Gone"),
        delete("c-delete-nowhere", "p-nowhere"),
        // Its folder is free again.
        create("c-beta-3", "p-beta-3", "Beta returns", &at("beta")),
    ]
}

// ---- Talking to a server ----

async fn run(socket: &mut Socket, steps: &[(String, Value)]) -> TestResult<Vec<Value>> {
    let mut replies = Vec::new();
    for (index, (name, mutation)) in steps.iter().enumerate() {
        let exit = call(socket, index as u64 + 1, "projects.mutate", mutation).await?;
        replies.push(json!({ "step": name, "exit": exit }));
    }
    // Upstream syncs a project's folders in the background after reading it.
    tokio::time::sleep(Duration::from_secs(1)).await;
    Ok(replies)
}

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() -> TestResult {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("workspace");
    build_workspace(&root)?;
    let base = dir.path().join("own");
    let (own, address) = start_own(&base).await?;
    let mut socket = open(&address).await?;
    let replies = run(&mut socket, &script(&root)).await?;
    let tables = dump(own.db.path(), &root, Some(TABLES))?;
    let recorded_tables: BTreeMap<String, Vec<String>> =
        serde_json::from_value(recorded["tables"].clone())?;
    let mut differences = table_differences(&recorded_tables, &tables);
    let replies: Vec<Value> = replies
        .iter()
        .map(|reply| normalize_value(reply, &root))
        .collect::<serde_json::Result<_>>()?;
    let recorded_replies = recorded["replies"]
        .as_array()
        .ok_or("missing recorded replies")?;
    differences.extend(reply_differences(recorded_replies, &replies));
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
    Ok(())
}
