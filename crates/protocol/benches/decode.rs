//! Times how tern decodes the frames a server sent, from recordings: the RPC
//! envelope ([`decode_frame`]) and the values it carries, each by itself.
//!
//! It prints one JSON document in the format of `docs/performance.md`, and
//! nothing when a result is not what the recording holds.
//!
//! usage: cargo bench --locked -p tern-protocol --bench decode
//!        scripts/benchmark.py tern-protocol/decode    a table, and what it ran on

use std::fmt::Display;
use std::hint::black_box;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use harness::{Benchmark, Measured, Workload, expect};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tern_protocol::rpc::{Exit, ServerMessage, decode_frame};
use tern_protocol::shell::ShellStreamItem;
use tern_protocol::thread::{
    GetTurnItemResult, ThreadChange, ThreadStreamItem, TurnItem, TurnItemContent,
};

#[path = "support/harness.rs"]
mod harness;

const BENCHMARK: Benchmark = Benchmark {
    name: "tern-protocol/decode",
    version: 1,
    source: "crates/protocol/benches/decode.rs",
};

const FIXTURES: &str = "crates/protocol/tests/fixtures";

const SHELL_STREAM: Recording = Recording {
    name: "shell-stream",
    version: 1,
    lines: Lines::Frames,
    frames: 7,
    items: 9,
    rows: 10,
    passes: 400,
};
const THREAD_STREAM: Recording = Recording {
    name: "thread-stream",
    version: 1,
    lines: Lines::Frames,
    frames: 41,
    items: 75,
    rows: 103,
    passes: 32,
};
const TURN_ITEMS: Recording = Recording {
    name: "shadow-turn-items",
    version: 1,
    lines: Lines::BothWays,
    frames: 14,
    items: 13,
    rows: 12,
    passes: 100,
};

/// A recording and what decoding it must give.
struct Recording {
    /// The file's name without `.jsonl`, which its workloads are named after.
    name: &'static str,
    /// Goes up when the recording or the number of passes changes.
    version: u32,
    lines: Lines,
    frames: usize,
    /// The stream items and call results the frames carry.
    items: usize,
    /// The rows tern keeps of the items, so an item decoded as one tern does
    /// not know, or a snapshot with nothing in it, fails the run.
    rows: usize,
    /// How often a sample decodes the whole recording, so that one sample
    /// takes several milliseconds.
    passes: u32,
}

enum Lines {
    /// Each line is a frame the server sent.
    Frames,
    /// Each line is a [`Captured`] frame, sent by either side.
    BothWays,
}

#[derive(Deserialize)]
struct Captured {
    dir: Side,
    frame: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    Client,
    Server,
}

/// Something a line of the recording holds.
struct Located<T> {
    line: usize,
    what: T,
}

fn main() -> ExitCode {
    BENCHMARK.run(|| {
        let mut workloads = Vec::new();
        workloads.extend(SHELL_STREAM.measure(shell_rows)?);
        workloads.extend(THREAD_STREAM.measure(thread_rows)?);
        workloads.extend(TURN_ITEMS.measure(turn_item_rows)?);
        Ok(workloads)
    })
}

fn shell_rows(item: &ShellStreamItem) -> usize {
    match item {
        ShellStreamItem::Snapshot { snapshot, .. } => {
            snapshot.projects.len() + snapshot.threads.len()
        }
        ShellStreamItem::ProjectUpdated { .. }
        | ShellStreamItem::ProjectRemoved { .. }
        | ShellStreamItem::ThreadUpdated { .. }
        | ShellStreamItem::ThreadRemoved { .. } => 1,
        ShellStreamItem::Synchronized
        | ShellStreamItem::SnapshotRequired
        | ShellStreamItem::Unknown => 0,
    }
}

fn thread_rows(item: &ThreadStreamItem) -> usize {
    match item {
        ThreadStreamItem::Snapshot { projection, .. } => {
            projection.runs.len()
                + projection.attempts.len()
                + projection.runtime_requests.len()
                + projection.messages.len()
                + projection
                    .turn_items
                    .iter()
                    .filter(|item| known(item))
                    .count()
                + projection
                    .visible_turn_items
                    .iter()
                    .filter(|row| known(&row.item))
                    .count()
                + projection.provider_sessions.len()
                + projection.provider_threads.len()
                + projection.provider_turns.len()
                + projection.subagents.len()
                + projection.checkpoints.len()
                + projection.checkpoint_scopes.len()
        }
        ThreadStreamItem::Event { event, .. } => usize::from(match &event.change {
            ThreadChange::TurnItem(item) => known(item),
            // One tern skips on purpose, or no longer knows.
            ThreadChange::Other => false,
            _ => true,
        }),
        ThreadStreamItem::Synchronized | ThreadStreamItem::Unknown => 0,
    }
}

fn turn_item_rows(result: &GetTurnItemResult) -> usize {
    usize::from(result.item.as_ref().is_some_and(known))
}

