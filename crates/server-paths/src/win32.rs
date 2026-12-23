//! Node's `path.win32`, with two spellings settled so one folder has one: a
//! drive letter is upper case, as the file system answers it, and a `\\?\`
//! path is written without its prefix where that names the same file.

use std::borrow::Cow;

use crate::fold;

pub fn is_separator(character: char) -> bool {
    matches!(character, '/' | '\\')
}

/// A path's parts: what it starts from, and what it names from there.
struct Parsed<'a> {
    /// `C:`, `\\server\share`, or nothing.
    device: String,
    /// Whether it starts at the device's root. `C:a` does not.
    absolute: bool,
    /// The bytes the device and the root's separator take.
    root: usize,
    /// What follows them.
    tail: &'a str,
}

fn parse(path: &str) -> Parsed<'_> {
    let parsed = |device: String, end: usize, share: bool| {
        let separated = path[end..].starts_with(is_separator);
        let root = end + usize::from(separated);
        Parsed {
            device,
            absolute: separated || share,
            root,
            tail: &path[root..],
        }
    };
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return parsed(path[..2].to_ascii_uppercase(), 2, false);
    }
    match share(path) {
        Some((device, end)) => parsed(device, end, true),
        None => parsed(String::new(), 0, false),
    }
}

/// The `\\server\share` a path starts with, and where it ends.
fn share(path: &str) -> Option<(String, usize)> {
    let rest = path
        .strip_prefix(is_separator)?
        .strip_prefix(is_separator)?;
    let server = &rest[..rest.find(is_separator)?];
    let after = rest[server.len()..].trim_start_matches(is_separator);
    let share = &after[..after.find(is_separator).unwrap_or(after.len())];
    if server.is_empty() || share.is_empty() {
        return None;
    }
    let end = path.len() - after.len() + share.len();
    Some((format!(r"\\{server}\{share}"), end))
}

