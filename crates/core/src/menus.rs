//! What tern's right-click menus copy and open for a thread and the paths in
//! its folder, which several features' menus share.

use tern_protocol::shell::{ProjectShell, ThreadShell};

/// The folder `thread` works in: its worktree, else its project's folder.
pub fn thread_folder<'a>(thread: &'a ThreadShell, projects: &'a [ProjectShell]) -> Option<&'a str> {
    thread.worktree_path.as_deref().or_else(|| {
        projects
            .iter()
            .find(|project| project.id == thread.project_id)
            .map(|project| project.workspace_root.as_str())
    })
}

/// `path:line`, the form editors and terminals open at a line.
pub fn path_at_line(path: &str, line: u32) -> String {
    format!("{path}:{line}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::ids::ThreadId;

    fn row(id: &str) -> ThreadShell {
        let mut shell = crate::Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut row = shell.threads.remove(0);
        row.id = ThreadId(id.into());
        row.status = tern_protocol::shell::ShellThreadStatus::Completed;
        row.settled_override = None;
        row.worktree_path = None;
        row
    }

    #[test]
    fn a_thread_works_in_its_worktree_before_its_project_folder() {
        let mut thread = row("a");
        let projects: Vec<ProjectShell> = vec![
            serde_json::from_value(serde_json::json!({
                "id": thread.project_id.0,
                "title": "p",
                "workspaceRoot": "/w/p",
                "createdAt": "2026-11-30T00:00:00.000Z",
                "updatedAt": "2026-11-30T00:00:00.000Z",
            }))
            .unwrap(),
        ];
        assert_eq!(thread_folder(&thread, &projects), Some("/w/p"));
        thread.worktree_path = Some("/w/tree".into());
        assert_eq!(thread_folder(&thread, &projects), Some("/w/tree"));
        thread.worktree_path = None;
        assert_eq!(thread_folder(&thread, &[]), None);
    }

    #[test]
    fn a_line_follows_the_path_after_a_colon() {
        assert_eq!(path_at_line("/w/a.rs", 12), "/w/a.rs:12");
    }
}
