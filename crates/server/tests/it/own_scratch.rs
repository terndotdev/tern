//! Own mode on a database copied from another base dir: its No project moves into this base's
//! scratch when own mode opens, and a No project thread launched then works in a folder of its
//! own there, never in the other base.

use std::path::Path;

use serde_json::{Value, json};
use tern_server::own::Own;
use tern_server_wire::Answer;

use crate::common::TestResult;

fn exit(answer: Answer) -> TestResult<Value> {
    match answer {
        Answer::Exit(Ok(value)) => Ok(value),
        Answer::Exit(Err(error)) => Err(format!("scratch launch failed: {error}").into()),
        Answer::Defect(defect) => Err(format!("scratch launch returned a defect: {defect}").into()),
    }
}

fn launch(command: &str, strategy: Value) -> Value {
    json!({
        "commandId": command,
        "projectId": "np",
        "title": "Sketch a parser",
        "generateTitle": false,
        "modelSelection": { "instanceId": "codex", "model": "gpt-5.5" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "workspaceStrategy": strategy,
    })
}

fn worktree_of(own: &Own, thread_id: &str) -> rusqlite::Result<String> {
    own.db.read(|tx| {
        tx.query_row(
            "SELECT json_extract(payload_json, '$.worktreePath') \
                 FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [thread_id],
            |row| row.get(0),
        )
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copied_no_project_launches_into_this_base() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = tern_server_files::canonicalize(dir.path())?;
    let (other, base) = (root.join("other"), root.join("own"));
    let old = other.join("scratch");
    std::fs::create_dir_all(&old)?;
    std::fs::create_dir_all(&base)?;

    // The database as a copy from `other` holds it.
    {
        let own = Own::open(&base, &base)?;
        own.projects
            .mutate(&json!({
                "type": "project.create", "commandId": "c-np", "projectId": "np",
                "title": "No project", "workspaceRoot": old,
            }))
            .await
            .map_err(|error| format!("seed copied scratch project: {error:?}"))?;
    }

    let own = Own::open(&base, &base)?;
    let scratch = base.join("scratch");
    let project_root: String = own.db.read(|tx| {
        tx.query_row(
            "SELECT workspace_root FROM projection_projects WHERE project_id = 'np'",
            [],
            |row| row.get(0),
        )
    })?;
    assert_eq!(Path::new(&project_root), scratch);

    // A root launch, and a worktree launch, which the No project turns into one.
    for (command, strategy) in [
        ("l-root", json!({ "type": "root" })),
        (
            "l-worktree",
            json!({ "type": "worktree", "baseRef": "main" }),
        ),
    ] {
        let launched = exit(own.threads.launch(&launch(command, strategy)).await)?;
        let thread_id = launched["threadId"]
            .as_str()
            .ok_or("scratch launch returned no thread id")?
            .to_owned();
        let folder = worktree_of(&own, &thread_id)?;
        let folder = Path::new(&folder);
        assert_eq!(folder.parent(), Some(scratch.as_path()), "{command}");
        assert!(folder.is_dir(), "{command}");
        assert!(
            folder
                .file_name()
                .ok_or("scratch launch returned a path with no folder name")?
                .to_string_lossy()
                .contains("-sketch-a-parser-"),
            "{command}: {}",
            folder.display()
        );
        // The same launch again answers with the folder it made.
        let again = exit(
            own.threads
                .launch(&launch(command, json!({ "type": "root" })))
                .await,
        )?;
        assert_eq!(again["resumed"], true);
        assert_eq!(worktree_of(&own, &thread_id)?, folder.to_string_lossy());
    }
    assert_eq!(std::fs::read_dir(&old)?.count(), 0);
    assert_eq!(std::fs::read_dir(&scratch)?.count(), 2);
    Ok(())
}
