//! Measures how a terminal takes in what a program prints: the same output fed in
//! small and large chunks ([`Emulator::feed`]), and replayed at once as history
//! ([`Emulator::replay`]). It is longer than the history a terminal keeps.
//!
//! It prints one JSON document in the format of `docs/performance.md`, and
//! nothing when the screen or the history does not hold what was printed.
//!
//! usage: cargo bench --locked -p tern-terminal --bench emulator
//!        scripts/benchmark.py tern-terminal/emulator    tables, and what it ran on

use std::hint::black_box;
use std::process::ExitCode;

use harness::{Benchmark, Measured, Region, Workload, expect};
use log::{Log, Shown};
use tern_terminal::emulator::Rgb;
use tern_terminal::{Emulator, Frame, GridSize, Palette, Span};

#[path = "../../protocol/benches/support/harness.rs"]
mod harness;
#[path = "../../protocol/benches/support/log.rs"]
mod log;

const BENCHMARK: Benchmark = Benchmark {
    name: "tern-terminal/emulator",
    version: 2,
    source: "crates/terminal/benches/emulator.rs and crates/protocol/benches/support/log.rs",
};

const SIZE: GridSize = GridSize {
    cols: 120,
    rows: 40,
};
const ROWS: usize = SIZE.rows as usize;
/// The lines of history the terminal keeps, as many as a user's does by default.
const SCROLLBACK: usize = 10_000;
/// The lines the output leaves, more than the history and the screen hold.
const LINES: usize = 12_000;

const FOREGROUND: Rgb = [230, 230, 230];
const PALETTE: Palette = Palette {
    // Each says its own number, so a check can tell which one was drawn.
    ansi: {
        let mut ansi = [[0; 3]; 16];
        let mut index = 0;
        while index < ansi.len() {
            ansi[index] = [index as u8, 0, 1];
            index += 1;
        }
        ansi
    },
    foreground: FOREGROUND,
    background: [10, 10, 10],
    cursor: FOREGROUND,
};
/// The color 208 of the 256, which no theme changes.
const ORANGE: Rgb = [255, 135, 0];

fn main() -> ExitCode {
    BENCHMARK.run(|| {
        let log = log::build(LINES);
        let whole = [log.text.as_str()];
        Ok(vec![
            measure(
                "feed/1024-byte-chunks",
                &log,
                &log.chunks(1_024),
                Emulator::feed,
            )?,
            measure(
                "feed/65536-byte-chunks",
                &log,
                &log.chunks(65_536),
                Emulator::feed,
            )?,
            measure("replay", &log, &whole, Emulator::replay)?,
        ])
    })
}

/// Measures `take` on each of the chunks, in a terminal of its own.
fn measure(
    id: &str,
    log: &Log,
    chunks: &[&str],
    take: impl Fn(&mut Emulator, &str),
) -> Result<Measured, String> {
    Workload {
        id: id.to_owned(),
        version: 1,
        fixture: None,
        counts: vec![
            ("chunks", chunks.len()),
            ("lines", log.lines.len()),
            ("bytes", log.text.len()),
        ],
        passes: 1,
    }
    .measure(|| {
        let mut terminal = Emulator::new(SIZE, PALETTE, SCROLLBACK);
        let region = Region::start();
        for chunk in chunks {
            take(&mut terminal, black_box(chunk));
        }
        let mut terminal = black_box(terminal);
        let cost = region.stop();

        // Every line kept, a screen at a time from the oldest one in the history.
        // The cursor's row, below the last line, is still empty.
        let screen = LINES + 1 - ROWS;
        terminal.scroll(i32::MAX);
        for first in (screen - SCROLLBACK..LINES).step_by(ROWS) {
            let frame = terminal.frame();
            expect("a view scrolled back", first < screen, frame.scrolled)?;
            shows(&frame, &log.lines[first..LINES.min(first + ROWS)])?;
            terminal.scroll(-i32::from(SIZE.rows));
        }
        let cursor = terminal.frame().cursor.clone();
        let cursor = cursor.map(|cursor| (cursor.col, cursor.row));
        expect("the cursor", Some((0, SIZE.rows - 1)), cursor)?;
        Ok(cost)
    })
}

/// Checks that the frame's rows show `lines`, in their styles, and nothing
/// below them.
fn shows(frame: &Frame, lines: &[Shown]) -> Result<(), String> {
    expect("the rows", ROWS, frame.rows.len())?;
    for (row, line) in frame.rows.iter().zip(lines) {
        shows_line(row, line)?;
    }
    let below = frame.rows.iter().skip(lines.len());
    expect("the text below", 0, below.map(Vec::len).sum())
}

/// Checks one row: its text, with the blank cells its runs leave out, and the
/// style of each run.
fn shows_line(row: &[Span], line: &Shown) -> Result<(), String> {
    let mut text = String::new();
    let mut col = 0;
    for span in row {
        text.extend(std::iter::repeat_n(' ', usize::from(span.col - col)));
        let style = line.style.filter(|style| text.len() < style.len);
        text.push_str(&span.text);
        col = span.col + span.cells;
        if style.is_some_and(|style| text.len() > style.len) {
            return Err(format!("a style goes on past its end in {span:?}"));
        }
        let expected = Span {
            fg: match style.map(|style| style.color) {
                Some(208) => ORANGE,
                Some(color) => PALETTE.ansi[usize::from(color)],
                None => FOREGROUND,
            },
            bg: None,
            bold: style.is_some_and(|style| style.bold),
            italic: false,
            underline: false,
            strike: false,
            selected: false,
            ..span.clone()
        };
        expect("a run of a row", &expected, span)?;
    }
    expect("a row", &line.text, &text)
}
