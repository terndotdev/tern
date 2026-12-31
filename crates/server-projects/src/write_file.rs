//! `projects.writeFile`: a text file written in a folder the server knows,
//! as upstream's `WorkspaceFileSystem.writeFile`
//! (`workspace/WorkspaceFileSystem.ts`) writes it, which the file tab's
//! editor saves through.
//!
//! The folder must be one [`Workspaces`] knows, the path must stay inside
//! it once links resolve, and nothing is written in Git's own folders or
//! the server's own files. A file that started with a byte order mark
//! keeps it, since reading drops it from the text the editor saw.
//!
//! Upstream truncates the file and writes it in place. Here the text goes
//! to a file beside it first, which takes its place only once written
//! whole, so a full disk or a failed write leaves the file as it was.

use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tern_server_files::read_file::within_root;
use tern_server_files::wire::{Defect, ErrorValue, Fields, js_length};
use tern_server_files::{ServerPaths, node, real_path};

use crate::known::Workspaces;

/// `PROJECT_WRITE_FILE_PATH_MAX_LENGTH`.
const PATH_MAX_LENGTH: usize = 512;

const BOM: char = '\u{feff}';

/// A `projects.writeFile` payload.
#[derive(Debug)]
pub struct Input {
    pub cwd: String,
    pub relative_path: String,
    pub contents: String,
}

impl Input {
    /// The payload as upstream's schema takes it, or `None` when it refuses.
    pub fn decode(payload: &Value) -> Option<Self> {
        let fields = Fields::of(payload)?;
        let cwd = fields.trimmed_non_empty("cwd")?.to_owned();
        // `Schema.NonEmptyString`: not trimmed.
        let relative_path = fields
            .string("relativePath")
            .filter(|path| !path.is_empty() && js_length(path) <= PATH_MAX_LENGTH)?
            .to_owned();
        let contents = fields.string("contents")?.to_owned();
        Some(Self {
            cwd,
            relative_path,
            contents,
        })
    }
}

/// What a write did, besides answering.
#[derive(Debug, PartialEq, Eq)]
pub struct Written {
    /// The answer: the path relative to the folder.
    pub value: Value,
    /// Whether the file is new, so the folder's index must learn of it.
    pub created: bool,
}

#[derive(Debug, Clone, Copy)]
enum Operation {
    RealpathWorkspaceRoot,
    RealpathTarget,
    Stat,
    MakeDirectory,
    WriteFile,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::RealpathWorkspaceRoot => "realpath-workspace-root",
            Self::RealpathTarget => "realpath-target",
            Self::Stat => "stat",
            Self::MakeDirectory => "make-directory",
            Self::WriteFile => "write-file",
        }
    }
}

#[derive(Debug)]
enum WriteError {
    /// The folder is not one the server knows.
    UnknownWorkspace(Option<Defect>),
    /// The path is absolute or leaves the folder.
    OutsideRoot,
    Operation {
        operation: Operation,
        resolved_path: String,
        operation_path: String,
        cause: Defect,
    },
    /// Links lead out of the folder, or into Git's own.
    PathEscape {
        resolved_root: String,
        resolved_path: String,
    },
}

/// Writes `input`, once `known` says its folder is one the server knows,
/// and never over the files of `server`. `list_worktrees` lists a project's
/// Git worktrees for that check.
pub fn write(
    input: &Input,
    known: &Workspaces,
    server: &ServerPaths,
    list_worktrees: impl FnMut(&str) -> Vec<String>,
) -> Result<Written, Value> {
    write_checked(input, known, server, list_worktrees).map_err(|error| failure(input, error))
}

