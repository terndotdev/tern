//! A Git patch as the Changes panel reads it: the files it touches with
//! their counts, and one file's lines, numbered, read only when that file
//! shows.
//!
//! Upstream draws patches with `@pierre/diffs`. This is the part tern needs:
//! a whole patch is indexed once, cheaply, and a file's lines are built when
//! it is opened, so a large patch costs little until a large file shows.

use std::borrow::Cow;
use std::ops::Range;

use tern_protocol::diff::{TRUNCATED_MARKER, TurnDiff};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileStatus {
    Added,
    Deleted,
    Renamed,
    Modified,
}

/// One file of a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// Where the file is after the change, or was before a delete, from the
    /// thread's folder.
    pub path: String,
    /// Where a renamed file was.
    pub old_path: Option<String>,
    pub status: FileStatus,
    /// Git shows no lines for a binary file.
    pub binary: bool,
    pub additions: u64,
    pub deletions: u64,
    /// Its hunks, in the patch's text.
    hunks: Range<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// A hunk's `@@` header.
    Hunk,
    Context,
    Added,
    Removed,
    /// Git's note that the line before ends the file without a newline.
    NoNewline,
}

/// One line of a file's diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: LineKind,
    /// Its number in the file before the change, counted from one.
    pub old: Option<u32>,
    /// Its number in the file after the change.
    pub new: Option<u32>,
    /// Its text in the patch, without the leading `+`, `-` or space.
    text: Range<usize>,
}

impl Line {
    /// How long its text is, in bytes.
    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
}

/// One place a query occurs in a file's lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMatch {
    /// The line's index in the file's lines.
    pub line: usize,
    /// Where in the line's shown text, in bytes.
    pub range: Range<usize>,
}

/// A line's text as the Changes tab draws it: a tab draws as nothing, so it
/// takes the four columns git shows it with.
pub fn shown_text(text: &str) -> Cow<'_, str> {
    if text.contains('\t') {
        Cow::Owned(text.replace('\t', "    "))
    } else {
        Cow::Borrowed(text)
    }
}

/// A patch, indexed by file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Patch {
    text: String,
    files: Vec<FileDiff>,
    truncated: bool,
}

impl Patch {
    /// Indexes one patch whose paths are relative to the thread's folder.
    pub fn parse(patch: &str) -> Self {
        let mut this = Self::default();
        this.add(patch, "");
        this
    }

    /// Indexes the thread folder's patch and those of the repositories it
    /// reaches, whose paths then start at the thread's folder too.
    pub fn from_turn_diff(diff: &TurnDiff) -> Self {
        let mut this = Self::default();
        this.add(&diff.diff, "");
        for repository in &diff.repositories {
            this.add(&repository.diff, &repository.relative_path);
        }
        this
    }

    pub fn files(&self) -> &[FileDiff] {
        &self.files
    }

    /// Whether the server cut the patch off at its size limit, so the last
    /// file may be cut short and later ones are missing.
    pub fn is_truncated(&self) -> bool {
        self.truncated
    }

    /// The lines added across every file.
    pub fn additions(&self) -> u64 {
        self.files.iter().map(|file| file.additions).sum()
    }

    /// The lines removed across every file.
    pub fn deletions(&self) -> u64 {
        self.files.iter().map(|file| file.deletions).sum()
    }

    /// The lines of the file at `index`, numbered. A binary file has none.
    pub fn lines(&self, index: usize) -> Vec<Line> {
        let Some(file) = self.files.get(index) else {
            return Vec::new();
        };
        let (mut old, mut new) = (0, 0);
        let mut lines = Vec::new();
        for (start, line) in lines_at(&self.text, file.hunks.clone()) {
            let rest = start + 1..start + line.len();
            let line = match line.as_bytes().first() {
                Some(b'@') if line.starts_with("@@") => {
                    (old, new) = hunk_starts(line).unwrap_or((old, new));
                    Line {
                        kind: LineKind::Hunk,
                        old: None,
                        new: None,
                        text: start..start + line.len(),
                    }
                }
                Some(b'+') => {
                    new += 1;
                    Line {
                        kind: LineKind::Added,
                        old: None,
                        new: Some(new - 1),
                        text: rest,
                    }
                }
                Some(b'-') => {
                    old += 1;
                    Line {
                        kind: LineKind::Removed,
                        old: Some(old - 1),
                        new: None,
                        text: rest,
                    }
                }
                Some(b'\\') => Line {
                    kind: LineKind::NoNewline,
                    old: None,
                    new: None,
                    text: start..start + line.len(),
                },
                // A context line, or one whose leading space a tool trimmed away.
                first => {
                    (old, new) = (old + 1, new + 1);
                    Line {
                        kind: LineKind::Context,
                        old: Some(old - 1),
                        new: Some(new - 1),
                        text: if first.is_some() { rest } else { start..start },
                    }
                }
            };
            lines.push(line);
        }
        lines
    }

