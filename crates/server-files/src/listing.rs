//! `projects.listEntries` for one folder, `projects.listIgnoredFiles`, and
//! the workspace root check every project read starts with.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::read_file::within_root;
use super::wire::{Defect, ErrorValue, Fields};
use super::{Outcome, Reads, git, index, node, real_path};

/// Ignored files offered for copying; more than this is a build folder.
const IGNORED_FILES_LIMIT: usize = 200;
/// Paths sent to one `git check-ignore` call when labelling a folder's
/// children.
const IGNORE_CHECK_CHUNK_SIZE: usize = 1000;

/// Why a project's root cannot be read. A root whose `stat` fails for any
/// other reason than absence is not answered, since upstream words Effect's
/// platform error itself.
pub enum RootError {
    NotExists(String),
    NotDirectory(String),
}

/// Upstream's `normalizeWorkspaceRoot`. `None` when the answer is upstream's
/// to give: a relative root, or a `stat` that fails other than as missing.
pub fn normalize_workspace_root(cwd: &str, home: &str) -> Option<Result<String, RootError>> {
    let normalized = node::resolve(&[&node::expand_home(super::wire::js_trim(cwd), home)])?;
    match std::fs::metadata(&normalized) {
        Ok(stat) if stat.is_dir() => Some(Ok(normalized)),
        Ok(_) => Some(Err(RootError::NotDirectory(normalized))),
        Err(error) if node::error_code(&error) == "ENOENT" => {
            Some(Err(RootError::NotExists(normalized)))
        }
        Err(_) => None,
    }
}

impl RootError {
    /// The `failure`, `normalizedCwd` and cause a project error carries.
    pub fn context(&self) -> (&'static str, &str, Defect) {
        match self {
            Self::NotExists(root) => (
                "workspace_root_not_found",
                root,
                Defect::new(
                    "WorkspaceRootNotExistsError",
                    format!("Workspace root does not exist: {root}"),
                ),
            ),
            Self::NotDirectory(root) => (
                "workspace_root_not_directory",
                root,
                Defect::new(
                    "WorkspaceRootNotDirectoryError",
                    format!("Workspace root is not a directory: {root}"),
                ),
            ),
        }
    }
}

/// The context of a `ProjectListEntriesError`, after `cwd`.
pub struct EntriesFailure {
    pub failure: &'static str,
    pub normalized_cwd: Option<String>,
    pub timeout: Option<String>,
    pub detail: Option<String>,
    pub cause: Defect,
}

impl From<RootError> for EntriesFailure {
    fn from(error: RootError) -> Self {
        let (failure, root, cause) = error.context();
        Self {
            failure,
            normalized_cwd: Some(root.to_owned()),
            timeout: None,
            detail: None,
            cause,
        }
    }
}

/// A project read's error, as `ProjectListEntriesError` and its siblings
/// encode it. `head` holds the fields before `failure`.
pub fn entries_error(head: ErrorValue, message: String, failure: EntriesFailure) -> Value {
    head.field("failure", failure.failure)
        .maybe("normalizedCwd", failure.normalized_cwd)
        .maybe("timeout", failure.timeout)
        .maybe("detail", failure.detail)
        .field("message", message)
        .cause(&failure.cause)
        .build()
}

fn list_entries_error(cwd: &str, failure: EntriesFailure) -> Value {
    entries_error(
        ErrorValue::new("ProjectListEntriesError").field("cwd", cwd),
        format!("Failed to list workspace entries in '{cwd}'."),
        failure,
    )
}

pub fn list_entries(reads: &Reads, payload: &Value) -> Outcome {
    let Some(fields) = Fields::of(payload) else {
        return Outcome::Unanswered;
    };
    let (Some(cwd), Some(directory_path)) = (
        fields.trimmed_non_empty("cwd"),
        fields.optional_trimmed("directoryPath"),
    ) else {
        return Outcome::Unanswered;
    };
    let Some(home) = reads.home() else {
        return Outcome::Unanswered;
    };
    let root = match normalize_workspace_root(cwd, home) {
        None => return Outcome::Unanswered,
        Some(Err(error)) => return Outcome::Failure(list_entries_error(cwd, error.into())),
        Some(Ok(root)) => root,
    };
    let Some(directory_path) = directory_path else {
        return match index::list(reads, &root) {
            Ok(value) => Outcome::Value(value),
            Err(failure) => Outcome::Failure(list_entries_error(cwd, *failure)),
        };
    };
    match list_directory(&root, directory_path) {
        Ok(value) => Outcome::Value(value),
        Err(failure) => Outcome::Failure(list_entries_error(cwd, *failure)),
    }
}

struct Entry {
    path: String,
    kind: &'static str,
}

