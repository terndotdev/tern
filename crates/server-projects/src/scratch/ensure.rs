//! `projects.ensureScratch`: this server's No project, whose new threads each work in a new
//! folder of their own directly in `~/.tern/scratch` (or `<base dir>/scratch` without a home,
//! `threads::scratch` in `tern-server-threads`).
//!
//! Ported from `project/ManagedProjectFolders.ts` (`scratchRoot`, `ensureScratchProject`). The
//! project and its folder are made when someone first asks for them, and asking again answers
//! with the same project. One deleted since is made anew, as a new project.
//!
//! A scratch folder inside a Git work tree has no No project: its threads would take the
//! repository's status and checkpoints for their own. Git is asked each time someone wants the
//! project, so once the repository's `.git` is out of the way, trying again is enough. The config
//! every client reads as it connects asks only until Git once said there is no repository.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::{Value, json};

use super::{SCRATCH_ICON, SCRATCH_TITLE};
use crate::{Command, Failure, Projects, active_owner, folders};

/// How long Git may take to say whether the base dir is in a repository, its wait behind the
/// server's other Git commands included.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Why threads cannot start without a project (`ScratchError`), worded for the person or the
/// agent that asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScratchError {
    /// The server's data folder is in a Git work tree.
    InRepository {
        base_dir: String,
        repository: String,
    },
    /// Git did not say whether it is, such as on a machine too busy to answer in time.
    Unchecked { base_dir: String, cause: String },
    /// The folder the threads' folders go in could not be made.
    Folder { folder: String, cause: String },
    /// The folder is there, but the project could not be recorded.
    Project { folder: String, cause: String },
}

impl ScratchError {
    fn project(folder: &str, failure: &Failure) -> Self {
        let cause = match failure {
            Failure::Operation { cause, .. } => cause
                .as_str()
                .or_else(|| cause["message"].as_str())
                .map_or_else(|| cause.to_string(), str::to_owned),
            other => other.message(SCRATCH_TITLE),
        };
        Self::Project {
            folder: folder.to_owned(),
            cause,
        }
    }

    /// As `ws.ts` answers it, an `OrchestrationDispatchCommandError`.
    pub fn to_json(&self) -> Value {
        json!({
            "_tag": "OrchestrationDispatchCommandError",
            "message": self.to_string(),
        })
    }
}

impl fmt::Display for ScratchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InRepository {
                base_dir,
                repository,
            } => write!(
                f,
                "Threads without a project are off because {base_dir} is inside the Git \
                 repository {repository}. If that repository was created by mistake, move its \
                 .git out of the way and try again."
            ),
            Self::Unchecked { base_dir, cause } => write!(
                f,
                "Could not check whether {base_dir} is inside a Git repository, where threads \
                 cannot start without a project. Try again. ({cause})"
            ),
            Self::Folder { folder, cause } => write!(
                f,
                "Could not create {folder}, the folder for threads without a project. Check that \
                 the server can write there and try again. ({cause})"
            ),
            Self::Project { folder, cause } => write!(
                f,
                "Could not save the project for threads without a project in {folder}. Try again. \
                 ({cause})"
            ),
        }
    }
}

impl std::error::Error for ScratchError {}

impl Projects {
    /// Where threads without a project get their folders (`scratchRoot`), as the config tells
    /// clients. `None` when they cannot start here. A check Git did not answer takes nothing
    /// away: [`Self::ensure_scratch`] checks again and says what is wrong.
    pub async fn offered_scratch_root(&self) -> Option<PathBuf> {
        if self.outside_repository.load(Ordering::Relaxed) {
            return self.scratch_folder().ok();
        }
        match self.checked_scratch_root().await {
            Ok(root) => Some(root),
            Err(error) => {
                tracing::warn!(%error, "could not make sure threads can start without a project");
                matches!(error, ScratchError::Unchecked { .. })
                    .then(|| self.scratch_folder().ok())
                    .flatten()
            }
        }
    }

    fn scratch_folder(&self) -> Result<PathBuf, ScratchError> {
        self.threads
            .scratch_root()
            .map_err(|error| ScratchError::Folder {
                folder: "scratch".to_owned(),
                cause: error.to_string(),
            })
    }

