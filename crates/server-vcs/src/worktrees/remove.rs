//! Removing an abandoned worktree (`workspace.removeWorktree`): `GitVcsDriverCore.removeWorktree`
//! with `force`, then its branch. A linked worktree's folder is deleted first, `.git` last, and
//! only then does Git drop its metadata (`removeLinkedWorktree`), so a folder Git fails to delete
//! partway is never left unlisted.

use std::io;
use std::path::Path;
use std::time::Duration;

use serde_json::json;

use super::Worktrees;
use super::run::{Call, Error, Out, Result};
use tern_server_files::{links, node};

/// `WORKTREE_REMOVE_TIMEOUT_MS`.
const REMOVE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const OPERATION: &str = "GitVcsDriver.removeWorktree";

/// `isMissingWorktreeStderr`: Git no longer lists the worktree, or its folder is gone.
fn is_missing_worktree_stderr(stderr: &str) -> bool {
    let normalized = stderr.to_lowercase();
    normalized.contains("is not a working tree")
        || normalized.contains("cannot remove working tree")
}

/// Whether two paths are the same file (`dev` and `ino`).
#[cfg(unix)]
fn same_file(left: &Path, right: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(left), std::fs::metadata(right)) {
        (Ok(left), Ok(right)) => left.dev() == right.dev() && left.ino() == right.ino(),
        _ => false,
    }
}

