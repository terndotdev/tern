//! The output of a command, with its colors and styles.
//!
//! Output is fed through a small terminal, as upstream does
//! (`upstream/packages/shared/src/terminalOutput.ts`): SGR sequences set the
//! style, a carriage return or a cursor move writes over what is there, and
//! other escape sequences are dropped. Each frame is applied once, as it
//! arrives, and the result is kept as styled runs per line.
//!
//! The conversation's command steps and the Docker tab's logs both show it,
//! so it sits below the features in a crate of its own: an edit to it
//! rebuilds only it and the crates that show it. [`view`] draws it as GPUI
//! text highlights, behind the `view` feature.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod line;
mod pen;
mod screen;
mod style;
#[cfg(feature = "view")]
pub mod view;

use tern_protocol::thread::{CommandOutputFrame, OutputFrameKind};

pub use line::{Line, Run};
pub use pen::{Color, Pen};
pub use style::{Rgb, SpanStyle, span_style};

use screen::Screen;

/// Past this many styled spans, the rest of the output is drawn plain, which
/// bounds the work of drawing it.
const MAX_SPANS: usize = 2000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    screen: Screen,
    pub running: bool,
}

/// Output as one text and the styles along it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyledText {
    /// Lines end in `\n`. Trailing blank space is left out.
    pub text: String,
    /// Consecutive spans of `text`, as byte lengths, covering all of it.
    pub spans: Vec<(usize, Pen)>,
}

impl CommandOutput {
    /// A finished command's output, as the server keeps it.
    pub fn finished(text: &str) -> Self {
        let mut output = Self::default();
        output.screen.feed(text);
        output
    }

    /// Output that keeps at most `max_units` UTF-16 units, dropping the
    /// oldest past that.
    pub fn with_limit(max_units: usize) -> Self {
        Self {
            screen: Screen::with_limit(max_units),
            running: false,
        }
    }

    /// Feeds one chunk of output as it arrives.
    pub fn push(&mut self, text: &str) {
        self.screen.feed(text);
    }

    pub fn apply(&mut self, frame: &CommandOutputFrame) {
        if frame.kind == OutputFrameKind::Replace {
            self.screen = Screen::default();
        }
        self.screen.truncated |= frame.truncated;
        self.screen.feed(&frame.text);
        self.running = frame.running;
    }

    /// Whether earlier output was dropped, here or on the server.
    pub fn truncated(&self) -> bool {
        self.screen.truncated
    }

    pub fn lines(&self) -> impl Iterator<Item = &Line> {
        self.screen.lines()
    }

    /// How many lines [`Self::lines`] gives.
    pub fn line_count(&self) -> usize {
        self.screen.line_count()
    }

    /// The output to draw.
    pub fn styled(&self) -> StyledText {
        let mut styled = StyledText::default();
        for (index, line) in self.lines().enumerate() {
            if index > 0 {
                styled.push("\n", Pen::default());
            }
            for run in line.runs() {
                let pen = if styled.spans.len() < MAX_SPANS {
                    run.pen
                } else {
                    Pen::default()
                };
                styled.push(&run.text, pen);
            }
        }
        styled.trim_end();
        styled
    }
}

