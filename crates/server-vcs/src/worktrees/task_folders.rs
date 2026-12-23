//! A worktree launch's layout when a project tracks several repositories.

mod layout;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::add::{TaskDestination, worktrees_directory};
use super::create::{Start, flatten_temporary, temporary_branch};
use super::run::{Call, Result};
use super::{Base, Error, Project, Worktrees, is_temporary_branch};
use crate::checkpoints::folders::{
    ProjectRecord, ProjectTrackedFolder, TaskFolderRecord, TaskFolderRepository,
    parse_gitmodules_paths, project_folders,
};
use tern_server_files::node;

const DEFAULT_REPOSITORIES_MAX: usize = 8;

fn failure(operation: &'static str, detail: impl Into<String>) -> Error {
    let detail = detail.into();
    Error {
        tag: "TaskFolderError",
        message: detail.clone(),
        fields: vec![("operation", json!(operation)), ("detail", json!(detail))],
    }
}

/// The sources and their shared path layout, resolved from a project's own configuration.
pub struct TaskFolderPlan {
    project_root: PathBuf,
    anchor: PathBuf,
    project_is_repository: bool,
    tracked: Vec<ProjectTrackedFolder>,
    selected: Vec<ProjectTrackedFolder>,
}

impl TaskFolderPlan {
    pub fn project_is_repository(&self) -> bool {
        self.project_is_repository
    }
}

/// A newly created task folder and the branch shared by its checkouts.
#[derive(Clone, Debug)]
pub struct CreatedTaskFolder {
    pub record: TaskFolderRecord,
    pub branch: String,
    pub temporary: bool,
}

impl CreatedTaskFolder {
    fn checkouts(&self) -> impl DoubleEndedIterator<Item = (&str, &str)> {
        let task = &self.record;
        task.project_is_worktree
            .then_some((task.project_root.as_str(), task.project_path.as_str()))
            .into_iter()
            .chain(
                task.repositories
                    .iter()
                    .map(|repo| (repo.repository_path.as_str(), repo.worktree_path.as_str())),
            )
    }
}

fn collides(existing: &str, candidate: &str) -> bool {
    existing == candidate
        || existing
            .strip_prefix(candidate)
            .is_some_and(|rest| rest.starts_with('/'))
        || candidate
            .strip_prefix(existing)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn free_branch(requested: &str, branches: &[String]) -> Result<String> {
    (1..=50)
        .map(|attempt| {
            if attempt == 1 {
                requested.to_owned()
            } else {
                format!("{requested}-{attempt}")
            }
        })
        .find(|candidate| !branches.iter().any(|name| collides(name, candidate)))
        .ok_or_else(|| {
            failure(
                "create",
                format!("No branch name based on \"{requested}\" is free in every repository."),
            )
        })
}

fn absolute(path: &str) -> Option<String> {
    node::is_absolute(path)
        .then(|| node::resolve(&[path]))
        .flatten()
}

/// A gitlink's repository comes with its owner's checkout. Linking it independently would
/// claim the same destination twice.
fn is_submodule(path: &Path) -> bool {
    for parent in path.ancestors().skip(1) {
        if parent.join(".git").exists() {
            #[expect(
                clippy::expect_used,
                reason = "parent came from this same path’s ancestors"
            )]
            let relative = path.strip_prefix(parent).expect("an ancestor");
            let modules = std::fs::read_to_string(parent.join(".gitmodules")).unwrap_or_default();
            return parse_gitmodules_paths(&modules)
                .iter()
                .any(|entry| Path::new(entry) == relative);
        }
    }
    false
}

