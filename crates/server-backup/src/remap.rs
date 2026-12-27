//! Rewrites the folders of the computer a backup came from to this one's, wherever text names
//! them: in a setting, a command, a message or a tool's output.
//!
//! A folder counts only as a whole: `/Users/al` is in `/Users/al/app` and in `cd "/Users/al"`,
//! not in `/Users/alice` or `/mnt/Users/al`. The longest one that fits wins, so a project the
//! user pointed elsewhere goes there while the rest of its home goes to the new home. Text is
//! read once, so what was written is not rewritten again.

use serde_json::{Map, Value};

/// Whose separators a path has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Posix,
    Windows,
}

impl Style {
    pub const HERE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Posix
    };

    /// What of `path` follows `folder`, when it is that folder or in it, without separators
    /// around it. Windows takes a name in any case, and either separator between two.
    pub fn rest<'a>(self, path: &'a str, folder: &str) -> Option<&'a str> {
        let is_separator = |c: char| c == '/' || self == Self::Windows && c == '\\';
        let is_same = |one: &str, other: &str| {
            one == other || self == Self::Windows && one.to_lowercase() == other.to_lowercase()
        };
        let mut names = folder
            .split(is_separator)
            .filter(|name| !name.is_empty())
            .peekable();
        names.peek()?;
        if path.starts_with(is_separator) != folder.starts_with(is_separator) {
            return None;
        }
        let mut rest = path.trim_start_matches(is_separator);
        for name in names {
            let end = rest.find(is_separator).unwrap_or(rest.len());
            if !is_same(&rest[..end], name) {
                return None;
            }
            rest = rest[end..].trim_start_matches(is_separator);
        }
        Some(rest.trim_end_matches(is_separator))
    }
}

pub struct Remap {
    from: Style,
    to: Style,
    /// Longest first, without a separator at the end.
    folders: Vec<(String, String)>,
    /// Ids that name the computer.
    ids: Vec<(String, String)>,
}

fn trimmed(folder: &str) -> &str {
    folder.trim_end_matches(['/', '\\'])
}

impl Remap {
    pub fn new(from: Style, to: Style) -> Self {
        Self {
            from,
            to,
            folders: Vec::new(),
            ids: Vec::new(),
        }
    }

    /// Sends what is under `from` to `to`. A folder added earlier wins over a later one with the
    /// same `from`. A drive or `/` alone is no folder to look for.
    pub fn folder(&mut self, from: &str, to: &str) {
        let (from, to) = (trimmed(from), trimmed(to));
        if from.len() > 2 && !to.is_empty() && !self.folders.iter().any(|(known, _)| known == from)
        {
            self.folders.push((from.to_owned(), to.to_owned()));
            self.folders
                .sort_by_key(|(from, _)| usize::MAX - from.len());
        }
    }

    pub fn id(&mut self, from: &str, to: &str) {
        if !from.is_empty() && from != to {
            self.ids.push((from.to_owned(), to.to_owned()));
        }
    }

    /// `text` with every folder it names rewritten, `None` when nothing changes.
    pub fn text(&self, text: &str) -> Option<String> {
        let mut written = String::new();
        let mut copied = 0;
        let mut at = 0;
        while let Some(found) = self.next_start(text, at) {
            at = found + 1;
            while !text.is_char_boundary(at) {
                at += 1;
            }
            if !starts_folder(&text[copied..found], copied > 0) {
                continue;
            }
            let Some((length, separator, to)) = self.folder_at(&text[found..]) else {
                continue;
            };
            written.push_str(&text[copied..found]);
            let whole = found == 0 && !text.contains('\n');
            let end = found + length;
            copied = end + self.write(&mut written, to, separator, &text[end..], whole);
            at = copied;
        }
        let mut result = (copied > 0).then(|| written + &text[copied..]);
        for (from, to) in &self.ids {
            let current = result.as_deref().unwrap_or(text);
            if current.contains(from.as_str()) {
                result = Some(current.replace(from.as_str(), to));
            }
        }
        result.filter(|result| result != text)
    }

    /// Rewrites every string in `value`, the names of its fields too, and says whether any was.
    pub fn json(&self, value: &mut Value) -> bool {
        match value {
            Value::String(text) => match self.text(text) {
                Some(changed) => {
                    *text = changed;
                    true
                }
                None => false,
            },
            Value::Array(items) => items
                .iter_mut()
                .fold(false, |changed, item| self.json(item) | changed),
            Value::Object(fields) => {
                let mut changed = false;
                let mut kept = Map::with_capacity(fields.len());
                for (name, mut field) in std::mem::take(fields) {
                    changed |= self.json(&mut field);
                    let renamed = self.text(&name);
                    changed |= renamed.is_some();
                    kept.insert(renamed.unwrap_or(name), field);
                }
                *fields = kept;
                changed
            }
            _ => false,
        }
    }

