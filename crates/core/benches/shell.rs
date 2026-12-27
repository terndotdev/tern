//! Times how the client keeps its projects and thread rows current
//! ([`Shell::apply`]): a server's recorded changes, applied by themselves and
//! with their decoding, and a change to every thread of a long list.
//!
//! It prints one JSON document in the format of `docs/performance.md`, and
//! nothing when a shell does not end as it should.
//!
//! usage: cargo bench --locked -p tern-core --bench shell
//!        scripts/benchmark.py tern-core/shell    a table, and what it ran on

use std::hint::black_box;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use harness::{Benchmark, Measured, Workload, expect};
use recording::Recording;
use tern_core::Shell;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ShellStreamItem, ThreadLocation, ThreadShell};

#[path = "../../protocol/benches/support/harness.rs"]
mod harness;
#[path = "../../protocol/benches/support/recording.rs"]
mod recording;

const BENCHMARK: Benchmark = Benchmark {
    name: "tern-core/shell",
    version: 1,
    source: "crates/core/benches/shell.rs",
};

/// How often a pass follows the whole recording, each time in a new shell.
/// Once takes less than some clocks can tell.
const REPEATS: usize = 64;
const RECORDED_ITEMS: usize = 9;

/// How many threads each project of a list has.
const THREADS_PER_PROJECT: usize = 20;

fn main() -> ExitCode {
    BENCHMARK.run(|| {
        let recording = Recording::read("shell-stream")?;
        let mut items = Vec::new();
        recording.decode(|item| {
            items.push(serde_json::from_value(item)?);
            Ok(())
        })?;
        expect("the items of the recording", RECORDED_ITEMS, items.len())?;
        let (project, thread) = first_rows(&items)?;
        Ok(vec![
            recorded(&recording, &items)?,
            decoded(&recording)?,
            list(&recording, 100, 100, &project, &thread)?,
            list(&recording, 1_000, 1, &project, &thread)?,
        ])
    })
}

/// The changes of the recording, decoded before.
fn recorded(recording: &Recording, items: &[ShellStreamItem]) -> Result<Measured, String> {
    Workload {
        id: "shell-stream/apply".to_owned(),
        version: 1,
        fixture: Some(recording.path.clone()),
        counts: vec![("items", REPEATS * items.len())],
        passes: 100,
    }
    .measure(|| {
        let copies: Vec<_> = (0..REPEATS).map(|_| items.to_vec()).collect();
        let mut shells = Vec::with_capacity(REPEATS);
        let start = Instant::now();
        for items in copies {
            let mut shell = Shell::default();
            for item in items {
                black_box(shell.apply(black_box(item)));
            }
            shells.push(shell);
        }
        let elapsed = start.elapsed();
        shells.iter().try_for_each(ends_as_recorded)?;
        Ok(elapsed)
    })
}

/// The same changes from the text of their frames, as they arrive.
fn decoded(recording: &Recording) -> Result<Measured, String> {
    Workload {
        id: "shell-stream/decode-and-apply".to_owned(),
        version: 1,
        fixture: Some(recording.path.clone()),
        counts: vec![
            ("frames", recording.frames()),
            ("bytes", recording.bytes()),
            ("items", RECORDED_ITEMS),
        ],
        passes: 200,
    }
    .measure(|| {
        let mut shell = Shell::default();
        let start = Instant::now();
        black_box(recording).decode(|item| {
            black_box(shell.apply(serde_json::from_value(item)?));
            Ok(())
        })?;
        let elapsed = start.elapsed();
        ends_as_recorded(&shell)?;
        Ok(elapsed)
    })
}

/// The recording removes both of its threads, then the project.
fn ends_as_recorded(shell: &Shell) -> Result<(), String> {
    expect("the shell's sequence", 9, shell.sequence)?;
    expect("being synchronized", true, shell.synchronized)?;
    expect("the threads left", 0, shell.threads.len())?;
    expect("the projects left", 0, shell.projects.len())
}

