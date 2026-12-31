//! Copies a worktree another base dir made into this base's worktrees folder, for a thread
//! copied with a database from that base (T3 Code's `~/.t3/worktrees`).
//!
//! The old worktree and everything under the other base are only read: no Git command runs in
//! them, so not even an index refresh writes there. The copy becomes a worktree of the same
//! repository on the same branch, registered by `git worktree add --force --no-checkout` beside
//! the old one, which stays registered and keeps working for the base that made it. The old
//! worktree's files, staged changes (its index), sparse patterns, per-worktree config, reflog,
//! per-worktree refs and submodules come along. The links Git keeps between a worktree and its
//! record are then written for the copy's final folder.
//!
//! A worktree whose repository cannot take the copy (the record is gone, or the repository is
//! itself under the other base) is copied without its link to that record, since a copy that
//! shared the old record would share the old worktree's index and write into it.
//!
//! The copy is made in a hidden folder beside its destination and renamed into place only when
//! it is complete, with a note beside it that names the old folder, so a start a crash cut
//! short finds a finished copy again rather than making a second one.

use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use tern_server_files::git as files_git;
use tern_server_files::tree;

/// What a worktree's record keeps that belongs to the worktree rather than to the repository,
/// carried to the copy's record.
const CARRIED: &[&str] = &[
    "index",
    "config.worktree",
    "info",
    "logs",
    "refs",
    "modules",
];

/// How long one Git command of the copy may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

/// What a copied folder's destination holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copied {
    /// A worktree of the old one's repository, on its branch or commit, with its files and
    /// staged changes.
    Registered,
    /// The folder as it was: a repository of its own, or no Git folder at all.
    AsIs,
    /// The files, without the link to a repository that cannot take the copy: why.
    Unlinked(String),
    /// A copy an earlier start finished.
    Kept,
    /// The old folder is gone, so nothing is made.
    Missing,
}

/// The old worktree's record in its repository.
struct Record {
    /// `<common dir>/worktrees/<name>`, as the old `.git` file names it.
    admin: PathBuf,
    common: PathBuf,
    /// What `git worktree add` checks out: `<branch>` or `--detach <commit>`.
    checkout: Vec<String>,
}

/// Copies the folder `source` to `wanted`, or to `wanted` with a numbered suffix while another
/// folder is in the way, and answers where it went. Nothing under `legacy_root` is written.
pub fn copy(source: &Path, wanted: &Path, legacy_root: &Path) -> io::Result<(PathBuf, Copied)> {
    let parent = wanted
        .parent()
        .ok_or_else(|| invalid(format!("{} has no parent folder", wanted.display())))?;
    if is_within(parent, legacy_root) {
        return Err(invalid(format!(
            "{} is under {}, which is only read",
            wanted.display(),
            legacy_root.display()
        )));
    }
    let name = wanted
        .file_name()
        .ok_or_else(|| invalid(format!("{} names no folder", wanted.display())))?
        .to_string_lossy()
        .into_owned();
    let mut destination = wanted.to_owned();
    let mut suffix = 2;
    while std::fs::symlink_metadata(&destination).is_ok() {
        if note_names(&destination, source) {
            return Ok((destination, Copied::Kept));
        }
        destination = parent.join(format!("{name}-{suffix}"));
        suffix += 1;
    }
    let is_folder = std::fs::symlink_metadata(source).is_ok_and(|metadata| metadata.is_dir());
    if !is_folder {
        return Ok((destination, Copied::Missing));
    }
    std::fs::create_dir_all(parent)?;
    let destination_name = destination
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    // The copy is made under the same name, so Git names its record after it.
    let holder = parent.join(format!(".{destination_name}.tern-copy"));
    clear_partial(&holder, &destination)?;
    std::fs::create_dir(&holder)?;
    let staging = holder.join(&destination_name);
    let outcome = build(source, &staging, &destination, legacy_root).and_then(|copied| {
        tree::write_whole(&note(&destination), &source.to_string_lossy())?;
        std::fs::rename(&staging, &destination)?;
        Ok(copied)
    });
    match outcome {
        Ok(copied) => {
            let _ = std::fs::remove_dir(&holder);
            if copied == Copied::Registered {
                refresh_index(&destination);
            }
            Ok((destination, copied))
        }
        Err(error) => {
            if let Err(cleanup) = clear_partial(&holder, &destination) {
                tracing::warn!(
                    folder = %holder.display(),
                    error = %cleanup,
                    "a partial worktree copy was left behind"
                );
            }
            let _ = std::fs::remove_file(note(&destination));
            Err(error)
        }
    }
}

