//! `projects.readFile`: a text file in a project, or anywhere on the host
//! by absolute path, up to 1 MiB.
//!
//! `filesystem:read` covers the whole OS account, so a workspace-relative
//! path may follow a link out of the root and an absolute path reads in
//! place; only a network path must stay inside the root. Upstream's own
//! state files are refused.

use std::io::Read;

use serde_json::{Map, Value};

use super::wire::{Defect, ErrorValue, Fields};
use super::{Outcome, Reads, ServerPaths, node, real_path};

const MAX_BYTES: u64 = 1024 * 1024;
const PATH_MAX_LENGTH: usize = 512;

struct Input<'a> {
    cwd: &'a str,
    relative_path: &'a str,
    allow_missing: bool,
}

fn decode(payload: &Value) -> Option<Input<'_>> {
    let fields = Fields::of(payload)?;
    let cwd = fields.trimmed_non_empty("cwd")?;
    // `Schema.NonEmptyString`: not trimmed.
    let relative_path = fields
        .string("relativePath")
        .filter(|path| !path.is_empty() && super::wire::js_length(path) <= PATH_MAX_LENGTH)?;
    let allow_missing = fields.optional_boolean("allowMissing")?.unwrap_or(false);
    Some(Input {
        cwd,
        relative_path,
        allow_missing,
    })
}

#[derive(Debug, Clone, Copy)]
enum Operation {
    RealpathWorkspaceRoot,
    RealpathTarget,
    Open,
    Stat,
    Read,
}

impl Operation {
    fn name(self) -> &'static str {
        match self {
            Self::RealpathWorkspaceRoot => "realpath-workspace-root",
            Self::RealpathTarget => "realpath-target",
            Self::Open => "open",
            Self::Stat => "stat",
            Self::Read => "read",
        }
    }
}

enum ReadError {
    OutsideRoot,
    Operation {
        operation: Operation,
        resolved_path: String,
        operation_path: String,
        cause: Defect,
    },
    PathEscape {
        resolved_root: String,
        resolved_path: String,
    },
    NotFile {
        resolved_path: String,
    },
    Binary {
        resolved_path: String,
    },
}

struct Target {
    relative_path: String,
    real_target_path: Option<String>,
    outside_root: bool,
}

pub fn answer(reads: &Reads, payload: &Value) -> Outcome {
    let Some(input) = decode(payload) else {
        return Outcome::Unanswered;
    };
    let (Some(home), Some(server)) = (reads.home(), reads.server_paths()) else {
        return Outcome::Unanswered;
    };
    match read(&input, home, server) {
        Some(Ok(value)) => Outcome::Value(value),
        Some(Err(error)) => Outcome::Failure(failure(&input, error)),
        None => Outcome::Unanswered,
    }
}

fn is_enoent(error: &std::io::Error) -> bool {
    node::error_code(error) == "ENOENT"
}

/// `None` when the answer would depend on upstream's working directory or
/// on WSL's path translation.
fn resolve_target(input: &Input<'_>, home: &str) -> Option<Result<Target, ReadError>> {
    let requested = input.relative_path;
    if cfg!(target_os = "linux") && node::is_windows_drive_path(requested) {
        return None;
    }
    let host_path = if requested.starts_with("~/") || requested.starts_with("~\\") {
        node::expand_home(requested, home)
    } else {
        requested.to_owned()
    };
    let cwd = node::resolve(&[input.cwd])?;
    if node::is_network_path(&host_path)
        && !node::is_within_root(&node::resolve(&[&host_path])?, &cwd)
    {
        return Some(Err(ReadError::OutsideRoot));
    }
    if node::is_absolute(&host_path) {
        // Others keep POSIX `link/..` semantics, which resolving first would
        // change.
        let absolute = if node::is_network_path(&host_path) {
            node::resolve(&[&host_path])?
        } else {
            host_path
        };
        let real = match real_path(&absolute) {
            Ok(real) => Some(real),
            Err(error) if input.allow_missing && is_enoent(&error) => None,
            Err(error) => {
                return Some(Err(ReadError::Operation {
                    operation: Operation::RealpathTarget,
                    resolved_path: absolute.clone(),
                    operation_path: absolute.clone(),
                    cause: Defect::fs(&error, "realpath", Some(&absolute)),
                }));
            }
        };
        return Some(Ok(Target {
            relative_path: requested.to_owned(),
            real_target_path: real,
            outside_root: false,
        }));
    }

    let (absolute, relative) = match within_root(&cwd, requested) {
        Some(target) => target,
        None => return Some(Err(ReadError::OutsideRoot)),
    };
    let real_root = match real_path(&cwd) {
        Ok(real) => real,
        // Storage cleanup removes idle worktrees but keeps their path.
        Err(error) if input.allow_missing && is_enoent(&error) => {
            return Some(Ok(Target {
                relative_path: relative,
                real_target_path: None,
                outside_root: false,
            }));
        }
        Err(error) => {
            return Some(Err(ReadError::Operation {
                operation: Operation::RealpathWorkspaceRoot,
                resolved_path: absolute,
                operation_path: input.cwd.to_owned(),
                cause: Defect::fs(&error, "realpath", Some(&cwd)),
            }));
        }
    };
    let (real_target, exists) = match resolve_existing(&absolute, input.allow_missing) {
        Ok(resolved) => resolved,
        Err(cause) => {
            return Some(Err(ReadError::Operation {
                operation: Operation::RealpathTarget,
                resolved_path: absolute.clone(),
                operation_path: absolute,
                cause,
            }));
        }
    };
    // A link out of the workspace reads like an absolute path would.
    let relative_to_root = node::relative(&real_root, &real_target);
    let outside_root = node::is_outside(&relative_to_root);
    if outside_root && node::is_network_path(&real_target) {
        return Some(Err(ReadError::PathEscape {
            resolved_root: real_root,
            resolved_path: real_target,
        }));
    }
    Some(Ok(Target {
        relative_path: relative,
        real_target_path: exists.then_some(real_target),
        outside_root,
    }))
}

