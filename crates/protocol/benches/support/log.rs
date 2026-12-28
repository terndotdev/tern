//! The output of a long build, for the benchmarks that show what a program
//! prints: colors, Hangul and progress lines written over themselves, and what
//! is left to see of each line at the end.
//!
//! `tern-command-output/output` and `tern-terminal/emulator` both read it. When
//! what it makes changes, raise the versions of their workloads.

/// What a program printed.
pub struct Log {
    pub text: String,
    /// The lines it leaves, in order. Each ends with a line break.
    pub lines: Vec<Shown>,
}

/// One line as it is left.
pub struct Shown {
    pub text: String,
    /// The style it starts in, when it has one. The rest of it is plain.
    pub style: Option<Style>,
}

#[derive(Clone, Copy)]
pub struct Style {
    /// How much of the line it covers, in bytes.
    pub len: usize,
    /// The number of its color, out of a terminal's 256.
    pub color: u8,
    pub bold: bool,
}

/// How often a progress line is written before it stands at 100%.
const STEPS: usize = 10;

/// The output of a build that leaves `count` lines, each at most 80 columns
/// wide. Every line holds its number, so no two are the same.
pub fn build(count: usize) -> Log {
    let mut log = Log {
        text: String::new(),
        lines: Vec::with_capacity(count),
    };
    for number in 0..count {
        let line = match number % 8 {
            0 => log.styled(
                ("1;32", 2, true),
                "   Compiling",
                &format!(" crate-{number} v1.0.0"),
            ),
            1 => log.styled(
                ("38;5;208", 208, false),
                "warning",
                &format!(": 쓰지 않는 값 {number}"),
            ),
            2 => log.styled(
                ("34", 4, false),
                "  -->",
                &format!(" src/module/file_{number}.rs:12:5"),
            ),
            3 => log.progress(number),
            _ => log.plain(format!(
                "[{number:>6}] checked 14 rules in src/module/file_{number}.rs, 0 problems"
            )),
        };
        log.lines.push(line);
        // As a terminal's line ends reach the one who reads it.
        log.text.push_str("\r\n");
    }
    log
}

impl Log {
    fn plain(&mut self, text: String) -> Shown {
        self.text.push_str(&text);
        Shown { text, style: None }
    }

    /// A line that starts in the style of the codes `sgr`, which stand for
    /// `color` and `bold`, and goes on without one.
    fn styled(&mut self, (sgr, color, bold): (&str, u8, bool), start: &str, rest: &str) -> Shown {
        self.text
            .push_str(&format!("\u{1b}[{sgr}m{start}\u{1b}[0m{rest}"));
        Shown {
            text: format!("{start}{rest}"),
            style: Some(Style {
                len: start.len(),
                color,
                bold,
            }),
        }
    }

    /// A bar that is written over itself until it is full.
    fn progress(&mut self, number: usize) -> Shown {
        let mut bar = String::new();
        for step in 1..=STEPS {
            bar = format!(
                "[{:<30}] {:>3}% of {number}",
                "#".repeat(3 * step),
                10 * step
            );
            self.text.push('\r');
            // Half of them clear the line before they write it.
            if step % 2 == 0 {
                self.text.push_str("\u{1b}[K");
            }
            self.text.push_str(&bar);
        }
        Shown {
            text: bar,
            style: None,
        }
    }

    /// The text in pieces of at most `size` bytes, as it arrives. None ends
    /// inside a character, and most end inside a line or an escape sequence.
    pub fn chunks(&self, size: usize) -> Vec<&str> {
        let mut chunks = Vec::with_capacity(self.text.len() / size + 1);
        let mut rest = self.text.as_str();
        while !rest.is_empty() {
            let (chunk, after) = rest.split_at(rest.floor_char_boundary(size));
            chunks.push(chunk);
            rest = after;
        }
        chunks
    }
}