/// Removes the note beside a destination `copy` answered, once the thread that asked for it
/// works there.
pub fn forget_source(destination: &Path) {
    let _ = std::fs::remove_file(note(destination));
}

/// Makes the copy at `staging`, linked for `destination`.
fn build(
    source: &Path,
    staging: &Path,
    destination: &Path,
    legacy_root: &Path,
) -> io::Result<Copied> {
    let dot_git = source.join(".git");
    let Ok(metadata) = std::fs::symlink_metadata(&dot_git) else {
        tree::copy(source, staging, &[])?;
        return Ok(Copied::AsIs);
    };
    if metadata.is_dir() {
        tree::copy(source, staging, &[])?;
        return Ok(Copied::AsIs);
    }
    let old_admin = std::fs::read_to_string(&dot_git)
        .ok()
        .and_then(|text| gitdir(&text, source));
    let record = match old_admin.as_deref().map(read_record) {
        Some(Ok(record)) => record,
        Some(Err(why)) => return unlinked(source, staging, old_admin.as_deref(), why),
        None => {
            let why = "its .git file names no repository".to_owned();
            return unlinked(source, staging, None, why);
        }
    };
    if is_within(&record.admin, legacy_root) || is_within(&record.common, legacy_root) {
        let why = format!(
            "its repository {} is under {}, which is only read",
            record.common.display(),
            legacy_root.display()
        );
        return unlinked(source, staging, Some(&record.admin), why);
    }
    match register(&record, source, staging, destination) {
        Ok(()) => Ok(Copied::Registered),
        Err(why) => {
            // What `register` left is this base's own: the hidden copy and its new record.
            clear_partial(staging.parent().unwrap_or(staging), destination)?;
            std::fs::create_dir(staging.parent().unwrap_or(staging))?;
            unlinked(source, staging, Some(&record.admin), why)
        }
    }
}

/// Copies the files without the links into `old_admin`, which a copy must not share.
fn unlinked(
    source: &Path,
    staging: &Path,
    old_admin: Option<&Path>,
    why: String,
) -> io::Result<Copied> {
    tree::copy(source, staging, &[".git"])?;
    relink_nested(source, staging, old_admin, None)?;
    Ok(Copied::Unlinked(why))
}

/// Reads the old worktree's record: where its repository is and what it has checked out.
fn read_record(admin: &Path) -> Result<Record, String> {
    let read = |name: &str| std::fs::read_to_string(admin.join(name));
    let gone = || format!("its record {} in the repository is gone", admin.display());
    let common = read("commondir").map_err(|_| gone())?;
    let common = normalize(&admin.join(common.trim_end_matches(['\n', '\r'])));
    let head = read("HEAD").map_err(|_| gone())?;
    let head = head.trim();
    let checkout = if let Some(branch) = head
        .strip_prefix("ref:")
        .map(str::trim)
        .and_then(|reference| reference.strip_prefix("refs/heads/"))
    {
        vec![branch.to_owned()]
    } else if head.len() >= 40 && head.chars().all(|c| c.is_ascii_hexdigit()) {
        vec!["--detach".to_owned(), head.to_owned()]
    } else {
        return Err(format!("its HEAD ({head}) names no branch or commit"));
    };
    if !common.is_dir() {
        return Err(format!("its repository {} is gone", common.display()));
    }
    Ok(Record {
        admin: admin.to_owned(),
        common,
        checkout,
    })
}

