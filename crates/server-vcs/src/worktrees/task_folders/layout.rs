//! Paths are mapped under a freshly claimed directory. Only the project stand-in contains
//! links to user files, and no checkout is ever written through one of those links.

use std::io;
use std::path::{Path, PathBuf};

use crate::checkpoints::folders::{ProjectTrackedFolder, TaskFolderRecord};

use super::super::add::folder_name;
use super::super::run::Result;
use super::{TaskFolderPlan, failure};

fn io_error(operation: &'static str, path: &Path, error: io::Error) -> super::Error {
    failure(operation, format!("{}: {error}", path.display()))
}

async fn physical_parent(path: &Path) -> Result<PathBuf> {
    for ancestor in path.ancestors() {
        match tokio::fs::canonicalize(ancestor)
            .await
            .map(tern_server_files::plain)
        {
            Ok(real) => {
                #[expect(
                    clippy::expect_used,
                    reason = "ancestor came directly from path.ancestors()"
                )]
                let relative = path.strip_prefix(ancestor).expect("an ancestor");
                return Ok(real.join(relative));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error("create", ancestor, error)),
        }
    }
    Err(failure(
        "create",
        "The worktree location could not be resolved.",
    ))
}

pub(super) async fn allocate(
    parent: &str,
    project_id: &str,
    plan: &TaskFolderPlan,
    branch: &str,
) -> Result<PathBuf> {
    let parent = physical_parent(Path::new(parent)).await?;
    let group = parent.join(plan.anchor.file_name().unwrap_or("workspace".as_ref()));
    if group.starts_with(&plan.project_root)
        || plan
            .tracked
            .iter()
            .any(|repo| group.starts_with(&repo.path))
    {
        return Err(failure(
            "create",
            "The worktree location is inside a source folder.",
        ));
    }
    tokio::fs::create_dir_all(&parent)
        .await
        .map_err(|error| io_error("create", &parent, error))?;
    ensure_real_directory(&parent, "create").await?;
    match tokio::fs::create_dir(&group).await {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io_error("create", &group, error)),
    }
    ensure_real_directory(&group, "create").await?;
    let name = folder_name(&format!("{project_id}\0{}", plan.anchor.display()), branch);
    for suffix in 1..=100 {
        let root = group.join(if suffix == 1 {
            name.clone()
        } else {
            format!("{name}-{suffix}")
        });
        match tokio::fs::create_dir(&root).await {
            Ok(()) => return Ok(root),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error("create", &root, error)),
        }
    }
    Err(failure("create", "Could not claim a free task folder."))
}

pub(super) fn relative_to_anchor<'a>(anchor: &Path, source: &'a Path) -> Result<&'a Path> {
    let relative = source.strip_prefix(anchor).map_err(|_| {
        failure(
            "create",
            "The source is outside the task folder anchor. Check the project folders and retry.",
        )
    })?;
    Ok(relative)
}

async fn ensure_real_directory(path: &Path, operation: &'static str) -> Result<()> {
    let physical = tokio::fs::canonicalize(path)
        .await
        .map(tern_server_files::plain)
        .map_err(|error| io_error(operation, path, error))?;
    if physical != path
        || !tokio::fs::metadata(&physical)
            .await
            .is_ok_and(|metadata| metadata.is_dir())
    {
        return Err(failure(
            operation,
            format!("{} is not the task folder's own directory.", path.display()),
        ));
    }
    Ok(())
}

fn relative<'a>(root: &Path, target: &'a Path) -> Result<&'a Path> {
    target
        .strip_prefix(root)
        .map_err(|_| failure("create", "A task checkout is outside its task folder."))
}

