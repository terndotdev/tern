//! A launch's new worktree, as the bridge made it with upstream's code (`workspace.createWorktree`):
//! the branch it starts on (a temporary name unless the launch named one, under the static
//! prefix when the settings say so), the base fetched from its remote when the launch starts
//! from origin, a fallback base when the recorded one is gone (`worktreeFallbackBase`), and the
//! worktree itself ([`super::add`]).

use serde_json::{Value, json};

use super::check::revision;
use super::remote::RemoteBranch;
use super::run::{Error, Result};
use super::{Base, Project, Worktrees, is_temporary_branch, project_setting};

/// The worktree a launch got: where it is, its branch, and whether that branch is a temporary
/// name to rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Created {
    pub path: String,
    pub branch: String,
    pub temporary: bool,
}

/// Where a worktree starts: the ref it is made from and the base its branch records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Start {
    pub start_ref: String,
    pub base_ref_name: String,
}

/// `buildTemporaryWorktreeBranchName`.
pub(super) fn temporary_branch(settings: &Value, project_id: &str) -> String {
    let token = &uuid::Uuid::new_v4().simple().to_string()[..8];
    prefixed_branch(settings, project_id, token)
}

/// `tern/<name>`, or under the static naming the project's settings choose (`branchNamingMode`,
/// `branchNamePrefix`), the same name under their prefix.
pub(super) fn prefixed_branch(settings: &Value, project_id: &str, name: &str) -> String {
    if project_setting(settings, project_id, "branchNamingMode") != "static" {
        return format!("tern/{name}");
    }
    let prefix = project_setting(settings, project_id, "branchNamePrefix");
    let naming = json!({ "mode": "static", "prefix": prefix });
    tern_server_text_generation::generated_branch_name(name, &naming)
}

/// `flattenTemporaryWorktreeBranchName`: `tern-<token>`, since a `tern` branch blocks
/// `tern/...`.
pub(super) fn flatten_temporary(branch: &str) -> String {
    let normalized = crate::git::trim(branch).to_lowercase();
    let start = normalized.find(['-', '/']).map_or(0, |index| index + 1);
    let token: String = normalized[start..].chars().take(8).collect();
    format!("tern-{token}")
}

impl Worktrees {
    /// Makes the worktree a launch into a new worktree asked for. `settings` are the server's
    /// settings as they are now.
    pub async fn create(
        &self,
        project: &Project<'_>,
        base: &Base<'_>,
        settings: &Value,
    ) -> Result<Created> {
        let cwd = project.workspace_root;
        let base_ref = base.base_ref;
        let temporary = base.branch.is_none();
        let mut branch = match base.branch {
            Some(branch) => branch.to_owned(),
            None => temporary_branch(settings, project.id),
        };

        let start = self.resolve_start(cwd, base).await?;
        if (temporary || is_temporary_branch(&branch)) && self.has_parent(cwd, &branch).await? {
            branch = match temporary {
                true => branch.replace('/', "-"),
                false => flatten_temporary(&branch),
            };
        }

        let path = self
            .add(
                project.id,
                cwd,
                &start.start_ref,
                &branch,
                &start.base_ref_name,
                settings,
            )
            .await
            .map_err(|error| match error.reason() {
                Some("ref_not_found") => Error::base_ref(project, base_ref),
                _ => error,
            })?;
        Ok(Created {
            path,
            branch,
            temporary,
        })
    }

