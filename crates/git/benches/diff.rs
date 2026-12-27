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
    lines: usize,
    /// The last line it had before the change and has after it, by number.
    last: (Option<u32>, Option<u32>),
}

/// Times indexing the patch, and then the lines of every file in it.
fn measure(name: &str, made: Made, passes: u32) -> Result<[Measured; 2], String> {
    let workload = |part: &str| Workload {
        id: format!("{name}/{part}"),
        version: 1,
        fixture: None,
        counts: vec![
            ("files", made.files.len()),
            ("lines", made.files.iter().map(|file| file.lines).sum()),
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
    expect(format!("the lines of {path}"), file.lines, lines.len())?;
    let of = |kind| lines.iter().filter(|line| line.kind == kind).count() as u64;
    expect(
        format!("the added and removed lines of {path}"),
        (file.additions, file.deletions),
        (of(LineKind::Added), of(LineKind::Removed)),
    )?;
    expect(
        format!("the last numbers of {path}"),
        file.last,
        (
            lines.iter().rev().find_map(|line| line.old),
            lines.iter().rev().find_map(|line| line.new),
        ),
    )?;
    // Each line says its own number after the change, or before it when removed.
    for line in lines {
        let Some(number) = line.new.or(line.old) else {
            continue;
        };
        let text = patch.text(line);
        if !text.ends_with(&format!(" // {number}")) {
            return Err(format!("line {number} of {path} reads {text:?}"));
        }
    }
    Ok(())
}

impl Made {
    /// Starts a file's part with its names as git writes them.
    fn header(&mut self, old: &str, new: &str, rest: &str) {
        self.text += &format!("diff --git {old} {new}\n{rest}");
    }

    /// Adds a hunk that starts at `old` and `new` and holds `lines`, each its
    /// sign with how often it comes, and returns the numbers of its last lines.
    fn hunk(&mut self, old: u32, new: u32, lines: &[(char, u32)]) -> (u32, u32) {
        let count = |skipped| -> u32 {
            let counted = lines.iter().filter(|(sign, _)| *sign != skipped);
            counted.map(|(_, count)| count).sum()
        };
        let sizes = (count('+'), count('-'));
        let _ = writeln!(
            self.text,
            "@@ -{old},{} +{new},{} @@ fn changed()",
            sizes.0, sizes.1
        );
        let (mut old, mut new) = (old, new);
        for &(sign, count) in lines {
            for _ in 0..count {
                let number = if sign == '-' { old } else { new };
                let _ = writeln!(
                    self.text,
                    "{sign}    let value_{number} = read(rows, {number})?; // {number}"
                );
                old += u32::from(sign != '+');
                new += u32::from(sign != '-');
            }
        }
        (old.saturating_sub(1), new.saturating_sub(1))
    }
}

/// A patch of `count` files that changes them in every way git tells apart.
fn many_files(count: usize) -> Made {
    let mut made = Made::default();
    for index in 0..count {
        let name = format!("crates/area-{}/src/file_{index}.rs", index % 12);
        let file = match index % 6 {
            0 => modified(&mut made, name),
            1 => added(&mut made, name),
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
    let last = made.hunk(40, 41, &[(' ', 3), ('-', 1), ('+', 1), (' ', 3)]);
    File {
        path,
        old_path: None,
        status: FileStatus::Modified,
        binary: false,
        additions: 3,
        deletions: 2,
        lines: 10 + 9,
        last: (Some(last.0), Some(last.1)),
    }
}

fn added(made: &mut Made, path: String) -> File {
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest = format!("new file mode 100644\nindex 0000000..2222222\n--- /dev/null\n+++ {new}\n");
    made.header(&old, &new, &rest);
    let last = made.hunk(0, 1, &[('+', 30)]);
    File {
        path,
        old_path: None,
        status: FileStatus::Added,
        binary: false,
        additions: 30,
        deletions: 0,
        lines: 31,
        last: (None, Some(last.1)),
    }
}

fn deleted(made: &mut Made, path: String) -> File {
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest =
        format!("deleted file mode 100644\nindex 1111111..0000000\n--- {old}\n+++ /dev/null\n");
    made.header(&old, &new, &rest);
    let last = made.hunk(1, 0, &[('-', 20)]);
    File {
        path,
        old_path: None,
        status: FileStatus::Deleted,
        binary: false,
        additions: 0,
        deletions: 20,
        lines: 21,
        last: (Some(last.0), None),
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
    let last = made.hunk(5, 5, &[(' ', 3), ('-', 1), ('+', 1), (' ', 3)]);
    File {
        path,
        old_path: Some(before),
        status: FileStatus::Renamed,
        binary: false,
        additions: 1,
        deletions: 1,
        lines: 9,
        last: (Some(last.0), Some(last.1)),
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
        lines: 0,
        last: (None, None),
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
    let rest = format!("index 1111111..2222222 100644\n--- {old}\n+++ {new}\n");
    made.header(&old, &new, &rest);
    let last = made.hunk(1, 1, &[(' ', 2), ('+', 1)]);
    made.text += "\\ No newline at end of file\n";
    File {
        path,
        old_path: None,
        status: FileStatus::Modified,
        binary: false,
        additions: 1,
        deletions: 0,
        lines: 5,
        last: (Some(last.0), Some(last.1)),
    }
}

/// One file with `hunks` hunks of 101 lines each, as a generated file has.
fn large_file(hunks: u32) -> Made {
    let mut made = Made::default();
    let path = "crates/protocol/schema/generated.rs".to_owned();
    let (old, new) = (format!("a/{path}"), format!("b/{path}"));
    let rest = format!("index 1111111..2222222 100644\n--- {old}\n+++ {new}\n");
    made.header(&old, &new, &rest);
    let mut last = (0, 0);
    for hunk in 0..hunks {
        // Ten more lines come than go in each, which moves the next one down.
        let start = 1 + hunk * 200;
        let lines = [(' ', 30), ('-', 15), ('+', 25), (' ', 30)];
        last = made.hunk(start, start + hunk * 10, &lines);
    }
    made.files.push(File {
        path,
        old_path: None,
        status: FileStatus::Modified,
        binary: false,
        additions: u64::from(hunks) * 25,
        deletions: u64::from(hunks) * 15,
        lines: hunks as usize * 101,
        last: (Some(last.0), Some(last.1)),
    });
    made
}