    /// A column's text, which holds JSON when its name says so.
    pub fn column(&self, text: &str, is_json: bool) -> Option<String> {
        let changed = self.text(text)?;
        let plain = |(from, to): &(String, String)| {
            !format!("{from}{to}").contains(|c: char| c == '"' || c == '\\' || c.is_control())
        };
        // Folders that JSON writes as they are can be rewritten in it directly.
        if !is_json
            || (self.from, self.to) == (Style::Posix, Style::Posix)
                && self.folders.iter().all(plain)
        {
            return Some(changed);
        }
        let mut value = serde_json::from_str(text).ok()?;
        self.json(&mut value).then(|| value.to_string())
    }

    /// Where the next folder may start, from `at` on.
    fn next_start(&self, text: &str, at: usize) -> Option<usize> {
        let rest = text.as_bytes().get(at..)?;
        match self.from {
            Style::Posix => rest.iter().position(|byte| *byte == b'/'),
            // At the drive's letter.
            Style::Windows => rest
                .windows(2)
                .position(|pair| pair[0].is_ascii_alphabetic() && pair[1] == b':'),
        }
        .map(|found| at + found)
    }

    /// The folder `text` starts with: its length here, the separators it is written with, and
    /// where it goes.
    fn folder_at<'a>(&'a self, text: &'a str) -> Option<(usize, &'a str, &'a str)> {
        self.folders.iter().find_map(|(from, to)| {
            let (length, separator) = match self.from {
                Style::Posix => (text.starts_with(from.as_str()).then_some(from.len())?, "/"),
                Style::Windows => windows_prefix(text, from)?,
            };
            ends_folder(&text[length..]).then_some((length, separator, to.as_str()))
        })
    }

    /// Writes `to` and, when the separators change, the path after it. Gives how much of `rest`
    /// it wrote.
    fn write(&self, out: &mut String, to: &str, separator: &str, rest: &str, whole: bool) -> usize {
        let separator = match (self.from, self.to) {
            (_, Style::Posix) => "/",
            (Style::Windows, Style::Windows) => separator,
            // Inside other text a backslash may escape what follows. Windows takes `/` too.
            (Style::Posix, Style::Windows) => {
                if whole {
                    "\\"
                } else {
                    "/"
                }
            }
        };
        for (index, name) in to.split(['/', '\\']).enumerate() {
            if index > 0 {
                out.push_str(separator);
            }
            out.push_str(name);
        }
        if self.from == self.to {
            return 0;
        }
        let ends =
            |c: char| c.is_control() || !whole && (c.is_whitespace() || "\"'`<>|)]}".contains(c));
        let path = &rest[..rest.find(ends).unwrap_or(rest.len())];
        for name in path.split(['/', '\\']).filter(|name| !name.is_empty()) {
            out.push_str(separator);
            out.push_str(name);
        }
        path.len()
    }
}

/// Whether a folder can start after `before`: not in the middle of a longer path or word.
fn starts_folder(before: &str, after_folder: bool) -> bool {
    match before.chars().next_back() {
        None => !after_folder,
        Some(c) => !(c.is_alphanumeric() || "_-.~".contains(c)),
    }
}

/// Whether a folder's name ends before `rest`.
fn ends_folder(rest: &str) -> bool {
    let mut next = rest.chars();
    match next.next() {
        None => true,
        Some('.') => !next.next().is_some_and(char::is_alphanumeric),
        Some(c) => !(c.is_alphanumeric() || "_-+@~%".contains(c)),
    }
}