    /// The text of a line from [`Patch::lines`].
    pub fn text(&self, line: &Line) -> &str {
        self.text.get(line.text.clone()).unwrap_or_default()
    }

    /// Where `query` occurs in `lines`, a file's lines from
    /// [`Patch::lines`], in order: each line's index and the byte range in
    /// its text as [`shown_text`] draws it, ignoring case as the
    /// conversation's find does.
    pub fn find(&self, lines: &[Line], query: &str) -> Vec<LineMatch> {
        if query.is_empty() {
            return Vec::new();
        }
        lines
            .iter()
            .enumerate()
            .flat_map(|(index, line)| {
                tern_core::text_find::occurrences(&shown_text(self.text(line)), query)
                    .into_iter()
                    .map(move |range| LineMatch { line: index, range })
            })
            .collect()
    }

    /// Adds a patch whose paths are relative to `folder`, from the thread's.
    fn add(&mut self, patch: &str, folder: &str) {
        let (patch, truncated) = match patch.strip_suffix(TRUNCATED_MARKER) {
            Some(patch) => (patch, true),
            None => (patch, false),
        };
        self.truncated |= truncated;
        let base = self.text.len();
        self.text.push_str(patch);
        if !self.text.ends_with('\n') && !patch.is_empty() {
            self.text.push('\n');
        }
        let mut file: Option<Header> = None;
        for (start, line) in lines_at(&self.text, base..self.text.len()) {
            if let Some(names) = line.strip_prefix("diff --git ") {
                self.files
                    .extend(file.take().map(|file| file.finish(folder)));
                file = Some(Header::new(names, start));
                continue;
            }
            // Anything before the first file, such as a commit message.
            let Some(file) = file.as_mut() else {
                continue;
            };
            if file.hunks.is_some() {
                match line.as_bytes().first() {
                    Some(b'+') => file.additions += 1,
                    Some(b'-') => file.deletions += 1,
                    _ => {}
                }
                file.end = start + line.len();
            } else {
                file.header_line(line, start);
            }
        }
        self.files.extend(file.map(|file| file.finish(folder)));
    }
}

/// What a file's header lines say, read before its hunks.
#[derive(Debug, Default)]
struct Header {
    /// The names on the `diff --git` line.
    names: (Option<String>, Option<String>),
    /// The `---` and `+++` names, `None` inside for `/dev/null`.
    minus: Option<Option<String>>,
    plus: Option<Option<String>>,
    rename_from: Option<String>,
    rename_to: Option<String>,
    added: bool,
    deleted: bool,
    binary: bool,
    additions: u64,
    deletions: u64,
    /// Where its hunks start, once the first is seen, and end.
    hunks: Option<usize>,
    end: usize,
}

impl Header {
    fn new(names: &str, start: usize) -> Self {
        Self {
            names: header_names(names),
            end: start,
            ..Self::default()
        }
    }

    fn header_line(&mut self, line: &str, start: usize) {
        if line.starts_with("@@") {
            self.hunks = Some(start);
            self.end = start + line.len();
        } else if let Some(name) = line.strip_prefix("--- ") {
            self.minus = Some(patch_name(name));
        } else if let Some(name) = line.strip_prefix("+++ ") {
            self.plus = Some(patch_name(name));
        } else if let Some(name) = line.strip_prefix("rename from ") {
            self.rename_from = Some(unquote(name));
        } else if let Some(name) = line.strip_prefix("rename to ") {
            self.rename_to = Some(unquote(name));
        } else if line.starts_with("new file mode") {
            self.added = true;
        } else if line.starts_with("deleted file mode") {
            self.deleted = true;
        } else if line.starts_with("Binary files ") || line.starts_with("GIT binary patch") {
            self.binary = true;
        }
    }