fn write_checked(
    input: &Input,
    known: &Workspaces,
    server: &ServerPaths,
    list_worktrees: impl FnMut(&str) -> Vec<String>,
) -> Result<Written, WriteError> {
    // `..` collapses on the path as named before links resolve, as the
    // write does.
    let cwd = node::resolve(&[&input.cwd]).ok_or(WriteError::OutsideRoot)?;
    let real_cwd = real_path(&cwd).map_err(|error| {
        WriteError::UnknownWorkspace(Some(Defect::fs(&error, "realpath", Some(&cwd))))
    })?;
    if !known.contains(&real_cwd, list_worktrees) {
        return Err(WriteError::UnknownWorkspace(None));
    }
    let (relative_path, real_target) = resolve_target(input, &cwd)?;
    // A project may hold the server's own folder; its databases and
    // secrets are refused as reads refuse them.
    if server.is_internal(&real_target) {
        return Err(WriteError::OutsideRoot);
    }
    // The target's links are resolved, so this is the file itself.
    let existing = std::fs::symlink_metadata(&real_target).ok();
    let replaces = existing.is_some();
    let keeps_bom = replaces && !input.contents.starts_with(BOM) && starts_with_bom(&real_target);
    let operation_error =
        |operation: Operation, path: &str, error: &std::io::Error, syscall| WriteError::Operation {
            operation,
            resolved_path: real_target.clone(),
            operation_path: path.to_owned(),
            cause: Defect::fs(error, syscall, Some(path)),
        };
    // Only a regular file is replaced: a folder, a socket or a FIFO is not
    // swapped for one.
    if let Some(metadata) = existing.as_ref().filter(|metadata| !metadata.is_file()) {
        let code = if metadata.is_dir() {
            platform::IS_DIRECTORY
        } else {
            platform::INVALID
        };
        let error = std::io::Error::from_raw_os_error(code);
        return Err(operation_error(
            Operation::WriteFile,
            &real_target,
            &error,
            "open",
        ));
    }
    let parent = node::dirname(&real_target);
    std::fs::create_dir_all(&parent)
        .map_err(|error| operation_error(Operation::MakeDirectory, &parent, &error, "mkdir"))?;
    let mut contents = Vec::with_capacity(input.contents.len() + 3);
    if keeps_bom {
        contents.extend_from_slice(BOM.to_string().as_bytes());
    }
    contents.extend_from_slice(input.contents.as_bytes());
    let temporary = temporary_path(&real_target);
    replace(&temporary, &real_target, &contents, existing.as_ref()).map_err(
        |(syscall, path, error)| operation_error(Operation::WriteFile, &path, &error, syscall),
    )?;
    Ok(Written {
        value: json!({ "relativePath": relative_path }),
        created: !replaces,
    })
}

/// A name beside `target` no other write uses: hidden, with this process
/// and a count, so two saves never share one.
fn temporary_path(target: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let count = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!(
        ".{}.tern-{}-{count}.tmp",
        node::basename(target),
        std::process::id()
    );
    node::join(&[&node::dirname(target), &name])
}

/// Writes `contents` to `temporary`, made new so no link or file there is
/// followed, with the permissions of the file it replaces, then moves it
/// over `target`. Whatever fails, the temporary file is removed and
/// `target` is left as it was. The error names the call and the path.
fn replace(
    temporary: &str,
    target: &str,
    contents: &[u8],
    existing: Option<&std::fs::Metadata>,
) -> Result<(), (&'static str, String, std::io::Error)> {
    let mut file = platform::no_follow(std::fs::OpenOptions::new().write(true).create_new(true))
        .open(temporary)
        .map_err(|error| ("open", temporary.to_owned(), error))?;
    let written = file
        .write_all(contents)
        .and_then(|()| match existing {
            Some(metadata) => file.set_permissions(metadata.permissions()),
            None => Ok(()),
        })
        .and_then(|()| file.sync_all())
        .map_err(|error| ("write", temporary.to_owned(), error))
        .and_then(|()| {
            // A link swapped in at the target after the check is replaced,
            // not followed.
            std::fs::rename(temporary, target).map_err(|error| ("rename", target.to_owned(), error))
        });
    if written.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    written
}

