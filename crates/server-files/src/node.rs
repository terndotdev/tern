//! Node's POSIX `path` functions and `fs` error messages, which the answers
//! the reads port carry word for word.
//!
//! Paths are strings, as in Node: a request names them in JSON, and an
//! answer echoes them back as they were resolved.

use std::io;

/// `path.isAbsolute`.
pub fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

/// `path.normalize`: folds `.`, `..` and repeated separators, keeping one
/// trailing separator.
pub fn normalize(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = is_absolute(path);
    let trailing = path.ends_with('/');
    let mut normalized = fold(path, absolute);
    if normalized.is_empty() && !absolute {
        normalized.push('.');
    }
    if trailing && !normalized.is_empty() && !normalized.ends_with('/') {
        normalized.push('/');
    }
    if absolute {
        format!("/{normalized}")
    } else {
        normalized
    }
}

/// The segments of `path` with `.` and `..` folded, joined by `/`, without a
/// leading separator. `..` above an absolute root is dropped.
fn fold(path: &str, absolute: bool) -> String {
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.last().is_some_and(|last| *last != "..") {
                    segments.pop();
                } else if !absolute {
                    segments.push("..");
                }
            }
            segment => segments.push(segment),
        }
    }
    segments.join("/")
}

/// `path.join`.
pub fn join(parts: &[&str]) -> String {
    let joined = parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    if joined.is_empty() {
        ".".to_owned()
    } else {
        normalize(&joined)
    }
}

/// `path.resolve` from an absolute base: later absolute parts restart it.
/// Returns `None` when no part is absolute, since Node would then resolve
/// against the process's working directory.
pub fn resolve(parts: &[&str]) -> Option<String> {
    let start = parts.iter().rposition(|part| is_absolute(part))?;
    let joined = parts[start..]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    Some(format!("/{}", fold(&joined, true)))
}

/// `path.dirname`.
pub fn dirname(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let absolute = is_absolute(path);
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_owned();
    }
    match trimmed.rfind('/') {
        None => ".".to_owned(),
        Some(index) => {
            let parent = trimmed[..index].trim_end_matches('/');
            if parent.is_empty() {
                if absolute { "/" } else { "." }.to_owned()
            } else {
                parent.to_owned()
            }
        }
    }
}

/// `path.basename`.
pub fn basename(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(index) => trimmed[index + 1..].to_owned(),
        None => trimmed.to_owned(),
    }
}

/// `path.extname`.
pub fn extname(path: &str) -> String {
    let base = basename(path);
    let bytes = base.as_bytes();
    // A leading dot names a hidden file, not an extension.
    let start = bytes
        .iter()
        .position(|byte| *byte != b'.')
        .unwrap_or(bytes.len());
    match base[start..].rfind('.') {
        Some(index) => base[start + index..].to_owned(),
        None => String::new(),
    }
}

/// `path.relative` between two absolute paths.
pub fn relative(from: &str, to: &str) -> String {
    let from = fold(from, true);
    let to = fold(to, true);
    if from == to {
        return String::new();
    }
    let from: Vec<&str> = from.split('/').filter(|part| !part.is_empty()).collect();
    let to: Vec<&str> = to.split('/').filter(|part| !part.is_empty()).collect();
    let common = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    let mut parts: Vec<&str> = vec![".."; from.len() - common];
    parts.extend(&to[common..]);
    parts.join("/")
}

/// Whether `candidate` is `root` or inside it, as upstream's `isWithinRoot`.
pub fn is_within_root(candidate: &str, root: &str) -> bool {
    let relative = relative(root, candidate);
    relative.is_empty() || !(relative == ".." || relative.starts_with("../"))
}

/// `expandHomePath`: `~` and `~/…` name the home folder.
pub fn expand_home(value: &str, home: &str) -> String {
    if value == "~" {
        return home.to_owned();
    }
    match value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        Some(rest) => join(&[home, rest]),
        None => value.to_owned(),
    }
}

/// Two leading separators name a UNC or device path on Windows.
pub fn is_network_path(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('/' | '\\'), Some('/' | '\\'))
    )
}