/// Registers `staging` as a worktree of the old one's repository, then fills it: the files
/// without the old `.git` file, what the old record keeps of the worktree, and the links for
/// `destination`. The error says why the repository did not take it.
fn register(
    record: &Record,
    source: &Path,
    staging: &Path,
    destination: &Path,
) -> Result<(), String> {
    let git_dir = format!("--git-dir={}", record.common.display());
    let staging_text = staging.to_string_lossy();
    let mut args = vec![
        git_dir.as_str(),
        "worktree",
        "add",
        "--force",
        "--no-checkout",
        staging_text.as_ref(),
    ];
    args.extend(record.checkout.iter().map(String::as_str));
    let common_text = record.common.to_string_lossy();
    let out = run_git(&args, &common_text)?;
    if out.exit_code != 0 {
        return Err(format!(
            "git worktree add failed: {}",
            out.stderr.trim().lines().last().unwrap_or("no message")
        ));
    }
    let failed = |error: io::Error| error.to_string();
    let new_admin = std::fs::read_to_string(staging.join(".git"))
        .ok()
        .and_then(|text| gitdir(&text, staging))
        .ok_or_else(|| "git worktree add wrote no .git file".to_owned())?;
    for name in CARRIED {
        let from = record.admin.join(name);
        let Ok(metadata) = std::fs::symlink_metadata(&from) else {
            continue;
        };
        let to = new_admin.join(name);
        if let Ok(existing) = std::fs::symlink_metadata(&to) {
            if existing.is_dir() {
                std::fs::remove_dir_all(&to).map_err(failed)?;
            } else {
                std::fs::remove_file(&to).map_err(failed)?;
            }
        }
        if metadata.is_dir() {
            tree::copy(&from, &to, &[]).map_err(failed)?;
        } else {
            std::fs::copy(&from, &to).map_err(failed)?;
        }
    }
    // Into the folder Git made, without the old `.git` file.
    tree::copy_into(source, staging, &[".git"]).map_err(failed)?;
    relink_nested(
        source,
        staging,
        Some(&record.admin),
        Some((&new_admin, destination)),
    )
    .map_err(failed)?;
    // Git writes both links for the folder it made; the copy is renamed to `destination`.
    tree::write_whole(
        &staging.join(".git"),
        &format!("gitdir: {}\n", as_git_writes(&new_admin)),
    )
    .map_err(failed)?;
    tree::write_whole(
        &new_admin.join("gitdir"),
        &format!("{}\n", as_git_writes(&destination.join(".git"))),
    )
    .map_err(failed)?;
    Ok(())
}

/// Each `.git` file below the copy's top that links into `old_admin` (a submodule's) links
/// into the copy's record instead, with the submodule's folder set for `destination`; without
/// a new record it is removed, so the copy never writes into the old record.
fn relink_nested(
    source: &Path,
    staging: &Path,
    old_admin: Option<&Path>,
    new_record: Option<(&Path, &Path)>,
) -> io::Result<()> {
    let Some(old_admin) = old_admin else {
        return Ok(());
    };
    let mut stack = vec![PathBuf::new()];
    while let Some(relative) = stack.pop() {
        for entry in std::fs::read_dir(staging.join(&relative))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let child = relative.join(entry.file_name());
            if entry.file_name() == ".git" {
                if !kind.is_file() || relative.as_os_str().is_empty() {
                    continue;
                }
                let folder = &relative;
                let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
                let Some(module) = gitdir(&text, &source.join(folder)) else {
                    continue;
                };
                let Ok(inside) = module.strip_prefix(old_admin) else {
                    continue;
                };
                match new_record {
                    Some((new_admin, destination)) => {
                        let module = new_admin.join(inside);
                        tree::write_whole(
                            &entry.path(),
                            &format!("gitdir: {}\n", as_git_writes(&module)),
                        )?;
                        set_module_worktree(&module, &destination.join(folder))?;
                    }
                    None => std::fs::remove_file(entry.path())?,
                }
            } else if kind.is_dir() {
                stack.push(child);
            }
        }
    }
    Ok(())
}

