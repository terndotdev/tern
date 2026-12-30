//! The colors a file's code has, for its minimap.
//!
//! The editor keeps the colors of the lines on screen to itself, and a minimap
//! shows many times as many. So the file is read for them a second time, away
//! from the thread that draws: the whole text once after each edit, as only
//! that tells what a line is part of, and then the lines around those in sight.
//! Until that is done, a line keeps the colors it had.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};
use gpui_kit::component::input::{Rope, RopeExt as _};
use gpui_kit::*;

use super::Minimap;

/// A file up to this size is read again right after an edit, and a larger one
/// once the user paused for this long, as the editor itself does it.
const SMALL: usize = 256 * 1024;
const PAUSE: Duration = Duration::from_millis(150);

/// Between two pieces of the text closer than this, the text is read along.
const GAP: usize = 64;

/// The rows whose colors are asked for, and where they are in the text.
pub(super) struct Wanted {
    pub text: Rope,
    /// The layout of the text the rows are counted in
    /// (`DisplayMap::version`).
    pub version: usize,
    pub rows: Range<usize>,
    pub bytes: Range<usize>,
    /// How many bytes of a line show at most, unless its rest goes on in the
    /// next rows.
    pub line_length: Option<usize>,
}

/// What was read of a text.
struct Found {
    text: Rope,
    version: usize,
    theme: Arc<HighlightTheme>,
    rows: Range<usize>,
    /// The colored parts of the text, in order.
    colored: Vec<(Range<usize>, Hsla)>,
}

/// The colors of one file.
pub(super) struct Colors {
    /// None for a file whose language has no colors.
    language: Option<&'static str>,
    /// Kept from one reading to the next, and with the one under way.
    highlighter: Option<SyntaxHighlighter>,
    reading: Option<Task<()>>,
    /// The layout that the reading waits for a pause with. An edit meanwhile
    /// starts the wait anew, for the text as it is then.
    pausing: Option<usize>,
    found: Option<Found>,
    /// Counts what was found, so that what was drawn with less is drawn anew.
    pub found_count: usize,
}

impl Colors {
    pub fn new(language: Option<&'static str>) -> Self {
        Self {
            language,
            highlighter: None,
            reading: None,
            pausing: None,
            found: None,
            found_count: 0,
        }
    }

    /// Whether the colors of `rows` are still to be read, in the layout
    /// `version` and with `theme`, and nothing reads them yet.
    pub fn lacks(&self, rows: &Range<usize>, version: usize, theme: &Arc<HighlightTheme>) -> bool {
        self.language.is_some()
            && (self.reading.is_none() || self.pausing.is_some_and(|waiting| waiting != version))
            && self.found.as_ref().is_none_or(|found| {
                found.version != version
                    || !Arc::ptr_eq(&found.theme, theme)
                    || found.rows.start > rows.start
                    || found.rows.end < rows.end
            })
    }

    /// Reads the colors of `wanted`, once the user paused in a large file, and
    /// draws the minimap again with them.
    pub fn read(&mut self, wanted: Wanted, theme: Arc<HighlightTheme>, cx: &mut Context<Minimap>) {
        let edited = (self.found.as_ref()).is_some_and(|found| found.version != wanted.version);
        if !edited || wanted.text.len() <= SMALL {
            return self.read_now(wanted, theme, cx);
        }
        self.pausing = Some(wanted.version);
        self.reading = Some(cx.spawn(async move |minimap, cx| {
            cx.background_executor().timer(PAUSE).await;
            // The file was closed meanwhile, or its minimap turned off.
            let _ = minimap.update(cx, |minimap, cx| {
                minimap.colors.read_now(wanted, theme, cx);
            });
        }));
    }

    fn read_now(&mut self, wanted: Wanted, theme: Arc<HighlightTheme>, cx: &mut Context<Minimap>) {
        let Some(language) = self.language else {
            return;
        };
        self.pausing = None;
        let highlighter = self.highlighter.take();
        self.reading = Some(cx.spawn(async move |minimap, cx| {
            let read = cx.background_spawn(async move {
                let mut highlighter =
                    highlighter.unwrap_or_else(|| SyntaxHighlighter::new(language));
                // Without the edit, as the text can have had many since. It
                // does nothing for the text it read last.
                highlighter.update(None, &wanted.text, None);
                let mut colored = Vec::new();
                for piece in pieces(&wanted) {
                    let styles = highlighter.styles(&piece, &*theme);
                    colored.extend(
                        (styles.into_iter())
                            .filter_map(|(range, style)| Some((range, style.color?))),
                    );
                }
                let found = Found {
                    text: wanted.text,
                    version: wanted.version,
                    theme,
                    rows: wanted.rows,
                    colored,
                };
                (highlighter, found)
            });
            let (highlighter, found) = read.await;
            // The file was closed meanwhile, or its minimap turned off.
            let _ = minimap.update(cx, |minimap, cx| {
                let colors = &mut minimap.colors;
                colors.highlighter = Some(highlighter);
                colors.reading = None;
                colors.found = Some(found);
                colors.found_count += 1;
                cx.notify();
            });
        }));
    }

