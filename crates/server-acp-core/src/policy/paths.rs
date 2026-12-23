//! Whether a path a tool call names stays inside a root once links are followed, with the paths
//! read as Node's `path` module and the OS read them.

use std::io::ErrorKind;

use tern_server_paths::{
    basename, dirname, is_absolute, is_network_path, is_plain_name, is_separator,
    is_windows_drive_path, resolve_here, segments,
};

use crate::model::js::js_trim;

/// The path joined and resolved exactly as written; only the operating system may read it
/// differently.
pub(super) fn resolve_acp_permission_path(path: &str, cwd: Option<&str>) -> Option<String> {
    if js_trim(path).is_empty() {
        return None;
    }
    let cwd = cwd.filter(|cwd| !js_trim(cwd).is_empty());
    if cfg!(windows) && path.starts_with(is_separator) && !is_network_path(path) {
        // It names no drive, so it is on the one the agent works on, not this process's.
        let drive = cwd.filter(|cwd| is_windows_drive_path(cwd))?.get(..2)?;
        return Some(format!("{drive}{path}"));
    }
    if is_absolute(path) {
        return Some(path.to_owned());
    }
    let cwd = cwd?;
    let sep = if cwd.ends_with(is_separator) {
        ""
    } else {
        std::path::MAIN_SEPARATOR_STR
    };
    Some(format!("{cwd}{sep}{path}"))
}

/// Whether `path` is `root` or inside it; both are canonical absolute paths. The names are
/// compared exactly on Windows too: a canonical path has each name as the disk keeps it, and a
/// folder there can be told to tell cases apart.
pub(super) fn acp_path_is_within_root(path: &str, root: &str) -> bool {
    path.strip_prefix(root).is_some_and(|rest| {
        rest.is_empty() || root.ends_with(is_separator) || rest.starts_with(is_separator)
    })
}

/// The path with its existing ancestors canonicalized, for symlink-aware checks of new paths; `None`
/// on any error but a missing file. realpath must resolve symlinks before `..`, since lexical
/// normalization can hide traversal.
///
/// Unlike upstream, a missing part that holds `..` is resolved again from the start: once an agent
/// creates the missing folders, `..` climbs back to a folder that exists, and the links below it
/// would otherwise go unread. The path resolved lexically holds no `..`, so this happens once.
/// `None` as well for a missing name that Windows would create under another one.
pub(super) fn acp_canonical_path_for_containment(path: &str) -> Option<String> {
    let mut candidate = path.to_owned();
    let mut missing_suffix: Vec<String> = Vec::new();
    loop {
        match tern_server_paths::canonicalize(&candidate) {
            Ok(real) => {
                let real = real.to_string_lossy().into_owned();
                let mut segments: Vec<&str> = vec![&real];
                segments.extend(missing_suffix.iter().map(String::as_str));
                let resolved = resolve_here(&segments);
                if missing_suffix.iter().any(|segment| segment == "..") {
                    return acp_canonical_path_for_containment(&resolved);
                }
                return Some(resolved);
            }
            Err(error) if error.kind() != ErrorKind::NotFound => return None,
            Err(_) => {}
        }
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => return None,
            Err(error) if error.kind() != ErrorKind::NotFound => return None,
            Err(_) => {}
        }
        let parent = dirname(&candidate);
        if parent == candidate {
            return None;
        }
        // Reading each parent on its own would drop the space that ends its name.
        if !segments(&candidate).all(|name| matches!(name, "." | "..") || is_plain_name(name)) {
            return None;
        }
        missing_suffix.insert(0, basename(&candidate));
        candidate = parent;
    }
}

// Making a symlink on Windows needs Developer Mode or administrator rights.
#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::acp_canonical_path_for_containment;

    #[test]
    fn follows_links_that_parent_segments_past_a_missing_folder_reach() {
        let root = std::env::temp_dir().join(format!("tern-acp-paths-{}", std::process::id()));
        let workspace = root.join("workspace");
        let outside = root.join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let outside = tern_server_paths::canonicalize(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("link")).unwrap();
        let path = |rest: &str| format!("{}/{rest}", workspace.display());
        // `mkdir -p new` and then a write would land in `outside`.
        let escaped = acp_canonical_path_for_containment(&path("new/../link/file"));
        let plain = acp_canonical_path_for_containment(&path("new/file"));
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(escaped, Some(format!("{}/file", outside.display())));
        assert!(plain.is_some_and(|plain| plain.ends_with("/workspace/new/file")));
    }
}
