//! Node's `path` functions and `fs` error messages, which the answers the
//! reads port carry word for word. The paths are `tern-server-paths`', which
//! the crates below this one read too.

use std::io;

pub use tern_server_paths::{
    basename, dirname, expand_home, extname, is_absolute, is_explicit_relative_path,
    is_network_path, is_on_unknown_share, is_outside, is_separator, is_windows_absolute_path,
    is_windows_drive_path, is_within_root, join, normalize, relative, resolve, resolve_here,
    segments,
};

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