impl StyledText {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    fn push(&mut self, text: &str, pen: Pen) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        match self.spans.last_mut() {
            Some((len, last)) if *last == pen => *len += text.len(),
            _ => self.spans.push((text.len(), pen)),
        }
    }

    fn trim_end(&mut self) {
        let mut cut = self.text.len() - self.text.trim_end().len();
        self.text.truncate(self.text.len() - cut);
        while cut > 0 {
            let Some((len, _)) = self.spans.last_mut() else {
                break;
            };
            if *len > cut {
                *len -= cut;
                break;
            }
            cut -= *len;
            self.spans.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Pen = Pen {
        fg: Some(Color::Indexed(1)),
        bg: None,
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        inverse: false,
        strike: false,
    };

    fn frame(kind: OutputFrameKind, text: &str, running: bool) -> CommandOutputFrame {
        CommandOutputFrame {
            kind,
            text: text.into(),
            truncated: false,
            running,
        }
    }

    fn fed(chunks: &[&str]) -> CommandOutput {
        let mut output = CommandOutput::default();
        for chunk in chunks {
            output.apply(&frame(OutputFrameKind::Append, chunk, true));
        }
        output
    }

    fn shown(chunks: &[&str]) -> String {
        fed(chunks).styled().text
    }

    /// The runs of each line, as (text, pen) pairs.
    fn runs(output: &CommandOutput) -> Vec<Vec<(String, Pen)>> {
        output
            .lines()
            .map(|line| {
                line.runs()
                    .iter()
                    .map(|run| (run.text.clone(), run.pen))
                    .collect()
            })
            .collect()
    }

    fn run(text: &str, pen: Pen) -> (String, Pen) {
        (text.to_owned(), pen)
    }

    #[test]
    fn appends_and_replaces() {
        use OutputFrameKind::{Append, Replace};
        let mut output = CommandOutput::default();
        output.apply(&frame(Replace, "a\n", true));
        output.apply(&frame(Append, "b\n", true));
        assert_eq!(output.styled().text, "a\nb");
        output.apply(&frame(Replace, "c\n", false));
        assert_eq!(output.styled().text, "c");
        assert!(!output.running);
    }

    #[test]
    fn colors_and_styles_change_and_reset() {
        let output = fed(&["a\u{1b}[31mb\u{1b}[1;4mc\u{1b}[22md\u{1b}[0me\u{1b}[mf"]);
        let underline = Pen {
            underline: true,
            ..RED
        };
        let bold_underline = Pen {
            bold: true,
            ..underline
        };
        assert_eq!(
            runs(&output),
            [vec![
                run("a", Pen::default()),
                run("b", RED),
                run("c", bold_underline),
                run("d", underline),
                run("ef", Pen::default()),
            ]]
        );
    }

    #[test]
    fn each_attribute_turns_on_and_off() {
        let output = fed(&["\u{1b}[2;3;7;9ma\u{1b}[23;27;29mb\u{1b}[22mc"]);
        let all = Pen {
            dim: true,
            italic: true,
            inverse: true,
            strike: true,
            ..Pen::default()
        };
        let dim = Pen {
            dim: true,
            ..Pen::default()
        };
        assert_eq!(
            runs(&output),
            [vec![run("a", all), run("b", dim), run("c", Pen::default())]]
        );
    }

    #[test]
    fn extended_colors() {
        let output = fed(&[
            "\u{1b}[38;5;208ma\u{1b}[48;2;1;2;3mb\u{1b}[39;49m",
            "\u{1b}[38:2::10:20:30mc\u{1b}[38;2:40:50:60md\u{1b}[94;101me",
        ]);
        let orange = Pen {
            fg: Some(Color::Indexed(208)),
            ..Pen::default()
        };
        let on_rgb = Pen {
            bg: Some(Color::Rgb(1, 2, 3)),
            ..orange
        };
        let rgb = |r, g, b| Pen {
            fg: Some(Color::Rgb(r, g, b)),
            ..Pen::default()
        };
        let bright = Pen {
            fg: Some(Color::Indexed(12)),
            bg: Some(Color::Indexed(9)),
            ..Pen::default()
        };
        assert_eq!(
            runs(&output),
            [vec![
                run("a", orange),
                run("b", on_rgb),
                run("c", rgb(10, 20, 30)),
                run("d", rgb(40, 50, 60)),
                run("e", bright),
            ]]
        );
        // A color value is not read as a code of its own: 1 is not bold here.
        let output = fed(&["\u{1b}[38;5;1mx"]);
        assert_eq!(
            runs(&output),
            [vec![run(
                "x",
                Pen {
                    fg: Some(Color::Indexed(1)),
                    ..Pen::default()
                }
            )]]
        );
    }

    #[test]
    fn a_style_carries_across_lines_and_frames() {
        let output = fed(&["\u{1b}[31ma\n", "b"]);
        assert_eq!(runs(&output), [vec![run("a", RED)], vec![run("b", RED)]]);
    }

    #[test]
    fn a_carriage_return_writes_over_the_line() {
        assert_eq!(shown(&["done\n10%", "\r50%\r100%\n"]), "done\n100%");
        // Only what is written over changes.
        assert_eq!(shown(&["hello\rHE"]), "HEllo");
        // Erasing to the end of the line clears the rest.
        assert_eq!(shown(&["hello\r\u{1b}[KHE"]), "HE");
        // Windows line endings are plain line ends.
        assert_eq!(shown(&["a\r\nb\r\n"]), "a\nb");
        assert_eq!(shown(&["abc\u{8}\u{8}X"]), "aXc");
    }

    #[test]
    fn an_overwrite_keeps_the_style_of_what_it_leaves() {
        let output = fed(&["\u{1b}[31mhello\u{1b}[0m\rHE"]);
        assert_eq!(
            runs(&output),
            [vec![run("HE", Pen::default()), run("llo", RED)]]
        );
    }

    #[test]
    fn the_cursor_moves_within_the_live_lines() {
        assert_eq!(shown(&["a\nb\nc\u{1b}[2A\rX"]), "X\nb\nc");
        assert_eq!(shown(&["a\nb\u{1b}[1;3HX"]), "a X\nb");
        assert_eq!(shown(&["abc\u{1b}[2DX\u{1b}[5CY"]), "aXc    Y");
        // Saved and restored positions.
        assert_eq!(shown(&["ab\u{1b}7\ncd\u{1b}8X"]), "abX\ncd");
        // Clearing the screen clears the live lines.
        assert_eq!(shown(&["a\nb\u{1b}[2Jc"]), "c");
        // Lines far above are out of reach.
        let many: String = (0..70).map(|n| format!("{n}\n")).collect();
        let text = shown(&[&many, "\u{1b}[100AX"]);
        assert!(text.starts_with("0\n1\n2\n3\n4\n5\n6\nX\n"), "{text}");
    }

    #[test]
    fn other_sequences_are_dropped() {
        assert_eq!(
            shown(&["\u{1b}]0;title\u{7}\u{1b}[?25l✓ ok\u{1b}(B\u{1b}]8;;http://x\u{1b}\\link\n"]),
            "✓ oklink"
        );
        // An 8-bit CSI works like ESC [.
        let output = fed(&["\u{9b}31mx"]);
        assert_eq!(runs(&output), [vec![run("x", RED)]]);
    }

    #[test]
    fn a_sequence_split_across_frames() {
        let output = fed(&["a\u{1b}", "[3", "1mb"]);
        assert_eq!(
            runs(&output),
            [vec![run("a", Pen::default()), run("b", RED)]]
        );
        assert_eq!(shown(&["x\u{1b}]0;ti", "tle\u{7}y"]), "xy");
        // A replace starts over, without what the last frame left unfinished.
        let mut output = fed(&["a\u{1b}[3"]);
        output.apply(&frame(OutputFrameKind::Replace, "1b", true));
        assert_eq!(output.styled().text, "1b");
    }

    #[test]
    fn keeps_a_bounded_tail() {
        let mut output = CommandOutput::default();
        let line = "\u{1b}[31m".to_owned() + &"x".repeat(1023) + "\n";
        for _ in 0..80 {
            output.apply(&frame(OutputFrameKind::Append, &line, true));
        }
        let units: usize = output.lines().map(|line| line.units() + 1).sum::<usize>() - 1;
        assert!(units <= screen::MAX_UNITS, "{units}");
        assert!(units > screen::MAX_UNITS - 1024, "{units}");
        assert!(output.truncated());
        // Whole lines are kept, in their color.
        assert!(
            output
                .lines()
                .all(|line| line.units() == 1023 || line.units() == 0)
        );
        assert!(
            output
                .lines()
                .flat_map(Line::runs)
                .all(|run| run.pen == RED)
        );
    }

    #[test]
    fn a_cut_inside_a_long_line_keeps_its_end_and_color() {
        let mut screen = Screen::with_limit(40);
        screen.feed(&("\u{1b}[31m".to_owned() + &"0123456789".repeat(6) + "\nend"));
        let lines: Vec<_> = screen.lines().collect();
        assert!(screen.truncated);
        assert_eq!(
            lines[0].runs(),
            [Run {
                pen: RED,
                text: "456789".to_owned() + &"0123456789".repeat(3)
            }]
        );
        assert_eq!(
            lines[1].runs(),
            [Run {
                pen: RED,
                text: "end".into()
            }]
        );
    }

    #[test]
    fn a_cut_drops_a_line_it_would_leave_little_of() {
        let mut screen = Screen::with_limit(40);
        screen.feed(&("a".repeat(30) + "\n" + &"b".repeat(30) + "\nc"));
        let texts: Vec<String> = screen
            .lines()
            .map(|line| line.runs().iter().map(|run| run.text.as_str()).collect())
            .collect();
        assert_eq!(texts, ["b".repeat(30), "c".into()]);
    }

    #[test]
    fn a_long_line_keeps_its_end() {
        let mut screen = Screen::with_limit(10);
        screen.feed(&"0123456789".repeat(3));
        let text: String = screen
            .lines()
            .flat_map(Line::runs)
            .map(|run| run.text.as_str())
            .collect();
        assert_eq!(text, "0123456789");
        assert!(screen.truncated);
    }

    #[test]
    fn the_servers_truncation_shows() {
        let mut output = CommandOutput::default();
        output.apply(&CommandOutputFrame {
            truncated: true,
            ..frame(OutputFrameKind::Replace, "tail\n", true)
        });
        assert!(output.truncated());
        output.apply(&frame(OutputFrameKind::Replace, "all\n", true));
        assert!(!output.truncated());
    }

    #[test]
    fn styles_past_the_cap_are_drawn_plain() {
        let text: String = (0..MAX_SPANS + 10)
            .map(|n| format!("\u{1b}[3{}mx", n % 2 + 1))
            .collect();
        let styled = CommandOutput::finished(&text).styled();
        assert_eq!(styled.spans.len(), MAX_SPANS + 1);
        assert_eq!(styled.spans.last(), Some(&(10, Pen::default())));
    }

    #[test]
    fn styled_text_leaves_out_trailing_space() {
        let styled = CommandOutput::finished("\u{1b}[31mok\u{1b}[0m  \n\n").styled();
        assert_eq!(styled.text, "ok");
        assert_eq!(styled.spans, [(2, RED)]);
        let styled = CommandOutput::finished("a\n\u{1b}[31mb").styled();
        assert_eq!(styled.text, "a\nb");
        assert_eq!(styled.spans, [(2, Pen::default()), (1, RED)]);
    }

    /// Output recorded from `cargo build`, `git diff`, `ls -G`, `jq -C` and
    /// `curl -#`, with color forced on.
    const RECORDED: &str = include_str!("fixtures/colored.txt");

    #[test]
    fn recorded_output_keeps_its_colors() {
        let output = CommandOutput::finished(RECORDED);
        let find = |text: &str| {
            output
                .lines()
                .flat_map(Line::runs)
                .find(|run| run.text == text)
                .map(|run| run.pen)
        };
        let bold = |fg| Pen {
            fg: Some(Color::Indexed(fg)),
            bold: true,
            ..Pen::default()
        };
        assert_eq!(find("error[E0308]"), Some(bold(9)));
        assert_eq!(find("   Compiling"), Some(bold(10)));
        assert_eq!(find("-    let unused = 1;"), Some(RED));
        assert_eq!(
            find("bin"),
            Some(Pen {
                fg: Some(Color::Indexed(4)),
                ..Pen::default()
            })
        );
        let text = output.styled().text;
        assert!(!text.contains('\u{1b}'));
        // The progress bar's last redraw is what is left.
        assert!(
            text.ends_with(&format!("{} 100.0%", "#".repeat(72))),
            "{text}"
        );
    }

    #[test]
    fn recorded_output_split_anywhere_reads_the_same() {
        let whole = CommandOutput::finished(RECORDED);
        let cuts: Vec<usize> = (1..RECORDED.len())
            .filter(|cut| RECORDED.is_char_boundary(*cut))
            .collect();
        for cut in cuts {
            let (head, tail) = RECORDED.split_at(cut);
            let output = fed(&[head, tail]);
            assert_eq!(
                output.screen.lines().collect::<Vec<_>>(),
                whole.lines().collect::<Vec<_>>(),
                "cut at {cut}"
            );
        }
        // And a character at a time.
        let chars: Vec<String> = RECORDED.chars().map(String::from).collect();
        let chunks: Vec<&str> = chars.iter().map(String::as_str).collect();
        assert_eq!(fed(&chunks).styled(), whole.styled());
    }
}