/// `resolveWriteTarget`: the path relative to the folder and the real path
/// to write. Existing ancestors resolve through their links, and a dangling
/// link is refused, so a new file cannot be made through a link outside.
fn resolve_target(input: &Input, cwd: &str) -> Result<(String, String), WriteError> {
    let (absolute, relative) =
        within_root(cwd, &input.relative_path).ok_or(WriteError::OutsideRoot)?;
    let real_root = real_path(cwd).map_err(|error| WriteError::Operation {
        operation: Operation::RealpathWorkspaceRoot,
        resolved_path: absolute.clone(),
        operation_path: input.cwd.clone(),
        cause: Defect::fs(&error, "realpath", Some(cwd)),
    })?;
    let segments: Vec<String> = node::relative(cwd, &absolute)
        .split('/')
        .map(str::to_owned)
        .collect();
    let joined = |root: &str, parts: &[String]| {
        let mut all = vec![root];
        all.extend(parts.iter().map(String::as_str));
        node::join(&all)
    };
    let mut real_target = None;
    for depth in (1..=segments.len()).rev() {
        let candidate = joined(&real_root, &segments[..depth]);
        match real_path(&candidate) {
            Ok(real) => {
                real_target = Some(joined(&real, &segments[depth..]));
                break;
            }
            Err(error) => {
                // Only a missing entry is skipped; one that exists but
                // cannot resolve is a dangling link.
                let exists = std::fs::symlink_metadata(&candidate).is_ok();
                if node::error_code(&error) != "ENOENT" || exists {
                    return Err(WriteError::Operation {
                        operation: Operation::RealpathTarget,
                        resolved_path: absolute.clone(),
                        operation_path: absolute,
                        cause: Defect::fs(&error, "realpath", Some(&candidate)),
                    });
                }
            }
        }
    }
    let real_target = real_target.unwrap_or_else(|| joined(&real_root, &segments));
    // The path as named is checked too: a `.git/config` link resolves the
    // `.git` away.
    let named = joined(&real_root, &segments);
    let in_git = |checked: &str| {
        in_git_folder(checked).map_err(|(path, error)| WriteError::Operation {
            operation: Operation::Stat,
            resolved_path: real_target.clone(),
            operation_path: checked.to_owned(),
            cause: Defect::fs(&error, "lstat", Some(&path)),
        })
    };
    if !node::is_within_root(&real_target, &real_root) || in_git(&real_target)? || in_git(&named)? {
        return Err(WriteError::PathEscape {
            resolved_root: real_root,
            resolved_path: real_target,
        });
    }
    Ok((relative, real_target))
}

/// `isGitMetadataName`: `.git`, with the trailing dots and spaces and the
/// stream suffix Windows ignores, or its short name.
fn is_git_metadata_name(segment: &str) -> bool {
    let name = segment.split(':').next().unwrap_or_default();
    let name = name.trim_end_matches(['.', ' ']).to_ascii_uppercase();
    name == ".GIT" || name == "GIT~1"
}

/// `isInGitFolder`: whether `path` is in a `.git` folder by name, or under
/// a folder Git takes for a repository's own (a bare one, or a worktree's
/// Git folder). A failure other than absence leaves the folder unknown,
/// and the write is refused.
fn in_git_folder(path: &str) -> Result<bool, (String, std::io::Error)> {
    if node::segments(path).any(is_git_metadata_name) {
        return Ok(true);
    }
    let entry = |folder: &str, name: &str| {
        let path = node::join(&[folder, name]);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => Ok(Some(metadata)),
            Err(error) if matches!(node::error_code(&error), "ENOENT" | "ENOTDIR") => Ok(None),
            Err(error) => Err((path, error)),
        }
    };
    let mut folder = node::dirname(path);
    loop {
        let head = entry(&folder, "HEAD")?;
        let commondir = entry(&folder, "commondir")?;
        let objects = entry(&folder, "objects")?;
        let refs = entry(&folder, "refs")?;
        let dot_git = entry(&folder, ".git")?;
        // Git takes HEAD with commondir, or with objects and refs, for a
        // repository.
        if head.is_some() && (commondir.is_some() || (objects.is_some() && refs.is_some())) {
            return Ok(true);
        }
        let parent = node::dirname(&folder);
        if dot_git.is_some_and(|metadata| metadata.is_file()) || parent == folder {
            return Ok(false);
        }
        folder = parent;
    }
}