    /// Whether a branch is named as a folder of `branch`, which Git then cannot create.
    pub(super) async fn has_parent(&self, cwd: &str, branch: &str) -> Result<bool> {
        for (at, _) in branch.match_indices('/') {
            let parent = format!("refs/heads/{}", &branch[..at]);
            if self.has_commit(cwd, &parent).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) async fn resolve_start(&self, cwd: &str, base: &Base<'_>) -> Result<Start> {
        let base_ref = base.base_ref;
        let mut start = Start {
            start_ref: base_ref.to_owned(),
            base_ref_name: base_ref.to_owned(),
        };
        let remote = match base.start_from_origin {
            true => self.base_remote(cwd, base_ref).await?,
            false => None,
        };
        let mut fetched = false;
        if let Some(remote) = &remote
            && let Some(found) = self.fetch_base(cwd, base_ref, Some(remote.clone())).await?
        {
            start = Start {
                start_ref: found.commit_sha,
                base_ref_name: format!("refs/remotes/{}", found.remote_ref_name),
            };
            fetched = true;
        }
        let recorded_resolves = fetched
            || start.start_ref.starts_with(':')
            || self.has_commit(cwd, revision(&start.start_ref)).await?;
        if !recorded_resolves {
            let remote_name = match remote {
                Some(remote) => Some(remote.remote_name),
                None => self.primary_remote(cwd).await.ok().flatten(),
            };
            if let Ok(Some(fallback)) = self.fallback_base(cwd, remote_name.as_deref()).await {
                start = fallback;
            }
        }

        Ok(start)
    }

    /// `worktreeFallbackBase`: the remote's default branch fetched (or its tracking ref when the
    /// fetch failed), then the branch checked out, then `HEAD`.
    async fn fallback_base(&self, cwd: &str, remote_name: Option<&str>) -> Result<Option<Start>> {
        if let Some(remote_name) = remote_name
            && let Some(default_branch) = self.default_branch(cwd, remote_name).await?
        {
            let remote = RemoteBranch {
                remote_name: remote_name.to_owned(),
                branch_name: default_branch.clone(),
            };
            match self.fetch_base(cwd, &default_branch, Some(remote)).await {
                Ok(Some(found)) => {
                    return Ok(Some(Start {
                        start_ref: found.commit_sha,
                        base_ref_name: format!("refs/remotes/{}", found.remote_ref_name),
                    }));
                }
                Ok(None) => {}
                Err(_) => {
                    let tracking = format!("refs/remotes/{remote_name}/{default_branch}");
                    if self.has_commit(cwd, &tracking).await? {
                        return Ok(Some(Start {
                            start_ref: tracking.clone(),
                            base_ref_name: tracking,
                        }));
                    }
                }
            }
        }
        if let Some(branch) = self.current_branch_in_repository(cwd).await? {
            return Ok(Some(Start {
                start_ref: branch.clone(),
                base_ref_name: branch,
            }));
        }
        Ok(self.has_commit(cwd, "HEAD").await?.then(|| Start {
            start_ref: "HEAD".to_owned(),
            base_ref_name: "HEAD".to_owned(),
        }))
    }

    /// `GitWorkflowService.currentBranch`: the checked-out branch, or `None` outside Git or on a
    /// detached head.
    pub(super) async fn current_branch_in_repository(&self, cwd: &str) -> Result<Option<String>> {
        if self.repository_root(cwd).await?.is_none() {
            return Ok(None);
        }
        self.checked_out_branch(cwd).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temporary_branch_is_named_as_the_projects_settings_say() {
        let dynamic = temporary_branch(&json!({ "branchNamingMode": "auto" }), "p");
        assert!(is_temporary_branch(&dynamic), "{dynamic}");
        let settings = json!({
            "branchNamingMode": "static",
            "branchNamePrefix": "tern",
            "projectSettingsOverrides": { "p": { "branchNamePrefix": "me/x y" } },
        });
        let plain = temporary_branch(&settings, "other");
        assert!(is_temporary_branch(&plain), "{plain}");
        let prefixed = temporary_branch(&settings, "p");
        assert!(prefixed.starts_with("me/x-y/"), "{prefixed}");
    }

    #[test]
    fn a_temporary_branch_flattens_to_a_sibling() {
        assert_eq!(flatten_temporary("tern/0A1B2C3D"), "tern-0a1b2c3d");
        assert_eq!(
            flatten_temporary("t3code/0a1b2c3d-0000-4000-8000-000000000000"),
            "tern-0a1b2c3d"
        );
    }
}