/// One folder's children, labelled with whether Git ignores them.
fn list_directory(root: &str, directory_path: &str) -> Result<Value, Box<EntriesFailure>> {
    let parent_path = node::resolve(&[root, directory_path]).unwrap_or_default();
    let read_error = |cause: Defect| {
        let message = format!(
            "Failed to read workspace directory '{parent_path}' while browsing '{directory_path}' from '{root}'."
        );
        Box::new(EntriesFailure {
            failure: "directory_list_failed",
            normalized_cwd: Some(root.to_owned()),
            timeout: None,
            detail: Some(message.clone()),
            cause: Defect::new("WorkspaceEntriesReadDirectoryError", message).caused_by(cause),
        })
    };
    let (absolute, relative) = if directory_path.is_empty() {
        (root.to_owned(), String::new())
    } else {
        within_root(root, directory_path).ok_or_else(|| {
            read_error(Defect::new(
                "WorkspacePathOutsideRootError",
                format!(
                    "Workspace file path must be relative to the project root: {directory_path}"
                ),
            ))
        })?
    };
    let listed = read_children(root, &absolute, &relative).map_err(read_error)?;

    let mut git_root = String::new();
    let mut git_prefix = String::new();
    // Git refuses paths inside a submodule (128) but still answers for
    // nested clones.
    for nested in &listed.nested_git_roots {
        if check_ignore(root, &git_root, &git_prefix, &[format!("{nested}/.git")])
            .map(|output| output.exit_code)
            != Some(128)
        {
            continue;
        }
        git_root = nested.clone();
        git_prefix = format!("{git_root}/");
    }
    let directory_git_path = relative.get(git_prefix.len()..).unwrap_or_default();
    let entry_value = |entry: &Entry, ignored: bool| {
        let mut value = Map::new();
        value.insert("path".to_owned(), Value::from(entry.path.clone()));
        value.insert("kind".to_owned(), Value::from(entry.kind));
        if ignored {
            value.insert("ignored".to_owned(), Value::from(true));
        }
        Value::Object(value)
    };
    // An ignored folder is checked once; exit 0 guarantees no tracked
    // descendants. Links and glob characters still need per-child checks.
    if listed.entries.len() > IGNORE_CHECK_CHUNK_SIZE
        && !directory_git_path.is_empty()
        && !listed.through_symlink
        && !directory_git_path.contains(['*', '?', '[', '\\'])
        && check_ignore(
            root,
            &git_root,
            &git_prefix,
            std::slice::from_ref(&relative),
        )
        .map(|output| output.exit_code)
            == Some(0)
    {
        let entries: Vec<Value> = listed
            .entries
            .iter()
            .map(|entry| entry_value(entry, true))
            .collect();
        return Ok(json!({ "entries": entries, "truncated": false }));
    }
    let mut ignored = HashSet::new();
    for chunk in listed.entries.chunks(IGNORE_CHECK_CHUNK_SIZE) {
        let paths: Vec<String> = chunk.iter().map(|entry| entry.path.clone()).collect();
        let Some(output) = check_ignore(root, &git_root, &git_prefix, &paths) else {
            break;
        };
        if output.exit_code != 0 && output.exit_code != 1 {
            break;
        }
        for path in output.stdout.split('\0') {
            ignored.insert(format!(
                "{git_prefix}{}",
                path.strip_prefix("./").unwrap_or(path)
            ));
        }
    }
    let entries: Vec<Value> = listed
        .entries
        .iter()
        .map(|entry| entry_value(entry, ignored.contains(&entry.path)))
        .collect();
    Ok(json!({ "entries": entries, "truncated": false }))
}

/// `git check-ignore` over stdin, relative to the repository at `git_root`.
/// `./` avoids leading `:` pathspec magic.
fn check_ignore(
    root: &str,
    git_root: &str,
    git_prefix: &str,
    paths: &[String],
) -> Option<git::Output> {
    let mut stdin = Vec::new();
    for path in paths {
        stdin.extend_from_slice(b"./");
        stdin.extend_from_slice(path.get(git_prefix.len()..).unwrap_or_default().as_bytes());
        stdin.push(0);
    }
    git::run(git::Run {
        args: &[
            "-c",
            "core.fsmonitor=false",
            "check-ignore",
            "-z",
            "--stdin",
        ],
        cwd: &node::join(&[root, git_root]),
        stdin: Some(stdin),
        timeout: Duration::from_secs(10),
        max_output_bytes: 16 * 1024 * 1024,
        allow_non_zero_exit: true,
        env: &[],
    })
}

struct Listed {
    entries: Vec<Entry>,
    through_symlink: bool,
    nested_git_roots: Vec<String>,
}