/// Whether the item decoded to a type tern knows.
fn known(item: &TurnItem) -> bool {
    !matches!(item.content, TurnItemContent::Other)
}

impl Recording {
    /// Times both halves of what the client does with the recording: the
    /// frames' envelopes, then the values out of them as `T`.
    ///
    /// Only the decoding is timed. Reading the file, copying the values each
    /// pass uses up, checking what came out and dropping it are not.
    fn measure<T: DeserializeOwned>(
        &self,
        rows: impl Fn(&T) -> usize,
    ) -> Result<[Measured; 2], String> {
        let frames = self.read()?;
        self.expect("frames", self.frames, frames.len())?;
        let bytes = frames.iter().map(|frame| frame.what.len()).sum();

        let envelopes = self.workload("envelope", bytes).measure(|| {
            let mut decoded = Vec::with_capacity(frames.len());
            let start = Instant::now();
            for frame in &frames {
                decoded.push(black_box(decode_frame(black_box(&frame.what))));
            }
            let elapsed = start.elapsed();
            self.values(&frames, decoded)?;
            Ok(elapsed)
        })?;

        let values = self.values(
            &frames,
            frames.iter().map(|frame| decode_frame(&frame.what)),
        )?;
        let typed = self.workload("values", bytes).measure(|| {
            let inputs: Vec<Value> = values.iter().map(|value| value.what.clone()).collect();
            let mut decoded = Vec::with_capacity(inputs.len());
            let start = Instant::now();
            for value in inputs {
                decoded.push(black_box(serde_json::from_value::<T>(black_box(value))));
            }
            let elapsed = start.elapsed();

            let mut found = 0;
            for (value, item) in values.iter().zip(decoded) {
                found += rows(&item.map_err(|error| self.problem_at(value.line, error))?);
            }
            self.expect("rows in its items", self.rows, found)?;
            Ok(elapsed)
        })?;

        Ok([envelopes, typed])
    }

    fn workload(&self, part: &str, bytes: usize) -> Workload {
        Workload {
            id: format!("{}/{part}", self.name),
            version: self.version,
            fixture: Some(self.path()),
            counts: vec![
                ("frames", self.frames),
                ("bytes", bytes),
                ("items", self.items),
            ],
            passes: self.passes,
        }
    }

    /// The file in the repository, spelled the same on every system.
    fn path(&self) -> String {
        format!("{FIXTURES}/{}.jsonl", self.name)
    }

    /// The frames the server sent, each with its line in the file.
    fn read(&self) -> Result<Vec<Located<String>>, String> {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(self.path());
        let text = std::fs::read_to_string(&file).map_err(|error| self.problem(error))?;
        let mut frames = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let number = index + 1;
            let frame = match self.lines {
                Lines::Frames => line.to_owned(),
                Lines::BothWays => {
                    let captured: Captured = serde_json::from_str(line)
                        .map_err(|error| self.problem_at(number, error))?;
                    match captured.dir {
                        Side::Client => continue,
                        Side::Server => captured.frame,
                    }
                }
            };
            frames.push(Located {
                line: number,
                what: frame,
            });
        }
        Ok(frames)
    }

    /// The stream items and call results in what `frames` decoded to, all of
    /// those the recording holds.
    fn values(
        &self,
        frames: &[Located<String>],
        decoded: impl IntoIterator<Item = serde_json::Result<Vec<ServerMessage>>>,
    ) -> Result<Vec<Located<Value>>, String> {
        let mut found = Vec::with_capacity(self.items);
        for (frame, messages) in frames.iter().zip(decoded) {
            let line = frame.line;
            for message in messages.map_err(|error| self.problem_at(line, error))? {
                let values = match message {
                    ServerMessage::Chunk { values, .. } => values,
                    ServerMessage::Exit {
                        exit: Exit::Success { value },
                        ..
                    } => vec![value],
                    // A call the server refused, which carries no value.
                    ServerMessage::Exit {
                        exit: Exit::Failure { .. },
                        ..
                    } => Vec::new(),
                    other => {
                        let problem = format!("expected a chunk or an exit, got {other:?}");
                        return Err(self.problem_at(line, problem));
                    }
                };
                found.extend(values.into_iter().map(|what| Located { line, what }));
            }
        }
        self.expect("items", self.items, found.len())?;
        Ok(found)
    }

    fn expect(&self, what: &str, expected: usize, found: usize) -> Result<(), String> {
        expect(format!("the {what}"), expected, found).map_err(|problem| self.problem(problem))
    }

    fn problem_at(&self, line: usize, problem: impl Display) -> String {
        self.problem(format!("line {line}: {problem}"))
    }

    fn problem(&self, problem: impl Display) -> String {
        let path = self.path();
        format!(
            "{path}: {problem}\n\
             If the file is damaged, restore it with `git checkout -- {path}`."
        )
    }
}