/// Whether `path` is on a network share, however it is written.
#[cfg(windows)]
pub fn on_share(path: &str) -> bool {
    share(&plain(path)).is_some_and(|(device, _)| !device.starts_with(r"\\?\"))
}

/// Whether two names or devices are one to Windows, in any case.
fn same(left: &str, right: &str) -> bool {
    left == right || left.to_lowercase() == right.to_lowercase()
}

/// `path.isAbsolute`. `\a` counts, though it names no drive.
pub fn is_absolute(path: &str) -> bool {
    parse(path).absolute
}

/// `path.normalize`: folds `.`, `..` and repeated separators, keeping one
/// trailing separator, and writes each one as `\`.
pub fn normalize(path: &str) -> String {
    let path = &*plain(path);
    if path.is_empty() {
        return ".".to_owned();
    }
    let Parsed {
        device,
        absolute,
        tail,
        ..
    } = parse(path);
    let mut folded = fold(tail.split(is_separator), absolute).join(r"\");
    if folded.is_empty() && !absolute {
        folded.push('.');
    }
    if !folded.is_empty() && path.ends_with(is_separator) {
        folded.push('\\');
    }
    let root = if absolute { r"\" } else { "" };
    format!("{device}{root}{folded}")
}

/// `path.join`.
pub fn join(parts: &[&str]) -> String {
    let mut parts = parts.iter().copied().filter(|part| !part.is_empty());
    let Some(first) = parts.next() else {
        return ".".to_owned();
    };
    let joined = std::iter::once(first)
        .chain(parts)
        .collect::<Vec<_>>()
        .join(r"\");
    // `\` joined to names must not read as a network share.
    if share(first).is_none() && !first.starts_with(r"\\?\") && share(&joined).is_some() {
        return normalize(&format!(r"\{}", joined.trim_start_matches(is_separator)));
    }
    normalize(&joined)
}

/// `path.resolve` from an absolute base: later absolute parts restart it,
/// and a part on another drive is left out. A path without a drive is on
/// `drive`. `None` when no part is absolute.
pub fn resolve(parts: &[&str], drive: &str) -> Option<String> {
    let mut device = String::new();
    let mut absolute = false;
    let mut tails = Vec::new();
    for part in parts.iter().rev().filter(|part| !part.is_empty()) {
        let part = plain(part);
        let parsed = parse(&part);
        if !parsed.device.is_empty() {
            if device.is_empty() {
                device = parsed.device;
            } else if !same(&device, &parsed.device) {
                continue;
            }
        }
        if !absolute {
            tails.push(parsed.tail.to_owned());
            absolute = parsed.absolute;
        }
        if absolute && !device.is_empty() {
            break;
        }
    }
    if !absolute {
        return None;
    }
    let device = if device.is_empty() { drive } else { &device };
    tails.reverse();
    let folded = fold(tails.iter().flat_map(|tail| tail.split(is_separator)), true);
    Some(format!(r"{device}\{}", folded.join(r"\")))
}

/// `path.dirname`. A root is its own.
pub fn dirname(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let Parsed { root, tail, .. } = parse(path);
    let tail = tail.trim_end_matches(is_separator);
    let parent = tail
        .rfind(is_separator)
        .map_or("", |index| tail[..index].trim_end_matches(is_separator));
    match (root, parent) {
        (0, "") => ".".to_owned(),
        _ => path[..root + parent.len()].to_owned(),
    }
}

/// `path.basename`.
pub fn basename(path: &str) -> String {
    let path = match path.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => &path[2..],
        _ => path,
    };
    let trimmed = path.trim_end_matches(is_separator);
    match trimmed.rfind(is_separator) {
        Some(index) => trimmed[index + 1..].to_owned(),
        None => trimmed.to_owned(),
    }
}

/// `path.relative` between two absolute paths, written with `/`. A path on
/// another drive has none, so it is answered whole.
pub fn relative(from: &str, to: &str) -> String {
    let (from, to) = (plain(from), plain(to));
    let (from, parsed) = (parse(&from), parse(&to));
    if !same(&from.device, &parsed.device) {
        return normalize(&to);
    }
    crate::relative_segments(
        &fold(from.tail.split(is_separator), true),
        &fold(parsed.tail.split(is_separator), true),
        same,
    )
}

/// `path` without the `\\?\` that `realpath` puts in front of a Windows
/// path, which Git and many other programs refuse and which turns off `/` as
/// a separator. It stays on a path that names another file without it.
pub fn plain(path: &str) -> Cow<'_, str> {
    let Some(rest) = path.strip_prefix(r"\\?\") else {
        return Cow::Borrowed(path);
    };
    let (plain, names) = match (rest.as_bytes(), rest.strip_prefix(r"UNC\")) {
        (_, Some(share)) => (Cow::Owned(format!(r"\\{share}")), share),
        ([drive, b':', b'\\', ..], None) if drive.is_ascii_alphabetic() => {
            (Cow::Borrowed(rest), &rest[3..])
        }
        _ => return Cow::Borrowed(path),
    };
    let names = names.strip_suffix('\\').unwrap_or(names);
    if names.is_empty() || names.split('\\').all(is_plain_name) {
        plain
    } else {
        Cow::Borrowed(path)
    }
}

/// Whether Windows takes `name` as written outside a `\\?\` path: it drops
/// the dots and spaces a name ends with, and reads some names as devices.
pub fn is_plain_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let device = stem.to_ascii_uppercase();
    let numbered = device
        .strip_prefix("COM")
        .or_else(|| device.strip_prefix("LPT"))
        .is_some_and(|number| {
            let mut characters = number.chars();
            matches!(
                (characters.next(), characters.next()),
                (Some('0'..='9' | '¹' | '²' | '³'), None)
            )
        });
    !(name.is_empty()
        || name.contains('/')
        || name.ends_with(['.', ' '])
        || numbered
        || matches!(
            &*device,
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(parts: &[&str]) -> Option<String> {
        resolve(parts, "C:")
    }

    #[test]
    fn paths_resolve_as_node_resolves_them() {
        assert_eq!(normalize(r"C:\a\\b/./c\..\d/"), r"C:\a\b\d\");
        assert_eq!(normalize(r"a\..\.."), "..");
        assert_eq!(normalize(""), ".");
        assert_eq!(normalize("C:"), "C:.");
        assert_eq!(normalize("//server/share"), r"\\server\share\");
        assert_eq!(join(&[r"C:\a", "b/", ""]), r"C:\a\b\");
        assert_eq!(join(&[r"C:\a", "../.."]), r"C:\");
        assert_eq!(join(&["/", "server", "share"]), r"\server\share");
        assert_eq!(join(&[r"\\server\share", "a"]), r"\\server\share\a");
        assert_eq!(resolved(&[r"C:\a\b", "../c/"]).unwrap(), r"C:\a\c");
        assert_eq!(resolved(&[r"C:\a", r"D:\b", "c"]).unwrap(), r"D:\b\c");
        assert_eq!(resolved(&[r"C:\a", "C:b"]).unwrap(), r"C:\a\b");
        assert_eq!(resolved(&[r"D:\a", r"\b"]).unwrap(), r"D:\b");
        assert_eq!(resolved(&["/a/b"]).unwrap(), r"C:\a\b");
        assert_eq!(resolved(&[r"C:\a\..\..\.."]).unwrap(), r"C:\");
        assert_eq!(resolved(&["a", "b"]), None);
        assert_eq!(resolved(&["C:a"]), None);
        assert_eq!(resolved(&[r"D:\a", "C:b"]), None);
        assert_eq!(dirname(r"C:\a\b\"), r"C:\a");
        assert_eq!(dirname(r"C:\a"), r"C:\");
        assert_eq!(dirname(r"C:\"), r"C:\");
        assert_eq!(dirname(r"\\server\share\a"), r"\\server\share\");
        assert_eq!(dirname(r"\\server\share\"), r"\\server\share\");
        assert_eq!(dirname("a"), ".");
        assert_eq!(dirname("a/b"), "a");
        assert_eq!(basename(r"C:\a\b\"), "b");
        assert_eq!(basename("C:/a/b.txt"), "b.txt");
        assert_eq!(basename(r"C:\"), "");
    }

    #[test]
    fn a_relative_path_has_slashes_and_names_match_in_any_case() {
        assert_eq!(relative(r"C:\a\b", r"C:\a\c\d"), "../c/d");
        assert_eq!(relative(r"C:\Users\Jo", "c:/users/jo/Docs"), "Docs");
        assert_eq!(relative(r"C:\a", r"C:\a\"), "");
        assert_eq!(relative(r"C:\", r"C:\a"), "a");
        assert_eq!(relative(r"C:\a", r"D:\a"), r"D:\a");
        assert_eq!(relative(r"\\?\C:\a", r"C:\a\b"), "b");
        assert!(is_absolute(r"D:\a"));
        assert!(!is_absolute("D:a"));
    }

    #[test]
    fn a_real_path_loses_its_prefix_only_where_it_names_the_same_file() {
        assert_eq!(plain(r"\\?\C:\Users\jo\a.txt"), r"C:\Users\jo\a.txt");
        assert_eq!(plain(r"\\?\C:\"), r"C:\");
        assert_eq!(plain(r"\\?\UNC\server\share\a"), r"\\server\share\a");
        assert_eq!(plain(r"C:\a"), r"C:\a");
        for kept in [
            r"\\?\C:\a\trailing.",
            r"\\?\C:\a\trailing ",
            r"\\?\C:\a\..\b",
            r"\\?\C:\a\nul.txt",
            r"\\?\C:\COM1",
            r"\\?\C:\a\b/c",
            r"\\?\Volume{0b1c}\a",
        ] {
            assert_eq!(plain(kept), kept);
        }
        assert_eq!(plain(r"\\?\C:\com10\console"), r"C:\com10\console");
    }

    #[test]
    fn a_drive_letter_is_upper_case_however_it_was_written() {
        assert_eq!(resolved(&[r"c:\Users"]).unwrap(), r"C:\Users");
        assert_eq!(normalize("c:/Users"), r"C:\Users");
    }
}
