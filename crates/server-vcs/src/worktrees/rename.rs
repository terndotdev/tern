//! A worktree's branch: the one checked out (`GitWorkflowService.currentBranch`) and renaming a
//! temporary one to the name generated for it (`GitVcsDriverCore.renameBranch`).

use std::collections::HashSet;
use std::time::Duration;

use serde_json::json;

use super::Worktrees;
use super::run::{Call, Error, Result};

/// `resolveAvailableBranchName`'s choice among the repository's branches: the requested name,
/// flattened to a sibling when an existing branch is its parent, then with `-1` to `-100`.
/// Case variants count as taken, and so does a name with branches nested under it.
fn available_branch_name(branches: &[String], requested: &str) -> Option<String> {
    let branches: HashSet<String> = branches.iter().map(|name| name.to_lowercase()).collect();
    let mut blocked = branches.clone();
    for branch in &branches {
        let segments: Vec<&str> = branch.split('/').collect();
        for index in 1..segments.len() {
            blocked.insert(segments[..index].join("/"));
        }
    }
    let segments: Vec<&str> = requested.split('/').collect();
    let blocked_by_parent = (1..segments.len())
        .any(|index| branches.contains(&segments[..index].join("/").to_lowercase()));
    let desired = match blocked_by_parent {
        true => segments.join("-"),
        false => requested.to_owned(),
    };
    if !blocked.contains(&desired.to_lowercase()) {
        return Some(desired);
    }
    (1..=100)
        .map(|suffix| format!("{desired}-{suffix}"))
        .find(|candidate| !blocked.contains(&candidate.to_lowercase()))
}

impl Worktrees {
    /// The branch checked out at `cwd`, or `None` outside Git, on a detached head, or when Git
    /// cannot say.
    pub async fn current_branch(&self, cwd: &str) -> Option<String> {
        self.current_branch_in_repository(cwd).await.ok().flatten()
    }

    /// Renames `old` at `cwd` to `new`, or to the first free name like it unless `exact` (the
    /// `custom` naming mode), and answers the name the branch got.
    pub async fn rename_branch(
        &self,
        cwd: &str,
        old: &str,
        new: &str,
        exact: bool,
    ) -> Result<String> {
        const OPERATION: &str = "GitVcsDriver.renameBranch";
        if old == new {
            return Ok(new.to_owned());
        }
        // Parallel launches often generate the same name; choosing it under the lock that
        // serializes the renames keeps a second launch from taking the name the first is about to.
        let _guard = self.config_lock(cwd).await?;
        let target = match exact {
            true => new.to_owned(),
            false => {
                let stdout = self
                    .stdout(
                        Call::new(
                            "GitVcsDriver.resolveAvailableBranchName",
                            cwd,
                            &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"],
                        )
                        .max_output(16 * 1024 * 1024),
                    )
                    .await?;
                let branches: Vec<String> = stdout
                    .split('\n')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect();
                available_branch_name(&branches, new).ok_or_else(|| {
                    Error::git(
                        OPERATION,
                        "git",
                        cwd,
                        &format!("Could not find an available branch name for '{new}'."),
                        &[("argumentCount", json!(4))],
                    )
                })?
            }
        };
        let renamed = self
            .git(
                Call::new(OPERATION, cwd, &["branch", "-m", "--", old, &target])
                    .timeout(Duration::from_secs(10))
                    .fallback("git branch rename failed"),
            )
            .await;
        if let Err(error) = renamed {
            // Git exits non-zero after moving the ref when it cannot rewrite the locked config.
            let (old_exists, new_exists) = tokio::join!(
                self.branch_exists(cwd, old),
                self.branch_exists(cwd, &target)
            );
            match (old_exists, new_exists) {
                (Ok(false), Ok(true)) => tracing::warn!(
                    "GitVcsDriver.renameBranch: renamed the branch but could not move its config entries"
                ),
                _ => return Err(error),
            }
        }
        Ok(target)
    }

    /// `branchExists`.
    async fn branch_exists(&self, cwd: &str, name: &str) -> Result<bool> {
        let reference = format!("refs/heads/{name}");
        let out = self
            .git(
                Call::new(
                    "GitVcsDriver.branchExists",
                    cwd,
                    &["show-ref", "--verify", "--quiet", &reference],
                )
                .lenient()
                .timeout(Duration::from_secs(5)),
            )
            .await?;
        Ok(out.exit_code == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn a_rename_takes_the_first_free_name_like_the_generated_one() {
        let branches = names(&["main", "Fix-Login", "fix-login-1", "tern-fix/child"]);
        assert_eq!(
            available_branch_name(&branches, "fix-login").as_deref(),
            Some("fix-login-2")
        );
        // A branch nested under a name blocks it.
        assert_eq!(
            available_branch_name(&branches, "tern-fix").as_deref(),
            Some("tern-fix-1")
        );
        // A parent branch blocks every name beneath it, so the name flattens.
        assert_eq!(
            available_branch_name(&branches, "main/feature").as_deref(),
            Some("main-feature")
        );
        assert_eq!(
            available_branch_name(&branches, "feature/x").as_deref(),
            Some("feature/x")
        );
    }
}