/// Whether the file at `path` starts with a UTF-8 byte order mark. A FIFO
/// with no writer does not hold up the save, and a link is not followed.
fn starts_with_bom(path: &str) -> bool {
    use std::io::Read as _;
    let Ok(mut file) =
        platform::no_follow_nor_wait(std::fs::OpenOptions::new().read(true)).open(path)
    else {
        return false;
    };
    let mut start = [0u8; 3];
    file.read_exact(&mut start).is_ok() && start == [0xef, 0xbb, 0xbf]
}

#[cfg(unix)]
mod platform {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt as _;

    /// `EISDIR`.
    pub(super) const IS_DIRECTORY: i32 = rustix::io::Errno::ISDIR.raw_os_error();
    /// `EINVAL`.
    pub(super) const INVALID: i32 = rustix::io::Errno::INVAL.raw_os_error();

    /// A link at the last name is refused, not followed (`O_NOFOLLOW`).
    pub(super) fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
    }

    /// As [`no_follow`], and a FIFO with no writer does not hold the open up.
    pub(super) fn no_follow_nor_wait(options: &mut OpenOptions) -> &mut OpenOptions {
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        options.custom_flags(flags.bits() as i32)
    }
}

#[cfg(windows)]
mod platform {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt as _;

    /// `ERROR_DIRECTORY_NOT_SUPPORTED`, which reads as `EISDIR`.
    pub(super) const IS_DIRECTORY: i32 = 336;
    /// `ERROR_INVALID_PARAMETER`, which reads as `EINVAL`.
    pub(super) const INVALID: i32 = 87;
    /// Opens a link itself instead of what it points to.
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

    /// A new file is made only where nothing is, a link included, so the
    /// link is never followed.
    pub(super) fn no_follow(options: &mut OpenOptions) -> &mut OpenOptions {
        options
    }

    /// A link is opened itself, so reading it gives nothing of its target;
    /// Windows has no FIFOs among files to wait on.
    pub(super) fn no_follow_nor_wait(options: &mut OpenOptions) -> &mut OpenOptions {
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
    }
}