/// A list of `size` threads in which each is renamed once, every tenth then
/// goes to the archive, and as many new ones arrive. Every row is made from the
/// recording's `project` and `thread`.
fn list(
    recording: &Recording,
    size: usize,
    passes: u32,
    project: &ProjectShell,
    thread: &ThreadShell,
) -> Result<Measured, String> {
    let mut before = Shell {
        sequence: 1,
        synchronized: true,
        ..Shell::default()
    };
    for index in 0..size.div_ceil(THREADS_PER_PROJECT) {
        before.projects.push(ProjectShell {
            id: project_id(index * THREADS_PER_PROJECT),
            title: format!("Project {index}"),
            workspace_root: format!("/work/project-{index}"),
            ..project.clone()
        });
    }
    before.threads = (0..size)
        .map(|index| row(thread, index, "Before"))
        .collect();

    let gone = size / 10;
    let changes: Vec<ShellStreamItem> = (0..size)
        .map(|index| (index, "After", ThreadLocation::Active))
        .chain((0..gone).map(|index| (index * 10, "After", ThreadLocation::Archive)))
        .chain((size..size + gone).map(|index| (index, "New", ThreadLocation::Active)))
        .zip(before.sequence + 1..)
        .map(
            |((index, state, location), sequence)| ShellStreamItem::ThreadUpdated {
                sequence,
                location,
                thread: Box::new(row(thread, index, state)),
            },
        )
        .collect();
    let expected: Vec<String> = (0..size)
        .filter(|index| index % 10 != 0)
        .map(|index| title(index, "After"))
        .chain((size..size + gone).map(|index| title(index, "New")))
        .collect();

    Workload {
        id: format!("threads-{size}/apply"),
        version: 1,
        fixture: Some(recording.path.clone()),
        counts: vec![("threads", size), ("items", changes.len())],
        passes,
    }
    .measure(|| {
        let (mut shell, changes) = (before.clone(), changes.clone());
        let last = shell.sequence + changes.len() as u64;
        let (elapsed, applied) = apply(&mut shell, changes);
        expect("the changes that took", size + 2 * gone, applied)?;
        expect("the shell's sequence", last, shell.sequence)?;
        let titles = shell.threads.iter().map(|thread| &thread.title);
        if !titles.eq(&expected) {
            return Err("the threads are not the renamed ones and then the new ones".to_owned());
        }
        Ok(elapsed)
    })
}

/// How long applying the items took, and how many changed a row.
fn apply(shell: &mut Shell, items: Vec<ShellStreamItem>) -> (Duration, usize) {
    let mut applied = 0;
    let start = Instant::now();
    for item in items {
        applied += usize::from(shell.apply(black_box(item)));
    }
    (start.elapsed(), black_box(applied))
}

/// The rows the lists are made of: the first ones the server sent.
fn first_rows(items: &[ShellStreamItem]) -> Result<(ProjectShell, ThreadShell), String> {
    let Some(ShellStreamItem::Snapshot { snapshot, .. }) = items.first() else {
        return Err("the recording does not start with a snapshot".to_owned());
    };
    match (snapshot.projects.first(), snapshot.threads.first()) {
        (Some(project), Some(thread)) => Ok((project.clone(), thread.clone())),
        _ => Err("the recording's first snapshot has no project or no thread".to_owned()),
    }
}

fn row(recorded: &ThreadShell, index: usize, state: &str) -> ThreadShell {
    ThreadShell {
        id: ThreadId(format!("thread-{index:08}")),
        project_id: project_id(index),
        title: title(index, state),
        ..recorded.clone()
    }
}

/// The project of the thread at `index`.
fn project_id(index: usize) -> ProjectId {
    ProjectId(format!("project-{:08}", index / THREADS_PER_PROJECT))
}

fn title(index: usize, state: &str) -> String {
    format!("{state}: thread {index}")
}
