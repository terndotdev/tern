//! Paths on the computer a server runs on, whose OS may be another than this
//! one's. Windows starts an absolute path with a drive, `C:\`, or a computer,
//! `\\computer\share`, and reads `/` as `\`. A path relative to a folder has
//! `/` between its names on every OS.
//!
//! Ported from the path helpers in
//! `upstream/packages/client-runtime/src/state/projects.ts`.

/// Whether `path` starts as an absolute path of Windows does. `C:` alone is
/// the drive.
pub fn is_windows(path: &str) -> bool {
    match path.as_bytes() {
        [b'\\', b'\\', ..] => true,
        [drive, b':'] | [drive, b':', b'\\' | b'/', ..] => drive.is_ascii_alphabetic(),
        _ => false,
    }
}

pub fn is_absolute(path: &str) -> bool {
    path.starts_with('/') || is_windows(path)
}

/// What goes between the names of the absolute `path`.
fn separator(path: &str) -> &'static str {
    if is_windows(path) { "\\" } else { "/" }
}

/// `path` as its OS writes it: Windows takes `/` too, and writes `\`.
pub fn written(path: &str) -> String {
    path.replace('/', separator(path))
}

/// What the absolute `path` starts from, such as `/` or `C:\`, and the names
/// after it.
fn split(path: &str) -> Option<(String, Vec<&str>)> {
    if !is_windows(path) {
        let names = path.strip_prefix('/')?.split('/');
        return Some((
            "/".to_owned(),
            names.filter(|name| !name.is_empty()).collect(),
        ));
    }
    let mut names = path.split(['\\', '/']).filter(|name| !name.is_empty());
    let root = if path.starts_with('\\') {
        format!(r"\\{}\{}\", names.next()?, names.next()?)
    } else {
        format!(r"{}\", names.next()?)
    };
    Some((root, names.collect()))
}

/// The last name of `path`, or `None` for one that has none, such as `/`.
pub fn name(path: &str) -> Option<&str> {
    match split(path) {
        Some((_, mut names)) => names.pop(),
        None => path.rsplit('/').find(|name| !name.is_empty()),
    }
}

/// The folder above the absolute `path`, which ends in a separator, or `None`
/// at the top.
pub fn parent(path: &str) -> Option<String> {
    let (root, mut names) = split(path)?;
    names.pop()?;
    let separator = separator(path);
    let ends = if names.is_empty() { "" } else { separator };
    Some(format!("{root}{}{ends}", names.join(separator)))
}

/// `relative` in the folder `folder`.
pub fn join(folder: &str, relative: &str) -> String {
    let separator = separator(folder);
    let folder = written(folder);
    let folder = folder.trim_end_matches(separator);
    format!("{folder}{separator}{}", relative.replace('/', separator))
}

/// `path` from inside `folder`, or `None` when it is not inside it. Windows
/// knows a name in any case.
pub fn relative(path: &str, folder: &str) -> Option<String> {
    let separator = separator(folder);
    let (path, folder) = (written(path), written(folder));
    let folder = folder.trim_end_matches(separator);
    let same = path.get(..folder.len()).is_some_and(|start| {
        start == folder || is_windows(folder) && start.to_lowercase() == folder.to_lowercase()
    });
    let rest = path.get(folder.len()..).filter(|_| same)?;
    let rest = rest.strip_prefix(separator)?.trim_start_matches(separator);
    (!rest.is_empty()).then(|| rest.replace(separator, "/"))
}

/// Whether `path` lies inside `folder`, both absolute, once `.` and `..` are
/// resolved. The folder itself is not inside it.
pub fn is_inside(path: &str, folder: &str) -> bool {
    let (Some((from, target)), Some((root, folder))) = (resolved(path), resolved(folder)) else {
        return false;
    };
    from == root && target.len() > folder.len() && target.starts_with(&folder)
}

/// [`split`] with `.` and `..` resolved, in the one case Windows compares by.
fn resolved(path: &str) -> Option<(String, Vec<String>)> {
    let compared = |text: &str| {
        if is_windows(path) {
            text.to_lowercase()
        } else {
            text.to_owned()
        }
    };
    let (root, names) = split(path)?;
    let mut resolved = Vec::new();
    for name in names {
        match name {
            "." => {}
            ".." => {
                resolved.pop();
            }
            name => resolved.push(compared(name)),
        }
    }
    Some((compared(&root), resolved))
}

/// `folder` as two are compared, without the separators it ends with:
/// Windows writes one in either case.
pub fn key(folder: &str) -> String {
    let folder = folder.trim();
    let (written, separator) = (written(folder), separator(folder));
    let without = written.trim_end_matches(separator);
    if is_windows(folder) {
        without.to_lowercase()
    } else if without.is_empty() && !written.is_empty() {
        separator.to_owned()
    } else {
        without.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_read_as_its_own_os_writes_it() {
        for path in ["/", "/w", r"C:\w", "c:/w", "C:", r"\\nas\share"] {
            assert!(is_absolute(path), "{path}");
        }
        for path in ["", "w", "~/w", "C:w", "1:/w", r"w\a", "https://w"] {
            assert!(!is_absolute(path), "{path}");
        }
        assert_eq!(written("C:/w/a.rs"), r"C:\w\a.rs");
        // A name may hold a `\` elsewhere.
        assert_eq!(written(r"/w/a\b"), r"/w/a\b");
        assert_eq!(name(r"/w/a\b"), Some(r"a\b"));
        assert_eq!(name(r"C:\w\a.rs"), Some("a.rs"));
        assert_eq!(name("/w/p/"), Some("p"));
        assert_eq!(name("src/a.rs"), Some("a.rs"));
        assert_eq!(name("~"), Some("~"));
        for top in ["/", r"C:\", "C:", r"\\nas\share"] {
            assert_eq!((name(top), parent(top)), (None, None), "{top}");
        }
        assert_eq!(parent(r"C:\w\a").as_deref(), Some(r"C:\w\"));
        assert_eq!(parent(r"C:\w\").as_deref(), Some(r"C:\"));
        assert_eq!(parent(r"\\nas\share\w").as_deref(), Some(r"\\nas\share\"));
        assert_eq!(parent("/w/a/").as_deref(), Some("/w/"));
    }

    #[test]
    fn a_path_in_a_folder_is_found_again() {
        for (folder, path) in [
            ("/w/p", "/w/p/src/a.rs"),
            ("/", "/src/a.rs"),
            (r"C:\w\p", r"C:\w\p\src\a.rs"),
            (r"C:\", r"C:\src\a.rs"),
            (r"\\nas\share", r"\\nas\share\src\a.rs"),
        ] {
            assert_eq!(join(folder, "src/a.rs"), path);
            assert_eq!(relative(path, folder).as_deref(), Some("src/a.rs"));
            assert!(is_inside(path, folder), "{path}");
            assert_eq!(relative(folder, folder), None);
            assert!(!is_inside(folder, folder), "{folder}");
        }
        let from_link = relative("c:/W/p/src/a.rs", r"C:\w\p\");
        assert_eq!(from_link.as_deref(), Some("src/a.rs"));
        for (path, folder) in [
            ("/w/pp/a.rs", "/w/p"),
            ("/W/p/a.rs", "/w/p"),
            (r"C:\w\pp\a.rs", r"C:\w\p"),
            (r"D:\w\p\a.rs", r"C:\w\p"),
            ("a.rs", "/w/p"),
        ] {
            assert_eq!(relative(path, folder), None, "{path}");
            assert!(!is_inside(path, folder), "{path}");
        }
        assert!(!is_inside(r"C:\w\p\..\a.rs", r"C:\w\p"));
        assert!(is_inside("/w/x/../p/./a.rs", "/w/p"));
    }

    #[test]
    fn folders_compare_as_their_os_compares_them() {
        assert_eq!(key(" /w/p/ "), "/w/p");
        assert_eq!(key("/"), "/");
        assert_eq!(key(""), "");
        assert_ne!(key("/w/P"), key("/w/p"));
        assert_eq!(key(r"C:\w\P\"), key("c:/w/p"));
    }
}
