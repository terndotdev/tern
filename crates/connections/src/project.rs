//! Builds the project changes the UI sends.

use std::path::Path;

use tern_core::paths;
use tern_protocol::ids::{CommandId, ProjectId};
use tern_protocol::project::ProjectMutation;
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
