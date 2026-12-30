//! The minimap beside the code of an open file: where the part on screen is on
//! it, where a press and a drag on it scroll the code to, and which columns of
//! a line it marks in which color.
//!
//! The code scrolls by rows here: a line, or a part of one that wraps. How far
//! it is scrolled counts from the first row at the top, and need not be whole.

/// How a file is laid out on its minimap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Map {
    /// The rows the code scrolls over, with the empty ones past its end.
    rows: f64,
    /// How many of them are on screen at a time.
    on_screen: f64,
    /// How high a row is on the map, and how high the map is.
    row: f64,
    height: f64,
}

/// What a minimap shows while the code is scrolled to one place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    /// How much of the map is scrolled off its top, in a file longer than it.
    pub off_top: f64,
    /// The top and the height of the frame around the rows on screen.
    pub frame_top: f64,
    pub frame_height: f64,
}

/// A frame held by the pointer: where the pointer and the code were as it was
/// pressed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Held {
    pointer: f64,
    scrolled: f64,
}

impl Map {
    /// The map of `rows`, `on_screen` of them at a time, each `row` high on a
    /// map of that `height`.
    pub fn new(rows: f64, on_screen: f64, row: f64, height: f64) -> Self {
        Self {
            rows: rows.max(on_screen),
            on_screen,
            row,
            height,
        }
    }

    /// The furthest the code scrolls.
    fn furthest(&self) -> f64 {
        self.rows - self.on_screen
    }

    /// How much of the map does not fit in its height.
    fn hidden(&self) -> f64 {
        (self.rows * self.row - self.height).max(0.)
    }

    /// What it shows with the code `scrolled`. A map that is longer than its
    /// height scrolls along with the code, so the first row is on it at the
    /// top of the file and the last one at its end.
    pub fn shown(&self, scrolled: f64) -> Shown {
        let scrolled = scrolled.clamp(0., self.furthest());
        let share = match self.furthest() {
            0. => 0.,
            furthest => scrolled / furthest,
        };
        let off_top = share * self.hidden();
        Shown {
            off_top,
            frame_top: scrolled * self.row - off_top,
            frame_height: self.on_screen * self.row,
        }
    }

    /// The rows of the map in sight with the code `scrolled`, of a file with
    /// `last` of them: those past them are empty.
    pub fn rows_in_sight(&self, scrolled: f64, last: usize) -> std::ops::Range<usize> {
        let off_top = self.shown(scrolled).off_top;
        let first = (off_top / self.row).floor() as usize;
        let end = ((off_top + self.height) / self.row).ceil() as usize;
        first.min(last)..end.min(last)
    }

    /// A press `pointer` down the map with the code `scrolled`: where the code
    /// scrolls to, and the frame the pointer holds from then on. On the frame
    /// nothing moves. Beside it, the row under the pointer comes to the middle
    /// of the screen.
    pub fn press(&self, pointer: f64, scrolled: f64) -> (f64, Held) {
        let shown = self.shown(scrolled);
        let on_frame = (shown.frame_top..shown.frame_top + shown.frame_height).contains(&pointer);
        let scrolled = if on_frame {
            scrolled
        } else {
            let row = (pointer + shown.off_top) / self.row;
            (row - self.on_screen / 2.).clamp(0., self.furthest())
        };
        (scrolled, Held { pointer, scrolled })
    }

    /// Where the code scrolls to once the pointer that `held` the frame is
    /// `pointer` down the map: the frame goes as far as the pointer went.
    pub fn drag(&self, held: Held, pointer: f64) -> f64 {
        let room = self.height.min(self.rows * self.row) - self.on_screen * self.row;
        if room <= 0. {
            return held.scrolled;
        }
        let moved = (pointer - held.pointer) / room * self.furthest();
        (held.scrolled + moved).clamp(0., self.furthest())
    }
}

/// Columns of a row that the minimap marks in one color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mark<C> {
    pub start: usize,
    pub end: usize,
    pub color: C,
}

/// The marks of a row that says `text` from the column `start` on, up to
/// `columns`: one for each run of characters without a space between them and
/// in one color, which `color_at` tells by the byte of `text`. A tab goes to
/// the next multiple of `tab`.
pub fn marks<C: PartialEq>(
    text: impl Iterator<Item = char>,
    start: usize,
    columns: usize,
    tab: usize,
    mut color_at: impl FnMut(usize) -> C,
) -> Vec<Mark<C>> {
    let mut marks: Vec<Mark<C>> = Vec::new();
    let (mut column, mut byte) = (start, 0);
    for character in text {
        if column >= columns || character == '\n' {
            break;
        }
        let width = match character {
            '\t' => tab.max(1) - column % tab.max(1),
            '\r' => 0,
            // A letter of Hangul or Han, or an emoji, is twice as wide as one
            // of Latin in a font for code.
            wide if is_wide(wide) => 2,
            _ => 1,
        };
        if !character.is_whitespace() {
            let color = color_at(byte);
            let end = (column + width).min(columns);
            match marks.last_mut() {
                Some(last) if last.end == column && last.color == color => last.end = end,
                _ => marks.push(Mark {
                    start: column,
                    end,
                    color,
                }),
            }
        }
        column += width;
        byte += character.len_utf8();
    }
    marks
}

