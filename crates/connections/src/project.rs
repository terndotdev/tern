//! Builds the project changes the UI sends.

use std::path::Path;

use tern_core::RpcError;
use tern_core::paths;
use tern_protocol::ids::{CommandId, ProjectId};
use tern_protocol::project::{ChangedFolder, FolderChange, FolderRefusal, ProjectMutation};
use uuid::Uuid;

fn new_id() -> CommandId {
    CommandId(Uuid::new_v4().to_string())
}

/// The change that adds `folder` as a project named after it, or `None` for a
/// path with no folder name, such as `/`.
pub fn add(folder: &Path) -> Option<ProjectMutation> {
    let folder = folder.to_str()?;
    let title = paths::name(folder)?.trim();
    if title.is_empty() {
        return None;
    }
    Some(ProjectMutation::Create {
        command_id: new_id(),
        project_id: ProjectId(Uuid::new_v4().to_string()),
        title: title.to_owned(),
        workspace_root: folder.to_owned(),
    })
}

/// The change that renames a project, or `None` when the new title is blank
/// or the same as the current one.
pub fn rename(project: ProjectId, current: &str, title: &str) -> Option<ProjectMutation> {
    let title = title.trim();
    if title.is_empty() || title == current.trim() {
        return None;
    }
    Some(ProjectMutation::Rename {
        command_id: new_id(),
        project_id: project,
        title: title.to_owned(),
    })
}

/// The change that points a project at `folder`, where the user moved its
/// `current` one, or `None` when that is the folder it has. `anyway` says that
/// the user confirmed a folder of another repository.
pub fn change_folder(
    project: ProjectId,
    current: &str,
    folder: &str,
    anyway: bool,
) -> Option<ProjectMutation> {
    if paths::key(current) == paths::key(folder) {
        return None;
    }
    Some(ProjectMutation::ChangeFolder {
        command_id: new_id(),
        project_id: project,
        workspace_root: folder.to_owned(),
        allow_other_repository: anyway,
    })
}

/// What became of a [`change_folder`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderAnswer {
    /// The project has the folder, with what did not come along.
    Changed(FolderChange),
    Refused(FolderRefusal),
    /// The server does not know how to change a folder, whatever it answered.
    OldServer,
    /// It failed, with what the server or the connection says.
    Failed(String),
}

/// Reads the server's answer to a [`change_folder`].
pub fn folder_answer(answer: Result<ChangedFolder, RpcError>) -> FolderAnswer {
    match answer {
        Ok(ChangedFolder {
            folder_change: Some(change),
        }) => FolderAnswer::Changed(change),
        // A server that says nothing of the folder did not look at it.
        Ok(ChangedFolder {
            folder_change: None,
        }) => FolderAnswer::OldServer,
        Err(RpcError::Failed(error)) => match FolderRefusal::from_server(&error) {
            Some(refusal) => FolderAnswer::Refused(refusal),
            None => FolderAnswer::Failed(RpcError::Failed(error).to_string()),
        },
        Err(error) => FolderAnswer::Failed(error.to_string()),
    }
}

/// The change that removes a project and its threads from the server.
pub fn remove(project: ProjectId) -> ProjectMutation {
    ProjectMutation::Delete {
        command_id: new_id(),
        project_id: project,
        force: true,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_folder_is_named_after_itself() {
        for folder in ["/Users/me/code/tern", r"C:\Users\me\code\tern"] {
            let Some(ProjectMutation::Create {
                title,
                workspace_root,
                ..
            }) = add(Path::new(folder))
            else {
                panic!("expected a project");
            };
            assert_eq!(title, "tern");
            assert_eq!(workspace_root, folder);
        }
    }

    #[test]
    fn the_root_folder_has_no_name() {
        assert_eq!(add(Path::new("/")), None);
        assert_eq!(add(Path::new(r"C:\")), None);
    }

    #[test]
    fn a_project_changes_only_to_another_folder() {
        let to = |folder| change_folder(ProjectId("p".into()), "/code/tern", folder, false);
        assert_eq!(to("/code/tern/"), None);
        assert!(matches!(
            to("/work/tern"),
            Some(ProjectMutation::ChangeFolder { workspace_root, .. }) if workspace_root == "/work/tern"
        ));
    }

    /// An older server answers a change it did not make with the project as it
    /// was, so an answer alone is no success.
    #[test]
    fn an_older_server_never_looks_as_if_it_changed_the_folder() {
        let answer = |value| Ok(serde_json::from_value(value).unwrap());
        let old = answer(json!({ "id": "p", "workspaceRoot": "/code/tern" }));
        assert_eq!(folder_answer(old), FolderAnswer::OldServer);
        let new = answer(json!({ "id": "p", "folderChange": {} }));
        assert_eq!(
            folder_answer(new),
            FolderAnswer::Changed(FolderChange::default())
        );
    }

    #[test]
    fn a_refusal_is_told_from_a_failure() {
        let error = |value| folder_answer(Err(RpcError::Failed(value)));
        let taken = json!({ "reason": "taken", "project": "Other" });
        let taken = error(json!({ "message": "Taken.", "folderRefusal": taken }));
        let project = "Other".to_owned();
        assert_eq!(
            taken,
            FolderAnswer::Refused(FolderRefusal::Taken { project })
        );
        let newer = json!({ "folderRefusal": { "reason": "fullMoon" } });
        assert_eq!(error(newer), FolderAnswer::Refused(FolderRefusal::Unknown));
        let failed = error(json!({ "message": "The disk is full." }));
        assert!(matches!(failed, FolderAnswer::Failed(why) if why.contains("The disk is full.")));
    }

    #[test]
    fn a_rename_needs_a_new_title() {
        let project = || ProjectId("p".into());
        assert_eq!(rename(project(), "Old", " "), None);
        assert_eq!(rename(project(), "Old", "Old "), None);
        assert!(matches!(
            rename(project(), "Old", " New "),
            Some(ProjectMutation::Rename { title, .. }) if title == "New"
        ));
    }
}