/// Whether two paths are the same file: Windows has no inode in stable Rust,
/// so both resolve to the same full path, as the file system spells it.
#[cfg(windows)]
fn same_file(left: &Path, right: &Path) -> bool {
    match (
        tern_server_files::canonicalize(left),
        tern_server_files::canonicalize(right),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// `removeLeftoverLinks`: unlinks the links under `target` without following them and removes
/// the folders that leaves empty. `false` when anything else remains.
fn remove_leftover_links(target: &Path) -> io::Result<bool> {
    let metadata = std::fs::symlink_metadata(target)?;
    if metadata.file_type().is_symlink() {
        links::remove(target)?;
        return Ok(true);
    }
    if !metadata.is_dir() {
        return Ok(false);
    }
    let mut empty = true;
    for entry in std::fs::read_dir(target)? {
        if !remove_leftover_links(&entry?.path())? {
            empty = false;
        }
    }
    // Only an empty folder goes, so files written since the listing stay.
    Ok(empty && std::fs::remove_dir(target).is_ok())
}

/// Deletes a linked worktree's folder. A file held open can stop the delete partway, so `.git`
/// goes last and a retry still finds the worktree; it is put back if the folder stays.
fn delete_folder(worktree: &str, git_file: &str) -> std::result::Result<(), ()> {
    let contents = std::fs::read_to_string(git_file).map_err(drop)?;
    for entry in std::fs::read_dir(worktree).map_err(drop)? {
        let entry = entry.map_err(drop)?;
        if entry.file_name() == ".git" {
            continue;
        }
        let path = entry.path();
        // A link is unlinked, never followed.
        let removed = match entry.file_type() {
            Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(&path),
            Ok(kind) if kind.is_symlink() => links::remove(&path),
            _ => std::fs::remove_file(&path),
        };
        removed.map_err(drop)?;
    }
    std::fs::remove_file(git_file).map_err(drop)?;
    if std::fs::remove_dir_all(worktree).is_err() {
        let _ = std::fs::write(git_file, contents);
        return Err(());
    }
    Ok(())
}

/// Git's own refusal, worded the way it prints it.
fn refuse(cwd: &str, message: &str) -> Error {
    Error::git(
        OPERATION,
        "git worktree remove",
        cwd,
        &format!("fatal: {message}"),
        &[],
    )
}

impl Worktrees {
    /// Rolls back a task checkout and the branch this launch created. Missing targets are
    /// handled individually so an unrelated worktree's registration can never be pruned.
    pub(super) async fn remove_task_checkout(
        &self,
        cwd: &str,
        path: &str,
        branch: &str,
        created_branch_only: bool,
    ) -> Result<()> {
        let list = self
            .stdout(Call::new(
                "TaskFolders.remove.listWorktrees",
                cwd,
                &["worktree", "list", "--porcelain", "-z"],
            ))
            .await?;
        let listed_branch = format!("branch refs/heads/{branch}");
        if let Some(worktree) = list.split("\0\0").find(|entry| {
            entry
                .split('\0')
                .next()
                .and_then(|line| line.strip_prefix("worktree "))
                .map(Path::new)
                == Some(Path::new(path))
        }) {
            if !worktree.split('\0').any(|line| line == listed_branch) {
                return Err(refuse(cwd, "the task checkout's branch changed"));
            }
            let physical = tokio::fs::canonicalize(path)
                .await
                .map(tern_server_files::plain);
            match physical {
                Ok(physical)
                    if physical == Path::new(path)
                        && tokio::fs::symlink_metadata(physical.join(".git"))
                            .await
                            .is_ok_and(|metadata| metadata.is_file()) => {}
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && matches!(tokio::fs::symlink_metadata(path).await, Err(error) if error.kind() == io::ErrorKind::NotFound) =>
                    {}
                _ => return Err(refuse(cwd, "the task checkout's path changed")),
            }
            let (out, _) = self.remove_linked(cwd, path).await?;
            if out.exit_code != 0 {
                return Err(refuse(cwd, "git worktree remove failed"));
            }
        } else if !created_branch_only {
            // A checkout removed elsewhere no longer proves that this branch belongs to us.
            return Ok(());
        }
        self.delete_branch(cwd, branch, true).await
    }

    /// Removes the worktree at `path` of the repository at `cwd`, then its branch when given;
    /// a branch that cannot be deleted is only logged.
    pub async fn remove(&self, cwd: &str, path: &str, branch: Option<&str>) -> Result<()> {
        self.remove_worktree(cwd, path).await?;
        if let Some(branch) = branch
            && let Err(error) = self.delete_branch(cwd, branch, true).await
        {
            tracing::warn!(branch, error = %error.message, "the abandoned worktree's branch was not deleted");
        }
        Ok(())
    }

    /// `removeWorktree` with `force`. A worktree that is already gone is pruned instead.
    pub(super) async fn remove_worktree(&self, cwd: &str, path: &str) -> Result<()> {
        let target = node::resolve(&[cwd, path]).unwrap_or_else(|| path.to_owned());
        let (out, args) = self.remove_linked(cwd, &target).await?;
        if out.exit_code == 0 {
            if Path::new(&target).exists() {
                let leftover = target.clone();
                let removed = tokio::task::spawn_blocking(move || {
                    remove_leftover_links(Path::new(&leftover))
                })
                .await
                .unwrap_or_else(|error| Err(io::Error::other(error)));
                match removed {
                    Ok(true) => {}
                    Ok(false) => tracing::warn!(
                        path = target,
                        "GitVcsDriver.removeWorktree: kept files written after git removed the worktree"
                    ),
                    Err(error) => tracing::warn!(
                        path = target,
                        %error,
                        "GitVcsDriver.removeWorktree: failed to delete leftover links"
                    ),
                }
            }
            return Ok(());
        }
        // Threads share paths and Git outside tern can remove worktrees.
        if is_missing_worktree_stderr(&out.stderr) && !Path::new(&target).exists() {
            self.git(
                Call::new("GitVcsDriver.pruneWorktrees", cwd, &["worktree", "prune"])
                    .timeout(Duration::from_secs(15))
                    .fallback("git worktree prune failed"),
            )
            .await?;
            return Ok(());
        }
        tracing::warn!(
            "GitVcsDriver.removeWorktree: git worktree remove exited with code {} for {path} (stderr length {}).",
            out.exit_code,
            out.stderr.encode_utf16().count()
        );
        Err(Error::git(
            OPERATION,
            "git",
            cwd,
            "git worktree remove failed",
            &[
                ("argumentCount", json!(args)),
                ("exitCode", json!(out.exit_code)),
                ("stdoutLength", json!(out.stdout.encode_utf16().count())),
                ("stderrLength", json!(out.stderr.encode_utf16().count())),
            ],
        ))
    }

    /// `git worktree remove --force` as `removeLinkedWorktree` runs it: for a linked worktree of
    /// this repository the folder is deleted here, `.git` last, and Git then drops only the
    /// metadata. Answers Git's exit and its argument count.
    async fn remove_linked(&self, cwd: &str, target: &str) -> Result<(Out, usize)> {
        let run = |cwd: &str, args: Vec<String>| {
            let count = args.len();
            let cwd = cwd.to_owned();
            async move {
                self.git(
                    Call::new(OPERATION, &cwd, &args)
                        .lenient()
                        .timeout(REMOVE_TIMEOUT),
                )
                .await
                .map(|out| (out, count))
            }
        };
        // Deleting through a symlink would only unlink the alias.
        let worktree = tern_server_files::canonicalize(target)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| target.to_owned());
        let git_file = node::join(&[&worktree, ".git"]);
        let linked = std::fs::metadata(&git_file).is_ok_and(|metadata| metadata.is_file());
        if !linked {
            let args = [
                "-c",
                "status.showUntrackedFiles=normal",
                "worktree",
                "remove",
                "--force",
                "--",
                &worktree,
            ];
            return run(cwd, args.map(str::to_owned).to_vec()).await;
        }

        let not_a_worktree = || refuse(cwd, &format!("'{worktree}' is not a working tree"));
        let output = |cwd: String, args: [&'static str; 2]| async move {
            self.stdout(
                Call::new(OPERATION, &cwd, &args)
                    .max_output(64 * 1024 * 1024)
                    .timeout(REMOVE_TIMEOUT),
            )
            .await
            .map(|stdout| stdout.strip_suffix('\n').unwrap_or(&stdout).to_owned())
        };
        let admin_dir = output(worktree.clone(), ["rev-parse", "--absolute-git-dir"])
            .await
            .map_err(|_| not_a_worktree())?;
        let admin_dir = node::resolve(&[&worktree, &admin_dir]).unwrap_or(admin_dir);
        let common_dir = output(cwd.to_owned(), ["rev-parse", "--git-common-dir"]).await?;
        let common_dir = node::resolve(&[cwd, &common_dir]).unwrap_or(common_dir);
        // Its `gitdir` must point back here, and it must sit under the common `worktrees/`.
        let points_back = std::fs::read_to_string(node::join(&[&admin_dir, "gitdir"]))
            .ok()
            .and_then(|gitdir| node::resolve(&[&admin_dir, gitdir.trim()]))
            .is_some_and(|backlink| {
                node::basename(&backlink) == ".git"
                    && same_file(Path::new(&node::dirname(&backlink)), Path::new(&worktree))
            });
        let registered = same_file(
            Path::new(&node::dirname(&admin_dir)),
            Path::new(&node::join(&[&common_dir, "worktrees"])),
        );
        if !points_back || !registered {
            return Err(not_a_worktree());
        }
        // Git counts the lock file's existence; one `--force` never removes a locked worktree.
        let lock_file = node::join(&[&admin_dir, "locked"]);
        match std::fs::metadata(&lock_file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => {
                return Err(refuse(
                    cwd,
                    &format!("cannot inspect the lock of '{worktree}'"),
                ));
            }
            Ok(_) => {
                let reason = std::fs::read_to_string(&lock_file).unwrap_or_default();
                let reason = reason.trim();
                let message = match reason.is_empty() {
                    true => "cannot remove a locked working tree;\nuse 'remove -f -f' to override or unlock first".to_owned(),
                    false => format!(
                        "cannot remove a locked working tree, lock reason: {reason}\nuse 'remove -f -f' to override or unlock first"
                    ),
                };
                return Err(refuse(cwd, &message));
            }
        }

        let (folder, file) = (worktree.clone(), git_file.clone());
        let deleted = tokio::task::spawn_blocking(move || delete_folder(&folder, &file))
            .await
            .unwrap_or(Err(()));
        if deleted.is_err() {
            return Err(refuse(cwd, &format!("failed to delete '{worktree}'")));
        }
        // The folder is gone, so Git only drops the metadata. The common folder is named, since
        // `safe.bareRepository=explicit` refuses to discover it.
        let args = vec![
            format!("--git-dir={common_dir}"),
            "worktree".to_owned(),
            "remove".to_owned(),
            "--force".to_owned(),
            "--".to_owned(),
            worktree.clone(),
        ];
        run(&common_dir, args).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_worktree_reads_as_already_gone() {
        assert!(is_missing_worktree_stderr(
            "fatal: '/x' is not a working tree\n"
        ));
        assert!(is_missing_worktree_stderr(
            "error: Cannot remove working tree\n"
        ));
        assert!(!is_missing_worktree_stderr("fatal: something else\n"));
    }
}