/// Points a copied submodule's Git folder at its copied work tree.
fn set_module_worktree(module: &Path, worktree: &Path) -> io::Result<()> {
    let config = module.join("config");
    if !config.is_file() {
        return Ok(());
    }
    let config_text = config.to_string_lossy();
    let worktree_text = worktree.to_string_lossy();
    let args = [
        "config",
        "--file",
        config_text.as_ref(),
        "core.worktree",
        worktree_text.as_ref(),
    ];
    let module_text = module.to_string_lossy();
    match run_git(&args, &module_text) {
        Ok(out) if out.exit_code == 0 => Ok(()),
        Ok(out) => Err(io::Error::other(format!(
            "could not point {} at its copy: {}",
            module.display(),
            out.stderr.trim()
        ))),
        Err(why) => Err(io::Error::other(why)),
    }
}

/// Brings the copy's index in step with its files, whose times and inodes are new. It is only
/// a cache, so a failure is logged and Git refreshes it on the next status.
fn refresh_index(worktree: &Path) {
    let cwd = worktree.to_string_lossy();
    let refreshed = run_git(&["update-index", "-q", "--refresh"], &cwd);
    if let Err(why) = refreshed {
        tracing::warn!(worktree = %cwd, why, "a copied worktree's index was not refreshed");
    }
}

fn run_git(args: &[&str], cwd: &str) -> Result<files_git::Output, String> {
    files_git::run(files_git::Run {
        args,
        cwd,
        stdin: None,
        timeout: GIT_TIMEOUT,
        max_output_bytes: 64 * 1024,
        allow_non_zero_exit: true,
        env: &[("GIT_TERMINAL_PROMPT", "0")],
    })
    .ok_or_else(|| format!("git {} could not run or timed out", args.join(" ")))
}

/// Removes what a copy into `holder` left: the hidden folder and, when the copy in it was
/// registered, its record, which is this base's own. Records of other worktrees are left.
fn clear_partial(holder: &Path, destination: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(holder).is_err() {
        return Ok(());
    }
    let staging = holder.join(destination.file_name().unwrap_or_default());
    let admin = std::fs::read_to_string(staging.join(".git"))
        .ok()
        .and_then(|text| gitdir(&text, &staging));
    if let Some(admin) = admin {
        let back = std::fs::read_to_string(admin.join("gitdir")).unwrap_or_default();
        let back = Path::new(back.trim_end_matches(['\n', '\r']));
        let ours = back == staging.join(".git") || back == destination.join(".git");
        let in_records = admin
            .parent()
            .is_some_and(|parent| parent.file_name() == Some("worktrees".as_ref()));
        if ours && in_records && !destination.exists() {
            std::fs::remove_dir_all(&admin)?;
        }
    }
    std::fs::remove_dir_all(holder)
}

/// The note beside `destination` that names the folder it was copied from.
fn note(destination: &Path) -> PathBuf {
    let name = destination
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    destination.with_file_name(format!(".{name}.tern-source"))
}

fn note_names(destination: &Path, source: &Path) -> bool {
    std::fs::read_to_string(note(destination)).is_ok_and(|text| Path::new(&text) == source)
}

/// `path` as Git writes one in its own files: with `/` between the names on Windows too. Git finds
/// a worktree by taking `/.git` off its record, and with `\.git` there it lists, moves and removes
/// a folder that is none.
fn as_git_writes(path: &Path) -> String {
    let text = path.display().to_string();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text
    }
}

/// The folder a `.git` file's `gitdir:` line names, resolved against `folder`.
fn gitdir(text: &str, folder: &Path) -> Option<PathBuf> {
    let named = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    (!named.is_empty()).then(|| normalize(&folder.join(named)))
}

/// `path` with `.` and `..` resolved by name, without reading the disk.
pub fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    normal.push(component);
                }
            }
            other => normal.push(other),
        }
    }
    normal
}

/// Whether `path` is `root` or inside it, by name.
pub fn is_within(path: &Path, root: &Path) -> bool {
    normalize(path).starts_with(normalize(root))
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests;