/// Checks the task root and each path component before creating any checkout directories.
/// Existing checkouts, files and links belong to the containing checkout and stay in place.
pub(super) async fn checkout_destination(root: &str, target: &str) -> Result<bool> {
    let root = Path::new(root);
    let target = Path::new(target);
    let mut path = root.to_owned();
    ensure_real_directory(root, "create").await?;
    for component in relative(root, target)?.components() {
        path.push(component);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound && path == target => {
                return Ok(true);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                tokio::fs::create_dir(&path)
                    .await
                    .map_err(|error| io_error("create", &path, error))?;
            }
            Err(error) => return Err(io_error("create", &path, error)),
        }
    }
    tokio::fs::read_dir(target)
        .await
        .map_err(|error| io_error("create", target, error))?
        .next_entry()
        .await
        .map(|entry| entry.is_none())
        .map_err(|error| io_error("create", target, error))
}

pub(super) async fn validate_checkout_path(root: &str, target: &str) -> Result<()> {
    let root = Path::new(root);
    let target = Path::new(target);
    relative(root, target)?;
    ensure_real_directory(root, "remove").await?;
    ensure_real_directory(target, "remove").await
}

pub(super) async fn link_project(
    task: &TaskFolderRecord,
    tracked: &[ProjectTrackedFolder],
) -> Result<()> {
    let source = PathBuf::from(&task.project_root);
    let target = PathBuf::from(&task.project_path);
    if !checkout_destination(&task.root, &task.project_path).await? {
        return Err(failure(
            "create",
            "The task project's destination is occupied.",
        ));
    }
    let tracked: Vec<_> = tracked
        .iter()
        .map(|folder| PathBuf::from(&folder.path))
        .collect();
    tokio::task::spawn_blocking(move || {
        link_folder(&source, &target, &tracked).map_err(|error| io_error("create", &target, error))
    })
    .await
    .map_err(|error| failure("create", error.to_string()))?
}

fn link_folder(source: &Path, target: &Path, tracked: &[PathBuf]) -> io::Result<()> {
    if !target.exists() {
        std::fs::create_dir(target)?;
    }
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_name() == ".git" || tracked.contains(&path) {
            continue;
        }
        let link = target.join(entry.file_name());
        if tracked.iter().any(|repo| repo.starts_with(&path)) {
            if !entry.file_type()?.is_dir() {
                return Err(io::Error::other("a path to a tracked repository changed"));
            }
            link_folder(&path, &link, tracked)?;
        } else {
            symlink(path, link)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn symlink(path: PathBuf, link: PathBuf) -> io::Result<()> {
    std::os::unix::fs::symlink(path, link)
}

/// Windows lets only Developer Mode or an administrator make a link, so a
/// task folder that links a project's files cannot be made there yet (#1219).
#[cfg(windows)]
fn symlink(_path: PathBuf, _link: PathBuf) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Task folders that link a project's files are not available on Windows yet.",
    ))
}

pub(super) async fn remove_scaffolding(task: &TaskFolderRecord) -> Result<()> {
    let root = PathBuf::from(&task.root);
    if matches!(tokio::fs::symlink_metadata(&root).await, Err(error) if error.kind() == io::ErrorKind::NotFound)
    {
        return Ok(());
    }
    ensure_real_directory(&root, "remove").await?;
    let project = PathBuf::from(&task.project_path);
    let source = PathBuf::from(&task.project_root);
    tokio::task::spawn_blocking(move || {
        remove_links_and_empty_dirs(&root, &project, &source)
            .map_err(|error| io_error("remove", &root, error))
    })
    .await
    .map_err(|error| failure("remove", error.to_string()))?
}

fn remove_links_and_empty_dirs(path: &Path, project: &Path, source: &Path) -> io::Result<()> {
    // A checkout whose removal failed remains whole for diagnosis and retry.
    match std::fs::symlink_metadata(path.join(".git")) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(_) => return Err(io::Error::other("kept a directory with Git metadata")),
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let entry = entry.path();
        if kind.is_dir() {
            remove_links_and_empty_dirs(&entry, project, source)?;
        } else if kind.is_symlink()
            && let Ok(relative) = entry.strip_prefix(project)
            && std::fs::read_link(&entry)? == source.join(relative)
        {
            std::fs::remove_file(&entry)?;
        }
    }
    std::fs::remove_dir(path)
}