impl Worktrees {
    /// Plans from trusted project folders. A request can select from those paths only.
    pub async fn plan_task_folder(
        &self,
        project: &Project<'_>,
        tracked_folders: &[ProjectTrackedFolder],
        requested: Option<&[String]>,
    ) -> Result<Option<TaskFolderPlan>> {
        let discovery = ProjectRecord {
            id: project.id.to_owned(),
            workspace_root: project.workspace_root.to_owned(),
            tracked_folders: tracked_folders.to_vec(),
        };
        let (project_root, sources, has_layout) = tokio::task::spawn_blocking(move || {
            let root = tern_server_files::canonicalize(&discovery.workspace_root);
            let folders = project_folders(&discovery);
            let sources = folders
                .into_iter()
                .map(|folder| {
                    let real = tern_server_files::canonicalize(&folder.path).ok();
                    let submodule = real.as_deref().is_some_and(is_submodule);
                    (folder, real, submodule)
                })
                .collect::<Vec<_>>();
            let config =
                tern_server_files::project_file::read(Path::new(&discovery.workspace_root))
                    .and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let has_layout = config
                .as_ref()
                .and_then(|config| config["worktreeLayout"]["create"].as_str())
                .is_some_and(|command| !command.trim().is_empty());
            (root, sources, has_layout)
        })
        .await
        .map_err(|error| failure("plan", error.to_string()))?;

        if has_layout {
            return Err(failure(
                "plan",
                "This project declares a worktree layout command. Tern cannot approve or run that command.",
            ));
        }
        if sources.is_empty() && requested.is_none_or(<[String]>::is_empty) {
            return Ok(None);
        }
        let project_root = project_root.map_err(|error| {
            failure(
                "plan",
                format!("Could not resolve the project folder: {error}"),
            )
        })?;
        let project_key = absolute(project.workspace_root);
        let project_is_repository = self.exact_repository(&project_root).await?;
        let mut anchor = project_root.clone();
        let mut tracked = Vec::new();
        let mut selection = Vec::new();
        let mut seen_requests = HashSet::new();
        let mut seen_paths = HashSet::new();
        let requested_paths = requested
            .into_iter()
            .flatten()
            .map(|path| {
                absolute(path)
                    .map(|resolved| (path, resolved))
                    .ok_or_else(|| {
                        failure(
                            "plan",
                            format!("Tracked repository paths must be absolute: \"{path}\"."),
                        )
                    })
            })
            .collect::<Result<Vec<_>>>()?;

        for (folder, real, submodule) in sources {
            let Some(named) = absolute(&folder.path) else {
                continue;
            };
            let selected = requested_paths.iter().any(|(_, path)| *path == named);
            if submodule {
                seen_requests.insert(named);
                continue;
            }
            let Some(real) = real else { continue };
            // A link inside the project cannot add an outside repository implicitly. An explicitly
            // tracked external repository has its own path and can sit beside the project.
            let in_project = project_key
                .as_ref()
                .is_some_and(|root| Path::new(&named).starts_with(root));
            if real == project_root
                || project_root.starts_with(&real)
                || (in_project && !real.starts_with(&project_root))
                || real
                    .components()
                    .any(|component| component.as_os_str() == ".git")
                || !self.exact_repository(&real).await?
            {
                continue;
            }
            if selected {
                seen_requests.insert(named);
            }
            let path = real
                .to_str()
                .ok_or_else(|| failure("plan", "A tracked repository path is not UTF-8."))?;
            if !seen_paths.insert(real.clone()) {
                if selected {
                    selection.push(path.to_owned());
                }
                continue;
            }
            while !real.starts_with(&anchor) {
                if !anchor.pop() {
                    return Err(failure(
                        "plan",
                        "The project and repository do not share a filesystem root.",
                    ));
                }
            }
            if selected {
                selection.push(path.to_owned());
            }
            tracked.push(ProjectTrackedFolder {
                path: path.to_owned(),
                ..folder
            });
        }
        for (path, resolved) in requested_paths {
            if !seen_requests.contains(&resolved) {
                return Err(failure(
                    "plan",
                    format!(
                        "\"{path}\" is not a tracked Git repository of project \"{}\".",
                        project.title
                    ),
                ));
            }
        }
        if tracked.is_empty() && requested.is_none_or(<[String]>::is_empty) {
            return Ok(None);
        }
        let mut selected = Vec::new();
        let mut common_dirs = HashSet::new();
        if project_is_repository
            && let Some(common) = self.common_dir(&project_root.to_string_lossy()).await?
        {
            common_dirs.insert(common);
        }
        for folder in &tracked {
            let chosen = match requested {
                None => tracked.len() <= DEFAULT_REPOSITORIES_MAX,
                Some(_) => selection.contains(&folder.path),
            };
            if chosen
                && self.has_commit(&folder.path, "HEAD").await?
                && let Some(common) = self.common_dir(&folder.path).await?
                && common_dirs.insert(common)
            {
                selected.push(folder.clone());
            }
        }
        selected.sort_by_key(|folder| Path::new(&folder.path).components().count());
        Ok(Some(TaskFolderPlan {
            project_root,
            anchor,
            project_is_repository,
            tracked,
            selected,
        }))
    }

    async fn exact_repository(&self, path: &Path) -> Result<bool> {
        if !tokio::fs::try_exists(path.join(".git"))
            .await
            .unwrap_or(false)
        {
            return Ok(false);
        }
        Ok(self
            .repository_root(&path.to_string_lossy())
            .await?
            .is_some_and(|root| Path::new(&root) == path))
    }

