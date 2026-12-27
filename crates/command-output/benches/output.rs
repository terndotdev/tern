//! Times how streamed output becomes styled lines: a command step's frames
//! ([`CommandOutput::apply`]), a container's log ([`CommandOutput::push`]), both
//! far past what is kept, and the text to draw ([`CommandOutput::styled`]).
//!
//! It prints one JSON document in the format of `docs/performance.md`, and
//! nothing when the lines kept are not the last ones of the output.
//!
//! usage: cargo bench --locked -p tern-command-output --bench output
//!        scripts/benchmark.py tern-command-output/output    a table, and what it ran on

use std::hint::black_box;
use std::process::ExitCode;
use std::time::Instant;

use harness::{Benchmark, Measured, Workload, expect};
use log::{Log, Shown};
use tern_command_output::{Color, CommandOutput, Line};
use tern_protocol::thread::{CommandOutputFrame, OutputFrameKind};

#[path = "../../protocol/benches/support/harness.rs"]
mod harness;
#[path = "../../protocol/benches/support/log.rs"]
mod log;

const BENCHMARK: Benchmark = Benchmark {
    name: "tern-command-output/output",
    version: 1,
    source: "crates/command-output/benches/output.rs and crates/protocol/benches/support/log.rs",
};

/// How much a command step keeps, in UTF-16 units, and how much the Docker tab
/// keeps of a log.
const STEP_LIMIT: usize = 64 * 1024;
const LOG_LIMIT: usize = 256 * 1024;

/// The lines the outputs leave, several times what is kept of each.
const STEP_LINES: usize = 4_000;
const LOG_LINES: usize = 12_000;

fn main() -> ExitCode {
    BENCHMARK.run(|| {
        let step = log::build(STEP_LINES);
        Ok(vec![
            command_step(&step, 256)?,
            command_step(&step, 4_096)?,
            docker_log(&log::build(LOG_LINES), 4_096)?,
            styled(&step)?,
        ])
    })
}

fn counts(log: &Log, chunks: usize) -> Vec<(&'static str, usize)> {
    vec![
        ("chunks", chunks),
        ("lines", log.lines.len()),
        ("bytes", log.text.len()),
    ]
}

/// The output of a running command in frames of at most `size` bytes.
fn command_step(log: &Log, size: usize) -> Result<Measured, String> {
    let mut frames: Vec<CommandOutputFrame> = log.chunks(size).into_iter().map(frame).collect();
    if let Some(first) = frames.first_mut() {
        first.kind = OutputFrameKind::Replace;
    }
    if let Some(last) = frames.last_mut() {
        last.running = false;
    }
    let whole = CommandOutput::finished(&log.text);
    Workload {
        id: format!("command-step/{size}-byte-frames"),
        version: 1,
        fixture: None,
        counts: counts(log, frames.len()),
        passes: 3,
    }
    .measure(|| {
        let mut output = CommandOutput::default();
        let start = Instant::now();
        for frame in &frames {
            output.apply(black_box(frame));
        }
        let output = black_box(output);
        let elapsed = start.elapsed();
        kept(log, &output, STEP_LIMIT)?;
        same(&output, &whole)?;
        Ok(elapsed)
    })
}

fn frame(text: &str) -> CommandOutputFrame {
    CommandOutputFrame {
        kind: OutputFrameKind::Append,
        text: text.to_owned(),
        truncated: false,
        running: true,
    }
}

/// A container's log in chunks of at most `size` bytes.
fn docker_log(log: &Log, size: usize) -> Result<Measured, String> {
    let chunks = log.chunks(size);
    let mut whole = CommandOutput::with_limit(LOG_LIMIT);
    whole.push(&log.text);
    Workload {
        id: format!("docker-log/{size}-byte-chunks"),
        version: 1,
        fixture: None,
        counts: counts(log, chunks.len()),
        passes: 1,
    }
    .measure(|| {
        let mut output = CommandOutput::with_limit(LOG_LIMIT);
        let start = Instant::now();
        for chunk in &chunks {
            output.push(black_box(chunk));
        }
        let output = black_box(output);
        let elapsed = start.elapsed();
        kept(log, &output, LOG_LIMIT)?;
        same(&output, &whole)?;
        Ok(elapsed)
    })
}

/// The text to draw of what a command step kept.
fn styled(log: &Log) -> Result<Measured, String> {
    let output = CommandOutput::finished(&log.text);
    let lines: Vec<String> = output.lines().map(text).collect();
    let shown = lines.join("\n");
    let shown = shown.trim_end();
    Workload {
        id: "command-step/styled".to_owned(),
        version: 1,
        fixture: None,
        counts: vec![("lines", lines.len()), ("bytes", shown.len())],
        passes: 300,
    }
    .measure(|| {
        let start = Instant::now();
        let styled = black_box(black_box(&output).styled());
        let elapsed = start.elapsed();
        if styled.text != shown {
            return Err("the text to draw is not the lines that were kept".to_owned());
        }
        let covered = styled.spans.iter().map(|(len, _)| len).sum();
        expect("the bytes the styles cover", shown.len(), covered)?;
        Ok(elapsed)
    })
}

/// Checks that `output` holds the log's last lines, in their colors, as many as
/// `limit` UTF-16 units take, and says that it dropped the others.
fn kept(log: &Log, output: &CommandOutput, limit: usize) -> Result<(), String> {
    expect("having dropped output", true, output.truncated())?;
    // After the last line break is one more line, with nothing on it yet.
    let count = output.line_count() - 1;
    let last = log.lines.len().saturating_sub(count);
    let mut units = 0;
    for (line, shown) in output.lines().zip(&log.lines[last..]) {
        expect("a line", &shown.text, &text(line))?;
        expect("the color it starts in", shown.color, color(line))?;
        units += length(shown);
    }
    // One more line would have been too much.
    let next = last
        .checked_sub(1)
        .map_or(0, |index| length(&log.lines[index]));
    if units > limit || units + next <= limit {
        return Err(format!(
            "expected the last lines that fit in {limit} units, got {units} units of {count} lines"
        ));
    }
    Ok(())
}

/// Checks that how the output was cut up made no difference, in any style either.
fn same(output: &CommandOutput, whole: &CommandOutput) -> Result<(), String> {
    if output == whole {
        return Ok(());
    }
    Err("the pieces gave something else than the output at once".to_owned())
}

/// How much of the limit a line takes with its line break.
fn length(line: &Shown) -> usize {
    line.text.encode_utf16().count() + 1
}

fn text(line: &Line) -> String {
    line.runs().iter().map(|run| run.text.as_str()).collect()
}

fn color(line: &Line) -> Option<u8> {
    match line.runs().first()?.pen.fg? {
        Color::Indexed(color) => Some(color),
        Color::Rgb(..) => None,
    }
}
