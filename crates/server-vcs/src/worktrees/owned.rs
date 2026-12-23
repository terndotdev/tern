//! Worktrees someone answers for: a workflow run's, which its steps share and which stay until a
//! person removes them.
//!
//! - The owner keeps a record of each ([`Owned`]), and the branch says whose it is in the
//!   repository's config (`branch.<name>.tern-owner`), which Git moves along when the branch is
//!   renamed and drops when it is deleted. A worktree is the owner's only while the two agree
//!   ([`Worktrees::check_owned`]).
//! - Making one never undoes. What a creation left when it failed or was cut short stays, and the
//!   next try goes on from it, unless files are missing or out of place ([`Made::Partial`]).
//! - Removing one never forces. Changes, commits that are nowhere else and anything unclear keep
//!   it ([`Kept`]), and Git itself has the last word.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::check::revision;
use super::create::{Start, prefixed_branch};
use super::run::{Call, Error, NO_TIMEOUT, Result};
use super::{Project, Worktrees};
use crate::git::trim;

const OPERATION: &str = "OwnedWorktrees";
/// Reading every file of a large worktree takes a while.
const STATUS_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// A worktree as its owner recorded it.
#[derive(Clone, Copy, Debug)]
pub struct Owned<'a> {
    /// Says whose it is, on one line that no other worktree has.
    pub owner: &'a str,
    /// The common Git folder of the repository it was made in ([`Revision::repository`]).
    pub repository: &'a str,
    pub path: &'a str,
    pub branch: &'a str,
    /// The ref it was started from, which the branch records as its base.
    pub base_ref: &'a str,
    /// The commit that ref named then.
    pub base_commit: &'a str,
}

/// A commit of a project's repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    /// The repository's common Git folder, which all its worktrees share.
    pub repository: String,
    /// What named the commit.
    pub reference: String,
    pub commit: String,
}

/// What making a worktree came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Made {
    /// It is whole, at this path with its links followed.
    Whole(String),
    /// An earlier try left something else in its place, such as half its files. That stays as it
    /// is, so the worktree has to be made under another branch.
    Partial,
}

/// Why a worktree cannot be told to be its owner's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unclear {
    /// The project is no longer in the repository the worktree was made in.
    Repository,
    /// Its folder is gone.
    Gone,
    /// Its folder is no longer the worktree that was made there.
    Replaced,
    /// It has another branch checked out, or none, as during a rebase.
    OtherBranch(Option<String>),
    /// Its branch does not say it is the owner's, as one deleted and made again does not.
    Unmarked,
}

/// Why a worktree was not removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Unclear(Unclear),
    /// How many files have changes that no commit holds.
    Changes(usize),
    /// How many of its commits no remote has, or nothing but its branch.
    Unpublished(u64),
    /// Another worktree of the repository is inside its folder, at this path.
    Holds(String),
    /// Git refused, and why.
    Refused(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Removal {
    Removed {
        /// The branch when Git kept it, not seeing it merged.
        branch: Option<String>,
    },
    Kept(Kept),
}

/// A worktree as `git worktree list` gives it.
#[derive(Debug, Default, PartialEq)]
struct Listed {
    path: PathBuf,
    /// `None` when it has none checked out.
    branch: Option<String>,
    /// The repository's own checkout, which is no linked worktree.
    main: bool,
    locked: bool,
}

/// The worktrees `git worktree list --porcelain -z` printed, the repository's own first.
fn listed(stdout: &str) -> Vec<Listed> {
    let mut all: Vec<Listed> = Vec::new();
    for line in stdout.split('\0') {
        if let Some(path) = line.strip_prefix("worktree ") {
            all.push(Listed {
                path: path.into(),
                main: all.is_empty(),
                ..Listed::default()
            });
        } else if let Some(worktree) = all.last_mut() {
            if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                worktree.branch = Some(branch.to_owned());
            } else if line == "locked" || line.starts_with("locked ") {
                worktree.locked = true;
            }
        }
    }
    all
}