    fn finish(self, folder: &str) -> FileDiff {
        let added = self.added || matches!(self.minus, Some(None));
        let deleted = self.deleted || matches!(self.plus, Some(None));
        let old = self
            .rename_from
            .or(self.minus.flatten())
            .or(self.names.0.clone());
        let new = self
            .rename_to
            .or(self.plus.flatten())
            .or(self.names.1.clone());
        let renamed = !added && !deleted && old.is_some() && old != new;
        let status = match () {
            () if added => FileStatus::Added,
            () if deleted => FileStatus::Deleted,
            () if renamed => FileStatus::Renamed,
            () => FileStatus::Modified,
        };
        let path = if deleted { old.clone() } else { new }
            .or(old.clone())
            .unwrap_or_default();
        let hunks = self.hunks.map_or(0..0, |start| start..self.end);
        FileDiff {
            path: join(folder, &path),
            old_path: old.filter(|_| renamed).map(|old| join(folder, &old)),
            status,
            binary: self.binary,
            additions: self.additions,
            deletions: self.deletions,
            hunks,
        }
    }
}

/// The lines of `text` in `range`, each with where it starts, without its
/// line break.
fn lines_at(text: &str, range: Range<usize>) -> impl Iterator<Item = (usize, &str)> {
    let start = range.start;
    let mut offset = start;
    text.get(range)
        .unwrap_or_default()
        .split_inclusive('\n')
        .map(move |line| {
            let at = offset;
            offset += line.len();
            let line = line.strip_suffix('\n').unwrap_or(line);
            (at, line.strip_suffix('\r').unwrap_or(line))
        })
}

/// Where a hunk starts in the old file and the new, from `@@ -a,b +c,d @@`.
fn hunk_starts(header: &str) -> Option<(u32, u32)> {
    let ranges = header.strip_prefix("@@ -")?;
    let (old, rest) = ranges.split_once(" +")?;
    let new = rest.split([' ', '@']).next()?;
    let start = |range: &str| range.split(',').next()?.parse::<u32>().ok();
    Some((start(old)?, start(new)?))
}

/// The two names on a `diff --git` line, without their `a/` and `b/`.
fn header_names(names: &str) -> (Option<String>, Option<String>) {
    if names.starts_with('"') {
        let (old, rest) = quoted(names);
        let new = rest.trim_start();
        let new = if new.starts_with('"') {
            quoted(new).0
        } else {
            new.to_owned()
        };
        return (strip_side(&old), strip_side(&new));
    }
    // The same name twice is the usual case, and the only safe split when a
    // name holds a space.
    let half = names.len().saturating_sub(1) / 2;
    if names.len() % 2 == 1
        && names.is_char_boundary(half)
        && names.as_bytes().get(half) == Some(&b' ')
        && names[..half].get(2..) == names[half + 1..].get(2..)
    {
        return (strip_side(&names[..half]), strip_side(&names[half + 1..]));
    }
    match names.split_once(" b/") {
        Some((old, new)) => (strip_side(old), Some(new.to_owned())),
        None => (None, None),
    }
}

/// A `---` or `+++` name: `None` for `/dev/null`.
fn patch_name(name: &str) -> Option<String> {
    // Git ends a name that holds a space with a tab.
    let name = name.strip_suffix('\t').unwrap_or(name);
    if name == "/dev/null" {
        return None;
    }
    strip_side(&unquote(name))
}

fn strip_side(name: &str) -> Option<String> {
    let name = name
        .strip_prefix("a/")
        .or_else(|| name.strip_prefix("b/"))
        .unwrap_or(name);
    (!name.is_empty()).then(|| name.to_owned())
}

/// A name as Git wrote it, unquoted when Git quoted it.
fn unquote(name: &str) -> String {
    if name.starts_with('"') {
        quoted(name).0
    } else {
        name.to_owned()
    }
}

