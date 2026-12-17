//! The agent's `fs/read_text_file` requests, which tern serves from the session's folder and the
//! attachments folder only, ported from upstream's `AntigravityClientFiles.ts`.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use tern_server_acp_core::rpc::AcpError;

const CLIENT_FILE_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// `path.resolve`: the path made absolute against `base` and the process's folder, its `.` and
/// `..` parts resolved without reading the disk.
fn resolve(base: Option<&str>, path: &str) -> PathBuf {
    let mut joined = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    if let Some(base) = base {
        joined.push(base);
    }
    joined.push(path);
    let mut resolved = PathBuf::from("/");
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(part) => resolved.push(part),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    resolved
}

/// Whether something sits at `path`, even a dangling link. An entry that cannot be checked counts
/// as there, as upstream's `orElseSucceed(() => true)` does.
fn entry_exists(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

/// `resolveClientFilePath`: resolves every link, the last part's too, before checking the path is
/// inside an allowed root.
fn resolve_client_file_path(
    cwd: Option<&str>,
    allowed_roots: &[String],
    request_path: &str,
) -> Result<PathBuf, AcpError> {
    let outside = || {
        AcpError::invalid_params(format!(
            "Path '{request_path}' is outside the session workspace."
        ))
    };
    let resolved = if Path::new(request_path).is_absolute() {
        resolve(None, request_path)
    } else if let Some(cwd) = cwd {
        resolve(Some(cwd), request_path)
    } else {
        return Err(outside());
    };
    // Canonicalize the deepest existing ancestor, so a link above missing folders cannot escape.
    let mut candidate = resolved;
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let real = loop {
        if let Ok(canonical) = std::fs::canonicalize(&candidate) {
            break missing
                .iter()
                .rev()
                .fold(canonical, |path, part| path.join(part));
        }
        // Walk up only past missing entries, never dangling or unreadable links.
        let (Some(parent), Some(name)) = (candidate.parent(), candidate.file_name()) else {
            return Err(outside());
        };
        if entry_exists(&candidate) {
            return Err(outside());
        }
        missing.push(name.to_owned());
        candidate = parent.to_path_buf();
    };
    let inside = allowed_roots.iter().any(|root| {
        let root = std::fs::canonicalize(root).unwrap_or_else(|_| PathBuf::from(root));
        real.starts_with(root)
    });
    if inside { Ok(real) } else { Err(outside()) }
}

/// `TextDecoder("utf-8", { fatal: true })`: strict UTF-8, its byte order mark dropped.
pub(crate) fn decode_utf8(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.strip_prefix('\u{FEFF}').unwrap_or(text).to_owned())
}

/// A `line` or `limit` of the request, `None` when absent or null.
fn request_number(request: &Value, key: &str) -> Option<i64> {
    request
        .get(key)
        .and_then(Value::as_f64)
        .map(|number| number as i64)
}

/// `Array.prototype.slice(start, end)`'s index for `end`.
fn js_slice_end(end: i64, length: usize) -> usize {
    let length = length as i64;
    (if end < 0 {
        (length + end).max(0)
    } else {
        end.min(length)
    }) as usize
}

/// `readAntigravityClientTextFile`: the `fs/read_text_file` response, from inside `cwd` or an
/// allowed root. `request` is the request's params as sent.
pub fn read_antigravity_client_text_file(
    request: &Value,
    cwd: Option<&str>,
    allowed_roots: &[String],
) -> Result<Value, AcpError> {
    let request_path = request["path"].as_str().unwrap_or("");
    let file_path = resolve_client_file_path(cwd, allowed_roots, request_path)?;
    let metadata = std::fs::metadata(&file_path).map_err(|_| {
        // `AcpRequestError.resourceNotFound`.
        AcpError::code(-32002, format!("File '{request_path}' not found."))
    })?;
    if !metadata.is_file() || metadata.len() > CLIENT_FILE_MAX_BYTES {
        return Err(AcpError::invalid_params(format!(
            "File '{request_path}' is not a readable text file under {CLIENT_FILE_MAX_BYTES} bytes."
        )));
    }
    let bytes = std::fs::read(&file_path)
        .map_err(|_| AcpError::internal(format!("Could not read '{request_path}'.")))?;
    let text = decode_utf8(&bytes).ok_or_else(|| {
        AcpError::invalid_params(format!("File '{request_path}' is not a UTF-8 text file."))
    })?;
    if text.contains('\0') {
        return Err(AcpError::invalid_params(format!(
            "File '{request_path}' contains binary data."
        )));
    }
    let line = request_number(request, "line");
    let limit = request_number(request, "limit");
    if line.is_none() && limit.is_none() {
        return Ok(json!({ "content": text }));
    }
    // ACP lines are 1-indexed. `limit` is a line count.
    let lines: Vec<&str> = text.split('\n').collect();
    let start = (line.unwrap_or(1) - 1).max(0);
    let end = limit.map_or(lines.len() as i64, |limit| {
        (lines.len() as i64).min(start + limit)
    });
    let start = (start as usize).min(lines.len());
    let end = js_slice_end(end, lines.len());
    let content = if start < end {
        lines[start..end].join("\n")
    } else {
        String::new()
    };
    Ok(json!({ "content": content }))
}