/// `path` with the links in what there is of it followed, as Git writes the path of a worktree.
fn real(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let (Ok(real), Ok(rest)) = (
            tern_server_files::canonicalize(ancestor),
            path.strip_prefix(ancestor),
        ) {
            return if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(rest)
            };
        }
    }
    path.to_owned()
}

/// Whether nothing is at `path`, not even a link that leads nowhere. What cannot be looked at is
/// something.
fn nothing_at(path: &str) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

/// The config key under which a branch says whose it is.
fn owner_key(branch: &str) -> String {
    format!("branch.{branch}.tern-owner")
}

/// Git's first line on why it did not do something.
fn refusal(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("it did not say why");
    line.strip_prefix("fatal: ")
        .or_else(|| line.strip_prefix("error: "))
        .unwrap_or(line)
        .trim_end_matches([';', '.'])
        .to_owned()
}

impl Worktrees {
    /// The commit `reference` names in the project's repository now, or the one checked out in
    /// the project when it names none. Nothing is fetched, and no other commit stands in for one
    /// that is missing.
    pub async fn revision(
        &self,
        project: &Project<'_>,
        reference: Option<&str>,
    ) -> Result<Revision> {
        let cwd = project.workspace_root;
        let Some(repository) = self.repository_of(cwd).await? else {
            return Err(Error::launch(
                "ThreadLaunchNotRepositoryError",
                project,
                &[],
            ));
        };
        let reference = match reference {
            Some(reference) => reference.to_owned(),
            None => self
                .checked_out_branch(cwd)
                .await?
                .unwrap_or_else(|| "HEAD".to_owned()),
        };
        let commit = format!("{}^{{commit}}", revision(&reference));
        let out = self
            .git(
                Call::new(
                    OPERATION,
                    cwd,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        "--end-of-options",
                        &commit,
                    ],
                )
                .lenient(),
            )
            .await?;
        if out.exit_code != 0 {
            return Err(Error::base_ref(project, &reference));
        }
        Ok(Revision {
            repository,
            commit: trim(&out.stdout).to_owned(),
            reference,
        })
    }

    /// A branch named for `name` and a folder for its worktree, both free, as the settings name
    /// branches and place worktrees.
    pub async fn free_place(
        &self,
        project: &Project<'_>,
        name: &str,
        settings: &Value,
    ) -> Result<(String, String)> {
        const TRIES: usize = 100;
        let cwd = project.workspace_root;
        let mut named = prefixed_branch(settings, project.id, name);
        if self.has_parent(cwd, &named).await? {
            named = named.replace('/', "-");
        }
        for attempt in 1..=TRIES {
            let branch = match attempt {
                1 => named.clone(),
                _ => format!("{named}-{attempt}"),
            };
            if self.branch_exists(cwd, &branch).await? {
                continue;
            }
            let path = self
                .worktree_path(cwd, &branch, settings["worktreesDirectory"].as_str())
                .await?;
            return Ok((branch, path));
        }
        Err(Error::git(
            OPERATION,
            "git branch",
            cwd,
            &format!("The branch names {named} to {named}-{TRIES} are all taken."),
            &[],
        ))
    }

    /// Makes the worktree `owned` describes, from its base commit on a new branch marked as its
    /// owner's, or goes on with what an earlier try left of it. The project's own checkout is not
    /// touched, whatever changes it has.
    pub async fn make_owned(
        &self,
        project: &Project<'_>,
        owned: &Owned<'_>,
        settings: &Value,
    ) -> Result<Made> {
        let (cwd, branch) = (project.workspace_root, owned.branch);
        self.refuse_untracked_folder(cwd).await?;
        // Read before anything is made, so a missing pattern file leaves nothing behind.
        let checkout = self
            .read_checkout(
                cwd,
                &Start {
                    start_ref: owned.base_commit.to_owned(),
                    base_ref_name: owned.base_ref.to_owned(),
                },
            )
            .await?;

        let tip = self.tip(cwd, branch).await?;
        let marked = self.is_marked(cwd, branch, owned.owner).await?;
        if tip
            .as_ref()
            .is_some_and(|tip| !marked || tip != owned.base_commit)
        {
            return Ok(Made::Partial);
        }
        match self.find(cwd, owned.path).await? {
            Some(found) => {
                let whole = found.branch.as_deref() == Some(branch)
                    && !found.locked
                    && self.is_worktree(owned, branch).await?
                    && self.changes(owned.path).await? == 0;
                if !whole {
                    return Ok(Made::Partial);
                }
            }
            None if !nothing_at(owned.path) => return Ok(Made::Partial),
            None => {
                if tip.is_none() {
                    self.create_owned_branch(cwd, owned).await?;
                }
                self.check_out(cwd, owned.path, branch, &checkout, NO_TIMEOUT, false)
                    .await?;
            }
        }
        self.complete_files(project.id, owned.path, settings, NO_TIMEOUT)
            .await;
        self.record_base(cwd, branch, &checkout).await;
        let path = tern_server_files::canonicalize(owned.path)
            .map_err(|error| {
                Error::git(
                    OPERATION,
                    "git worktree add",
                    cwd,
                    &format!("The new worktree cannot be read: {error}."),
                    &[],
                )
            })?
            .display()
            .to_string();
        Ok(Made::Whole(path))
    }

    /// The branch says whose it is before it exists, so one that a stopped server left is known.
    async fn create_owned_branch(&self, cwd: &str, owned: &Owned<'_>) -> Result<()> {
        let key = owner_key(owned.branch);
        self.write_config(cwd, &key, owned.owner).await?;
        let created = self
            .create_branch_at(cwd, owned.branch, owned.base_commit)
            .await;
        if created.is_err() {
            // Whoever made a branch of that name meanwhile keeps it as their own.
            let unmarked = self
                .retry_while_config_locked(cwd, || {
                    Call::new(OPERATION, cwd, &["config", "--local", "--unset", &key])
                })
                .await;
            if let Err(error) = unmarked {
                tracing::warn!(error = %error.message, branch = owned.branch, "a branch that was not made still names an owner");
            }
        }
        created
    }

    /// Checks that the worktree is still its owner's, and answers the branch it has: the recorded
    /// one, or the name that branch was given since.
    pub async fn check_owned(
        &self,
        project: &Project<'_>,
        owned: &Owned<'_>,
    ) -> Result<std::result::Result<String, Unclear>> {
        let cwd = project.workspace_root;
        if self.repository_of(cwd).await?.as_deref() != Some(owned.repository) {
            return Ok(Err(Unclear::Repository));
        }
        if nothing_at(owned.path) {
            return Ok(Err(Unclear::Gone));
        }
        let Some(found) = self
            .find(cwd, owned.path)
            .await?
            .filter(|found| !found.main)
        else {
            return Ok(Err(Unclear::Replaced));
        };
        let Some(branch) = found.branch else {
            return Ok(Err(Unclear::OtherBranch(None)));
        };
        if !self.is_worktree(owned, &branch).await? {
            return Ok(Err(Unclear::Replaced));
        }
        let marked = self.is_marked(cwd, &branch, owned.owner).await?;
        if branch == owned.branch {
            return Ok(if marked {
                Ok(branch)
            } else {
                Err(Unclear::Unmarked)
            });
        }
        // A copy of the branch says the same as the branch, which is still there then.
        let renamed = marked && !self.branch_exists(cwd, owned.branch).await?;
        Ok(if renamed {
            Ok(branch)
        } else {
            Err(Unclear::OtherBranch(Some(branch)))
        })
    }

    /// Removes the worktree and its branch when nothing in them can be lost: it is still its
    /// owner's, every file is committed, and a remote has every commit made there. Otherwise all
    /// of it stays. One whose folder is already gone leaves what Git still keeps of it.
    pub async fn remove_owned(&self, project: &Project<'_>, owned: &Owned<'_>) -> Result<Removal> {
        let kept = |why| Ok(Removal::Kept(why));
        let cwd = project.workspace_root;
        let (branch, worktree) = match self.check_owned(project, owned).await? {
            Ok(branch) => {
                let changes = self.changes(owned.path).await?;
                if changes > 0 {
                    return kept(Kept::Changes(changes));
                }
                if let Some(inside) = self.inside(cwd, owned.path).await? {
                    return kept(Kept::Holds(inside));
                }
                (Some(branch), true)
            }
            Err(Unclear::Gone) => {
                let branch = match self.branch_exists(cwd, owned.branch).await? {
                    true if !self.is_marked(cwd, owned.branch, owned.owner).await? => {
                        return kept(Kept::Unclear(Unclear::Unmarked));
                    }
                    exists => exists.then(|| owned.branch.to_owned()),
                };
                let found = self.find(cwd, owned.path).await?;
                if let Some(found) = &found
                    && found.branch.as_deref() != Some(owned.branch)
                {
                    let other = Unclear::OtherBranch(found.branch.clone());
                    return kept(Kept::Unclear(other));
                }
                (branch, found.is_some())
            }
            Err(unclear) => return kept(Kept::Unclear(unclear)),
        };
        if let Some(branch) = &branch {
            let unpublished = self.unpublished(cwd, branch, owned.base_commit).await?;
            if unpublished > 0 {
                return kept(Kept::Unpublished(unpublished));
            }
        }
        if worktree {
            // Without `--force`, Git looks for changes again as it removes. It would pass over new
            // files where the user's config hides them.
            let args = [
                "-c",
                "status.showUntrackedFiles=normal",
                "worktree",
                "remove",
                "--",
                owned.path,
            ];
            let out = self
                .git(
                    Call::new(OPERATION, cwd, &args)
                        .lenient()
                        .timeout(STATUS_TIMEOUT),
                )
                .await?;
            if out.exit_code != 0 {
                return kept(Kept::Refused(refusal(&out.stderr)));
            }
        }
        let Some(branch) = branch else {
            return Ok(Removal::Removed { branch: None });
        };
        // Git goes by the branch's upstream, or by what the project has checked out without one.
        let deleted = self.delete_branch(cwd, &branch, false).await;
        if let Err(error) = &deleted {
            tracing::info!(error = %error.message, branch, "the branch of a removed worktree stays");
        }
        Ok(Removal::Removed {
            branch: deleted.is_err().then_some(branch),
        })
    }

    /// The common Git folder of the repository whose work tree `cwd` is in.
    async fn repository_of(&self, cwd: &str) -> Result<Option<String>> {
        match self.repository_root(cwd).await? {
            Some(_) => self.common_dir(cwd).await,
            None => Ok(None),
        }
    }

    /// The repository's worktrees, its own checkout first.
    async fn listed(&self, cwd: &str) -> Result<Vec<Listed>> {
        let stdout = self
            .stdout(
                Call::new(OPERATION, cwd, &["worktree", "list", "--porcelain", "-z"])
                    .max_output(16 * 1024 * 1024),
            )
            .await?;
        Ok(listed(&stdout))
    }

    /// The worktree registered at `path`.
    async fn find(&self, cwd: &str, path: &str) -> Result<Option<Listed>> {
        let wanted = real(Path::new(path));
        let mut listed = self.listed(cwd).await?.into_iter();
        Ok(listed.find(|found| real(&found.path) == wanted))
    }

    /// A worktree in the folder of the one at `path`, as an agent that worked there may have
    /// made. Git does not look for one, and would delete it where the repository ignores it.
    async fn inside(&self, cwd: &str, path: &str) -> Result<Option<String>> {
        let folder = real(Path::new(path));
        Ok(self
            .listed(cwd)
            .await?
            .into_iter()
            .map(|found| real(&found.path))
            .find(|found| *found != folder && found.starts_with(&folder) && found.exists())
            .map(|found| found.display().to_string()))
    }

    /// Whether the folder itself, and no link to another, is a linked worktree of the recorded
    /// repository with `branch` checked out.
    async fn is_worktree(&self, owned: &Owned<'_>, branch: &str) -> Result<bool> {
        let folder = Path::new(owned.path);
        let linked = std::fs::symlink_metadata(folder).is_ok_and(|metadata| metadata.is_dir())
            && std::fs::symlink_metadata(folder.join(".git"))
                .is_ok_and(|metadata| metadata.is_file());
        Ok(linked
            && self.common_dir(owned.path).await?.as_deref() == Some(owned.repository)
            && self.checked_out_branch(owned.path).await?.as_deref() == Some(branch))
    }

    async fn is_marked(&self, cwd: &str, branch: &str, owner: &str) -> Result<bool> {
        let out = self
            .git(
                Call::new(
                    OPERATION,
                    cwd,
                    &["config", "--local", "--get", &owner_key(branch)],
                )
                .lenient(),
            )
            .await?;
        match out.exit_code {
            0 => Ok(trim(&out.stdout) == owner),
            // The key is not set.
            1 => Ok(false),
            _ => Err(Error::git(
                OPERATION,
                "git config",
                cwd,
                "The repository's config cannot be read, so tern cannot tell whose the branch is.",
                &[],
            )),
        }
    }

    /// The commit `branch` is at, or `None` when there is no such branch.
    async fn tip(&self, cwd: &str, branch: &str) -> Result<Option<String>> {
        if !self.branch_exists(cwd, branch).await? {
            return Ok(None);
        }
        let reference = format!("refs/heads/{branch}");
        let stdout = self
            .stdout(Call::new(
                OPERATION,
                cwd,
                &["rev-parse", "--verify", &reference],
            ))
            .await?;
        Ok(Some(trim(&stdout).to_owned()))
    }

    /// How many files of the worktree at `path` differ from its commit, new ones included unless
    /// Git ignores them, and submodules with changes of their own.
    async fn changes(&self, path: &str) -> Result<usize> {
        let stdout = self
            .stdout(
                Call::new(
                    OPERATION,
                    path,
                    &[
                        "status",
                        "--porcelain",
                        "-z",
                        "--no-renames",
                        "--untracked-files=normal",
                        "--ignore-submodules=none",
                    ],
                )
                .max_output(16 * 1024 * 1024)
                .timeout(STATUS_TIMEOUT),
            )
            .await?;
        Ok(stdout.split('\0').filter(|entry| !entry.is_empty()).count())
    }

    /// How many of `branch`'s commits would be lost or left unpublished without it: those made
    /// since `base_commit` that no remote has, or, once its base was rewritten elsewhere, those
    /// that no remote, other branch or tag has.
    async fn unpublished(&self, cwd: &str, branch: &str, base_commit: &str) -> Result<u64> {
        let tip = format!("refs/heads/{branch}");
        let exclude = format!("--exclude={branch}");
        let made = self
            .count(cwd, &[&tip, "--not", base_commit, "--remotes"])
            .await?;
        let held = [&tip, "--not", "--remotes", &exclude, "--branches", "--tags"];
        Ok(made.max(self.count(cwd, &held).await?))
    }

    async fn count(&self, cwd: &str, revisions: &[&str]) -> Result<u64> {
        let args = [&["rev-list", "--count"], revisions].concat();
        let stdout = self
            .stdout(Call::new(OPERATION, cwd, &args).timeout(STATUS_TIMEOUT))
            .await?;
        trim(&stdout).parse().map_err(|_| {
            Error::git(
                OPERATION,
                "git rev-list",
                cwd,
                "Git did not say how many commits there are.",
                &[],
            )
        })
    }
}

#[cfg(test)]
mod tests;
