//! The archived threads, which the shell stream leaves out.

use std::sync::Arc;

use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ArchivedShellSnapshot, ProjectShell, ThreadShell};

/// The archived threads to list under `project`, most recently archived
/// first. Subagents and side chats stay out, as in the thread list.
pub fn threads<'a>(
    snapshot: &'a ArchivedShellSnapshot,
    project: &ProjectId,
) -> Vec<&'a ThreadShell> {
    let mut threads: Vec<&ThreadShell> = snapshot
        .threads
        .iter()
        .filter(|thread| &thread.project_id == project && thread.lineage.is_listed())
        .collect();
    // The timestamps are UTC in one fixed-width format, so text order is time order.
    threads.sort_by(|a, b| b.archived_at.cmp(&a.archived_at));
    threads
}

/// What the archive's page draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownArchive {
    /// The projects that have something in it, as it was read last. `None` before that.
    /// Shared, as there can be thousands of threads and it is compared again and again.
    pub projects: Option<Arc<Vec<ArchivedProject>>>,
    /// Why the last read failed. What was read before stays.
    pub error: Option<String>,
    /// Whether it is being read.
    pub reads: bool,
}

/// A project's archived threads, the latest archived first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedProject {
    pub title: String,
    pub threads: Vec<ArchivedThread>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivedThread {
    pub id: ThreadId,
    pub title: String,
}

/// Those of `projects` with threads in `snapshot`, in their order.
pub fn projects(
    snapshot: &ArchivedShellSnapshot,
    projects: &[ProjectShell],
) -> Vec<ArchivedProject> {
    let archived = projects.iter().map(|project| ArchivedProject {
        title: project.title.clone(),
        threads: threads(snapshot, &project.id)
            .into_iter()
            .map(|thread| ArchivedThread {
                id: thread.id.clone(),
                title: thread.title.clone(),
            })
            .collect(),
    });
    archived
        .filter(|project| !project.threads.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::shell::{RelationshipToParent, ShellStreamItem};

    /// Two threads of one project, as recorded from an upstream server, both
    /// archived.
    fn snapshot() -> ArchivedShellSnapshot {
        let frame = include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .next()
            .unwrap();
        let messages = decode_frame(frame).unwrap();
        let [ServerMessage::Chunk { values, .. }] = messages.as_slice() else {
            panic!("expected one chunk");
        };
        let ShellStreamItem::Snapshot { snapshot, .. } =
            serde_json::from_value(values[0].clone()).unwrap()
        else {
            panic!("expected a snapshot");
        };
        let mut threads = snapshot.threads;
        threads[0].archived_at = Some("2026-11-30T01:00:00.000Z".into());
        threads[1].archived_at = Some("2026-11-30T02:00:00.000Z".into());
        ArchivedShellSnapshot { threads }
    }

    #[test]
    fn lists_the_latest_archived_first() {
        let snapshot = snapshot();
        let project = snapshot.threads[0].project_id.clone();
        let titles: Vec<&str> = threads(&snapshot, &project)
            .into_iter()
            .map(|thread| thread.title.as_str())
            .collect();
        assert_eq!(titles, ["Second thread", "First thread"]);
    }

    #[test]
    fn leaves_out_other_projects_and_subagents() {
        let mut snapshot = snapshot();
        let project = snapshot.threads[0].project_id.clone();
        snapshot.threads[0].project_id = ProjectId("another".into());
        snapshot.threads[1].lineage.relationship_to_parent = Some(RelationshipToParent::Subagent);
        assert!(threads(&snapshot, &project).is_empty());
    }
}
