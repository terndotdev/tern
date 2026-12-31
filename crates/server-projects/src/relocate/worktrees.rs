//! The worktrees of a repository that moved. Each names the repository by its full path in its
//! `.git` file, so Git finds none of them until `git worktree repair` writes the new one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use tern_protocol::project::BrokenWorktree;
use tern_server_files::git;

use super::moves::Moves;
use super::repository;

/// The folder in the repository's `.git/worktrees` that the worktree at `path` names, whether it
/// is there or not. `None` when nothing is at `path`, or it is no worktree beside a checkout.
pub fn git_folder(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path.join(".git")).ok()?;
    let named = text.strip_prefix("gitdir:")?.trim();
    let folder = tern_server_paths::lexical(&path.join(named));
    let is_worktree = folder.parent()?.file_name()? == "worktrees";
    is_worktree.then_some(folder)
}

/// Has the moved repositories find those of `worktrees` that lost theirs, and gives the ones that
/// still have none. One whose folder is gone was gone before, so it is left out.
pub fn repair(worktrees: &[PathBuf], moves: &Moves) -> Vec<BrokenWorktree> {
    let mut lost: BTreeMap<PathBuf, Vec<&Path>> = BTreeMap::new();
    let mut broken = Vec::new();
    for worktree in worktrees {
        let Some(named) = git_folder(worktree) else {
            continue;
        };
        // `<repository>/worktrees/<name>`.
        let moved = moves.to(&named);
        match moved
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::parent)
        {
            Some(repository) => lost
                .entry(repository.to_owned())
                .or_default()
                .push(worktree),
            None if named.exists() => {}
            None => broken.push(BrokenWorktree {
                path: worktree.display().to_string(),
                reason: Some(format!("{} does not exist.", named.display())),
            }),
        }
    }
    for (repository, worktrees) in lost {
        broken.extend(repair_in(&repository, &worktrees));
    }
    broken
}

/// Tells the repository of the worktree at `path`, which moved itself, where it is now. Git would
/// take it for gone and forget it one day. Gives it when Git could not.
pub fn repair_itself(path: &Path) -> Option<BrokenWorktree> {
    let repaired = repository::run(path, &["worktree", "repair"]);
    match repaired {
        Some(output) if output.exit_code == 0 => None,
        failed => Some(BrokenWorktree {
            path: path.display().to_string(),
            reason: failed.as_ref().and_then(first_line),
        }),
    }
}

/// What Git said first.
fn first_line(output: &git::Output) -> Option<String> {
    let mut lines = output.stderr.lines().map(str::trim);
    lines.find(|line| !line.is_empty()).map(str::to_owned)
}

/// `git worktree repair` in the `repository`, a common Git folder, which also takes in worktrees
/// that moved with it. Gives those Git still cannot use, with what it said.
fn repair_in(repository: &Path, worktrees: &[&Path]) -> Vec<BrokenWorktree> {
    let folder = repository.parent().unwrap_or(repository);
    let git_dir = format!("--git-dir={}", repository.display());
    let paths: Vec<String> = worktrees
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    let mut args = vec![git_dir.as_str(), "worktree", "repair"];
    args.extend(paths.iter().map(String::as_str));
    let repaired = repository::run(folder, &args);
    let common = tern_server_files::canonicalize(repository).ok();
    worktrees
        .iter()
        .zip(paths)
        .filter(|(worktree, _)| {
            let found = repository::checkout(worktree).map(|checkout| checkout.common);
            found.is_none() || found != common
        })
        .map(|(worktree, path)| BrokenWorktree {
            path,
            reason: match &repaired {
                Some(output) if output.exit_code != 0 => first_line(output),
                _ => repository::run(worktree, &["rev-parse", "--git-dir"])
                    .as_ref()
                    .and_then(first_line),
            },
        })
        .collect()
}