/// The C-style quoted string `text` starts with, and what follows it. Git
/// quotes a name that holds a quote, a backslash, a control character or,
/// by default, a byte past ASCII, which it writes in octal.
fn quoted(text: &str) -> (String, &str) {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut index = 1;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                return (
                    String::from_utf8_lossy(&out).into_owned(),
                    &text[index + 1..],
                );
            }
            b'\\' if index + 1 < bytes.len() => {
                index += 1;
                let escaped = bytes[index];
                let octal = bytes
                    .get(index..index + 3)
                    .filter(|digits| digits.iter().all(|digit| (b'0'..=b'7').contains(digit)));
                match (escaped, octal) {
                    (_, Some(digits)) => {
                        let value = digits
                            .iter()
                            .fold(0u32, |value, digit| value * 8 + u32::from(digit - b'0'));
                        out.push(u8::try_from(value).unwrap_or(b'?'));
                        index += 2;
                    }
                    (b'n', _) => out.push(b'\n'),
                    (b't', _) => out.push(b'\t'),
                    (b'r', _) => out.push(b'\r'),
                    (b'a', _) => out.push(0x07),
                    (b'b', _) => out.push(0x08),
                    (b'f', _) => out.push(0x0c),
                    (b'v', _) => out.push(0x0b),
                    (other, _) => out.push(other),
                }
            }
            byte => out.push(byte),
        }
        index += 1;
    }
    (String::from_utf8_lossy(&out).into_owned(), "")
}

