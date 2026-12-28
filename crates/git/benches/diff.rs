//! Times how the Changes panel reads a patch: indexing it by file
//! ([`Patch::parse`]) and numbering a file's lines ([`Patch::lines`]), for a
//! patch of many files and for one very large file.
//!
//! It prints one JSON document in the format of `docs/performance.md`, and
//! nothing when a file, a count or a line is not what the patch says.
//!
//! usage: cargo bench --locked -p tern-git --bench diff
//!        scripts/benchmark.py tern-git/diff    a table, and what it ran on

use std::fmt::Write as _;
use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

use harness::{Benchmark, Measured, Workload, expect};
use tern_git::diff::{FileStatus, Line, LineKind, Patch};

#[path = "../../protocol/benches/support/harness.rs"]
mod harness;

const BENCHMARK: Benchmark = Benchmark {
    name: "tern-git/diff",
    version: 1,
    source: "crates/git/benches/diff.rs",
};

fn main() -> ExitCode {
    BENCHMARK.run(|| {
        let mut workloads = Vec::new();
        workloads.extend(measure("many-files", many_files(1_200), 15)?);
        workloads.extend(measure("large-file", large_file(400), 10)?);
        Ok(workloads)
    })
}

/// A patch as `git diff` writes it, and what reading it must give.
#[derive(Default)]
struct Made {
    text: String,
    files: Vec<File>,
    /// The lines of the file being written.
    lines: Vec<Written>,
}

/// One line of a file's part, as it has to be read.
struct Written {
    kind: LineKind,
    old: Option<u32>,
    new: Option<u32>,
    text: String,
}

/// What one file of a patch has to read as.
struct File {
    path: String,
    old_path: Option<String>,
    status: FileStatus,
    binary: bool,
    additions: u64,
    deletions: u64,
    /// Its lines with the hunks' headers and git's notes.
    lines: Vec<Written>,
}

/// Times indexing the patch, and then the lines of every file in it.
fn measure(name: &str, made: Made, passes: u32) -> Result<[Measured; 2], String> {
    let workload = |part: &str| Workload {
        id: format!("{name}/{part}"),
        version: 1,
        fixture: None,
        counts: vec![
            ("files", made.files.len()),
            (
                "lines",
                made.files.iter().map(|file| file.lines.len()).sum(),
            ),
            ("bytes", made.text.len()),
        ],
        passes,
    };
    let parsed = workload("parse").measure(|| {
        let start = Instant::now();
        let patch = black_box(Patch::parse(black_box(&made.text)));
        let elapsed = start.elapsed();
        check_files(&made, &patch)?;
        Ok(elapsed)
    })?;

    let patch = Patch::parse(&made.text);
    let numbered = workload("lines").measure(|| {
        let mut files = Vec::with_capacity(made.files.len());
        let start = Instant::now();
        for index in 0..made.files.len() {
            files.push(black_box(patch.lines(black_box(index))));
        }
        let elapsed = start.elapsed();
        for (file, lines) in made.files.iter().zip(&files) {
            check_lines(file, &patch, lines)?;
        }
        Ok(elapsed)
    })?;
    Ok([parsed, numbered])
}

fn check_files(made: &Made, patch: &Patch) -> Result<(), String> {
    expect("the files", made.files.len(), patch.files().len())?;
    expect("being cut off", false, patch.is_truncated())?;
    for (file, read) in made.files.iter().zip(patch.files()) {
        let path = &file.path;
        expect("a path", path, &read.path)?;
        expect(
            format!("the old path of {path}"),
            &file.old_path,
            &read.old_path,
        )?;
        expect(format!("the status of {path}"), file.status, read.status)?;
        expect(format!("{path} being binary"), file.binary, read.binary)?;
        expect(
            format!("the additions and deletions of {path}"),
            (file.additions, file.deletions),
            (read.additions, read.deletions),
        )?;
    }
    Ok(())
}

