//! How ConPTY, the console Windows gives a terminal, starts.
//!
//! Before the program's own output it asks where the cursor is, and newer
//! versions what the terminal is, and it holds the program's output back until
//! it has an answer. No viewer may be there to give one, as in a script's
//! terminal, so tern answers itself. ConPTY then draws as if the screen were
//! empty, while a terminal opened again shows its saved history: that moves
//! into the scrollback first, where upstream rewrites ConPTY's own clearing of
//! the screen to the same end.
//!
//! Compiled for the tests on every OS.

/// `CSI 6 n`: where the cursor is.
const ASKS_CURSOR: &str = "\x1b[6n";
/// The top left corner, which is where [`EMPTY_SCREEN`] leaves it.
const CURSOR: &str = "\x1b[1;1R";
/// Moves what the screen shows into the scrollback, and the cursor to the top.
const EMPTY_SCREEN: &str = "\x1b[2J\x1b[H";
/// `CSI c`: what the terminal is.
const ASKS_TERMINAL: [&str; 2] = ["\x1b[c", "\x1b[0c"];
/// What tern's terminal says it is.
const TERMINAL: &str = "\x1b[?6c";
/// A longer start of a sequence is output like any other.
const MAX_PENDING: usize = 64;

/// The output of a terminal until its program's own begins.
#[derive(Default)]
pub(super) struct Start {
    pending: String,
    over: bool,
}

/// Where the first control sequence of a text ends.
enum Sequence {
    Whole(usize),
    /// The text stops within it.
    Cut,
    /// The text starts with something else.
    None,
}

impl Start {
    /// Whether the program's own output has begun.
    pub(super) fn is_over(&self) -> bool {
        self.over
    }

    /// What a viewer gets of `text`, the next output, and what ConPTY gets in
    /// answer to what it asks there.
    pub(super) fn read(&mut self, text: &str) -> (String, String) {
        let mut output = String::new();
        let mut answer = String::new();
        if self.over {
            return (text.to_owned(), answer);
        }
        let text = std::mem::take(&mut self.pending) + text;
        let mut rest = text.as_str();
        while !rest.is_empty() {
            match sequence(rest) {
                Sequence::Whole(end) => {
                    let (sequence, after) = rest.split_at(end);
                    if sequence == ASKS_CURSOR {
                        answer.push_str(CURSOR);
                        output.push_str(EMPTY_SCREEN);
                    } else if ASKS_TERMINAL.contains(&sequence) {
                        answer.push_str(TERMINAL);
                    } else {
                        output.push_str(sequence);
                    }
                    rest = after;
                }
                Sequence::Cut if rest.len() <= MAX_PENDING => {
                    rest.clone_into(&mut self.pending);
                    break;
                }
                Sequence::Cut | Sequence::None => {
                    self.over = true;
                    output.push_str(rest);
                    break;
                }
            }
        }
        (output, answer)
    }

    /// What [`read`](Self::read) still holds once the output has ended.
    pub(super) fn end(&mut self) -> String {
        self.over = true;
        std::mem::take(&mut self.pending)
    }
}

/// Reads the `CSI` sequence `text` starts with.
fn sequence(text: &str) -> Sequence {
    let bytes = text.as_bytes();
    if !b"\x1b[".starts_with(&bytes[..bytes.len().min(2)]) {
        return Sequence::None;
    }
    for (at, byte) in bytes.iter().enumerate().skip(2) {
        match byte {
            0x20..=0x3f => {}
            0x40..=0x7e => return Sequence::Whole(at + 1),
            _ => return Sequence::None,
        }
    }
    Sequence::Cut
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads `chunks` as they come, and what is left at the end.
    fn read(chunks: &[&str]) -> (String, String) {
        let mut start = Start::default();
        let mut output = String::new();
        let mut answer = String::new();
        for chunk in chunks {
            let (shown, answered) = start.read(chunk);
            output += &shown;
            answer += &answered;
        }
        output += &start.end();
        (output, answer)
    }

    #[test]
    fn what_conpty_asks_as_it_starts_is_answered_and_not_shown() {
        let text = "\x1b[6n\x1b[c\x1b[?1004h\x1b[?9001hPS C:\\>\x1b[6n";
        let whole = read(&[text]);
        assert_eq!(
            whole,
            (
                // What the program asks later is for the terminal that shows it.
                "\x1b[2J\x1b[H\x1b[?1004h\x1b[?9001hPS C:\\>\x1b[6n".to_owned(),
                "\x1b[1;1R\x1b[?6c".to_owned()
            )
        );
        for cut in 1..text.len() {
            assert_eq!(read(&[&text[..cut], &text[cut..]]), whole, "cut at {cut}");
        }
    }

    #[test]
    fn output_that_only_starts_like_a_sequence_is_kept() {
        for text in [
            "",
            "\x1b",
            "\x1b[",
            "\x1b[?25",
            "\x1b]0;title\x07",
            "한글",
            "\x1b[1\r\n",
        ] {
            assert_eq!(read(&[text]), (text.to_owned(), String::new()), "{text:?}");
        }
        let long = format!("\x1b[{}", "1;".repeat(MAX_PENDING));
        assert_eq!(read(&[&long, "m"]).0, format!("{long}m"));
    }
}
