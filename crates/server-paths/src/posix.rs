//! Node's `path.posix`.

use crate::fold;

pub fn is_separator(character: char) -> bool {
    character == '/'
}

/// Whether the OS takes a file's name as it is written, which only Windows
/// does not always do.
pub fn is_plain_name(_name: &str) -> bool {
    true
}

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
    let mut normalized = folded(path, absolute);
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

/// The segments of `path` folded and joined, without a leading separator.
fn folded(path: &str, absolute: bool) -> String {
    fold(path.split('/'), absolute).join("/")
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
/// `None` when no part is absolute.
pub fn resolve(parts: &[&str]) -> Option<String> {
    let start = parts.iter().rposition(|part| is_absolute(part))?;
    let joined = parts[start..]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    Some(format!("/{}", folded(&joined, true)))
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

/// `path.relative` between two absolute paths.
pub fn relative(from: &str, to: &str) -> String {
    crate::relative_segments(
        &fold(from.split('/'), true),
        &fold(to.split('/'), true),
        |left, right| left == right,
    )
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
        assert_eq!(resolve(&["/a/b/../c/./d/"]), Some("/a/c/d".to_owned()));
        assert_eq!(resolve(&["/a", "..", "..", "b"]), Some("/b".to_owned()));
        assert_eq!(resolve(&["a", "b"]), None);
        assert_eq!(dirname("/a/b/"), "/a");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(dirname("a"), ".");
        assert_eq!(basename("/a/b/"), "b");
        assert_eq!(relative("/a/b", "/a/c/d"), "../c/d");
        assert_eq!(relative("/a/b", "/a/b"), "");
        assert_eq!(relative("/", "/a"), "a");
        // A backslash is a character of a name here, and any name is taken as it is written.
        assert!(is_separator('/') && !is_separator('\\'));
        assert!(is_plain_name("nul") && is_plain_name("a. "));
        assert_eq!(normalize(r"/a/b\c"), r"/a/b\c");
        assert_eq!(relative("/a", r"/a/b\c"), r"b\c");
    }
}