/// Whether a font for code draws `character` two columns wide. The blocks of
/// East Asian scripts and of emoji are enough for a mark a pixel wide.
fn is_wide(character: char) -> bool {
    matches!(u32::from(character),
        0x1100..=0x115f
        | 0x2e80..=0xa4cf
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe6f
        | 0xff00..=0xff60
        | 0xffe0..=0xffe6
        | 0x1f300..=0x1faff
        | 0x20000..=0x3fffd)
}

#[cfg(test)]
mod tests {
    use super::{Map, Mark, marks};

    /// 40 rows on screen, each 2 high on a map 800 high.
    fn map(rows: f64) -> Map {
        Map::new(rows, 40., 2., 800.)
    }

    #[test]
    fn the_frame_goes_over_the_rows_on_screen() {
        // It fits: the map stays, and the frame moves over it.
        let shown = map(200.).shown(50.);
        assert_eq!(
            (shown.off_top, shown.frame_top, shown.frame_height),
            (0., 100., 80.)
        );
    }

    #[test]
    fn a_long_file_has_its_first_row_at_the_top_and_its_last_at_the_end() {
        let map = map(10_000.);
        assert_eq!(map.rows_in_sight(0., 10_000), 0..400);
        assert_eq!(map.shown(0.).frame_top, 0.);
        assert_eq!(map.rows_in_sight(9_960., 10_000), 9_600..10_000);
        let end = map.shown(9_960.);
        assert_eq!(end.frame_top + end.frame_height, 800.);
        // Halfway, the frame is halfway too and still over the rows on screen.
        let middle = map.shown(4_980.);
        assert_eq!(middle.frame_top, 360.);
        assert_eq!((middle.off_top + middle.frame_top) / 2., 4_980.);
    }

    #[test]
    fn the_empty_rows_past_the_end_have_no_row_of_the_file() {
        // 100 rows of code and 20 empty ones to scroll into.
        assert_eq!(map(120.).rows_in_sight(80., 100), 0..100);
    }

    #[test]
    fn a_press_beside_the_frame_brings_the_row_to_the_middle() {
        let map = map(200.);
        let (scrolled, _) = map.press(200., 0.);
        assert_eq!(scrolled, 80.);
        // No further than the file goes.
        assert_eq!(map.press(4., 100.).0, 0.);
        assert_eq!(map.press(399., 0.).0, 160.);
        // In a long file it is the row under the pointer where the map is
        // scrolled to.
        let long = super::Map::new(10_000., 40., 2., 800.);
        let row = (long.shown(4_980.).off_top + 100.) / 2.;
        assert_eq!(long.press(100., 4_980.).0, row - 20.);
    }

    #[test]
    fn a_press_on_the_frame_moves_nothing() {
        let map = map(200.);
        assert_eq!(map.press(100., 50.).0, 50.);
        assert_eq!(map.press(179., 50.).0, 50.);
    }

    #[test]
    fn a_dragged_frame_stays_under_the_pointer() {
        for rows in [200., 10_000.] {
            let map = map(rows);
            let (scrolled, held) = map.press(10., 0.);
            assert_eq!(scrolled, 0.);
            let dragged = map.drag(held, 110.);
            assert!((map.shown(dragged).frame_top - 100.).abs() < 1e-6);
            // Past either end it stays at that end.
            assert_eq!(map.drag(held, 5_000.), rows - 40.);
            assert_eq!(map.drag(held, -50.), 0.);
        }
    }

    #[test]
    fn a_file_that_fits_the_screen_does_not_move() {
        let map = map(10.);
        let (scrolled, held) = map.press(500., 0.);
        assert_eq!((scrolled, map.drag(held, 600.)), (0., 0.));
        assert_eq!(map.shown(0.).frame_top, 0.);
    }

    /// The marks of `text` with each letter's case as its color.
    fn cased(text: &str, start: usize, columns: usize) -> Vec<(usize, usize, bool)> {
        let upper = |byte: usize| text[byte..].starts_with(char::is_uppercase);
        let marks = marks(text.chars(), start, columns, 4, upper);
        let place = |Mark { start, end, color }| (start, end, color);
        marks.into_iter().map(place).collect()
    }

    #[test]
    fn a_row_is_marked_by_its_words_and_their_colors() {
        assert_eq!(
            cased("  ab CDef", 0, 80),
            [(2, 4, false), (5, 7, true), (7, 9, false)]
        );
        // A tab goes to the next stop, from where it is.
        assert_eq!(cased("\ta\tb", 0, 80), [(4, 5, false), (8, 9, false)]);
        // Hangul is two columns wide, and three bytes.
        assert_eq!(cased("한 A", 0, 80), [(0, 2, false), (3, 4, true)]);
        // A row that a line wrapped into starts where the code has it.
        assert_eq!(cased("ab\n", 6, 80), [(6, 8, false)]);
        // Nothing past the map's edge.
        assert_eq!(cased("abcdef gh", 0, 4), [(0, 4, false)]);
        assert!(cased(" \r\n", 0, 80).is_empty());
    }
}