fn check_lines(file: &File, patch: &Patch, lines: &[Line]) -> Result<(), String> {
    let path = &file.path;
    expect(
        format!("the lines of {path}"),
        file.lines.len(),
        lines.len(),
    )?;
    for (written, line) in file.lines.iter().zip(lines) {
        expect(
            format_args!("a line of {path}"),
            (written.kind, written.old, written.new, &written.text[..]),
            (line.kind, line.old, line.new, patch.text(line)),
        )?;
    }
    Ok(())
}

impl Made {
    /// Starts a file's part with its names as git writes them.
    fn header(&mut self, old: &str, new: &str, rest: &str) {
        self.text += &format!("diff --git {old} {new}\n{rest}");
    }

    /// Adds a hunk that starts at `old` and `new` and holds `lines`, each its
    /// sign with how often it comes.
    fn hunk(&mut self, old: u32, new: u32, lines: &[(char, u32)]) {
        let count = |skipped| -> u32 {
            let counted = lines.iter().filter(|(sign, _)| *sign != skipped);
            counted.map(|(_, count)| count).sum()
        };
        // Git names the function a hunk is in, which nothing comes before at
        // the start of a file.
        let function = if old > 1 { " fn changed()" } else { "" };
        let header = format!(
            "@@ -{old},{} +{new},{} @@{function}",
            count('+'),
            count('-')
        );
        self.line("", LineKind::Hunk, (None, None), header);
        let (mut old, mut new) = (old, new);
        for &(sign, count) in lines {
            for _ in 0..count {
                let (kind, numbers) = match sign {
                    '+' => (LineKind::Added, (None, Some(new))),
                    '-' => (LineKind::Removed, (Some(old), None)),
                    _ => (LineKind::Context, (Some(old), Some(new))),
                };
                let number = if sign == '-' { old } else { new };
                let text = format!("    let value_{number} = read(rows, {number})?; // {number}");
                self.line(&sign.to_string(), kind, numbers, text);
                old += u32::from(sign != '+');
                new += u32::from(sign != '-');
            }
        }
    }

    /// Adds one line, which starts with `sign`, and what it has to be read as.
    fn line(
        &mut self,
        sign: &str,
        kind: LineKind,
        (old, new): (Option<u32>, Option<u32>),
        text: String,
    ) {
        let _ = writeln!(self.text, "{sign}{text}");
        self.lines.push(Written {
            kind,
            old,
            new,
            text,
        });
    }
}

/// A patch of `count` files that changes them in every way git tells apart.
fn many_files(count: usize) -> Made {
    let mut made = Made::default();
    for index in 0..count {
        let name = format!("crates/area-{}/src/file_{index}.rs", index % 12);
        let file = match index % 6 {
            0 => modified(&mut made, name),
            1 => added(&mut made, name.replace("file_", "new file_")),
            2 => deleted(&mut made, name),
            3 => renamed(&mut made, name, index),
            4 => binary(&mut made, index),
            _ => quoted(&mut made, index),
        };
        made.files.push(file);
    }
    made
}

fn modified(made: &mut Made, path: String) -> File {
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest = format!("index 1111111..2222222 100644\n--- {old}\n+++ {new}\n");
    made.header(&old, &new, &rest);
    made.hunk(10, 10, &[(' ', 3), ('-', 1), ('+', 2), (' ', 3)]);
    made.hunk(40, 41, &[(' ', 3), ('-', 1), ('+', 1), (' ', 3)]);
    File {
        path,
        old_path: None,
        status: FileStatus::Modified,
        binary: false,
        additions: 3,
        deletions: 2,
        lines: std::mem::take(&mut made.lines),
    }
}

/// A new file whose name holds a space, which git ends with a tab on this line.
fn added(made: &mut Made, path: String) -> File {
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest =
        format!("new file mode 100644\nindex 0000000..2222222\n--- /dev/null\n+++ {new}\t\n");
    made.header(&old, &new, &rest);
    made.hunk(0, 1, &[('+', 30)]);
    File {
        path,
        old_path: None,
        status: FileStatus::Added,
        binary: false,
        additions: 30,
        deletions: 0,
        lines: std::mem::take(&mut made.lines),
    }
}