/// `C:`, `C:\…` or `C:/…`.
pub fn is_windows_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/' || bytes[2] == b'\\')
}

pub fn is_windows_absolute_path(value: &str) -> bool {
    value.starts_with("\\\\") || is_windows_drive_path(value)
}

/// `.`, `..`, or a path starting with either and a separator.
pub fn is_explicit_relative_path(value: &str) -> bool {
    value == "."
        || value == ".."
        || ["./", "../", ".\\", "..\\"]
            .iter()
            .any(|prefix| value.starts_with(prefix))
}

/// An `fs` error as Node writes it, such as
/// `ENOENT: no such file or directory, realpath '/x'`.
pub fn fs_error_message(error: &io::Error, syscall: &str, path: Option<&str>) -> String {
    let (code, description) = errno(error);
    match path {
        Some(path) => format!("{code}: {description}, {syscall} '{path}'"),
        None => format!("{code}: {description}, {syscall}"),
    }
}

/// The errno code name of an `fs` error, such as `ENOENT`.
pub fn error_code(error: &io::Error) -> &'static str {
    errno(error).0
}

/// libuv's code name and description for an OS error.
fn errno(error: &io::Error) -> (&'static str, &'static str) {
    let Some(raw) = error.raw_os_error() else {
        return ("UNKNOWN", "unknown error");
    };
    let name = crate::platform::error_name(raw);
    (name, crate::platform::error_description(name))
}

/// `String.prototype.length`: the UTF-16 code units in `text`.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_resolve_as_node_resolves_them() {
        assert_eq!(normalize("/a//b/./c/../d/"), "/a/b/d/");
        assert_eq!(normalize("a/../.."), "..");
        assert_eq!(normalize(""), ".");
        assert_eq!(join(&["/a", "b/", ""]), "/a/b/");
        assert_eq!(join(&["/a", "../.."]), "/");
        assert_eq!(resolve(&["/a/b", "../c/"]), Some("/a/c".to_owned()));
        assert_eq!(resolve(&["/a", "/b", "c"]), Some("/b/c".to_owned()));
        assert_eq!(resolve(&["a", "b"]), None);
        assert_eq!(dirname("/a/b/"), "/a");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(dirname("a"), ".");
        assert_eq!(basename("/a/b/"), "b");
        assert_eq!(extname("/a/.bashrc"), "");
        assert_eq!(extname("/a/b.tar.gz"), ".gz");
        assert_eq!(extname("/a/b."), ".");
        assert_eq!(relative("/a/b", "/a/c/d"), "../c/d");
        assert_eq!(relative("/a/b", "/a/b"), "");
        assert_eq!(relative("/", "/a"), "a");
        assert!(is_within_root("/a/b", "/a"));
        assert!(!is_within_root("/ab", "/a"));
        assert!(is_within_root("/a/..b", "/a"));
    }

    #[test]
    fn home_and_windows_paths_read_as_upstream_reads_them() {
        assert_eq!(expand_home("~", "/h"), "/h");
        assert_eq!(expand_home("~/x/", "/h"), "/h/x/");
        assert_eq!(expand_home("~x", "/h"), "~x");
        assert!(is_network_path("\\/host"));
        assert!(!is_network_path("/host"));
        assert!(is_windows_absolute_path("C:"));
        assert!(is_windows_absolute_path("c:\\x"));
        assert!(!is_windows_absolute_path("C:x"));
        assert!(is_explicit_relative_path(".\\x"));
        assert!(!is_explicit_relative_path(".x"));
    }

    #[test]
    fn fs_errors_read_as_node_writes_them() {
        let error = std::fs::read_dir(std::env::temp_dir().join("tern-no-such-folder").join("x"))
            .unwrap_err();
        assert_eq!(
            fs_error_message(&error, "scandir", Some("/x")),
            "ENOENT: no such file or directory, scandir '/x'"
        );
        let error = io::Error::other("no errno");
        assert_eq!(
            fs_error_message(&error, "read", None),
            "UNKNOWN: unknown error, read"
        );
    }
}
