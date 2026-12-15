//! Decodes shell stream frames recorded from an upstream server at the
//! baseline in `UPSTREAM_REF`: an empty project with two threads, then a
//! rename, an archive, a delete, and the project's rename and removal.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use tern_protocol::rpc::{ServerMessage, decode_frame};
use tern_protocol::shell::{ShellStreamItem, ShellThreadStatus, ThreadLocation};

fn recorded_items() -> Result<Vec<ShellStreamItem>, String> {
    let mut items = Vec::new();
    for (index, frame) in include_str!("fixtures/shell-stream.jsonl")
        .lines()
        .enumerate()
    {
        let line = index + 1;
        let messages = decode_frame(frame)
            .map_err(|error| format!("shell-stream.jsonl line {line}: {error}"))?;
        for (index, message) in messages.into_iter().enumerate() {
            let message_number = index + 1;
            let ServerMessage::Chunk { values, .. } = message else {
                return Err(format!(
                    "shell-stream.jsonl line {line}, message {message_number}: expected a chunk, got {message:?}"
                ));
            };
            for (index, value) in values.into_iter().enumerate() {
                let item_number = index + 1;
                let item = serde_json::from_value(value).map_err(|error| {
                    format!(
                        "shell-stream.jsonl line {line}, message {message_number}, item {item_number}: {error}"
                    )
                })?;
                items.push(item);
            }
        }
    }
    Ok(items)
}

#[test]
fn decodes_every_recorded_item() -> Result<(), String> {
    let kinds: Vec<&str> = recorded_items()?
        .iter()
        .map(|item| match item {
            ShellStreamItem::Snapshot {
                resolved_repository_identity_roots: None,
                ..
            } => "snapshot",
            ShellStreamItem::Snapshot { .. } => "identity refresh",
            ShellStreamItem::Synchronized => "synchronized",
            ShellStreamItem::SnapshotRequired => "snapshot-required",
            ShellStreamItem::ProjectUpdated { .. } => "project.updated",
            ShellStreamItem::ProjectRemoved { .. } => "project.removed",
            ShellStreamItem::ThreadUpdated { .. } => "thread.updated",
            ShellStreamItem::ThreadRemoved { .. } => "thread.removed",
            ShellStreamItem::Unknown => "unknown",
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "snapshot",
            "identity refresh",
            "synchronized",
            "thread.updated",
            "thread.removed",
            "thread.removed",
            "project.updated",
            "thread.removed",
            "project.removed",
        ],
    );
    Ok(())
}

#[test]
fn reads_the_fields_of_a_snapshot() -> Result<(), String> {
    let items = recorded_items()?;
    let ShellStreamItem::Snapshot { snapshot, .. } = &items[0] else {
        panic!("expected a snapshot first, got {:?}", items[0]);
    };
    assert_eq!(snapshot.snapshot_sequence, 3);

    let [project] = snapshot.projects.as_slice() else {
        panic!("expected one project, got {:?}", snapshot.projects);
    };
    assert_eq!(project.title, "Sample project");
    assert_eq!(project.workspace_root, "/Users/dev/sample-project");
    assert_eq!(project.archived_at, None);

    let titles: Vec<&str> = snapshot
        .threads
        .iter()
        .map(|thread| thread.title.as_str())
        .collect();
    assert_eq!(titles, ["First thread", "Second thread"]);
    for thread in &snapshot.threads {
        assert_eq!(thread.project_id, project.id);
        assert_eq!(thread.status, ShellThreadStatus::Idle);
        assert_eq!(thread.pending_runtime_request, None);
        assert_eq!(thread.latest_visible_message, None);
    }
    Ok(())
}

#[test]
fn an_identity_refresh_carries_no_threads() -> Result<(), String> {
    let items = recorded_items()?;
    let ShellStreamItem::Snapshot {
        snapshot,
        resolved_repository_identity_roots: Some(roots),
    } = &items[1]
    else {
        panic!("expected an identity refresh second, got {:?}", items[1]);
    };
    assert_eq!(roots, &["/Users/dev/sample-project"]);
    assert!(snapshot.threads.is_empty());
    Ok(())
}

#[test]
fn reads_the_fields_of_a_thread_update() -> Result<(), String> {
    let items = recorded_items()?;
    let ShellStreamItem::ThreadUpdated {
        sequence,
        location,
        thread,
    } = &items[3]
    else {
        panic!("expected a thread update, got {:?}", items[3]);
    };
    assert_eq!((*sequence, *location), (4, ThreadLocation::Active));
    assert_eq!(thread.title, "Renamed thread");
    Ok(())
}
