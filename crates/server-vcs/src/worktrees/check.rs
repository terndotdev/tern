//! `ThreadLaunchService.checkWorktreeBase` for a project that is one repository: before a launch
//! into a new worktree writes anything, the project must be a repository, the base must resolve
//! to a commit (fetched from its remote when the launch starts from origin), and a branch the
//! launch names must not exist or collide with one.

use serde_json::json;

use super::run::{Call, Error, Result};
use super::{Base, Project, Worktrees, is_temporary_branch};

impl Error {
    pub(super) fn launch(
        tag: &'static str,
        project: &Project<'_>,
        extra: &[(&'static str, &str)],
    ) -> Self {
        let mut fields = vec![
            ("projectId", json!(project.id)),
            ("projectTitle", json!(project.title)),
        ];
        let field = |name: &str| {
            extra
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| *value)
                .unwrap_or_default()
        };
        let message = match tag {
            "ThreadLaunchNotRepositoryError" => format!(
                "Project \"{}\" ({}) is not a Git repository.",
                project.title, project.workspace_root
            ),
            "ThreadLaunchFolderMissingError" => format!(
                "The folder of the project \"{}\" does not exist: {}. If you moved it, choose \
                 Change Folder… in the project's menu and pick where it is now.",
                project.title, project.workspace_root
            ),
            "ThreadLaunchBaseRefError" => format!(
                "Base ref \"{}\" does not resolve to a commit in project \"{}\" ({}).",
                field("baseRef"),
                project.title,
                project.workspace_root
            ),
            "ThreadLaunchBranchExistsError" => format!(
                "Branch \"{}\" already exists in project \"{}\".",
                field("branch"),
                project.title
            ),
            _ => format!(
                "Branch \"{}\" cannot be created in project \"{}\": branch \"{}\" exists.",
                field("branch"),
                project.title,
                field("conflictingBranch")
            ),
        };
        if matches!(
            tag,
            "ThreadLaunchNotRepositoryError"
                | "ThreadLaunchBaseRefError"
                | "ThreadLaunchFolderMissingError"
        ) {
            fields.push(("workspaceRoot", json!(project.workspace_root)));
        }
        fields.extend(extra.iter().map(|(key, value)| (*key, json!(value))));
        Self {
            tag,
            fields,
            message,
        }
    }

    /// `ThreadLaunchBaseRefError`: the base names no commit.
    pub(super) fn base_ref(project: &Project<'_>, base_ref: &str) -> Self {
        Self::launch(
            "ThreadLaunchBaseRefError",
            project,
            &[("baseRef", base_ref)],
        )
    }
}

/// Upstream reads a lone `-` as the previous checkout only where it resolves a revision.
pub(super) fn revision(ref_name: &str) -> &str {
    if ref_name == "-" { "@{-1}" } else { ref_name }
}

/// Whether nothing is at `folder`. One that cannot be looked at counts as there.
async fn is_missing(folder: &str) -> bool {
    let looked = tokio::fs::metadata(folder).await;
    looked.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
}

impl Worktrees {
    /// `checkWorktreeBase`: `Ok` when the launch may make its worktree, or the launch error
    /// that refuses it. A check Git cannot answer lets the launch go on, as upstream's does.
    pub async fn check_base(&self, project: &Project<'_>, base: &Base<'_>) -> Result<()> {
        let cwd = project.workspace_root;
        let base_ref = base.base_ref;
        // Git cannot start in a folder that is not there, so it would say nothing of it.
        if is_missing(cwd).await {
            return Err(Error::launch(
                "ThreadLaunchFolderMissingError",
                project,
                &[],
            ));
        }
        let (root, has_base_commit, local_branches) = tokio::join!(
            self.repository_root(cwd),
            async {
                if base_ref.starts_with(':') {
                    return true;
                }
                self.has_commit(cwd, revision(base_ref))
                    .await
                    .unwrap_or(true)
            },
            async {
                match base.branch {
                    Some(_) => self.local_branch_names(cwd).await.unwrap_or_default(),
                    None => Vec::new(),
                }
            },
        );
        if matches!(root, Ok(None)) {
            return Err(Error::launch(
                "ThreadLaunchNotRepositoryError",
                project,
                &[],
            ));
        }
        let resolves = has_base_commit
            || self
                .base_resolves_elsewhere(cwd, base)
                .await
                .unwrap_or(true);
        if !resolves {
            return Err(Error::base_ref(project, base_ref));
        }
        let Some(branch) = base.branch else {
            return Ok(());
        };
        if local_branches.iter().any(|existing| existing == branch) {
            return Err(Error::launch(
                "ThreadLaunchBranchExistsError",
                project,
                &[("branch", branch)],
            ));
        }
        if is_temporary_branch(branch) {
            return Ok(());
        }
        let conflicting = local_branches.iter().find(|existing| {
            existing.starts_with(&format!("{branch}/"))
                || branch.starts_with(&format!("{existing}/"))
        });
        match conflicting {
            Some(conflicting) => Err(Error::launch(
                "ThreadLaunchBranchConflictError",
                project,
                &[("branch", branch), ("conflictingBranch", conflicting)],
            )),
            None => Ok(()),
        }
    }

    /// A base that names no local commit still resolves when it is a remote's branch the launch
    /// fetches, a ref by its short name, or anything at all in a repository with no commits.
    async fn base_resolves_elsewhere(&self, cwd: &str, base: &Base<'_>) -> Result<bool> {
        if base.start_from_origin
            && let Some(remote) = self.base_remote(cwd, base.base_ref).await?
            && self
                .fetch_base(cwd, base.base_ref, Some(remote))
                .await?
                .is_some()
        {
            return Ok(true);
        }
        if self.has_ref_named(cwd, base.base_ref).await? {
            return Ok(true);
        }
        Ok(!self.has_commit(cwd, "HEAD").await?)
    }

    /// `GitWorkflowService.hasRefNamed`: whether any ref ends in `ref_name`.
    async fn has_ref_named(&self, cwd: &str, ref_name: &str) -> Result<bool> {
        // Pattern characters would widen the match.
        if ref_name.contains(['*', '?', '[', '\\']) {
            return Ok(false);
        }
        let pattern = format!("refs/**/{ref_name}");
        let stdout = self
            .stdout(Call::new(
                "GitWorkflowService.hasRefNamed",
                cwd,
                &["for-each-ref", "--count=1", "--format=%(refname)", &pattern],
            ))
            .await?;
        Ok(!stdout.trim().is_empty())
    }
}