    /// Creates the project checkout or linked project folder, then the selected checkouts.
    pub async fn create_task_folder(
        &self,
        project: &Project<'_>,
        plan: &TaskFolderPlan,
        base: &Base<'_>,
        settings: &Value,
    ) -> Result<CreatedTaskFolder> {
        // All task folders choose a branch across multiple repositories. Hold the same lock
        // through creation and rename. Git's non-forcing branch create covers outside writers.
        let _guard = self.task_folders.lock().await;
        let mut names = Vec::new();
        let project_root = plan.project_root.to_string_lossy();
        if plan.project_is_repository {
            names.extend(self.local_branch_names(&project_root).await?);
        }
        let primary_branches = names.len();
        for folder in &plan.selected {
            names.extend(self.local_branch_names(&folder.path).await?);
        }
        let temporary = base.branch.is_none();
        let mut requested = base
            .branch
            .map(str::to_owned)
            .unwrap_or_else(|| temporary_branch(settings, project.id));
        if (temporary || is_temporary_branch(&requested))
            && names.iter().any(|name| {
                requested
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with('/'))
            })
        {
            requested = if temporary {
                requested.replace('/', "-")
            } else {
                flatten_temporary(&requested)
            };
        }
        let branch = if names[..primary_branches]
            .iter()
            .any(|name| collides(name, &requested))
        {
            requested
        } else {
            free_branch(&requested, &names)?
        };
        let check_cwd = project_root.as_ref();
        self.git(
            Call::new(
                "TaskFolders.create.checkBranch",
                check_cwd,
                &["check-ref-format", &format!("refs/heads/{branch}")],
            )
            .fallback("Invalid task branch name."),
        )
        .await?;
        if branch.starts_with('-') {
            return Err(failure("create", "Ref names cannot start with '-'."));
        }
        let parent = worktrees_directory(settings["worktreesDirectory"].as_str().unwrap_or_default(),
            &self.worktrees_dir, &self.home).ok_or_else(|| failure("create",
            "The worktree location must be an absolute folder on this machine, not a drive root. Change it in Settings → Worktrees."))?;
        let relative = layout::relative_to_anchor(&plan.anchor, &plan.project_root)?;
        let root = layout::allocate(&parent, project.id, plan, &branch).await?;
        let project_path = if relative.as_os_str().is_empty() {
            root.clone()
        } else {
            root.join(relative)
        };
        let mut created = CreatedTaskFolder {
            record: TaskFolderRecord {
                root: root.to_string_lossy().into_owned(),
                project_id: project.id.to_owned(),
                project_root: project_root.into_owned(),
                anchor: plan.anchor.to_string_lossy().into_owned(),
                project_path: project_path.to_string_lossy().into_owned(),
                project_is_worktree: false,
                repositories: Vec::new(),
            },
            branch,
            temporary,
        };
        let mut kept = None;
        if let Err(error) = self
            .populate_task_folder(&mut created, plan, base, settings, &mut kept)
            .await
        {
            if let Err(cleanup) = self.rollback_task_folder(&created, kept).await {
                tracing::warn!(path = created.record.root, error = %cleanup.message, "a failed task folder was not fully removed");
            }
            return Err(error);
        }
        Ok(created)
    }

    async fn populate_task_folder(
        &self,
        created: &mut CreatedTaskFolder,
        plan: &TaskFolderPlan,
        base: &Base<'_>,
        settings: &Value,
        kept: &mut Option<String>,
    ) -> Result<()> {
        let task = &mut created.record;
        let branch = created.branch.as_str();
        if plan.project_is_repository {
            let start = self.resolve_start(&task.project_root, base).await?;
            if !layout::checkout_destination(&task.root, &task.project_path).await? {
                return Err(failure(
                    "create",
                    "The task project's destination is occupied.",
                ));
            }
            self.add_branch(
                &task.project_id,
                &task.project_root,
                &start,
                (branch, false),
                Some(TaskDestination {
                    path: &task.project_path,
                    kept,
                }),
                settings,
            )
            .await?;
            task.project_is_worktree = true;
        } else {
            layout::link_project(task, &plan.tracked).await?;
        }
        for repo in &plan.selected {
            let target = Path::new(&task.root)
                .join(layout::relative_to_anchor(
                    &plan.anchor,
                    Path::new(&repo.path),
                )?)
                .to_string_lossy()
                .into_owned();
            if !layout::checkout_destination(&task.root, &target).await? {
                continue;
            }
            let start = self.task_repository_start(&repo.path, base).await?;
            self.add_branch(
                &task.project_id,
                &repo.path,
                &start,
                (branch, false),
                Some(TaskDestination {
                    path: &target,
                    kept,
                }),
                settings,
            )
            .await?;
            task.repositories.push(TaskFolderRepository {
                name: repo.name.clone(),
                repository_path: repo.path.clone(),
                worktree_path: target,
            });
        }
        Ok(())
    }

    async fn task_repository_start(&self, cwd: &str, base: &Base<'_>) -> Result<Start> {
        let wanted = base
            .base_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(base.base_ref);
        let wanted = wanted.strip_prefix("origin/").unwrap_or(wanted);
        let name = if !matches!(wanted, "" | "HEAD")
            && (self
                .has_commit(cwd, &format!("refs/heads/{wanted}"))
                .await?
                || self
                    .has_commit(cwd, &format!("refs/remotes/origin/{wanted}"))
                    .await?)
        {
            Some(wanted.to_owned())
        } else if let Some(default) = self.default_branch(cwd, "origin").await? {
            Some(default)
        } else {
            self.checked_out_branch(cwd).await?
        };
        let mut reference = "HEAD".to_owned();
        if let Some(name) = name {
            if self.has_commit(cwd, &format!("refs/heads/{name}")).await? {
                reference = name;
            } else if self
                .has_commit(cwd, &format!("refs/remotes/origin/{name}"))
                .await?
            {
                reference = format!("origin/{name}");
            }
        }
        if base.start_from_origin
            && reference != "HEAD"
            && let Some(found) = self.fetch_base(cwd, &reference, None).await?
        {
            return Ok(Start {
                start_ref: found.commit_sha,
                base_ref_name: format!("refs/remotes/{}", found.remote_ref_name),
            });
        }
        Ok(Start {
            start_ref: reference.clone(),
            base_ref_name: reference,
        })
    }

    /// Removes a folder whose launch could not bind it. Checkouts go inside-out.
    pub async fn abandon_task_folder(&self, created: &CreatedTaskFolder) -> Result<()> {
        let _guard = self.task_folders.lock().await;
        self.rollback_task_folder(created, None).await
    }

    async fn rollback_task_folder(
        &self,
        created: &CreatedTaskFolder,
        kept: Option<String>,
    ) -> Result<()> {
        let mut kept: Vec<String> = kept.into_iter().collect();
        for (cwd, target) in created.checkouts().rev() {
            if kept.iter().any(|path| Path::new(path).starts_with(target)) {
                continue;
            }
            let removed = async {
                layout::validate_checkout_path(&created.record.root, target).await?;
                self.remove_task_checkout(cwd, target, &created.branch, false)
                    .await
            }
            .await;
            if let Err(error) = removed {
                tracing::warn!(target, error = %error.message, "could not remove a task checkout");
                kept.push(target.to_owned());
            }
        }
        if !kept.is_empty() {
            return Err(failure("remove", format!("Kept {}.", kept.join(", "))));
        }
        layout::remove_scaffolding(&created.record).await
    }

    /// Claims one generated branch name in all checkouts and undoes earlier renames on failure.
    pub async fn rename_task_branch(
        &self,
        created: &CreatedTaskFolder,
        requested: &str,
        exact: bool,
    ) -> Result<String> {
        let _guard = self.task_folders.lock().await;
        let old = created.branch.as_str();
        let mut branches = Vec::new();
        let mut targets = Vec::new();
        for (source, target) in created.checkouts() {
            layout::validate_checkout_path(&created.record.root, target).await?;
            let common = self.common_dir(source).await?;
            if common.is_none()
                || common != self.common_dir(target).await?
                || !self.exact_repository(Path::new(target)).await?
                || self.checked_out_branch(target).await?.as_deref() != Some(old)
            {
                return Err(failure(
                    "create",
                    format!(
                        "The task checkout at {target} changed before its branch could be renamed."
                    ),
                ));
            }
            branches.extend(
                self.local_branch_names(target)
                    .await?
                    .into_iter()
                    .filter(|name| name != old),
            );
            targets.push(target);
        }
        if targets.is_empty() || old == requested {
            return Ok(old.to_owned());
        }
        let branch = if exact {
            requested.to_owned()
        } else {
            free_branch(requested, &branches)?
        };
        let mut renamed = Vec::new();
        for cwd in targets {
            if let Err(error) = self.rename_branch(cwd, old, &branch, true).await {
                for cwd in renamed {
                    if let Err(rollback) = self.rename_branch(cwd, &branch, old, true).await {
                        tracing::warn!(cwd, error = %rollback.message, "could not undo a partial task branch rename");
                    }
                }
                return Err(error);
            }
            renamed.push(cwd);
        }
        Ok(branch)
    }
}