    async fn checked_scratch_root(&self) -> Result<PathBuf, ScratchError> {
        let root = self.scratch_folder()?;
        let folder = root.to_string_lossy().into_owned();
        // `~/.tern/scratch` and `~/.tern` may not exist yet; ask Git about the nearest existing
        // directory ancestor so a home folder kept in Git is still caught.
        let probe = root
            .ancestors()
            .find(|ancestor| ancestor.is_dir())
            .unwrap_or(&root)
            .to_string_lossy()
            .into_owned();
        let check = self.threads.worktrees().enclosing_repository(&probe);
        let answer = match tokio::time::timeout(CHECK_TIMEOUT, check).await {
            Ok(answer) => answer.map_err(|error| error.to_string()),
            Err(_) => Err(format!(
                "Git did not answer within {} seconds.",
                CHECK_TIMEOUT.as_secs()
            )),
        };
        self.outside_repository
            .store(matches!(answer, Ok(None)), Ordering::Relaxed);
        match answer {
            Ok(None) => Ok(root),
            Ok(Some(repository)) => Err(ScratchError::InRepository {
                base_dir: folder,
                repository,
            }),
            Err(cause) => Err(ScratchError::Unchecked {
                base_dir: folder,
                cause,
            }),
        }
    }

    /// `ensureScratchProject`: the id of the No project, which is made with its folder unless it
    /// is there. Calls at once all get the same project.
    pub async fn ensure_scratch(self: &Arc<Self>) -> Result<String, ScratchError> {
        let root = self.checked_scratch_root().await?;
        let folder = root.to_string_lossy().into_owned();
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.ensure_scratch_in(&root))
            .await
            .unwrap_or_else(|error| {
                Err(ScratchError::Project {
                    folder,
                    cause: format!("The work ended early: {error}"),
                })
            })
    }

    fn ensure_scratch_in(&self, root: &Path) -> Result<String, ScratchError> {
        let folder = root.to_string_lossy().into_owned();
        // Also when the project exists: someone may have deleted its folder.
        std::fs::create_dir_all(root).map_err(|error| ScratchError::Folder {
            folder: folder.clone(),
            cause: error.to_string(),
        })?;
        let failed = |failure: Failure| ScratchError::project(&folder, &failure);
        if let Some(project_id) = self.project_in(root).map_err(failed)? {
            return Ok(project_id);
        }
        let project_id = uuid::Uuid::new_v4().to_string();
        let created = self.commit(
            Command::Create {
                command_id: format!("scratch-project:{project_id}"),
                project_id: project_id.clone(),
                title: SCRATCH_TITLE.to_owned(),
                workspace_root: folder.clone(),
                tracked_folders: folders::merge(&folders::discover(&folder), &[]),
                // Set once, as it is made, so an icon someone chose later stays.
                icon: Some(json!({ "kind": "lucide", "name": SCRATCH_ICON, "color": "gray" })),
            },
            None,
        );
        match created {
            Ok(_) => {
                self.enrichment.invalidate([folder.as_str()]);
                Ok(project_id)
            }
            // A call at the same time made it first.
            Err(Failure::Conflict {
                conflicting_project_id,
                ..
            }) => Ok(conflicting_project_id),
            Err(failure) => Err(failed(failure)),
        }
    }

    /// The live project whose folder is `root`. When `root` is a link, the project may be at the
    /// link or at what it names.
    pub(crate) fn project_in(&self, root: &Path) -> Result<Option<String>, Failure> {
        let real = tern_server_files::canonicalize(root).unwrap_or_else(|_| root.to_owned());
        self.db
            .read(|transaction| {
                for folder in [real.as_path(), root] {
                    if let Some(owner) = active_owner(transaction, &folder.to_string_lossy())? {
                        return Ok(Some(owner.project_id));
                    }
                }
                Ok(None)
            })
            .map_err(|error: rusqlite::Error| Failure::operation("find-scratch", error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::projects;

    /// The live projects' ids, titles, folders and icons.
    fn live(projects: &Projects) -> Vec<(String, String, String, Option<String>)> {
        projects
            .db
            .read(|tx| {
                tx.prepare(
                    "SELECT project_id, title, workspace_root, project_icon_json \
                     FROM projection_projects WHERE deleted_at IS NULL",
                )?
                .query_map([], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?
                .collect()
            })
            .unwrap()
    }

    async fn create(projects: &Arc<Projects>, id: &str, root: &Path) {
        projects
            .mutate(&json!({
                "type": "project.create", "commandId": format!("create-{id}"), "projectId": id,
                "title": "Mine", "workspaceRoot": root,
            }))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_no_project_is_made_once_with_its_folder() {
        let (dir, projects) = projects();
        let scratch = dir.path().join(".tern").join("scratch");
        assert!(!scratch.exists());
        let id = projects.ensure_scratch().await.unwrap();
        assert!(scratch.is_dir());
        let [(project_id, title, root, icon)] = live(&projects).try_into().unwrap();
        assert_eq!(project_id, id);
        assert_eq!(title, "No project");
        assert_eq!(Path::new(&root), scratch);
        let icon: Value = serde_json::from_str(&icon.unwrap()).unwrap();
        assert_eq!(
            icon,
            json!({ "kind": "lucide", "name": "message-square-dashed", "color": "gray" })
        );
        // Renamed, and its folder deleted: the same project, with its folder back.
        projects
            .mutate(&json!({
                "type": "project.update", "commandId": "rename", "projectId": id,
                "title": "Quick questions",
            }))
            .await
            .unwrap();
        std::fs::remove_dir(&scratch).unwrap();
        assert_eq!(projects.ensure_scratch().await.unwrap(), id);
        assert!(scratch.is_dir());
        assert_eq!(live(&projects)[0].1, "Quick questions");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn calls_at_once_get_one_project() {
        let (_dir, projects) = projects();
        let calls: Vec<_> = (0..16)
            .map(|_| {
                let projects = projects.clone();
                tokio::spawn(async move { projects.ensure_scratch().await })
            })
            .collect();
        let mut ids = Vec::new();
        for call in calls {
            ids.push(call.await.unwrap().unwrap());
        }
        let [(project_id, ..)] = live(&projects).try_into().unwrap();
        assert!(ids.iter().all(|id| *id == project_id), "{ids:?}");
    }

    #[tokio::test]
    async fn a_project_that_cannot_be_saved_leaves_nothing_in_the_way_of_a_retry() {
        let (_dir, projects) = projects();
        projects
            .db
            .write(|tx| {
                tx.execute_batch(
                    "CREATE TRIGGER refuse BEFORE INSERT ON projection_projects \
                     BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
                )
            })
            .unwrap();
        let error = projects.ensure_scratch().await.unwrap_err();
        assert!(matches!(error, ScratchError::Project { .. }), "{error:?}");
        assert!(error.to_string().contains("the disk is full"), "{error}");
        assert!(live(&projects).is_empty());
        projects
            .db
            .write(|tx| tx.execute_batch("DROP TRIGGER refuse;"))
            .unwrap();
        projects.ensure_scratch().await.unwrap();
        assert_eq!(live(&projects).len(), 1);
    }

    #[tokio::test]
    async fn a_deleted_no_project_is_made_anew() {
        let (_dir, projects) = projects();
        let first = projects.ensure_scratch().await.unwrap();
        projects
            .mutate(&json!({
                "type": "project.delete", "commandId": "delete", "projectId": first,
            }))
            .await
            .unwrap();
        let second = projects.ensure_scratch().await.unwrap();
        assert_ne!(first, second);
        assert_eq!(live(&projects).len(), 1);
    }

    #[tokio::test]
    async fn a_project_already_in_the_scratch_folder_is_the_no_project() {
        let (dir, projects) = projects();
        let scratch = dir.path().join(".tern").join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        create(&projects, "mine", &scratch).await;
        assert_eq!(projects.ensure_scratch().await.unwrap(), "mine");
        assert_eq!(live(&projects).len(), 1);
    }

    #[tokio::test]
    async fn a_linked_scratch_folder_keeps_the_project_made_at_its_target() {
        let (dir, projects) = projects();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        let elsewhere = tern_server_files::canonicalize(&elsewhere).unwrap();
        std::fs::create_dir_all(dir.path().join(".tern")).unwrap();
        tern_server_paths::testing::link(&elsewhere, &dir.path().join(".tern").join("scratch"))
            .unwrap();
        create(&projects, "mine", &elsewhere).await;
        assert_eq!(projects.ensure_scratch().await.unwrap(), "mine");
        assert_eq!(live(&projects).len(), 1);
    }

    #[tokio::test]
    async fn a_base_folder_in_a_repository_has_no_no_project_until_it_leaves() {
        let (dir, projects) = projects();
        tern_server_vcs::git::Call::new("test", dir.path().to_str().unwrap(), &["init", "--quiet"])
            .checked()
            .run()
            .unwrap();
        let error = projects.ensure_scratch().await.unwrap_err();
        assert!(
            matches!(error, ScratchError::InRepository { .. }),
            "{error:?}"
        );
        assert_eq!(error.to_json()["_tag"], "OrchestrationDispatchCommandError");
        assert!(live(&projects).is_empty());
        let scratch = dir.path().join(".tern").join("scratch");
        assert!(!scratch.exists());
        assert_eq!(projects.offered_scratch_root().await, None);
        std::fs::remove_dir_all(dir.path().join(".git")).unwrap();
        let offered = projects.offered_scratch_root().await;
        assert_eq!(offered, Some(scratch));
        projects.ensure_scratch().await.unwrap();
    }

    #[tokio::test]
    async fn a_folder_that_cannot_be_made_says_which() {
        let (dir, projects) = projects();
        std::fs::create_dir_all(dir.path().join(".tern")).unwrap();
        let scratch = dir.path().join(".tern").join("scratch");
        std::fs::write(&scratch, "a file").unwrap();
        let error = projects.ensure_scratch().await.unwrap_err();
        assert!(matches!(error, ScratchError::Folder { .. }), "{error:?}");
        assert!(error.to_string().contains(&*scratch.to_string_lossy()));
        assert!(live(&projects).is_empty());
    }
}