/// How much of `text` is the Windows folder `from`, whatever the case of its letters and however
/// its separators are written: `\`, `/`, or `\\` inside a JSON string. Gives the first of them.
fn windows_prefix<'a>(text: &'a str, from: &str) -> Option<(usize, &'a str)> {
    let is_separator = |c: char| c == '\\' || c == '/';
    let mut rest = text;
    let mut separator = None;
    for (index, name) in from.split(is_separator).enumerate() {
        if index > 0 {
            let run = rest.len() - rest.trim_start_matches(is_separator).len();
            separator.get_or_insert(rest.get(..run).filter(|run| !run.is_empty())?);
            rest = &rest[run..];
        }
        let start = rest.get(..name.len())?;
        if !start.eq_ignore_ascii_case(name) {
            return None;
        }
        rest = &rest[name.len()..];
    }
    Some((text.len() - rest.len(), separator.unwrap_or("\\")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn home(from: Style, to: Style, folders: &[(&str, &str)]) -> Remap {
        let mut remap = Remap::new(from, to);
        for (from, to) in folders {
            remap.folder(from, to);
        }
        remap
    }

    #[test]
    fn a_path_is_in_a_folder_as_its_own_os_sees_it() {
        let (posix, windows) = (Style::Posix, Style::Windows);
        for (style, path, folder, rest) in [
            (posix, "/b/scratch/a", "/b/scratch", Some("a")),
            (posix, "/b/scratch/a/", "/b/scratch/", Some("a")),
            (posix, "/b/scratch", "/b/scratch", Some("")),
            (posix, "/b/scratches/a", "/b/scratch", None),
            (posix, "/B/scratch/a", "/b/scratch", None),
            // A name may hold a backslash there.
            (posix, r"/b/scratch/a\b", "/b/scratch", Some(r"a\b")),
            (posix, r"/b/scratch\a", "/b/scratch", None),
            (posix, "/b", "/", None),
            (posix, "/b", "", None),
            (posix, "b/scratch/a", "/b/scratch", None),
            (windows, r"C:\B\scratch\a", r"C:\B\scratch", Some("a")),
            (windows, r"c:/b/Scratch/a\c", r"C:\B\scratch\", Some(r"a\c")),
            (windows, r"C:\B\\scratch\a\", r"C:\B\scratch", Some("a")),
            (windows, r"C:\Users\ÉMILE\a", r"c:\users\émile", Some("a")),
            (windows, r"C:\B\scratches\a", r"C:\B\scratch", None),
            (windows, r"D:\B\scratch\a", r"C:\B\scratch", None),
            (windows, r"\\NAS\home\a", r"\\nas\home", Some("a")),
        ] {
            assert_eq!(style.rest(path, folder), rest, "{path} in {folder}");
        }
    }

    #[test]
    fn a_home_folder_is_rewritten_wherever_it_is_whole() {
        let remap = home(
            Style::Posix,
            Style::Posix,
            &[
                ("/Users/al", "/home/bo"),
                ("/Users/al/dev/app", "/work/app"),
            ],
        );
        for (text, expected) in [
            ("/Users/al", "/home/bo"),
            ("/Users/al/notes.md", "/home/bo/notes.md"),
            ("/Users/al/dev/app/src/a.rs:12", "/work/app/src/a.rs:12"),
            ("/Users/al/dev/apple", "/home/bo/dev/apple"),
            (
                "cd \"/Users/al/dev/app\" && ~/x '/Users/al'.",
                "cd \"/work/app\" && ~/x '/home/bo'.",
            ),
            ("[a](file:///Users/al/a.md)", "[a](file:///home/bo/a.md)"),
            (
                "PATH=/Users/al/bin:/Users/al/b",
                "PATH=/home/bo/bin:/home/bo/b",
            ),
        ] {
            assert_eq!(remap.text(text).as_deref(), Some(expected), "{text}");
        }
        for text in [
            "/Users/alice/a",
            "/mnt/Users/al/a",
            "/Users/al.old",
            "é/usr",
            "",
        ] {
            assert_eq!(remap.text(text), None, "{text}");
        }
    }

    #[test]
    fn what_was_written_is_not_rewritten_again() {
        let remap = home(
            Style::Posix,
            Style::Posix,
            &[("/Users/al", "/Users/al/old"), ("/srv/a", "/Users/al")],
        );
        assert_eq!(
            remap.text("/srv/a /Users/al/x").as_deref(),
            Some("/Users/al /Users/al/old/x")
        );
    }

    #[test]
    fn json_keeps_its_shape_and_its_names_change_too() {
        let remap = home(Style::Posix, Style::Posix, &[("/Users/al", "/Users/bo")]);
        let mut value = json!({ "z": 1.0, "/Users/al/a": ["/Users/al", null], "b": true });
        assert!(remap.json(&mut value));
        let expected = json!({ "z": 1.0, "/Users/bo/a": ["/Users/bo", null], "b": true });
        assert_eq!(value.to_string(), expected.to_string());
        assert_eq!(
            remap.column(r#"{ "cwd": "/Users/al/a" }"#, true).as_deref(),
            Some(r#"{ "cwd": "/Users/bo/a" }"#)
        );
    }

    #[test]
    fn another_systems_paths_take_this_ones_separators() {
        let there = home(
            Style::Windows,
            Style::Posix,
            &[(r"C:\Users\al", "/Users/bo")],
        );
        for (text, expected) in [
            (r"C:\Users\al\my app\a.rs", "/Users/bo/my app/a.rs"),
            (
                r"see c:/users/al/a\b.rs now\n",
                r"see /Users/bo/a/b.rs now\n",
            ),
            (r#"{"p":"C:\\Users\\al\\a"}"#, r#"{"p":"/Users/bo/a"}"#),
        ] {
            assert_eq!(there.text(text).as_deref(), Some(expected), "{text}");
        }
        let back = home(
            Style::Posix,
            Style::Windows,
            &[("/Users/bo", r"C:\Users\al")],
        );
        assert_eq!(
            back.text("/Users/bo/a/b.rs").as_deref(),
            Some(r"C:\Users\al\a\b.rs")
        );
        assert_eq!(
            back.column(r#"{"cwd":"/Users/bo/a","c":"cat /Users/bo/a/b"}"#, true)
                .as_deref(),
            Some(r#"{"cwd":"C:\\Users\\al\\a","c":"cat C:/Users/al/a/b"}"#)
        );
        let same = home(
            Style::Windows,
            Style::Windows,
            &[(r"C:\Users\al", r"D:\bo")],
        );
        assert_eq!(
            same.column(
                r#"{"cwd":"C:\\Users\\al\\a","args":"{\"p\":\"C:\\\\Users\\\\al\"}"}"#,
                true
            )
            .as_deref(),
            Some(r#"{"cwd":"D:\\bo\\a","args":"{\"p\":\"D:\\\\bo\"}"}"#)
        );
    }
}