/// Upstream's `resolveRelativePathWithinRoot`: the absolute path and the
/// path relative to the root, or `None` for a path outside it.
pub fn within_root(root: &str, relative_path: &str) -> Option<(String, String)> {
    if node::is_absolute(relative_path) {
        return None;
    }
    let absolute = node::resolve(&[root, relative_path])?;
    let relative = node::relative(root, &absolute);
    if relative.is_empty() || relative == "." || node::is_outside(&relative) {
        return None;
    }
    Some((absolute, relative))
}

/// The real path of `absolute`, or with `allow_missing` of its nearest
/// existing ancestor with the rest appended. An entry that exists but
/// cannot resolve is a dangling link, not absence.
fn resolve_existing(absolute: &str, allow_missing: bool) -> Result<(String, bool), Defect> {
    let mut candidate = absolute.to_owned();
    loop {
        match real_path(&candidate) {
            Ok(real) => {
                let rest = node::relative(&candidate, absolute);
                return Ok((node::join(&[&real, &rest]), candidate == absolute));
            }
            Err(error) => {
                let realpath_error = Defect::fs(&error, "realpath", Some(&candidate));
                if !allow_missing || !is_enoent(&error) {
                    return Err(realpath_error);
                }
                let exists = match std::fs::symlink_metadata(&candidate) {
                    Ok(_) => true,
                    Err(lstat) if is_enoent(&lstat) => false,
                    Err(lstat) => return Err(Defect::fs(&lstat, "lstat", Some(&candidate))),
                };
                let parent = node::dirname(&candidate);
                if exists || parent == candidate {
                    return Err(realpath_error);
                }
                candidate = parent;
            }
        }
    }
}

fn read(input: &Input<'_>, home: &str, server: &ServerPaths) -> Option<Result<Value, ReadError>> {
    let target = match resolve_target(input, home)? {
        Ok(target) => target,
        Err(error) => return Some(Err(error)),
    };
    let absent = || {
        let mut value = Map::new();
        value.insert(
            "relativePath".to_owned(),
            Value::from(target.relative_path.clone()),
        );
        value.insert("contents".to_owned(), Value::from(""));
        value.insert("byteLength".to_owned(), Value::from(0));
        value.insert("truncated".to_owned(), Value::from(false));
        value.insert("exists".to_owned(), Value::from(false));
        Value::Object(value)
    };
    let Some(real) = target.real_target_path.clone() else {
        return Some(Ok(absent()));
    };
    if server.is_internal(&real) {
        return Some(Err(ReadError::OutsideRoot));
    }
    let operation_error = |operation: Operation, cause: Defect| ReadError::Operation {
        operation,
        resolved_path: real.clone(),
        operation_path: real.clone(),
        cause,
    };
    // A non-blocking open keeps a FIFO from hanging before stat rejects it.
    let mut file = {
        match crate::platform::open_for_reading(&real) {
            Ok(file) => file,
            Err(error) if input.allow_missing && is_enoent(&error) => return Some(Ok(absent())),
            Err(error) => {
                let cause = Defect::fs(&error, "open", Some(&real));
                return Some(Err(operation_error(Operation::Open, cause)));
            }
        }
    };
    let stat = match file.metadata() {
        Ok(stat) => stat,
        Err(error) => {
            let cause = Defect::fs(&error, "fstat", None);
            return Some(Err(operation_error(Operation::Stat, cause)));
        }
    };
    if !stat.is_file() {
        return Some(Err(ReadError::NotFile {
            resolved_path: real,
        }));
    }
    let size = stat.len();
    let to_read = size.min(MAX_BYTES) as usize;
    let mut bytes = vec![0u8; to_read];
    let mut offset = 0;
    while offset < to_read {
        match file.read(&mut bytes[offset..]) {
            Ok(0) => break,
            Ok(read) => offset += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                let cause = Defect::fs(&error, "read", None);
                return Some(Err(operation_error(Operation::Read, cause)));
            }
        }
    }
    bytes.truncate(offset);
    let truncated = size > MAX_BYTES;
    let Some(contents) = decode_text(&bytes, truncated) else {
        return Some(Err(ReadError::Binary {
            resolved_path: real,
        }));
    };
    let mut value = Map::new();
    value.insert("relativePath".to_owned(), Value::from(target.relative_path));
    value.insert("contents".to_owned(), Value::from(contents));
    value.insert("byteLength".to_owned(), Value::from(size));
    value.insert("truncated".to_owned(), Value::from(truncated));
    if target.outside_root {
        value.insert("readOnly".to_owned(), Value::from(true));
    }
    Some(Ok(Value::Object(value)))
}