    /// The line whose colors `line` of `text` has: itself, or, in a text edited
    /// since they were read, the line it was then.
    pub fn line_read(&self, text: &Rope, version: usize, line: usize) -> usize {
        match &self.found {
            Some(found) if found.version != version => found.line_before(text, line),
            _ => line,
        }
    }

    /// The colors of a row by its bytes, asked for in order. It starts `column`
    /// bytes into the line that was `line` as they were read.
    pub fn of_row(
        &self,
        line: usize,
        column: usize,
        otherwise: Hsla,
    ) -> impl FnMut(usize) -> Hsla + use<'_> {
        let start = (self.found.as_ref()).map(|found| found.text.line_start_offset(line) + column);
        let colored = (self.found.as_ref()).map_or(&[][..], |found| found.colored.as_slice());
        let mut next = start.map_or(0, |start| {
            colored.partition_point(|(range, _)| range.end <= start)
        });
        move |byte| {
            let Some(start) = start else {
                return otherwise;
            };
            let at = start + byte;
            while colored.get(next).is_some_and(|(range, _)| range.end <= at) {
                next += 1;
            }
            match colored.get(next) {
                Some((range, color)) if range.start <= at => *color,
                _ => otherwise,
            }
        }
    }
}

impl Found {
    /// The line that `line` of `text` was before the edits since: the one with
    /// the same number, or, after lines that came or went, with as many lines
    /// after it. For a line that was edited itself, the one in its place.
    fn line_before(&self, text: &Rope, line: usize) -> usize {
        let (now, then) = (text.lines_len(), self.text.lines_len());
        let same = |before: &usize| {
            *before < then && self.text.slice_line(*before) == text.slice_line(line)
        };
        let from_the_end = (line + then).checked_sub(now);
        (Some(line).into_iter().chain(from_the_end))
            .find(same)
            .unwrap_or(line)
            .min(then.saturating_sub(1))
    }
}

/// The parts of the text that show: its lines, each up to the length that does,
/// so that a file of very long lines is not read to their ends. Those close
/// together are one, since each is looked up on its own.
fn pieces(wanted: &Wanted) -> Vec<Range<usize>> {
    let Wanted { text, bytes, .. } = wanted;
    let Some(length) = wanted.line_length else {
        return vec![bytes.clone()];
    };
    let mut pieces: Vec<Range<usize>> = Vec::new();
    let line_of = |byte: usize| text.offset_to_point(byte).row;
    for line in line_of(bytes.start)..=line_of(bytes.end) {
        let start = text.line_start_offset(line);
        let end = text.line_end_offset(line).min(start + length);
        match pieces.last_mut() {
            Some(last) if start <= last.end + GAP => last.end = end,
            _ => pieces.push(start..end),
        }
    }
    pieces
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::input::{Rope, RopeExt as _};

    use super::{Wanted, pieces};

    fn wanted(text: &str, line_length: Option<usize>) -> Wanted {
        Wanted {
            text: Rope::from_str(text),
            version: 0,
            rows: 0..1,
            bytes: 0..text.len(),
            line_length,
        }
    }

    #[test]
    fn a_long_line_is_read_as_far_as_it_shows() {
        let text = format!("one\ntwo\n{}\nend", "x".repeat(10_000));
        // Short lines are read in one go, up to the end of what shows.
        let long = Rope::from_str(&text).line_start_offset(2);
        let end = Rope::from_str(&text).line_start_offset(3);
        assert_eq!(
            pieces(&wanted(&text, Some(400))),
            [0..long + 400, end..end + 3]
        );
        // One that wraps shows whole.
        let whole = pieces(&wanted(&text, None));
        assert_eq!((whole.len(), whole[0].clone()), (1, 0..text.len()));
    }
}
