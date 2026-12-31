//! Which repository a folder is in, and whether the folder a project is pointed at is of the
//! repository the project had. The old folder is usually gone by then, so what the server kept of
//! the project says which one that was.

use std::path::{Path, PathBuf};
use std::time::Duration;

use tern_server_files::git;

use super::moves::former_real_path;

const PATIENCE: Duration = Duration::from_secs(10);

/// What Git says in `folder`: its answer, or `None` when it failed or could not run.
pub(super) fn ask(folder: &Path, args: &[&str]) -> Option<String> {
    let output = run(folder, args)?;
    (output.exit_code == 0).then_some(output.stdout)
}

pub(super) fn run(folder: &Path, args: &[&str]) -> Option<git::Output> {
    git::run(git::Run {
        args,
        cwd: folder.to_str()?,
        stdin: None,
        timeout: PATIENCE,
        max_output_bytes: 1024 * 1024,
        allow_non_zero_exit: true,
        env: &[],
    })
}

/// A folder's checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    /// Its top folder.
    pub top: PathBuf,
    /// The Git folder all worktrees of the repository share.
    pub common: PathBuf,
    /// Whether it is a worktree made beside the repository's own checkout.
    pub is_linked: bool,
}

/// The checkout `folder` is in, or `None` outside one. Links are followed.
pub fn checkout(folder: &Path) -> Option<Checkout> {
    let answer = ask(
        folder,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "--git-dir",
        ],
    )?;
    let mut paths = answer
        .lines()
        .map(|line| tern_server_files::canonicalize(line).unwrap_or_else(|_| line.into()));
    let (top, common, own) = (paths.next()?, paths.next()?, paths.next()?);
    Some(Checkout {
        top,
        is_linked: own != common,
        common,
    })
}

/// What the server knew of the repository of a project's old folder.
#[derive(Debug, Default)]
pub struct Known {
    /// The checkpoints of the project's own folder, as refs, which move with the repository.
    pub refs: Vec<String>,
    /// The worktrees of its threads, which the repository lists.
    pub worktrees: Vec<PathBuf>,
    /// Its key as a hosted repository, such as `github.com/o/r`.
    pub key: Option<String>,
}

/// Whether the folder a project is pointed at is of the project's repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// It is, or nothing says that the project was in one.
    Same,
    /// It is of another repository, or of none.
    Other { is_repository: bool },
}

/// Whether `new`, with its hosted `new_key`, is of the repository `old` was in as `known` says.
pub fn fit(
    old: &Path,
    known: &Known,
    new: &Path,
    new_checkout: Option<&Checkout>,
    new_key: impl FnOnce() -> Option<String>,
) -> Fit {
    let old_checkout = old.is_dir().then(|| checkout(old)).flatten();
    // A worktree of a repository inside a plain project folder says nothing of the folder's own.
    let is_of_old = |worktree: &PathBuf| {
        let named = super::worktrees::git_folder(worktree);
        // `<checkout>/.git/worktrees/<name>`.
        let checkout = named.as_deref().and_then(|named| named.ancestors().nth(3));
        checkout.is_some_and(|checkout| {
            old.starts_with(checkout) || former_real_path(old).starts_with(checkout)
        })
    };
    let was_repository = old_checkout.is_some()
        || !known.refs.is_empty()
        || known.key.is_some()
        || known.worktrees.iter().any(is_of_old);
    if !was_repository {
        return Fit::Same;
    }
    let Some(checkout) = new_checkout else {
        return Fit::Other {
            is_repository: false,
        };
    };
    let is_same = old_checkout.is_some_and(|there| {
        there.common == checkout.common || shares_history(old, new) || shares_history(new, old)
    }) || has_refs(new, &known.refs)
        || lists(checkout, &known.worktrees)
        || known.key.is_some() && new_key() == known.key;
    if is_same {
        Fit::Same
    } else {
        Fit::Other {
            is_repository: true,
        }
    }
}

/// Whether the repository of `folder` has the commit checked out in `other`.
fn shares_history(folder: &Path, other: &Path) -> bool {
    let Some(head) = ask(other, &["rev-parse", "--verify", "--quiet", "HEAD"]) else {
        return false;
    };
    let commit = format!("{}^{{commit}}", head.trim());
    ask(folder, &["cat-file", "-e", &commit]).is_some()
}

fn has_refs(folder: &Path, refs: &[String]) -> bool {
    if refs.is_empty() {
        return false;
    }
    let mut args = vec!["for-each-ref", "--count=1", "--format=%(refname)"];
    args.extend(refs.iter().map(String::as_str));
    ask(folder, &args).is_some_and(|found| !found.trim().is_empty())
}

/// Whether the repository's list of worktrees has one of `worktrees`.
fn lists(checkout: &Checkout, worktrees: &[PathBuf]) -> bool {
    let Ok(entries) = std::fs::read_dir(checkout.common.join("worktrees")) else {
        return false;
    };
    let real = |path: &Path| tern_server_files::canonicalize(path).ok();
    let known: Vec<PathBuf> = worktrees.iter().filter_map(|path| real(path)).collect();
    entries.flatten().any(|entry| {
        // The path of the worktree's `.git` file.
        let listed = std::fs::read_to_string(entry.path().join("gitdir")).unwrap_or_default();
        let listed = entry.path().join(listed.trim());
        let worktree = listed.parent().and_then(real);
        worktree.is_some_and(|worktree| known.contains(&worktree))
    })
}