fn read_children(root: &str, absolute: &str, relative_path: &str) -> Result<Listed, Defect> {
    let real_root = real_path(root).map_err(|error| Defect::fs(&error, "realpath", Some(root)))?;
    // `filesystem:read` covers the whole OS account, so links may lead out
    // of the root, but not onto a share or into `.git`.
    let is_listable = |resolved: &str| {
        if node::is_within_root(resolved, &real_root) {
            !node::relative(&real_root, resolved)
                .split('/')
                .any(|segment| segment == ".git")
        } else {
            !node::is_network_path(resolved)
                && !node::segments(resolved).any(|segment| segment == ".git")
        }
    };
    let directory =
        real_path(absolute).map_err(|error| Defect::fs(&error, "realpath", Some(absolute)))?;
    let relative = node::relative(&real_root, &directory);
    if !is_listable(&directory) || relative_path.split('/').any(|segment| segment == ".git") {
        return Err(Defect::new(
            "Error",
            "Directory must not be a network share or inside .git.",
        ));
    }
    let children = super::read_dir(&directory)
        .map_err(|error| Defect::fs(&error, "scandir", Some(&directory)))?;
    // Canonical ancestors are refused, so expanding every folder cannot
    // follow a cycle.
    let mut visited: Option<Vec<String>> = None;
    let mut entries = Vec::new();
    for child in children {
        let name = child.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let kind = match child.file_type() {
            Ok(kind) if kind.is_dir() => Some("directory"),
            Ok(kind) if kind.is_file() => Some("file"),
            Ok(kind) if kind.is_symlink() => {
                let Ok(resolved) = real_path(&node::join(&[&directory, &name])) else {
                    continue;
                };
                if !is_listable(&resolved) {
                    continue;
                }
                match std::fs::metadata(&resolved) {
                    Ok(stat) if stat.is_file() => Some("file"),
                    Ok(stat) if stat.is_dir() => {
                        if visited.is_none() {
                            let mut folders = vec![real_root.clone()];
                            let mut current = root.to_owned();
                            for segment in relative_path.split('/').filter(|s| !s.is_empty()) {
                                current = node::join(&[&current, segment]);
                                folders.push(real_path(&current).map_err(|error| {
                                    Defect::fs(&error, "realpath", Some(&current))
                                })?);
                            }
                            visited = Some(folders);
                        }
                        let cycles = visited.as_ref().is_some_and(|folders| {
                            folders
                                .iter()
                                .any(|folder| node::is_within_root(folder, &resolved))
                        });
                        (!cycles).then_some("directory")
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(kind) = kind {
            entries.push(Entry {
                path: if relative_path.is_empty() {
                    name
                } else {
                    format!("{relative_path}/{name}")
                },
                kind,
            });
        }
    }
    let segments: Vec<&str> = relative_path.split('/').filter(|s| !s.is_empty()).collect();
    let nested_git_roots = (1..=segments.len())
        .map(|count| segments[..count].join("/"))
        .filter(|candidate| {
            std::fs::symlink_metadata(node::join(&[root, candidate, ".git"])).is_ok()
        })
        .collect();
    Ok(Listed {
        entries,
        // Git refuses to classify paths beyond a symbolic link.
        through_symlink: relative != relative_path,
        nested_git_roots,
    })
}

pub fn list_ignored_files(reads: &Reads, payload: &Value) -> Outcome {
    let Some(fields) = Fields::of(payload) else {
        return Outcome::Unanswered;
    };
    let Some(cwd) = fields.trimmed_non_empty("cwd") else {
        return Outcome::Unanswered;
    };
    let Some(query) = fields
        .optional_trimmed("query")
        .filter(|query| query.is_none_or(|query| super::wire::js_length(query) <= 256))
    else {
        return Outcome::Unanswered;
    };
    let Some(home) = reads.home() else {
        return Outcome::Unanswered;
    };
    let root = match normalize_workspace_root(cwd, home) {
        None => return Outcome::Unanswered,
        Some(Err(error)) => return Outcome::Failure(list_entries_error(cwd, error.into())),
        Some(Ok(root)) => root,
    };
    // `--directory` reports a folder holding nothing but ignored files as one
    // `name/` entry, which is how `node_modules` and build output drop out.
    let output = git::run(git::Run {
        args: &[
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "--no-empty-directory",
            "-z",
        ],
        cwd: &root,
        stdin: None,
        timeout: Duration::from_secs(10),
        max_output_bytes: 4 * 1024 * 1024,
        allow_non_zero_exit: true,
        env: &[],
    });
    let Some(output) = output.filter(|output| output.exit_code == 0) else {
        return Outcome::Value(json!({ "files": [], "truncated": false }));
    };
    // Filtered before the cap, so files sorting past it stay reachable.
    let query = query.unwrap_or_default().to_lowercase();
    let mut paths: Vec<&str> = output
        .stdout
        .split('\0')
        .filter(|path| {
            !path.is_empty() && !path.ends_with('/') && path.to_lowercase().contains(&query)
        })
        .collect();
    paths.sort_by(|left, right| utf16_compare(left, right));
    let files: Vec<Value> = paths
        .iter()
        .take(IGNORED_FILES_LIMIT)
        .filter_map(|path| {
            // lstat: following a link could stall on a slow target.
            let stat = std::fs::symlink_metadata(node::join(&[&root, path])).ok()?;
            stat.is_file()
                .then(|| json!({ "path": path, "byteLength": stat.len() }))
        })
        .collect();
    Outcome::Value(json!({ "files": files, "truncated": paths.len() > IGNORED_FILES_LIMIT }))
}

/// JavaScript's default sort order: UTF-16 code units.
pub fn utf16_compare(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}