fn deleted(made: &mut Made, path: String) -> File {
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest =
        format!("deleted file mode 100644\nindex 1111111..0000000\n--- {old}\n+++ /dev/null\n");
    made.header(&old, &new, &rest);
    made.hunk(1, 0, &[('-', 20)]);
    File {
        path,
        old_path: None,
        status: FileStatus::Deleted,
        binary: false,
        additions: 0,
        deletions: 20,
        lines: std::mem::take(&mut made.lines),
    }
}

fn renamed(made: &mut Made, path: String, index: usize) -> File {
    let before = format!("crates/before/src/file_{index}.rs");
    let (old, new) = (format!("a/{before}"), format!("b/{path}"));
    let rest = format!(
        "similarity index 95%\nrename from {before}\nrename to {path}\n\
         index 1111111..2222222 100644\n--- {old}\n+++ {new}\n"
    );
    made.header(&old, &new, &rest);
    made.hunk(5, 5, &[(' ', 3), ('-', 1), ('+', 1), (' ', 3)]);
    File {
        path,
        old_path: Some(before),
        status: FileStatus::Renamed,
        binary: false,
        additions: 1,
        deletions: 1,
        lines: std::mem::take(&mut made.lines),
    }
}

fn binary(made: &mut Made, index: usize) -> File {
    let path = format!("assets/shot {index}.png");
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest = format!("index 1111111..2222222 100644\nBinary files {old} and {new} differ\n");
    made.header(&old, &new, &rest);
    File {
        path,
        old_path: None,
        status: FileStatus::Modified,
        binary: true,
        additions: 0,
        deletions: 0,
        lines: std::mem::take(&mut made.lines),
    }
}

/// A file whose Korean name git quotes in octal, and which ends without a
/// newline.
fn quoted(made: &mut Made, index: usize) -> File {
    let path = format!("docs/설계 {index}.md");
    let octal: String = path
        .bytes()
        .map(|byte| match byte {
            b' '..=b'~' => char::from(byte).to_string(),
            byte => format!("\\{byte:03o}"),
        })
        .collect();
    let (old, new) = (format!("\"a/{octal}\""), format!("\"b/{octal}\""));
    // As in `added`, a tab after a name that holds a space.
    let rest = format!("index 1111111..2222222 100644\n--- {old}\t\n+++ {new}\t\n");
    made.header(&old, &new, &rest);
    made.hunk(1, 1, &[(' ', 2), ('+', 1)]);
    let note = "\\ No newline at end of file".to_owned();
    made.line("", LineKind::NoNewline, (None, None), note);
    File {
        path,
        old_path: None,
        status: FileStatus::Modified,
        binary: false,
        additions: 1,
        deletions: 0,
        lines: std::mem::take(&mut made.lines),
    }
}

/// One file with `hunks` hunks of 101 lines each, as a generated file has.
fn large_file(hunks: u32) -> Made {
    let mut made = Made::default();
    let path = "crates/protocol/schema/generated.rs".to_owned();
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest = format!("index 1111111..2222222 100644\n--- {old}\n+++ {new}\n");
    made.header(&old, &new, &rest);
    for hunk in 0..hunks {
        // Ten more lines come than go in each, which moves the next one down.
        let start = 1 + hunk * 200;
        let lines = [(' ', 30), ('-', 15), ('+', 25), (' ', 30)];
        made.hunk(start, start + hunk * 10, &lines);
    }
    made.files.push(File {
        path,
        old_path: None,
        status: FileStatus::Modified,
        binary: false,
        additions: u64::from(hunks) * 25,
        deletions: u64::from(hunks) * 15,
        lines: std::mem::take(&mut made.lines),
    });
    made
}