/// `path` from the thread's folder, given the folder it is relative to.
fn join(folder: &str, path: &str) -> String {
    let folder = folder.trim_end_matches('/');
    if folder.is_empty() || folder == "." {
        path.to_owned()
    } else {
        format!("{folder}/{path}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::diff::RepositoryDiff;

    const PATCH: &str = "\
diff --git a/src/main.rs b/src/main.rs
index 1111111..2222222 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,4 +1,5 @@ fn main() {
 fn main() {
-    println!(\"hello\");
+    println!(\"hello, world\");
+    println!(\"again\");
 }

@@ -20,2 +21,2 @@ fn other() {
-old
+new
 tail
diff --git a/docs/new.md b/docs/new.md
new file mode 100644
index 0000000..3333333
--- /dev/null
+++ b/docs/new.md
@@ -0,0 +1,2 @@
+# New
+--- a rule, not a header
\\ No newline at end of file
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 4444444..0000000
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old name.rs b/new name.rs
similarity index 90%
rename from old name.rs
rename to new name.rs
index 5555555..6666666 100644
--- a/old name.rs\t
+++ b/new name.rs\t
@@ -3 +3 @@
-a
+b
diff --git a/logo.png b/logo.png
index 7777777..8888888 100644
Binary files a/logo.png and b/logo.png differ
";

    /// A file's path, old path, status, counts and whether it is binary.
    type Summary<'a> = (&'a str, Option<&'a str>, FileStatus, u64, u64, bool);

    fn kinds(patch: &Patch, index: usize) -> Vec<(LineKind, Option<u32>, Option<u32>, &str)> {
        patch
            .lines(index)
            .iter()
            .map(|line| (line.kind, line.old, line.new, patch.text(line)))
            .collect()
    }

    #[test]
    fn files_carry_their_status_and_counts() {
        let patch = Patch::parse(PATCH);
        let files: Vec<Summary> = patch
            .files()
            .iter()
            .map(|file| {
                (
                    file.path.as_str(),
                    file.old_path.as_deref(),
                    file.status,
                    file.additions,
                    file.deletions,
                    file.binary,
                )
            })
            .collect();
        assert_eq!(
            files,
            [
                ("src/main.rs", None, FileStatus::Modified, 3, 2, false),
                ("docs/new.md", None, FileStatus::Added, 2, 0, false),
                ("gone.txt", None, FileStatus::Deleted, 0, 1, false),
                (
                    "new name.rs",
                    Some("old name.rs"),
                    FileStatus::Renamed,
                    1,
                    1,
                    false
                ),
                ("logo.png", None, FileStatus::Modified, 0, 0, true),
            ]
        );
        assert_eq!((patch.additions(), patch.deletions()), (6, 4));
        assert!(!patch.is_truncated());
    }

    #[test]
    fn lines_are_numbered_in_the_old_file_and_the_new() {
        let patch = Patch::parse(PATCH);
        use LineKind::*;
        assert_eq!(
            kinds(&patch, 0),
            [
                (Hunk, None, None, "@@ -1,4 +1,5 @@ fn main() {"),
                (Context, Some(1), Some(1), "fn main() {"),
                (Removed, Some(2), None, "    println!(\"hello\");"),
                (Added, None, Some(2), "    println!(\"hello, world\");"),
                (Added, None, Some(3), "    println!(\"again\");"),
                (Context, Some(3), Some(4), "}"),
                (Context, Some(4), Some(5), ""),
                (Hunk, None, None, "@@ -20,2 +21,2 @@ fn other() {"),
                (Removed, Some(20), None, "old"),
                (Added, None, Some(21), "new"),
                (Context, Some(21), Some(22), "tail"),
            ]
        );
    }

    #[test]
    fn find_lists_each_match_by_line_in_order() {
        let patch = Patch::parse(PATCH);
        let lines = patch.lines(0);
        let found = patch.find(&lines, "HELLO");
        let at: Vec<(usize, &str)> = found
            .iter()
            .map(|found| {
                (
                    found.line,
                    &patch.text(&lines[found.line])[found.range.clone()],
                )
            })
            .collect();
        assert_eq!(at, [(2, "hello"), (3, "hello")]);
        assert!(patch.find(&lines, "").is_empty());
        assert!(patch.find(&lines, "nowhere").is_empty());
    }

    #[test]
    fn find_ranges_are_in_the_text_as_drawn() {
        let patch = Patch::parse("diff --git a/t b/t\n--- a/t\n+++ b/t\n@@ -1 +1 @@\n-\tx\n+\tx\n");
        let lines = patch.lines(0);
        let found = patch.find(&lines, "x");
        assert_eq!(found[0].range, 4..5);
        assert_eq!(&shown_text(patch.text(&lines[found[0].line]))[4..5], "x");
    }

    #[test]
    fn a_line_that_looks_like_a_header_inside_a_hunk_is_a_line() {
        let patch = Patch::parse(PATCH);
        use LineKind::*;
        assert_eq!(
            kinds(&patch, 1),
            [
                (Hunk, None, None, "@@ -0,0 +1,2 @@"),
                (Added, None, Some(1), "# New"),
                (Added, None, Some(2), "--- a rule, not a header"),
                (NoNewline, None, None, "\\ No newline at end of file"),
            ]
        );
        assert_eq!(kinds(&patch, 2)[1], (Removed, Some(1), None, "bye"));
        assert!(patch.lines(4).is_empty());
        assert!(patch.lines(9).is_empty());
    }

    #[test]
    fn a_patch_the_server_cut_short_says_so() {
        let cut = format!(
            "{}{TRUNCATED_MARKER}",
            &PATCH[..PATCH.find("+# New").unwrap()]
        );
        let patch = Patch::parse(&cut);
        assert!(patch.is_truncated());
        assert_eq!(patch.files().len(), 2);
        assert_eq!(patch.files()[1].additions, 0);
    }

    #[test]
    fn quoted_names_are_unquoted() {
        let patch = Patch::parse(
            "diff --git \"a/caf\\303\\251 \\\"x\\\".txt\" \"b/caf\\303\\251 \\\"x\\\".txt\"\n\
             new file mode 100644\n\
             --- /dev/null\n\
             +++ \"b/caf\\303\\251 \\\"x\\\".txt\"\n\
             @@ -0,0 +1 @@\n\
             +x\n",
        );
        assert_eq!(patch.files()[0].path, "café \"x\".txt");
        assert_eq!(patch.files()[0].status, FileStatus::Added);
    }

    #[test]
    fn a_name_with_spaces_is_read_from_the_header_alone() {
        let patch = Patch::parse(
            "diff --git a/my file.bin b/my file.bin\n\
             Binary files a/my file.bin and b/my file.bin differ\n",
        );
        assert_eq!(patch.files()[0].path, "my file.bin");
        assert!(patch.files()[0].binary);
    }

    #[test]
    fn repositories_follow_the_thread_folder_with_their_paths() {
        let diff = TurnDiff {
            diff: "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n".into(),
            repositories: vec![RepositoryDiff {
                name: "lib".into(),
                relative_path: "../lib/".into(),
                diff: format!(
                    "diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1,2 @@\n x\n+z{TRUNCATED_MARKER}"
                ),
            }],
        };
        let patch = Patch::from_turn_diff(&diff);
        let paths: Vec<&str> = patch
            .files()
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(paths, ["a.rs", "../lib/b.rs"]);
        assert!(patch.is_truncated());
        assert_eq!(patch.text(&patch.lines(1)[2]), "z");
        assert_eq!(patch.lines(1)[2].new, Some(2));
    }

    #[test]
    fn an_empty_patch_has_no_files() {
        assert!(Patch::parse("").files().is_empty());
        assert!(Patch::parse("not a patch\n").files().is_empty());
    }
}