/// The `ProjectWriteFileError` upstream answers with.
fn failure(input: &Input, error: WriteError) -> Value {
    let (cwd, relative_path) = (input.cwd.as_str(), input.relative_path.as_str());
    let base = ErrorValue::new("ProjectWriteFileError")
        .field("cwd", cwd)
        .field("relativePath", relative_path);
    let message = format!("Failed to write workspace file '{relative_path}' in '{cwd}'.");
    match error {
        WriteError::UnknownWorkspace(cause) => {
            let defect = Defect::new(
                "UnknownWorkspaceError",
                format!(
                    "'{cwd}' is not a registered project, a tracked folder, a managed worktree, or a thread's worktree."
                ),
            );
            let defect = match cause {
                Some(cause) => defect.caused_by(cause),
                None => defect,
            };
            base.field("failure", "workspace_path_outside_root")
                .field("message", message)
                .cause(&defect)
                .build()
        }
        WriteError::OutsideRoot => base
            .field("failure", "workspace_path_outside_root")
            .field("message", message)
            .cause(&Defect::new(
                "WorkspacePathOutsideRootError",
                format!("Workspace file path must be relative to the project root: {relative_path}"),
            ))
            .build(),
        WriteError::Operation {
            operation,
            resolved_path,
            operation_path,
            cause,
        } => base
            .field("failure", "operation_failed")
            .field("resolvedPath", resolved_path.clone())
            .field("operation", operation.name())
            .field("operationPath", operation_path.clone())
            .field("message", message)
            .cause(
                &Defect::new(
                    "WorkspaceFileSystemOperationError",
                    format!(
                        "Workspace file operation '{}' failed at '{operation_path}' for resolved path '{resolved_path}' (requested as '{relative_path}' in '{cwd}').",
                        operation.name()
                    ),
                )
                .caused_by(cause),
            )
            .build(),
        WriteError::PathEscape {
            resolved_root,
            resolved_path,
        } => base
            .field("failure", "resolved_path_outside_root")
            .field("resolvedPath", resolved_path.clone())
            .field("resolvedWorkspaceRoot", resolved_root)
            .field("message", message)
            .cause(&Defect::new(
                "WorkspaceFilePathEscapeError",
                format!(
                    "Workspace file '{relative_path}' resolves outside workspace root '{cwd}': {resolved_path}"
                ),
            ))
            .build(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tern_server_paths::testing::link;

    use super::*;
    use crate::known::Project;

    struct Folder {
        _dir: tempfile::TempDir,
        root: String,
        known: Workspaces,
        server: ServerPaths,
    }

    fn folder() -> Folder {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let root = real_path(project.to_str().unwrap()).unwrap();
        let known = Workspaces {
            managed: Vec::new(),
            projects: vec![Project {
                id: "p".into(),
                workspace_root: root.clone(),
                tracked_folders: Vec::new(),
            }],
            threads: Vec::new(),
        };
        // The server keeps its data inside the project, as when a project
        // is the home folder.
        let base = Path::new(&root).join(".server");
        let server = ServerPaths::own(&base, &base.join("userdata"), None);
        Folder {
            _dir: dir,
            root,
            known,
            server,
        }
    }

    fn input(cwd: &str, path: &str, contents: &str) -> Input {
        Input {
            cwd: cwd.into(),
            relative_path: path.into(),
            contents: contents.into(),
        }
    }

    fn no_git(_: &str) -> Vec<String> {
        Vec::new()
    }

    fn failure_of(result: Result<Written, Value>) -> String {
        result.unwrap_err()["failure"].as_str().unwrap().to_owned()
    }

    #[test]
    fn writes_a_new_file_and_its_folders_then_replaces_it() {
        let folder = folder();
        let written = write(
            &input(&folder.root, "docs/a.md", "# A"),
            &folder.known,
            &folder.server,
            no_git,
        );
        assert_eq!(
            written,
            Ok(Written {
                value: json!({ "relativePath": "docs/a.md" }),
                created: true,
            })
        );
        let written = write(
            &input(&folder.root, "docs/a.md", "# B"),
            &folder.known,
            &folder.server,
            no_git,
        );
        assert!(!written.unwrap().created);
        let path = format!("{}/docs/a.md", folder.root);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "# B");
    }

    #[test]
    fn a_file_that_had_a_byte_order_mark_keeps_it() {
        let folder = folder();
        let path = format!("{}/bom.txt", folder.root);
        std::fs::write(&path, "\u{feff}old").unwrap();
        write(
            &input(&folder.root, "bom.txt", "new"),
            &folder.known,
            &folder.server,
            no_git,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\u{feff}new");
        std::fs::write(&path, "plain").unwrap();
        write(
            &input(&folder.root, "bom.txt", "new"),
            &folder.known,
            &folder.server,
            no_git,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[test]
    fn refuses_an_unknown_folder_a_path_outside_and_git_metadata() {
        let folder = folder();
        let stranger = tempfile::tempdir().unwrap();
        let stranger = stranger.path().to_str().unwrap();
        assert_eq!(
            failure_of(write(
                &input(stranger, "a", "x"),
                &folder.known,
                &folder.server,
                no_git
            )),
            "workspace_path_outside_root"
        );
        assert_eq!(
            failure_of(write(
                &input(&folder.root, "../a", "x"),
                &folder.known,
                &folder.server,
                no_git
            )),
            "workspace_path_outside_root"
        );
        assert_eq!(
            failure_of(write(
                &input(&folder.root, "/etc/x", "x"),
                &folder.known,
                &folder.server,
                no_git
            )),
            "workspace_path_outside_root"
        );
        assert_eq!(
            failure_of(write(
                &input(&folder.root, ".git/config", "x"),
                &folder.known,
                &folder.server,
                no_git
            )),
            "resolved_path_outside_root"
        );
        // A bare repository's own files, found by what they hold.
        let bare = format!("{}/repo.git", folder.root);
        for name in ["objects", "refs"] {
            std::fs::create_dir_all(format!("{bare}/{name}")).unwrap();
        }
        std::fs::write(format!("{bare}/HEAD"), "ref: refs/heads/main").unwrap();
        assert_eq!(
            failure_of(write(
                &input(&folder.root, "repo.git/config", "x"),
                &folder.known,
                &folder.server,
                no_git
            )),
            "resolved_path_outside_root"
        );
    }

    #[test]
    fn the_servers_own_files_are_refused() {
        let folder = folder();
        let state = format!("{}/.server/userdata", folder.root);
        std::fs::create_dir_all(format!("{state}/secrets")).unwrap();
        std::fs::write(format!("{state}/statev2.sqlite"), "db").unwrap();
        for path in [
            ".server/userdata/statev2.sqlite",
            ".server/userdata/secrets/key.bin",
        ] {
            let written = write(
                &input(&folder.root, path, "x"),
                &folder.known,
                &folder.server,
                no_git,
            );
            assert_eq!(failure_of(written), "workspace_path_outside_root");
        }
        assert_eq!(
            std::fs::read_to_string(format!("{state}/statev2.sqlite")).unwrap(),
            "db"
        );
    }

    // Not on Windows: a file has no mode there.
    #[cfg(unix)]
    #[test]
    fn a_replaced_file_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = folder();
        let path = format!("{}/run.sh", folder.root);
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
        write(
            &input(&folder.root, "run.sh", "new"),
            &folder.known,
            &folder.server,
            no_git,
        )
        .unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o750);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    /// Runs `act` while the system lets nothing take the place of `file`: its
    /// folder takes no new file.
    #[cfg(unix)]
    fn while_kept<T>(file: &Path, act: impl FnOnce() -> T) -> T {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |mode| {
            let folder = file.parent().unwrap();
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o555);
        let done = act();
        mode(0o755);
        done
    }

    /// Runs `act` while the system lets nothing take the place of `file`:
    /// another program has it open and shares it for reading only.
    #[cfg(windows)]
    fn while_kept<T>(file: &Path, act: impl FnOnce() -> T) -> T {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(file)
            .unwrap();
        act()
    }

    #[test]
    fn a_failed_write_leaves_the_file_and_nothing_beside_it() {
        let folder = folder();
        let path = Path::new(&folder.root).join("notes.md");
        std::fs::write(&path, "kept").unwrap();
        let written = while_kept(&path, || {
            write(
                &input(&folder.root, "notes.md", "lost"),
                &folder.known,
                &folder.server,
                no_git,
            )
        });
        assert_eq!(failure_of(written), "operation_failed");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
        let leftovers = std::fs::read_dir(&folder.root)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn a_folder_is_not_replaced_by_a_file() {
        let folder = folder();
        std::fs::create_dir(format!("{}/dir", folder.root)).unwrap();
        let written = write(
            &input(&folder.root, "dir", "x"),
            &folder.known,
            &folder.server,
            no_git,
        );
        assert_eq!(failure_of(written), "operation_failed");
        assert!(Path::new(&folder.root).join("dir").is_dir());
    }

    #[test]
    fn a_link_out_of_the_folder_is_not_followed() {
        let folder = folder();
        let outside = tempfile::tempdir().unwrap();
        let root = Path::new(&folder.root);
        link(outside.path(), &root.join("out")).unwrap();
        assert_eq!(
            failure_of(write(
                &input(&folder.root, "out/a.txt", "x"),
                &folder.known,
                &folder.server,
                no_git
            )),
            "resolved_path_outside_root"
        );
        // Through a link to what is gone, the file would be made outside.
        let gone = outside.path().join("gone");
        std::fs::create_dir(&gone).unwrap();
        link(&gone, &root.join("dangling")).unwrap();
        std::fs::remove_dir(&gone).unwrap();
        for path in ["dangling", "dangling/a.txt"] {
            let error = write(
                &input(&folder.root, path, "x"),
                &folder.known,
                &folder.server,
                no_git,
            )
            .unwrap_err();
            assert_eq!(error["operation"], "realpath-target", "{error}");
        }
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);

        // A link that stays inside is followed.
        std::fs::create_dir(root.join("docs")).unwrap();
        link(&root.join("docs"), &root.join("in")).unwrap();
        write(
            &input(&folder.root, "in/a.txt", "x"),
            &folder.known,
            &folder.server,
            no_git,
        )
        .unwrap();
        assert!(root.join("docs/a.txt").is_file());
    }
}
