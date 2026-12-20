//! Paths as Node's posix `path` module resolves them (`resolve`, `dirname`, `basename`), and
//! whether a path stays inside a root once links are followed.

use std::io::ErrorKind;

use crate::model::js::js_trim;

const SEP: &str = "/";

pub(super) fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
}

/// The path joined and resolved exactly as written; only the operating system may read it
/// differently.
pub(super) fn resolve_acp_permission_path(path: &str, cwd: Option<&str>) -> Option<String> {
    if js_trim(path).is_empty() {
        return None;
    }
    if is_absolute(path) {
        return Some(path.to_owned());
    }
    let cwd = cwd.filter(|cwd| !js_trim(cwd).is_empty())?;
    let sep = if cwd.ends_with(SEP) { "" } else { SEP };
    Some(format!("{cwd}{sep}{path}"))
}

/// Node's posix `normalizeString`.
pub(super) fn normalize_string(path: &str, allow_above_root: bool) -> String {
    let bytes = path.as_bytes();
    let mut res = String::new();
    let mut last_segment_length = 0usize;
    let mut last_slash: isize = -1;
    let mut dots: isize = 0;
    let mut code = 0u8;
    let mut i = 0usize;
    while i <= bytes.len() {
        if i < bytes.len() {
            code = bytes[i];
        } else if code == b'/' {
            break;
        } else {
            code = b'/';
        }
        if code == b'/' {
            if last_slash == i as isize - 1 || dots == 1 {
                // Nothing to do.
            } else if dots == 2 {
                let ends_in_dot_dot =
                    res.len() >= 2 && last_segment_length == 2 && res.ends_with("..");
                if !ends_in_dot_dot {
                    if res.len() > 2 {
                        match res.rfind('/') {
                            None => {
                                res.clear();
                                last_segment_length = 0;
                            }
                            Some(index) => {
                                res.truncate(index);
                                let last = res.rfind('/').map_or(-1, |at| at as isize);
                                last_segment_length = (res.len() as isize - 1 - last) as usize;
                            }
                        }
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    } else if !res.is_empty() {
                        res.clear();
                        last_segment_length = 0;
                        last_slash = i as isize;
                        dots = 0;
                        i += 1;
                        continue;
                    }
                }
                if allow_above_root {
                    res.push_str(if res.is_empty() { ".." } else { "/.." });
                    last_segment_length = 2;
                }
            } else {
                let segment = &path[(last_slash + 1) as usize..i];
                if res.is_empty() {
                    res.push_str(segment);
                } else {
                    res.push('/');
                    res.push_str(segment);
                }
                last_segment_length = (i as isize - last_slash - 1) as usize;
            }
            last_slash = i as isize;
            dots = 0;
        } else if code == b'.' && dots != -1 {
            dots += 1;
        } else {
            dots = -1;
        }
        i += 1;
    }
    res
}

/// Node's posix `path.resolve`.
pub(super) fn node_resolve(segments: &[&str]) -> String {
    let mut resolved = String::new();
    let mut absolute = false;
    let mut cwd = None;
    for index in (-1..segments.len() as isize).rev() {
        if absolute {
            break;
        }
        let path: &str = if index >= 0 {
            segments[index as usize]
        } else {
            cwd.insert(
                std::env::current_dir()
                    .map(|dir| dir.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            )
        };
        if path.is_empty() {
            continue;
        }
        resolved = format!("{path}/{resolved}");
        absolute = path.starts_with('/');
    }
    let normalized = normalize_string(&resolved, !absolute);
    if absolute {
        format!("/{normalized}")
    } else if normalized.is_empty() {
        ".".to_owned()
    } else {
        normalized
    }
}

/// Node's posix `path.dirname`.
pub(super) fn node_dirname(path: &str) -> &str {
    let bytes = path.as_bytes();
    if bytes.is_empty() {
        return ".";
    }
    let has_root = bytes[0] == b'/';
    let mut end = None;
    let mut matched_slash = true;
    for i in (1..bytes.len()).rev() {
        if bytes[i] == b'/' {
            if !matched_slash {
                end = Some(i);
                break;
            }
        } else {
            matched_slash = false;
        }
    }
    match end {
        None if has_root => "/",
        None => ".",
        Some(1) if has_root => "//",
        Some(end) => &path[..end],
    }
}

/// Node's posix `path.basename` without an extension.
pub(super) fn node_basename(path: &str) -> &str {
    let bytes = path.as_bytes();
    let mut start = 0;
    let mut end = None;
    let mut matched_slash = true;
    for i in (0..bytes.len()).rev() {
        if bytes[i] == b'/' {
            if !matched_slash {
                start = i + 1;
                break;
            }
        } else if end.is_none() {
            matched_slash = false;
            end = Some(i + 1);
        }
    }
    end.map_or("", |end| &path[start..end])
}

/// Whether `path` is `root` or inside it; both are resolved absolute paths. Node's
/// `path.relative(root, path)` names a path inside the root exactly when it neither is `..` nor
/// starts with `../`.
pub(super) fn acp_path_is_within_root(path: &str, root: &str) -> bool {
    let root = node_resolve(&[root]);
    let path = node_resolve(&[path]);
    path == root
        || root == "/"
        || path
            .strip_prefix(&root)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The path with its existing ancestors canonicalized, for symlink-aware checks of new paths; `None`
/// on any error but a missing file. realpath must resolve symlinks before `..`, since lexical
/// normalization can hide traversal.
///
/// Unlike upstream, a missing part that holds `..` is resolved again from the start: once an agent
/// creates the missing folders, `..` climbs back to a folder that exists, and the links below it
/// would otherwise go unread. The path resolved lexically holds no `..`, so this happens once.
pub(super) fn acp_canonical_path_for_containment(path: &str) -> Option<String> {
    let mut candidate = path.to_owned();
    let mut missing_suffix: Vec<String> = Vec::new();
    loop {
        match std::fs::canonicalize(&candidate) {
            Ok(real) => {
                let real = real.to_string_lossy().into_owned();
                let mut segments: Vec<&str> = vec![&real];
                segments.extend(missing_suffix.iter().map(String::as_str));
                let resolved = node_resolve(&segments);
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
        let parent = node_dirname(&candidate).to_owned();
        if parent == candidate {
            return None;
        }
        missing_suffix.insert(0, node_basename(&candidate).to_owned());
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
        let outside = std::fs::canonicalize(&outside).unwrap();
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