/// Text as a fatal `TextDecoder` reads it: `None` for a NUL byte or invalid
/// UTF-8, since U+FFFD contents would corrupt the file on save. A character
/// the byte limit split is dropped, and a leading BOM is not part of the
/// text.
pub fn decode_text(bytes: &[u8], truncated: bool) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) if truncated && error.error_len().is_none() => {
            std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?
        }
        Err(_) => return None,
    };
    Some(text.strip_prefix('\u{feff}').unwrap_or(text).to_owned())
}

fn failure(input: &Input<'_>, error: ReadError) -> Value {
    let cwd = input.cwd;
    let relative_path = input.relative_path;
    let base = ErrorValue::new("ProjectReadFileError")
        .field("cwd", cwd)
        .field("relativePath", relative_path);
    let message = format!("Failed to read workspace file '{relative_path}' in '{cwd}'.");
    match error {
        ReadError::OutsideRoot => base
            .field("failure", "workspace_path_outside_root")
            .field("message", message)
            .cause(&Defect::new(
                "WorkspacePathOutsideRootError",
                format!("Workspace file path must be relative to the project root: {relative_path}"),
            ))
            .build(),
        ReadError::Operation {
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
        ReadError::PathEscape {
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
        ReadError::NotFile { resolved_path } => base
            .field("failure", "path_not_file")
            .field("resolvedPath", resolved_path.clone())
            .field("message", message)
            .cause(&Defect::new(
                "WorkspacePathNotFileError",
                format!(
                    "Workspace path '{relative_path}' in '{cwd}' is not a file: {resolved_path}"
                ),
            ))
            .build(),
        ReadError::Binary { resolved_path } => base
            .field("failure", "binary_file")
            .field("resolvedPath", resolved_path)
            .field("message", message)
            .cause(&Defect::new(
                "WorkspaceBinaryFileError",
                format!(
                    "Workspace file '{relative_path}' in '{cwd}' is binary and cannot be previewed as text."
                ),
            ))
            .build(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_server_paths::testing::local;

    #[test]
    fn text_decodes_as_a_fatal_streaming_decoder_does() {
        assert_eq!(decode_text(b"\xef\xbb\xbfhi", false).as_deref(), Some("hi"));
        assert_eq!(decode_text(b"a\0b", false), None);
        assert_eq!(decode_text(b"caf\xe9 x", false), None);
        assert_eq!(decode_text(b"ok \xc3", true).as_deref(), Some("ok "));
        assert_eq!(decode_text(b"ok \xc3", false), None);
        assert_eq!(decode_text(b"bad \xc3 x", true), None);
    }

    #[test]
    fn paths_must_stay_under_the_root() {
        let root = local("/r");
        assert_eq!(
            within_root(&root, "a/../b"),
            Some((local("/r/b"), "b".to_owned()))
        );
        assert_eq!(within_root(&root, "."), None);
        assert_eq!(within_root(&root, "../r2/x"), None);
        assert_eq!(within_root(&root, &local("/r/a")), None);
        assert_eq!(
            within_root(&root, "..a"),
            Some((local("/r/..a"), "..a".to_owned()))
        );
    }
}
